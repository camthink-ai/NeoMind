//! Scheduler for push targets - event-driven and interval-based.

use crate::filter::DataSourceMatcher;
use crate::store::DataPushStore;
use crate::targets::create_destination;
use crate::template::TemplateRenderer;
use crate::types::*;
use anyhow::Result;
use neomind_core::EventBus;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::RwLock;

/// Handle for a running scheduled target.
struct ScheduledHandle {
    cancel: tokio::sync::watch::Sender<bool>,
    join_handle: tokio::task::JoinHandle<()>,
}

/// Per-target concurrent in-flight deliveries for the immediate push path.
const DATA_PUSH_MAX_INFLIGHT_DELIVERIES: usize = 4;

/// Hard entry cap for the batched push buffer (independent of the configured
/// batch_size) — bounds memory under event bursts with image-inlined values.
const DATA_PUSH_MAX_BUFFER_ENTRIES: usize = 1000;

/// Scrub credential-looking substrings from a delivery error or URL before it is
/// persisted to the delivery log (and read back via the logs API) or returned
/// from config GET endpoints. reqwest errors embed the full request URL; push
/// targets carry tokens in URL query params (or userinfo) — an upstream failure
/// used to write the working credential into the delivery-log database verbatim.
pub fn scrub_credentials(text: &str) -> String {
    let mut out = text.to_string();
    // Redact values of credential-bearing query parameters (case-insensitive on
    // key name with word-boundary guard so e.g. `monkey=` or `my_token=` stays
    // intact, and `access_token=` doesn't collide with `token=`).
    for key in [
        "access_token",
        "api_key",
        "apikey",
        "token",
        "secret",
        "sign",
        "key",
        "password",
    ] {
        let needle = format!("{key}=");
        let lowered_needle = needle.to_ascii_lowercase();
        let mut cursor = 0usize;
        while cursor < out.len() {
            // `to_ascii_lowercase` preserves 1:1 byte offsets.
            let pos = match out[cursor..].to_ascii_lowercase().find(&lowered_needle) {
                Some(p) => cursor + p,
                None => break,
            };
            let boundary_ok = pos == 0 || {
                let prev = out[..pos].chars().next_back().unwrap();
                !(prev.is_ascii_alphanumeric() || prev == '_')
            };
            let val_start = pos + needle.len();
            let val_end = out[val_start..]
                .find(|c: char| {
                    c == '&' || c == '#' || c == '"' || c == '\'' || c == ')' || c.is_whitespace()
                })
                .map(|e| val_start + e)
                .unwrap_or(out.len());
            if !boundary_ok || val_start >= val_end {
                cursor = val_start;
                continue;
            }
            out.replace_range(val_start..val_end, "***");
            cursor = val_start + 3; // skip past the inserted "***"
        }
    }
    // Userinfo credentials: https://user:pass@host -> https://***@host
    let mut scheme_cursor = 0usize;
    while let Some(rel) = out[scheme_cursor..].find("://") {
        let host_start = scheme_cursor + rel + 3;
        if let Some(at_rel) = out[host_start..].find('@') {
            let at = host_start + at_rel;
            let authority_prefix = &out[host_start..at];
            if !authority_prefix.is_empty()
                && !authority_prefix.contains('/')
                && !authority_prefix.contains('?')
                && !authority_prefix.contains('#')
                && !authority_prefix.chars().any(char::is_whitespace)
            {
                out.replace_range(host_start..at, "***");
                scheme_cursor = host_start + 3;
                continue;
            }
        }
        scheme_cursor = host_start;
    }
    out
}

/// Rate-limits backpressure-drop warnings: log once per window instead of
/// once per dropped event (a storm would otherwise flood the logs).
#[derive(Default)]
struct BackpressureDropCounter {
    dropped: u64,
    window_start: Option<tokio::time::Instant>,
}

impl BackpressureDropCounter {
    /// Records one drop; returns `Some(total_dropped_in_window)` when a
    /// warning should be emitted, then starts a fresh window.
    ///
    /// Two bugs in the first version: (a) the window opened on the FIRST
    /// drop and only logged if a LATER drop arrived ≥60s on — a burst that
    /// ended inside the minute logged nothing at all, contradicting the
    /// "dropped with a warn" contract; (b) the count was `take`n and thrown
    /// away, so the operator could not size the loss. Now the first drop of
    /// a window is reported immediately and each window reports its total.
    fn record_drop(&mut self) -> Option<u64> {
        let now = tokio::time::Instant::now();
        match self.window_start {
            None => {
                // First drop — open the window and report it now.
                self.window_start = Some(now);
                self.dropped = 1;
                Some(1)
            }
            Some(start) if now.duration_since(start).as_secs() >= 60 => {
                let total = std::mem::replace(&mut self.dropped, 1);
                self.window_start = Some(now);
                Some(total) // total in the window that just closed
            }
            Some(_) => {
                self.dropped += 1;
                None // inside the window — one report per minute is enough
            }
        }
    }
}

impl ScheduledHandle {
    async fn stop(self) {
        let _ = self.cancel.send(true);
        let _ = self.join_handle.await;
    }
}

/// Helper to extract schedule info before moving target.
enum ScheduleInfo {
    EventDriven(Vec<String>),
    Interval(u64),
}

/// Manages running scheduled tasks for push targets.
/// Process-wide delivery counters backing `/api/data-push/stats`. The old
/// get_stats() left these ..Default::default() — the endpoint reported
/// targets but every delivery number was permanently zero, so a slow
/// endpoint silently dropping frames was invisible.
#[derive(Default)]
pub(crate) struct DeliveryCounters {
    pub success: std::sync::atomic::AtomicU64,
    pub failed: std::sync::atomic::AtomicU64,
    pub dropped_backpressure: std::sync::atomic::AtomicU64,
}

static DELIVERY_COUNTERS: std::sync::OnceLock<DeliveryCounters> = std::sync::OnceLock::new();

/// Shared in-flight-delivery cap for the INTERVAL-target flush path (the
/// event-driven path has its own local semaphore of the same size; a
/// process-wide one keeps the code simple while capping total concurrent
/// retry ladders the same way).
static DELIVERY_PERMITS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();

fn delivery_permits() -> &'static tokio::sync::Semaphore {
    DELIVERY_PERMITS.get_or_init(|| tokio::sync::Semaphore::new(DATA_PUSH_MAX_INFLIGHT_DELIVERIES))
}

/// Access the process-wide delivery counters.
pub(crate) fn delivery_counters() -> &'static DeliveryCounters {
    DELIVERY_COUNTERS.get_or_init(DeliveryCounters::default)
}

fn record_delivery_outcome(status: DeliveryStatus) {
    // Only TERMINAL outcomes count as deliveries: Pending/Retrying are
    // per-attempt states, and counting them made /stats report one
    // delivery that failed twice then succeeded as total=3/failed=2/
    // success=1 — systematically exaggerating endpoint failure. total is
    // derived (success + failed) at read time.
    use std::sync::atomic::Ordering::Relaxed;
    let c = delivery_counters();
    match status {
        DeliveryStatus::Success => {
            c.success.fetch_add(1, Relaxed);
        }
        DeliveryStatus::Failed => {
            c.failed.fetch_add(1, Relaxed);
        }
        _ => {}
    }
}

pub struct PushScheduler {
    store: Arc<DataPushStore>,
    event_bus: Option<Arc<EventBus>>,
    renderer: Arc<TemplateRenderer>,
    handles: Arc<RwLock<HashMap<PushTargetId, ScheduledHandle>>>,
}

impl PushScheduler {
    pub fn new(
        store: Arc<DataPushStore>,
        event_bus: Option<Arc<EventBus>>,
        renderer: Arc<TemplateRenderer>,
    ) -> Self {
        Self {
            store,
            event_bus,
            renderer,
            handles: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Start a target's schedule.
    pub async fn start(&self, target: PushTarget) -> Result<()> {
        let target_id = target.id.clone();
        // Stop existing if running
        self.stop(&target_id).await;

        let (tx, rx) = tokio::sync::watch::channel(false);

        // Extract schedule info before moving target
        let schedule_info = match &target.schedule {
            PushSchedule::EventDriven { event_types } => {
                ScheduleInfo::EventDriven(event_types.clone())
            }
            PushSchedule::Interval { interval_secs } => ScheduleInfo::Interval(*interval_secs),
        };

        let handle = match schedule_info {
            ScheduleInfo::EventDriven(event_types) => {
                self.spawn_event_driven(target, event_types, rx)
            }
            ScheduleInfo::Interval(interval_secs) => self.spawn_interval(target, interval_secs, rx),
        };

        let mut handles = self.handles.write().await;
        handles.insert(
            target_id,
            ScheduledHandle {
                cancel: tx,
                join_handle: handle,
            },
        );

        Ok(())
    }

    /// Stop a running target.
    pub async fn stop(&self, target_id: &str) {
        // Remove under the lock, then drop the guard before awaiting the
        // task join. Otherwise a slow stop (e.g. retry backoff) would hold
        // the write lock and serialize all other target operations.
        let h = {
            let mut handles = self.handles.write().await;
            handles.remove(target_id)
        };
        if let Some(h) = h {
            h.stop().await;
        }
    }

    /// Stop all running targets.
    pub async fn stop_all(&self) {
        let mut handles = self.handles.write().await;
        let drained: Vec<_> = handles.drain().collect();
        drop(handles);
        for (_, h) in drained {
            h.stop().await;
        }
    }

    fn spawn_event_driven(
        &self,
        target: PushTarget,
        event_types: Vec<String>,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let event_bus = self.event_bus.clone();
        let store = self.store.clone();
        let renderer = self.renderer.clone();

        tokio::spawn(async move {
            let Some(bus) = event_bus else {
                tracing::warn!(target_id = %target.id, "No event bus available for event-driven target");
                return;
            };

            let mut rx = bus.subscribe();
            let mut matcher = DataSourceMatcher::new(target.data_filter.clone());
            let dest: std::sync::Arc<dyn crate::targets::PushDestination> = match create_destination(
                &target.target_type,
                &target.config,
            ) {
                Ok(d) => std::sync::Arc::from(d),
                Err(e) => {
                    tracing::error!(target_id = %target.id, error = %e, "Failed to create destination");
                    return;
                }
            };

            let batch_enabled = target.batch_config.is_enabled();
            let batch_size = target.batch_config.batch_size;
            let batch_interval =
                std::time::Duration::from_millis(target.batch_config.batch_interval_ms);

            tracing::info!(
                target_id = %target.id,
                batch_enabled,
                batch_size,
                batch_interval_ms = target.batch_config.batch_interval_ms,
                "Event-driven push target started"
            );

            // Buffer for batched events
            let mut buffer: Vec<(String, serde_json::Value, i64)> = Vec::new();
            // Immediate-path concurrency cap (see [backpressure] below).
            let delivery_permits = std::sync::Arc::new(tokio::sync::Semaphore::new(
                DATA_PUSH_MAX_INFLIGHT_DELIVERIES,
            ));
            let mut dropped_under_backpressure = BackpressureDropCounter::default();
            let mut flush_timer = tokio::time::Instant::now() + batch_interval;
            // Per-target dedup of transform's double-published virtual metrics.
            let mut recent_virtual: std::collections::HashMap<
                (String, String, i64),
                tokio::time::Instant,
            > = std::collections::HashMap::new();

            loop {
                tokio::select! {
                    _ = cancel.changed() => {
                        // Flush remaining buffer before stopping
                        if !buffer.is_empty() {
                            // [bounded teardown] the final flush used to run the FULL retry loop
                            // (endpoint timeout x retries + backoffs = minutes) with no bound - a dead
                            // endpoint wedged stop()/update/delete, which the API handler awaits while
                            // holding the data-push state lock. 30s cap: still attempts delivery.
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                flush_batch(&target, &store, &renderer, dest.as_ref(), &mut buffer, None),
                            )
                            .await;
                        }
                        tracing::info!(target_id = %target.id, "Event-driven target stopped");
                        return;
                    }
                    result = rx.recv() => {
                        if cancel.has_changed().unwrap_or(true) {
                            if !buffer.is_empty() {
                                // [bounded teardown] the final flush used to run the FULL retry loop
                                // (endpoint timeout x retries + backoffs = minutes) with no bound - a dead
                                // endpoint wedged stop()/update/delete, which the API handler awaits while
                                // holding the data-push state lock. 30s cap: still attempts delivery.
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(30),
                                    flush_batch(&target, &store, &renderer, dest.as_ref(), &mut buffer, None),
                                )
                                .await;
                            }
                            return;
                        }
                        match result {
                            Some((event, _metadata)) => {
                                if !matches_event_type(&event, &event_types) {
                                    continue;
                                }
                                if let Some((source_id, mut value, ts, is_virtual)) = extract_event_data(&event) {
                                    if !connectivity_allowed(&event, &source_id, Some(&event_types), &target.data_filter) {
                                        continue;
                                    }
                                    let value_str = value.to_string();
                                    if matcher.should_push(&source_id, &value_str) {
                                        if is_virtual
                                            && is_duplicate_virtual(&mut recent_virtual, &source_id, &value_str, ts)
                                        {
                                            tracing::debug!(
                                                target_id = %target.id,
                                                "Deduped duplicate virtual metric (transform double-publish)"
                                            );
                                            continue;
                                        }
                                        resolve_image_urls_in_value(&mut value);
                                        if !batch_enabled {
                                            // [backpressure] Immediate delivery used to be
                                            // awaited INLINE: one dead endpoint (4 attempts ×
                                            // 30s timeout + 5/10/20s backoffs, worst case
                                            // ~12 min) stalled rx.recv() for the whole window,
                                            // the 1000-slot broadcast bus lagged, and the
                                            // telemetry being pushed was silently DROPPED —
                                            // the push subsystem lost data exactly when the
                                            // endpoint was down. Deliver in a spawned task
                                            // under a per-target in-flight cap instead: the
                                            // consumer keeps draining; when the cap is
                                            // exhausted the newest event is dropped with a
                                            // warn (visible, bounded loss — the same policy
                                            // the EventBus itself applies under lag).
                                            // NOTE: deliveries are no longer strictly
                                            // ordered per target (up to 4 concurrent) —
                                            // event N+1 can overtake N while N retries.
                                            // Consumers must tolerate reversals; state
                                            // transitions should key on timestamps, not
                                            // arrival order.
                                            // Owned permit: the spawned task outlives this
                                            // loop iteration, so the permit must be 'static.
                                            match delivery_permits.clone().try_acquire_owned() {
                                                Ok(_permit) => {
                                                    let target = target.clone();
                                                    let store = store.clone();
                                                    let renderer = renderer.clone();
                                                    let dest = dest.clone();
                                                    let cancel = cancel.clone();
                                                    let source_id = source_id.clone();
                                                    tokio::spawn(async move {
                                                        let _permit = _permit;
                                                        if let Err(e) = deliver_with_retry(
                                                            &target,
                                                            &store,
                                                            &renderer,
                                                            dest.as_ref(),
                                                            &source_id,
                                                            &value,
                                                            ts,
                                                            Some(&cancel),
                                                        ).await {
                                                            tracing::warn!(target_id = %target.id, error = %e, "Delivery failed");
                                                        }
                                                    });
                                                }
                                                Err(_) => {
                                                    if let Some(total) =
                                                        dropped_under_backpressure
                                                            .record_drop()
                                                    {
                                                        delivery_counters()
                                                            .dropped_backpressure
                                                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                                        tracing::warn!(
                                                            target_id = %target.id,
                                                            dropped_in_window = total,
                                                            in_flight_cap = DATA_PUSH_MAX_INFLIGHT_DELIVERIES,
                                                            "Push backpressure: in-flight delivery cap reached — events dropped (count covers this window)"
                                                        );
                                                    }
                                                }
                                            }
                                        } else {
                                            // Buffer for batch. Restart the interval timer on the first
                                            // event of a new batch — otherwise `flush_timer` (set at task
                                            // start or after the last flush) is already in the past once
                                            // data arrives after an idle period, so sleep_until fires at
                                            // once and splits a single uplink's events into spurious small
                                            // batches (e.g. count:7 + count:1 instead of one count:8).
                                            let was_empty = buffer.is_empty();
                                            buffer.push((source_id, value, ts));
                                            if was_empty {
                                                flush_timer = tokio::time::Instant::now() + batch_interval;
                                            }
                                            // [buffer cap] A large configured batch_size
                                            // with a high event rate (and image-inlined
                                            // values) used to grow the buffer without
                                            // bound until batch_size was reached —
                                            // memory pressure on the edge box. Flush at
                                            // a hard entry cap as well.
                                            if buffer.len() >= batch_size
                                                || buffer.len() >= DATA_PUSH_MAX_BUFFER_ENTRIES
                                            {
                                                // [backpressure] spawn, don't await: an inline
                                                // flush runs the full retry loop (endpoint
                                                // timeout × retries + backoffs — minutes on a
                                                // dead endpoint) with rx.recv() unpolled, and
                                                // the bus lagged past its buffer. Same permit
                                                // cap as the immediate path; when exhausted,
                                                // the batch waits in memory (still bounded by
                                                // MAX_BUFFER) and the next event retries.
                                                if let Ok(_permit) =
                                                    delivery_permits.clone().try_acquire_owned()
                                                {
                                                    let batch = std::mem::take(&mut buffer);
                                                    let target = target.clone();
                                                    let store = store.clone();
                                                    let renderer = renderer.clone();
                                                    let dest = dest.clone();
                                                    let cancel = cancel.clone();
                                                    tokio::spawn(async move {
                                                        let _permit = _permit; // held for the flush duration
                                                        let mut batch = batch;
                                                        flush_batch(&target, &store, &renderer, dest.as_ref(), &mut batch, Some(&cancel)).await;
                                                    });
                                                }
                                                flush_timer = tokio::time::Instant::now() + batch_interval;
                                            }
                                        }
                                    }
                                }
                            }
                            None => {
                                if !buffer.is_empty() {
                                    // [bounded teardown] the final flush used to run the FULL retry loop
                                    // (endpoint timeout x retries + backoffs = minutes) with no bound - a dead
                                    // endpoint wedged stop()/update/delete, which the API handler awaits while
                                    // holding the data-push state lock. 30s cap: still attempts delivery.
                                    let _ = tokio::time::timeout(
                                        std::time::Duration::from_secs(30),
                                        flush_batch(&target, &store, &renderer, dest.as_ref(), &mut buffer, None),
                                    )
                                    .await;
                                }
                                return;
                            }
                        }
                    }
                    _ = tokio::time::sleep_until(flush_timer), if batch_enabled && !buffer.is_empty() => {
                        // [backpressure] same as the batch-full branch: the
                        // interval flush must not run the retry loop inline
                        // or a slow endpoint stalls event consumption.
                        match delivery_permits.clone().try_acquire_owned() { Ok(_permit) => {
                            let batch = std::mem::take(&mut buffer);
                            let target = target.clone();
                            let store = store.clone();
                            let renderer = renderer.clone();
                            let dest = dest.clone();
                            let cancel = cancel.clone();
                            tokio::spawn(async move {
                                let _permit = _permit;
                                let mut batch = batch;
                                flush_batch(&target, &store, &renderer, dest.as_ref(), &mut batch, Some(&cancel)).await;
                            });
                            // Advance the timer ONLY when a flush actually
                            // went out — resetting it on a saturated permit
                            // cap silently dropped the whole interval's
                            // events (buffer kept them, but the next attempt
                            // was a full interval away).
                            flush_timer = tokio::time::Instant::now() + batch_interval;
                        } _ => {
                            // Permit cap saturated: retry shortly, keeping
                            // the buffered events (drop policy stays with
                            // the buffer cap).
                            flush_timer = tokio::time::Instant::now()
                                + std::time::Duration::from_secs(2);
                        }}
                    }
                }
            }
        })
    }

    fn spawn_interval(
        &self,
        target: PushTarget,
        interval_secs: u64,
        mut cancel: tokio::sync::watch::Receiver<bool>,
    ) -> tokio::task::JoinHandle<()> {
        let event_bus = self.event_bus.clone();
        let store = self.store.clone();
        let renderer = self.renderer.clone();

        tokio::spawn(async move {
            let Some(bus) = event_bus else {
                tracing::warn!(target_id = %target.id, "No event bus available for interval target");
                return;
            };

            let dest: std::sync::Arc<dyn crate::targets::PushDestination> = match create_destination(
                &target.target_type,
                &target.config,
            ) {
                Ok(d) => std::sync::Arc::from(d),
                Err(e) => {
                    tracing::error!(target_id = %target.id, error = %e, "Failed to create destination");
                    return;
                }
            };

            let mut rx = bus.subscribe();
            let mut matcher = DataSourceMatcher::new(target.data_filter.clone());
            let mut buffer: Vec<(String, serde_json::Value, i64)> = Vec::new();
            let flush_interval = std::time::Duration::from_secs(interval_secs);
            // Per-target dedup of transform's double-published virtual metrics.
            let mut recent_virtual: std::collections::HashMap<
                (String, String, i64),
                tokio::time::Instant,
            > = std::collections::HashMap::new();

            tracing::info!(target_id = %target.id, interval_secs, "Interval push target started");

            // Use interval as flush timer; collect events between ticks
            let mut flush_timer = tokio::time::interval(flush_interval);
            // Skip the first immediate tick
            flush_timer.tick().await;

            loop {
                tokio::select! {
                    _ = cancel.changed() => {
                        // Flush remaining buffer before stopping
                        if !buffer.is_empty() {
                            // [bounded teardown] the final flush used to run the FULL retry loop
                            // (endpoint timeout x retries + backoffs = minutes) with no bound - a dead
                            // endpoint wedged stop()/update/delete, which the API handler awaits while
                            // holding the data-push state lock. 30s cap: still attempts delivery.
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(30),
                                flush_batch(&target, &store, &renderer, dest.as_ref(), &mut buffer, None),
                            )
                            .await;
                        }
                        tracing::info!(target_id = %target.id, "Interval target stopped");
                        return;
                    }
                    result = rx.recv() => {
                        if cancel.has_changed().unwrap_or(true) {
                            if !buffer.is_empty() {
                                // [bounded teardown] the final flush used to run the FULL retry loop
                                // (endpoint timeout x retries + backoffs = minutes) with no bound - a dead
                                // endpoint wedged stop()/update/delete, which the API handler awaits while
                                // holding the data-push state lock. 30s cap: still attempts delivery.
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_secs(30),
                                    flush_batch(&target, &store, &renderer, dest.as_ref(), &mut buffer, None),
                                )
                                .await;
                            }
                            return;
                        }
                        if let Some((event, _metadata)) = result
                            && let Some((source_id, mut value, ts, is_virtual)) = extract_event_data(&event) {
                                if !connectivity_allowed(&event, &source_id, None, &target.data_filter) {
                                    continue;
                                }
                                let value_str = value.to_string();
                                if matcher.should_push(&source_id, &value_str) {
                                    if is_virtual
                                        && is_duplicate_virtual(&mut recent_virtual, &source_id, &value_str, ts)
                                    {
                                        continue;
                                    }
                                    resolve_image_urls_in_value(&mut value);
                                    // [bounded buffer] the entry cap used to be
                                    // enforced ONLY on the batch-enabled branch;
                                    // an interval target (e.g. 3600s) under high
                                    // event rates with a slow endpoint grew this
                                    // buffer without bound. Same policy as the
                                    // in-flight cap: drop the NEWEST event with a
                                    // warn — visible, bounded loss.
                                    if buffer.len() >= DATA_PUSH_MAX_BUFFER_ENTRIES {
                                        tracing::warn!(
                                            target_id = %target.id,
                                            cap = DATA_PUSH_MAX_BUFFER_ENTRIES,
                                            "Push buffer at cap for interval target — dropping newest event"
                                        );
                                    } else {
                                        buffer.push((source_id, value, ts));
                                    }
                                }
                            }
                    }
                    _ = flush_timer.tick() => {
                        // [backpressure] the flush must not run the retry
                        // ladder inline: a dead endpoint's timeouts+backoffs
                        // would stall this target's event consumption and
                        // lag the bus — the exact failure the immediate path
                        // fixed. Spawn under the shared delivery-permit cap;
                        // events keep buffering for the next tick if the cap
                        // is saturated.
                        if !buffer.is_empty() {
                            tracing::debug!(target_id = %target.id, count = buffer.len(), "Interval flush");
                            let batch = std::mem::take(&mut buffer);
                            let target_c = target.clone();
                            let store_c = store.clone();
                            let renderer_c = renderer.clone();
                            let dest_c = dest.clone();
                            let cancel_c = cancel.clone();
                            match delivery_permits().try_acquire() { Ok(_permit) => {
                                tokio::spawn(async move {
                                    let _permit = _permit;
                                    let mut batch = batch;
                                    flush_batch(
                                        &target_c,
                                        &store_c,
                                        &renderer_c,
                                        dest_c.as_ref(),
                                        &mut batch,
                                        Some(&cancel_c),
                                    )
                                    .await;
                                });
                            } _ => {
                                // Cap saturated: put the events back so the
                                // next tick retries (drop policy stays with
                                // the buffer cap, not the permit cap).
                                buffer = batch;
                            }}
                        }
                    }
                }
            }
        })
    }
}

fn is_connectivity_event(event: &neomind_core::NeoMindEvent) -> bool {
    matches!(
        event,
        neomind_core::NeoMindEvent::DeviceOnline { .. }
            | neomind_core::NeoMindEvent::DeviceOffline { .. }
            | neomind_core::NeoMindEvent::DeviceTransportOnline { .. }
            | neomind_core::NeoMindEvent::DeviceTransportOffline { .. }
    )
}

fn pattern_matches(pattern: &str, source_id: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        source_id.starts_with(prefix)
    } else {
        source_id.starts_with(pattern) || source_id == pattern
    }
}

fn filter_explicitly_targets_connectivity(filter: &DataSourceFilter, source_id: &str) -> bool {
    let required = if source_id.ends_with(":__online") {
        "__online"
    } else if source_id.ends_with(":__transport_connected") {
        "__transport_connected"
    } else {
        return false;
    };
    filter
        .source_patterns
        .iter()
        .any(|p| p.contains(required) && pattern_matches(p, source_id))
}

/// Connectivity lifecycle events (`__online`, `__transport_connected`) are opt-in
/// so legacy targets using `event_types: []` or wildcard `device:*` do not
/// unexpectedly receive status-transition payloads unless configured to.
fn connectivity_allowed(
    event: &neomind_core::NeoMindEvent,
    source_id: &str,
    event_types: Option<&[String]>,
    filter: &DataSourceFilter,
) -> bool {
    if !is_connectivity_event(event) {
        return true;
    }
    if event_types.is_some_and(|types| !types.is_empty()) {
        return true;
    }
    filter_explicitly_targets_connectivity(filter, source_id)
}

/// Check if a NeoMindEvent matches any of the requested event types.
fn matches_event_type(event: &neomind_core::NeoMindEvent, event_types: &[String]) -> bool {
    if event_types.is_empty() {
        return true;
    }
    let type_name = match event {
        neomind_core::NeoMindEvent::DeviceMetric { .. } => "device_metric",
        neomind_core::NeoMindEvent::DeviceOnline { .. } => "device_online",
        neomind_core::NeoMindEvent::DeviceOffline { .. } => "device_offline",
        neomind_core::NeoMindEvent::DeviceTransportOnline { .. } => "device_transport_online",
        neomind_core::NeoMindEvent::DeviceTransportOffline { .. } => "device_transport_offline",
        neomind_core::NeoMindEvent::ExtensionOutput { .. } => "extension_output",
        neomind_core::NeoMindEvent::AlertCreated { .. } => "alert_created",
        _ => return false,
    };
    event_types.iter().any(|t| t == type_name)
}

/// Convert MetricValue to serde_json::Value (raw — no image resolution here).
/// `/api/images/` URLs are resolved to base64 data URLs AFTER the source filter
/// by [`resolve_image_urls_in_value`], so targets filtering on non-image
/// sources never pay the disk read + base64 encode.
fn metric_to_json(value: &neomind_core::MetricValue) -> serde_json::Value {
    match value {
        neomind_core::MetricValue::Float(f) => json!(*f),
        neomind_core::MetricValue::Integer(i) => json!(*i),
        neomind_core::MetricValue::Boolean(b) => json!(*b),
        neomind_core::MetricValue::String(s) => json!(s),
        neomind_core::MetricValue::Json(v) => v.clone(),
    }
}

/// Resolve the NeoMind data directory (env override, else cwd-relative "data").
fn data_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(
        std::env::var("NEOMIND_DATA_DIR").unwrap_or_else(|_| "data".to_string()),
    )
}

/// Walk a JSON value in place and rewrite any `/api/images/` strings to
/// self-contained `data:` base64 URLs. Covers both top-level String metrics and
/// image URLs nested inside a Json object/array. Applied post-filter so the
/// source matcher and change-dedup compare the short URL, not a multi-MB blob.
pub(crate) fn resolve_image_urls_in_value(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(s) if s.starts_with("/api/images/") => {
            if let Some(data_url) =
                neomind_devices::image_storage::resolve_internal_image_to_data_url(s, &data_dir())
            {
                *s = data_url;
            }
        }
        serde_json::Value::Array(arr) => {
            for v in arr {
                resolve_image_urls_in_value(v);
            }
        }
        serde_json::Value::Object(map) => {
            for v in map.values_mut() {
                resolve_image_urls_in_value(v);
            }
        }
        _ => {}
    }
}

/// Extract data from a NeoMindEvent for push delivery.
fn extract_event_data(
    event: &neomind_core::NeoMindEvent,
) -> Option<(String, serde_json::Value, i64, bool)> {
    // The 4th element is `is_virtual` (true for transform-produced metrics).
    // transform double-publishes each virtual metric under `transform:{id}` and
    // `device:{id}` (so device-namespace filters can see them); the scheduler
    // uses this flag to dedup wide filters that would otherwise match both.
    match event {
        neomind_core::NeoMindEvent::DeviceMetric {
            device_id,
            metric,
            value,
            timestamp,
            is_virtual,
            ..
        } => {
            // Preserve canonical namespaces (`ai:{agent_id}`, `transform:{id}`, `extension:{id}`,
            // `system:{scope}`, `device:{id}` alias from VirtualMetricPublisher) instead of
            // double-prefixing `device:`.
            let source_id = if device_id.starts_with("ai:")
                || device_id.starts_with("transform:")
                || device_id.starts_with("extension:")
                || device_id.starts_with("system:")
                || device_id.starts_with("device:")
            {
                format!("{}:{}", device_id, metric)
            } else {
                format!("device:{}:{}", device_id, metric)
            };
            let val = metric_to_json(value);
            Some((source_id, val, *timestamp, is_virtual.unwrap_or(false)))
        }
        neomind_core::NeoMindEvent::ExtensionOutput {
            extension_id,
            output_name,
            value,
            timestamp,
            ..
        } => {
            let source_id = format!("extension:{}:{}", extension_id, output_name);
            let val = metric_to_json(value);
            Some((source_id, val, *timestamp, false))
        }
        neomind_core::NeoMindEvent::DeviceOnline {
            device_id,
            timestamp,
            ..
        } => Some((
            format!("device:{}:__online", device_id),
            json!(1),
            *timestamp,
            false,
        )),
        neomind_core::NeoMindEvent::DeviceOffline {
            device_id,
            timestamp,
            ..
        } => Some((
            format!("device:{}:__online", device_id),
            json!(0),
            *timestamp,
            false,
        )),
        neomind_core::NeoMindEvent::DeviceTransportOnline {
            device_id,
            timestamp,
            ..
        } => Some((
            format!("device:{}:__transport_connected", device_id),
            json!(1),
            *timestamp,
            false,
        )),
        neomind_core::NeoMindEvent::DeviceTransportOffline {
            device_id,
            timestamp,
            ..
        } => Some((
            format!("device:{}:__transport_connected", device_id),
            json!(0),
            *timestamp,
            false,
        )),
        neomind_core::NeoMindEvent::AlertCreated {
            alert_id,
            title,
            severity,
            message,
            timestamp,
        } => Some((
            format!("alert:{}", alert_id),
            json!({
                "alert_id": alert_id,
                "title": title,
                "severity": severity,
                "message": message,
            }),
            *timestamp,
            false,
        )),
        _ => None,
    }
}

/// Window for deduping transform's double-publish of virtual metrics. The two
/// events are emitted back-to-back from the same transform run, so a few
/// seconds is plenty.
const VIRTUAL_DEDUP_WINDOW_SECS: u64 = 5;

/// Returns `true` (without recording) if this `(source, value, ts)` virtual metric was
/// already seen within the dedup window — i.e. the second copy of a transform
/// double-publish that a wide filter (`*` / `device:*`) matched twice.
/// Otherwise records it and returns `false`. Keeps the map bounded.
/// Extract `(namespace, metric)` from a canonical `ns:id:metric` source string.
fn split_canonical_source(source_id: &str) -> Option<(&str, &str)> {
    let (ns, rest) = source_id.split_once(':')?;
    let (_, metric) = rest.split_once(':')?;
    Some((ns, metric))
}

fn is_duplicate_virtual(
    recent: &mut std::collections::HashMap<(String, String, i64), tokio::time::Instant>,
    source_id: &str,
    value_str: &str,
    ts: i64,
) -> bool {
    let now = tokio::time::Instant::now();
    let window = std::time::Duration::from_secs(VIRTUAL_DEDUP_WINDOW_SECS);
    // Key includes source_id: two DIFFERENT virtual metrics (different
    // devices/transforms) publishing the same serialized value within the
    // same second-granularity timestamp used to collide and the second was
    // silently dropped.
    let key = (source_id.to_string(), value_str.to_string(), ts);
    if let Some(seen) = recent.get(&key)
        && now.duration_since(*seen) < window
    {
        return true;
    }

    // VirtualMetricPublisher double-publishes each transform output: first as
    // `transform:{tid}:{metric}`, then as alias `device:{dev_id}:{metric}`.
    // Cross-namespace dedup only bridges `transform:` → `device:` for the same
    // `(metric, value, ts)` so distinct devices never collide with each other.
    if let Some((ns, metric)) = split_canonical_source(source_id) {
        let alias_key = (
            format!("__transform_alias__:{metric}"),
            value_str.to_string(),
            ts,
        );
        if ns == "device" {
            if let Some(seen) = recent.remove(&alias_key)
                && now.duration_since(seen) < window
            {
                return true;
            }
        } else if ns == "transform" {
            recent.insert(alias_key, now);
        }
    }

    recent.insert(key, now);
    if recent.len() > 512 {
        recent.retain(|_, t| now.duration_since(*t) < window);
    }
    false
}

/// Deliver data with retry logic.
///
/// Default backoff (seconds) when a target is rate-limited (429/503) and the
/// server didn't send `Retry-After`. Long enough to let a throttled endpoint
/// recover instead of piling on with the normal exponential backoff.
const DEFAULT_429_BACKOFF_SECS: u64 = 60;

/// `cancel` — when `Some`, the inter-retry backoff sleeps are racing against
/// this watch receiver. As soon as the receiver observes a change, the
/// in-flight retry loop aborts and the function returns `Err`. This lets
/// `PushScheduler::stop` interrupt a target stuck in a long backoff tail
/// instead of blocking the stop call for the full backoff sum.
#[allow(clippy::too_many_arguments)]
async fn deliver_with_retry(
    target: &PushTarget,
    store: &DataPushStore,
    renderer: &TemplateRenderer,
    dest: &dyn crate::targets::PushDestination,
    source_id: &str,
    value: &serde_json::Value,
    timestamp: i64,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> Result<()> {
    let ctx = TemplateContext {
        source_id: source_id.to_string(),
        value: value.clone(),
        timestamp,
    };

    let payload = renderer.render(&target.template, &ctx)?;

    let log_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().timestamp();

    let mut log = DeliveryLog {
        id: log_id,
        target_id: target.id.clone(),
        status: DeliveryStatus::Pending,
        data_source_id: source_id.to_string(),
        payload_sent: payload.clone(),
        response: None,
        attempts: 0,
        created_at: now,
        completed_at: None,
        error: None,
    };

    let max_retries = target.retry_config.max_retries;
    let mut backoff = target.retry_config.backoff_secs;

    for attempt in 0..=max_retries {
        log.attempts = attempt + 1;
        match dest.send(&payload).await {
            Ok(()) => {
                log.status = DeliveryStatus::Success;
                log.completed_at = Some(chrono::Utc::now().timestamp());
                record_delivery_outcome(log.status.clone());
                if let Err(e) = store.save_delivery_log(&log) {
                    tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                }
                tracing::debug!(target_id = %target.id, attempt, "Delivery successful");
                return Ok(());
            }
            Err(e) => {
                // Rate-limiting (429/503) gets a long, fixed backoff honoring
                // Retry-After; permanent client errors (non-408/429 4xx) fail
                // fast without burning backoff/permits; other transient failures
                // use the configured exponential backoff.
                let (effective_backoff, rate_limited, is_permanent) = match &e {
                    crate::targets::DeliveryError::RateLimited { retry_after } => {
                        let secs = retry_after
                            .map(|d| d.as_secs())
                            .unwrap_or(DEFAULT_429_BACKOFF_SECS);
                        (secs, true, false)
                    }
                    crate::targets::DeliveryError::Permanent(_) => (0, false, true),
                    crate::targets::DeliveryError::Other(_) => (
                        backoff.min(target.retry_config.max_backoff_secs),
                        false,
                        false,
                    ),
                };
                log.error = Some(scrub_credentials(&e.to_string()));
                if !is_permanent && attempt < max_retries {
                    log.status = DeliveryStatus::Retrying;
                    record_delivery_outcome(log.status.clone());
                    if let Err(e) = store.save_delivery_log(&log) {
                        tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                    }
                    tracing::warn!(
                        target_id = %target.id,
                        attempt,
                        backoff_secs = effective_backoff,
                        rate_limited,
                        error = %e,
                        "Delivery failed, retrying"
                    );
                    if sleep_or_cancel(std::time::Duration::from_secs(effective_backoff), cancel)
                        .await
                    {
                        log.status = DeliveryStatus::Failed;
                        log.error = Some(scrub_credentials(&format!(
                            "Cancelled during retry backoff: {}",
                            e
                        )));
                        log.completed_at = Some(chrono::Utc::now().timestamp());
                        record_delivery_outcome(log.status.clone());
                        if let Err(e) = store.save_delivery_log(&log) {
                            tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                        }
                        tracing::info!(
                            target_id = %target.id,
                            attempt,
                            "Delivery retry aborted by stop signal"
                        );
                        return Err(anyhow::anyhow!("Cancelled during retry backoff: {}", e));
                    }
                    if !rate_limited {
                        backoff = backoff.saturating_mul(2);
                    }
                } else {
                    log.status = DeliveryStatus::Failed;
                    log.completed_at = Some(chrono::Utc::now().timestamp());
                    record_delivery_outcome(log.status.clone());
                    if let Err(e) = store.save_delivery_log(&log) {
                        tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                    }
                    return Err(anyhow::Error::new(e));
                }
            }
        }
    }

    Err(anyhow::anyhow!("Max retries exceeded"))
}

/// Sleep for `dur`, returning early when `cancel` observes a value change.
/// Returns `true` if cancelled (returned via the watch), `false` on natural
/// completion. When `cancel` is `None`, this is a plain sleep.
async fn sleep_or_cancel(
    dur: std::time::Duration,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) -> bool {
    let Some(rx) = cancel else {
        tokio::time::sleep(dur).await;
        return false;
    };
    // Use a borrowed clone of the watch receiver so the parent's
    // last_observed version is untouched (cloning a Receiver creates an
    // independent version cursor).
    let mut rx = rx.clone();
    tokio::select! {
        _ = tokio::time::sleep(dur) => false,
        _ = rx.changed() => true,
    }
}

/// Build a nested batch payload grouped by source:
/// `{ batch, format, count, timestamp, items: [{ source_type, id, data }] }`.
///
/// Events sharing the same `(source_type, id)` are merged into one item whose
/// `data` holds that source's metric values, nested by splitting the
/// `source_id` field part on `.` (reversing the flattening applied at ingestion
/// by `unified_extractor` — e.g. `device:9999:values.devName` → item
/// `{source_type:"device", id:"9999", data:{values:{devName:...}}}`). The
/// top-level `timestamp` is the newest event ts in the batch.
fn build_nested_batch_payload(buffer: &[(String, serde_json::Value, i64)]) -> serde_json::Value {
    // Ordered unique (source_type, id) → merged `data`, preserving first-seen order.
    let mut order: Vec<(String, String)> = Vec::new();
    let mut datas: Vec<serde_json::Value> = Vec::new();
    let mut index: HashMap<(String, String), usize> = HashMap::new();
    let mut global_max_ts: i64 = 0;

    for (source_id, value, ts) in buffer.iter() {
        if (neomind_storage::timestamp_sort_key(*ts), *ts)
            > (
                neomind_storage::timestamp_sort_key(global_max_ts),
                global_max_ts,
            )
        {
            global_max_ts = *ts;
        }
        // source_id = "{type}:{id}:{field}" → at most 3 colon-separated parts.
        let mut parts = source_id.splitn(3, ':');
        let type_ = parts.next().unwrap_or("unknown").to_string();
        let id = parts.next().unwrap_or_default().to_string();
        let field = parts.next().unwrap_or_default();
        let key = (type_, id);

        let i = match index.get(&key) {
            Some(&i) => i,
            None => {
                let i = datas.len();
                index.insert(key.clone(), i);
                order.push(key);
                datas.push(serde_json::Value::Object(serde_json::Map::new()));
                i
            }
        };

        // The field may itself be a dotted path (`values.devName`) — split to nest.
        let segs: Vec<&str> = field.split('.').filter(|s| !s.is_empty()).collect();
        if !segs.is_empty() {
            let chain = build_nested_chain(&segs, value.clone());
            merge_json(&mut datas[i], chain);
        } else {
            // No field path (only type:id) — stash the raw value under a reserved leaf.
            merge_json(&mut datas[i], json!({ "_value": value.clone() }));
        }
    }

    let items: Vec<serde_json::Value> = order
        .into_iter()
        .zip(datas)
        .map(|((type_, id), data)| {
            json!({
                "source_type": type_,
                "id": id,
                "data": data,
            })
        })
        .collect();

    json!({
        "batch": true,
        "format": "nested",
        "count": buffer.len(),
        "timestamp": global_max_ts,
        "items": items,
    })
}

/// Build a single nested chain from a path + leaf value:
/// `[a, b, c]` + v → `{ a: { b: { c: v } } }`.
fn build_nested_chain(segs: &[&str], value: serde_json::Value) -> serde_json::Value {
    if let Some((first, rest)) = segs.split_first() {
        let mut m = serde_json::Map::new();
        m.insert((*first).to_string(), build_nested_chain(rest, value));
        serde_json::Value::Object(m)
    } else {
        value
    }
}

/// Recursively merge `src` into `dst`: objects merged key-by-key, scalars overwritten.
fn merge_json(dst: &mut serde_json::Value, src: serde_json::Value) {
    match (dst, src) {
        (serde_json::Value::Object(d), serde_json::Value::Object(s)) => {
            for (k, v) in s {
                merge_json(d.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }
        (dst, src) => *dst = src,
    }
}

/// True if the metric is the `_raw` whole-payload dump (source_id field == `_raw`).
fn is_raw_metric(source_id: &str) -> bool {
    source_id
        .rsplit_once(':')
        .map(|(_, field)| field == "_raw")
        .unwrap_or(false)
}

/// Flush a batch of buffered events as a single aggregated payload.
///
/// `cancel` semantics mirror [`deliver_with_retry`]: when `Some`, an
/// in-flight backoff is aborted on stop. The final-flush call paths inside
/// the `select!` cancel arms pass `None` because the task is already
/// tearing down and we want the flush to complete unconditionally.
async fn flush_batch(
    target: &PushTarget,
    store: &DataPushStore,
    renderer: &TemplateRenderer,
    dest: &dyn crate::targets::PushDestination,
    buffer: &mut Vec<(String, serde_json::Value, i64)>,
    cancel: Option<&tokio::sync::watch::Receiver<bool>>,
) {
    if buffer.is_empty() {
        return;
    }

    // `_raw` is a storage/debug dump of the whole payload (huge for cameras,
    // and redundant when structured metrics are also emitted) — not useful in
    // push output, so drop it before building the payload.
    buffer.retain(|(source_id, _, _)| !is_raw_metric(source_id));
    if buffer.is_empty() {
        return;
    }

    let count = buffer.len();
    let source_ids: Vec<&str> = buffer.iter().map(|(s, _, _)| s.as_str()).collect();

    let payload_str = match target.batch_config.format {
        BatchFormat::Nested => {
            let nested = build_nested_batch_payload(buffer);
            serde_json::to_string(&nested).unwrap_or_default()
        }
        BatchFormat::Flat => {
            let items: Vec<serde_json::Value> = buffer
                .iter()
                .map(|(source_id, value, ts)| {
                    let ctx = TemplateContext {
                        source_id: source_id.clone(),
                        value: value.clone(),
                        timestamp: *ts,
                    };
                    // Try to render each item; fall back to raw JSON
                    renderer
                        .render(&target.template, &ctx)
                        .ok()
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_else(
                            || json!({"source_id": source_id, "value": value, "timestamp": ts}),
                        )
                })
                .collect();
            let batch_payload = json!({
                "batch": true,
                "count": count,
                "items": items,
            });
            serde_json::to_string(&batch_payload).unwrap_or_default()
        }
    };

    let log_id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().timestamp();

    let mut log = DeliveryLog {
        id: log_id,
        target_id: target.id.clone(),
        status: DeliveryStatus::Pending,
        data_source_id: source_ids.join(","),
        payload_sent: payload_str.clone(),
        response: None,
        attempts: 0,
        created_at: now,
        completed_at: None,
        error: None,
    };

    let max_retries = target.retry_config.max_retries;
    let mut backoff = target.retry_config.backoff_secs;

    for attempt in 0..=max_retries {
        log.attempts = attempt + 1;
        match dest.send(&payload_str).await {
            Ok(()) => {
                log.status = DeliveryStatus::Success;
                log.completed_at = Some(chrono::Utc::now().timestamp());
                record_delivery_outcome(log.status.clone());
                if let Err(e) = store.save_delivery_log(&log) {
                    tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                }
                tracing::debug!(
                    target_id = %target.id,
                    batch_count = count,
                    attempt,
                    "Batch delivery successful"
                );
                buffer.clear();
                return;
            }
            Err(e) => {
                // Rate-limiting (429/503) backs off long (Retry-After / default);
                // permanent client errors fail fast without burning backoff/permits;
                // other transient failures use the configured exponential backoff.
                let (effective_backoff, rate_limited, is_permanent) = match &e {
                    crate::targets::DeliveryError::RateLimited { retry_after } => {
                        let secs = retry_after
                            .map(|d| d.as_secs())
                            .unwrap_or(DEFAULT_429_BACKOFF_SECS);
                        (secs, true, false)
                    }
                    crate::targets::DeliveryError::Permanent(_) => (0, false, true),
                    crate::targets::DeliveryError::Other(_) => (
                        backoff.min(target.retry_config.max_backoff_secs),
                        false,
                        false,
                    ),
                };
                log.error = Some(scrub_credentials(&e.to_string()));
                if !is_permanent && attempt < max_retries {
                    log.status = DeliveryStatus::Retrying;
                    record_delivery_outcome(log.status.clone());
                    if let Err(e) = store.save_delivery_log(&log) {
                        tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                    }
                    tracing::warn!(
                        target_id = %target.id,
                        batch_count = count,
                        attempt,
                        backoff_secs = effective_backoff,
                        rate_limited,
                        error = %e,
                        "Batch delivery failed, retrying"
                    );
                    if sleep_or_cancel(std::time::Duration::from_secs(effective_backoff), cancel)
                        .await
                    {
                        log.status = DeliveryStatus::Failed;
                        log.error = Some(scrub_credentials(&format!(
                            "Cancelled during retry backoff: {}",
                            e
                        )));
                        log.completed_at = Some(chrono::Utc::now().timestamp());
                        record_delivery_outcome(log.status.clone());
                        if let Err(e) = store.save_delivery_log(&log) {
                            tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                        }
                        tracing::info!(
                            target_id = %target.id,
                            batch_count = count,
                            attempt,
                            "Batch delivery retry aborted by stop signal"
                        );
                        buffer.clear();
                        return;
                    }
                    if !rate_limited {
                        backoff = backoff.saturating_mul(2);
                    }
                } else {
                    log.status = DeliveryStatus::Failed;
                    log.completed_at = Some(chrono::Utc::now().timestamp());
                    record_delivery_outcome(log.status.clone());
                    if let Err(e) = store.save_delivery_log(&log) {
                        tracing::warn!(target: "neomind::data_push", error = %e, "Delivery-log persist failed — audit trail diverges from actual delivery state");
                    }
                    tracing::warn!(
                        target_id = %target.id,
                        batch_count = count,
                        attempts = log.attempts,
                        non_retryable = is_permanent,
                        error = %e,
                        "Batch delivery failed"
                    );
                    buffer.clear();
                    return;
                }
            }
        }
    }

    buffer.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_dedup_skips_second_copy_within_window() {
        let mut recent = std::collections::HashMap::new();
        // First copy of a virtual metric → recorded, not a duplicate.
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-1",
            1000
        ));
        // Second copy (same source + value + ts, transform double-publish) → duplicate.
        assert!(is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-1",
            1000
        ));
        // Different value at same ts → not a duplicate (different metric).
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-2",
            1000
        ));
        // Different SOURCE, same value + ts → not a duplicate (the old key
        // collided distinct metrics that happened to serialize identically).
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:b",
            "value-1",
            1000
        ));
        // Same value at different ts → not a duplicate (different frame).
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-1",
            2000
        ));
        // Those new (source, value, ts) keys got recorded; their repeats are dups.
        assert!(is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-2",
            1000
        ));
        assert!(is_duplicate_virtual(
            &mut recent,
            "device:a",
            "value-1",
            2000
        ));
    }
    use serde_json::json;

    #[test]
    fn test_nested_batch_payload_groups_sources_into_items() {
        let buffer = vec![
            (
                "device:9999:values.devName".to_string(),
                json!("NE101"),
                1784187637,
            ),
            (
                "device:9999:values.battery".to_string(),
                json!(84),
                1784187637,
            ),
            (
                "device:9999:ts".to_string(),
                json!(1740640441620_i64),
                1784187637,
            ),
            (
                "extension:weather:temp".to_string(),
                json!(25.5),
                1784187640,
            ),
        ];
        let payload = build_nested_batch_payload(&buffer);
        assert_eq!(payload["batch"], json!(true));
        assert_eq!(payload["format"], json!("nested"));
        assert_eq!(payload["count"], json!(4));
        // top-level timestamp = newest event ts
        assert_eq!(payload["timestamp"], json!(1784187640));

        let items = payload["items"].as_array().unwrap();
        assert_eq!(items.len(), 2); // two distinct sources

        // device 9999: source_type/id as explicit fields; field path split on '.'
        assert_eq!(items[0]["source_type"], json!("device"));
        assert_eq!(items[0]["id"], json!("9999"));
        assert_eq!(items[0]["data"]["values"]["devName"], json!("NE101"));
        assert_eq!(items[0]["data"]["values"]["battery"], json!(84));
        assert_eq!(items[0]["data"]["ts"], json!(1740640441620_i64));

        // extension source is a separate item
        assert_eq!(items[1]["source_type"], json!("extension"));
        assert_eq!(items[1]["id"], json!("weather"));
        assert_eq!(items[1]["data"]["temp"], json!(25.5));
    }

    #[test]
    fn test_nested_batch_payload_merges_same_source_into_one_item() {
        let buffer = vec![
            ("device:1:a".to_string(), json!(1), 100),
            ("device:1:b".to_string(), json!(2), 200),
        ];
        let payload = build_nested_batch_payload(&buffer);
        let items = payload["items"].as_array().unwrap();
        assert_eq!(items.len(), 1); // same source → one item
        assert_eq!(items[0]["data"]["a"], json!(1));
        assert_eq!(items[0]["data"]["b"], json!(2));
        assert_eq!(payload["timestamp"], json!(200));
    }

    #[test]
    fn test_nested_batch_payload_duplicate_path_last_wins() {
        let buffer = vec![
            ("device:1:v".to_string(), json!(1), 100),
            ("device:1:v".to_string(), json!(2), 200),
        ];
        let payload = build_nested_batch_payload(&buffer);
        assert_eq!(payload["items"][0]["data"]["v"], json!(2));
    }

    #[test]
    fn test_batch_format_default_is_flat() {
        assert_eq!(BatchConfig::default().format, BatchFormat::Flat);
    }

    #[test]
    fn test_is_raw_metric_detects_raw_dump() {
        assert!(is_raw_metric("device:9999:_raw"));
        assert!(is_raw_metric("extension:weather:_raw"));
        // ordinary fields are not the raw dump
        assert!(!is_raw_metric("device:9999:values.devName"));
        assert!(!is_raw_metric("device:9999:ts"));
        // a dotted field that merely ends in _raw is not the raw dump
        assert!(!is_raw_metric("device:9999:values._raw"));
    }

    // ======================= scheduler-loop integration =======================
    //
    // The pure-function tests above can't see the two timing behaviors that
    // actually break in production: the interval cadence (buffer flushes on
    // tick, not on event) and bounded teardown (stop() flushes the remainder
    // instead of dropping it). Real time with a 1s interval — a paused clock
    // proved incompatible with the real-socket HTTP delivery under the
    // current-thread test runtime.

    use std::sync::{Arc as StdArc, Mutex as StdMutex};

    /// Minimal HTTP sink: accepts any number of POSTs, records bodies,
    /// always answers 200. Real network — lets reqwest do real work under
    /// the paused tokio clock.
    async fn spawn_sink() -> (
        std::net::SocketAddr,
        StdArc<StdMutex<Vec<String>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let bodies: StdArc<StdMutex<Vec<String>>> = StdArc::new(StdMutex::new(Vec::new()));
        let bodies_for_task = bodies.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let bodies = bodies_for_task.clone();
                tokio::spawn(async move {
                    use tokio::io::{AsyncReadExt, AsyncWriteExt};
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    // read headers
                    let header_end = loop {
                        let n = sock.read(&mut chunk).await.ok()?;
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = find_header_end(&buf) {
                            break pos;
                        }
                        chunk = [0u8; 4096];
                    };
                    let headers = String::from_utf8_lossy(&buf[..header_end]).to_string();
                    let content_length: usize = headers
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    while buf.len() < header_end + content_length {
                        let n = sock.read(&mut chunk).await.ok()?;
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        chunk = [0u8; 4096];
                    }
                    let body = buf[header_end..].to_vec();
                    bodies
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&body).to_string());
                    sock.write_all("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok".as_bytes())
                        .await
                        .ok();
                    Some(())
                });
            }
        });
        (addr, bodies, handle)
    }

    fn find_header_end(buf: &[u8]) -> Option<usize> {
        buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
    }

    fn interval_target(addr: std::net::SocketAddr, interval_secs: u64) -> PushTarget {
        PushTarget {
            id: "t-1".to_string(),
            name: "interval test".to_string(),
            enabled: true,
            target_type: PushTargetType::Webhook,
            config: serde_json::json!({ "url": format!("http://{addr}/hook") }),
            schedule: PushSchedule::Interval { interval_secs },
            data_filter: DataSourceFilter {
                source_patterns: vec![],
                only_changes: false,
            },
            template: None,
            retry_config: RetryConfig::default(),
            batch_config: BatchConfig::default(),
            created_at: 0,
            updated_at: 0,
        }
    }

    /// Real-time-bounded wait for the sink.
    async fn wait_for_sink(bodies: &StdArc<StdMutex<Vec<String>>>, min: usize) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if bodies.lock().unwrap().len() >= min {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "sink did not receive {min} bodies in 10s real time; got {:?}",
                bodies.lock().unwrap()
            );
            tokio::task::yield_now().await;
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[tokio::test]
    async fn interval_target_flushes_on_tick_and_stop_flushes_remainder() {
        let (addr, bodies, _sink) = spawn_sink().await;
        let store = Arc::new(crate::store::DataPushStore::memory().unwrap());
        let bus = Arc::new(neomind_core::EventBus::new());
        let scheduler = PushScheduler::new(
            store,
            Some(bus.clone()),
            Arc::new(crate::template::TemplateRenderer::new()),
        );

        scheduler.start(interval_target(addr, 1)).await.unwrap();

        // Warm-up: the spawned task must run its sync prefix through
        // bus.subscribe() before the publish — a publish before subscribe
        // is silently dropped (broadcast bus, no late delivery). A short
        // real sleep is the deterministic way under the current-thread
        // test runtime.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        bus.publish(neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "d1".to_string(),
            metric: "temp".to_string(),
            value: neomind_core::MetricValue::float(25.0),
            timestamp: 1_000,
            quality: None,
            is_virtual: None,
        })
        .await;

        // Real 1.5s > 1s interval: at least one tick must have flushed.
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        wait_for_sink(&bodies, 1).await;
        {
            let got = bodies.lock().unwrap();
            assert!(
                got.iter().any(|b| b.contains("device:d1:temp")),
                "some flushed body carries the buffered metric: {:?}",
                got
            );
        }

        // Buffer a second metric but STOP before the next tick — the
        // bounded-teardown path must deliver it instead of dropping it.
        bus.publish(neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "d1".to_string(),
            metric: "humidity".to_string(),
            value: neomind_core::MetricValue::float(60.0),
            timestamp: 2_000,
            quality: None,
            is_virtual: None,
        })
        .await;
        // Give the scheduler task a beat to receive + buffer the event
        // before stop()'s cancel arm can win the select race.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        scheduler.stop("t-1").await;
        wait_for_sink(&bodies, 2).await;
        {
            let got = bodies.lock().unwrap();
            assert!(
                got.iter().any(|b| b.contains("device:d1:humidity")),
                "stop() flushed the remainder: {:?}",
                got
            );
        }

        scheduler.stop_all().await;
        _sink.abort();
    }

    #[test]
    fn extract_event_data_preserves_canonical_virtual_namespaces() {
        let ai_ev = neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "ai:agent-123".into(),
            metric: "risk_score".into(),
            value: neomind_core::MetricValue::float(0.95),
            timestamp: 1_700_000_000,
            quality: None,
            is_virtual: Some(true),
        };
        let (source_id, _, _, is_virtual) = extract_event_data(&ai_ev).unwrap();
        assert_eq!(source_id, "ai:agent-123:risk_score");
        assert!(is_virtual);

        let tr_ev = neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "transform:t1".into(),
            metric: "avg_temp".into(),
            value: neomind_core::MetricValue::float(22.5),
            timestamp: 1_700_000_001,
            quality: None,
            is_virtual: Some(true),
        };
        let (source_id, _, _, _) = extract_event_data(&tr_ev).unwrap();
        assert_eq!(source_id, "transform:t1:avg_temp");

        let dev_alias_ev = neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "device:sensor-1".into(),
            metric: "avg_temp".into(),
            value: neomind_core::MetricValue::float(22.5),
            timestamp: 1_700_000_001,
            quality: None,
            is_virtual: Some(true),
        };
        let (source_id, _, _, is_virtual) = extract_event_data(&dev_alias_ev).unwrap();
        assert_eq!(source_id, "device:sensor-1:avg_temp");
        assert!(is_virtual);

        let dev_ev = neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "sensor-1".into(),
            metric: "temp".into(),
            value: neomind_core::MetricValue::float(21.0),
            timestamp: 1_700_000_002,
            quality: None,
            is_virtual: None,
        };
        let (source_id, _, _, is_virtual) = extract_event_data(&dev_ev).unwrap();
        assert_eq!(source_id, "device:sensor-1:temp");
        assert!(!is_virtual);

        // Transform primary followed by device alias with same (metric, value, ts) is deduped.
        let mut recent = std::collections::HashMap::new();
        assert!(!is_duplicate_virtual(
            &mut recent,
            "transform:t1:avg_temp",
            "22.5",
            1_700_000_001
        ));
        assert!(is_duplicate_virtual(
            &mut recent,
            "device:sensor-1:avg_temp",
            "22.5",
            1_700_000_001
        ));
        // Distinct device metrics without a preceding transform primary are NOT deduped.
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:sensor-2:temp",
            "21.0",
            1_700_000_002
        ));
        assert!(!is_duplicate_virtual(
            &mut recent,
            "device:sensor-3:temp",
            "21.0",
            1_700_000_002
        ));
    }

    #[test]
    fn matches_and_extracts_device_online_and_transport_events() {
        let on_ev = neomind_core::NeoMindEvent::DeviceOnline {
            device_id: "cam01".into(),
            device_type: "cam".into(),
            timestamp: 100,
        };
        let off_ev = neomind_core::NeoMindEvent::DeviceOffline {
            device_id: "cam01".into(),
            reason: None,
            timestamp: 101,
        };
        let tr_on_ev = neomind_core::NeoMindEvent::DeviceTransportOnline {
            device_id: "cam01".into(),
            client_id: "c1".into(),
            timestamp: 102,
        };
        let tr_off_ev = neomind_core::NeoMindEvent::DeviceTransportOffline {
            device_id: "cam01".into(),
            client_id: "c1".into(),
            reason: None,
            timestamp: 103,
        };

        assert!(matches_event_type(&on_ev, &["device_online".into()]));
        assert!(matches_event_type(&off_ev, &["device_offline".into()]));
        assert!(matches_event_type(
            &tr_on_ev,
            &["device_transport_online".into()]
        ));
        assert!(matches_event_type(
            &tr_off_ev,
            &["device_transport_offline".into()]
        ));
        assert!(!matches_event_type(&on_ev, &["device_metric".into()]));

        let (s1, v1, t1, virt1) = extract_event_data(&on_ev).unwrap();
        assert_eq!(
            (s1.as_str(), v1, t1, virt1),
            ("device:cam01:__online", json!(1), 100, false)
        );

        let (s2, v2, t2, virt2) = extract_event_data(&off_ev).unwrap();
        assert_eq!(
            (s2.as_str(), v2, t2, virt2),
            ("device:cam01:__online", json!(0), 101, false)
        );

        let (s3, v3, t3, virt3) = extract_event_data(&tr_on_ev).unwrap();
        assert_eq!(
            (s3.as_str(), v3, t3, virt3),
            ("device:cam01:__transport_connected", json!(1), 102, false)
        );

        let (s4, v4, t4, virt4) = extract_event_data(&tr_off_ev).unwrap();
        assert_eq!(
            (s4.as_str(), v4, t4, virt4),
            ("device:cam01:__transport_connected", json!(0), 103, false)
        );

        let sys_ev = neomind_core::NeoMindEvent::DeviceMetric {
            device_id: "system:host".into(),
            metric: "cpu_usage".into(),
            value: neomind_core::MetricValue::float(12.5),
            timestamp: 104,
            quality: None,
            is_virtual: Some(true),
        };
        let (sys_src, _, _, _) = extract_event_data(&sys_ev).unwrap();
        assert_eq!(sys_src, "system:host:cpu_usage");

        let wildcard_filter = DataSourceFilter {
            source_patterns: vec!["device:*".into()],
            only_changes: false,
        };
        assert!(!connectivity_allowed(
            &on_ev,
            "device:cam01:__online",
            Some(&[]),
            &wildcard_filter
        ));
        assert!(!connectivity_allowed(
            &on_ev,
            "device:cam01:__online",
            None,
            &wildcard_filter
        ));
        assert!(connectivity_allowed(
            &on_ev,
            "device:cam01:__online",
            Some(&["device_online".into()]),
            &wildcard_filter
        ));
        let opt_in_filter = DataSourceFilter {
            source_patterns: vec!["device:cam01:__online".into()],
            only_changes: false,
        };
        assert!(connectivity_allowed(
            &on_ev,
            "device:cam01:__online",
            Some(&[]),
            &opt_in_filter
        ));

        // Cross-device leak guard: opting into cam01:__online must NOT leak cam02:__online
        // via an unrelated `device:cam02:*` pattern.
        let mixed_filter = DataSourceFilter {
            source_patterns: vec!["device:cam01:__online".into(), "device:cam02:*".into()],
            only_changes: false,
        };
        assert!(connectivity_allowed(
            &on_ev,
            "device:cam01:__online",
            Some(&[]),
            &mixed_filter
        ));
        let cam02_on_ev = neomind_core::NeoMindEvent::DeviceOnline {
            device_id: "cam02".into(),
            device_type: "cam".into(),
            timestamp: 105,
        };
        assert!(!connectivity_allowed(
            &cam02_on_ev,
            "device:cam02:__online",
            Some(&[]),
            &mixed_filter
        ));
    }

    #[test]
    fn extract_event_data_handles_alert_created() {
        let alert_ev = neomind_core::NeoMindEvent::AlertCreated {
            alert_id: "al-42".into(),
            title: "High Temp".into(),
            severity: "critical".into(),
            message: "Temp exceeded 80C".into(),
            timestamp: 1_700_000_500,
        };
        assert!(matches_event_type(&alert_ev, &["alert_created".into()]));
        let (source_id, value, ts, is_virtual) = extract_event_data(&alert_ev).unwrap();
        assert_eq!(source_id, "alert:al-42");
        assert_eq!(
            value,
            json!({
                "alert_id": "al-42",
                "title": "High Temp",
                "severity": "critical",
                "message": "Temp exceeded 80C",
            })
        );
        assert_eq!(ts, 1_700_000_500);
        assert!(!is_virtual);
    }

    #[test]
    fn scrub_credentials_redacts_userinfo_and_case_insensitive_params() {
        let raw = "error sending request for url (https://alice:s3cr3t@hooks.example.com/in?TOKEN=t1&Access_Token=t2&Api_Key=k1&ApiKey=k2&KEY=k3&Secret=s1&Password=p1&device=d1&monkey=keep&my_token=keep): timeout";
        let scrubbed = scrub_credentials(raw);
        for secret in ["alice", "s3cr3t", "t1", "t2", "k1", "k2", "k3", "s1", "p1"] {
            assert!(!scrubbed.contains(secret), "leaked {secret}: {scrubbed}");
        }
        assert!(scrubbed.contains("https://***@hooks.example.com/in?"));
        assert!(scrubbed.contains("TOKEN=***"));
        assert!(scrubbed.contains("Access_Token=***"));
        assert!(scrubbed.contains("Api_Key=***"));
        assert!(scrubbed.contains("ApiKey=***"));
        assert!(scrubbed.contains("KEY=***"));
        assert!(scrubbed.contains("Secret=***"));
        assert!(scrubbed.contains("Password=***"));
        assert!(scrubbed.contains("device=d1"));
        assert!(scrubbed.contains("monkey=keep"));
        assert!(scrubbed.contains("my_token=keep"));
        assert!(scrubbed.ends_with("): timeout"));
        // Idempotent
        assert_eq!(scrub_credentials(&scrubbed), scrubbed);
        // Does not treat '@' in query param as userinfo
        let with_email = "https://example.com/hook?email=alice@example.com&token=secret";
        let scrubbed_email = scrub_credentials(with_email);
        assert_eq!(
            scrubbed_email,
            "https://example.com/hook?email=alice@example.com&token=***"
        );
    }

    struct SequenceMockDestination {
        calls: std::sync::atomic::AtomicUsize,
        permanent_on_first: bool,
    }

    #[async_trait::async_trait]
    impl crate::targets::PushDestination for SequenceMockDestination {
        async fn send(
            &self,
            _payload: &str,
        ) -> std::result::Result<(), crate::targets::DeliveryError> {
            let idx = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if idx == 0 {
                let err = anyhow::anyhow!(
                    "Webhook returned status 405 Method Not Allowed: HTML page: Example Domain"
                );
                if self.permanent_on_first {
                    return Err(crate::targets::DeliveryError::Permanent(err));
                }
                return Err(crate::targets::DeliveryError::Other(err));
            }
            Ok(())
        }

        fn validate_config(&self, _config: &serde_json::Value) -> Result<()> {
            Ok(())
        }
    }

    fn test_push_target(id: &str, retry_config: RetryConfig) -> PushTarget {
        PushTarget {
            id: id.to_string(),
            name: id.to_string(),
            enabled: true,
            target_type: PushTargetType::Webhook,
            config: serde_json::json!({"url": "https://example.com/telemetry"}),
            schedule: PushSchedule::EventDriven {
                event_types: vec!["device_metric".to_string()],
            },
            data_filter: DataSourceFilter {
                source_patterns: vec![],
                only_changes: false,
            },
            template: None,
            retry_config,
            batch_config: BatchConfig::default(),
            created_at: 0,
            updated_at: 0,
        }
    }

    #[tokio::test]
    async fn deliver_with_retry_fails_fast_on_permanent_error_and_recovers_on_next_delivery() {
        let store = Arc::new(DataPushStore::memory().unwrap());
        let renderer = TemplateRenderer::new();
        let target = test_push_target(
            "perm-test",
            RetryConfig {
                max_retries: 3,
                backoff_secs: 30,
                max_backoff_secs: 60,
            },
        );
        store.save_target(&target).unwrap();

        let dest = SequenceMockDestination {
            calls: std::sync::atomic::AtomicUsize::new(0),
            permanent_on_first: true,
        };

        let start = std::time::Instant::now();
        let err = deliver_with_retry(
            &target,
            &store,
            &renderer,
            &dest,
            "device:th1:temp",
            &json!(23.5),
            1_700_000_000,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("405 Method Not Allowed"));
        assert!(
            start.elapsed() < std::time::Duration::from_secs(2),
            "permanent error must fail fast without backoff sleep"
        );
        assert_eq!(dest.calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Next incoming event after endpoint recovery succeeds immediately
        deliver_with_retry(
            &target,
            &store,
            &renderer,
            &dest,
            "device:th1:temp",
            &json!(24.0),
            1_700_000_010,
            None,
        )
        .await
        .expect("subsequent delivery after permanent error must still run and succeed");
        assert_eq!(dest.calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        let (logs, _) = store.list_delivery_logs(&target.id, 10, 0).unwrap();
        assert_eq!(logs.len(), 2);
        assert!(
            logs.iter()
                .any(|l| matches!(l.status, DeliveryStatus::Failed) && l.attempts == 1)
        );
        assert!(
            logs.iter()
                .any(|l| matches!(l.status, DeliveryStatus::Success) && l.attempts == 1)
        );
    }

    #[tokio::test]
    async fn deliver_with_retry_still_retries_transient_errors() {
        let store = Arc::new(DataPushStore::memory().unwrap());
        let renderer = TemplateRenderer::new();
        let target = test_push_target(
            "transient-test",
            RetryConfig {
                max_retries: 2,
                backoff_secs: 0,
                max_backoff_secs: 5,
            },
        );
        store.save_target(&target).unwrap();

        let dest = SequenceMockDestination {
            calls: std::sync::atomic::AtomicUsize::new(0),
            permanent_on_first: false,
        };

        deliver_with_retry(
            &target,
            &store,
            &renderer,
            &dest,
            "device:th1:temp",
            &json!(25.0),
            1_700_000_020,
            None,
        )
        .await
        .expect("transient error must retry and recover");
        assert_eq!(dest.calls.load(std::sync::atomic::Ordering::SeqCst), 2);

        let (logs, _) = store.list_delivery_logs(&target.id, 10, 0).unwrap();
        assert_eq!(logs.len(), 1);
        assert!(matches!(logs[0].status, DeliveryStatus::Success));
        assert_eq!(logs[0].attempts, 2);
    }
}

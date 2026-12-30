//! Event processing services for rule engine and transform engine.
//!
//! This module provides background services that subscribe to events from the EventBus
//! and trigger actions in the rule engine and transform engine.

use std::collections::HashMap;
use std::sync::Arc;

use crate::automation::metric_publish::VirtualMetricPublisher;
use crate::automation::{TransformEngine, store::SharedAutomationStore};
use neomind_core::eventbus::EventBus;
use neomind_core::{MetricValue, NeoMindEvent};
use neomind_devices::DeviceRegistry;
use neomind_rules::RuleEngine;

fn json_value_contains_image(value: &serde_json::Value, depth: u8) -> bool {
    if depth > 6 {
        return false;
    }
    match value {
        serde_json::Value::String(s) => {
            s.starts_with("/api/images/")
                || neomind_devices::image_storage::looks_like_base64_image(s)
        }
        serde_json::Value::Array(items) => items
            .iter()
            .any(|item| json_value_contains_image(item, depth + 1)),
        serde_json::Value::Object(map) => map
            .values()
            .any(|v| json_value_contains_image(v, depth + 1)),
        _ => false,
    }
}

fn metric_value_contains_image(value: &MetricValue) -> bool {
    match value {
        MetricValue::String(s) => {
            s.starts_with("/api/images/")
                || neomind_devices::image_storage::looks_like_base64_image(s)
        }
        MetricValue::Json(v) => json_value_contains_image(v, 0),
        MetricValue::Float(_) | MetricValue::Integer(_) | MetricValue::Boolean(_) => false,
    }
}

#[derive(Debug, Clone)]
struct DeviceDebounceState {
    raw_data: serde_json::Value,
    image_dirty: bool,
    dirty: bool,
    seq: u64,
}

/// Atomically snapshot `raw_data`, `image_dirty`, and monotonic `seq` under a
/// single lock, clearing `dirty` so a racing second debounce task that wakes
/// after another task already drained the same update returns `None` instead of
/// executing transforms a second time.
fn drain_debounce_state(
    state: &parking_lot::Mutex<HashMap<String, DeviceDebounceState>>,
    device_id: &str,
) -> Option<(serde_json::Value, bool, u64)> {
    let mut map = state.lock();
    let entry = map.get_mut(device_id)?;
    if !entry.dirty {
        return None;
    }
    entry.dirty = false;
    let had_new_image = std::mem::take(&mut entry.image_dirty);
    Some((entry.raw_data.clone(), had_new_image, entry.seq))
}

#[derive(Debug, Clone)]
struct PendingDeviceBatch {
    raw_data: serde_json::Value,
    device_type: Option<String>,
    had_new_image: bool,
    seq: u64,
}

#[derive(Debug, Default)]
struct DeviceInFlightSlot {
    pending: Option<PendingDeviceBatch>,
    last_seq: u64,
    active_had_new_image: bool,
    latest_raw_data: Option<serde_json::Value>,
    latest_device_type: Option<String>,
}

/// Per-device latest-frame-wins coordinator.
///
/// Ensures at most one transform pipeline worker executes per device at a time.
/// While a worker is busy (e.g., running a multi-step VLM pipeline), newer
/// arrivals replace the single pending slot (dropping intermediate stale frames)
/// while preserving `had_new_image = existing || incoming`. Monotonic `seq`
/// guards against a late-resuming task overwriting a newer pending batch.
#[derive(Debug, Default)]
struct DeviceInFlightCoordinator {
    state: parking_lot::Mutex<HashMap<String, DeviceInFlightSlot>>,
}

fn merge_missing_image_fields(
    target: &mut serde_json::Value,
    source_with_image: &serde_json::Value,
) {
    if json_value_contains_image(target, 0) || !json_value_contains_image(source_with_image, 0) {
        return;
    }
    let mut restored_fields: Vec<(String, serde_json::Value)> = Vec::new();
    if let (Some(dst_vals), Some(src_vals)) = (
        target.get_mut("values").and_then(|v| v.as_object_mut()),
        source_with_image.get("values").and_then(|v| v.as_object()),
    ) {
        for (k, v) in src_vals {
            if json_value_contains_image(v, 0) && !dst_vals.contains_key(k) {
                dst_vals.insert(k.clone(), v.clone());
                restored_fields.push((k.clone(), v.clone()));
            }
        }
    }
    // Mirror restored image fields at top level (`input.<metric>`) matching normal ingestion,
    // and also copy any top-level image fields present in `source_with_image`.
    if let Some(dst_obj) = target.as_object_mut() {
        for (k, v) in restored_fields {
            dst_obj.entry(k).or_insert(v);
        }
        if let Some(src_obj) = source_with_image.as_object() {
            for (k, v) in src_obj {
                if !matches!(k.as_str(), "device_id" | "timestamp" | "values")
                    && json_value_contains_image(v, 0)
                    && !dst_obj.contains_key(k)
                {
                    dst_obj.insert(k.clone(), v.clone());
                }
            }
        }
    }
    if !json_value_contains_image(target, 0) {
        *target = source_with_image.clone();
    }
}

impl DeviceInFlightCoordinator {
    fn is_in_flight(&self, device_id: &str) -> bool {
        self.state.lock().contains_key(device_id)
    }

    fn try_begin_or_enqueue(
        &self,
        device_id: &str,
        mut batch: PendingDeviceBatch,
    ) -> Option<PendingDeviceBatch> {
        let mut map = self.state.lock();
        if let Some(slot) = map.get_mut(device_id) {
            if batch.seq < slot.last_seq {
                // Late-resuming task carrying an older snapshot: preserve any
                // image-dirty signal without overwriting newer scalar `raw_data`
                // (merging only missing image fields if the newer snapshot lost them).
                if batch.had_new_image {
                    if let Some(ref mut existing) = slot.pending {
                        existing.had_new_image = true;
                        merge_missing_image_fields(&mut existing.raw_data, &batch.raw_data);
                    } else if !slot.active_had_new_image {
                        let mut raw_data = slot
                            .latest_raw_data
                            .clone()
                            .unwrap_or_else(|| batch.raw_data.clone());
                        merge_missing_image_fields(&mut raw_data, &batch.raw_data);
                        slot.pending = Some(PendingDeviceBatch {
                            raw_data,
                            device_type: slot.latest_device_type.clone().or(batch.device_type),
                            had_new_image: true,
                            seq: slot.last_seq,
                        });
                    }
                }
                return None;
            }
            let prev_had_image = slot.pending.as_ref().is_some_and(|p| p.had_new_image);
            let had_new_image = prev_had_image || batch.had_new_image;
            if prev_had_image
                && !batch.had_new_image
                && let Some(prev) = slot.pending.as_ref()
            {
                merge_missing_image_fields(&mut batch.raw_data, &prev.raw_data);
            }
            slot.last_seq = batch.seq;
            slot.latest_raw_data = Some(batch.raw_data.clone());
            slot.latest_device_type = batch.device_type.clone();
            slot.pending = Some(PendingDeviceBatch {
                raw_data: batch.raw_data,
                device_type: batch.device_type,
                had_new_image,
                seq: batch.seq,
            });
            None
        } else {
            map.insert(
                device_id.to_string(),
                DeviceInFlightSlot {
                    pending: None,
                    last_seq: batch.seq,
                    active_had_new_image: batch.had_new_image,
                    latest_raw_data: Some(batch.raw_data.clone()),
                    latest_device_type: batch.device_type.clone(),
                },
            );
            Some(batch)
        }
    }

    fn take_next_or_finish(&self, device_id: &str) -> Option<PendingDeviceBatch> {
        let mut map = self.state.lock();
        if let Some(slot) = map.get_mut(device_id) {
            if let Some(next) = slot.pending.take() {
                slot.active_had_new_image = next.had_new_image;
                slot.latest_raw_data = Some(next.raw_data.clone());
                slot.latest_device_type = next.device_type.clone();
                return Some(next);
            }
            map.remove(device_id);
        }
        None
    }

    fn force_release(&self, device_id: &str) {
        self.state.lock().remove(device_id);
    }
}

struct InFlightWorkerGuard {
    coordinator: Arc<DeviceInFlightCoordinator>,
    device_id: String,
    active: bool,
}

impl InFlightWorkerGuard {
    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for InFlightWorkerGuard {
    fn drop(&mut self) {
        if self.active {
            self.coordinator.force_release(&self.device_id);
        }
    }
}

/// Transform event service.
///
/// Subscribes to device metric events and processes transforms to generate virtual metrics.
pub struct TransformEventService {
    event_bus: Arc<EventBus>,
    transform_engine: Arc<TransformEngine>,
    automation_store: Arc<SharedAutomationStore>,
    device_registry: Arc<DeviceRegistry>,
    time_series_storage: Arc<neomind_devices::TimeSeriesStorage>,
    value_provider: Arc<neomind_rules::UnifiedValueProvider>,
    rule_engine: Arc<RuleEngine>,
    running: Arc<std::sync::atomic::AtomicBool>,
}

impl TransformEventService {
    /// Create a new transform event service.
    pub fn new(
        event_bus: Arc<EventBus>,
        transform_engine: Arc<TransformEngine>,
        automation_store: Arc<SharedAutomationStore>,
        time_series_storage: Arc<neomind_devices::TimeSeriesStorage>,
        device_registry: Arc<neomind_devices::DeviceRegistry>,
        value_provider: Arc<neomind_rules::UnifiedValueProvider>,
        rule_engine: Arc<RuleEngine>,
    ) -> Self {
        Self {
            event_bus,
            transform_engine,
            automation_store,
            device_registry,
            time_series_storage,
            value_provider,
            rule_engine,
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Start the service.
    pub fn start(&self) -> Arc<std::sync::atomic::AtomicBool> {
        if self
            .running
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
        {
            let event_bus = self.event_bus.clone();
            let transform_engine = self.transform_engine.clone();
            let automation_store = self.automation_store.clone();
            let device_registry = self.device_registry.clone();
            let time_series_storage = self.time_series_storage.clone();
            let value_provider = self.value_provider.clone();
            let rule_engine = self.rule_engine.clone();

            tokio::spawn(async move {
                let mut rx = event_bus.filter().device_events();
                tracing::info!("Transform event service started - subscribing to device events");

                // Track pending device data and debounce timers
                // (device_id -> (generation, AbortHandle))
                // [bounded + shared] All three grow per device_id — dynamic MQTT
                // client ids made them unbounded, and completed debounce handles
                // lingered until the device's next event. Storing AbortHandle
                // directly for the debounce task (with a monotonic generation)
                // lets new arrivals & cap-pruning abort the real timer task and
                // ensures cleanup only removes its own generation.
                struct DebounceEntryGuard {
                    timers: std::sync::Arc<
                        parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>,
                    >,
                    device_id: String,
                    generation: u64,
                }
                impl Drop for DebounceEntryGuard {
                    fn drop(&mut self) {
                        let mut map = self.timers.lock();
                        if map
                            .get(&self.device_id)
                            .is_some_and(|(g, _)| *g == self.generation)
                        {
                            map.remove(&self.device_id);
                        }
                    }
                }

                const MAX_TRACKED_DEVICES: usize = 1024;
                let device_debounce_state: std::sync::Arc<
                    parking_lot::Mutex<HashMap<String, DeviceDebounceState>>,
                > = std::sync::Arc::new(parking_lot::Mutex::new(HashMap::new()));
                let in_flight_coordinator = Arc::new(DeviceInFlightCoordinator::default());
                let device_latest_ts: std::sync::Arc<parking_lot::Mutex<HashMap<String, i64>>> =
                    std::sync::Arc::new(parking_lot::Mutex::new(HashMap::new()));
                let device_timers: std::sync::Arc<
                    parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>,
                > = std::sync::Arc::new(parking_lot::Mutex::new(HashMap::new()));
                const MAX_CONCURRENT_TRANSFORM_WORKERS: usize = 64;
                let transform_worker_sem = Arc::new(tokio::sync::Semaphore::new(
                    MAX_CONCURRENT_TRANSFORM_WORKERS,
                ));
                let mut timer_gen: u64 = 0;
                // Global monotonic sequence counter so evicting a device from
                // `device_debounce_state` at `MAX_TRACKED_DEVICES` never resets `seq`
                // below an in-flight worker's `slot.last_seq`.
                let mut global_seq: u64 = 0;

                // Throttle map for execution-stat persistence: transform_id -> last persist instant.
                // The first execution of a transform flushes immediately (so last_executed appears
                // in the UI without delay); subsequent ones are coalesced to at most one write per
                // FLUSH_INTERVAL per transform, bounding write amplification on high-frequency telemetry.
                let exec_flush: Arc<parking_lot::Mutex<HashMap<String, std::time::Instant>>> =
                    Arc::new(parking_lot::Mutex::new(HashMap::new()));
                const FLUSH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

                // Debounce delay: wait this long after the last metric before processing
                // This allows multiple metrics from the same device to be collected and processed together
                const DEBOUNCE_MS: u64 = 100; // 100ms debounce window

                while let Some((event, _metadata)) = rx.recv().await {
                    if let NeoMindEvent::DeviceMetric {
                        device_id,
                        metric,
                        value,
                        timestamp,
                        quality: _,
                        is_virtual,
                        ..
                    } = event
                    {
                        // Skip virtual metrics (transform outputs, extension writes)
                        // to prevent feedback loops.
                        if NeoMindEvent::is_virtual_device_metric(is_virtual, &metric) {
                            continue;
                        }

                        // Log incoming device metric for debugging (debug level to reduce noise)
                        tracing::debug!(
                            device_id = %device_id,
                            metric = %metric,
                            timestamp = timestamp,
                            "Received device metric event for transform processing"
                        );

                        // Update the latest timestamp for this device (+ tiered prune at cap so
                        // `ts_map` / `device_debounce_state` can never grow unbounded even when
                        // >= MAX_TRACKED_DEVICES have slow in-flight workers).
                        {
                            let mut ts_map = device_latest_ts.lock();
                            if ts_map.len() >= MAX_TRACKED_DEVICES
                                && !ts_map.contains_key(&device_id)
                            {
                                let target_drop = MAX_TRACKED_DEVICES / 2;
                                let mut entries: Vec<(String, i64)> =
                                    ts_map.iter().map(|(k, v)| (k.clone(), *v)).collect();
                                entries.sort_unstable_by_key(|(_, ts)| *ts);
                                let mut drop_set: std::collections::HashSet<String> =
                                    std::collections::HashSet::with_capacity(target_drop);
                                // Tier 1: oldest idle (not in-flight) devices.
                                for (k, _) in &entries {
                                    if drop_set.len() >= target_drop {
                                        break;
                                    }
                                    if !in_flight_coordinator.is_in_flight(k) {
                                        drop_set.insert(k.clone());
                                    }
                                }
                                // Tier 2: oldest in-flight devices whose debounce buffer is clean
                                // (already drained into `in_flight_coordinator`).
                                if drop_set.len() < target_drop {
                                    let debounce_guard = device_debounce_state.lock();
                                    for (k, _) in &entries {
                                        if drop_set.len() >= target_drop {
                                            break;
                                        }
                                        if !drop_set.contains(k)
                                            && debounce_guard.get(k).is_none_or(|st| !st.dirty)
                                        {
                                            drop_set.insert(k.clone());
                                        }
                                    }
                                }
                                // Tier 3: hard cap fallback — oldest remaining entries overall.
                                if drop_set.len() < target_drop {
                                    for (k, _) in &entries {
                                        if drop_set.len() >= target_drop {
                                            break;
                                        }
                                        drop_set.insert(k.clone());
                                    }
                                }
                                ts_map.retain(|k, _| !drop_set.contains(k));
                                device_debounce_state
                                    .lock()
                                    .retain(|k, _| !drop_set.contains(k));
                                {
                                    let mut timers = device_timers.lock();
                                    for k in &drop_set {
                                        if let Some((_, handle)) = timers.remove(k) {
                                            handle.abort();
                                        }
                                    }
                                }
                            }
                            ts_map.insert(device_id.clone(), timestamp);
                        }

                        let is_image = metric_value_contains_image(&value);

                        // Build or update the device's raw data and dirty flag atomically
                        // under one lock so waking debounce tasks always drain a matching pair.
                        {
                            let mut state_guard = device_debounce_state.lock();
                            let entry = state_guard.entry(device_id.clone()).or_insert_with(|| {
                                DeviceDebounceState {
                                    raw_data: serde_json::json!({
                                        "device_id": device_id,
                                        "timestamp": timestamp,
                                        "values": {}
                                    }),
                                    image_dirty: false,
                                    dirty: false,
                                    seq: 0,
                                }
                            });
                            global_seq = global_seq.wrapping_add(1);
                            if global_seq == 0 {
                                global_seq = 1;
                            }
                            entry.dirty = true;
                            entry.seq = global_seq;
                            if is_image {
                                entry.image_dirty = true;
                            }

                            if let Some(obj) = entry.raw_data.as_object_mut() {
                                // Update top-level timestamp to latest
                                obj.insert(
                                    "timestamp".to_string(),
                                    serde_json::Value::Number(timestamp.into()),
                                );

                                // Update values object
                                let values =
                                    obj.entry("values").or_insert_with(|| serde_json::json!({}));
                                if let Some(values_obj) = values.as_object_mut() {
                                    let json_value = match value {
                                        MetricValue::Float(f) => serde_json::json!(f),
                                        MetricValue::Integer(i) => serde_json::json!(i),
                                        MetricValue::Boolean(b) => serde_json::json!(b),
                                        MetricValue::String(s) => serde_json::json!(s),
                                        MetricValue::Json(j) => j,
                                    };

                                    // Store with full path (e.g., "values.temperature")
                                    values_obj.insert(metric.clone(), json_value.clone());

                                    // Also store at top level for simpler transforms
                                    obj.insert(metric.clone(), json_value);
                                }
                            }
                        }

                        // Get device type from registry (cached for the debounce task)
                        let device_type: Option<String> = device_registry
                            .get_device(&device_id)
                            .map(|d| d.device_type.clone());

                        // Clone needed values for the async task
                        let device_id_clone = device_id.clone();
                        let event_bus_clone = event_bus.clone();
                        let transform_engine_clone = transform_engine.clone();
                        let automation_store_clone = automation_store.clone();
                        let device_type_clone = device_type.clone();
                        let time_series_storage_inner = time_series_storage.clone();
                        let exec_flush_clone = exec_flush.clone();
                        let value_provider_clone = value_provider.clone();
                        let rule_engine_clone = rule_engine.clone();
                        let timers_for_cleanup = device_timers.clone();
                        let debounce_state_clone = device_debounce_state.clone();
                        let coordinator_clone = in_flight_coordinator.clone();
                        let worker_sem_clone = transform_worker_sem.clone();
                        let cleanup_id = device_id.clone();

                        timer_gen = timer_gen.wrapping_add(1);
                        let current_gen = timer_gen;

                        // Cancel existing timer for this device and schedule a new
                        // debounce task atomically under the timers lock so the
                        // entry exists before the task's cleanup guard can drop.
                        let mut timers = device_timers.lock();
                        if let Some((_, existing_handle)) = timers.remove(&device_id) {
                            existing_handle.abort();
                        }

                        let timer_handle = tokio::spawn(async move {
                            let cleanup_guard = DebounceEntryGuard {
                                timers: timers_for_cleanup,
                                device_id: cleanup_id,
                                generation: current_gen,
                            };

                            // Wait for the debounce delay
                            tokio::time::sleep(tokio::time::Duration::from_millis(DEBOUNCE_MS))
                                .await;

                            // Detach from `device_timers` BEFORE draining debounce state or
                            // entering the in-flight worker so arriving heartbeats/frames
                            // schedule a fresh debounce timer and coalesce via
                            // `DeviceInFlightCoordinator` instead of aborting this worker.
                            drop(cleanup_guard);

                            let Some((raw_data, had_new_image, seq)) =
                                drain_debounce_state(&debounce_state_clone, &device_id_clone)
                            else {
                                return;
                            };

                            let initial_batch = PendingDeviceBatch {
                                raw_data,
                                device_type: device_type_clone,
                                had_new_image,
                                seq,
                            };

                            let Some(mut batch) = coordinator_clone
                                .try_begin_or_enqueue(&device_id_clone, initial_batch)
                            else {
                                tracing::debug!(
                                    device_id = %device_id_clone,
                                    "Coalesced device batch into in-flight transform worker (latest-frame-wins)"
                                );
                                return;
                            };

                            let mut worker_guard = InFlightWorkerGuard {
                                coordinator: coordinator_clone.clone(),
                                device_id: device_id_clone.clone(),
                                active: true,
                            };
                            let Ok(_worker_permit) = worker_sem_clone.acquire_owned().await else {
                                return;
                            };

                            loop {
                                tracing::debug!(
                                    device_id = %device_id_clone,
                                    had_new_image = batch.had_new_image,
                                    "Processing device transform batch"
                                );

                                // Load all enabled transforms
                                let transforms =
                                    match automation_store_clone.list_automations().await {
                                        Ok(all) => all
                                            .into_iter()
                                            .filter(|t| t.metadata.enabled)
                                            .collect::<Vec<_>>(),
                                        Err(e) => {
                                            tracing::debug!("Failed to load transforms: {}", e);
                                            Vec::new()
                                        }
                                    };

                                // Filter transforms applicable to this device; skip
                                // image-dependent vision transforms when this debounce
                                // batch carried only non-image heartbeats (battery/RSSI).
                                let applicable_transforms: Vec<_> = transforms
                                    .into_iter()
                                    .filter(|t| {
                                        t.applies_to_device(
                                            &device_id_clone,
                                            batch.device_type.as_deref(),
                                        ) && (batch.had_new_image || !t.requires_image_trigger())
                                    })
                                    .collect();

                                if !applicable_transforms.is_empty() {
                                    match transform_engine_clone
                                        .process_device_data(
                                            &applicable_transforms,
                                            &device_id_clone,
                                            batch.device_type.as_deref(),
                                            &batch.raw_data,
                                        )
                                        .await
                                    {
                                        Ok(result) => {
                                            if !result.metrics.is_empty() {
                                                tracing::debug!(
                                                    device_id = %device_id_clone,
                                                    device_type = ?batch.device_type,
                                                    metric_count = result.metrics.len(),
                                                    "Transform processed device data (debounced)"
                                                );

                                                let now = std::time::Instant::now();
                                                let executed_ids: std::collections::HashSet<&str> =
                                                    result
                                                        .metrics
                                                        .iter()
                                                        .filter_map(|m| m.transform_id.as_deref())
                                                        .collect();
                                                for tid in executed_ids {
                                                    let should_flush = {
                                                        let mut map = exec_flush_clone.lock();
                                                        if map.len() >= MAX_TRACKED_DEVICES
                                                            && !map.contains_key(tid)
                                                        {
                                                            map.retain(|_, t| {
                                                                now.duration_since(*t)
                                                                    < FLUSH_INTERVAL
                                                            });
                                                            if map.len() >= MAX_TRACKED_DEVICES {
                                                                let mut oldest: Vec<(
                                                                    String,
                                                                    std::time::Instant,
                                                                )> = map
                                                                    .iter()
                                                                    .map(|(k, v)| (k.clone(), *v))
                                                                    .collect();
                                                                oldest.sort_unstable_by_key(
                                                                    |(_, t)| *t,
                                                                );
                                                                for (k, _) in oldest
                                                                    .into_iter()
                                                                    .take(MAX_TRACKED_DEVICES / 2)
                                                                {
                                                                    map.remove(&k);
                                                                }
                                                            }
                                                        }
                                                        let last = map.get(tid).copied();
                                                        let do_flush = last.is_none_or(|t| {
                                                            now.duration_since(t) >= FLUSH_INTERVAL
                                                        });
                                                        if do_flush {
                                                            map.insert(tid.to_string(), now);
                                                        }
                                                        do_flush
                                                    };
                                                    if !should_flush {
                                                        continue;
                                                    }
                                                    if let Ok(Some(mut automation)) =
                                                        automation_store_clone
                                                            .get_automation(tid)
                                                            .await
                                                    {
                                                        automation.metadata.mark_executed();
                                                        if let Err(e) = automation_store_clone
                                                            .save_automation(&automation)
                                                            .await
                                                        {
                                                            tracing::warn!(
                                                                transform_id = %tid,
                                                                error = %e,
                                                                "Failed to persist last_executed"
                                                            );
                                                        }
                                                    }
                                                }

                                                let publisher = VirtualMetricPublisher {
                                                    event_bus: event_bus_clone.clone(),
                                                    time_series: time_series_storage_inner.clone(),
                                                    value_provider: value_provider_clone.clone(),
                                                    rule_engine: rule_engine_clone.clone(),
                                                };
                                                for transformed_metric in result.metrics {
                                                    let rule_source = transformed_metric
                                                        .transform_id
                                                        .as_deref()
                                                        .map(|tid| ("transform", tid));
                                                    publisher
                                                        .publish_virtual_metric(
                                                            &transformed_metric.storage_device_id(),
                                                            Some(&format!(
                                                                "device:{}",
                                                                device_id_clone
                                                            )),
                                                            &transformed_metric.metric,
                                                            &transformed_metric.value,
                                                            transformed_metric.timestamp,
                                                            transformed_metric.quality,
                                                            rule_source,
                                                        )
                                                        .await;
                                                }
                                            }

                                            for warning in &result.warnings {
                                                tracing::warn!(
                                                    device_id = %device_id_clone,
                                                    warning = %warning,
                                                    "Transform processing warning"
                                                );
                                            }
                                        }
                                        Err(e) => {
                                            tracing::debug!(
                                                device_id = %device_id_clone,
                                                error = %e,
                                                "Transform processing failed (non-critical)"
                                            );
                                        }
                                    }
                                }

                                match coordinator_clone.take_next_or_finish(&device_id_clone) {
                                    Some(next) => batch = next,
                                    None => {
                                        worker_guard.disarm();
                                        break;
                                    }
                                }
                            }
                        });

                        // Store the actual debounce task's AbortHandle directly
                        // (no wrapper task detaching the inner JoinHandle).
                        timers.insert(device_id, (current_gen, timer_handle.abort_handle()));
                    }
                }

                // Abort all pending timers when shutting down
                for (_, (_, handle)) in device_timers.lock().drain() {
                    handle.abort();
                }

                tracing::info!("Transform event service stopped");
            });
        }
        self.running.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::automation::types::{TransformAutomation, TransformScope};

    #[test]
    fn metric_value_contains_image_detects_urls_base64_and_nested_json() {
        assert!(metric_value_contains_image(&MetricValue::String(
            "/api/images/9999/values.image/123.jpg".to_string()
        )));
        let b64 = format!("data:image/jpeg;base64,{}", "A".repeat(120));
        assert!(metric_value_contains_image(&MetricValue::String(b64)));
        assert!(metric_value_contains_image(&MetricValue::Json(
            serde_json::json!({ "nested": { "frame": "/api/images/cam/img/1.png" } })
        )));
        assert!(!metric_value_contains_image(&MetricValue::Float(3.7)));
        assert!(!metric_value_contains_image(&MetricValue::Integer(42)));
        assert!(!metric_value_contains_image(&MetricValue::Boolean(true)));
        assert!(!metric_value_contains_image(&MetricValue::String(
            "online".to_string()
        )));
    }

    #[test]
    fn in_flight_coordinator_coalesces_latest_frame_and_preserves_image_flag() {
        let coord = DeviceInFlightCoordinator::default();
        let b1 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 1 }),
            device_type: Some("cam".into()),
            had_new_image: true,
            seq: 1,
        };
        let first = coord.try_begin_or_enqueue("dev-1", b1);
        assert!(first.is_some());

        // Second arrives with new image; third arrives with heartbeat only.
        let b2 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 2 }),
            device_type: Some("cam".into()),
            had_new_image: true,
            seq: 2,
        };
        let b3 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 3 }),
            device_type: Some("cam".into()),
            had_new_image: false,
            seq: 3,
        };
        assert!(coord.try_begin_or_enqueue("dev-1", b2).is_none());
        assert!(coord.try_begin_or_enqueue("dev-1", b3).is_none());

        let next = coord.take_next_or_finish("dev-1").expect("coalesced batch");
        assert_eq!(next.raw_data["seq"], 3, "latest-frame-wins");
        assert!(
            next.had_new_image,
            "had_new_image from coalesced frame must be preserved"
        );
        assert!(coord.take_next_or_finish("dev-1").is_none());
    }

    #[test]
    fn transform_requires_image_trigger_distinguishes_vision_from_telemetry() {
        let mut vision =
            TransformAutomation::new("tf-vision", "vision", TransformScope::Device("9999".into()));
        vision.output_prefix = "vision_open".into();
        vision.js_code =
            Some("return extensions.invoke(\"vision-hub\",\"infer\",{image:__imageData});".into());
        assert!(vision.requires_image_trigger());

        let mut numeric =
            TransformAutomation::new("tf-temp", "temp", TransformScope::Device("9999".into()));
        numeric.output_prefix = "temp_c".into();
        numeric.js_code = Some("return { c: (input.f - 32) / 1.8 };".into());
        assert!(!numeric.requires_image_trigger());

        let mut line_comment =
            TransformAutomation::new("tf-lc", "lc", TransformScope::Device("9999".into()));
        line_comment.js_code = Some("// ignores __imageData\nreturn { ok: 1 };".into());
        assert!(!line_comment.requires_image_trigger());

        let mut block_comment =
            TransformAutomation::new("tf-bc", "bc", TransformScope::Device("9999".into()));
        block_comment.js_code = Some("/* uses __imageData */ return { ok: 1 };".into());
        assert!(!block_comment.requires_image_trigger());

        let mut ident_substr =
            TransformAutomation::new("tf-id", "id", TransformScope::Device("9999".into()));
        ident_substr.js_code =
            Some("const my__imageDataFlag = 1; return { x: my__imageDataFlag };".into());
        assert!(!ident_substr.requires_image_trigger());

        let mut url_and_img =
            TransformAutomation::new("tf-url", "url", TransformScope::Device("9999".into()));
        url_and_img.js_code = Some(
            "const url = \"http://example.com\"; return invoke({ url, image: __imageData });"
                .into(),
        );
        assert!(url_and_img.requires_image_trigger());

        let mut dbl_quoted =
            TransformAutomation::new("tf-dq", "dq", TransformScope::Device("9999".into()));
        dbl_quoted.js_code = Some("return { note: \"mentions __imageData\" };".into());
        assert!(!dbl_quoted.requires_image_trigger());

        let mut sgl_quoted =
            TransformAutomation::new("tf-sq", "sq", TransformScope::Device("9999".into()));
        sgl_quoted.js_code = Some("return { note: 'mentions __imageData' };".into());
        assert!(!sgl_quoted.requires_image_trigger());

        let mut tpl_interp =
            TransformAutomation::new("tf-tpl", "tpl", TransformScope::Device("9999".into()));
        tpl_interp.js_code = Some("return { img: `${__imageData}` };".into());
        assert!(tpl_interp.requires_image_trigger());
    }

    #[test]
    fn atomic_debounce_state_drain_keeps_raw_data_and_image_flag_consistent() {
        let state = parking_lot::Mutex::new(HashMap::new());
        state.lock().insert(
            "dev-cam".to_string(),
            DeviceDebounceState {
                raw_data: serde_json::json!({ "seq": 1, "image": "old" }),
                image_dirty: false,
                dirty: true,
                seq: 1,
            },
        );

        // Concurrent image frame arrives before waking heartbeat task drains state.
        {
            let mut map = state.lock();
            let entry = map.get_mut("dev-cam").unwrap();
            entry.raw_data = serde_json::json!({ "seq": 2, "image": "new" });
            entry.image_dirty = true;
            entry.dirty = true;
            entry.seq = 2;
        }

        // First drain sees the matching new raw_data, dirty flag, and seq together.
        let (raw1, dirty1, seq1) = drain_debounce_state(&state, "dev-cam").unwrap();
        assert_eq!(raw1["seq"], 2);
        assert_eq!(raw1["image"], "new");
        assert!(dirty1);
        assert_eq!(seq1, 2);

        // Second drain with no new arrival returns None (prevents duplicate execution race).
        assert!(drain_debounce_state(&state, "dev-cam").is_none());

        // Subsequent non-image heartbeat sets dirty again with clean image_dirty.
        {
            let mut map = state.lock();
            let entry = map.get_mut("dev-cam").unwrap();
            entry.raw_data = serde_json::json!({ "seq": 3, "battery": 95 });
            entry.dirty = true;
            entry.seq = 3;
        }
        let (raw2, dirty2, seq2) = drain_debounce_state(&state, "dev-cam").unwrap();
        assert_eq!(raw2["seq"], 3);
        assert!(!dirty2);
        assert_eq!(seq2, 3);

        // Evicted device returns None cleanly.
        assert!(drain_debounce_state(&state, "evicted").is_none());
    }

    #[test]
    fn coordinator_ignores_out_of_order_stale_batch_overwrite() {
        let coordinator = DeviceInFlightCoordinator::default();
        let b1 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 1 }),
            device_type: Some("cam".into()),
            had_new_image: false,
            seq: 1,
        };
        assert!(coordinator.try_begin_or_enqueue("dev-1", b1).is_some());

        // Newer seq=3 arrives while worker is active.
        let b3 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 3 }),
            device_type: Some("cam".into()),
            had_new_image: false,
            seq: 3,
        };
        assert!(coordinator.try_begin_or_enqueue("dev-1", b3).is_none());

        // Late-resuming task with stale seq=2 arrives AFTER seq=3: must NOT overwrite seq=3,
        // while still preserving had_new_image=true if seq=2 carried an image.
        let b2 = PendingDeviceBatch {
            raw_data: serde_json::json!({ "seq": 2 }),
            device_type: Some("cam".into()),
            had_new_image: true,
            seq: 2,
        };
        assert!(coordinator.try_begin_or_enqueue("dev-1", b2).is_none());

        let next = coordinator.take_next_or_finish("dev-1").unwrap();
        assert_eq!(next.seq, 3);
        assert_eq!(next.raw_data["seq"], 3);
        assert!(next.had_new_image);
    }

    struct TestDebounceEntryGuard {
        timers: Arc<parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>>,
        device_id: String,
        generation: u64,
    }

    impl Drop for TestDebounceEntryGuard {
        fn drop(&mut self) {
            let mut map = self.timers.lock();
            if map
                .get(&self.device_id)
                .is_some_and(|(g, _)| *g == self.generation)
            {
                map.remove(&self.device_id);
            }
        }
    }

    #[tokio::test]
    async fn heartbeat_during_active_worker_does_not_abort_and_coalesces_next_batch() {
        let timers: Arc<parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>> =
            Arc::new(parking_lot::Mutex::new(HashMap::new()));
        let image_dirty: Arc<parking_lot::Mutex<HashMap<String, bool>>> =
            Arc::new(parking_lot::Mutex::new(HashMap::new()));
        let coordinator = Arc::new(DeviceInFlightCoordinator::default());
        let completed: Arc<parking_lot::Mutex<Vec<(i64, bool)>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));
        let completed_rx = Arc::clone(&completed);

        let schedule =
            |generation: u64,
             seq: i64,
             is_image: bool,
             timers: Arc<parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>>,
             image_dirty: Arc<parking_lot::Mutex<HashMap<String, bool>>>,
             coordinator: Arc<DeviceInFlightCoordinator>,
             completed: Arc<parking_lot::Mutex<Vec<(i64, bool)>>>| {
                let dev = "dev-cam".to_string();
                if is_image {
                    image_dirty.lock().insert(dev.clone(), true);
                }
                let mut map = timers.lock();
                if let Some((_, existing)) = map.remove(&dev) {
                    existing.abort();
                }
                let t_guard = Arc::clone(&timers);
                let dev_guard = dev.clone();
                let handle = tokio::spawn(async move {
                    let cleanup_guard = TestDebounceEntryGuard {
                        timers: t_guard,
                        device_id: dev_guard,
                        generation,
                    };
                    tokio::time::sleep(tokio::time::Duration::from_millis(25)).await;
                    drop(cleanup_guard);

                    let had_new_image = image_dirty.lock().remove(&dev).unwrap_or(false);
                    let initial = PendingDeviceBatch {
                        raw_data: serde_json::json!({ "seq": seq }),
                        device_type: Some("cam".into()),
                        had_new_image,
                        seq: seq as u64,
                    };
                    let Some(mut batch) = coordinator.try_begin_or_enqueue(&dev, initial) else {
                        return;
                    };
                    let mut guard = InFlightWorkerGuard {
                        coordinator: Arc::clone(&coordinator),
                        device_id: dev.clone(),
                        active: true,
                    };
                    loop {
                        tokio::time::sleep(tokio::time::Duration::from_millis(120)).await;
                        completed
                            .lock()
                            .push((batch.raw_data["seq"].as_i64().unwrap(), batch.had_new_image));
                        match coordinator.take_next_or_finish(&dev) {
                            Some(next) => batch = next,
                            None => {
                                guard.disarm();
                                break;
                            }
                        }
                    }
                });
                map.insert("dev-cam".to_string(), (generation, handle.abort_handle()));
            };

        // Frame 1 starts debounce (25ms) then enters 120ms worker.
        schedule(
            1,
            1,
            true,
            Arc::clone(&timers),
            Arc::clone(&image_dirty),
            Arc::clone(&coordinator),
            Arc::clone(&completed),
        );
        // Wait until worker 1 is active (after debounce detached).
        tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
        // Heartbeat arrives during active worker — must NOT abort worker 1.
        schedule(
            2,
            2,
            false,
            Arc::clone(&timers),
            Arc::clone(&image_dirty),
            Arc::clone(&coordinator),
            Arc::clone(&completed),
        );
        // Frame 2 arrives 20ms later with a new image while worker 1 is still active.
        tokio::time::sleep(tokio::time::Duration::from_millis(20)).await;
        schedule(
            3,
            3,
            true,
            Arc::clone(&timers),
            Arc::clone(&image_dirty),
            Arc::clone(&coordinator),
            Arc::clone(&completed),
        );

        tokio::time::sleep(tokio::time::Duration::from_millis(320)).await;
        let done = completed_rx.lock().clone();
        assert_eq!(
            done,
            vec![(1, true), (3, true)],
            "worker 1 must finish uninterrupted, and coalesced follow-up must carry seq=3 with had_new_image=true"
        );
    }

    #[tokio::test]
    async fn rapid_metrics_within_debounce_window_reset_timer_preserving_image_flag() {
        let timers: Arc<parking_lot::Mutex<HashMap<String, (u64, tokio::task::AbortHandle)>>> =
            Arc::new(parking_lot::Mutex::new(HashMap::new()));
        let image_dirty: Arc<parking_lot::Mutex<HashMap<String, bool>>> =
            Arc::new(parking_lot::Mutex::new(HashMap::new()));
        let fired: Arc<parking_lot::Mutex<Vec<(u64, bool)>>> =
            Arc::new(parking_lot::Mutex::new(Vec::new()));

        let schedule = |generation: u64, is_image: bool| {
            let timers = Arc::clone(&timers);
            let image_dirty = Arc::clone(&image_dirty);
            let fired = Arc::clone(&fired);
            if is_image {
                image_dirty.lock().insert("dev-1".to_string(), true);
            }
            let mut map = timers.lock();
            if let Some((_, existing)) = map.remove("dev-1") {
                existing.abort();
            }
            let t_guard = Arc::clone(&timers);
            let handle = tokio::spawn(async move {
                let cleanup_guard = TestDebounceEntryGuard {
                    timers: t_guard,
                    device_id: "dev-1".to_string(),
                    generation,
                };
                tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;
                drop(cleanup_guard);
                let had_new_image = image_dirty.lock().remove("dev-1").unwrap_or(false);
                fired.lock().push((generation, had_new_image));
            });
            map.insert("dev-1".to_string(), (generation, handle.abort_handle()));
        };

        // Image arrives, then a non-image metric arrives 15ms later inside debounce window.
        schedule(1, true);
        tokio::time::sleep(tokio::time::Duration::from_millis(15)).await;
        schedule(2, false);
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;

        assert_eq!(
            fired.lock().clone(),
            vec![(2, true)],
            "sleeping timer gen 1 must be cancelled without losing had_new_image"
        );
    }

    #[test]
    fn late_resuming_image_batch_enqueues_followup_when_active_worker_had_no_image() {
        let coord = DeviceInFlightCoordinator::default();
        // Newer non-image heartbeat (seq=2) begins first.
        let active = coord
            .try_begin_or_enqueue(
                "cam-1",
                PendingDeviceBatch {
                    raw_data: serde_json::json!({ "values": { "battery": 95, "img": "data:image/jpeg;base64,..." } }),
                    device_type: Some("ne101_camera".into()),
                    had_new_image: false,
                    seq: 2,
                },
            )
            .expect("heartbeat starts active worker");
        assert!(!active.had_new_image);

        // Older image batch (seq=1) resumes late while slot.pending is None.
        let coalesced = coord.try_begin_or_enqueue(
            "cam-1",
            PendingDeviceBatch {
                raw_data: serde_json::json!({ "values": { "battery": 94, "img": "old" } }),
                device_type: Some("ne101_camera".into()),
                had_new_image: true,
                seq: 1,
            },
        );
        assert!(coalesced.is_none());

        // Worker finishes seq=2 and MUST pick up a follow-up batch with latest raw_data
        // (battery=95) and had_new_image=true so vision transforms are not skipped.
        let followup = coord
            .take_next_or_finish("cam-1")
            .expect("must schedule vision follow-up");
        assert!(followup.had_new_image);
        assert_eq!(followup.seq, 2);
        assert_eq!(followup.raw_data["values"]["battery"], 95);
        assert!(coord.take_next_or_finish("cam-1").is_none());
    }
}

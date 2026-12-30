//! Rule engine v2 — event-driven, no polling.
//!
//! The engine evaluates rules **only** when data changes arrive via
//! [`RuleEngine::on_data_update`]. A subscription index maps each
//! `DataSourceId` → relevant `RuleId`s so only affected rules are evaluated.

use std::collections::{HashMap, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use neomind_core::datasource::DataSourceId;
use parking_lot::RwLock as StdRwLock;
use tokio::sync::RwLock;

use crate::device_integration::DeviceActionExecutor;
use crate::error::RuleError;
use crate::extension_integration::ExtensionActionExecutor;
use crate::models::{
    CompiledRule, ExecuteTarget, NotifySeverity, RuleAction, RuleCondition, RuleExecutionResult,
    RuleId, RuleTrigger, RuleValue, ValueProvider,
};
use crate::store::RuleStore;

// ---------------------------------------------------------------------------
// Type aliases for optional dependencies
// ---------------------------------------------------------------------------

type OptionMessageManager = Arc<tokio::sync::RwLock<Option<Arc<neomind_messages::MessageManager>>>>;
type OptionDeviceActionExecutor = Arc<tokio::sync::RwLock<Option<Arc<DeviceActionExecutor>>>>;
type OptionExtensionActionExecutor = Arc<tokio::sync::RwLock<Option<Arc<ExtensionActionExecutor>>>>;

pub type AgentTriggerCallback = Arc<
    dyn Fn(
            String,
            Option<String>,
            Option<serde_json::Value>,
        ) -> Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>>
        + Send
        + Sync,
>;
type OptionAgentTriggerCallback = Arc<tokio::sync::RwLock<Option<AgentTriggerCallback>>>;

// ---------------------------------------------------------------------------
// In-memory value provider (testing)
// ---------------------------------------------------------------------------

/// Simple in-memory value provider for testing.
pub struct InMemoryValueProvider {
    values: Arc<StdRwLock<HashMap<String, RuleValue>>>,
}

impl Default for InMemoryValueProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryValueProvider {
    pub fn new() -> Self {
        Self {
            values: Arc::new(StdRwLock::new(HashMap::new())),
        }
    }

    /// Set a numeric value. Key format: `source_type:source_id:field_path`.
    pub fn set_value(&self, source_key: &str, value: f64) {
        let mut values = self.values.write();
        values.insert(source_key.to_string(), RuleValue::Number(value));
    }

    /// Set a string value. Key format: `source_type:source_id:field_path`.
    pub fn set_string_value(&self, source_key: &str, value: &str) {
        let mut values = self.values.write();
        values.insert(source_key.to_string(), RuleValue::Text(value.to_string()));
    }
}

impl ValueProvider for InMemoryValueProvider {
    fn get_by_source(&self, source: &DataSourceId) -> Option<RuleValue> {
        let key = source.storage_key();
        let values = self.values.read();
        values.get(&key).cloned()
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ---------------------------------------------------------------------------
// Rule engine
// ---------------------------------------------------------------------------

/// Maximum number of in-memory history entries per engine instance.
const MAX_HISTORY_SIZE: usize = 1000;

/// Maximum number of concurrently spawned rule actions across all rules.
const MAX_CONCURRENT_RULE_ACTIONS: usize = 32;

/// Event-driven rule engine.
///
/// Rules are evaluated only when [`on_data_update`] is called — no polling.
pub struct RuleEngine {
    /// All registered rules.
    // parking_lot (sync): consumed from both sync and async contexts; the
    // tokio lock forced try_read in the sync rebuild path, which silently
    // SKIPPED the rebuild under trigger-path contention — a rule added in
    // that window never entered subscription_index until the next CRUD.
    pub(crate) rules: Arc<StdRwLock<HashMap<RuleId, CompiledRule>>>,
    /// Subscription index: DataSourceId → Vec<RuleId>
    subscription_index: Arc<StdRwLock<HashMap<String, Arc<Vec<RuleId>>>>>,
    /// Cooldown tracking: RuleId → last trigger Instant
    pub(crate) cooldowns: Arc<StdRwLock<HashMap<RuleId, Instant>>>,
    /// Rules whose active cooldown was triggered by a `FalsePositive`-suppressed
    /// notification (capped to 60s and cleared immediately once `!condition_met`).
    suppressed_cooldowns: Arc<StdRwLock<std::collections::HashSet<RuleId>>>,
    /// Consecutive all-actions-failed count per rule. Gates the cooldown
    /// refund so a persistently-failing rule paces itself instead of re-firing
    /// on every matching data point.
    consecutive_action_failures: Arc<StdRwLock<HashMap<RuleId, u32>>>,
    /// Value provider for condition evaluation.
    pub(crate) value_provider: Arc<dyn ValueProvider>,
    /// In-memory execution history.
    pub(crate) history: Arc<RwLock<VecDeque<RuleExecutionResult>>>,
    // Optional executors
    message_manager: OptionMessageManager,
    device_action_executor: OptionDeviceActionExecutor,
    extension_action_executor: OptionExtensionActionExecutor,
    agent_trigger: OptionAgentTriggerCallback,
    /// Persistent rule store.
    pub(crate) rule_store: Arc<StdRwLock<Option<Arc<RuleStore>>>>,
    /// Optional EventBus — publishes RuleEvaluated/RuleTriggered/RuleExecuted
    /// so the frontend / extension subscriptions / agents can react in real
    /// time instead of polling the history API. Wired at construction; the
    /// engine degrades gracefully to no-publish when absent.
    event_bus: Arc<tokio::sync::RwLock<Option<Arc<neomind_core::EventBus>>>>,
    /// Pending `for_duration` expiry timers keyed by rule id: `(generation, AbortHandle)`.
    for_duration_timers: Arc<StdRwLock<HashMap<RuleId, (u64, tokio::task::AbortHandle)>>>,
    /// Monotonic generation counter preventing a waking timer from removing a newer timer.
    for_duration_timer_gen: Arc<std::sync::atomic::AtomicU64>,
    /// Bounds total concurrent spawned rule actions (Notify / Execute / TriggerAgent / RunOperator).
    action_semaphore: Arc<tokio::sync::Semaphore>,
    /// Optional host-injected System One resolver for async alert triage.
    decision_resolver: Arc<StdRwLock<Option<crate::sysone_triage::DecisionRuntimeResolver>>>,
}

/// Identifies the rule execution an action is running under.
///
/// `(rule_id, triggered_at)` *is* this execution's identity: that pair is what
/// `RuleStore::save_history` keys the history row by. Pointing the artifacts an
/// action leaves behind at their execution therefore needs no new id field and
/// no storage format change — and the timestamp used here must be the same one
/// the history row is written with, or the reference dangles.
#[derive(Debug, Clone)]
struct RuleExecutionRef {
    rule_id: RuleId,
    triggered_at: chrono::DateTime<chrono::Utc>,
    rule_name: String,
}

impl RuleEngine {
    /// Create a new engine.
    pub fn new(value_provider: Arc<dyn ValueProvider>) -> Self {
        Self {
            rules: Arc::new(StdRwLock::new(HashMap::new())),
            subscription_index: Arc::new(StdRwLock::new(HashMap::new())),
            cooldowns: Arc::new(StdRwLock::new(HashMap::new())),
            suppressed_cooldowns: Arc::new(StdRwLock::new(std::collections::HashSet::new())),
            consecutive_action_failures: Arc::new(StdRwLock::new(HashMap::new())),
            value_provider,
            history: Arc::new(RwLock::new(VecDeque::new())),
            message_manager: Arc::new(tokio::sync::RwLock::new(None)),
            device_action_executor: Arc::new(tokio::sync::RwLock::new(None)),
            extension_action_executor: Arc::new(tokio::sync::RwLock::new(None)),
            agent_trigger: Arc::new(tokio::sync::RwLock::new(None)),
            rule_store: Arc::new(StdRwLock::new(None)),
            event_bus: Arc::new(tokio::sync::RwLock::new(None)),
            for_duration_timers: Arc::new(StdRwLock::new(HashMap::new())),
            for_duration_timer_gen: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            action_semaphore: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_RULE_ACTIONS)),
            decision_resolver: Arc::new(StdRwLock::new(None)),
        }
    }

    /// Cheap internal handle clone sharing all underlying Arc state (used by
    /// `for_duration` expiry timers).
    fn clone_handle(&self) -> Self {
        Self {
            rules: Arc::clone(&self.rules),
            subscription_index: Arc::clone(&self.subscription_index),
            cooldowns: Arc::clone(&self.cooldowns),
            suppressed_cooldowns: Arc::clone(&self.suppressed_cooldowns),
            consecutive_action_failures: Arc::clone(&self.consecutive_action_failures),
            value_provider: Arc::clone(&self.value_provider),
            history: Arc::clone(&self.history),
            message_manager: Arc::clone(&self.message_manager),
            device_action_executor: Arc::clone(&self.device_action_executor),
            extension_action_executor: Arc::clone(&self.extension_action_executor),
            agent_trigger: Arc::clone(&self.agent_trigger),
            rule_store: Arc::clone(&self.rule_store),
            event_bus: Arc::clone(&self.event_bus),
            for_duration_timers: Arc::clone(&self.for_duration_timers),
            for_duration_timer_gen: Arc::clone(&self.for_duration_timer_gen),
            action_semaphore: Arc::clone(&self.action_semaphore),
            decision_resolver: Arc::clone(&self.decision_resolver),
        }
    }

    /// Cancel and remove any pending `for_duration` expiry timer for `rule_id`.
    fn cancel_for_duration_timer(&self, rule_id: &RuleId) {
        if let Some((_, handle)) = self.for_duration_timers.write().remove(rule_id) {
            handle.abort();
        }
    }

    /// Spawn a bounded per-rule timer that re-evaluates `rule_id` once
    /// `wait` (+ 50ms cushion) elapses, provided the rule is still enabled and
    /// `condition_since` still equals `expected_since`. Any existing timer for
    /// the same rule is aborted and replaced.
    fn schedule_for_duration_timer(
        &self,
        rule_id: RuleId,
        expected_since: chrono::DateTime<Utc>,
        wait: Duration,
    ) {
        let timer_gen = self
            .for_duration_timer_gen
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let engine = self.clone_handle();
        let timer_rule_id = rule_id.clone();
        let sleep_dur = wait.saturating_add(Duration::from_millis(50));
        let handle = tokio::spawn(async move {
            tokio::time::sleep(sleep_dur).await;
            // Remove only if our generation is still the active entry so a
            // waking timer can never delete a newer replacement timer.
            {
                let mut timers = engine.for_duration_timers.write();
                if timers
                    .get(&timer_rule_id)
                    .is_some_and(|(stored_gen, _)| *stored_gen == timer_gen)
                {
                    timers.remove(&timer_rule_id);
                }
            }

            let should_eval = {
                let rules = engine.rules.read();
                rules
                    .get(&timer_rule_id)
                    .is_some_and(|r| r.enabled && r.state.condition_since == Some(expected_since))
            };
            if should_eval {
                if let Err(e) = engine.evaluate_and_fire(&timer_rule_id).await {
                    tracing::warn!(
                        rule_id = %timer_rule_id,
                        error = %e,
                        "for_duration expiry evaluation failed"
                    );
                }
            }
        });

        let mut timers = self.for_duration_timers.write();
        if !handle.is_finished() {
            if let Some((prev_gen, prev_handle)) = timers.get(&rule_id) {
                if *prev_gen > timer_gen {
                    handle.abort();
                    return;
                }
                prev_handle.abort();
            }
            timers.insert(rule_id, (timer_gen, handle.abort_handle()));
        }
    }

    /// Attach the EventBus so rule lifecycle becomes observable in real time.
    pub fn with_event_bus(mut self, bus: Option<Arc<neomind_core::EventBus>>) -> Self {
        self.event_bus = Arc::new(tokio::sync::RwLock::new(bus));
        self
    }

    /// Fire-and-forget publish. The engine never depends on a subscriber
    /// being present; a publish that finds no bus (or a busy one) is dropped.
    async fn publish(&self, event: neomind_core::event::NeoMindEvent) {
        let bus = self.event_bus.read().await.clone();
        if let Some(bus) = bus {
            let _ = bus.publish(event).await;
        }
    }

    // -- Setters for optional dependencies --

    pub fn set_rule_store(&self, store: Arc<RuleStore>) {
        *self.rule_store.write() = Some(store);
    }

    pub async fn set_message_manager(&self, mm: Arc<neomind_messages::MessageManager>) {
        *self.message_manager.write().await = Some(mm);
    }

    pub async fn set_device_action_executor(&self, ex: Arc<DeviceActionExecutor>) {
        *self.device_action_executor.write().await = Some(ex);
    }

    pub async fn set_extension_action_executor(&self, ex: Arc<ExtensionActionExecutor>) {
        *self.extension_action_executor.write().await = Some(ex);
    }

    pub async fn set_agent_trigger_callback(&self, cb: AgentTriggerCallback) {
        *self.agent_trigger.write().await = Some(cb);
    }

    pub fn set_decision_resolver(&self, resolver: crate::sysone_triage::DecisionRuntimeResolver) {
        *self.decision_resolver.write() = Some(resolver);
    }

    // -- Rule CRUD --

    /// Add a compiled rule. Rebuilds subscription index for the rule.
    pub async fn add_rule(&self, rule: CompiledRule) -> Result<(), RuleError> {
        let id = rule.id.clone();
        let mut rules = self.rules.write();
        rules.insert(id, rule);
        drop(rules);
        // Rebuild after insert so the index reflects the new state
        self.rebuild_all_subscriptions();
        Ok(())
    }

    /// Remove a rule and its subscription entries.
    pub async fn remove_rule(&self, id: &RuleId) -> Result<bool, RuleError> {
        self.cancel_for_duration_timer(id);
        let mut rules = self.rules.write();
        let removed = rules.remove(id).is_some();
        drop(rules);
        if removed {
            self.rebuild_all_subscriptions();
            // Clean up cooldown and failure counters for removed rule
            self.cooldowns.write().remove(id);
            self.suppressed_cooldowns.write().remove(id);
            self.consecutive_action_failures.write().remove(id);
        }
        Ok(removed)
    }

    /// Update an existing rule (or insert if new).
    pub async fn update_rule(&self, mut rule: CompiledRule) -> Result<(), RuleError> {
        let id = rule.id.clone();
        // Reset condition_since so editing a rule never carries over stale
        // elapsed time into the updated condition's for_duration check.
        rule.state.condition_since = None;
        self.cancel_for_duration_timer(&id);
        let mut rules = self.rules.write();
        rules.insert(id, rule);
        drop(rules);
        // Rebuild after insert so the index reflects the new state
        self.rebuild_all_subscriptions();
        Ok(())
    }

    /// Get a rule by ID.
    pub async fn get_rule(&self, id: &RuleId) -> Option<CompiledRule> {
        self.rules.read().get(id).cloned()
    }

    /// List all rules.
    pub async fn list_rules(&self) -> Vec<CompiledRule> {
        self.rules.read().values().cloned().collect()
    }

    /// Enable / disable a rule.
    pub async fn set_enabled(&self, id: &RuleId, enabled: bool) -> Result<(), RuleError> {
        if !enabled {
            self.cancel_for_duration_timer(id);
        }
        let mut rules = self.rules.write();
        match rules.get_mut(id) {
            Some(rule) => {
                rule.enabled = enabled;
                if !enabled {
                    rule.state.condition_since = None;
                }
                rule.updated_at = Utc::now();
                Ok(())
            }
            None => Err(RuleError::NotFound(id.to_string())),
        }
    }

    // -- Subscription index --

    fn rebuild_all_subscriptions(&self) {
        // [contention-safe] parking_lot read — the old tokio try_read silently
        // kept the STALE index whenever the trigger path held the write lock
        // (update_condition_since / update_rule_state_after_trigger take it on
        // every firing), so a rule added during active triggering could exist
        // in `rules` but never in subscription_index — silently unevaluated
        // until some later rule CRUD happened to succeed. A blocking read of
        // a short critical section cannot skip.
        let rules = self.rules.read();
        let mut idx = HashMap::new();
        for rule in rules.values() {
            if let RuleTrigger::DataChange { sources } = &rule.trigger {
                for source in sources {
                    let key = source.storage_key();
                    let entry = idx.entry(key).or_insert_with(Vec::new);
                    if !entry.contains(&rule.id) {
                        entry.push(rule.id.clone());
                    }
                }
            }
        }
        let idx: HashMap<String, Arc<Vec<RuleId>>> =
            idx.into_iter().map(|(k, v)| (k, Arc::new(v))).collect();
        *self.subscription_index.write() = idx;
    }

    /// Return device_ids referenced by any rule whose subscription index entry
    /// matches `device:<id>:<metric_name>`.
    ///
    /// Used by `DeviceStatusEmitter` to know which devices need their virtual metric
    /// refreshed. O(N) over the subscription index (bounded by rule count).
    pub fn subscribed_virtual_metric_devices(&self, metric_name: &str) -> Vec<String> {
        let idx = self.subscription_index.read();
        let suffix = format!(":{}", metric_name);
        let mut devices: Vec<String> = Vec::new();
        for key in idx.keys() {
            // storage_key format for devices is "device:<id>:<metric>"
            if let Some(rest) = key.strip_prefix("device:") {
                if let Some(device_id) = rest.strip_suffix(&suffix) {
                    devices.push(device_id.to_string());
                }
            }
        }
        devices
    }

    // -- Core: data-driven evaluation --

    /// Called when a data source value changes.
    ///
    /// 1. Look up affected rules via subscription index
    /// 2. Check cooldown
    /// 3. Evaluate condition
    /// 4. Check for_duration
    /// 5. Execute actions
    /// 6. Persist history + state
    /// 7. Set cooldown
    pub async fn on_data_update(&self, source: &DataSourceId, _value: RuleValue) {
        let source_key = source.storage_key();

        // 1. Find affected rules
        let affected: Arc<Vec<RuleId>> = {
            let idx = self.subscription_index.read();
            idx.get(&source_key).cloned().unwrap_or_default()
        };

        if affected.is_empty() {
            return;
        }

        for rule_id in &*affected {
            if let Err(e) = self.evaluate_and_fire(rule_id).await {
                tracing::warn!(rule_id = %rule_id, error = %e, "Rule evaluation failed");
            }
        }
    }

    /// Manually trigger a rule by ID (for Manual / Schedule triggers).
    pub async fn execute_rule(&self, id: &RuleId) -> RuleExecutionResult {
        let start = Instant::now();
        let now = Utc::now();

        let rule = {
            let rules = self.rules.read();
            rules.get(id).cloned()
        };

        let Some(rule) = rule else {
            return RuleExecutionResult {
                rule_id: id.clone(),
                rule_name: "Unknown".to_string(),
                success: false,
                actions_executed: Vec::new(),
                error: Some("Rule not found".to_string()),
                duration_ms: 0,
                triggered_at: now,
            };
        };

        // Check cooldown (prevents cron double-firing and rapid manual re-triggers)
        if self.is_in_cooldown(id, &rule) {
            tracing::debug!(rule_id = %id, "Rule execution skipped due to cooldown");
            return RuleExecutionResult {
                rule_id: id.clone(),
                rule_name: rule.name.clone(),
                success: false,
                actions_executed: Vec::new(),
                error: Some("Rule is in cooldown".to_string()),
                duration_ms: 0,
                triggered_at: now,
            };
        }

        // Evaluate condition (if any)
        if let Some(ref cond) = rule.condition {
            let eval_result = panic::catch_unwind(AssertUnwindSafe(|| {
                cond.evaluate(self.value_provider.as_ref())
            }));
            match eval_result {
                Ok(true) => {}
                Ok(false) | Err(_) => {
                    // Reset condition_since on failure
                    self.cancel_for_duration_timer(id);
                    self.update_condition_since(id, false).await;
                    return RuleExecutionResult {
                        rule_id: id.clone(),
                        rule_name: rule.name.clone(),
                        success: false,
                        actions_executed: Vec::new(),
                        error: Some("Condition not met".to_string()),
                        duration_ms: start.elapsed().as_millis() as u64,
                        triggered_at: now,
                    };
                }
            }
        }

        // Check for_duration for Schedule triggers (consistent with evaluate_and_fire).
        // Manual triggers skip this — the user explicitly requested immediate execution.
        if let (Some(dur), RuleTrigger::Schedule { .. }) = (rule.for_duration, &rule.trigger) {
            let since = self.update_condition_since(id, true).await;
            match since {
                Some(since_time) => {
                    let elapsed = Utc::now()
                        .signed_duration_since(since_time)
                        .to_std()
                        .unwrap_or(Duration::ZERO);
                    if elapsed < dur {
                        tracing::debug!(
                            rule_id = %id,
                            elapsed_s = elapsed.as_secs(),
                            required_s = dur.as_secs(),
                            "Rule condition not yet sustained for required duration"
                        );
                        return RuleExecutionResult {
                            rule_id: id.clone(),
                            rule_name: rule.name.clone(),
                            success: false,
                            actions_executed: Vec::new(),
                            error: Some(format!(
                                "Condition sustained for {:?}, requires {:?}",
                                elapsed, dur
                            )),
                            duration_ms: start.elapsed().as_millis() as u64,
                            triggered_at: now,
                        };
                    }
                }
                None => {
                    // Just set condition_since, wait for next scheduled evaluation
                    return RuleExecutionResult {
                        rule_id: id.clone(),
                        rule_name: rule.name.clone(),
                        success: false,
                        actions_executed: Vec::new(),
                        error: Some(
                            "Condition timing started, awaiting sustained duration".to_string(),
                        ),
                        duration_ms: start.elapsed().as_millis() as u64,
                        triggered_at: now,
                    };
                }
            }
        }

        // Atomically claim cooldown — prevents concurrent double-fire
        if !self.try_claim_cooldown(id, rule.cooldown) {
            tracing::debug!(rule_id = %id, "Rule execution skipped due to cooldown (atomic claim)");
            return RuleExecutionResult {
                rule_id: id.clone(),
                rule_name: rule.name.clone(),
                success: false,
                actions_executed: Vec::new(),
                error: Some("Rule is in cooldown".to_string()),
                duration_ms: start.elapsed().as_millis() as u64,
                triggered_at: now,
            };
        }

        // Extract trigger value for message placeholder substitution
        let (_, trigger_value, trigger_source) = rule
            .condition
            .as_ref()
            .map(|c| Self::extract_trigger_value(c, self.value_provider.as_ref()))
            .unwrap_or((None, None, None));

        // Execute actions
        let mut actions_executed = Vec::new();
        let mut error = None;

        let execution = RuleExecutionRef {
            rule_id: id.clone(),
            triggered_at: now,
            rule_name: rule.name.clone(),
        };
        for (action_idx, action) in rule.actions.iter().enumerate() {
            match self
                .execute_action(
                    action,
                    action_idx,
                    &execution,
                    trigger_value.as_deref(),
                    trigger_source.as_deref(),
                )
                .await
            {
                Ok(name) => actions_executed.push(name),
                Err(e) => {
                    tracing::warn!(
                        rule_id = %id,
                        action = ?action,
                        error = %e,
                        "Action execution failed"
                    );
                    if error.is_none() {
                        error = Some(e);
                    }
                }
            }
        }

        // If ALL actions failed, retry quickly so critical-sensor rules don't
        // silently miss alerts due to a transient failure (device offline,
        // extension down). But pace the retries: refund the cooldown ONLY on the
        // first consecutive failure (immediate retry on next match); on repeat
        // failures leave the cooldown claimed so the rule fires at most once
        // per cooldown window. Without this cap, a rule bound to a high-rate
        // stream whose only actions persistently fail (e.g. a lone Execute
        // against an offline device — Notify essentially always succeeds, so it
        // only applies to action sets with no Notify) would re-fire on every
        // data point and flood rule_history (0.9.11 implicitly rate-limited via
        // the held cooldown; 8d3d0349's full refund removed that cap).
        if actions_executed.is_empty() && error.is_some() {
            let first_consecutive = {
                let mut failures = self.consecutive_action_failures.write();
                let count = failures.entry(id.clone()).or_insert(0);
                let was_zero = *count == 0;
                *count += 1;
                was_zero
            };
            if first_consecutive {
                self.cooldowns.write().remove(id);
                tracing::warn!(
                    rule_id = %id,
                    "All actions failed — refunded cooldown for one immediate retry"
                );
            } else {
                tracing::warn!(
                    rule_id = %id,
                    "All actions failed again — cooldown held to pace retries (avoids rule_history flood)"
                );
            }
        } else if !actions_executed.is_empty() {
            // At least one action succeeded → clear the consecutive-failure counter.
            self.consecutive_action_failures.write().remove(id);
        }

        // Update state (cooldown already claimed before action execution)
        self.update_rule_state_after_trigger(id).await;

        let result = RuleExecutionResult {
            rule_id: id.clone(),
            rule_name: rule.name.clone(),
            success: error.is_none(),
            actions_executed,
            error,
            duration_ms: start.elapsed().as_millis() as u64,
            triggered_at: now,
        };

        self.record_history(result.clone()).await;
        result
    }

    /// Evaluate a single rule and fire actions if conditions are met.
    async fn evaluate_and_fire(&self, rule_id: &RuleId) -> Result<(), RuleError> {
        let rule = {
            let rules = self.rules.read();
            rules.get(rule_id).cloned()
        };
        let Some(rule) = rule else {
            return Err(RuleError::NotFound(rule_id.to_string()));
        };

        if !rule.enabled {
            return Ok(());
        }

        // Check cooldown
        if self.is_in_cooldown(rule_id, &rule) {
            return Ok(());
        }

        // Evaluate condition
        let cond = match &rule.condition {
            Some(c) => c,
            None => return Ok(()), // DataChange with no condition → skip
        };

        let condition_met = panic::catch_unwind(AssertUnwindSafe(|| {
            cond.evaluate(self.value_provider.as_ref())
        }))
        .unwrap_or(false);

        self.publish(neomind_core::event::NeoMindEvent::RuleEvaluated {
            rule_id: rule_id.to_string(),
            rule_name: rule.name.clone(),
            condition_met,
            timestamp: Utc::now().timestamp(),
        })
        .await;

        if !condition_met {
            // Reset condition_since and cancel any pending for_duration timer.
            // If the current cooldown came from a Pillar A false-alarm suppression,
            // release it immediately once normal readings resume so genuine
            // subsequent emergencies are never blinded by a long rule cooldown.
            self.cancel_for_duration_timer(rule_id);
            self.update_condition_since(rule_id, false).await;
            if self.suppressed_cooldowns.write().remove(rule_id) {
                self.cooldowns.write().remove(rule_id);
            }
            return Ok(());
        }

        // Check for_duration
        if let Some(dur) = rule.for_duration {
            if dur > Duration::ZERO {
                let (since, newly_started) =
                    self.update_condition_since_tracked(rule_id, true).await;
                match since {
                    Some(since_time) => {
                        let elapsed = Utc::now()
                            .signed_duration_since(since_time)
                            .to_std()
                            .unwrap_or(Duration::ZERO);
                        if elapsed < dur {
                            if newly_started {
                                self.schedule_for_duration_timer(rule_id.clone(), since_time, dur);
                            } else if !self.for_duration_timers.read().contains_key(rule_id) {
                                self.schedule_for_duration_timer(
                                    rule_id.clone(),
                                    since_time,
                                    dur.saturating_sub(elapsed),
                                );
                            }
                            return Ok(()); // Not yet sustained long enough
                        }
                    }
                    None => return Ok(()), // Just set, wait for next evaluation
                }
            }
        }

        // Atomically claim cooldown slot — prevents concurrent double-fire
        // (closes the TOCTOU window between the initial check and action exec).
        if !self.try_claim_cooldown(rule_id, rule.cooldown) {
            return Ok(());
        }

        // Extract trigger value for message placeholder substitution
        let (trigger_value, trigger_value_display, trigger_source) =
            Self::extract_trigger_value(cond, self.value_provider.as_ref());

        self.publish(neomind_core::event::NeoMindEvent::RuleTriggered {
            rule_id: rule_id.to_string(),
            rule_name: rule.name.clone(),
            trigger_value: trigger_value.unwrap_or(0.0),
            actions: rule
                .actions
                .iter()
                .map(|a| a.action_type().to_string())
                .collect(),
            timestamp: Utc::now().timestamp(),
        })
        .await;

        // Fire actions. The instant is captured once and reused for the
        // history row below: it is the execution's identity, so the reference
        // stamped on the artifacts must be the same one the row is keyed by.
        let start = Instant::now();
        let triggered_at = Utc::now();
        let execution = RuleExecutionRef {
            rule_id: rule_id.clone(),
            triggered_at,
            rule_name: rule.name.clone(),
        };
        let mut actions_executed = Vec::new();
        let mut first_error = None;
        for (action_idx, action) in rule.actions.iter().enumerate() {
            match self
                .execute_action(
                    action,
                    action_idx,
                    &execution,
                    trigger_value_display.as_deref(),
                    trigger_source.as_deref(),
                )
                .await
            {
                Ok(name) => actions_executed.push(name),
                Err(e) => {
                    tracing::warn!(
                        rule_id = %rule_id,
                        action = ?action,
                        error = %e,
                        "Action execution failed"
                    );
                    if first_error.is_none() {
                        first_error = Some(e);
                    }
                }
            }
        }

        // Mirror execute_rule's one-shot cooldown refund when every action failed
        // synchronously (e.g. action_semaphore contention during a burst).
        if actions_executed.is_empty() && first_error.is_some() {
            let mut failures = self.consecutive_action_failures.write();
            let count = failures.entry(rule_id.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                drop(failures);
                self.cooldowns.write().remove(rule_id);
                self.suppressed_cooldowns.write().remove(rule_id);
                tracing::warn!(
                    rule_id = %rule_id,
                    "All actions failed in evaluate_and_fire — refunded cooldown for one immediate retry"
                );
            }
        } else if !actions_executed.is_empty() {
            self.consecutive_action_failures.write().remove(rule_id);
        }

        // Update state (cooldown already claimed before action execution)
        self.update_rule_state_after_trigger(rule_id).await;

        // Record history
        self.record_history(RuleExecutionResult {
            rule_id: rule_id.clone(),
            rule_name: rule.name.clone(),
            success: first_error.is_none(),
            actions_executed,
            error: first_error,
            duration_ms: start.elapsed().as_millis() as u64,
            triggered_at,
        })
        .await;

        Ok(())
    }

    // -- Action execution --

    /// Substitute `{value}` and `{source_id}` placeholders in a message template.
    fn substitute_placeholders(
        message: &str,
        value_display: Option<&str>,
        source: Option<&str>,
    ) -> String {
        let mut result = message.to_string();
        // `{value}` renders the trigger value's DISPLAY form — a string rule
        // (contains/regex on Text) used to leave the literal `{value}` in the
        // alert because only numbers were ever substituted.
        if let Some(v) = value_display {
            result = result.replace("{value}", v);
        }
        if let Some(s) = source {
            result = result.replace("{source_id}", s);
        }
        result
    }

    /// Extract the primary trigger value and source from a condition tree.
    /// Returns the first leaf condition's current value and source key.
    fn extract_trigger_value(
        condition: &RuleCondition,
        provider: &dyn ValueProvider,
    ) -> (Option<f64>, Option<String>, Option<String>) {
        // Returns (numeric_value, display_value, source_key). The numeric
        // value feeds events/telemetry; the DISPLAY value feeds `{value}`
        // placeholder substitution — which used to only ever be Some for
        // numbers, so string rules rendered a literal `{value}` in alerts.
        fn display(v: &RuleValue) -> String {
            match v {
                RuleValue::Number(n) => format!("{}", n),
                RuleValue::Text(s) => s.clone(),
            }
        }
        fn find_first(
            cond: &RuleCondition,
            provider: &dyn ValueProvider,
        ) -> (Option<f64>, Option<String>, Option<String>) {
            match cond {
                RuleCondition::Comparison { source, .. } | RuleCondition::Range { source, .. } => {
                    let value = provider.get_by_source(source);
                    (
                        value.as_ref().and_then(|rv| rv.as_number()),
                        value.as_ref().map(display),
                        Some(source.storage_key()),
                    )
                }
                RuleCondition::Logical { conditions, .. } => {
                    for c in conditions {
                        let (v, d, s) = find_first(c, provider);
                        if v.is_some() || d.is_some() || s.is_some() {
                            return (v, d, s);
                        }
                    }
                    (None, None, None)
                }
            }
        }
        find_first(condition, provider)
    }

    /// Annotate a single failed spawned action on an existing execution history
    /// row while preserving all other actions and the original `duration_ms`.
    fn apply_spawned_failure(entry: &mut RuleExecutionResult, action_label: &str, failure: &str) {
        entry.success = false;
        let spawned_tag = format!("{action_label} (spawned)");
        let failed_tag = format!("{action_label} (failed: {failure})");
        if let Some(slot) = entry
            .actions_executed
            .iter_mut()
            .find(|a| *a == &spawned_tag || *a == action_label)
        {
            *slot = failed_tag;
        } else {
            entry.actions_executed.push(failed_tag);
        }
        let err_msg = format!("delivery failed: {failure}");
        match &mut entry.error {
            Some(existing) => {
                existing.push_str("; ");
                existing.push_str(&err_msg);
            }
            None => entry.error = Some(err_msg),
        }
    }

    /// Update the recorded outcome of an execution whose action was SPAWNED
    /// (accepted) and later failed for real. Loads the existing history row
    /// (preserving all other actions and `duration_ms`), annotates only the
    /// failed action, updates the in-memory deque in place, and re-saves via
    /// `spawn_blocking` so durable history never claims a delivery that did
    /// not happen.
    async fn correct_spawned_outcome(
        history: &Arc<RwLock<VecDeque<RuleExecutionResult>>>,
        store: Option<Arc<RuleStore>>,
        execution: &RuleExecutionRef,
        action_label: String,
        failure: String,
    ) {
        // The optimistic row is written by `record_history` AFTER this spawn
        // returns — a fast-failing delivery can reach this point first, and
        // the optimistic save (same identity key) would then clobber the
        // correction. Wait, bounded, for the identity to appear in the
        // in-memory deque; record_history pushes to the deque immediately
        // after its store save, so presence here means the optimistic row is
        // durable and safe to update.
        for _ in 0..40 {
            if history
                .read()
                .await
                .iter()
                .any(|r| r.rule_id == execution.rule_id && r.triggered_at == execution.triggered_at)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        // Prefer updating the live in-memory entry in place (preserving all
        // other actions & duration_ms).
        let mut corrected = {
            let mut history_guard = history.write().await;
            if let Some(entry) = history_guard.iter_mut().find(|r| {
                r.rule_id == execution.rule_id && r.triggered_at == execution.triggered_at
            }) {
                Self::apply_spawned_failure(entry, &action_label, &failure);
                Some(entry.clone())
            } else {
                None
            }
        };

        // If evicted from in-memory deque, try loading the existing row from
        // persistent storage before falling back to a minimal record.
        if corrected.is_none() {
            if let Some(ref s) = store {
                let s_load = Arc::clone(s);
                let rule_id = execution.rule_id.clone();
                let triggered_at = execution.triggered_at;
                if let Ok(Ok(rows)) =
                    tokio::task::spawn_blocking(move || s_load.load_history(&rule_id)).await
                {
                    if let Some(mut existing) =
                        rows.into_iter().find(|r| r.triggered_at == triggered_at)
                    {
                        Self::apply_spawned_failure(&mut existing, &action_label, &failure);
                        corrected = Some(existing);
                    }
                }
            }
        }

        let corrected = corrected.unwrap_or_else(|| {
            let mut fallback = RuleExecutionResult {
                rule_id: execution.rule_id.clone(),
                rule_name: execution.rule_name.clone(),
                success: false,
                actions_executed: Vec::new(),
                error: None,
                duration_ms: 0,
                triggered_at: execution.triggered_at,
            };
            Self::apply_spawned_failure(&mut fallback, &action_label, &failure);
            fallback
        });

        if let Some(store) = store {
            let to_save = corrected.clone();
            match tokio::task::spawn_blocking(move || store.save_history(&to_save)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!(
                        rule_id = %corrected.rule_id,
                        error = %e,
                        "Failed to correct rule history after delivery failure"
                    );
                }
                Err(e) => {
                    tracing::warn!(
                        rule_id = %corrected.rule_id,
                        error = %e,
                        "spawn_blocking join error while correcting rule history"
                    );
                }
            }
        }
    }

    async fn execute_action(
        &self,
        action: &RuleAction,
        action_index: usize,
        execution: &RuleExecutionRef,
        trigger_value_display: Option<&str>,
        trigger_source: Option<&str>,
    ) -> Result<String, String> {
        match action {
            RuleAction::Notify { message, severity } => {
                let formatted =
                    Self::substitute_placeholders(message, trigger_value_display, trigger_source);

                let msg_sev = match severity {
                    NotifySeverity::Info => neomind_messages::MessageSeverity::Info,
                    NotifySeverity::Warning => neomind_messages::MessageSeverity::Warning,
                    NotifySeverity::Critical => neomind_messages::MessageSeverity::Critical,
                    NotifySeverity::Emergency => neomind_messages::MessageSeverity::Emergency,
                };

                let manager = self.message_manager.read().await.clone();
                if let Some(manager) = manager {
                    let rule_name = execution.rule_name.trim();
                    let title = if rule_name.is_empty() {
                        "Rule Triggered".to_string()
                    } else {
                        format!("Rule: {}", execution.rule_name)
                    };
                    let source = trigger_source
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .or_else(|| (!rule_name.is_empty()).then_some(rule_name))
                        .unwrap_or("rule_engine")
                        .to_string();
                    let mut msg = neomind_messages::Message::rule(
                        msg_sev,
                        title,
                        formatted.clone(),
                        source.clone(),
                    );
                    // M2-5: an alert has to be able to say which execution
                    // produced it, and on what evidence. The identity is the
                    // history key; the source and value are what satisfied the
                    // condition — cheap here, and they make the alert
                    // self-explanatory without a second lookup.
                    msg.metadata = Some(serde_json::json!({
                        (crate::chain::RULE_ID_KEY): execution.rule_id,
                        (crate::chain::RULE_EXECUTION_MS_KEY): execution.triggered_at.timestamp_millis(),
                        (crate::chain::TRIGGER_SOURCE_KEY): trigger_source,
                        (crate::chain::TRIGGER_VALUE_KEY): trigger_value_display,
                        "action_index": action_index,
                        "display_source": source,
                    }));
                    // [decoupled] Delivery runs through channel senders that
                    // can block for their own timeout (SMTP, webhooks, IM
                    // APIs). This arm used to await inline in the single
                    // rule-consumer loop, so one slow channel delivery
                    // stalled every other rule's evaluation and the EventBus
                    // lagged past its buffer — silently DROPPING threshold
                    // crossings (missed alerts). Rule history records the
                    // action as spawned; a real delivery failure CORRECTS
                    // that row here (same identity key, overwrite).
                    let history = Arc::clone(&self.history);
                    let store = self.rule_store.read().as_ref().cloned();
                    let resolver = self.decision_resolver.read().clone();
                    let cooldowns = Arc::clone(&self.cooldowns);
                    let suppressed_cooldowns = Arc::clone(&self.suppressed_cooldowns);
                    let is_notify_only_rule =
                        self.rules.read().get(&execution.rule_id).is_some_and(|r| {
                            !r.actions.is_empty()
                                && r.actions
                                    .iter()
                                    .all(|a| matches!(a, RuleAction::Notify { .. }))
                        });
                    let trigger_value_owned = trigger_value_display.map(str::to_string);
                    let execution_ref = execution.clone();
                    let accepted = format!("NOTIFY: {}", formatted);
                    let accepted_for_correction = accepted.clone();
                    let Ok(permit) = self.action_semaphore.clone().try_acquire_owned() else {
                        tracing::warn!(
                            rule_id = %execution.rule_id,
                            action = %accepted,
                            "NOTIFY skipped: max concurrent rule actions ({}) reached",
                            MAX_CONCURRENT_RULE_ACTIONS
                        );
                        return Err(format!("{accepted}: max concurrent rule actions reached"));
                    };
                    tokio::spawn(async move {
                        let _permit = permit;
                        // Semantic alert triage (severity escalation / false-alarm suppression)
                        // runs strictly inside the spawned task so it never blocks EventBus draining.
                        let triage_cfg = crate::sysone_triage::AlertTriageConfig::from_env();
                        crate::sysone_triage::triage_rule_notification_message(
                            &mut msg,
                            &execution_ref.rule_name,
                            trigger_value_owned.as_deref(),
                            resolver.as_ref(),
                            &triage_cfg,
                        )
                        .await;
                        if is_notify_only_rule
                            && msg.status == neomind_messages::MessageStatus::FalsePositive
                        {
                            // Do not let a suppressed transient sensor glitch lock a long
                            // rule.cooldown (e.g. 15m-1h): mark as suppressed so the
                            // effective cooldown caps at 60s and clears immediately once
                            // `!condition_met` is observed.
                            if cooldowns.read().contains_key(&execution_ref.rule_id) {
                                suppressed_cooldowns
                                    .write()
                                    .insert(execution_ref.rule_id.clone());
                            }
                        } else {
                            suppressed_cooldowns.write().remove(&execution_ref.rule_id);
                        }
                        // try_create_message (not create_message): the plain
                        // call returns Ok even when EVERY channel failed —
                        // the message is stored, only the push is lost — and
                        // that lost-alert case is exactly what the history
                        // correction exists to record.
                        match manager.try_create_message(msg).await {
                            Err(e) => {
                                tracing::warn!(error = %e, "NOTIFY action failed (spawned)");
                                Self::correct_spawned_outcome(
                                    &history,
                                    store,
                                    &execution_ref,
                                    accepted_for_correction,
                                    format!("persist failed: {e}"),
                                )
                                .await;
                            }
                            Ok((_, report)) if report.delivered_any || !report.attempted => {}
                            Ok((_, report)) => {
                                tracing::warn!(
                                    channels = %report.failures.join("; "),
                                    "NOTIFY delivery lost on every channel (message stored)"
                                );
                                Self::correct_spawned_outcome(
                                    &history,
                                    store,
                                    &execution_ref,
                                    accepted_for_correction,
                                    format!("all channels failed: {}", report.failures.join("; ")),
                                )
                                .await;
                            }
                        }
                    });
                    Ok(format!("{accepted} (spawned)"))
                } else {
                    tracing::info!("NOTIFY: {} (no MessageManager)", formatted);
                    Ok(format!("NOTIFY: {} (logged only)", formatted))
                }
            }

            RuleAction::Execute {
                target,
                target_type,
                command,
                params,
            } => match target_type {
                ExecuteTarget::Device => {
                    let executor = self.device_action_executor.read().await.clone();
                    if let Some(ex) = executor {
                        let params_map: HashMap<String, serde_json::Value> = params
                            .as_object()
                            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                            .unwrap_or_default();
                        // [decoupled] execute_command_with_retry sleeps
                        // 1s/2s/4s between attempts on an offline device —
                        // awaited inline that was ~10s per rule firing during
                        // which the single consumer loop could not drain the
                        // EventBus (dropped threshold crossings). Spawned, per
                        // the same reasoning as TriggerAgent below.
                        let label = format!("EXECUTE: {}.{}", target, command);
                        let label_for_correction = label.clone();
                        let history = Arc::clone(&self.history);
                        let store = self.rule_store.read().as_ref().cloned();
                        let execution_ref = execution.clone();
                        let (target, command) = (target.clone(), command.clone());
                        let Ok(permit) = self.action_semaphore.clone().try_acquire_owned() else {
                            tracing::warn!(
                                rule_id = %execution.rule_id,
                                action = %label,
                                "EXECUTE device skipped: max concurrent rule actions ({}) reached",
                                MAX_CONCURRENT_RULE_ACTIONS
                            );
                            return Err(format!("{label}: max concurrent rule actions reached"));
                        };
                        tokio::spawn(async move {
                            let _permit = permit;
                            if let Err(e) = ex
                                .execute_command_with_retry(&target, &command, &params_map)
                                .await
                            {
                                tracing::warn!(error = %e, "EXECUTE device action failed (spawned)");
                                Self::correct_spawned_outcome(
                                    &history,
                                    store,
                                    &execution_ref,
                                    label_for_correction,
                                    e.to_string(),
                                )
                                .await;
                            }
                        });
                        Ok(format!("{label} (spawned)"))
                    } else {
                        tracing::info!("EXECUTE device {}.{} (no executor)", target, command);
                        Ok(format!("EXECUTE: {}.{} (logged only)", target, command))
                    }
                }
                ExecuteTarget::Extension => {
                    let executor = self.extension_action_executor.read().await.clone();
                    if let Some(ex) = executor {
                        let ext_action = crate::extension_integration::ExtensionCommandAction::new(
                            target, command,
                        )
                        .with_args(params.clone())
                        .with_timeout(crate::extension_integration::DEFAULT_EXTENSION_TIMEOUT_MS);
                        // [decoupled] extension processes run out-of-process
                        // with their own timeouts; same consumer-loop stall
                        // risk as the device arm above.
                        let label = format!("EXTENSION: {}.{}", target, command);
                        let label_for_correction = label.clone();
                        let history = Arc::clone(&self.history);
                        let store = self.rule_store.read().as_ref().cloned();
                        let execution_ref = execution.clone();
                        let Ok(permit) = self.action_semaphore.clone().try_acquire_owned() else {
                            tracing::warn!(
                                rule_id = %execution.rule_id,
                                action = %label,
                                "EXTENSION skipped: max concurrent rule actions ({}) reached",
                                MAX_CONCURRENT_RULE_ACTIONS
                            );
                            return Err(format!("{label}: max concurrent rule actions reached"));
                        };
                        tokio::spawn(async move {
                            let _permit = permit;
                            let failure = match ex.execute(&ext_action).await {
                                Ok(result) if result.success => None,
                                Ok(result) => {
                                    let e = result.error.unwrap_or_else(|| "Failed".to_string());
                                    tracing::warn!(error = %e, "EXTENSION action failed (spawned)");
                                    Some(e)
                                }
                                Err(e) => {
                                    tracing::warn!(error = %e, "EXTENSION action failed (spawned)");
                                    Some(e.to_string())
                                }
                            };
                            if let Some(failure) = failure {
                                Self::correct_spawned_outcome(
                                    &history,
                                    store,
                                    &execution_ref,
                                    label_for_correction,
                                    failure,
                                )
                                .await;
                            }
                        });
                        Ok(format!("{label} (spawned)"))
                    } else {
                        tracing::info!("EXECUTE extension {}.{} (no executor)", target, command);
                        Ok(format!("EXTENSION: {}.{} (logged only)", target, command))
                    }
                }
            },

            RuleAction::TriggerAgent {
                agent_id,
                input,
                data,
            } => {
                self.spawn_agent_run(
                    agent_id,
                    input.clone(),
                    data.clone(),
                    "TRIGGER_AGENT",
                    execution,
                )
                .await
            }

            RuleAction::RunOperator { agent_id } => {
                // No input: an operator collects its own bound sources and
                // answers with schema-validated fields — there is no prompt to
                // hand it. Which execution branch actually runs is decided by
                // the agent's own mode downstream, not here.
                self.spawn_agent_run(agent_id, None, None, "RUN_OPERATOR", execution)
                    .await
            }
        }
    }

    /// Spawn a run through the wired agent-trigger callback and return the
    /// action summary the engine logs.
    ///
    /// [decoupled] The full agent run used to be awaited INLINE in the
    /// `TriggerAgent` arm — one rule with that action stalled every other
    /// rule's evaluation platform-wide for the entire agent execution (bounded
    /// only by the global 5-min cap), because `on_data_update` awaits
    /// `evaluate_and_fire` sequentially per affected rule. Every agent-running
    /// action spawns instead: rule processing continues, and the agent's own
    /// executor (semaphores, timeout, journaling) governs the run.
    async fn spawn_agent_run(
        &self,
        agent_id: &str,
        input: Option<String>,
        data: Option<serde_json::Value>,
        label: &str,
        execution: &RuleExecutionRef,
    ) -> Result<String, String> {
        let cb = {
            let trigger = self.agent_trigger.read().await;
            match trigger.as_ref() {
                Some(cb) => cb.clone(),
                None => {
                    tracing::warn!("{}: {} (no callback wired)", label, agent_id);
                    return Err(format!(
                        "{} failed: agent trigger callback not initialized",
                        label
                    ));
                }
            }
        };

        let action_label = format!("{}: {}", label, agent_id);
        let Ok(permit) = self.action_semaphore.clone().try_acquire_owned() else {
            tracing::warn!(
                rule_id = %execution.rule_id,
                action = %action_label,
                "{} skipped: max concurrent rule actions ({}) reached",
                label,
                MAX_CONCURRENT_RULE_ACTIONS
            );
            return Err(format!(
                "{action_label}: max concurrent rule actions reached"
            ));
        };

        let (spawn_id, log_id, spawn_label) = (
            agent_id.to_string(),
            agent_id.to_string(),
            label.to_string(),
        );
        let history = Arc::clone(&self.history);
        let store = self.rule_store.read().as_ref().cloned();
        let execution_ref = execution.clone();
        let label_for_correction = action_label.clone();
        tokio::spawn(async move {
            let _permit = permit;
            if let Err(e) = cb(spawn_id, input, data).await {
                tracing::warn!(
                    agent_id = %log_id,
                    error = %e,
                    "{} execution failed",
                    spawn_label
                );
                Self::correct_spawned_outcome(
                    &history,
                    store,
                    &execution_ref,
                    label_for_correction,
                    e,
                )
                .await;
            }
        });

        Ok(format!("{action_label} (spawned)"))
    }

    // -- State helpers --

    fn is_in_cooldown(&self, rule_id: &RuleId, rule: &CompiledRule) -> bool {
        let effective_cooldown = if self.suppressed_cooldowns.read().contains(rule_id) {
            rule.cooldown.min(Duration::from_secs(60))
        } else {
            rule.cooldown
        };
        let cooldowns = self.cooldowns.read();
        if let Some(last) = cooldowns.get(rule_id) {
            last.elapsed() < effective_cooldown
        } else {
            false
        }
    }

    /// Atomically check cooldown and claim the slot.
    ///
    /// If the rule is NOT in cooldown, sets the cooldown timestamp immediately
    /// and returns `true`. If it IS in cooldown, returns `false` without
    /// modifying state. This closes the TOCTOU window between `is_in_cooldown`
    /// and `set_cooldown` that could allow concurrent double-firing.
    fn try_claim_cooldown(&self, rule_id: &RuleId, cooldown: Duration) -> bool {
        let effective_cooldown = if self.suppressed_cooldowns.read().contains(rule_id) {
            cooldown.min(Duration::from_secs(60))
        } else {
            cooldown
        };
        let mut cooldowns = self.cooldowns.write();
        if let Some(last) = cooldowns.get(rule_id) {
            if last.elapsed() < effective_cooldown {
                return false;
            }
        }
        cooldowns.insert(rule_id.clone(), Instant::now());
        self.suppressed_cooldowns.write().remove(rule_id);
        true
    }

    async fn update_condition_since(
        &self,
        rule_id: &RuleId,
        condition_met: bool,
    ) -> Option<chrono::DateTime<Utc>> {
        self.update_condition_since_tracked(rule_id, condition_met)
            .await
            .0
    }

    /// Update `condition_since` and return `(current_since, newly_started)`.
    /// `newly_started` is `true` iff `condition_since` transitioned `None -> Some(_)`.
    async fn update_condition_since_tracked(
        &self,
        rule_id: &RuleId,
        condition_met: bool,
    ) -> (Option<chrono::DateTime<Utc>>, bool) {
        let (result, newly_started, rule_snapshot) = {
            let mut rules = self.rules.write();
            let Some(rule) = rules.get_mut(rule_id) else {
                return (None, false);
            };
            if condition_met {
                if rule.state.condition_since.is_none() {
                    rule.state.condition_since = Some(Utc::now());
                    (rule.state.condition_since, true, Some(rule.clone()))
                } else {
                    (rule.state.condition_since, false, None) // no state change
                }
            } else if rule.state.condition_since.is_some() {
                rule.state.condition_since = None;
                (None, false, Some(rule.clone()))
            } else {
                (None, false, None) // no state change
            }
        };
        // Persist only when condition_since changed (offloaded from Tokio worker).
        if let Some(rule) = rule_snapshot {
            let store = self.rule_store.read().clone();
            if let Some(store) = store {
                match tokio::task::spawn_blocking(move || store.save(&rule)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(rule_id = %rule_id, error = %e, "Failed to persist condition_since");
                    }
                    Err(e) => {
                        tracing::warn!(rule_id = %rule_id, error = %e, "spawn_blocking join error while persisting condition_since");
                    }
                }
            }
        }
        (result, newly_started)
    }

    async fn update_rule_state_after_trigger(&self, rule_id: &RuleId) {
        self.cancel_for_duration_timer(rule_id);
        let rule_snapshot = {
            let mut rules = self.rules.write();
            if let Some(rule) = rules.get_mut(rule_id) {
                rule.state.trigger_count += 1;
                rule.state.last_triggered = Some(Utc::now());
                rule.state.condition_since = None;
                Some(rule.clone())
            } else {
                None
            }
        };

        // Persist to store (offloaded from Tokio worker)
        if let Some(rule) = rule_snapshot {
            let store = self.rule_store.read().clone();
            if let Some(store) = store {
                match tokio::task::spawn_blocking(move || store.save(&rule)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        tracing::warn!(rule_id = %rule_id, error = %e, "Failed to persist rule state");
                    }
                    Err(e) => {
                        tracing::warn!(rule_id = %rule_id, error = %e, "spawn_blocking join error while persisting rule state");
                    }
                }
            }
        }
    }

    async fn record_history(&self, result: RuleExecutionResult) {
        // Publish the completion — the frontend's DataChanged refresh and
        // extension event subscriptions both consume this instead of polling
        // the history API.
        self.publish(neomind_core::event::NeoMindEvent::RuleExecuted {
            rule_id: result.rule_id.to_string(),
            rule_name: result.rule_name.clone(),
            success: result.success,
            duration_ms: result.duration_ms,
            timestamp: Utc::now().timestamp(),
        })
        .await;

        // Persist to store if available (offloaded from Tokio worker)
        let store = self.rule_store.read().clone();
        if let Some(store) = store {
            let to_save = result.clone();
            match tokio::task::spawn_blocking(move || store.save_history(&to_save)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    tracing::warn!("Failed to persist rule history: {}", e);
                }
                Err(e) => {
                    tracing::warn!(
                        "spawn_blocking join error while persisting rule history: {}",
                        e
                    );
                }
            }
        }

        let mut history = self.history.write().await;
        history.push_back(result);
        while history.len() > MAX_HISTORY_SIZE {
            history.pop_front();
        }
    }

    // -- History --

    pub async fn get_rule_history(&self, rule_id: &RuleId) -> Vec<RuleExecutionResult> {
        self.history
            .read()
            .await
            .iter()
            .filter(|r| &r.rule_id == rule_id)
            .cloned()
            .collect()
    }

    /// List only Schedule-type rules with their cron expressions.
    pub async fn list_schedule_rules(&self) -> Vec<(RuleId, String)> {
        let rules = self.rules.read();
        rules
            .iter()
            .filter_map(|(id, rule)| {
                if rule.enabled {
                    if let RuleTrigger::Schedule { ref cron } = rule.trigger {
                        Some((id.clone(), cron.clone()))
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
            .collect()
    }

    // -- Value provider access --

    pub fn get_value_provider(&self) -> Arc<dyn ValueProvider> {
        self.value_provider.clone()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::*;

    /// M2-5, first hop: an alert has to say which rule execution produced it.
    /// The message carries that execution's identity — the same
    /// `(rule_id, triggered_at)` pair its history row is keyed by — so the
    /// chain needs no new id and no storage format change.
    /// Notify delivery is spawned (see the [decoupled] note on the Notify
    /// arm) — poll briefly for the message to land instead of assuming
    /// synchronous delivery.
    async fn await_message_count(
        messages: &Arc<neomind_messages::MessageManager>,
        expected: usize,
    ) -> usize {
        for _ in 0..100 {
            let n = messages.list_messages().await.len();
            if n >= expected {
                return n;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        messages.list_messages().await.len()
    }

    #[tokio::test]
    async fn a_notification_identifies_the_rule_execution_that_sent_it() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);
        let messages = Arc::new(neomind_messages::MessageManager::new());
        engine.set_message_manager(messages.clone()).await;

        let mut rule = CompiledRule::new("Freezer watch");
        rule.trigger = RuleTrigger::Manual;
        rule.actions = vec![RuleAction::Notify {
            message: "Cold room out of range".to_string(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();
        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        let result = engine.execute_rule(&rule_id).await;
        assert!(result.success, "the notify action must run");

        let n = await_message_count(&messages, 1).await;
        let sent = messages.list_messages().await;
        assert_eq!(sent.len(), n.max(1), "one notify action, one message");
        assert_eq!(sent.len(), 1, "one notify action, one message");

        let metadata = sent[0]
            .metadata
            .as_ref()
            .expect("an alert must record which rule execution sent it");
        let expected_rule = rule_id.to_string();
        assert_eq!(metadata["rule_id"].as_str(), Some(expected_rule.as_str()));
        assert_eq!(
            metadata["rule_execution_ms"].as_i64(),
            Some(result.triggered_at.timestamp_millis()),
            "the chain key must be the one the history row is stored under"
        );
    }

    /// The operator picks a severity in the rule editor and it must survive to
    /// the delivered message. Emergency used to be downgraded to Critical on
    /// the way out ("MessageManager has no Emergency level" — a claim that
    /// stopped being true when the severity was added), so a rule configured
    /// as Emergency alerted as Critical: wrong label, wrong emoji, and it
    /// ranked below nothing in the emergency filter.
    #[tokio::test]
    async fn emergency_severity_reaches_the_message_unchanged() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);
        let messages = Arc::new(neomind_messages::MessageManager::new());
        engine.set_message_manager(messages.clone()).await;

        for (configured, expected) in [
            (
                NotifySeverity::Emergency,
                neomind_messages::MessageSeverity::Emergency,
            ),
            (
                NotifySeverity::Critical,
                neomind_messages::MessageSeverity::Critical,
            ),
        ] {
            let mut rule = CompiledRule::new("Alarm");
            rule.trigger = RuleTrigger::Manual;
            rule.actions = vec![RuleAction::Notify {
                message: format!("{configured:?} alarm"),
                severity: configured,
            }];
            rule.finalize();
            let rule_id = rule.id.clone();
            engine.add_rule(rule).await.unwrap();

            let result = engine.execute_rule(&rule_id).await;
            assert!(result.success, "the notify action must run");

            let expected_label = format!("{configured:?} alarm");
            let mut msg = None;
            for _ in 0..100 {
                if let Some(m) = messages
                    .list_messages()
                    .await
                    .iter()
                    .find(|m| m.message == expected_label)
                    .cloned()
                {
                    msg = Some(m);
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            let msg = msg.expect("each notify action must produce its own message");
            assert_eq!(
                msg.severity, expected,
                "{configured:?} must arrive as {expected:?}, not be silently downgraded"
            );
        }
    }

    /// M2-4: a rule that runs an operator must actually invoke it — and with
    /// no prompt input, because an operator collects its own bound sources
    /// rather than being told what to look at.
    #[tokio::test]
    async fn run_operator_action_invokes_the_operator_without_input() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);

        let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(1);
        engine
            .set_agent_trigger_callback(Arc::new(
                move |agent_id: String, input: Option<String>, data: Option<serde_json::Value>| {
                    let tx = tx.clone();
                    Box::pin(async move {
                        let _ = tx
                            .send(format!(
                                "{agent_id}|in={}|data={}",
                                input.is_some(),
                                data.is_some()
                            ))
                            .await;
                        Ok(())
                    })
                },
            ))
            .await;

        let summary = engine
            .execute_action(
                &RuleAction::RunOperator {
                    agent_id: "cam01-view".to_string(),
                },
                0,
                &RuleExecutionRef {
                    rule_id: RuleId::new(),
                    triggered_at: Utc::now(),
                    rule_name: "test-rule".to_string(),
                },
                None,
                None,
            )
            .await
            .expect("running an operator must not error");

        assert!(summary.contains("cam01-view"), "summary: {summary}");

        let seen = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("the operator must be invoked")
            .expect("callback channel must stay open");
        assert_eq!(
            seen, "cam01-view|in=false|data=false",
            "an operator takes no input — it collects its own sources"
        );
    }

    #[tokio::test]
    async fn test_add_and_list_rules() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);

        let mut rule = CompiledRule::new("Test Rule");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.finalize();

        engine.add_rule(rule).await.unwrap();
        assert_eq!(engine.list_rules().await.len(), 1);
    }

    /// Regression (0.9.20): the engine used to record history but never
    /// published — RuleTriggered/RuleEvaluated/RuleExecuted existed in the
    /// event enum with zero producers, so the frontend and extension
    /// subscriptions had to poll the history API. Wired bus must deliver.
    /// Regression (0.9.20): `{value}` in a Notify template used to render as
    /// the literal placeholder for string rules — extract_trigger_value only
    /// ever returned numbers, so Text values never substituted.
    #[test]
    fn placeholder_substitutes_text_values() {
        assert_eq!(
            RuleEngine::substitute_placeholders(
                "State: {value} @ {source_id}",
                Some("error"),
                Some("device:s1:state")
            ),
            "State: error @ device:s1:state"
        );
        assert_eq!(
            RuleEngine::substitute_placeholders("Temp: {value}", Some("23.5"), None),
            "Temp: 23.5"
        );
        // No value → placeholder stays literal (caller decides what that means).
        assert_eq!(
            RuleEngine::substitute_placeholders("v={value}", None, None),
            "v={value}"
        );
    }

    #[tokio::test]
    async fn test_rule_events_published_to_bus() {
        let bus = Arc::new(neomind_core::EventBus::new());
        let mut rx = bus.subscribe();

        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone()).with_event_bus(Some(bus.clone()));

        let mut rule = CompiledRule::new("High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![RuleAction::Notify {
            message: "Too hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();
        engine.add_rule(rule).await.unwrap();

        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        use std::time::Duration;
        use tokio::time::timeout;
        let mut saw_evaluated = false;
        let mut saw_triggered = false;
        let mut saw_executed = false;
        for _ in 0..6 {
            match timeout(Duration::from_secs(2), rx.recv()).await {
                Ok(Some((
                    neomind_core::event::NeoMindEvent::RuleEvaluated { condition_met, .. },
                    _,
                ))) => {
                    saw_evaluated = condition_met;
                }
                Ok(Some((neomind_core::event::NeoMindEvent::RuleTriggered { .. }, _))) => {
                    saw_triggered = true;
                }
                Ok(Some((neomind_core::event::NeoMindEvent::RuleExecuted { success, .. }, _))) => {
                    saw_executed = success;
                }
                Ok(Some((_, _))) | Ok(None) => continue,
                Err(_) => break,
            }
        }
        assert!(saw_evaluated, "expected RuleEvaluated(condition_met=true)");
        assert!(saw_triggered, "expected RuleTriggered");
        assert!(saw_executed, "expected RuleExecuted(success=true)");
    }

    #[tokio::test]
    async fn test_on_data_update_triggers_rule() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![RuleAction::Notify {
            message: "Too hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        // Set value above threshold and notify
        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        // Check trigger count
        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 1);
    }

    #[tokio::test]
    async fn test_on_data_update_below_threshold() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        provider.set_value("device:sensor1:temperature", 25.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(25.0),
            )
            .await;

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 0);
    }

    #[tokio::test]
    async fn test_cooldown_prevents_retrigger() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.cooldown = Duration::from_secs(60);
        rule.actions = vec![RuleAction::Notify {
            message: "Too hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        // First trigger
        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        // Second trigger (within cooldown)
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(80.0),
            )
            .await;

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 1); // Still 1 due to cooldown
    }

    #[tokio::test]
    async fn test_manual_trigger() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("Manual Rule");
        rule.trigger = RuleTrigger::Manual;
        // No condition — always fires on manual trigger
        rule.actions = vec![RuleAction::Notify {
            message: "Manual fired".into(),
            severity: NotifySeverity::Info,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        let result = engine.execute_rule(&rule_id).await;
        assert!(result.success);

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 1);
    }

    #[tokio::test]
    async fn test_subscription_index_selective() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        // Rule 1: watches sensor1
        let mut rule1 = CompiledRule::new("Rule 1");
        rule1.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temp"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule1.trigger = RuleTrigger::from_condition(&rule1.condition);
        rule1.actions = vec![RuleAction::Notify {
            message: "s1 hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule1.finalize();
        let rule1_id = rule1.id.clone();

        // Rule 2: watches sensor2
        let mut rule2 = CompiledRule::new("Rule 2");
        rule2.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor2", "temp"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule2.trigger = RuleTrigger::from_condition(&rule2.condition);
        rule2.actions = vec![RuleAction::Notify {
            message: "s2 hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule2.finalize();
        let rule2_id = rule2.id.clone();

        engine.add_rule(rule1).await.unwrap();
        engine.add_rule(rule2).await.unwrap();

        // Update sensor1 — only rule1 should trigger
        provider.set_value("device:sensor1:temp", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temp"),
                RuleValue::Number(75.0),
            )
            .await;

        let r1 = engine.get_rule(&rule1_id).await.unwrap();
        let r2 = engine.get_rule(&rule2_id).await.unwrap();
        assert_eq!(r1.state.trigger_count, 1);
        assert_eq!(r2.state.trigger_count, 0);
    }

    #[tokio::test]
    async fn test_string_comparison_rule() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("Status Online");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("dev1", "status"),
            operator: ComparisonOperator::Equal,
            threshold: 0.0,
            threshold_value: Some("online".into()),
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![RuleAction::Notify {
            message: "Device is online".into(),
            severity: NotifySeverity::Info,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        // Set string value and trigger
        provider.set_string_value("device:dev1:status", "online");
        engine
            .on_data_update(
                &DataSourceId::device("dev1", "status"),
                RuleValue::Text("online".into()),
            )
            .await;

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 1);
    }

    #[tokio::test]
    async fn test_string_contains_rule() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("Error Detected");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("dev1", "log"),
            operator: ComparisonOperator::Contains,
            threshold: 0.0,
            threshold_value: Some("error".into()),
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![RuleAction::Notify {
            message: "Error in log".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        provider.set_string_value("device:dev1:log", "device_error_timeout");
        engine
            .on_data_update(
                &DataSourceId::device("dev1", "log"),
                RuleValue::Text("device_error_timeout".into()),
            )
            .await;

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 1);
    }

    #[test]
    fn test_subscribed_virtual_metric_devices_returns_only_matching() {
        use neomind_core::datasource::DataSourceId;
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);

        // Rule 1 watches dev-A's last_seen_age_secs
        let mut r1 = CompiledRule::new("A offline");
        r1.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("dev-A", "__last_seen_age_secs"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 3600.0,
            threshold_value: None,
        });
        r1.trigger = RuleTrigger::from_condition(&r1.condition);
        r1.finalize();

        // Rule 2 watches dev-B's temperature (regular metric — should NOT be picked up)
        let mut r2 = CompiledRule::new("B hot");
        r2.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("dev-B", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        r2.trigger = RuleTrigger::from_condition(&r2.condition);
        r2.finalize();

        // Rule 3 watches dev-C's last_seen_age_secs
        let mut r3 = CompiledRule::new("C offline");
        r3.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("dev-C", "__last_seen_age_secs"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 3600.0,
            threshold_value: None,
        });
        r3.trigger = RuleTrigger::from_condition(&r3.condition);
        r3.finalize();

        // Use block_on to add all three
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            engine.add_rule(r1).await.unwrap();
            engine.add_rule(r2).await.unwrap();
            engine.add_rule(r3).await.unwrap();
        });

        let mut devices = engine.subscribed_virtual_metric_devices("__last_seen_age_secs");
        devices.sort();
        assert_eq!(devices, vec!["dev-A".to_string(), "dev-C".to_string()]);
    }

    #[tokio::test]
    async fn set_enabled_false_clears_condition_since() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("Sustained High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.for_duration = Some(Duration::from_secs(60));
        rule.actions = vec![RuleAction::Notify {
            message: "Too hot".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        // Trigger initial condition_since start
        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert!(
            r.state.condition_since.is_some(),
            "condition_since should be set while waiting for for_duration"
        );
        assert_eq!(r.state.trigger_count, 0);

        // Disabling the rule must clear condition_since and cancel the timer
        engine.set_enabled(&rule_id, false).await.unwrap();
        let r = engine.get_rule(&rule_id).await.unwrap();
        assert!(!r.enabled);
        assert!(
            r.state.condition_since.is_none(),
            "set_enabled(false) must clear condition_since"
        );
        assert!(
            !engine.for_duration_timers.read().contains_key(&rule_id),
            "pending for_duration timer must be cancelled on disable"
        );
    }

    #[tokio::test]
    async fn for_duration_fires_on_single_flat_metric_without_second_event() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());

        let mut rule = CompiledRule::new("Flat High Temp");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.for_duration = Some(Duration::from_millis(120));
        rule.actions = vec![RuleAction::Notify {
            message: "Sustained high temp".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();

        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        // Send a SINGLE data update; no second event will arrive.
        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        // Immediately after first event, rule must NOT have fired yet.
        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(r.state.trigger_count, 0);
        assert!(r.state.condition_since.is_some());

        // Wait for the for_duration expiry timer to fire the rule.
        for _ in 0..40 {
            if engine.get_rule(&rule_id).await.unwrap().state.trigger_count == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }

        let r = engine.get_rule(&rule_id).await.unwrap();
        assert_eq!(
            r.state.trigger_count, 1,
            "for_duration timer must fire the rule even with no second data event"
        );
        assert!(r.state.condition_since.is_none());
    }

    #[tokio::test]
    async fn spawned_agent_failure_corrects_history_preserving_other_actions() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider);
        let store = RuleStore::memory().unwrap();
        engine.set_rule_store(store.clone());

        engine
            .set_agent_trigger_callback(Arc::new(|_agent_id, _input, _data| {
                Box::pin(async { Err("agent offline".to_string()) })
            }))
            .await;

        let mut rule = CompiledRule::new("Multi Action Rule");
        rule.trigger = RuleTrigger::Manual;
        rule.actions = vec![
            RuleAction::Notify {
                message: "Alert sent".into(),
                severity: NotifySeverity::Info,
            },
            RuleAction::TriggerAgent {
                agent_id: "agent-42".into(),
                input: Some("check".into()),
                data: None,
            },
        ];
        rule.finalize();
        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        let _res = engine.execute_rule(&rule_id).await;

        // Wait for the spawned agent callback failure to correct history
        let mut corrected = None;
        for _ in 0..40 {
            let hist = engine.get_rule_history(&rule_id).await;
            if let Some(entry) = hist.first() {
                if !entry.success {
                    corrected = Some(entry.clone());
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        let entry = corrected.expect("failed TriggerAgent must mark history row failed");
        assert!(!entry.success);
        assert_eq!(
            entry.actions_executed.len(),
            2,
            "all other actions must be preserved: {:?}",
            entry.actions_executed
        );
        assert!(entry.actions_executed[0].contains("NOTIFY: Alert sent"));
        assert!(entry.actions_executed[1].contains("TRIGGER_AGENT: agent-42"));
        assert!(entry.actions_executed[1].contains("agent offline"));

        // Durable store must reflect the same correction
        let stored = store.load_history(&rule_id).unwrap();
        assert_eq!(stored.len(), 1);
        assert!(!stored[0].success);
        assert_eq!(stored[0].actions_executed.len(), 2);
    }

    #[tokio::test]
    async fn rule_notify_sets_rule_source_type_title_and_distinct_action_index() {
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());
        let msg_mgr = Arc::new(neomind_messages::MessageManager::new());
        engine.set_message_manager(msg_mgr.clone()).await;

        let mut rule = CompiledRule::new("High Temp Guard");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("sensor1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![
            RuleAction::Notify {
                message: "First alert: {value}".into(),
                severity: NotifySeverity::Warning,
            },
            RuleAction::Notify {
                message: "Second alert: {value}".into(),
                severity: NotifySeverity::Warning,
            },
        ];
        rule.finalize();
        let rule_id = rule.id.clone();
        engine.add_rule(rule).await.unwrap();

        provider.set_value("device:sensor1:temperature", 75.0);
        engine
            .on_data_update(
                &DataSourceId::device("sensor1", "temperature"),
                RuleValue::Number(75.0),
            )
            .await;

        // Wait for both spawned notify tasks to persist messages.
        let mut msgs = Vec::new();
        for _ in 0..40 {
            msgs = msg_mgr.list_messages().await;
            if msgs.len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(msgs.len(), 2, "expected 2 messages persisted: {msgs:?}");
        msgs.sort_by_key(|m| {
            m.metadata
                .as_ref()
                .and_then(|v| v.get("action_index"))
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::MAX)
        });
        for (expected_idx, msg) in msgs.iter().enumerate() {
            assert_eq!(msg.source_type, "rule");
            assert_eq!(msg.title, "Rule: High Temp Guard");
            assert_eq!(msg.source, "device:sensor1:temperature");
            let meta = msg.metadata.as_ref().expect("metadata must be set");
            assert_eq!(meta["rule_id"], rule_id.to_string());
            assert_eq!(meta["action_index"], expected_idx as u64);
            assert_eq!(meta["display_source"], "device:sensor1:temperature");
        }
    }

    #[tokio::test]
    async fn rule_notify_sysone_suppresses_false_alarm_and_escalates_critical() {
        use neomind_core::decision::{
            DecisionAnswer, DecisionCapabilities, DecisionError, DecisionRequest, DecisionResponse,
            DecisionRuntime, IndexMap, infer_decision_primitives_for_model,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct RecordingChannel {
            name: String,
            sends: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl neomind_messages::MessageChannel for RecordingChannel {
            fn name(&self) -> &str {
                &self.name
            }
            fn channel_type(&self) -> &str {
                "recording"
            }
            fn is_enabled(&self) -> bool {
                true
            }
            async fn send(&self, _msg: &neomind_messages::Message) -> neomind_messages::Result<()> {
                self.sends.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        struct FixedDecision {
            sev: &'static str,
            actionable: f32,
            false_alarm: f32,
        }

        #[async_trait::async_trait]
        impl DecisionRuntime for FixedDecision {
            async fn decide(
                &self,
                _req: DecisionRequest,
            ) -> Result<DecisionResponse, DecisionError> {
                let mut probs = IndexMap::new();
                probs.insert(self.sev.to_string(), 0.96);
                let mut answers = IndexMap::new();
                answers.insert(
                    "severity".into(),
                    DecisionAnswer::Choice {
                        choice: self.sev.into(),
                        choices: None,
                        probabilities: probs,
                        confidence: Some(0.96),
                    },
                );
                answers.insert(
                    "actionable".into(),
                    DecisionAnswer::Noul {
                        noul: self.actionable,
                    },
                );
                answers.insert(
                    "false_alarm".into(),
                    DecisionAnswer::Noul {
                        noul: self.false_alarm,
                    },
                );
                Ok(DecisionResponse {
                    id: Some("mock-1".into()),
                    model: "d1-2b".into(),
                    answers,
                    usage: None,
                    latency_ms: 5,
                })
            }
            fn capabilities(&self) -> DecisionCapabilities {
                DecisionCapabilities {
                    decision_only: true,
                    supports_vision: false,
                    max_ctx: Some(4096),
                    primitives: infer_decision_primitives_for_model("d1-2b"),
                }
            }
            fn model_name(&self) -> &str {
                "d1-2b"
            }
        }

        // Case 1: Warning false alarm is stored in-app as FalsePositive with 0 external channel sends.
        let provider = Arc::new(InMemoryValueProvider::new());
        let engine = RuleEngine::new(provider.clone());
        let msg_mgr = Arc::new(neomind_messages::MessageManager::new());
        let warn_sends = Arc::new(AtomicUsize::new(0));
        let crit_sends = Arc::new(AtomicUsize::new(0));
        let registry = msg_mgr.channels().await;
        {
            let r = registry.write().await;
            r.register(Arc::new(RecordingChannel {
                name: "warning_pager".into(),
                sends: warn_sends.clone(),
            }))
            .await;
            r.set_filter(
                "warning_pager",
                neomind_messages::channels::ChannelFilter {
                    min_severity: Some(neomind_messages::MessageSeverity::Warning),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            r.register(Arc::new(RecordingChannel {
                name: "critical_pager".into(),
                sends: crit_sends.clone(),
            }))
            .await;
            r.set_filter(
                "critical_pager",
                neomind_messages::channels::ChannelFilter {
                    min_severity: Some(neomind_messages::MessageSeverity::Critical),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
        engine.set_message_manager(msg_mgr.clone()).await;
        engine.set_decision_resolver(Arc::new(|| {
            Some(Arc::new(FixedDecision {
                sev: "info",
                actionable: 0.05,
                false_alarm: 0.94,
            }))
        }));

        let mut rule = CompiledRule::new("Defrost Glitch");
        rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("freezer1", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 0.0,
            threshold_value: None,
        });
        rule.trigger = RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![RuleAction::Notify {
            message: "Scheduled defrost window raised temp to {value}".into(),
            severity: NotifySeverity::Warning,
        }];
        rule.finalize();
        engine.add_rule(rule).await.unwrap();

        provider.set_value("device:freezer1:temperature", 4.0);
        engine
            .on_data_update(
                &DataSourceId::device("freezer1", "temperature"),
                RuleValue::Number(4.0),
            )
            .await;

        let mut msgs = Vec::new();
        for _ in 0..40 {
            msgs = msg_mgr.list_messages().await;
            if !msgs.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0].status,
            neomind_messages::MessageStatus::FalsePositive
        );
        assert!(
            msgs[0]
                .tags
                .iter()
                .any(|t| t == "sysone:false_alarm_suppressed")
        );
        assert_eq!(warn_sends.load(Ordering::SeqCst), 0);
        assert_eq!(crit_sends.load(Ordering::SeqCst), 0);

        // Case 1b: Critical safety floor is never suppressed even on high false_alarm probability.
        let mut rule_crit = CompiledRule::new("Critical Freezer Sensor");
        rule_crit.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("freezer2", "temperature"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 0.0,
            threshold_value: None,
        });
        rule_crit.trigger = RuleTrigger::from_condition(&rule_crit.condition);
        rule_crit.actions = vec![RuleAction::Notify {
            message: "Critical freezer over-temp during window: {value}".into(),
            severity: NotifySeverity::Critical,
        }];
        rule_crit.finalize();
        engine.add_rule(rule_crit).await.unwrap();

        provider.set_value("device:freezer2:temperature", 8.0);
        engine
            .on_data_update(
                &DataSourceId::device("freezer2", "temperature"),
                RuleValue::Number(8.0),
            )
            .await;

        for _ in 0..40 {
            if crit_sends.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(crit_sends.load(Ordering::SeqCst), 1);
        assert_eq!(warn_sends.load(Ordering::SeqCst), 1);
        let crit_msg = msg_mgr
            .list_messages()
            .await
            .into_iter()
            .find(|m| m.title == "Rule: Critical Freezer Sensor")
            .expect("critical safety floor message missing");
        assert_eq!(crit_msg.status, neomind_messages::MessageStatus::Active);
        assert_eq!(
            crit_msg.severity,
            neomind_messages::MessageSeverity::Critical
        );
        assert!(crit_msg.tags.iter().any(|t| t == "sysone:triaged"));

        // Case 2: Warning escalated to Critical reaches min_severity=Critical channel.
        engine.set_decision_resolver(Arc::new(|| {
            Some(Arc::new(FixedDecision {
                sev: "critical",
                actionable: 0.95,
                false_alarm: 0.02,
            }))
        }));
        let mut rule2 = CompiledRule::new("Ammonia Leak");
        rule2.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("gas1", "ppm"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 50.0,
            threshold_value: None,
        });
        rule2.trigger = RuleTrigger::from_condition(&rule2.condition);
        rule2.actions = vec![RuleAction::Notify {
            message: "Ammonia spike: {value} ppm".into(),
            severity: NotifySeverity::Warning,
        }];
        rule2.finalize();
        engine.add_rule(rule2).await.unwrap();

        provider.set_value("device:gas1:ppm", 120.0);
        engine
            .on_data_update(
                &DataSourceId::device("gas1", "ppm"),
                RuleValue::Number(120.0),
            )
            .await;

        for _ in 0..40 {
            if crit_sends.load(Ordering::SeqCst) == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(crit_sends.load(Ordering::SeqCst), 2);
        let all_msgs = msg_mgr.list_messages().await;
        let escalated = all_msgs
            .iter()
            .find(|m| m.title == "Rule: Ammonia Leak")
            .expect("escalated message missing");
        assert_eq!(
            escalated.severity,
            neomind_messages::MessageSeverity::Critical
        );
        assert!(escalated.tags.iter().any(|t| t == "sysone:escalated"));

        // Case 3: Emergency hard safety floor is never downgraded or suppressed.
        engine.set_decision_resolver(Arc::new(|| {
            Some(Arc::new(FixedDecision {
                sev: "info",
                actionable: 0.01,
                false_alarm: 0.99,
            }))
        }));
        let mut rule3 = CompiledRule::new("Fire Alarm");
        rule3.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("smoke1", "level"),
            operator: ComparisonOperator::GreaterThan,
            threshold: 80.0,
            threshold_value: None,
        });
        rule3.trigger = RuleTrigger::from_condition(&rule3.condition);
        rule3.actions = vec![RuleAction::Notify {
            message: "Smoke detector triggered: {value}".into(),
            severity: NotifySeverity::Emergency,
        }];
        rule3.finalize();
        engine.add_rule(rule3).await.unwrap();

        provider.set_value("device:smoke1:level", 99.0);
        engine
            .on_data_update(
                &DataSourceId::device("smoke1", "level"),
                RuleValue::Number(99.0),
            )
            .await;

        for _ in 0..40 {
            if crit_sends.load(Ordering::SeqCst) == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(crit_sends.load(Ordering::SeqCst), 3);
        let all_msgs = msg_mgr.list_messages().await;
        let emergency = all_msgs
            .iter()
            .find(|m| m.title == "Rule: Fire Alarm")
            .expect("emergency message missing");
        assert_eq!(
            emergency.severity,
            neomind_messages::MessageSeverity::Emergency
        );
        assert_eq!(emergency.status, neomind_messages::MessageStatus::Active);
        assert_eq!(
            emergency
                .metadata
                .as_ref()
                .and_then(|m| m.get("systemone_triage"))
                .and_then(|t| t.get("action"))
                .and_then(|a| a.as_str()),
            Some("emergency_floor_preserved")
        );
    }
}

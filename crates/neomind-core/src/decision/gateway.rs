//! Production-grade Decision Gateway for System One (`/v1/systemone`).
//!
//! Provides:
//! - Priority bulkhead (`P0Safety` / `P1Interactive` reserved slots vs `P2Background` load shedding)
//! - Adaptive circuit breaker (`Closed` -> `Open` 0ms fast-reject -> `HalfOpen` single probe)
//! - Short-TTL SHA-256 deterministic response cache (never caching confirmation intents)
//! - Hot-pluggable runtime policy registry (global kill-switch, runtime detach, per-pillar overrides)
//! - Model calibration profiles (auto-tuned default thresholds per model family)

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::IndexMap;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use super::{
    DecisionCapabilities, DecisionError, DecisionPillarMode, DecisionRequest, DecisionResponse,
    DecisionRuntime, record_decision_skip,
};

/// Canonical active System One pillars accepted by hot policy updates.
pub const CANONICAL_SYSONE_PILLARS: &[&str] = &[
    "alert_triage",
    "patrol_gate",
    "injection_guard",
    "skill_routing",
    "stop_gate",
    "device_discovery",
    "memory_gate",
    "confirm_intent",
    "im_agent_routing",
    "im_outreach_gate",
    "vision_fastpath",
];

/// Traffic priority lane for a System One decision call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionPriority {
    /// Safety & confirmation gates — highest priority, never load-shed.
    P0Safety,
    /// Foreground chat / IM interactive gates — reserved slots, never load-shed.
    P1Interactive,
    /// Background patrols, triage, outreach, discovery, and memory — load-sheddable.
    P2Background,
}

/// Circuit-breaker lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CircuitState {
    Closed,
    Open,
    HalfOpen,
}

/// Configuration knobs for [`DecisionGateway`].
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub total_slots: usize,
    pub reserved_high_prio_slots: usize,
    pub p2_queue_limit: usize,
    pub p2_queue_timeout_ms: u64,
    pub cb_failure_threshold: u32,
    pub cb_cooldown_ms: u64,
    pub cache_ttl_ms: u64,
    pub max_cache_entries: usize,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            // Built-in System One defaults to `-np 1` (single prefill slot) to
            // avoid upstream `lfm3-d1` LRU slot starvation. Bounding P2 to 1
            // in-flight request while reserving 1 slot for P0/P1 prevents
            // background patrol/discovery bursts from queuing inside llama-server's
            // FIFO and starving safety/interactive calls. Multi-slot deployments
            // can raise this via `NEOMIND_SYSTEMONE_GATEWAY_SLOTS`.
            total_slots: 2,
            reserved_high_prio_slots: 1,
            p2_queue_limit: 16,
            p2_queue_timeout_ms: 1_500,
            cb_failure_threshold: 4,
            cb_cooldown_ms: 15_000,
            cache_ttl_ms: 20_000,
            max_cache_entries: 256,
        }
    }
}

impl GatewayConfig {
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(v) = parse_env_usize("NEOMIND_SYSTEMONE_GATEWAY_SLOTS") {
            cfg.total_slots = v.clamp(1, 64);
            cfg.reserved_high_prio_slots = cfg
                .reserved_high_prio_slots
                .min(cfg.total_slots.saturating_sub(1));
        }
        if let Some(v) = parse_env_usize("NEOMIND_SYSTEMONE_P2_MAX_QUEUE") {
            cfg.p2_queue_limit = v.clamp(1, 256);
        }
        if let Some(v) = parse_env_u64("NEOMIND_SYSTEMONE_P2_QUEUE_TIMEOUT_MS") {
            cfg.p2_queue_timeout_ms = v.clamp(20, 10_000);
        }
        if let Some(v) = parse_env_u64("NEOMIND_SYSTEMONE_CB_THRESHOLD") {
            cfg.cb_failure_threshold = v.clamp(1, 32) as u32;
        }
        if let Some(v) = parse_env_u64("NEOMIND_SYSTEMONE_CB_COOLDOWN_MS") {
            cfg.cb_cooldown_ms = v.clamp(500, 300_000);
        }
        if let Some(v) = parse_env_u64("NEOMIND_SYSTEMONE_CACHE_TTL_MS") {
            cfg.cache_ttl_ms = v.min(600_000);
        }
        cfg
    }

    pub fn p2_max_slots(&self) -> usize {
        self.total_slots
            .saturating_sub(self.reserved_high_prio_slots)
            .max(1)
    }
}

fn parse_env_usize(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
}

fn parse_env_u64(name: &str) -> Option<u64> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
}

fn parse_env_bool(name: &str) -> Option<bool> {
    let raw = std::env::var(name).ok()?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "false" | "no" | "disabled" => Some(false),
        "on" | "1" | "true" | "yes" | "enabled" => Some(true),
        _ => None,
    }
}

/// Return `(pillar, priority, cacheable)` from the request's explicit routing metadata.
pub fn classify_decision_request(req: &DecisionRequest) -> (&'static str, DecisionPriority, bool) {
    (req.meta.pillar, req.meta.priority, req.meta.cacheable)
}

/// Optional hot-applied per-pillar override stored in the global System One policy registry.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PillarRuntimeOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Partial update payload applied atomically to the global policy registry.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PolicyRegistryPatch {
    #[serde(default)]
    pub global_enabled: Option<bool>,
    #[serde(default)]
    pub runtime_detached: Option<bool>,
    #[serde(default)]
    pub pillars: BTreeMap<String, PillarRuntimeOverride>,
}

/// Validate a [`PolicyRegistryPatch`] before applying or persisting it.
///
/// Rejects unknown pillar names, unrecognized `mode` values, non-finite or
/// out-of-range `threshold` values (`0.0` resets to default; otherwise `0.01..=0.99`),
/// and out-of-range `timeout_ms` values (`0` resets to default; otherwise `50..=30_000`).
pub fn validate_policy_patch(patch: &PolicyRegistryPatch) -> Result<(), String> {
    for (pillar, ov) in &patch.pillars {
        if !CANONICAL_SYSONE_PILLARS.contains(&pillar.as_str()) {
            return Err(format!(
                "Unknown System One pillar '{pillar}'. Allowed pillars: {}",
                CANONICAL_SYSONE_PILLARS.join(", ")
            ));
        }
        if let Some(ref m) = ov.mode {
            let norm = m.trim().to_ascii_lowercase();
            if !norm.is_empty()
                && norm != "default"
                && DecisionPillarMode::parse_strict(&norm).is_none()
            {
                return Err(format!(
                    "Invalid mode '{m}' for pillar '{pillar}'. Expected one of: off, shadow, active, auto, default"
                ));
            }
        }
        if let Some(t) = ov.threshold {
            if !t.is_finite() || (t != 0.0 && !(0.01..=0.99).contains(&t)) {
                return Err(format!(
                    "Invalid threshold '{t}' for pillar '{pillar}'. Expected 0 (reset) or finite value in [0.01, 0.99]"
                ));
            }
        }
        if let Some(ms) = ov.timeout_ms {
            if ms != 0 && !(50..=30_000).contains(&ms) {
                return Err(format!(
                    "Invalid timeout_ms '{ms}' for pillar '{pillar}'. Expected 0 (reset) or value in [50, 30000]"
                ));
            }
        }
    }
    Ok(())
}

fn normalize_valid_mode(raw: &str) -> Option<String> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "default" {
        return None;
    }
    DecisionPillarMode::parse_strict(&norm).map(|m| m.as_str().to_string())
}

struct PolicyState {
    global_enabled: bool,
    runtime_detached: bool,
    pillars: BTreeMap<String, PillarRuntimeOverride>,
}

impl Default for PolicyState {
    fn default() -> Self {
        Self {
            global_enabled: parse_env_bool("NEOMIND_SYSTEMONE_ENABLED").unwrap_or(true),
            runtime_detached: false,
            pillars: BTreeMap::new(),
        }
    }
}

struct ActiveGatewayRegistry {
    entries: IndexMap<String, Arc<DecisionGateway>>,
    primary_key: Option<String>,
}

const MAX_ACTIVE_GATEWAYS: usize = 8;

impl ActiveGatewayRegistry {
    fn new() -> Self {
        Self {
            entries: IndexMap::new(),
            primary_key: None,
        }
    }

    fn get(&self, key: &str) -> Option<Arc<DecisionGateway>> {
        self.entries.get(key).cloned()
    }

    fn primary(&self) -> Option<Arc<DecisionGateway>> {
        self.primary_key
            .as_deref()
            .and_then(|k| self.entries.get(k))
            .cloned()
    }

    fn insert(&mut self, key: String, gw: Arc<DecisionGateway>, mark_primary: bool) {
        if self.entries.contains_key(&key) {
            self.entries.shift_remove(&key);
        } else {
            while self.entries.len() >= MAX_ACTIVE_GATEWAYS {
                let evict_idx = self
                    .entries
                    .keys()
                    .position(|k| self.primary_key.as_deref() != Some(k.as_str()))
                    .unwrap_or(0);
                if let Some((evicted, _)) = self.entries.shift_remove_index(evict_idx)
                    && self.primary_key.as_deref() == Some(evicted.as_str())
                {
                    self.primary_key = None;
                }
            }
        }
        self.entries.insert(key.clone(), gw);
        if mark_primary {
            self.primary_key = Some(key);
        }
    }

    /// Return the underlying [`DecisionGateway`] wrapped in `Arc`, reusing an
    /// existing instance for `cache_key` or inserting a newly built one.
    pub fn ensure_registered(&mut self, key: String, gw: Arc<DecisionGateway>, mark_primary: bool) {
        if self.entries.contains_key(&key) {
            if mark_primary {
                self.primary_key = Some(key);
            }
            return;
        }
        self.insert(key, gw, mark_primary);
    }

    fn set_primary_if_present(&mut self, key: &str) {
        if self.entries.contains_key(key) {
            self.primary_key = Some(key.to_string());
        }
    }

    fn remove_by_prefix(&mut self, prefix: &str) {
        self.entries.retain(|k, _| !k.starts_with(prefix));
        if self
            .primary_key
            .as_deref()
            .is_some_and(|pk| pk.starts_with(prefix))
        {
            self.primary_key = None;
        }
    }

    fn clear_instances(&mut self) {
        self.remove_by_prefix("inst|");
    }
}

type ActiveGatewaySlot = RwLock<ActiveGatewayRegistry>;

static POLICY_REGISTRY: OnceLock<RwLock<PolicyState>> = OnceLock::new();
static FUSED_REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static ACTIVE_GATEWAY: OnceLock<ActiveGatewaySlot> = OnceLock::new();

fn policy_registry() -> &'static RwLock<PolicyState> {
    POLICY_REGISTRY.get_or_init(|| RwLock::new(PolicyState::default()))
}

fn active_gateway_slot() -> &'static ActiveGatewaySlot {
    ACTIVE_GATEWAY.get_or_init(|| RwLock::new(ActiveGatewayRegistry::new()))
}

/// Record that one `/v1/systemone` HTTP request answered multiple fused pillars.
pub fn record_fused_request() {
    FUSED_REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
}

/// Return whether the global System One kill-switch allows runtime calls.
pub fn is_systemone_globally_enabled() -> bool {
    policy_registry().read().global_enabled
}

/// Return whether the decision runtime slot has been hot-detached via API.
pub fn is_decision_runtime_detached() -> bool {
    policy_registry().read().runtime_detached
}

/// Apply a partial runtime policy update (global switch, detach flag, pillar overrides).
pub fn apply_global_policy_patch(patch: &PolicyRegistryPatch) {
    let mut st = policy_registry().write();
    if let Some(enabled) = patch.global_enabled {
        st.global_enabled = enabled;
    }
    if let Some(detached) = patch.runtime_detached {
        st.runtime_detached = detached;
    }
    for (pillar, ov) in &patch.pillars {
        let entry = st.pillars.entry(pillar.clone()).or_default();
        if let Some(ref m) = ov.mode {
            let norm = m.trim().to_ascii_lowercase();
            if norm.is_empty() || norm == "default" {
                entry.mode = None;
            } else if let Some(valid) = normalize_valid_mode(&norm) {
                entry.mode = Some(valid);
            }
        }
        if let Some(t) = ov.threshold
            && t.is_finite()
        {
            if t <= 0.0 {
                entry.threshold = None;
            } else {
                entry.threshold = Some(t.clamp(0.01, 0.99));
            }
        }
        if let Some(ms) = ov.timeout_ms {
            if ms == 0 {
                entry.timeout_ms = None;
            } else {
                entry.timeout_ms = Some(ms.clamp(50, 30_000));
            }
        }
    }
    st.pillars
        .retain(|_, v| v.mode.is_some() || v.threshold.is_some() || v.timeout_ms.is_some());
}

/// Serializable full snapshot of the runtime policy registry for `settings.redb` persistence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PolicyRegistrySnapshot {
    pub global_enabled: bool,
    pub runtime_detached: bool,
    #[serde(default)]
    pub pillars: BTreeMap<String, PillarRuntimeOverride>,
}

impl Default for PolicyRegistrySnapshot {
    fn default() -> Self {
        Self {
            global_enabled: true,
            runtime_detached: false,
            pillars: BTreeMap::new(),
        }
    }
}

/// Return a cloned snapshot of the current runtime policy registry.
pub fn snapshot_global_policy() -> PolicyRegistrySnapshot {
    let st = policy_registry().read();
    PolicyRegistrySnapshot {
        global_enabled: st.global_enabled,
        runtime_detached: st.runtime_detached,
        pillars: st.pillars.clone(),
    }
}

fn sanitize_policy_pillars(
    pillars: &BTreeMap<String, PillarRuntimeOverride>,
) -> BTreeMap<String, PillarRuntimeOverride> {
    let mut sanitized = BTreeMap::new();
    for (pillar, ov) in pillars {
        let mode = ov.mode.as_deref().and_then(normalize_valid_mode);
        let threshold = ov
            .threshold
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|v| v.clamp(0.01, 0.99));
        let timeout_ms = ov
            .timeout_ms
            .filter(|ms| *ms > 0)
            .map(|ms| ms.clamp(50, 30_000));
        if mode.is_some() || threshold.is_some() || timeout_ms.is_some() {
            sanitized.insert(
                pillar.clone(),
                PillarRuntimeOverride {
                    mode,
                    threshold,
                    timeout_ms,
                },
            );
        }
    }
    sanitized
}

/// Replace the current runtime policy registry state with a sanitized snapshot.
pub fn restore_global_policy(snapshot: &PolicyRegistrySnapshot) {
    let sanitized = sanitize_policy_pillars(&snapshot.pillars);
    let mut st = policy_registry().write();
    st.global_enabled = snapshot.global_enabled;
    st.runtime_detached = snapshot.runtime_detached;
    st.pillars = sanitized;
}

/// Replace the runtime policy registry from a persisted snapshot while allowing an
/// explicit `env_global_enabled` override (`NEOMIND_SYSTEMONE_ENABLED`) to win over
/// the persisted `global_enabled` flag atomically under a single write lock.
pub fn restore_global_policy_with_env_override(
    snapshot: &PolicyRegistrySnapshot,
    env_global_enabled: Option<bool>,
) {
    let sanitized = sanitize_policy_pillars(&snapshot.pillars);
    let mut st = policy_registry().write();
    st.global_enabled = env_global_enabled.unwrap_or(snapshot.global_enabled);
    st.runtime_detached = snapshot.runtime_detached;
    st.pillars = sanitized;
}

/// Restore persisted `settings.redb` policy while honoring an explicit boot-time
/// `NEOMIND_SYSTEMONE_ENABLED` emergency kill-switch env var.
pub fn restore_global_policy_from_storage(snapshot: &PolicyRegistrySnapshot) {
    restore_global_policy_with_env_override(snapshot, parse_env_bool("NEOMIND_SYSTEMONE_ENABLED"));
}

/// Return the raw hot-applied override for a pillar, if any.
pub fn pillar_policy_override(pillar: &str) -> Option<PillarRuntimeOverride> {
    policy_registry().read().pillars.get(pillar).cloned()
}

/// Return true when a pillar has an explicit runtime threshold override or valid env var.
pub fn has_explicit_pillar_threshold(pillar: &str, env_var: &str) -> bool {
    if policy_registry()
        .read()
        .pillars
        .get(pillar)
        .and_then(|o| o.threshold)
        .is_some_and(|v| v.is_finite())
    {
        return true;
    }
    std::env::var(env_var)
        .ok()
        .and_then(|raw| raw.trim().parse::<f32>().ok())
        .is_some_and(|v| v.is_finite())
}

/// Return the effective mode string (`"off" | "shadow" | "active" | "auto"`) for a pillar.
pub fn effective_pillar_mode(pillar: &str, env_mode: &str) -> String {
    let st = policy_registry().read();
    if !st.global_enabled {
        return "off".to_string();
    }
    if let Some(m) = st.pillars.get(pillar).and_then(|o| o.mode.as_deref()) {
        return m.to_string();
    }
    env_mode.to_string()
}

/// Return the model family's calibration profile name and tuned threshold override if any.
pub fn calibration_profile_for_model(model: Option<&str>) -> &'static str {
    let lower = model.unwrap_or("").trim().to_ascii_lowercase();
    if lower.contains("vlx") {
        "vlx-decide-2b"
    } else if lower.contains("t-decision") || lower.contains("pplx-decider") {
        "t-decision-1-2b"
    } else if lower.contains("stealth-sheep") || lower.contains("vllm-d3") {
        "vllm-d3-2b"
    } else if lower.contains("d1-3b") || lower.contains("kev-4b") {
        "conservative-3b-4b"
    } else {
        "d1-2b-default"
    }
}

/// Look up calibrated default threshold for `(pillar, model)`.
pub fn calibrated_threshold_for_model(pillar: &str, model: Option<&str>) -> Option<f32> {
    let profile = calibration_profile_for_model(model);
    match (profile, pillar) {
        ("t-decision-1-2b", "injection_guard") => Some(0.80),
        ("vllm-d3-2b", "injection_guard") => Some(0.85),
        ("conservative-3b-4b", "injection_guard") => Some(0.30),
        (_, "injection_guard") => Some(0.65),
        (_, "confirm_intent") => Some(0.75),
        (_, "im_outreach_gate") => Some(0.60),
        _ => None,
    }
}

/// Resolve effective threshold: runtime override > explicit env var > model calibration > default.
pub fn effective_pillar_threshold(
    pillar: &str,
    model: Option<&str>,
    env_var: &str,
    default_val: f32,
) -> f32 {
    if let Some(t) = policy_registry()
        .read()
        .pillars
        .get(pillar)
        .and_then(|o| o.threshold)
        .filter(|v| v.is_finite())
    {
        return t.clamp(0.01, 0.99);
    }
    if let Ok(raw) = std::env::var(env_var)
        && let Ok(v) = raw.trim().parse::<f32>()
        && v.is_finite()
    {
        return v.clamp(0.01, 0.99);
    }
    calibrated_threshold_for_model(pillar, model).unwrap_or(default_val)
}

/// Resolve effective timeout_ms: runtime override > explicit env var > default.
pub fn effective_pillar_timeout_ms(pillar: &str, env_var: &str, default_ms: u64) -> u64 {
    if let Some(ms) = policy_registry()
        .read()
        .pillars
        .get(pillar)
        .and_then(|o| o.timeout_ms)
    {
        return ms.clamp(50, 30_000);
    }
    if let Ok(raw) = std::env::var(env_var)
        && let Ok(ms) = raw.trim().parse::<u64>()
    {
        return ms.clamp(50, 30_000);
    }
    default_ms
}

/// Snapshot of gateway health, bulkhead, circuit breaker, cache, and fusion counters.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GatewayStatsSnapshot {
    pub global_enabled: bool,
    pub runtime_detached: bool,
    pub circuit_state: CircuitState,
    pub consecutive_failures: u32,
    pub trip_count: u64,
    pub fast_rejected_total: u64,
    pub load_shed_total: u64,
    pub cache_hits: u64,
    pub cache_misses: u64,
    pub cache_entries: usize,
    pub fused_requests_total: u64,
    pub in_flight_total: usize,
    pub in_flight_p2: usize,
    pub calibration_profile: String,
    pub pillars_override: BTreeMap<String, PillarRuntimeOverride>,
}

struct CircuitInner {
    state: CircuitState,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    trip_count: u64,
    probe_in_flight: bool,
    epoch: u64,
}

impl Default for CircuitInner {
    fn default() -> Self {
        Self {
            state: CircuitState::Closed,
            consecutive_failures: 0,
            opened_at: None,
            trip_count: 0,
            probe_in_flight: false,
            epoch: 0,
        }
    }
}

struct CacheEntry {
    inserted_at: Instant,
    response: DecisionResponse,
}

struct ResponseCache {
    map: IndexMap<String, CacheEntry>,
}

impl ResponseCache {
    fn new() -> Self {
        Self {
            map: IndexMap::new(),
        }
    }

    fn get(&mut self, key: &str, ttl: Duration) -> Option<DecisionResponse> {
        if let Some(entry) = self.map.get(key) {
            if entry.inserted_at.elapsed() <= ttl {
                return Some(entry.response.clone());
            }
            self.map.shift_remove(key);
        }
        None
    }

    fn insert(&mut self, key: String, response: DecisionResponse, max_entries: usize) {
        if max_entries == 0 {
            return;
        }
        if self.map.contains_key(&key) {
            self.map.shift_remove(&key);
        } else {
            while self.map.len() >= max_entries {
                self.map.shift_remove_index(0);
            }
        }
        self.map.insert(
            key,
            CacheEntry {
                inserted_at: Instant::now(),
                response,
            },
        );
    }

    fn clear(&mut self) {
        self.map.clear();
    }

    fn len(&self) -> usize {
        self.map.len()
    }
}

/// Resilient wrapper around any [`DecisionRuntime`] providing bulkhead isolation,
/// P2 load shedding, adaptive circuit breaking, and short-TTL response caching.
pub struct DecisionGateway {
    inner: Arc<dyn DecisionRuntime>,
    cfg: GatewayConfig,
    /// Total permit ceiling including 1 dedicated safety lane for `P0Safety`.
    total_sem: Arc<Semaphore>,
    /// Shared permit ceiling for `P1Interactive` + `P2Background` so slow P1
    /// REST calls can never exhaust the dedicated `P0Safety` lane.
    non_p0_sem: Arc<Semaphore>,
    p2_sem: Arc<Semaphore>,
    in_flight_total: AtomicUsize,
    in_flight_p2: AtomicUsize,
    p2_queued: AtomicUsize,
    circuit: Mutex<CircuitInner>,
    cache: Mutex<ResponseCache>,
    fast_rejected_total: AtomicU64,
    load_shed_total: AtomicU64,
    cache_hits: AtomicU64,
    cache_misses: AtomicU64,
    respect_global_policy: AtomicBool,
}

impl DecisionGateway {
    /// Construct an isolated gateway instance (does not touch global policy flags).
    pub fn new(inner: Arc<dyn DecisionRuntime>, cfg: GatewayConfig) -> Self {
        let p2_slots = cfg.p2_max_slots();
        let non_p0_slots = cfg.total_slots.max(1);
        // Reserve 1 dedicated lane for P0Safety above the P1+P2 bulkhead so
        // wedged P1 REST requests never starve injection_guard / confirm_intent.
        let total_slots = non_p0_slots.saturating_add(1);
        Self {
            inner,
            cfg,
            total_sem: Arc::new(Semaphore::new(total_slots)),
            non_p0_sem: Arc::new(Semaphore::new(non_p0_slots)),
            p2_sem: Arc::new(Semaphore::new(p2_slots)),
            in_flight_total: AtomicUsize::new(0),
            in_flight_p2: AtomicUsize::new(0),
            p2_queued: AtomicUsize::new(0),
            circuit: Mutex::new(CircuitInner::default()),
            cache: Mutex::new(ResponseCache::new()),
            fast_rejected_total: AtomicU64::new(0),
            load_shed_total: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            respect_global_policy: AtomicBool::new(false),
        }
    }

    /// Enable reading `POLICY_REGISTRY` (`global_enabled` / `runtime_detached`).
    pub fn with_global_policy(self) -> Self {
        self.respect_global_policy.store(true, Ordering::Relaxed);
        self
    }

    pub fn reset_circuit_breaker(&self) {
        let mut cb = self.circuit.lock();
        cb.state = CircuitState::Closed;
        cb.consecutive_failures = 0;
        cb.opened_at = None;
        cb.probe_in_flight = false;
        cb.epoch = cb.epoch.wrapping_add(1);
    }

    pub fn effective_p2_slots(&self) -> usize {
        self.cfg.p2_max_slots().max(1)
    }

    pub fn clear_cache(&self) {
        self.cache.lock().clear();
    }

    pub fn stats_snapshot(&self) -> GatewayStatsSnapshot {
        let cb = self.circuit.lock();
        let cache_entries = self.cache.lock().len();
        let pol = policy_registry().read();
        GatewayStatsSnapshot {
            global_enabled: pol.global_enabled,
            runtime_detached: pol.runtime_detached,
            circuit_state: cb.state,
            consecutive_failures: cb.consecutive_failures,
            trip_count: cb.trip_count,
            fast_rejected_total: self.fast_rejected_total.load(Ordering::Relaxed),
            load_shed_total: self.load_shed_total.load(Ordering::Relaxed),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.cache_misses.load(Ordering::Relaxed),
            cache_entries,
            fused_requests_total: FUSED_REQUESTS_TOTAL.load(Ordering::Relaxed),
            in_flight_total: self.in_flight_total.load(Ordering::Relaxed),
            in_flight_p2: self.in_flight_p2.load(Ordering::Relaxed),
            calibration_profile: calibration_profile_for_model(Some(self.inner.model_name()))
                .to_string(),
            pillars_override: pol.pillars.clone(),
        }
    }

    fn compute_cache_key(&self, req: &DecisionRequest) -> Option<String> {
        let state_bytes = serde_json::to_vec(&req.state).ok()?;
        let q_bytes = serde_json::to_vec(&req.questions).ok()?;
        let mut hasher = Sha256::new();
        let eff_model = req
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.inner.model_name());
        hasher.update(eff_model.as_bytes());
        hasher.update(b"|t:");
        if let Some(t) = req.temperature {
            hasher.update(t.to_bits().to_le_bytes());
        }
        hasher.update(b"|sr:");
        if let Some(sr) = req.score_readout.as_deref() {
            hasher.update(sr.as_bytes());
        }
        hasher.update(b"|ab:");
        if let Some(ab) = req.abstain_below {
            hasher.update(ab.to_bits().to_le_bytes());
        }
        hasher.update(b"|ss:");
        if let Some(ss) = req.set_size {
            hasher.update(ss.to_le_bytes());
        }
        hasher.update(b"|");
        hasher.update(&state_bytes);
        hasher.update(b"|");
        hasher.update(&q_bytes);
        for img in &req.images {
            hasher.update(b"|img:");
            hasher.update(img.mime_type.as_bytes());
            hasher.update(b":");
            let mut img_h = Sha256::new();
            img_h.update(img.data.as_bytes());
            hasher.update(img_h.finalize());
        }
        Some(hex::encode(hasher.finalize()))
    }

    fn is_trip_worthy(err: &DecisionError) -> bool {
        match err {
            DecisionError::Unavailable(msg) => !matches!(
                msg.as_str(),
                "gateway_load_shed_p2" | "circuit_breaker_open" | "global_disabled"
            ),
            DecisionError::Timeout(_) => true,
            DecisionError::Http { status, .. } => *status >= 500,
            DecisionError::InvalidResponse(_)
            | DecisionError::UnsupportedModel(_)
            | DecisionError::InvalidRequest(_) => false,
        }
    }

    fn check_circuit_before_call(&self) -> Result<(bool, u64), DecisionError> {
        let mut cb = self.circuit.lock();
        match cb.state {
            CircuitState::Closed => Ok((false, cb.epoch)),
            CircuitState::Open => {
                let elapsed = cb.opened_at.map(|t| t.elapsed()).unwrap_or_default();
                if elapsed >= Duration::from_millis(self.cfg.cb_cooldown_ms) {
                    cb.state = CircuitState::HalfOpen;
                    cb.probe_in_flight = true;
                    Ok((true, cb.epoch))
                } else {
                    self.fast_rejected_total.fetch_add(1, Ordering::Relaxed);
                    Err(DecisionError::Unavailable("circuit_breaker_open".into()))
                }
            }
            CircuitState::HalfOpen => {
                if !cb.probe_in_flight {
                    cb.probe_in_flight = true;
                    Ok((true, cb.epoch))
                } else {
                    self.fast_rejected_total.fetch_add(1, Ordering::Relaxed);
                    Err(DecisionError::Unavailable("circuit_breaker_open".into()))
                }
            }
        }
    }

    fn record_circuit_outcome(&self, is_probe: bool, call_epoch: u64, err: Option<&DecisionError>) {
        let mut cb = self.circuit.lock();
        match err {
            None => {
                if cb.state == CircuitState::Open
                    || (cb.state == CircuitState::HalfOpen && !is_probe)
                    || call_epoch != cb.epoch
                {
                    return;
                }
                cb.consecutive_failures = 0;
                cb.opened_at = None;
                cb.probe_in_flight = false;
                cb.state = CircuitState::Closed;
            }
            Some(e) if Self::is_trip_worthy(e) => {
                if is_probe {
                    if call_epoch != cb.epoch {
                        return;
                    }
                    cb.state = CircuitState::Open;
                    cb.opened_at = Some(Instant::now());
                    cb.probe_in_flight = false;
                    cb.trip_count = cb.trip_count.saturating_add(1);
                    cb.epoch = cb.epoch.wrapping_add(1);
                } else {
                    if call_epoch != cb.epoch {
                        return;
                    }
                    cb.consecutive_failures = cb.consecutive_failures.saturating_add(1);
                    if cb.consecutive_failures >= self.cfg.cb_failure_threshold
                        && cb.state == CircuitState::Closed
                    {
                        cb.state = CircuitState::Open;
                        cb.opened_at = Some(Instant::now());
                        cb.probe_in_flight = false;
                        cb.trip_count = cb.trip_count.saturating_add(1);
                        cb.epoch = cb.epoch.wrapping_add(1);
                    }
                }
            }
            Some(e) if is_probe => {
                if call_epoch != cb.epoch {
                    return;
                }
                // Local validation failure or malformed non-decision body (e.g. proxy
                // HTML maintenance page) does NOT prove the remote decision server is
                // healthy — release the probe lock while keeping HalfOpen intact.
                if matches!(
                    e,
                    DecisionError::InvalidRequest(_) | DecisionError::InvalidResponse(_)
                ) {
                    cb.probe_in_flight = false;
                } else {
                    cb.probe_in_flight = false;
                    cb.state = CircuitState::Closed;
                    cb.consecutive_failures = 0;
                    cb.opened_at = None;
                }
            }
            Some(_) => {}
        }
    }
}

struct InFlightGuard<'a> {
    total: &'a AtomicUsize,
    p2: Option<&'a AtomicUsize>,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.total.fetch_sub(1, Ordering::Relaxed);
        if let Some(p2) = self.p2 {
            p2.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

struct QueuedGuard<'a>(&'a AtomicUsize);

impl Drop for QueuedGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ensures circuit-breaker state is always updated even when an outer
/// `tokio::time::timeout` cancels `DecisionGateway::decide` mid-flight.
struct CallOutcomeGuard<'a> {
    gateway: &'a DecisionGateway,
    is_probe: bool,
    call_epoch: u64,
    dispatched: bool,
    budget_ms: u64,
    armed: bool,
}

impl<'a> CallOutcomeGuard<'a> {
    fn new(gateway: &'a DecisionGateway, is_probe: bool, call_epoch: u64, budget_ms: u64) -> Self {
        Self {
            gateway,
            is_probe,
            call_epoch,
            dispatched: false,
            budget_ms,
            armed: true,
        }
    }

    fn mark_dispatched(&mut self) {
        self.dispatched = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for CallOutcomeGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.dispatched {
            let err = DecisionError::Timeout(self.budget_ms);
            self.gateway
                .record_circuit_outcome(self.is_probe, self.call_epoch, Some(&err));
        } else if self.is_probe {
            let mut cb = self.gateway.circuit.lock();
            if cb.epoch == self.call_epoch {
                cb.probe_in_flight = false;
            }
        }
    }
}

#[async_trait]
impl DecisionRuntime for DecisionGateway {
    async fn decide(&self, mut req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
        let call_started = Instant::now();
        let orig_timeout_ms = req.timeout_ms;
        let (pillar, priority, cacheable) = classify_decision_request(&req);
        if self.respect_global_policy.load(Ordering::Relaxed) {
            let pol = policy_registry().read();
            if !pol.global_enabled || pol.runtime_detached {
                record_decision_skip(pillar, "global_disabled");
                return Err(DecisionError::Unavailable("global_disabled".into()));
            }
        }
        if !req.images.is_empty() && !self.inner.capabilities().supports_vision {
            record_decision_skip(pillar, "vision_unsupported");
            return Err(DecisionError::UnsupportedModel(
                "decision runtime does not support image inputs".to_string(),
            ));
        }
        // Validate request locally BEFORE touching the response cache or consuming a
        // HalfOpen circuit-breaker probe slot (prevents local InvalidRequest from
        // falsely closing an open breaker against a dead server).
        super::validate_decision_request(&req).map_err(DecisionError::InvalidRequest)?;

        // Tier-3 short-TTL deterministic cache (never caches confirm_intent).
        let cache_ttl = Duration::from_millis(self.cfg.cache_ttl_ms);
        let cache_key = if cacheable && !cache_ttl.is_zero() {
            if let Some(k) = self.compute_cache_key(&req) {
                if let Some(mut hit) = self.cache.lock().get(&k, cache_ttl) {
                    self.cache_hits.fetch_add(1, Ordering::Relaxed);
                    hit.latency_ms = 0;
                    return Ok(hit);
                }
                self.cache_misses.fetch_add(1, Ordering::Relaxed);
                Some(k)
            } else {
                None
            }
        } else {
            None
        };

        // Adaptive circuit breaker check.
        let (is_probe, call_epoch) = match self.check_circuit_before_call() {
            Ok(p) => p,
            Err(e) => {
                record_decision_skip(pillar, "circuit_breaker_open");
                return Err(e);
            }
        };
        let mut outcome_guard = CallOutcomeGuard::new(
            self,
            is_probe,
            call_epoch,
            orig_timeout_ms.unwrap_or(15_000),
        );

        // Priority bulkhead isolation: P2 has its own bounded semaphore & queue cap
        // with deadline-aware wait budgeting so ViT/background calls shed cleanly
        // (`skip:load_shed`) instead of exhausting the caller's outer timeout.
        let wait_started = Instant::now();
        let p2_wait_budget_ms = if priority == DecisionPriority::P2Background {
            let min_exec_ms: u64 = if req.images.is_empty() { 2_500 } else { 4_500 };
            match orig_timeout_ms {
                Some(0) => 0,
                Some(t) => self
                    .cfg
                    .p2_queue_timeout_ms
                    .min(t.saturating_sub(min_exec_ms).clamp(50, 2_000).min(t)),
                None => self.cfg.p2_queue_timeout_ms,
            }
        } else {
            0
        };
        let _p2_permit = if priority == DecisionPriority::P2Background {
            let prev_q = self.p2_queued.fetch_add(1, Ordering::Relaxed);
            let _q_guard = QueuedGuard(&self.p2_queued);
            if prev_q >= self.cfg.p2_queue_limit {
                self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                record_decision_skip(pillar, "load_shed");
                return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
            }
            match tokio::time::timeout(
                Duration::from_millis(p2_wait_budget_ms),
                self.p2_sem.clone().acquire_owned(),
            )
            .await
            {
                Ok(Ok(p)) => Some(p),
                _ => {
                    self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                    record_decision_skip(pillar, "load_shed");
                    return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
                }
            }
        } else {
            None
        };

        let _non_p0_permit = if priority == DecisionPriority::P2Background {
            let rem_wait_ms =
                p2_wait_budget_ms.saturating_sub(wait_started.elapsed().as_millis() as u64);
            if rem_wait_ms == 0 {
                self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                record_decision_skip(pillar, "load_shed");
                return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
            }
            match tokio::time::timeout(
                Duration::from_millis(rem_wait_ms),
                self.non_p0_sem.clone().acquire_owned(),
            )
            .await
            {
                Ok(Ok(p)) => Some(p),
                Ok(Err(_)) => return Err(DecisionError::Unavailable("gateway_closed".into())),
                Err(_) => {
                    self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                    record_decision_skip(pillar, "load_shed");
                    return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
                }
            }
        } else if priority == DecisionPriority::P1Interactive {
            if let Some(t) = orig_timeout_ms {
                let rem_ms = t.saturating_sub(call_started.elapsed().as_millis() as u64);
                if rem_ms == 0 {
                    // Local queue-wait timeout before dispatch must not trip the upstream circuit
                    // breaker; dropping `outcome_guard` with `dispatched == false` also releases
                    // any in-flight probe slot cleanly.
                    return Err(DecisionError::Timeout(t));
                }
                match tokio::time::timeout(
                    Duration::from_millis(rem_ms),
                    self.non_p0_sem.clone().acquire_owned(),
                )
                .await
                {
                    Ok(Ok(p)) => Some(p),
                    Ok(Err(_)) => return Err(DecisionError::Unavailable("gateway_closed".into())),
                    Err(_) => {
                        return Err(DecisionError::Timeout(t));
                    }
                }
            } else {
                Some(
                    self.non_p0_sem
                        .clone()
                        .acquire_owned()
                        .await
                        .map_err(|_| DecisionError::Unavailable("gateway_closed".into()))?,
                )
            }
        } else {
            None
        };

        let _total_permit = if priority == DecisionPriority::P2Background {
            let rem_wait_ms =
                p2_wait_budget_ms.saturating_sub(wait_started.elapsed().as_millis() as u64);
            if rem_wait_ms == 0 {
                self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                record_decision_skip(pillar, "load_shed");
                return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
            }
            match tokio::time::timeout(
                Duration::from_millis(rem_wait_ms),
                self.total_sem.clone().acquire_owned(),
            )
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(_)) => return Err(DecisionError::Unavailable("gateway_closed".into())),
                Err(_) => {
                    self.load_shed_total.fetch_add(1, Ordering::Relaxed);
                    record_decision_skip(pillar, "load_shed");
                    return Err(DecisionError::Unavailable("gateway_load_shed_p2".into()));
                }
            }
        } else if let Some(t) = orig_timeout_ms {
            let rem_ms = t.saturating_sub(call_started.elapsed().as_millis() as u64);
            if rem_ms == 0 {
                return Err(DecisionError::Timeout(t));
            }
            match tokio::time::timeout(
                Duration::from_millis(rem_ms),
                self.total_sem.clone().acquire_owned(),
            )
            .await
            {
                Ok(Ok(p)) => p,
                Ok(Err(_)) => return Err(DecisionError::Unavailable("gateway_closed".into())),
                Err(_) => {
                    return Err(DecisionError::Timeout(t));
                }
            }
        } else {
            self.total_sem
                .clone()
                .acquire_owned()
                .await
                .map_err(|_| DecisionError::Unavailable("gateway_closed".into()))?
        };

        let remaining_exec_ms = if let Some(t) = orig_timeout_ms {
            let rem = t.saturating_sub(call_started.elapsed().as_millis() as u64);
            // If local queue waiting consumed nearly the entire caller budget (>= 100ms
            // budget reduced to < 25ms), return Timeout pre-dispatch so local starvation
            // does not falsely blame and trip the upstream circuit breaker.
            let min_dispatch_ms = if t >= 100 { 25 } else { 1 };
            if rem < min_dispatch_ms {
                return Err(DecisionError::Timeout(t));
            }
            req.timeout_ms = Some(rem);
            Some(rem)
        } else {
            None
        };

        self.in_flight_total.fetch_add(1, Ordering::Relaxed);
        let p2_ctr = if priority == DecisionPriority::P2Background {
            self.in_flight_p2.fetch_add(1, Ordering::Relaxed);
            Some(&self.in_flight_p2)
        } else {
            None
        };
        let _in_flight = InFlightGuard {
            total: &self.in_flight_total,
            p2: p2_ctr,
        };

        outcome_guard.mark_dispatched();
        let result = match remaining_exec_ms {
            Some(rem) => {
                match tokio::time::timeout(Duration::from_millis(rem), self.inner.decide(req)).await
                {
                    Ok(r) => r,
                    Err(_) => Err(DecisionError::Timeout(orig_timeout_ms.unwrap_or(rem))),
                }
            }
            None => self.inner.decide(req).await,
        };
        outcome_guard.disarm();
        match &result {
            Ok(resp) => {
                self.record_circuit_outcome(is_probe, call_epoch, None);
                if let Some(k) = cache_key {
                    self.cache
                        .lock()
                        .insert(k, resp.clone(), self.cfg.max_cache_entries);
                }
            }
            Err(err) => {
                self.record_circuit_outcome(is_probe, call_epoch, Some(err));
            }
        }
        result
    }

    fn capabilities(&self) -> DecisionCapabilities {
        self.inner.capabilities()
    }

    fn model_name(&self) -> &str {
        self.inner.model_name()
    }

    fn is_circuit_open(&self) -> bool {
        let cb = self.circuit.lock();
        match cb.state {
            CircuitState::Open => cb
                .opened_at
                .is_none_or(|t| t.elapsed() < Duration::from_millis(self.cfg.cb_cooldown_ms)),
            CircuitState::HalfOpen => cb.probe_in_flight,
            CircuitState::Closed => false,
        }
    }
}

/// Wrap an underlying `DecisionRuntime` in a bounded map of shared [`DecisionGateway`]s,
/// reusing the existing gateway when `cache_key` matches so circuit-breaker state,
/// bulkhead semaphores, and response cache stay continuous across calls and across
/// distinct override endpoints.
pub fn wrap_with_shared_gateway(
    cache_key: &str,
    inner: Arc<dyn DecisionRuntime>,
) -> Arc<dyn DecisionRuntime> {
    wrap_with_shared_gateway_role(cache_key, inner, true)
}

/// Variant of [`wrap_with_shared_gateway`] that controls whether this backend
/// becomes the primary gateway reported by [`global_gateway_stats`]. Secondary
/// ad-hoc `backend_id` requests pass `mark_primary = false` so they cannot hijack
/// `/api/stats/systemone` telemetry away from the active primary decision model.
pub fn wrap_with_shared_gateway_role(
    cache_key: &str,
    inner: Arc<dyn DecisionRuntime>,
    mark_primary: bool,
) -> Arc<dyn DecisionRuntime> {
    {
        let guard = active_gateway_slot().read();
        if let Some(gw) = guard.get(cache_key) {
            let needs_promote = mark_primary && guard.primary_key.as_deref() != Some(cache_key);
            if !needs_promote {
                return gw;
            }
        }
    }
    let mut guard = active_gateway_slot().write();
    if let Some(gw) = guard.get(cache_key) {
        if mark_primary {
            guard.set_primary_if_present(cache_key);
        }
        return gw;
    }
    let gw = Arc::new(DecisionGateway::new(inner, GatewayConfig::from_env()).with_global_policy());
    guard.insert(cache_key.to_string(), gw.clone(), mark_primary);
    gw
}

/// Wrap an inner [`DecisionRuntime`] in a shared [`DecisionGateway`] and return
/// the concrete `Arc<DecisionGateway>` so callers that cache gateways can also
/// re-register them if evicted from the bounded `ActiveGatewayRegistry`.
pub fn wrap_with_shared_gateway_arc(
    cache_key: &str,
    inner: Arc<dyn DecisionRuntime>,
    mark_primary: bool,
) -> Arc<DecisionGateway> {
    let mut guard = active_gateway_slot().write();
    if let Some(existing) = guard.get(cache_key) {
        if mark_primary {
            guard.set_primary_if_present(cache_key);
        }
        return existing;
    }
    let gw = Arc::new(DecisionGateway::new(inner, GatewayConfig::from_env()).with_global_policy());
    guard.insert(cache_key.to_string(), gw.clone(), mark_primary);
    gw
}

/// Re-register (and optionally promote to primary) a still-live cached
/// [`DecisionGateway`] if it was evicted from `ActiveGatewayRegistry`, keeping
/// global circuit-breaker resets, cache clears, and telemetry synchronized.
pub fn ensure_shared_gateway_registered(
    cache_key: &str,
    gw: Arc<DecisionGateway>,
    mark_primary: bool,
) {
    active_gateway_slot()
        .write()
        .ensure_registered(cache_key.to_string(), gw, mark_primary);
}

/// Promote an already-registered gateway matching `prefix` (e.g. `inst|<id>|`)
/// back to primary when a cached primary instance is reused.
pub fn promote_shared_gateway_by_prefix(prefix: &str) {
    let mut guard = active_gateway_slot().write();
    if guard
        .primary_key
        .as_deref()
        .is_some_and(|pk| pk.starts_with(prefix))
    {
        return;
    }
    if let Some(key) = guard
        .entries
        .keys()
        .rev()
        .find(|k| k.starts_with(prefix))
        .cloned()
    {
        guard.primary_key = Some(key);
    }
}

/// Remove any shared gateway entries belonging to a deleted/updated backend instance.
pub fn remove_shared_gateways_for_instance(instance_id: &str) {
    let prefix = format!("inst|{instance_id}|");
    active_gateway_slot().write().remove_by_prefix(&prefix);
}

/// Remove all instance-backed shared gateway entries (e.g. full cache invalidation).
pub fn clear_instance_shared_gateways() {
    active_gateway_slot().write().clear_instances();
}

/// Return the effective P2 background concurrency slots on the active shared gateway.
pub fn global_gateway_p2_slots() -> usize {
    if let Some(gw) = active_gateway_slot().read().primary() {
        return gw.effective_p2_slots();
    }
    GatewayConfig::from_env().p2_max_slots().max(1)
}

/// True when at least one shared [`DecisionGateway`] is currently registered.
pub(crate) fn has_registered_gateway() -> bool {
    active_gateway_slot().read().primary().is_some()
}

/// Snapshot global gateway health (works even when no runtime is attached).
pub fn global_gateway_stats(model_hint: Option<&str>) -> GatewayStatsSnapshot {
    if let Some(gw) = active_gateway_slot().read().primary() {
        return gw.stats_snapshot();
    }
    let pol = policy_registry().read();
    GatewayStatsSnapshot {
        global_enabled: pol.global_enabled,
        runtime_detached: pol.runtime_detached,
        circuit_state: CircuitState::Closed,
        consecutive_failures: 0,
        trip_count: 0,
        fast_rejected_total: 0,
        load_shed_total: 0,
        cache_hits: 0,
        cache_misses: 0,
        cache_entries: 0,
        fused_requests_total: FUSED_REQUESTS_TOTAL.load(Ordering::Relaxed),
        in_flight_total: 0,
        in_flight_p2: 0,
        calibration_profile: calibration_profile_for_model(model_hint).to_string(),
        pillars_override: pol.pillars.clone(),
    }
}

/// Manually reset circuit breakers on all active shared gateways.
pub fn reset_global_circuit_breaker() {
    let guard = active_gateway_slot().read();
    for gw in guard.entries.values() {
        gw.reset_circuit_breaker();
    }
}

/// Clear short-TTL response caches on all active shared gateways.
pub fn clear_global_gateway_cache() {
    let guard = active_gateway_slot().read();
    for gw in guard.entries.values() {
        gw.clear_cache();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decision::{DecisionAnswer, DecisionUsage, IndexMap};

    struct FlakyMock {
        model: String,
        delay_ms: u64,
        fail_remaining: AtomicUsize,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl DecisionRuntime for FlakyMock {
        async fn decide(&self, _req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            let cur = self.fail_remaining.load(Ordering::SeqCst);
            if cur > 0 {
                self.fail_remaining.fetch_sub(1, Ordering::SeqCst);
                return Err(DecisionError::Unavailable(format!("boom-{n}")));
            }
            let mut answers = IndexMap::new();
            answers.insert("ok".to_string(), DecisionAnswer::Noul { noul: 0.91 });
            Ok(DecisionResponse {
                id: Some(format!("r-{n}")),
                model: self.model.clone(),
                answers,
                usage: Some(DecisionUsage::default()),
                latency_ms: self.delay_ms,
            })
        }

        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities {
                supports_vision: true,
                ..DecisionCapabilities::default()
            }
        }

        fn model_name(&self) -> &str {
            &self.model
        }
    }

    fn mk_req(q_key: &str, text: &str, meta: super::super::DecisionRequestMeta) -> DecisionRequest {
        let mut qs = IndexMap::new();
        qs.insert(
            q_key.to_string(),
            super::super::DecisionQuestion::Noul {
                instructions: "test".to_string(),
                criteria: None,
            },
        );
        DecisionRequest {
            model: None,
            state: serde_json::json!({ "text": text }),
            questions: qs,
            images: vec![],
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: None,
            meta,
        }
    }

    #[tokio::test]
    async fn circuit_breaker_opens_fast_rejects_and_half_open_recovers() {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(2),
            calls: AtomicUsize::new(0),
        });
        let gw = DecisionGateway::new(
            mock.clone(),
            GatewayConfig {
                cb_failure_threshold: 2,
                cb_cooldown_ms: 80,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        );
        let req = mk_req(
            "skill_match",
            "hi",
            super::super::DecisionRequestMeta::p1("skill_routing"),
        );
        assert!(gw.decide(req.clone()).await.is_err());
        assert!(gw.decide(req.clone()).await.is_err());
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Open);

        // Immediately rejected without calling inner.
        let err = gw.decide(req.clone()).await.unwrap_err().to_string();
        assert!(err.contains("circuit_breaker_open"));
        assert_eq!(mock.calls.load(Ordering::SeqCst), 2);

        // Wait past cooldown -> HalfOpen probe succeeds -> Closed.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(gw.decide(req).await.is_ok());
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Closed);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn cache_hits_p1_but_never_caches_confirm_intent() {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = DecisionGateway::new(mock.clone(), GatewayConfig::default());

        let r_p1 = mk_req(
            "skill_match",
            "temp now",
            super::super::DecisionRequestMeta::p1("skill_routing"),
        );
        assert!(gw.decide(r_p1.clone()).await.is_ok());
        let hit = gw.decide(r_p1).await.unwrap();
        assert_eq!(hit.latency_ms, 0);
        assert_eq!(mock.calls.load(Ordering::SeqCst), 1);
        assert_eq!(gw.stats_snapshot().cache_hits, 1);

        let r_p0 = mk_req(
            "unconditional_affirmative",
            "yes delete",
            super::super::DecisionRequestMeta::p0("confirm_intent", false),
        );
        assert!(gw.decide(r_p0.clone()).await.is_ok());
        assert!(gw.decide(r_p0).await.is_ok());
        assert_eq!(mock.calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn p2_bulkhead_sheds_excess_while_p0_succeeds() {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 120,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = Arc::new(DecisionGateway::new(
            mock,
            GatewayConfig {
                total_slots: 3,
                reserved_high_prio_slots: 2, // p2_max_slots = 1
                p2_queue_limit: 1,
                p2_queue_timeout_ms: 40,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        ));

        let mut handles = Vec::new();
        for i in 0..4 {
            let g = gw.clone();
            handles.push(tokio::spawn(async move {
                g.decide(mk_req(
                    "need_investigation",
                    &format!("cam-{i}"),
                    super::super::DecisionRequestMeta::p2("patrol_gate"),
                ))
                .await
            }));
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
        // P0 safety request must still execute cleanly on reserved slots.
        assert!(
            gw.decide(mk_req(
                "prompt_injection",
                "check tool",
                super::super::DecisionRequestMeta::p0("injection_guard", true),
            ))
            .await
            .is_ok()
        );
        let mut shed_count = 0usize;
        for h in handles {
            if let Err(DecisionError::Unavailable(m)) = h.await.unwrap()
                && m == "gateway_load_shed_p2"
            {
                shed_count += 1;
            }
        }
        assert!(shed_count >= 1, "expected at least one P2 load-shed");
        assert!(gw.stats_snapshot().load_shed_total >= 1);
    }

    #[test]
    fn calibration_profiles_match_measured_model_families() {
        assert_eq!(
            calibrated_threshold_for_model("injection_guard", Some("T-Decision-1-2B-SystemOne")),
            Some(0.80)
        );
        assert_eq!(
            calibrated_threshold_for_model("injection_guard", Some("LiquidAI/d1-2B")),
            Some(0.65)
        );
        assert_eq!(
            calibrated_threshold_for_model("confirm_intent", Some("LiquidAI/d1-2B")),
            Some(0.75)
        );
    }

    #[tokio::test]
    async fn gateway_bypasses_increment_skipped_without_polluting_errors() {
        use super::super::{record_decision_error_unless_bypass, snapshot_decision_telemetry};

        let pillar = "test_gateway_bypass_pillar";
        let before = snapshot_decision_telemetry();
        let b_skip = before.by_pillar.get(pillar).map(|s| s.skipped).unwrap_or(0);
        let b_err = before.by_pillar.get(pillar).map(|s| s.errors).unwrap_or(0);

        let shed_err = DecisionError::Unavailable("gateway_load_shed_p2".into());
        let cb_err = DecisionError::Unavailable("circuit_breaker_open".into());
        let off_err = DecisionError::Unavailable("global_disabled".into());
        assert!(shed_err.is_gateway_bypass());
        assert!(cb_err.is_gateway_bypass());
        assert!(off_err.is_gateway_bypass());

        record_decision_error_unless_bypass(pillar, &shed_err, "runtime_error", 10);
        record_decision_error_unless_bypass(pillar, &cb_err, "runtime_error", 1);
        record_decision_error_unless_bypass(pillar, &off_err, "runtime_error", 0);

        let mid = snapshot_decision_telemetry();
        let m_skip = mid.by_pillar.get(pillar).map(|s| s.skipped).unwrap_or(0);
        let m_err = mid.by_pillar.get(pillar).map(|s| s.errors).unwrap_or(0);
        assert_eq!(m_skip, b_skip);
        assert_eq!(m_err, b_err);

        // Open-circuit fast-reject inside DecisionGateway must record skip:circuit_breaker_open.
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(2),
            calls: AtomicUsize::new(0),
        });
        let gw = DecisionGateway::new(
            mock,
            GatewayConfig {
                cb_failure_threshold: 1,
                cb_cooldown_ms: 10_000,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        );
        let req = mk_req(
            "outreach_action",
            "bypass-cb-test",
            super::super::DecisionRequestMeta::p2("im_outreach_gate"),
        );
        assert!(gw.decide(req.clone()).await.is_err());
        let fast_err = gw.decide(req).await.unwrap_err();
        assert!(fast_err.is_gateway_bypass());
        record_decision_error_unless_bypass("im_outreach_gate", &fast_err, "runtime_error", 0);

        let snap = snapshot_decision_telemetry();
        let im_stats = snap.by_pillar.get("im_outreach_gate").unwrap();
        assert!(
            im_stats
                .action_counts
                .get("skip:circuit_breaker_open")
                .copied()
                .unwrap_or(0)
                >= 1
        );
    }

    #[test]
    fn classify_decision_request_reads_explicit_meta_and_defaults_to_generic() {
        // Without explicit meta, question keys must NEVER be sniffed.
        assert_eq!(
            classify_decision_request(&mk_req(
                "unconditional_affirmative",
                "s",
                super::super::DecisionRequestMeta::default(),
            )),
            ("generic", DecisionPriority::P1Interactive, true)
        );
        assert_eq!(
            classify_decision_request(&mk_req(
                "false_alarm",
                "s",
                super::super::DecisionRequestMeta::default(),
            )),
            ("generic", DecisionPriority::P1Interactive, true)
        );
        assert_eq!(
            classify_decision_request(&mk_req(
                "custom_q",
                "s",
                super::super::DecisionRequestMeta::p0("confirm_intent", false),
            )),
            ("confirm_intent", DecisionPriority::P0Safety, false)
        );
        assert_eq!(
            classify_decision_request(&mk_req(
                "custom_q",
                "s",
                super::super::DecisionRequestMeta::p0("injection_guard", true),
            )),
            ("injection_guard", DecisionPriority::P0Safety, true)
        );
        assert_eq!(
            classify_decision_request(&mk_req(
                "custom_q",
                "s",
                super::super::DecisionRequestMeta::p1("skill_routing"),
            )),
            ("skill_routing", DecisionPriority::P1Interactive, true)
        );
        assert_eq!(
            classify_decision_request(&mk_req(
                "custom_q",
                "s",
                super::super::DecisionRequestMeta::p2("alert_triage"),
            )),
            ("alert_triage", DecisionPriority::P2Background, true)
        );
    }

    #[test]
    #[serial_test::serial]
    fn policy_snapshot_restore_roundtrip_and_sanitizes() {
        static POLICY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct RestoreGuard(PolicyRegistrySnapshot);
        impl Drop for RestoreGuard {
            fn drop(&mut self) {
                restore_global_policy(&self.0);
            }
        }
        let _restore = RestoreGuard(snapshot_global_policy());

        restore_global_policy(&PolicyRegistrySnapshot::default());
        let mut pillars = BTreeMap::new();
        pillars.insert(
            "patrol_gate".to_string(),
            PillarRuntimeOverride {
                mode: Some(" SHADOW ".to_string()),
                threshold: Some(1.5),
                timeout_ms: Some(10),
            },
        );
        pillars.insert(
            "empty".to_string(),
            PillarRuntimeOverride {
                mode: Some("default".to_string()),
                threshold: Some(f32::NAN),
                timeout_ms: None,
            },
        );
        restore_global_policy(&PolicyRegistrySnapshot {
            global_enabled: false,
            runtime_detached: true,
            pillars,
        });

        let snap = snapshot_global_policy();
        assert!(!snap.global_enabled);
        assert!(snap.runtime_detached);
        assert!(!snap.pillars.contains_key("empty"));
        let pg = snap.pillars.get("patrol_gate").expect("patrol_gate");
        assert_eq!(pg.mode.as_deref(), Some("shadow"));
        assert_eq!(pg.threshold, Some(0.99));
        assert_eq!(pg.timeout_ms, Some(50));

        // Reset via patch prunes empty pillar override entry.
        apply_global_policy_patch(&PolicyRegistryPatch {
            global_enabled: Some(true),
            runtime_detached: Some(false),
            pillars: BTreeMap::from([(
                "only_mode".to_string(),
                PillarRuntimeOverride {
                    mode: Some("default".to_string()),
                    threshold: None,
                    timeout_ms: None,
                },
            )]),
        });
        assert!(!snapshot_global_policy().pillars.contains_key("only_mode"));

        // Explicit env kill-switch overrides persisted global_enabled=true on startup hydration.
        restore_global_policy_with_env_override(
            &PolicyRegistrySnapshot {
                global_enabled: true,
                runtime_detached: false,
                pillars: BTreeMap::new(),
            },
            Some(false),
        );
        assert!(!is_systemone_globally_enabled());

        // Absent env override preserves persisted snapshot global_enabled.
        restore_global_policy_with_env_override(
            &PolicyRegistrySnapshot {
                global_enabled: true,
                runtime_detached: false,
                pillars: BTreeMap::new(),
            },
            None,
        );
        assert!(is_systemone_globally_enabled());
    }

    #[tokio::test]
    async fn p2_vision_request_sheds_early_when_caller_deadline_leaves_insufficient_inference_headroom()
     {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 800,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = Arc::new(DecisionGateway::new(
            mock,
            GatewayConfig {
                total_slots: 1,
                reserved_high_prio_slots: 0, // p2_max_slots = 1
                p2_queue_limit: 8,
                p2_queue_timeout_ms: 5_000,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        ));

        let holder_gw = gw.clone();
        let holder = tokio::spawn(async move {
            holder_gw
                .decide(mk_req(
                    "need_investigation",
                    "busy-slot",
                    super::super::DecisionRequestMeta::p2("patrol_gate"),
                ))
                .await
        });
        tokio::time::sleep(Duration::from_millis(25)).await;

        let mut vis_req = mk_req(
            "need_investigation",
            "cam-deadline",
            super::super::DecisionRequestMeta::p2("patrol_gate"),
        );
        vis_req.timeout_ms = Some(5_000);
        vis_req.images.push(super::super::DecisionImage {
            mime_type: "image/jpeg".into(),
            data: "AAAA".into(),
        });

        let started = Instant::now();
        let err = gw
            .decide(vis_req)
            .await
            .expect_err("vision P2 request should shed early when slot is busy");
        let elapsed_ms = started.elapsed().as_millis();
        assert_eq!(
            err.to_string(),
            DecisionError::Unavailable("gateway_load_shed_p2".into()).to_string()
        );
        assert!(
            elapsed_ms <= 650,
            "expected early shed under 5000ms - 4500ms = 500ms budget, got {elapsed_ms}ms"
        );
        let _ = holder.await.unwrap();
    }

    #[test]
    fn stale_non_probe_success_does_not_close_open_or_half_open_circuit() {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = DecisionGateway::new(
            mock,
            GatewayConfig {
                cb_failure_threshold: 1,
                cb_cooldown_ms: 10_000,
                ..GatewayConfig::default()
            },
        );
        let (_, epoch0) = gw.check_circuit_before_call().unwrap();
        let err = DecisionError::Unavailable("boom".into());
        gw.record_circuit_outcome(false, epoch0, Some(&err));
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Open);

        // Stale non-probe success from before the trip must not close the circuit.
        gw.record_circuit_outcome(false, epoch0, None);
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Open);

        // Simulate HalfOpen with probe in flight; stale non-probe success must not clear it.
        {
            let mut cb = gw.circuit.lock();
            cb.state = CircuitState::HalfOpen;
            cb.probe_in_flight = true;
        }
        let current_epoch = gw.circuit.lock().epoch;
        gw.record_circuit_outcome(false, current_epoch, None);
        let cb = gw.circuit.lock();
        assert_eq!(cb.state, CircuitState::HalfOpen);
        assert!(cb.probe_in_flight);
    }

    #[tokio::test]
    async fn text_only_runtime_rejects_image_requests_without_tripping_circuit_breaker() {
        struct TextOnlyMock {
            calls: AtomicUsize,
        }

        #[async_trait]
        impl DecisionRuntime for TextOnlyMock {
            async fn decide(
                &self,
                _req: DecisionRequest,
            ) -> Result<DecisionResponse, DecisionError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                Ok(DecisionResponse {
                    id: Some("r-text".into()),
                    model: "text-only-2b".into(),
                    answers: IndexMap::new(),
                    usage: None,
                    latency_ms: 1,
                })
            }
            fn capabilities(&self) -> DecisionCapabilities {
                DecisionCapabilities {
                    supports_vision: false,
                    ..DecisionCapabilities::default()
                }
            }
            fn model_name(&self) -> &str {
                "text-only-2b"
            }
        }

        let inner = Arc::new(TextOnlyMock {
            calls: AtomicUsize::new(0),
        });
        let gw = DecisionGateway::new(
            inner.clone(),
            GatewayConfig {
                cb_failure_threshold: 2,
                ..Default::default()
            },
        );

        for _ in 0..4 {
            let mut req = mk_req(
                "check",
                "img",
                super::super::DecisionRequestMeta::p1("api_decision"),
            );
            req.images.push(super::super::DecisionImage {
                mime_type: "image/jpeg".into(),
                data: "AAAA".into(),
            });
            let err = gw
                .decide(req)
                .await
                .expect_err("text-only runtime must reject image requests upfront");
            assert!(
                matches!(err, DecisionError::UnsupportedModel(_)),
                "expected UnsupportedModel, got {err:?}"
            );
        }

        assert_eq!(inner.calls.load(Ordering::SeqCst), 0);
        let snap = gw.stats_snapshot();
        assert_eq!(snap.circuit_state, CircuitState::Closed);
        assert_eq!(snap.consecutive_failures, 0);
        assert_eq!(snap.trip_count, 0);
    }

    #[tokio::test]
    async fn p0_safety_lane_not_starved_by_slow_p1_calls() {
        let mock = Arc::new(FlakyMock {
            model: "d1-2b".into(),
            delay_ms: 150,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = Arc::new(DecisionGateway::new(
            mock,
            GatewayConfig {
                total_slots: 2,
                reserved_high_prio_slots: 1,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        ));

        // Saturate both non-P0 slots with slow P1 interactive requests.
        let mut p1_handles = Vec::new();
        for i in 0..2 {
            let g = gw.clone();
            p1_handles.push(tokio::spawn(async move {
                g.decide(mk_req(
                    "check",
                    &format!("slow-p1-{i}"),
                    super::super::DecisionRequestMeta::p1("api_decision"),
                ))
                .await
            }));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;

        // P0Safety must still dispatch immediately on its dedicated safety lane.
        let t0 = Instant::now();
        let mut p0_req = mk_req(
            "prompt_injection",
            "delete check",
            super::super::DecisionRequestMeta::p0("injection_guard", true),
        );
        p0_req.timeout_ms = Some(400);
        assert!(gw.decide(p0_req).await.is_ok());
        assert!(
            t0.elapsed() < Duration::from_millis(260),
            "P0Safety should not wait behind slow P1 calls"
        );
        for h in p1_handles {
            assert!(h.await.unwrap().is_ok());
        }
    }

    #[test]
    fn secondary_gateway_lookup_does_not_hijack_primary_and_removal_cleans_up() {
        let primary_mock = Arc::new(FlakyMock {
            model: "primary-d1-2b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let secondary_mock = Arc::new(FlakyMock {
            model: "secondary-d1-0.8b".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let p_key = "inst|test-primary-gw|http://127.0.0.1:29395|d1-2b";
        let s_key = "inst|test-secondary-gw|http://127.0.0.1:29396|d1-0.8b";

        let _p = wrap_with_shared_gateway_role(p_key, primary_mock, true);
        let _s = wrap_with_shared_gateway_role(s_key, secondary_mock, false);
        assert_eq!(
            active_gateway_slot().read().primary_key.as_deref(),
            Some(p_key)
        );

        remove_shared_gateways_for_instance("test-primary-gw");
        assert!(
            active_gateway_slot().read().primary_key.is_none(),
            "removing primary must not silently promote a secondary gateway"
        );
        remove_shared_gateways_for_instance("test-secondary-gw");
    }

    #[test]
    fn secondary_gateway_eviction_never_evicts_active_primary() {
        let mut reg = ActiveGatewayRegistry::new();
        let mk_gw = |name: &str| {
            Arc::new(DecisionGateway::new(
                Arc::new(FlakyMock {
                    model: name.into(),
                    delay_ms: 0,
                    fail_remaining: AtomicUsize::new(0),
                    calls: AtomicUsize::new(0),
                }),
                GatewayConfig::default(),
            ))
        };

        reg.insert("inst|primary|u|d1-2b".into(), mk_gw("primary"), true);
        for i in 0..(MAX_ACTIVE_GATEWAYS + 4) {
            reg.insert(
                format!("inst|sec-{i}|u|aux"),
                mk_gw(&format!("sec-{i}")),
                false,
            );
        }

        assert_eq!(reg.entries.len(), MAX_ACTIVE_GATEWAYS);
        assert_eq!(reg.primary_key.as_deref(), Some("inst|primary|u|d1-2b"));
        assert_eq!(
            reg.primary().map(|g| g.model_name().to_string()).as_deref(),
            Some("primary")
        );

        // Removing primary clears primary_key rather than promoting a secondary.
        reg.remove_by_prefix("inst|primary|");
        assert!(reg.primary_key.is_none());
        assert!(reg.primary().is_none());
    }

    #[tokio::test]
    async fn local_p1_queue_timeout_does_not_trip_circuit_breaker() {
        let mock = Arc::new(FlakyMock {
            model: "healthy-slow".into(),
            delay_ms: 150,
            fail_remaining: AtomicUsize::new(0),
            calls: AtomicUsize::new(0),
        });
        let gw = Arc::new(DecisionGateway::new(
            mock,
            GatewayConfig {
                total_slots: 1,
                reserved_high_prio_slots: 1,
                cb_failure_threshold: 2,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        ));

        // Occupy the single non-P0 slot with one healthy in-flight P1 call.
        let holder = {
            let g = gw.clone();
            tokio::spawn(async move {
                g.decide(mk_req(
                    "check",
                    "holder",
                    super::super::DecisionRequestMeta::p1("api_decision"),
                ))
                .await
            })
        };
        tokio::time::sleep(Duration::from_millis(15)).await;

        // Trigger >= cb_failure_threshold local queue-wait timeouts on P1.
        for i in 0..3 {
            let mut req = mk_req(
                "check",
                &format!("queued-{i}"),
                super::super::DecisionRequestMeta::p1("api_decision"),
            );
            req.timeout_ms = Some(15);
            let err = gw.decide(req).await.expect_err("should time out in queue");
            assert!(matches!(err, DecisionError::Timeout(_)));
        }

        // Circuit must remain Closed so P0 safety lane still succeeds immediately.
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Closed);
        let p0 = gw
            .decide(mk_req(
                "prompt_injection",
                "safe",
                super::super::DecisionRequestMeta::p0("injection_guard", true),
            ))
            .await;
        assert!(
            p0.is_ok(),
            "P0 must succeed when only local P1 queue timed out"
        );
        assert!(holder.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn invalid_request_does_not_close_half_open_circuit_breaker() {
        let mock = Arc::new(FlakyMock {
            model: "dead-node".into(),
            delay_ms: 0,
            fail_remaining: AtomicUsize::new(10),
            calls: AtomicUsize::new(0),
        });
        let gw = Arc::new(DecisionGateway::new(
            mock.clone(),
            GatewayConfig {
                cb_failure_threshold: 2,
                cb_cooldown_ms: 20,
                cache_ttl_ms: 0,
                ..Default::default()
            },
        ));
        for _ in 0..2 {
            let _ = gw
                .decide(mk_req(
                    "check",
                    "trip",
                    super::super::DecisionRequestMeta::p1("api_decision"),
                ))
                .await;
        }
        assert_eq!(gw.stats_snapshot().circuit_state, CircuitState::Open);
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Send an invalid request (0 questions) after cooldown expires.
        let mut bad = mk_req(
            "check",
            "bad",
            super::super::DecisionRequestMeta::p1("api_decision"),
        );
        bad.questions.clear();
        let err = gw.decide(bad).await.expect_err("empty questions invalid");
        assert!(matches!(err, DecisionError::InvalidRequest(_)));
        assert_eq!(
            gw.stats_snapshot().circuit_state,
            CircuitState::Open,
            "local InvalidRequest must fail before touching circuit breaker state"
        );
        assert_eq!(mock.calls.load(Ordering::Relaxed), 2);
    }
}

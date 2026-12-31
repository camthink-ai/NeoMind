//! System One (`/v1/systemone`) semantic field classification for zero-config
//! device auto-onboarding.
//!
//! Runs ONLY on leaf fields where deterministic Stage-1 heuristics returned
//! `SemanticType::Unknown` (keeping known fields on a `0 ms` fast path), and
//! batches up to 16 unknown fields into a single `/v1/systemone` request over
//! the 22 canonical [`SemanticType`] labels.
//!
//! Environment controls:
//! - `NEOMIND_SYSTEMONE_DISCOVERY`: `off | shadow | active | auto` (default `auto`).
//! - `NEOMIND_SYSTEMONE_DISCOVERY_THRESHOLD`: `0.35..=0.95` (default `0.55`).
//! - `NEOMIND_SYSTEMONE_DISCOVERY_TIMEOUT_MS`: `200..=30_000` (default `5000`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use neomind_core::decision::{
    DecisionAnswer, DecisionPillarMode, DecisionQuestion, DecisionRequest, DecisionRequestMeta,
    DecisionResponse, DecisionRuntime, IndexMap, clip_chars, is_d1_capable_runtime,
};

use super::semantic_inference::{FieldSemantic, InferenceSource};
use super::types::SemanticType;

pub const DEFAULT_DISCOVERY_THRESHOLD: f32 = 0.55;
pub const DEFAULT_DISCOVERY_TIMEOUT_MS: u64 = 5000;
pub const MAX_DISCOVERY_BATCH_FIELDS: usize = 16;
pub const DISCOVERY_MAX_TOTAL_FIELDS: usize = 32;

pub type DiscoverySysOneMode = DecisionPillarMode;

#[derive(Debug, Clone)]
pub struct DiscoverySysOneConfig {
    pub mode: DiscoverySysOneMode,
    pub threshold: f32,
    pub timeout_ms: u64,
}

impl Default for DiscoverySysOneConfig {
    fn default() -> Self {
        Self {
            mode: DiscoverySysOneMode::Auto,
            threshold: DEFAULT_DISCOVERY_THRESHOLD,
            timeout_ms: DEFAULT_DISCOVERY_TIMEOUT_MS,
        }
    }
}

impl DiscoverySysOneConfig {
    pub fn from_env() -> Self {
        Self::from_env_for_model(None)
    }

    pub fn from_env_for_model(model: Option<&str>) -> Self {
        let mode = DecisionPillarMode::from_env("device_discovery", "NEOMIND_SYSTEMONE_DISCOVERY");
        let threshold = neomind_core::decision::effective_pillar_threshold(
            "device_discovery",
            model,
            "NEOMIND_SYSTEMONE_DISCOVERY_THRESHOLD",
            DEFAULT_DISCOVERY_THRESHOLD,
        )
        .clamp(0.35, 0.95);
        let timeout_ms = neomind_core::decision::effective_pillar_timeout_ms(
            "device_discovery",
            "NEOMIND_SYSTEMONE_DISCOVERY_TIMEOUT_MS",
            DEFAULT_DISCOVERY_TIMEOUT_MS,
        )
        .clamp(200, 30_000);
        Self {
            mode,
            threshold,
            timeout_ms,
        }
    }
}

/// Compact description of a heuristic-`Unknown` leaf field sent to System One.
#[derive(Debug, Clone)]
pub struct UnknownFieldInput {
    pub field_name: String,
    pub path: String,
    pub data_type: String,
    pub samples_preview: String,
    pub range_hint: Option<String>,
}

/// Canonical 22 `SemanticType` criteria shared across all batched field questions.
pub fn semantic_type_criteria() -> IndexMap<String, String> {
    let mut c = IndexMap::new();
    c.insert(
        "temperature".into(),
        "Temperature reading in °C/°F (e.g. t1, t_in, tmp, 气温, 室温, 冷库温度, 探头温度)".into(),
    );
    c.insert(
        "humidity".into(),
        "Relative humidity percentage %RH (e.g. h1, rh, hum, 湿度, 空气湿度)".into(),
    );
    c.insert("pressure".into(), "Air/barometric/pipe/gas pressure in Pa/kPa/hPa/bar (e.g. baro, hpa, kpa, psi, 气压, 水压, 管压)".into());
    c.insert(
        "light".into(),
        "Illuminance / ambient light level in lux (e.g. lx, lux, als, ill, 照度, 亮度)".into(),
    );
    c.insert("motion".into(), "Motion / occupancy / human presence boolean or trigger (e.g. pir, occ, motion, 有人, 人体感应)".into());
    c.insert("switch".into(), "On/off relay, valve, breaker, or door/window open/close binary state (e.g. relay, sw, valve, door, 开关, 门磁)".into());
    c.insert(
        "dimmer".into(),
        "Dimming / brightness control percentage 0-100 (e.g. dim, bri, 调光, 亮度百分比)".into(),
    );
    c.insert(
        "color".into(),
        "RGB/HEX/CCT color temperature or hue setting (e.g. rgb, cct, hue, 色温, 颜色)".into(),
    );
    c.insert(
        "power".into(),
        "Instantaneous electrical power in W/kW (e.g. watt, kw, p_act, 功率, 有功功率)".into(),
    );
    c.insert("energy".into(), "Cumulative electrical energy consumption in kWh/Wh (e.g. kwh, wh, ep, 电量, 累计电能, 用电量)".into());
    c.insert(
        "co2".into(),
        "Carbon dioxide concentration in ppm (e.g. co2, carbon, 二氧化碳)".into(),
    );
    c.insert(
        "pm25".into(),
        "Particulate matter PM2.5/PM10 concentration in μg/m³ (e.g. pm2_5, pm25, dust, 粉尘)"
            .into(),
    );
    c.insert("voc".into(), "VOC / TVOC / air quality gas index in ppb/index (e.g. tvoc, voc, iaq, hcho, 挥发性有机物, 异味)".into());
    c.insert(
        "speed".into(),
        "Rotational fan/motor speed or wind speed (e.g. rpm, fan_spd, wnd, 转速, 风速)".into(),
    );
    c.insert(
        "flow".into(),
        "Fluid/water/air flow rate in L/min or m³/h (e.g. lpm, flw, flow_rt, 流量, 水流)".into(),
    );
    c.insert(
        "level".into(),
        "Tank/water/liquid/depth fill level in cm/m/% (e.g. lvl, tank, wl, depth, 水位, 液位)"
            .into(),
    );
    c.insert("status".into(), "Operational mode/state/online/uptime/health string or enum (e.g. mode, op, state, online, 运行状态, 工况)".into());
    c.insert(
        "error".into(),
        "Fault/error code or failure diagnostic (e.g. err, flt, ec, diag_code, 故障码, 报错)"
            .into(),
    );
    c.insert("alarm".into(), "Active alarm/alert/warning/tamper flag or event (e.g. alm, warn, tamper, 报警, 告警, 溢水)".into());
    c.insert(
        "battery".into(),
        "Battery charge % or battery voltage (e.g. vb, vbat, soc, bat, 电量百分比, 电池电压)"
            .into(),
    );
    c.insert(
        "rssi".into(),
        "Wireless signal strength RSSI/LQI/SNR in dBm (e.g. rssi, dbm, lqi, csq, snr, 信号强度)"
            .into(),
    );
    c.insert("unknown".into(), "Non-sensor metadata, UUID, serial number, MAC, firmware hash, IP, sequence number, packet counter, timestamp, comment, or ambiguous identifier".into());
    c
}

pub fn parse_semantic_type_label(raw: &str) -> SemanticType {
    match raw.trim().to_ascii_lowercase().as_str() {
        "temperature" => SemanticType::Temperature,
        "humidity" => SemanticType::Humidity,
        "pressure" => SemanticType::Pressure,
        "light" => SemanticType::Light,
        "motion" => SemanticType::Motion,
        "switch" => SemanticType::Switch,
        "dimmer" => SemanticType::Dimmer,
        "color" => SemanticType::Color,
        "power" => SemanticType::Power,
        "energy" => SemanticType::Energy,
        "co2" => SemanticType::Co2,
        "pm25" => SemanticType::Pm25,
        "voc" => SemanticType::Voc,
        "speed" => SemanticType::Speed,
        "flow" => SemanticType::Flow,
        "level" => SemanticType::Level,
        "status" => SemanticType::Status,
        "error" => SemanticType::Error,
        "alarm" => SemanticType::Alarm,
        "battery" => SemanticType::Battery,
        "rssi" => SemanticType::Rssi,
        _ => SemanticType::Unknown,
    }
}

/// Build a single batched `/v1/systemone` request classifying up to
/// [`MAX_DISCOVERY_BATCH_FIELDS`] unknown fields in one forward pass.
pub fn build_discovery_decision_request(
    device_id: &str,
    fields: &[UnknownFieldInput],
    sample_preview: &serde_json::Value,
    timeout_ms: u64,
) -> DecisionRequest {
    let criteria = semantic_type_criteria();
    let mut questions = IndexMap::new();
    let mut field_state = serde_json::Map::new();

    for (idx, field) in fields.iter().take(MAX_DISCOVERY_BATCH_FIELDS).enumerate() {
        let q_key = format!("f{idx}");
        let info = serde_json::json!({
            "field_name": clip_chars(&field.field_name, 64),
            "path": clip_chars(&field.path, 128),
            "data_type": clip_chars(&field.data_type, 24),
            "samples": clip_chars(&field.samples_preview, 120),
            "range": field.range_hint.as_deref().map(|r| clip_chars(r, 80)),
        });
        field_state.insert(q_key.clone(), info);
        questions.insert(
            q_key,
            DecisionQuestion::Choice {
                instructions: format!(
                    "Classify the IoT telemetry semantic type of field '{}' (path '{}', type '{}', samples: {}). Choose 'unknown' for IDs, UUIDs, sequence counters, hashes, firmware versions, MAC/IP addresses, or free-form notes.",
                    clip_chars(&field.field_name, 48),
                    clip_chars(&field.path, 96),
                    clip_chars(&field.data_type, 20),
                    clip_chars(&field.samples_preview, 80),
                ),
                criteria: criteria.clone(),
                multiple: false,
            },
        );
    }

    let preview_str = clip_chars(&sample_preview.to_string(), 600);
    DecisionRequest {
        model: None,
        state: serde_json::json!({
            "device_id": clip_chars(device_id, 64),
            "sample_preview": preview_str,
            "fields": field_state,
        }),
        questions,
        images: Vec::new(),
        temperature: None,
        score_readout: None,
        abstain_below: None,
        set_size: None,
        timeout_ms: Some(timeout_ms),
        meta: DecisionRequestMeta::p2("device_discovery"),
    }
}

pub fn parse_discovery_decision_response(
    resp: &DecisionResponse,
    fields: &[UnknownFieldInput],
    threshold: f32,
) -> HashMap<String, FieldSemantic> {
    let mut out = HashMap::new();
    for (idx, field) in fields.iter().take(MAX_DISCOVERY_BATCH_FIELDS).enumerate() {
        let q_key = format!("f{idx}");
        let Some(DecisionAnswer::Choice {
            choice,
            probabilities,
            confidence,
            ..
        }) = resp.answers.get(&q_key)
        else {
            continue;
        };
        let label = choice.trim().to_ascii_lowercase();
        let sem_type = parse_semantic_type_label(&label);
        let prob = probabilities
            .get(choice.trim())
            .or_else(|| probabilities.get(&label))
            .copied()
            .filter(|v| v.is_finite())
            .or_else(|| confidence.filter(|v| v.is_finite()))
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        if sem_type == SemanticType::Unknown || !prob.is_finite() || prob < threshold {
            continue;
        }
        let clean_model = neomind_core::decision::sanitize_decision_model_name(&resp.model, None);
        let standard_name: String = field
            .field_name
            .to_lowercase()
            .replace([' ', '-', '_'], "_")
            .trim_matches('_')
            .to_string();
        let sem = FieldSemantic::new(sem_type.clone(), standard_name, field.field_name.clone())
            .with_confidence(prob)
            .with_unit(sem_type.default_unit().map(str::to_string))
            .with_reasoning(format!(
                "System One ({clean_model}) semantic classification (type={label}, p={prob:.2})"
            ))
            .with_source_field(field.field_name.clone())
            .with_source(InferenceSource::AI);
        out.insert(field.path.clone(), sem);
    }
    out
}

/// Classify heuristic-`Unknown` fields using an explicit [`DecisionRuntime`].
/// Always fails open (returns empty map) on disabled mode, unsupported model,
/// timeout, or runtime errors.
pub async fn classify_unknown_fields_with_runtime(
    device_id: &str,
    fields: &[UnknownFieldInput],
    sample_preview: &serde_json::Value,
    runtime: Option<Arc<dyn DecisionRuntime>>,
    cfg: &DiscoverySysOneConfig,
) -> HashMap<String, FieldSemantic> {
    classify_unknown_fields_inner(device_id, fields, sample_preview, runtime, cfg)
        .await
        .0
}

async fn classify_unknown_fields_inner(
    device_id: &str,
    fields: &[UnknownFieldInput],
    sample_preview: &serde_json::Value,
    runtime: Option<Arc<dyn DecisionRuntime>>,
    cfg: &DiscoverySysOneConfig,
) -> (
    HashMap<String, FieldSemantic>,
    bool,
    std::collections::HashSet<String>,
) {
    if fields.is_empty() {
        return (HashMap::new(), false, std::collections::HashSet::new());
    }
    if cfg.mode == DiscoverySysOneMode::Off {
        neomind_core::decision::record_decision_skip("device_discovery", "mode_off");
        return (HashMap::new(), false, std::collections::HashSet::new());
    }
    let Some(rt) = runtime else {
        neomind_core::decision::record_decision_skip("device_discovery", "no_runtime");
        return (HashMap::new(), false, std::collections::HashSet::new());
    };
    if cfg.mode == DiscoverySysOneMode::Auto && !is_d1_capable_runtime(rt.as_ref()) {
        neomind_core::decision::record_decision_skip("device_discovery", "unsupported_model");
        return (HashMap::new(), false, std::collections::HashSet::new());
    }

    let req = build_discovery_decision_request(device_id, fields, sample_preview, cfg.timeout_ms);
    let runtime_model = rt.model_name().to_string();
    let t0 = Instant::now();
    let res = tokio::time::timeout(Duration::from_millis(cfg.timeout_ms), rt.decide(req)).await;
    let latency_ms = t0.elapsed().as_millis() as u64;

    match res {
        Ok(Ok(resp)) => {
            let clean_model = neomind_core::decision::sanitize_decision_model_name(
                &resp.model,
                Some(runtime_model.as_str()),
            );
            let answered_paths: std::collections::HashSet<String> = fields
                .iter()
                .take(MAX_DISCOVERY_BATCH_FIELDS)
                .enumerate()
                .filter(|(idx, f)| {
                    if f.samples_preview.trim().is_empty() {
                        return false;
                    }
                    matches!(
                        resp.answers.get(&format!("f{idx}")),
                        Some(DecisionAnswer::Choice {
                            choice,
                            probabilities,
                            confidence,
                            ..
                        }) if !choice.trim().is_empty()
                            && (probabilities
                                .values()
                                .any(|v| v.is_finite() && (0.0..=1.0).contains(v))
                                || confidence
                                    .is_some_and(|v| v.is_finite() && (0.0..=1.0).contains(&v)))
                    )
                })
                .map(|(_, f)| f.path.clone())
                .collect();
            let classified = parse_discovery_decision_response(&resp, fields, cfg.threshold);
            let applied = cfg.mode != DiscoverySysOneMode::Shadow && !classified.is_empty();
            let action = if cfg.mode == DiscoverySysOneMode::Shadow {
                "shadow"
            } else if classified.is_empty() {
                "kept_unknown"
            } else {
                "classified"
            };
            let max_conf = classified.values().map(|s| s.confidence).reduce(f32::max);
            neomind_core::decision::record_decision(
                "device_discovery",
                &clean_model,
                action,
                applied,
                latency_ms,
                max_conf,
            );
            tracing::info!(
                device_id,
                unknown_in = fields.len().min(MAX_DISCOVERY_BATCH_FIELDS),
                classified = classified.len(),
                threshold = cfg.threshold,
                latency_ms,
                model = %clean_model,
                applied,
                "System One device discovery semantic classification"
            );
            if cfg.mode == DiscoverySysOneMode::Shadow {
                (HashMap::new(), false, std::collections::HashSet::new())
            } else {
                (classified, true, answered_paths)
            }
        }
        Ok(Err(e)) => {
            neomind_core::decision::record_decision_error_unless_bypass(
                "device_discovery",
                &e,
                "runtime_error",
                latency_ms,
            );
            if e.is_gateway_bypass() {
                tracing::debug!(
                    device_id,
                    error = %e,
                    latency_ms,
                    "System One device discovery bypassed by gateway — keeping heuristic Unknown"
                );
            } else {
                tracing::warn!(
                    device_id,
                    error = %e,
                    latency_ms,
                    "System One device discovery failed — keeping heuristic Unknown"
                );
            }
            (HashMap::new(), false, std::collections::HashSet::new())
        }
        Err(_) => {
            neomind_core::decision::record_decision_error(
                "device_discovery",
                "timeout",
                latency_ms,
            );
            tracing::warn!(
                device_id,
                timeout_ms = cfg.timeout_ms,
                latency_ms,
                "System One device discovery timed out — keeping heuristic Unknown"
            );
            (HashMap::new(), false, std::collections::HashSet::new())
        }
    }
}

const DISCOVERY_MEMO_TTL: Duration = Duration::from_secs(120);
const DISCOVERY_MEMO_MAX_ENTRIES: usize = 512;
const DISCOVERY_PACER_MAX_BACKLOG: usize = 64;
const DEFAULT_DISCOVERY_QUEUE_WAIT_MS: u64 = 15_000;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DiscoveryMemoKey {
    model: String,
    device_id: String,
    path: String,
    data_type: String,
    threshold_millis: u16,
}

/// Bounded per-(model, device_id, path, data_type, threshold) schema classification
/// cache so follow-up MQTT frames skip re-classifying already evaluated fields.
pub struct DiscoverySchemaMemo {
    ttl: Duration,
    negative_ttl: Duration,
    max_entries: usize,
    entries: std::sync::Mutex<IndexMap<DiscoveryMemoKey, (Option<FieldSemantic>, Instant)>>,
}

impl Default for DiscoverySchemaMemo {
    fn default() -> Self {
        Self::new(DISCOVERY_MEMO_TTL, DISCOVERY_MEMO_MAX_ENTRIES)
    }
}

impl DiscoverySchemaMemo {
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            negative_ttl: ttl.min(Duration::from_secs(15)),
            max_entries: max_entries.max(1),
            entries: std::sync::Mutex::new(IndexMap::new()),
        }
    }

    fn entry_ttl(&self, cached: &Option<FieldSemantic>) -> Duration {
        if cached.is_some() {
            self.ttl
        } else {
            self.negative_ttl
        }
    }

    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn key(
        model: &str,
        device_id: &str,
        field: &UnknownFieldInput,
        threshold: f32,
    ) -> DiscoveryMemoKey {
        let threshold_millis = if threshold.is_finite() {
            (threshold.clamp(0.0, 1.0) * 1000.0).round() as u16
        } else {
            0
        };
        DiscoveryMemoKey {
            model: model.to_string(),
            device_id: device_id.to_string(),
            path: field.path.clone(),
            data_type: field.data_type.clone(),
            threshold_millis,
        }
    }

    fn partition(
        &self,
        model: &str,
        device_id: &str,
        fields: &[UnknownFieldInput],
        threshold: f32,
    ) -> (HashMap<String, FieldSemantic>, Vec<UnknownFieldInput>) {
        let mut hits = HashMap::new();
        let mut uncached = Vec::new();
        let now = Instant::now();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, (cached, ts)| {
            let eff_ttl = if cached.is_some() {
                self.ttl
            } else {
                self.negative_ttl
            };
            now.duration_since(*ts) < eff_ttl
        });
        for field in fields {
            let k = Self::key(model, device_id, field, threshold);
            if let Some((cached, ts)) = guard.get(&k)
                && now.duration_since(*ts) < self.entry_ttl(cached)
            {
                if let Some(sem) = cached {
                    hits.insert(field.path.clone(), sem.clone());
                }
            } else {
                uncached.push(field.clone());
            }
        }
        (hits, uncached)
    }

    fn insert_batch(
        &self,
        model: &str,
        device_id: &str,
        fields: &[UnknownFieldInput],
        threshold: f32,
        classified: &HashMap<String, FieldSemantic>,
        answered_paths: &std::collections::HashSet<String>,
    ) {
        let now = Instant::now();
        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retain(|_, (cached, ts)| now.duration_since(*ts) < self.entry_ttl(cached));
        for field in fields.iter().take(DISCOVERY_MAX_TOTAL_FIELDS) {
            let sem_opt = classified.get(&field.path).cloned();
            // Do not negatively cache fields that had empty samples or missing upstream answers.
            if sem_opt.is_none() && !answered_paths.contains(&field.path) {
                continue;
            }
            let k = Self::key(model, device_id, field, threshold);
            if guard.contains_key(&k) {
                guard.shift_remove(&k);
            } else {
                while guard.len() >= self.max_entries {
                    guard.shift_remove_index(0);
                }
            }
            guard.insert(k, (sem_opt, now));
        }
    }
}

/// Bounded concurrency pacer for background System One device-discovery bursts,
/// with per-device locks to coalesce concurrent cold frames for the same device.
pub struct DiscoveryPacerState {
    sem: Arc<tokio::sync::Semaphore>,
    queued: std::sync::atomic::AtomicUsize,
    max_backlog: usize,
    queue_wait_ms: u64,
    device_locks: dashmap::DashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

impl DiscoveryPacerState {
    pub fn new(concurrency: usize, max_backlog: usize, queue_wait_ms: u64) -> Self {
        Self {
            sem: Arc::new(tokio::sync::Semaphore::new(concurrency.clamp(1, 16))),
            queued: std::sync::atomic::AtomicUsize::new(0),
            max_backlog: max_backlog.max(1),
            queue_wait_ms: queue_wait_ms.clamp(200, 60_000),
            device_locks: dashmap::DashMap::new(),
        }
    }

    fn device_lock(&self, device_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        if self.device_locks.len() > 256 {
            self.device_locks.retain(|_, v| Arc::strong_count(v) > 1);
        }
        let key = clip_chars(device_id, 64);
        self.device_locks
            .entry(key)
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn from_env() -> Self {
        let default_conc = neomind_core::decision::global_gateway_p2_slots().max(1);
        let concurrency = std::env::var("NEOMIND_SYSTEMONE_DISCOVERY_CONCURRENCY")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(default_conc)
            .clamp(1, 16);
        let queue_wait_ms = std::env::var("NEOMIND_SYSTEMONE_DISCOVERY_QUEUE_WAIT_MS")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(DEFAULT_DISCOVERY_QUEUE_WAIT_MS)
            .clamp(200, 60_000);
        Self::new(concurrency, DISCOVERY_PACER_MAX_BACKLOG, queue_wait_ms)
    }
}

struct PacerQueueGuard<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for PacerQueueGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

fn global_discovery_memo() -> &'static DiscoverySchemaMemo {
    static MEMO: std::sync::OnceLock<DiscoverySchemaMemo> = std::sync::OnceLock::new();
    MEMO.get_or_init(DiscoverySchemaMemo::default)
}

/// Clear the process-wide discovery semantic memo cache (wired to `PUT /api/stats/systemone`).
pub fn clear_global_discovery_memo() {
    global_discovery_memo().clear();
}

fn global_discovery_pacer() -> &'static DiscoveryPacerState {
    static PACER: std::sync::OnceLock<DiscoveryPacerState> = std::sync::OnceLock::new();
    PACER.get_or_init(DiscoveryPacerState::from_env)
}

/// Paced, memoized System One discovery classification that coalesces repeat
/// device frames and bounds concurrent pressure on the decision gateway.
pub async fn classify_unknown_fields_paced(
    device_id: &str,
    fields: &[UnknownFieldInput],
    sample_preview: &serde_json::Value,
    runtime: Option<Arc<dyn DecisionRuntime>>,
    cfg: &DiscoverySysOneConfig,
    memo: &DiscoverySchemaMemo,
    pacer: &DiscoveryPacerState,
) -> HashMap<String, FieldSemantic> {
    if fields.is_empty() {
        return HashMap::new();
    }
    if cfg.mode == DiscoverySysOneMode::Off {
        neomind_core::decision::record_decision_skip("device_discovery", "mode_off");
        return HashMap::new();
    }
    let Some(rt) = runtime else {
        neomind_core::decision::record_decision_skip("device_discovery", "no_runtime");
        return HashMap::new();
    };
    if cfg.mode == DiscoverySysOneMode::Auto && !is_d1_capable_runtime(rt.as_ref()) {
        neomind_core::decision::record_decision_skip("device_discovery", "unsupported_model");
        return HashMap::new();
    }

    let model = rt.model_name().to_string();
    let use_memo = cfg.mode != DiscoverySysOneMode::Shadow;
    let (mut out, uncached) = if use_memo {
        memo.partition(&model, device_id, fields, cfg.threshold)
    } else {
        (HashMap::new(), fields.to_vec())
    };
    if uncached.is_empty() {
        neomind_core::decision::record_decision_skip("device_discovery", "schema_memo_hit");
        return out;
    }

    // Coalesce concurrent cold frames per device BEFORE consuming global backlog
    // so a single device burst cannot starve other devices.
    let dev_mutex = pacer.device_lock(device_id);
    let _dev_guard =
        match tokio::time::timeout(Duration::from_millis(pacer.queue_wait_ms), dev_mutex.lock())
            .await
        {
            Ok(g) => g,
            Err(_) => {
                neomind_core::decision::record_decision_skip(
                    "device_discovery",
                    "discovery_queue_timeout",
                );
                return out;
            }
        };

    // Re-check memo after acquiring per-device lock (before taking backlog or pacer permit).
    let still_uncached = if use_memo {
        let (recheck_hits, rem) = memo.partition(&model, device_id, &uncached, cfg.threshold);
        out.extend(recheck_hits);
        rem
    } else {
        uncached
    };
    if still_uncached.is_empty() {
        neomind_core::decision::record_decision_skip("device_discovery", "schema_memo_coalesced");
        return out;
    }

    let prev_q = pacer
        .queued
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let _q_guard = PacerQueueGuard(&pacer.queued);
    if prev_q >= pacer.max_backlog {
        neomind_core::decision::record_decision_skip("device_discovery", "discovery_backlog_full");
        return out;
    }

    let _permit = match tokio::time::timeout(
        Duration::from_millis(pacer.queue_wait_ms),
        pacer.sem.clone().acquire_owned(),
    )
    .await
    {
        Ok(Ok(p)) => p,
        _ => {
            neomind_core::decision::record_decision_skip(
                "device_discovery",
                "discovery_queue_timeout",
            );
            return out;
        }
    };

    // Chunk unknown fields into 8-field batches (up to 32 fields total) so large
    // PLC/Modbus devices aren't truncated at 16 or pushed past the 5s timeout.
    const DISCOVERY_CHUNK_FIELDS: usize = 8;
    let mut rescued = HashMap::new();
    let mut answered_paths = std::collections::HashSet::new();
    for chunk in still_uncached
        .iter()
        .take(DISCOVERY_MAX_TOTAL_FIELDS)
        .cloned()
        .collect::<Vec<_>>()
        .chunks(DISCOVERY_CHUNK_FIELDS)
    {
        let (chunk_rescued, clean_200, chunk_answered) =
            classify_unknown_fields_inner(device_id, chunk, sample_preview, Some(rt.clone()), cfg)
                .await;
        rescued.extend(chunk_rescued);
        answered_paths.extend(chunk_answered);
        if !clean_200 {
            break;
        }
    }
    if !rescued.is_empty() || !answered_paths.is_empty() {
        memo.insert_batch(
            &model,
            device_id,
            &still_uncached,
            cfg.threshold,
            &rescued,
            &answered_paths,
        );
    }
    out.extend(rescued);
    out
}

/// Host entrypoint using [`neomind_agent::llm_backends::resolve_shared_decision_runtime`]
/// with bounded pacing and schema memoization.
pub async fn classify_unknown_fields_with_sysone(
    device_id: &str,
    fields: &[UnknownFieldInput],
    sample_preview: &serde_json::Value,
    cfg: &DiscoverySysOneConfig,
) -> HashMap<String, FieldSemantic> {
    let rt = neomind_agent::llm_backends::resolve_shared_decision_runtime();
    classify_unknown_fields_paced(
        device_id,
        fields,
        sample_preview,
        rt,
        cfg,
        global_discovery_memo(),
        global_discovery_pacer(),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use neomind_core::decision::{
        DecisionCapabilities, DecisionError, infer_decision_primitives_for_model,
    };

    struct MockDiscoveryRt {
        answers: IndexMap<String, DecisionAnswer>,
        delay_ms: u64,
        model: String,
    }

    #[async_trait]
    impl DecisionRuntime for MockDiscoveryRt {
        async fn decide(&self, _req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            Ok(DecisionResponse {
                id: None,
                model: self.model.clone(),
                answers: self.answers.clone(),
                usage: None,
                latency_ms: self.delay_ms,
            })
        }
        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities {
                decision_only: true,
                supports_vision: false,
                max_ctx: Some(8192),
                primitives: infer_decision_primitives_for_model(&self.model),
            }
        }
        fn model_name(&self) -> &str {
            &self.model
        }
    }

    fn choice_ans(label: &str, prob: f32) -> DecisionAnswer {
        let mut probabilities = IndexMap::new();
        probabilities.insert(label.to_string(), prob);
        DecisionAnswer::Choice {
            choice: label.to_string(),
            choices: None,
            probabilities,
            confidence: Some(prob),
        }
    }

    fn sample_fields() -> Vec<UnknownFieldInput> {
        vec![
            UnknownFieldInput {
                field_name: "rh".into(),
                path: "rh".into(),
                data_type: "float".into(),
                samples_preview: "[58.2, 60.1]".into(),
                range_hint: Some("58.2..60.1".into()),
            },
            UnknownFieldInput {
                field_name: "vb".into(),
                path: "vb".into(),
                data_type: "float".into(),
                samples_preview: "[3.82, 3.79]".into(),
                range_hint: Some("3.79..3.82".into()),
            },
            UnknownFieldInput {
                field_name: "fw_hash".into(),
                path: "fw_hash".into(),
                data_type: "string".into(),
                samples_preview: "[\"a1b2c3d4\"]".into(),
                range_hint: None,
            },
            UnknownFieldInput {
                field_name: "室内CO2浓度".into(),
                path: "室内CO2浓度".into(),
                data_type: "integer".into(),
                samples_preview: "[620, 655]".into(),
                range_hint: Some("620..655".into()),
            },
        ]
    }

    #[tokio::test]
    async fn batched_classification_rescues_abbreviations_and_cjk_while_keeping_unknown() {
        let mut answers = IndexMap::new();
        answers.insert("f0".into(), choice_ans("humidity", 0.91));
        answers.insert("f1".into(), choice_ans("battery", 0.42)); // below 0.55 threshold
        answers.insert("f2".into(), choice_ans("unknown", 0.96));
        answers.insert("f3".into(), choice_ans("co2", 0.89));

        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDiscoveryRt {
            answers,
            delay_ms: 0,
            model: "d1-2b".into(),
        });
        let res = classify_unknown_fields_with_runtime(
            "env-node-01",
            &sample_fields(),
            &serde_json::json!({"rh": 58.2, "vb": 3.82, "fw_hash": "a1b2c3d4", "室内CO2浓度": 620}),
            Some(rt),
            &DiscoverySysOneConfig::default(),
        )
        .await;

        assert_eq!(res.len(), 2);
        assert_eq!(res["rh"].semantic_type, SemanticType::Humidity);
        assert_eq!(res["rh"].recommended_unit.as_deref(), Some("%"));
        assert_eq!(res["室内CO2浓度"].semantic_type, SemanticType::Co2);
        assert_eq!(res["室内CO2浓度"].recommended_unit.as_deref(), Some("ppm"));
        assert!(!res.contains_key("vb"), "low confidence must be rejected");
        assert!(
            !res.contains_key("fw_hash"),
            "explicit unknown must stay unknown"
        );
    }

    #[tokio::test]
    async fn shadow_mode_and_timeout_fail_open_cleanly() {
        let mut answers = IndexMap::new();
        answers.insert("f0".into(), choice_ans("humidity", 0.95));
        let rt_fast: Arc<dyn DecisionRuntime> = Arc::new(MockDiscoveryRt {
            answers: answers.clone(),
            delay_ms: 0,
            model: "d1-2b".into(),
        });
        let shadow_cfg = DiscoverySysOneConfig {
            mode: DiscoverySysOneMode::Shadow,
            threshold: 0.55,
            timeout_ms: 1000,
        };
        let shadow_res = classify_unknown_fields_with_runtime(
            "d1",
            &sample_fields()[..1],
            &serde_json::json!({}),
            Some(rt_fast),
            &shadow_cfg,
        )
        .await;
        assert!(shadow_res.is_empty(), "shadow mode must not mutate results");

        let rt_slow: Arc<dyn DecisionRuntime> = Arc::new(MockDiscoveryRt {
            answers,
            delay_ms: 500,
            model: "d1-2b".into(),
        });
        let timeout_cfg = DiscoverySysOneConfig {
            mode: DiscoverySysOneMode::Active,
            threshold: 0.55,
            timeout_ms: 50,
        };
        let timeout_res = classify_unknown_fields_with_runtime(
            "d1",
            &sample_fields()[..1],
            &serde_json::json!({}),
            Some(rt_slow),
            &timeout_cfg,
        )
        .await;
        assert!(timeout_res.is_empty(), "timeout must fail open cleanly");
    }

    #[test]
    fn builds_valid_cjk_clipped_request() {
        let mut fields = sample_fields();
        fields[3].field_name = "这是一个非常非常长的中文传感器名称测试截断边界".repeat(4);
        let req = build_discovery_decision_request(
            "设备-冷库-01",
            &fields,
            &serde_json::json!({"说明": "测试多字节安全截断"}),
            3000,
        );
        assert_eq!(req.questions.len(), 4);
        assert!(neomind_core::decision::validate_decision_request(&req).is_ok());
    }

    #[tokio::test]
    async fn paced_discovery_bounds_burst_concurrency_and_memoizes_repeat_fields() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct TrackingDiscoveryRt {
            in_flight: Arc<AtomicUsize>,
            max_in_flight: Arc<AtomicUsize>,
            calls: Arc<AtomicUsize>,
            last_q_count: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl DecisionRuntime for TrackingDiscoveryRt {
            async fn decide(
                &self,
                req: DecisionRequest,
            ) -> Result<DecisionResponse, DecisionError> {
                let cur = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_in_flight.fetch_max(cur, Ordering::SeqCst);
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.last_q_count
                    .store(req.questions.len(), Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(25)).await;
                let mut answers = IndexMap::new();
                for k in req.questions.keys() {
                    answers.insert(k.clone(), choice_ans("humidity", 0.90));
                }
                self.in_flight.fetch_sub(1, Ordering::SeqCst);
                Ok(DecisionResponse {
                    id: None,
                    model: "d1-2b".into(),
                    answers,
                    usage: None,
                    latency_ms: 25,
                })
            }

            fn capabilities(&self) -> DecisionCapabilities {
                DecisionCapabilities {
                    decision_only: true,
                    supports_vision: false,
                    max_ctx: Some(8192),
                    primitives: infer_decision_primitives_for_model("d1-2b"),
                }
            }

            fn model_name(&self) -> &str {
                "d1-2b"
            }
        }

        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let calls = Arc::new(AtomicUsize::new(0));
        let last_q_count = Arc::new(AtomicUsize::new(0));
        let rt: Arc<dyn DecisionRuntime> = Arc::new(TrackingDiscoveryRt {
            in_flight,
            max_in_flight: max_in_flight.clone(),
            calls: calls.clone(),
            last_q_count: last_q_count.clone(),
        });
        let memo = Arc::new(DiscoverySchemaMemo::new(Duration::from_secs(60), 128));
        let pacer = Arc::new(DiscoveryPacerState::new(2, 64, 5_000));
        let cfg = DiscoverySysOneConfig::default();

        // 20 simultaneous distinct devices with 25ms runtime -> max in-flight <= 2, 20/20 succeed.
        let mut set = tokio::task::JoinSet::new();
        for i in 0..20 {
            let rt_c = rt.clone();
            let memo_c = memo.clone();
            let pacer_c = pacer.clone();
            let cfg_c = cfg.clone();
            set.spawn(async move {
                classify_unknown_fields_paced(
                    &format!("burst-dev-{i:02}"),
                    &sample_fields()[..1],
                    &serde_json::json!({"rh": 60.0}),
                    Some(rt_c),
                    &cfg_c,
                    &memo_c,
                    &pacer_c,
                )
                .await
            });
        }
        let mut ok_cnt = 0usize;
        while let Some(joined) = set.join_next().await {
            let map = joined.unwrap();
            if map
                .get("rh")
                .is_some_and(|s| s.semantic_type == SemanticType::Humidity)
            {
                ok_cnt += 1;
            }
        }
        assert_eq!(ok_cnt, 20);
        assert!(
            max_in_flight.load(Ordering::SeqCst) <= 2,
            "pacer must bound concurrency <= 2, saw {}",
            max_in_flight.load(Ordering::SeqCst)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 20);

        // Repeat sample #2/#3 for the same device -> 0 extra calls!
        let repeat = classify_unknown_fields_paced(
            "burst-dev-00",
            &sample_fields()[..1],
            &serde_json::json!({"rh": 61.5}),
            Some(rt.clone()),
            &cfg,
            &memo,
            &pacer,
        )
        .await;
        assert_eq!(repeat["rh"].semantic_type, SemanticType::Humidity);
        assert_eq!(calls.load(Ordering::SeqCst), 20);

        // Sample #3 adds 1 new optional field -> only the 1 delta field is queried!
        let mut with_delta = sample_fields()[..1].to_vec();
        with_delta.push(sample_fields()[3].clone());
        let delta_res = classify_unknown_fields_paced(
            "burst-dev-00",
            &with_delta,
            &serde_json::json!({"rh": 61.5, "室内CO2浓度": 680}),
            Some(rt),
            &cfg,
            &memo,
            &pacer,
        )
        .await;
        assert_eq!(delta_res.len(), 2);
        assert_eq!(calls.load(Ordering::SeqCst), 21);
        assert_eq!(last_q_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn discovery_memo_negative_caches_unknown_fields() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct UnknownRt {
            calls: Arc<AtomicUsize>,
        }

        #[async_trait]
        impl DecisionRuntime for UnknownRt {
            async fn decide(
                &self,
                req: DecisionRequest,
            ) -> Result<DecisionResponse, DecisionError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                let mut answers = IndexMap::new();
                for k in req.questions.keys() {
                    answers.insert(k.clone(), choice_ans("unknown", 0.92));
                }
                Ok(DecisionResponse {
                    id: None,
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
                    max_ctx: Some(8192),
                    primitives: infer_decision_primitives_for_model("d1-2b"),
                }
            }

            fn model_name(&self) -> &str {
                "d1-2b"
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let rt: Arc<dyn DecisionRuntime> = Arc::new(UnknownRt {
            calls: calls.clone(),
        });
        let memo = Arc::new(DiscoverySchemaMemo::new(Duration::from_secs(60), 128));
        let pacer = Arc::new(DiscoveryPacerState::new(2, 64, 5_000));
        let cfg = DiscoverySysOneConfig::default();
        let unknown_field = vec![UnknownFieldInput {
            field_name: "seq_uuid".into(),
            path: "seq_uuid".into(),
            data_type: "string".into(),
            samples_preview: "a1b2c3d4".into(),
            range_hint: None,
        }];

        let first = classify_unknown_fields_paced(
            "dev-neg-cache",
            &unknown_field,
            &serde_json::json!({"seq_uuid": "a1b2c3d4"}),
            Some(rt.clone()),
            &cfg,
            &memo,
            &pacer,
        )
        .await;
        assert!(first.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Second frame with the same unknown field must hit the negative cache (0 extra calls).
        let second = classify_unknown_fields_paced(
            "dev-neg-cache",
            &unknown_field,
            &serde_json::json!({"seq_uuid": "e5f6g7h8"}),
            Some(rt),
            &cfg,
            &memo,
            &pacer,
        )
        .await;
        assert!(second.is_empty());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "unknown field must be negative-cached without re-calling System One"
        );
    }

    #[test]
    fn discovery_memo_key_does_not_collide_on_long_prefixes() {
        let prefix = "sensors.building_a.floor_3.cold_room_east.rack_12.".repeat(4);
        let f1 = UnknownFieldInput {
            field_name: "temp_a".into(),
            path: format!("{prefix}temp_a"),
            data_type: "float".into(),
            samples_preview: "4.2".into(),
            range_hint: None,
        };
        let f2 = UnknownFieldInput {
            field_name: "temp_b".into(),
            path: format!("{prefix}temp_b"),
            data_type: "float".into(),
            samples_preview: "4.5".into(),
            range_hint: None,
        };
        let k1 = DiscoverySchemaMemo::key("d1-2b", "dev-1", &f1, 0.55);
        let k2 = DiscoverySchemaMemo::key("d1-2b", "dev-1", &f2, 0.55);
        assert_ne!(k1, k2);
    }

    #[test]
    fn discovery_memo_caches_all_32_unknown_fields_beyond_16() {
        let memo = DiscoverySchemaMemo::new(Duration::from_secs(120), 512);
        let fields: Vec<UnknownFieldInput> = (0..24)
            .map(|idx| UnknownFieldInput {
                field_name: format!("plc_reg_{idx}"),
                path: format!("regs.plc_reg_{idx}"),
                data_type: "float".into(),
                samples_preview: format!("{idx}.5"),
                range_hint: None,
            })
            .collect();
        let mut classified = HashMap::new();
        let mut answered = std::collections::HashSet::new();
        for f in &fields {
            answered.insert(f.path.clone());
            classified.insert(
                f.path.clone(),
                FieldSemantic::new(
                    SemanticType::Temperature,
                    f.field_name.clone(),
                    f.field_name.clone(),
                )
                .with_confidence(0.9)
                .with_source(InferenceSource::AI),
            );
        }
        memo.insert_batch("d1-2b", "plc-1", &fields, 0.55, &classified, &answered);
        let (hits, misses) = memo.partition("d1-2b", "plc-1", &fields, 0.55);
        assert_eq!(
            hits.len(),
            24,
            "all 24 fields (17..24 included) must be cached"
        );
        assert!(misses.is_empty());
    }
}

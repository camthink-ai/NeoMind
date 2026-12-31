//! Structured System One (`/v1/systemone`) decision runtime abstractions.
//!
//! Unlike generative chat backends, decision models evaluate a shared `state`
//! (plus optional images) against a map of typed questions (`noul`, `choice`,
//! `score`) in a single forward pass and return calibrated probabilities.

pub mod gateway;
pub mod telemetry;
pub use gateway::{
    CANONICAL_SYSONE_PILLARS, CircuitState, DecisionGateway, DecisionPriority, GatewayConfig,
    GatewayStatsSnapshot, PillarRuntimeOverride, PolicyRegistryPatch, PolicyRegistrySnapshot,
    apply_global_policy_patch, calibrated_threshold_for_model, calibration_profile_for_model,
    classify_decision_request, clear_global_gateway_cache, clear_instance_shared_gateways,
    effective_pillar_mode, effective_pillar_threshold, effective_pillar_timeout_ms,
    ensure_shared_gateway_registered, global_gateway_p2_slots, global_gateway_stats,
    has_explicit_pillar_threshold, is_decision_runtime_detached, is_systemone_globally_enabled,
    pillar_policy_override, promote_shared_gateway_by_prefix, record_fused_request,
    remove_shared_gateways_for_instance, reset_global_circuit_breaker, restore_global_policy,
    restore_global_policy_from_storage, restore_global_policy_with_env_override,
    snapshot_global_policy, validate_policy_patch, wrap_with_shared_gateway,
    wrap_with_shared_gateway_arc, wrap_with_shared_gateway_role,
};
pub use indexmap::IndexMap;
pub use telemetry::{
    DecisionPillarStats, DecisionTelemetrySnapshot, DecisionTraceEntry, record_decision,
    record_decision_error, record_decision_error_unless_bypass, record_decision_skip,
    snapshot_decision_telemetry,
};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum probability error when converting binary `noul` to certainty.
const MIN_CERTAINTY: f32 = 0.0;
const MAX_CERTAINTY: f32 = 1.0;

/// Safety caps for `/v1/systemone` request validation.
pub const MAX_DECISION_QUESTIONS: usize = 32;
pub const MAX_DECISION_IMAGES: usize = 4;
pub const MAX_DECISION_CRITERIA: usize = 64;
/// Max decoded image size (4 MiB -> ~5.6 MB base64).
pub const MAX_DECISION_IMAGE_DECODED_BYTES: usize = 4 * 1024 * 1024;
const MAX_DECISION_IMAGE_B64_BYTES: usize = (MAX_DECISION_IMAGE_DECODED_BYTES / 3 + 1) * 4;

/// Core System One primitives supported by all `/v1/systemone` engines.
pub const CORE_DECISION_PRIMITIVES: &[&str] = &["noul", "choice", "score"];

/// Extended System One primitives supported by LiquidAI `d1-2B` / `LFM3-d1` models.
pub const D1_DECISION_PRIMITIVES: &[&str] = &["noul", "choice", "score", "number", "box", "boxes"];

fn is_false(v: &bool) -> bool {
    !*v
}

/// Infer the supported `/v1/systemone` primitive list from a model ID, alias, or name.
///
/// LiquidAI `d1-2B` (`lfm3-d1`) models expose `number`, `box`, `boxes` (and
/// `choice` with `multiple: true`) in addition to the core 3 primitives.
pub fn infer_decision_primitives_for_model(model: &str) -> Vec<String> {
    let lower = model.trim().to_ascii_lowercase();
    let is_d1 = lower.contains("d1-2b")
        || lower.contains("d1_2b")
        || lower.contains("lfm3-d1")
        || lower.contains("lfm3_d1");
    let src = if is_d1 {
        D1_DECISION_PRIMITIVES
    } else {
        CORE_DECISION_PRIMITIVES
    };
    src.iter().map(|s| (*s).to_string()).collect()
}

/// Shared rollout mode for all System One decision pillars.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DecisionPillarMode {
    Off,
    Shadow,
    Active,
    #[default]
    Auto,
}

impl DecisionPillarMode {
    /// Strict parser that returns `None` for unrecognized mode strings.
    pub fn parse_strict(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "off" | "0" | "false" | "disabled" => Some(Self::Off),
            "shadow" => Some(Self::Shadow),
            "active" | "on" | "1" | "true" => Some(Self::Active),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn parse(raw: &str) -> Self {
        Self::parse_strict(raw).unwrap_or(Self::Auto)
    }

    pub fn from_env(pillar: &str, env_var: &str) -> Self {
        Self::from_env_with_default(pillar, env_var, Self::Auto)
    }

    pub fn from_env_with_default(pillar: &str, env_var: &str, default_mode: Self) -> Self {
        let env_raw = std::env::var(env_var).unwrap_or_else(|_| default_mode.as_str().to_string());
        Self::parse(&effective_pillar_mode(pillar, &env_raw))
    }

    pub const fn is_enforcing(self) -> bool {
        matches!(self, Self::Active | Self::Auto)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Shadow => "shadow",
            Self::Active => "active",
            Self::Auto => "auto",
        }
    }
}

/// True when `model_name` identifies a `d1-2b` / `lfm3-d1`-class System One model
/// exposing extended primitives beyond the core 3.
pub fn is_d1_capable_model(model_name: &str) -> bool {
    infer_decision_primitives_for_model(model_name).len() > CORE_DECISION_PRIMITIVES.len()
}

/// True when a runtime advertises or infers extended `d1` System One primitives.
pub fn is_d1_capable_runtime(rt: &dyn DecisionRuntime) -> bool {
    rt.capabilities().primitives.len() > CORE_DECISION_PRIMITIVES.len()
        || is_d1_capable_model(rt.model_name())
}

/// Trim surrounding whitespace and keep at most `max_chars` Unicode scalar values.
pub fn clip_chars(s: &str, max_chars: usize) -> String {
    s.trim().chars().take(max_chars).collect()
}

/// Keep at most `max_chars` Unicode scalar values, appending `'…'` when truncated.
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Normalized bounding box coordinates returned by `box` / `boxes` questions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DecisionBoundingBox {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
}

/// One detected instance inside a `boxes` answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionBoxDetection {
    #[serde(rename = "box")]
    pub bbox: DecisionBoundingBox,
    pub found: f32,
    pub confidence: f32,
}

/// One typed question inside a `/v1/systemone` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionQuestion {
    /// Binary yes/no probability question (`noul` = P(yes) in `0.0..=1.0`).
    Noul {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<IndexMap<String, String>>,
    },
    /// Categorical selection among named options (insertion order preserved).
    /// Set `multiple: true` on `d1-2B` / `lfm3-d1` for multi-label selection.
    Choice {
        instructions: String,
        criteria: IndexMap<String, String>,
        #[serde(default, skip_serializing_if = "is_false")]
        multiple: bool,
    },
    /// Ordinal rating over ordered rubric levels (lowest first).
    Score {
        instructions: String,
        criteria: Vec<String>,
    },
    /// Calibrated numeric estimate over `[low, high]` (`d1-2B` / `lfm3-d1`).
    Number {
        instructions: String,
        range: [f64; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
    },
    /// Single-object localization returning a bounding box or `null` (`d1-2B` / `lfm3-d1`).
    Box { instructions: String },
    /// Multi-object localization returning up to `max` bounding boxes (`d1-2B` / `lfm3-d1`).
    Boxes {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },
}

/// Image attachment sent via the top-level `files` field as a data URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionImage {
    /// Raw base64 payload (no `data:...;base64,` prefix).
    pub data: String,
    /// MIME type such as `image/jpeg` or `image/png`.
    pub mime_type: String,
}

fn is_allowed_image_mime(mime: &str) -> bool {
    matches!(
        mime.trim().to_ascii_lowercase().as_str(),
        "image/jpeg" | "image/jpg" | "image/png" | "image/webp" | "image/gif"
    )
}

/// Pure-stdlib RFC 4648 base64 payload validation + normalization (strips ASCII whitespace
/// and enforces the max decoded image cap).
fn sanitize_base64_payload(raw: &str) -> Option<String> {
    let cleaned: Vec<u8> = raw.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if cleaned.len() < 4
        || !cleaned.len().is_multiple_of(4)
        || cleaned.len() > MAX_DECISION_IMAGE_B64_BYTES
    {
        return None;
    }
    let pad_count = cleaned.iter().rev().take_while(|&&b| b == b'=').count();
    if pad_count > 2 {
        return None;
    }
    if !cleaned[..cleaned.len() - pad_count]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
    {
        return None;
    }
    String::from_utf8(cleaned).ok()
}

impl DecisionImage {
    /// Format as an RFC 2397 data URL expected by `/v1/systemone`.
    pub fn to_data_url(&self) -> String {
        if self.data.starts_with("data:") {
            self.data.clone()
        } else {
            format!("data:{};base64,{}", self.mime_type, self.data)
        }
    }

    /// Parse an RFC 2397 `data:image/<subtype>;base64,<payload>` URL into a `DecisionImage`.
    pub fn from_data_url(url: &str) -> Option<Self> {
        let rest = url.trim().strip_prefix("data:")?;
        let (meta, data) = rest.split_once(',')?;
        let meta_trimmed = meta.trim();
        let meta_lower = meta_trimmed.to_ascii_lowercase();
        if !meta_lower.ends_with(";base64") {
            return None;
        }
        let mime_type = meta_trimmed[..meta_trimmed.len() - ";base64".len()]
            .trim()
            .to_ascii_lowercase();
        if !is_allowed_image_mime(&mime_type) {
            return None;
        }
        let cleaned = sanitize_base64_payload(data)?;
        Some(Self {
            data: cleaned,
            mime_type,
        })
    }
}

/// Canonical image input accepted by `/api/llm/decision` and `llm_decision`:
/// either an RFC 2397 `data:` URL string (upstream `/v1/systemone` `files` shape)
/// or an explicit `{ data, mime_type }` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DecisionImageInput {
    /// RFC 2397 data URL (`data:image/...;base64,...`).
    Url(String),
    /// Explicit `{ data, mime_type }` object.
    Object(DecisionImage),
}

impl From<String> for DecisionImageInput {
    fn from(url: String) -> Self {
        Self::Url(url)
    }
}

impl From<DecisionImage> for DecisionImageInput {
    fn from(img: DecisionImage) -> Self {
        Self::Object(img)
    }
}

impl DecisionImageInput {
    /// Validate and normalize into a `DecisionImage` (rejects remote/local URLs
    /// so public REST callers cannot trigger SSRF or local file reads).
    pub fn into_decision_image(self) -> Result<DecisionImage, String> {
        match self {
            Self::Url(url) => DecisionImage::from_data_url(&url).ok_or_else(|| {
                "image URL must be a valid RFC 2397 data:image/<jpeg|png|webp|gif>;base64,... URL (<= 4 MiB)"
                    .to_string()
            }),
            Self::Object(img) => {
                if img.data.trim().starts_with("data:") {
                    return DecisionImage::from_data_url(&img.data).ok_or_else(|| {
                        "image data URL must be a valid data:image/<jpeg|png|webp|gif>;base64,... URL (<= 4 MiB)"
                            .to_string()
                    });
                }
                let mime_type = img.mime_type.trim().to_ascii_lowercase();
                if !is_allowed_image_mime(&mime_type) {
                    return Err(
                        "image mime_type must be one of: image/jpeg, image/png, image/webp, image/gif"
                            .to_string(),
                    );
                }
                let cleaned = sanitize_base64_payload(&img.data).ok_or_else(|| {
                    "image data must be valid RFC 4648 base64 (<= 4 MiB decoded)".to_string()
                })?;
                Ok(DecisionImage {
                    data: cleaned,
                    mime_type,
                })
            }
        }
    }
}

/// Non-serialized routing metadata attached by callers to a [`DecisionRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecisionRequestMeta {
    pub pillar: &'static str,
    pub priority: DecisionPriority,
    pub cacheable: bool,
}

impl DecisionRequestMeta {
    pub const fn new(pillar: &'static str, priority: DecisionPriority, cacheable: bool) -> Self {
        Self {
            pillar,
            priority,
            cacheable,
        }
    }

    pub const fn generic() -> Self {
        Self::new("generic", DecisionPriority::P1Interactive, true)
    }

    pub const fn p0(pillar: &'static str, cacheable: bool) -> Self {
        Self::new(pillar, DecisionPriority::P0Safety, cacheable)
    }

    pub const fn p1(pillar: &'static str) -> Self {
        Self::new(pillar, DecisionPriority::P1Interactive, true)
    }

    pub const fn p2(pillar: &'static str) -> Self {
        Self::new(pillar, DecisionPriority::P2Background, true)
    }
}

impl Default for DecisionRequestMeta {
    fn default() -> Self {
        Self::generic()
    }
}

/// Request payload for a single batched `/v1/systemone` call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub state: serde_json::Value,
    pub questions: IndexMap<String, DecisionQuestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<DecisionImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Optional score aggregation mode (`"mean"`, `"median"`, `"argmax"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_readout: Option<String>,
    /// Optional abstention threshold share in `(0, 1]` for `choice` with an "I don't know" option.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstain_below: Option<f32>,
    /// Optional packed question set size (`>= 1`) for supported `llama.cpp` models.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_size: Option<u32>,
    /// Optional per-request HTTP timeout override in milliseconds.
    /// When omitted, the runtime's configured default timeout applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    /// Internal routing metadata (pillar, priority lane, cacheability); never serialized.
    #[serde(skip)]
    pub meta: DecisionRequestMeta,
}

impl DecisionRequest {
    /// Attach explicit gateway routing metadata to this request.
    pub fn with_meta(mut self, meta: DecisionRequestMeta) -> Self {
        self.meta = meta;
        self
    }
}

/// Validate a `DecisionRequest` before sending it to a `/v1/systemone` backend.
pub fn validate_decision_request(req: &DecisionRequest) -> Result<(), String> {
    if req.questions.is_empty() {
        return Err("questions must not be empty".to_string());
    }
    if req.questions.len() > MAX_DECISION_QUESTIONS {
        return Err(format!(
            "questions exceeds maximum of {MAX_DECISION_QUESTIONS} items"
        ));
    }
    if req.images.len() > MAX_DECISION_IMAGES {
        return Err(format!(
            "images exceeds maximum of {MAX_DECISION_IMAGES} items"
        ));
    }
    if req.state.is_null() && req.images.is_empty() {
        return Err("state must be provided when no images are attached".to_string());
    }
    if let Some(temp) = req.temperature
        && (!temp.is_finite() || temp <= 0.0 || temp > 10.0)
    {
        return Err("temperature must be a finite number in (0, 10]".to_string());
    }
    if let Some(readout) = req.score_readout.as_deref()
        && !matches!(readout, "mean" | "median" | "argmax")
    {
        return Err(format!(
            "score_readout must be one of: mean, median, argmax (got '{readout}')"
        ));
    }
    if let Some(abstain) = req.abstain_below
        && (!abstain.is_finite() || abstain <= 0.0 || abstain > 1.0)
    {
        return Err("abstain_below must be a finite number in (0, 1]".to_string());
    }
    if let Some(set_size) = req.set_size
        && set_size < 1
    {
        return Err("set_size must be >= 1".to_string());
    }
    for (key, q) in &req.questions {
        match q {
            DecisionQuestion::Choice { criteria, .. } if criteria.is_empty() => {
                return Err(format!("questions.{key}.criteria must not be empty"));
            }
            DecisionQuestion::Choice { criteria, .. } if criteria.len() > MAX_DECISION_CRITERIA => {
                return Err(format!(
                    "questions.{key}.criteria exceeds maximum of {MAX_DECISION_CRITERIA} options"
                ));
            }
            DecisionQuestion::Score { criteria, .. } if criteria.len() < 2 => {
                return Err(format!(
                    "questions.{key}.criteria must contain at least 2 levels"
                ));
            }
            DecisionQuestion::Score { criteria, .. } if criteria.len() > MAX_DECISION_CRITERIA => {
                return Err(format!(
                    "questions.{key}.criteria exceeds maximum of {MAX_DECISION_CRITERIA} levels"
                ));
            }
            DecisionQuestion::Number { range, step, .. } => {
                let [lo, hi] = *range;
                if !lo.is_finite() || !hi.is_finite() || lo >= hi {
                    return Err(format!(
                        "questions.{key}.range must be finite [low, high] with low < high"
                    ));
                }
                if let Some(s) = step
                    && (!s.is_finite() || *s <= 0.0)
                {
                    return Err(format!("questions.{key}.step must be a finite number > 0"));
                }
            }
            DecisionQuestion::Boxes { max: Some(m), .. } if *m < 1 => {
                return Err(format!("questions.{key}.max must be >= 1"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Strongly typed answer returned for one question key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionAnswer {
    /// Binary affirmative probability (`0.0..=1.0`).
    /// Note: upstream `/v1/systemone` omits `confidence` on `noul` responses.
    Noul { noul: f32 },
    /// Selected choice key (single-label) or selected keys (multi-label `multiple: true`)
    /// plus normalized probability distribution.
    Choice {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        choice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choices: Option<Vec<String>>,
        #[serde(default)]
        probabilities: IndexMap<String, f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
    },
    /// Probability-weighted expected level plus distribution and optional legend.
    Score {
        score: f32,
        #[serde(default)]
        probabilities: IndexMap<String, f32>,
        #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
        legend: IndexMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
    },
    /// Estimated numeric value plus optional `[p10, p90]` interval and unit (`d1-2B` / `lfm3-d1`).
    Number {
        number: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
    },
    /// Single-object bounding box localization (`bbox` is `None` when absent).
    Box {
        #[serde(default, rename = "box")]
        bbox: Option<DecisionBoundingBox>,
        #[serde(default)]
        found: f32,
        #[serde(default)]
        confidence: f32,
    },
    /// Multi-object bounding box detections.
    Boxes {
        #[serde(default)]
        boxes: Vec<DecisionBoxDetection>,
        #[serde(default)]
        count: usize,
        #[serde(default)]
        at_least: bool,
        #[serde(default)]
        presence: Vec<f32>,
    },
}

impl DecisionAnswer {
    /// Unified certainty in `0.0..=1.0` where `0.0` is maximum uncertainty
    /// (uniform guess) and `1.0` is complete certainty.
    ///
    /// - For `Noul`: `|2p - 1|`, matching 2-class `Choice` normalized confidence
    ///   `(2 * p_max - 1) / (2 - 1)` so thresholds share one scale.
    /// - For single `Choice`/`Score`: uses the wire `confidence` when provided, else
    ///   computes `(n * p_max - 1) / (n - 1)`.
    /// - For multi-label `Choice` (`choices: Some(_)`): `min_i |2*p_i - 1|`.
    /// - For `Number`: uses wire `confidence` when finite, or `1.0` for a collapsed
    ///   zero-width interval `[x, x]`, else `0.0` (fail-closed).
    /// - For `Box`: uses `confidence` when detected, else `|2*found - 1|`.
    /// - For `Boxes`: uses minimum box `confidence` when non-empty, else `|2*p_0 - 1|`
    ///   from `presence[0]`, else `0.0`.
    pub fn certainty(&self) -> f32 {
        match self {
            DecisionAnswer::Noul { noul } => {
                if !noul.is_finite() {
                    return MIN_CERTAINTY;
                }
                (2.0 * noul - 1.0).abs().clamp(MIN_CERTAINTY, MAX_CERTAINTY)
            }
            DecisionAnswer::Choice {
                choices: Some(_),
                probabilities,
                ..
            } => {
                if probabilities.is_empty() {
                    return MIN_CERTAINTY;
                }
                probabilities
                    .values()
                    .copied()
                    .map(|p| {
                        if p.is_finite() {
                            (2.0 * p - 1.0).abs().clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                        } else {
                            MIN_CERTAINTY
                        }
                    })
                    .fold(MAX_CERTAINTY, f32::min)
            }
            DecisionAnswer::Choice {
                probabilities,
                confidence,
                ..
            }
            | DecisionAnswer::Score {
                probabilities,
                confidence,
                ..
            } => {
                if let Some(c) = confidence
                    && c.is_finite()
                {
                    return c.clamp(MIN_CERTAINTY, MAX_CERTAINTY);
                }
                normalized_confidence(probabilities)
            }
            DecisionAnswer::Number {
                number,
                interval,
                confidence,
                ..
            } => {
                if let Some(c) = confidence
                    && c.is_finite()
                {
                    return c.clamp(MIN_CERTAINTY, MAX_CERTAINTY);
                }
                if !number.is_finite() {
                    return MIN_CERTAINTY;
                }
                if let Some([lo, hi]) = interval
                    && lo.is_finite()
                    && hi.is_finite()
                    && *hi >= *lo
                    && (*hi - *lo) == 0.0
                {
                    return MAX_CERTAINTY;
                }
                MIN_CERTAINTY
            }
            DecisionAnswer::Box {
                bbox,
                found,
                confidence,
            } => {
                if bbox.is_some() {
                    if confidence.is_finite() {
                        confidence.clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                    } else {
                        MIN_CERTAINTY
                    }
                } else if found.is_finite() {
                    (2.0 * found - 1.0)
                        .abs()
                        .clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                } else {
                    MIN_CERTAINTY
                }
            }
            DecisionAnswer::Boxes {
                boxes, presence, ..
            } => {
                if !boxes.is_empty() {
                    boxes
                        .iter()
                        .map(|b| {
                            if b.confidence.is_finite() {
                                b.confidence.clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                            } else {
                                MIN_CERTAINTY
                            }
                        })
                        .fold(MAX_CERTAINTY, f32::min)
                } else if let Some(&p0) = presence.first()
                    && p0.is_finite()
                {
                    (2.0 * p0 - 1.0).abs().clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                } else {
                    MIN_CERTAINTY
                }
            }
        }
    }
}

fn normalized_confidence(probabilities: &IndexMap<String, f32>) -> f32 {
    let n = probabilities.len();
    if n == 0 {
        return MIN_CERTAINTY;
    }
    if n == 1 {
        return MAX_CERTAINTY;
    }
    let p_max = probabilities
        .values()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max);
    let nf = n as f32;
    ((nf * p_max - 1.0) / (nf - 1.0)).clamp(MIN_CERTAINTY, MAX_CERTAINTY)
}

/// Token usage reported by `/v1/systemone` (`output_tokens` is always `0`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

/// Normalized response from a `DecisionRuntime`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub model: String,
    pub answers: IndexMap<String, DecisionAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<DecisionUsage>,
    #[serde(default)]
    pub latency_ms: u64,
}

/// Declared capabilities of a `/v1/systemone` decision model.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionCapabilities {
    /// True when `output_modalities` includes `"decisions"` and NOT `"text"`.
    #[serde(default)]
    pub decision_only: bool,
    /// True when the decision model accepts image inputs.
    #[serde(default)]
    pub supports_vision: bool,
    /// Maximum context window reported by the runtime, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ctx: Option<usize>,
    /// Supported decision primitives (e.g. `["noul", "choice", "score"]`).
    #[serde(default)]
    pub primitives: Vec<String>,
}

const TRUNCATION_SUFFIX: &str = "… [truncated]";

fn truncate_str_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let suffix_chars = TRUNCATION_SUFFIX.chars().count();
    if max_chars <= suffix_chars {
        return s.chars().take(max_chars).collect();
    }
    let keep = max_chars - suffix_chars;
    let end = s
        .char_indices()
        .nth(keep)
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    format!("{}{}", &s[..end], TRUNCATION_SUFFIX)
}

/// Conservatively truncate `state` so prompt + images + decision schema stay
/// within `max_ctx` tokens. Returns the original value untouched when within
/// budget.
///
/// Reserves headroom for system prompt + schema (`512` tokens) and images
/// (`image_count * 256` tokens), then budgets roughly `3` UTF-8 characters per
/// remaining token to remain safe for mixed CJK/English text.
pub fn truncate_state_for_ctx(
    state: &serde_json::Value,
    max_ctx: usize,
    image_count: usize,
) -> serde_json::Value {
    const RESERVED_PROMPT_AND_SCHEMA_TOKENS: usize = 512;
    const TOKENS_PER_IMAGE: usize = 256;
    const CHARS_PER_TOKEN: usize = 3;

    let reserved = RESERVED_PROMPT_AND_SCHEMA_TOKENS
        .saturating_add(image_count.saturating_mul(TOKENS_PER_IMAGE));
    let avail_tokens = max_ctx.saturating_sub(reserved);
    let max_chars = avail_tokens.saturating_mul(CHARS_PER_TOKEN);

    match state {
        serde_json::Value::String(s) => {
            if s.chars().count() <= max_chars {
                state.clone()
            } else {
                serde_json::Value::String(truncate_str_chars(s, max_chars))
            }
        }
        serde_json::Value::Object(_) | serde_json::Value::Array(_) => {
            let compact = serde_json::to_string(state).unwrap_or_default();
            if compact.chars().count() <= max_chars {
                state.clone()
            } else {
                serde_json::Value::String(truncate_str_chars(&compact, max_chars))
            }
        }
        _ => state.clone(),
    }
}

/// Errors produced by a `DecisionRuntime`.
#[derive(Debug, Error)]
pub enum DecisionError {
    #[error("Decision runtime unavailable: {0}")]
    Unavailable(String),
    #[error("Decision runtime HTTP error ({status}): {body}")]
    Http { status: u16, body: String },
    #[error("Decision runtime request timed out after {0}ms")]
    Timeout(u64),
    #[error("Invalid decision response: {0}")]
    InvalidResponse(String),
    #[error("Model does not support /v1/systemone: {0}")]
    UnsupportedModel(String),
    #[error("Invalid decision request: {0}")]
    InvalidRequest(String),
}

impl DecisionError {
    /// True when the error represents an intentional gateway bypass
    /// (`gateway_load_shed_p2`, `circuit_breaker_open`, or `global_disabled`)
    /// rather than a real runtime/model failure.
    pub fn is_gateway_bypass(&self) -> bool {
        matches!(
            self,
            Self::Unavailable(msg)
                if matches!(
                    msg.as_str(),
                    "gateway_load_shed_p2" | "circuit_breaker_open" | "global_disabled"
                )
        )
    }
}

/// Abstraction over local (`llama-server`, `neomind-rkllm-server`) and remote
/// `/v1/systemone` decision engines.
#[async_trait]
pub trait DecisionRuntime: Send + Sync {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionResponse, DecisionError>;
    fn capabilities(&self) -> DecisionCapabilities;
    fn model_name(&self) -> &str;
    /// True when the runtime's upstream circuit breaker is actively open
    /// (cooling down after consecutive upstream failures). Callers can use
    /// this to avoid expanding System-One-only fastpaths onto dead backends.
    fn is_circuit_open(&self) -> bool {
        false
    }
}

/// Detect whether a backend-reported decision `model` string is a local filesystem path
/// (rather than a logical model name or single-slash HuggingFace `org/model` ID).
fn looks_like_model_path(s: &str) -> bool {
    let bytes = s.as_bytes();
    let has_gguf_suffix =
        bytes.len() >= 5 && bytes[bytes.len() - 5..].eq_ignore_ascii_case(b".gguf");
    let has_windows_drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let slash_count = s.chars().filter(|&c| c == '/').count();
    has_gguf_suffix
        || has_windows_drive
        || s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || s.contains('\\')
        || slash_count >= 2
}

/// Sanitize a decision backend's reported `model` identifier so local filesystem paths
/// (e.g. llama.cpp returning the full `.gguf` path) are never exposed to API clients or extensions.
/// Preserves logical model names and single-slash remote IDs (e.g. `internlm/Intern-Decision-0.8B`).
pub fn sanitize_decision_model_name(raw: &str, fallback: Option<&str>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || looks_like_model_path(trimmed) {
        if let Some(fb) = fallback
            .map(str::trim)
            .filter(|s| !s.is_empty() && !looks_like_model_path(s))
        {
            return fb.to_string();
        }
        let base = trimmed
            .rsplit(['/', '\\'])
            .find(|seg| !seg.is_empty())
            .unwrap_or(trimmed);
        // Check `.gguf` suffix on raw UTF-8 bytes so multi-byte CJK names never panic on slicing.
        let base_bytes = base.as_bytes();
        let stripped = if base_bytes.len() > 5
            && base_bytes[base_bytes.len() - 5..].eq_ignore_ascii_case(b".gguf")
        {
            &base[..base.len() - 5]
        } else {
            base
        };
        if !stripped.is_empty() {
            return stripped.to_string();
        }
        return fallback
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("decision")
            .to_string();
    }
    trimmed.to_string()
}

/// Outcome of evaluating a `DecisionResponse` against a `ConfidenceGate`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GateDecision {
    /// Every answer met or exceeded `min_certainty`.
    Accept,
    /// At least one answer fell below `min_certainty`; fall back to main LLM.
    FallbackToLlm { min_observed: f32 },
}

/// Shared certainty gate deciding whether a fast decision can bypass the main LLM.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConfidenceGate {
    pub min_certainty: f32,
}

impl Default for ConfidenceGate {
    fn default() -> Self {
        Self {
            min_certainty: 0.70,
        }
    }
}

impl ConfidenceGate {
    pub fn new(min_certainty: f32) -> Self {
        Self {
            min_certainty: if min_certainty.is_finite() {
                min_certainty.clamp(MIN_CERTAINTY, MAX_CERTAINTY)
            } else {
                MAX_CERTAINTY
            },
        }
    }

    pub fn evaluate(&self, response: &DecisionResponse) -> GateDecision {
        if response.answers.is_empty() {
            return GateDecision::FallbackToLlm { min_observed: 0.0 };
        }
        let min_observed = response
            .answers
            .values()
            .map(DecisionAnswer::certainty)
            .map(|c| {
                if c.is_finite() {
                    c.clamp(MIN_CERTAINTY, MAX_CERTAINTY)
                } else {
                    MIN_CERTAINTY
                }
            })
            .fold(MAX_CERTAINTY, f32::min);
        if !self.min_certainty.is_finite() {
            return GateDecision::FallbackToLlm { min_observed };
        }
        if min_observed >= self.min_certainty {
            GateDecision::Accept
        } else {
            GateDecision::FallbackToLlm { min_observed }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noul_deserializes_without_confidence_and_aligns_with_binary_choice() {
        let raw = r#"{"type":"noul","noul":0.925}"#;
        let ans: DecisionAnswer = serde_json::from_str(raw).unwrap();
        let noul_cert = ans.certainty();
        assert!((noul_cert - 0.85).abs() < 1e-5, "got {noul_cert}");

        let mut probs = IndexMap::new();
        probs.insert("yes".to_string(), 0.925);
        probs.insert("no".to_string(), 0.075);
        let choice = DecisionAnswer::Choice {
            choice: "yes".to_string(),
            choices: None,
            probabilities: probs,
            confidence: None,
        };
        assert!((choice.certainty() - noul_cert).abs() < 1e-5);

        let coin_flip: DecisionAnswer =
            serde_json::from_str(r#"{"type":"noul","noul":0.5}"#).unwrap();
        assert!(coin_flip.certainty().abs() < 1e-6);
    }

    #[test]
    fn choice_uses_wire_confidence_when_present() {
        let ans = DecisionAnswer::Choice {
            choice: "device".to_string(),
            choices: None,
            probabilities: IndexMap::new(),
            confidence: Some(0.91),
        };
        assert!((ans.certainty() - 0.91).abs() < 1e-6);
    }

    #[test]
    fn confidence_gate_requires_all_answers_above_threshold() {
        let mut answers = IndexMap::new();
        answers.insert(
            "route".to_string(),
            DecisionAnswer::Choice {
                choice: "rule".to_string(),
                choices: None,
                probabilities: IndexMap::from([
                    ("rule".to_string(), 0.95),
                    ("chat".to_string(), 0.05),
                ]),
                confidence: Some(0.90),
            },
        );
        answers.insert("alert".to_string(), DecisionAnswer::Noul { noul: 0.70 });
        let resp = DecisionResponse {
            id: None,
            model: "intern-decision-0.8b".to_string(),
            answers,
            usage: Some(DecisionUsage {
                input_tokens: 100,
                output_tokens: 0,
            }),
            latency_ms: 42,
        };
        // alert certainty = |2*0.7 - 1| = 0.4
        assert_eq!(
            ConfidenceGate::new(0.8).evaluate(&resp),
            GateDecision::FallbackToLlm {
                min_observed: (2.0_f32 * 0.7 - 1.0).abs()
            }
        );
        assert_eq!(
            ConfidenceGate::new(0.35).evaluate(&resp),
            GateDecision::Accept
        );
    }

    #[test]
    fn non_finite_probabilities_and_thresholds_fail_closed() {
        assert_eq!((DecisionAnswer::Noul { noul: f32::NAN }).certainty(), 0.0);
        assert_eq!(
            (DecisionAnswer::Noul {
                noul: f32::INFINITY
            })
            .certainty(),
            0.0
        );
        assert_eq!(
            (DecisionAnswer::Noul {
                noul: f32::NEG_INFINITY
            })
            .certainty(),
            0.0
        );

        let nan_gate = ConfidenceGate::new(f32::NAN);
        assert_eq!(nan_gate.min_certainty, 1.0);

        let empty_choice = DecisionAnswer::Choice {
            choice: "a".to_string(),
            choices: None,
            probabilities: IndexMap::new(),
            confidence: None,
        };
        assert_eq!(empty_choice.certainty(), 0.0);
        let empty_resp = DecisionResponse {
            id: None,
            model: "mock".to_string(),
            answers: IndexMap::from([("q".to_string(), empty_choice)]),
            usage: None,
            latency_ms: 1,
        };
        assert_eq!(
            ConfidenceGate::new(0.5).evaluate(&empty_resp),
            GateDecision::FallbackToLlm { min_observed: 0.0 }
        );

        let mut answers = IndexMap::new();
        answers.insert("good".to_string(), DecisionAnswer::Noul { noul: 1.0 });
        answers.insert("bad".to_string(), DecisionAnswer::Noul { noul: f32::NAN });
        let resp = DecisionResponse {
            id: None,
            model: "mock".to_string(),
            answers,
            usage: None,
            latency_ms: 1,
        };
        assert_eq!(
            ConfidenceGate::new(0.5).evaluate(&resp),
            GateDecision::FallbackToLlm { min_observed: 0.0 }
        );
    }

    #[test]
    fn indexmap_preserves_insertion_order_in_json() {
        let mut criteria = IndexMap::new();
        criteria.insert("zeta".to_string(), "last alpha".to_string());
        criteria.insert("alpha".to_string(), "first alpha".to_string());
        criteria.insert("middle".to_string(), "mid".to_string());
        let mut questions = IndexMap::new();
        questions.insert(
            "z_first".to_string(),
            DecisionQuestion::Choice {
                instructions: "Pick".to_string(),
                criteria,
                multiple: false,
            },
        );
        questions.insert(
            "a_second".to_string(),
            DecisionQuestion::Noul {
                instructions: "Ok?".to_string(),
                criteria: None,
            },
        );
        let req = DecisionRequest {
            model: None,
            state: serde_json::json!("test"),
            questions,
            images: vec![],
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: None,
            meta: DecisionRequestMeta::p0("injection_guard", true),
        };
        let json = serde_json::to_string(&req).unwrap();
        assert!(
            !json.contains("\"multiple\""),
            "false multiple must be omitted: {json}"
        );
        assert!(!json.contains("\"score_readout\""));
        assert!(
            !json.contains("\"meta\""),
            "internal meta must never serialize: {json}"
        );
        let z_pos = json.find("\"z_first\"").unwrap();
        let a_pos = json.find("\"a_second\"").unwrap();
        assert!(z_pos < a_pos, "question order not preserved: {json}");
        let zeta_pos = json.find("\"zeta\"").unwrap();
        let alpha_pos = json.find("\"alpha\"").unwrap();
        let mid_pos = json.find("\"middle\"").unwrap();
        assert!(
            zeta_pos < alpha_pos && alpha_pos < mid_pos,
            "criteria order not preserved: {json}"
        );
    }

    #[test]
    fn truncate_state_for_ctx_respects_budget_and_cjk_boundaries() {
        let short = serde_json::json!("正常温度 24.5°C");
        assert_eq!(truncate_state_for_ctx(&short, 4096, 1), short);

        let long_cjk = serde_json::json!("设备温度异常告警".repeat(2000));
        let truncated = truncate_state_for_ctx(&long_cjk, 1024, 1);
        let s = truncated.as_str().expect("string");
        assert!(s.ends_with(TRUNCATION_SUFFIX));
        // Budget = (1024 - 512 - 256) * 3 = 768 chars
        assert!(s.chars().count() <= 768);

        let small = truncate_state_for_ctx(&serde_json::json!("abcdef"), 100, 1);
        assert_eq!(small.as_str().unwrap(), "");

        let obj = serde_json::json!({ "logs": "x".repeat(5000) });
        let t_obj = truncate_state_for_ctx(&obj, 1024, 0);
        let os = t_obj.as_str().expect("compact truncated string");
        assert!(os.ends_with(TRUNCATION_SUFFIX));
        assert!(os.chars().count() <= (1024 - 512) * 3);
    }

    #[test]
    fn sanitize_decision_model_name_handles_paths_utf8_and_hf_ids() {
        // macOS/Linux absolute .gguf path with clean fallback
        assert_eq!(
            sanitize_decision_model_name(
                "/Users/alice/Library/Application Support/com.neomind.neomind/data/models/vllm-d3-lite/vllm-d3-lite-q8_0.gguf",
                Some("vllm-d3-lite"),
            ),
            "vllm-d3-lite"
        );
        // Without fallback, strip directory and .gguf extension
        assert_eq!(
            sanitize_decision_model_name("/data/models/vllm-d3-lite/vllm-d3-lite-q8_0.GGUF", None),
            "vllm-d3-lite-q8_0"
        );
        // Windows backslash + drive path
        assert_eq!(
            sanitize_decision_model_name(r"C:\models\intern-decision-0.8b.gguf", None),
            "intern-decision-0.8b"
        );
        // Relative path
        assert_eq!(
            sanitize_decision_model_name("./models/decision-model", None),
            "decision-model"
        );
        // Multi-byte UTF-8 / CJK filenames must never panic on suffix check or slicing
        assert_eq!(
            sanitize_decision_model_name("/data/models/视觉模型", None),
            "视觉模型"
        );
        assert_eq!(
            sanitize_decision_model_name("/data/models/视觉模型.GGUF", None),
            "视觉模型"
        );
        // Single-slash HuggingFace org/model IDs are preserved intact
        assert_eq!(
            sanitize_decision_model_name("internlm/Intern-Decision-0.8B", Some("fallback")),
            "internlm/Intern-Decision-0.8B"
        );
        // Empty string falls back cleanly
        assert_eq!(
            sanitize_decision_model_name("   ", Some("d3-lite")),
            "d3-lite"
        );
        assert_eq!(sanitize_decision_model_name("", None), "decision");
    }

    #[test]
    fn d1_primitives_roundtrip_and_certainty() {
        let multi: DecisionAnswer = serde_json::from_str(
            r#"{"type":"choice","choices":["double_charge","missing_invoice"],"probabilities":{"double_charge":0.95,"missing_invoice":0.85,"login":0.05}}"#,
        )
        .unwrap();
        assert!((multi.certainty() - 0.70).abs() < 1e-5);
        let multi_json = serde_json::to_value(&multi).unwrap();
        assert_eq!(multi_json["type"], "choice");
        assert!(multi_json.get("choice").is_none());

        let num_interval: DecisionAnswer = serde_json::from_str(
            r#"{"type":"number","number":2.0,"interval":[1.0,3.0],"unit":"items"}"#,
        )
        .unwrap();
        assert_eq!(num_interval.certainty(), 0.0);

        let num_point: DecisionAnswer =
            serde_json::from_str(r#"{"type":"number","number":2.0,"interval":[2.0,2.0]}"#).unwrap();
        assert_eq!(num_point.certainty(), 1.0);

        let box_found: DecisionAnswer = serde_json::from_str(
            r#"{"type":"box","box":{"top":0.1,"bottom":0.5,"left":0.2,"right":0.6},"found":0.92,"confidence":0.81}"#,
        )
        .unwrap();
        assert!((box_found.certainty() - 0.81).abs() < 1e-5);

        let box_null: DecisionAnswer =
            serde_json::from_str(r#"{"type":"box","box":null,"found":0.1,"confidence":0.0}"#)
                .unwrap();
        assert!((box_null.certainty() - 0.8).abs() < 1e-5);

        let boxes_hit: DecisionAnswer = serde_json::from_str(
            r#"{"type":"boxes","boxes":[{"box":{"top":0.0,"bottom":0.4,"left":0.1,"right":0.5},"found":0.95,"confidence":0.78},{"box":{"top":0.2,"bottom":0.6,"left":0.4,"right":0.8},"found":0.88,"confidence":0.62}],"count":2,"at_least":false,"presence":[0.95,0.88,0.1]}"#,
        )
        .unwrap();
        assert!((boxes_hit.certainty() - 0.62).abs() < 1e-5);

        let boxes_empty: DecisionAnswer = serde_json::from_str(
            r#"{"type":"boxes","boxes":[],"count":0,"at_least":false,"presence":[0.08]}"#,
        )
        .unwrap();
        assert!((boxes_empty.certainty() - 0.84).abs() < 1e-5);
    }

    #[test]
    fn infer_decision_primitives_matches_d1_and_defaults_core() {
        assert_eq!(
            infer_decision_primitives_for_model("d1-2b"),
            D1_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("/models/d1-2B-Q8_0.gguf"),
            D1_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("LiquidAI lfm3-d1"),
            D1_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("vllm-d3-lite-Q8_0.gguf"),
            CORE_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("Intern-Decision-0.8B"),
            CORE_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("d1-3B-Q8_0.gguf"),
            CORE_DECISION_PRIMITIVES
        );
        assert_eq!(
            infer_decision_primitives_for_model("NVIDIA-Nemotron-3.5-Decision-8B-Q4_K_M.gguf"),
            CORE_DECISION_PRIMITIVES
        );
    }

    #[test]
    fn validate_decision_request_enforces_schema_bounds() {
        let img = DecisionImage {
            data: "AAAA".into(),
            mime_type: "image/jpeg".into(),
        };
        let valid_img_only = DecisionRequest {
            model: None,
            state: serde_json::Value::Null,
            questions: IndexMap::from([(
                "cat".into(),
                DecisionQuestion::Box {
                    instructions: "Where is the cat?".into(),
                },
            )]),
            images: vec![img],
            temperature: None,
            score_readout: Some("median".into()),
            abstain_below: Some(0.25),
            set_size: Some(4),
            timeout_ms: None,
            meta: DecisionRequestMeta::default(),
        };
        assert!(validate_decision_request(&valid_img_only).is_ok());

        let mut no_state_no_img = valid_img_only.clone();
        no_state_no_img.images.clear();
        assert!(validate_decision_request(&no_state_no_img).is_err());

        let mut bad_range = valid_img_only.clone();
        bad_range.questions.insert(
            "cnt".into(),
            DecisionQuestion::Number {
                instructions: "count".into(),
                range: [5.0, 5.0],
                step: None,
                unit: None,
            },
        );
        assert!(validate_decision_request(&bad_range).is_err());

        let mut bad_step = valid_img_only.clone();
        bad_step.questions.insert(
            "cnt".into(),
            DecisionQuestion::Number {
                instructions: "count".into(),
                range: [0.0, 5.0],
                step: Some(0.0),
                unit: None,
            },
        );
        assert!(validate_decision_request(&bad_step).is_err());

        let mut bad_max = valid_img_only.clone();
        bad_max.questions.insert(
            "cats".into(),
            DecisionQuestion::Boxes {
                instructions: "cats".into(),
                max: Some(0),
            },
        );
        assert!(validate_decision_request(&bad_max).is_err());

        let mut bad_readout = valid_img_only.clone();
        bad_readout.score_readout = Some("mode".into());
        assert!(validate_decision_request(&bad_readout).is_err());

        let mut bad_abstain = valid_img_only.clone();
        bad_abstain.abstain_below = Some(0.0);
        assert!(validate_decision_request(&bad_abstain).is_err());

        let mut bad_set = valid_img_only;
        bad_set.set_size = Some(0);
        assert!(validate_decision_request(&bad_set).is_err());
    }

    #[test]
    fn decision_image_input_normalizes_and_rejects_remote_urls() {
        let from_url = DecisionImageInput::Url("data:image/png;base64,YWJj".into())
            .into_decision_image()
            .unwrap();
        assert_eq!(from_url.mime_type, "image/png");
        assert_eq!(from_url.data, "YWJj");

        let from_obj = DecisionImageInput::Object(DecisionImage {
            data: "data:image/jpeg;base64,ZGVm".into(),
            mime_type: "image/png".into(),
        })
        .into_decision_image()
        .unwrap();
        assert_eq!(from_obj.mime_type, "image/jpeg");
        assert_eq!(from_obj.data, "ZGVm");

        assert!(
            DecisionImageInput::Url("https://example.com/a.jpg".into())
                .into_decision_image()
                .is_err()
        );
        assert!(
            DecisionImageInput::Url("data:image/jpeg;base64,".into())
                .into_decision_image()
                .is_err()
        );
        assert!(
            DecisionImageInput::Object(DecisionImage {
                data: " ".into(),
                mime_type: "image/jpeg".into(),
            })
            .into_decision_image()
            .is_err()
        );
    }

    #[test]
    fn validate_decision_request_rejects_empty_choice_criteria_and_bad_base64() {
        let empty_choice = DecisionRequest {
            model: None,
            state: serde_json::json!("temp 10C"),
            questions: IndexMap::from([(
                "c".into(),
                DecisionQuestion::Choice {
                    instructions: "pick one".into(),
                    criteria: IndexMap::new(),
                    multiple: false,
                },
            )]),
            images: Vec::new(),
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: None,
            meta: DecisionRequestMeta::default(),
        };
        assert!(
            validate_decision_request(&empty_choice)
                .unwrap_err()
                .contains("criteria must not be empty")
        );

        let short_score = DecisionRequest {
            questions: IndexMap::from([(
                "s".into(),
                DecisionQuestion::Score {
                    instructions: "rate".into(),
                    criteria: vec!["only_one".into()],
                },
            )]),
            ..empty_choice
        };
        assert!(
            validate_decision_request(&short_score)
                .unwrap_err()
                .contains("at least 2 levels")
        );

        assert!(
            DecisionImageInput::Object(DecisionImage {
                data: "!!!not-base64!!!".into(),
                mime_type: "image/png".into(),
            })
            .into_decision_image()
            .is_err()
        );
        assert!(
            DecisionImageInput::Url("data:image/png;base64,!!!not-base64!!!".into())
                .into_decision_image()
                .is_err()
        );
        assert!(
            DecisionImageInput::Object(DecisionImage {
                data: "YWJj".into(),
                mime_type: "image/png".into(),
            })
            .into_decision_image()
            .is_ok()
        );
        assert!(
            DecisionImageInput::Object(DecisionImage {
                data: "YQ==".into(),
                mime_type: "image/png".into(),
            })
            .into_decision_image()
            .is_ok()
        );
        assert!(
            DecisionImageInput::Object(DecisionImage {
                data: "Y===".into(),
                mime_type: "image/png".into(),
            })
            .into_decision_image()
            .is_err()
        );
    }

    #[test]
    fn shared_pillar_mode_and_text_helpers_behave_consistently() {
        assert_eq!(DecisionPillarMode::parse("OFF"), DecisionPillarMode::Off);
        assert_eq!(
            DecisionPillarMode::parse("shadow"),
            DecisionPillarMode::Shadow
        );
        assert_eq!(DecisionPillarMode::parse("on"), DecisionPillarMode::Active);
        assert_eq!(
            DecisionPillarMode::parse("anything"),
            DecisionPillarMode::Auto
        );
        assert!(DecisionPillarMode::Active.is_enforcing());
        assert!(DecisionPillarMode::Auto.is_enforcing());
        assert!(!DecisionPillarMode::Shadow.is_enforcing());
        assert!(!DecisionPillarMode::Off.is_enforcing());
        assert_eq!(DecisionPillarMode::Auto.as_str(), "auto");
        assert_eq!(
            DecisionPillarMode::from_env_with_default(
                "test_shadow_default_pillar",
                "NEOMIND_NONEXISTENT_TEST_ENV_XYZ",
                DecisionPillarMode::Shadow
            ),
            DecisionPillarMode::Shadow
        );

        assert!(is_d1_capable_model("LiquidAI/d1-2B"));
        assert!(!is_d1_capable_model("vllm-d3-lite"));
        assert_eq!(clip_chars("  温度过高告警  ", 4), "温度过高");
        assert_eq!(truncate_chars("abc", 3), "abc");
        assert_eq!(truncate_chars("设备温度异常告警", 5), "设备温度…");

        let req = DecisionRequest {
            model: None,
            state: serde_json::json!("ok"),
            questions: IndexMap::new(),
            images: Vec::new(),
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: None,
            meta: DecisionRequestMeta::default(),
        }
        .with_meta(DecisionRequestMeta::p2("alert_triage"));
        assert_eq!(req.meta.pillar, "alert_triage");
        assert_eq!(req.meta.priority, DecisionPriority::P2Background);
        assert!(req.meta.cacheable);
    }
}

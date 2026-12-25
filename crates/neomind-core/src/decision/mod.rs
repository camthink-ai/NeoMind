//! Structured System One (`/v1/systemone`) decision runtime abstractions.
//!
//! Unlike generative chat backends, decision models evaluate a shared `state`
//! (plus optional images) against a map of typed questions (`noul`, `choice`,
//! `score`) in a single forward pass and return calibrated probabilities.

pub use indexmap::IndexMap;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum probability error when converting binary `noul` to certainty.
const MIN_CERTAINTY: f32 = 0.0;
const MAX_CERTAINTY: f32 = 1.0;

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
    Choice {
        instructions: String,
        criteria: IndexMap<String, String>,
    },
    /// Ordinal rating over ordered rubric levels (lowest first).
    Score {
        instructions: String,
        criteria: Vec<String>,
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

impl DecisionImage {
    /// Format as an RFC 2397 data URL expected by `/v1/systemone`.
    pub fn to_data_url(&self) -> String {
        if self.data.starts_with("data:") {
            self.data.clone()
        } else {
            format!("data:{};base64,{}", self.mime_type, self.data)
        }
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
    /// Optional per-request HTTP timeout override in milliseconds.
    /// When omitted, the runtime's configured default timeout applies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// Strongly typed answer returned for one question key.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionAnswer {
    /// Binary affirmative probability (`0.0..=1.0`).
    /// Note: upstream `/v1/systemone` omits `confidence` on `noul` responses.
    Noul { noul: f32 },
    /// Selected choice key plus full normalized probability distribution.
    Choice {
        choice: String,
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
}

impl DecisionAnswer {
    /// Unified certainty in `0.0..=1.0` where `0.0` is maximum uncertainty
    /// (uniform guess) and `1.0` is complete certainty.
    ///
    /// - For `Noul`: `|2p - 1|`, matching 2-class `Choice` normalized confidence
    ///   `(2 * p_max - 1) / (2 - 1)` so thresholds share one scale.
    /// - For `Choice`/`Score`: uses the wire `confidence` when provided, else
    ///   computes `(n * p_max - 1) / (n - 1)`.
    pub fn certainty(&self) -> f32 {
        match self {
            DecisionAnswer::Noul { noul } => {
                if !noul.is_finite() {
                    return MIN_CERTAINTY;
                }
                (2.0 * noul - 1.0).abs().clamp(MIN_CERTAINTY, MAX_CERTAINTY)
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

/// Abstraction over local (`llama-server`, `neomind-rkllm-server`) and remote
/// `/v1/systemone` decision engines.
#[async_trait]
pub trait DecisionRuntime: Send + Sync {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionResponse, DecisionError>;
    fn capabilities(&self) -> DecisionCapabilities;
    fn model_name(&self) -> &str;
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
            timeout_ms: None,
        };
        let json = serde_json::to_string(&req).unwrap();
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
}

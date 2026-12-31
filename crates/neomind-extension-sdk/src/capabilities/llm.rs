//! LLM, VLM & System One Decision Capabilities (Native)
//!
//! Typed helpers for discovering configured backends (`llm_backend_list`),
//! running stateless text/vision completions (`llm_complete`), and invoking
//! structured `/v1/systemone` decision models (`llm_decision`).

pub use indexmap::IndexMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::host::*;

pub type CapabilityError = String;
pub type Context = ExtensionContext;

/// Request payload for `llm_complete` (stateless text or VLM completion).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CompleteRequest {
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<usize>,
    /// Data URLs (`data:image/jpeg;base64,...`), internal `/api/images/...` paths, or HTTP URLs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
    /// Request grammar-constrained JSON output (`json_object`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_mode: Option<bool>,
    /// Optional JSON Schema object for strict structured output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<Value>,
}

/// Response payload from `llm_complete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteResponse {
    pub text: String,
    pub model: String,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// One typed question inside an `llm_decision` (`/v1/systemone`) request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionQuestion {
    /// Binary yes/no probability question (`noul` = P(yes) in `0.0..=1.0`).
    Noul {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<IndexMap<String, String>>,
    },
    /// Categorical selection among named options.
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
    /// Single-object bounding box localization (`d1-2B` / `lfm3-d1`).
    Box { instructions: String },
    /// Multi-object bounding box localization (`d1-2B` / `lfm3-d1`).
    Boxes {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<u32>,
    },
}

/// Explicit base64 image object accepted by `/v1/systemone` and `llm_decision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionImage {
    /// Raw base64 payload (or RFC 2397 data URL).
    pub data: String,
    /// MIME type such as `image/jpeg` or `image/png`.
    pub mime_type: String,
}

impl DecisionImage {
    /// Format as an RFC 2397 data URL.
    pub fn to_data_url(&self) -> String {
        if self.data.starts_with("data:") {
            self.data.clone()
        } else {
            format!("data:{};base64,{}", self.mime_type, self.data)
        }
    }

    /// Parse an RFC 2397 base64 data URL into a `DecisionImage`.
    pub fn from_data_url(url: &str) -> Option<Self> {
        let trimmed = url.trim();
        if trimmed.len() < 5 || !trimmed[..5].eq_ignore_ascii_case("data:") {
            return None;
        }
        let rest = &trimmed[5..];
        let (meta, data) = rest.split_once(',')?;
        let meta_trimmed = meta.trim();
        if meta_trimmed.len() < 7
            || !meta_trimmed[meta_trimmed.len() - 7..].eq_ignore_ascii_case(";base64")
        {
            return None;
        }
        let mime_type = meta_trimmed[..meta_trimmed.len() - 7]
            .trim()
            .to_ascii_lowercase();
        if mime_type.is_empty() || data.trim().is_empty() {
            return None;
        }
        Some(Self {
            data: data.trim().to_string(),
            mime_type,
        })
    }
}

/// Image entry accepted in [`DecisionRequest::images`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DecisionImageInput {
    /// Data URL (`data:image/...;base64,...`) or internal `/api/images/...` path.
    Url(String),
    /// Structured `{ data, mime_type }` object.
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

/// Request payload for `llm_decision` (stateless `/v1/systemone` call).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub state: Value,
    pub questions: IndexMap<String, DecisionQuestion>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<DecisionImageInput>,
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
    /// Optional traffic priority lane: `"interactive"` (default, P1) or `"background"` (P2).
    /// Escalation to P0/safety is never permitted for extensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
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

/// Strongly typed answer matching `/api/llm/decision` and `/v1/systemone`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionAnswer {
    Noul {
        noul: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
    Choice {
        #[serde(default, skip_serializing_if = "String::is_empty")]
        choice: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choices: Option<Vec<String>>,
        #[serde(default)]
        probabilities: IndexMap<String, f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
    Score {
        score: f32,
        #[serde(default)]
        probabilities: IndexMap<String, f32>,
        #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
        legend: IndexMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
    Number {
        number: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval: Option<[f64; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confidence: Option<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
    Box {
        #[serde(default, rename = "box")]
        bbox: Option<DecisionBoundingBox>,
        #[serde(default)]
        found: f32,
        #[serde(default)]
        confidence: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
    Boxes {
        #[serde(default)]
        boxes: Vec<DecisionBoxDetection>,
        #[serde(default)]
        count: usize,
        #[serde(default)]
        at_least: bool,
        #[serde(default)]
        presence: Vec<f32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        certainty: Option<f32>,
    },
}

impl DecisionAnswer {
    /// Unified certainty in `0.0..=1.0`, preferring the gateway-annotated field.
    pub fn certainty(&self) -> f32 {
        let annotated = match self {
            Self::Noul { certainty, .. }
            | Self::Choice { certainty, .. }
            | Self::Score { certainty, .. }
            | Self::Number { certainty, .. }
            | Self::Box { certainty, .. }
            | Self::Boxes { certainty, .. } => *certainty,
        };
        if let Some(c) = annotated.filter(|v| v.is_finite()) {
            return c.clamp(0.0, 1.0);
        }
        match self {
            Self::Noul { noul, .. } if noul.is_finite() => (2.0 * noul - 1.0).abs().clamp(0.0, 1.0),
            Self::Choice {
                choices: Some(_),
                probabilities,
                ..
            } => {
                if probabilities.is_empty() {
                    return 0.0;
                }
                probabilities
                    .values()
                    .copied()
                    .map(|p| {
                        if p.is_finite() {
                            (2.0 * p - 1.0).abs().clamp(0.0, 1.0)
                        } else {
                            0.0
                        }
                    })
                    .fold(1.0, f32::min)
            }
            Self::Choice {
                probabilities,
                confidence,
                ..
            }
            | Self::Score {
                probabilities,
                confidence,
                ..
            } => {
                if let Some(c) = confidence.filter(|v| v.is_finite()) {
                    return c.clamp(0.0, 1.0);
                }
                let n = probabilities.len();
                if n == 0 {
                    return 0.0;
                }
                if n == 1 {
                    return 1.0;
                }
                let p_max = probabilities
                    .values()
                    .copied()
                    .filter(|v| v.is_finite())
                    .fold(0.0_f32, f32::max);
                let nf = n as f32;
                ((nf * p_max - 1.0) / (nf - 1.0)).clamp(0.0, 1.0)
            }
            Self::Number {
                number,
                interval,
                confidence,
                ..
            } => {
                if let Some(c) = confidence.filter(|v| v.is_finite()) {
                    return c.clamp(0.0, 1.0);
                }
                if !number.is_finite() {
                    return 0.0;
                }
                if let Some([lo, hi]) = interval {
                    if lo.is_finite() && hi.is_finite() && *hi >= *lo && (*hi - *lo) == 0.0 {
                        return 1.0;
                    }
                }
                0.0
            }
            Self::Box {
                bbox,
                found,
                confidence,
                ..
            } => {
                if bbox.is_some() {
                    if confidence.is_finite() {
                        confidence.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                } else if found.is_finite() {
                    (2.0 * found - 1.0).abs().clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            Self::Boxes {
                boxes, presence, ..
            } => {
                if !boxes.is_empty() {
                    boxes
                        .iter()
                        .map(|b| {
                            if b.confidence.is_finite() {
                                b.confidence.clamp(0.0, 1.0)
                            } else {
                                0.0
                            }
                        })
                        .fold(1.0, f32::min)
                } else if let Some(&p0) = presence.first() {
                    if p0.is_finite() {
                        (2.0 * p0 - 1.0).abs().clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                }
            }
            _ => 0.0,
        }
    }
}

/// Response payload from `llm_decision`.
///
/// Each entry in `answers` mirrors the `/api/llm/decision` JSON object and
/// includes the unified `certainty` field in `0.0..=1.0`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub model: String,
    pub answers: IndexMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Value>,
    #[serde(default)]
    pub latency_ms: u64,
}

impl DecisionResponse {
    /// Parse an entry in `answers` into a strongly typed [`DecisionAnswer`].
    pub fn typed_answer(&self, key: &str) -> Option<DecisionAnswer> {
        let val = self.answers.get(key)?;
        serde_json::from_value(val.clone()).ok()
    }
}

/// Optional filter for `llm_backend_list`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackendFilter {
    /// `"vlm"`, `"decision"`, or `"chat"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_multimodal: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_decision: Option<bool>,
    /// Filter by whether the backend supports generative `llm_complete` calls
    /// (false for `decision_only` `/v1/systemone` engines).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_completion: Option<bool>,
}

/// Sanitized backend instance metadata returned by `llm_backend_list`.
///
/// Credentials (`api_key`) and internal network addresses (`endpoint`) are
/// intentionally omitted.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendInfo {
    pub id: String,
    pub name: String,
    pub backend_type: String,
    pub model: String,
    /// `"vlm"`, `"decision"`, or `"chat"`.
    pub role: String,
    pub is_active: bool,
    pub is_builtin: bool,
    pub supports_multimodal: bool,
    pub supports_decision: bool,
    /// True when the backend can handle `llm_complete` generative completions
    /// (false for decision-only `/v1/systemone` engines).
    #[serde(default)]
    pub supports_completion: bool,
    pub decision_ready: bool,
    /// Last known health observation (`Some(true)` healthy, `Some(false)` unhealthy, `None` unprobed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub healthy: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_capabilities: Option<Value>,
}

/// Response payload from `llm_backend_list`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackendListResponse {
    pub backends: Vec<BackendInfo>,
    pub total: usize,
}

fn parse_sync_response<T: serde::de::DeserializeOwned>(
    resp: Value,
    capability: &str,
) -> Result<T, CapabilityError> {
    if resp.get("success").and_then(Value::as_bool) == Some(false) {
        let err = resp
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("capability invocation failed");
        return Err(format!("{capability} failed: {err}"));
    }
    let payload = resp.get("data").cloned().unwrap_or(resp);
    serde_json::from_value(payload).map_err(|e| format!("invalid {capability} response: {e}"))
}

/// Run a stateless text or vision completion via `llm_complete`.
pub async fn complete(
    context: &Context,
    req: &CompleteRequest,
) -> Result<CompleteResponse, CapabilityError> {
    let params = serde_json::to_value(req).map_err(|e| e.to_string())?;
    let val = context
        .invoke_capability(ExtensionCapability::LlmComplete, &params)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(val).map_err(|e| format!("invalid llm_complete response: {e}"))
}

/// Status snapshot returned by `llm_decision` with `{"action": "status"}`.
///
/// Always succeeds with `available: false` when no System One decision model is
/// installed or enabled, allowing extensions to degrade gracefully.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DecisionStatus {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub globally_enabled: bool,
    #[serde(default)]
    pub detached: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supports_vision: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ctx: Option<usize>,
    #[serde(default)]
    pub primitives: Vec<String>,
}

/// Probe whether a System One (`/v1/systemone`) decision model is available.
///
/// Never fails merely because no decision model is installed — returns
/// `Ok(DecisionStatus { available: false, .. })` so extensions can fall back.
pub async fn decision_status(context: &Context) -> Result<DecisionStatus, CapabilityError> {
    let params = serde_json::json!({ "action": "status" });
    let val = context
        .invoke_capability(ExtensionCapability::LlmDecision, &params)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(val).map_err(|e| format!("invalid llm_decision status response: {e}"))
}

/// Run a structured `/v1/systemone` decision call via `llm_decision`.
pub async fn decide(
    context: &Context,
    req: &DecisionRequest,
) -> Result<DecisionResponse, CapabilityError> {
    let params = serde_json::to_value(req).map_err(|e| e.to_string())?;
    let val = context
        .invoke_capability(ExtensionCapability::LlmDecision, &params)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(val).map_err(|e| format!("invalid llm_decision response: {e}"))
}

/// List configured LLM, VLM, and decision backends via `llm_backend_list`.
pub async fn list_backends(
    context: &Context,
    filter: &BackendFilter,
) -> Result<BackendListResponse, CapabilityError> {
    let params = serde_json::to_value(filter).map_err(|e| e.to_string())?;
    let val = context
        .invoke_capability(ExtensionCapability::LlmBackendList, &params)
        .await
        .map_err(|e| e.to_string())?;
    serde_json::from_value(val).map_err(|e| format!("invalid llm_backend_list response: {e}"))
}

/// Synchronous wrapper for `llm_complete`.
///
/// **Blocking**: performs a synchronous IPC round-trip and blocks the current
/// thread. Wrap calls in `tokio::task::spawn_blocking` inside async extension
/// handlers.
pub fn complete_sync(
    context: &CapabilityContext,
    req: &CompleteRequest,
) -> Result<CompleteResponse, CapabilityError> {
    let params = serde_json::to_value(req).map_err(|e| e.to_string())?;
    let resp = context.invoke_capability(capabilities::LLM_COMPLETE, &params);
    parse_sync_response(resp, capabilities::LLM_COMPLETE)
}

/// Synchronous wrapper for probing System One decision availability.
pub fn decision_status_sync(
    context: &CapabilityContext,
) -> Result<DecisionStatus, CapabilityError> {
    let params = serde_json::json!({ "action": "status" });
    let resp = context.invoke_capability(capabilities::LLM_DECISION, &params);
    parse_sync_response(resp, capabilities::LLM_DECISION)
}

/// Synchronous wrapper for `llm_decision`.
///
/// **Blocking**: performs a synchronous IPC round-trip and blocks the current
/// thread. Wrap calls in `tokio::task::spawn_blocking` inside async extension
/// handlers.
pub fn decide_sync(
    context: &CapabilityContext,
    req: &DecisionRequest,
) -> Result<DecisionResponse, CapabilityError> {
    let params = serde_json::to_value(req).map_err(|e| e.to_string())?;
    let resp = context.invoke_capability(capabilities::LLM_DECISION, &params);
    parse_sync_response(resp, capabilities::LLM_DECISION)
}

/// Synchronous wrapper for `llm_backend_list`.
///
/// **Blocking**: performs a synchronous IPC round-trip and blocks the current
/// thread. Wrap calls in `tokio::task::spawn_blocking` inside async extension
/// handlers.
pub fn list_backends_sync(
    context: &CapabilityContext,
    filter: &BackendFilter,
) -> Result<BackendListResponse, CapabilityError> {
    let params = serde_json::to_value(filter).map_err(|e| e.to_string())?;
    let resp = context.invoke_capability(capabilities::LLM_BACKEND_LIST, &params);
    parse_sync_response(resp, capabilities::LLM_BACKEND_LIST)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_complete_request_serialization() {
        let req = CompleteRequest {
            message: "Describe the image".into(),
            backend_id: Some("builtin-vlm-minicpm".into()),
            max_tokens: Some(256),
            images: vec!["data:image/jpeg;base64,AAAA".into()],
            ..Default::default()
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["message"], "Describe the image");
        assert_eq!(v["backend_id"], "builtin-vlm-minicpm");
        assert_eq!(v["max_tokens"], 256);
        assert!(v.get("system_prompt").is_none());
        assert!(v.get("temperature").is_none());
    }

    #[test]
    fn test_decision_request_serialization() {
        let mut questions = IndexMap::new();
        questions.insert(
            "z_helmet".into(),
            DecisionQuestion::Noul {
                instructions: "Is the worker wearing a helmet?".into(),
                criteria: None,
            },
        );
        questions.insert(
            "a_severity".into(),
            DecisionQuestion::Choice {
                instructions: "Risk level".into(),
                criteria: IndexMap::from([
                    ("high".into(), "Danger".into()),
                    ("low".into(), "Safe".into()),
                ]),
                multiple: false,
            },
        );
        questions.insert(
            "clarity".into(),
            DecisionQuestion::Score {
                instructions: "Image clarity".into(),
                criteria: vec!["blurry".into(), "clear".into()],
            },
        );
        let req = DecisionRequest {
            backend_id: Some("builtin-decision-0.8b".into()),
            model: None,
            state: json!({ "detections": 2 }),
            questions,
            images: vec![
                DecisionImageInput::from("data:image/jpeg;base64,BBBB".to_string()),
                DecisionImageInput::from(DecisionImage {
                    data: "CCCC".into(),
                    mime_type: "image/png".into(),
                }),
            ],
            temperature: Some(0.1),
            score_readout: None,
            abstain_below: None,
            set_size: None,
            priority: None,
            timeout_secs: Some(30),
        };
        let raw = serde_json::to_string(&req).unwrap();
        assert!(!raw.contains("\"multiple\""));
        assert!(!raw.contains("\"priority\""));
        let z_pos = raw.find("\"z_helmet\"").unwrap();
        let a_pos = raw.find("\"a_severity\"").unwrap();
        assert!(z_pos < a_pos, "IndexMap question order lost: {raw}");
        let high_pos = raw.find("\"high\"").unwrap();
        let low_pos = raw.find("\"low\"").unwrap();
        assert!(high_pos < low_pos, "IndexMap criteria order lost: {raw}");

        let v: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["questions"]["z_helmet"]["type"], "noul");
        assert_eq!(v["questions"]["a_severity"]["type"], "choice");
        assert_eq!(v["questions"]["clarity"]["type"], "score");
        assert_eq!(v["images"][0], "data:image/jpeg;base64,BBBB");
        assert_eq!(v["images"][1]["mime_type"], "image/png");
    }

    #[test]
    fn test_d1_decision_request_serialization() {
        let req = DecisionRequest {
            backend_id: Some("builtin-decision-d1-2b".into()),
            model: None,
            state: Value::Null,
            questions: IndexMap::from([
                (
                    "tags".into(),
                    DecisionQuestion::Choice {
                        instructions: "Select tags".into(),
                        criteria: IndexMap::from([
                            ("ppe".into(), "PPE".into()),
                            ("fire".into(), "Fire".into()),
                        ]),
                        multiple: true,
                    },
                ),
                (
                    "count".into(),
                    DecisionQuestion::Number {
                        instructions: "How many people?".into(),
                        range: [0.0, 20.0],
                        step: Some(1.0),
                        unit: Some("people".into()),
                    },
                ),
                (
                    "helmet".into(),
                    DecisionQuestion::Box {
                        instructions: "Helmet location".into(),
                    },
                ),
                (
                    "workers".into(),
                    DecisionQuestion::Boxes {
                        instructions: "Workers".into(),
                        max: Some(6),
                    },
                ),
            ]),
            images: vec![DecisionImageInput::from(
                "data:image/jpeg;base64,DDDD".to_string(),
            )],
            temperature: None,
            score_readout: Some("median".into()),
            abstain_below: Some(0.3),
            set_size: Some(2),
            priority: None,
            timeout_secs: None,
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["questions"]["tags"]["multiple"], true);
        assert_eq!(v["questions"]["count"]["type"], "number");
        assert_eq!(v["questions"]["count"]["range"], json!([0.0, 20.0]));
        assert_eq!(v["questions"]["helmet"]["type"], "box");
        assert_eq!(v["questions"]["workers"]["max"], 6);
        assert_eq!(v["score_readout"], "median");
        assert!((v["abstain_below"].as_f64().unwrap() - 0.3).abs() < 1e-6);
        assert_eq!(v["set_size"], 2);
    }

    #[test]
    fn test_decision_response_typed_answer_all_primitives() {
        let resp = DecisionResponse {
            id: Some("r1".into()),
            model: "d1-2b".into(),
            answers: IndexMap::from([
                (
                    "n".into(),
                    json!({ "type": "noul", "noul": 0.9, "certainty": 0.8 }),
                ),
                (
                    "c1".into(),
                    json!({ "type": "choice", "choice": "a", "probabilities": { "a": 0.9, "b": 0.1 }, "confidence": 0.8 }),
                ),
                (
                    "cm".into(),
                    json!({ "type": "choice", "choices": ["a"], "probabilities": { "a": 0.9, "b": 0.15 } }),
                ),
                (
                    "s".into(),
                    json!({ "type": "score", "score": 1.0, "probabilities": { "0": 0.1, "1": 0.8, "2": 0.1 }, "legend": { "0": "lo", "1": "mid", "2": "hi" } }),
                ),
                (
                    "num".into(),
                    json!({ "type": "number", "number": 4.0, "interval": [3.0, 5.0], "unit": "boxes" }),
                ),
                (
                    "b".into(),
                    json!({ "type": "box", "box": { "top": 0.1, "bottom": 0.4, "left": 0.2, "right": 0.6 }, "found": 0.95, "confidence": 0.82 }),
                ),
                (
                    "bs".into(),
                    json!({ "type": "boxes", "boxes": [], "count": 0, "at_least": false, "presence": [0.1] }),
                ),
            ]),
            usage: None,
            latency_ms: 12,
        };
        assert!((resp.typed_answer("n").unwrap().certainty() - 0.8).abs() < 1e-5);
        assert!(
            matches!(resp.typed_answer("c1"), Some(DecisionAnswer::Choice { choice, choices: None, .. }) if choice == "a")
        );
        assert!((resp.typed_answer("cm").unwrap().certainty() - 0.7).abs() < 1e-5);
        assert!(
            matches!(resp.typed_answer("s"), Some(DecisionAnswer::Score { score, .. }) if (score - 1.0).abs() < 1e-5)
        );
        assert_eq!(resp.typed_answer("num").unwrap().certainty(), 0.0);
        assert!((resp.typed_answer("b").unwrap().certainty() - 0.82).abs() < 1e-5);
        assert!((resp.typed_answer("bs").unwrap().certainty() - 0.8).abs() < 1e-5);
    }

    #[test]
    fn test_decision_image_data_url_roundtrip() {
        let img = DecisionImage::from_data_url("data:image/jpeg;base64,YWJj").unwrap();
        assert_eq!(img.mime_type, "image/jpeg");
        assert_eq!(img.data, "YWJj");
        assert_eq!(img.to_data_url(), "data:image/jpeg;base64,YWJj");
        assert!(DecisionImage::from_data_url("not-a-data-url").is_none());
    }

    #[test]
    fn test_backend_filter_omits_none() {
        let f = BackendFilter {
            role: Some("decision".into()),
            supports_completion: Some(false),
            ..Default::default()
        };
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(
            v,
            json!({ "role": "decision", "supports_completion": false })
        );
    }

    #[test]
    fn test_complete_request_json_fields_serialization() {
        let req_default = CompleteRequest {
            message: "Describe".into(),
            ..Default::default()
        };
        let v_default = serde_json::to_value(&req_default).unwrap();
        assert!(v_default.get("json_mode").is_none());
        assert!(v_default.get("json_schema").is_none());

        let schema = json!({
            "type": "object",
            "properties": { "has_cat": { "type": "boolean" } },
            "required": ["has_cat"]
        });
        let req_json = CompleteRequest {
            message: "Inspect".into(),
            json_mode: Some(true),
            json_schema: Some(schema.clone()),
            ..Default::default()
        };
        let v_json = serde_json::to_value(&req_json).unwrap();
        assert_eq!(v_json["json_mode"], true);
        assert_eq!(v_json["json_schema"], schema);
    }

    #[test]
    fn test_decision_request_priority_serialization() {
        let default_req = DecisionRequest::default();
        let v_default = serde_json::to_value(&default_req).unwrap();
        assert_eq!(v_default["state"], Value::Null);
        assert_eq!(v_default["questions"], json!({}));
        for omitted in [
            "backend_id",
            "model",
            "images",
            "temperature",
            "score_readout",
            "abstain_below",
            "set_size",
            "priority",
            "timeout_secs",
        ] {
            assert!(
                v_default.get(omitted).is_none(),
                "expected '{omitted}' to be omitted from default DecisionRequest"
            );
        }

        let req = DecisionRequest {
            priority: Some("background".into()),
            ..Default::default()
        };
        let v = serde_json::to_value(&req).unwrap();
        assert_eq!(v["priority"], "background");
    }
}

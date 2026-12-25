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
}

/// Response payload from `llm_complete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompleteResponse {
    pub text: String,
    pub model: String,
}

/// One typed question inside an `llm_decision` (`/v1/systemone`) request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DecisionQuestion {
    /// Binary yes/no probability question (`noul` = P(yes) in `0.0..=1.0`).
    Noul {
        instructions: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        criteria: Option<IndexMap<String, String>>,
    },
    /// Categorical selection among named options.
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
        let rest = url.trim().strip_prefix("data:")?;
        let (meta, data) = rest.split_once(',')?;
        let mime_type = meta.strip_suffix(";base64").unwrap_or(meta).trim();
        if mime_type.is_empty() || data.trim().is_empty() {
            return None;
        }
        Some(Self {
            data: data.trim().to_string(),
            mime_type: mime_type.to_string(),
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
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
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
            timeout_secs: Some(30),
        };
        let raw = serde_json::to_string(&req).unwrap();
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
}

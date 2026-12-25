//! HTTP client for `/v1/systemone` decision engines (`llama-server`,
//! `neomind-rkllm-server`, and compatible remote servers).

use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use neomind_core::decision::{
    DecisionAnswer, DecisionCapabilities, DecisionError, DecisionImage, DecisionQuestion,
    DecisionRequest, DecisionResponse, DecisionRuntime, DecisionUsage, IndexMap,
};
use serde::{Deserialize, Serialize};

/// Default request timeout for System One calls (covers RK3572 3-question
/// multimodal on-demand Vision runs, which measure ~4.4-4.7s on board).
pub const DEFAULT_SYSTEMONE_TIMEOUT: Duration = Duration::from_secs(15);
/// Default max dimension when downscaling images before sending via top-level `files`.
pub const DEFAULT_SYSTEMONE_MAX_IMAGE_DIM: u32 = 672;

/// Configuration for [`SystemOneClient`].
#[derive(Debug, Clone)]
pub struct SystemOneConfig {
    pub endpoint: String,
    pub model: String,
    pub api_key: Option<String>,
    pub timeout: Duration,
    pub max_image_dim: u32,
    pub capabilities: DecisionCapabilities,
}

impl SystemOneConfig {
    pub fn new(endpoint: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            endpoint: endpoint.into(),
            model: model.into(),
            api_key: None,
            timeout: DEFAULT_SYSTEMONE_TIMEOUT,
            max_image_dim: DEFAULT_SYSTEMONE_MAX_IMAGE_DIM,
            capabilities: DecisionCapabilities::default(),
        }
    }
}

/// Client speaking the upstream `llama.cpp` `/v1/systemone` wire protocol.
///
/// Multi-question batching is ALWAYS sent in one HTTP POST so multimodal
/// servers encode attached images once and reuse features across fields.
pub struct SystemOneClient {
    config: SystemOneConfig,
    http: reqwest::Client,
}

impl SystemOneClient {
    pub fn new(config: SystemOneConfig) -> Result<Self, DecisionError> {
        let http = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|e| DecisionError::Unavailable(e.to_string()))?;
        Ok(Self { config, http })
    }

    fn base_url(&self) -> &str {
        normalize_endpoint(&self.config.endpoint)
    }
}

fn prepare_file_url(img: &DecisionImage, max_image_dim: u32) -> String {
    if max_image_dim == 0 {
        return img.to_data_url();
    }
    let raw_url = img.to_data_url();
    let Some(parsed) = crate::image_utils::parse_data_image_url(&raw_url) else {
        return raw_url;
    };
    let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(parsed.base64) else {
        return raw_url;
    };
    let (final_bytes, mime) =
        crate::image_utils::resize_image_if_needed(bytes, parsed.mime_type, max_image_dim);
    let b64 = base64::engine::general_purpose::STANDARD.encode(&final_bytes);
    format!("data:{mime};base64,{b64}")
}

fn normalize_endpoint(endpoint: &str) -> &str {
    let trimmed = endpoint.trim().trim_end_matches('/');
    trimmed.strip_suffix("/v1").unwrap_or(trimmed)
}

#[derive(Debug, Serialize)]
struct WireRequest<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a str>,
    state: &'a serde_json::Value,
    questions: &'a IndexMap<String, DecisionQuestion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    files: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct WireResponse {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default, alias = "results")]
    answers: IndexMap<String, serde_json::Value>,
    #[serde(default)]
    usage: Option<DecisionUsage>,
}

fn parse_wire_answer(
    key: &str,
    value: serde_json::Value,
    question: Option<&DecisionQuestion>,
) -> Result<DecisionAnswer, DecisionError> {
    if value.get("type").is_some() {
        return serde_json::from_value(value).map_err(|e| {
            DecisionError::InvalidResponse(format!("answer '{key}' invalid typed payload: {e}"))
        });
    }
    // Compatibility fallback for servers returning untagged objects (e.g. `results` alias).
    let Some(obj) = value.as_object() else {
        return Err(DecisionError::InvalidResponse(format!(
            "answer '{key}' is not a JSON object"
        )));
    };
    if let Some(n) = obj.get("noul").and_then(|v| v.as_f64()) {
        return Ok(DecisionAnswer::Noul { noul: n as f32 });
    }
    if let Some(score) = obj.get("score").and_then(|v| v.as_f64()) {
        let is_noul = matches!(question, Some(DecisionQuestion::Noul { .. }));
        if is_noul {
            return Ok(DecisionAnswer::Noul { noul: score as f32 });
        }
        let probabilities = obj
            .get("probabilities")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| DecisionError::InvalidResponse(e.to_string()))?
            .unwrap_or_default();
        let legend = obj
            .get("legend")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|e| DecisionError::InvalidResponse(e.to_string()))?
            .unwrap_or_default();
        let confidence = obj
            .get("confidence")
            .and_then(|v| v.as_f64())
            .map(|v| v as f32);
        return Ok(DecisionAnswer::Score {
            score: score as f32,
            probabilities,
            legend,
            confidence,
        });
    }
    let choice = obj
        .get("choice")
        .or_else(|| obj.get("answer"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            DecisionError::InvalidResponse(format!(
                "answer '{key}' missing type/choice/noul/score field"
            ))
        })?
        .to_string();
    let probabilities = obj
        .get("probabilities")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|e| DecisionError::InvalidResponse(e.to_string()))?
        .unwrap_or_default();
    let confidence = obj
        .get("confidence")
        .and_then(|v| v.as_f64())
        .map(|v| v as f32);
    Ok(DecisionAnswer::Choice {
        choice,
        probabilities,
        confidence,
    })
}

#[async_trait]
impl DecisionRuntime for SystemOneClient {
    async fn decide(&self, req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
        if req.questions.is_empty() {
            return Err(DecisionError::InvalidRequest(
                "questions must not be empty".to_string(),
            ));
        }
        let files: Vec<String> = if !req.images.is_empty() && self.config.max_image_dim > 0 {
            let images = req.images;
            let max_dim = self.config.max_image_dim;
            tokio::task::spawn_blocking(move || {
                images
                    .iter()
                    .map(|img| prepare_file_url(img, max_dim))
                    .collect::<Vec<String>>()
            })
            .await
            .map_err(|e| DecisionError::Unavailable(format!("image resize task failed: {e}")))?
        } else {
            req.images
                .iter()
                .map(|img| prepare_file_url(img, self.config.max_image_dim))
                .collect()
        };
        let model_override = req
            .model
            .as_deref()
            .filter(|m| !m.trim().is_empty())
            .or_else(|| {
                (!self.config.model.trim().is_empty()).then_some(self.config.model.as_str())
            });
        let payload = WireRequest {
            model: model_override,
            state: &req.state,
            questions: &req.questions,
            files,
            temperature: req.temperature,
        };
        let req_timeout = req
            .timeout_ms
            .filter(|&ms| ms > 0)
            .map(Duration::from_millis)
            .unwrap_or(self.config.timeout);
        let url = format!("{}/v1/systemone", self.base_url());
        let mut builder = self.http.post(&url).timeout(req_timeout).json(&payload);
        if let Some(key) = self.config.api_key.as_deref().filter(|k| !k.is_empty()) {
            builder = builder.bearer_auth(key);
        }

        let start = Instant::now();
        let resp = builder.send().await.map_err(|e| {
            if e.is_timeout() {
                DecisionError::Timeout(req_timeout.as_millis() as u64)
            } else {
                DecisionError::Unavailable(e.to_string())
            }
        })?;
        let status = resp.status();
        let body = resp
            .text()
            .await
            .map_err(|e| DecisionError::InvalidResponse(e.to_string()))?;
        let latency_ms = start.elapsed().as_millis() as u64;

        if status == reqwest::StatusCode::NOT_IMPLEMENTED {
            return Err(DecisionError::UnsupportedModel(body));
        }
        if !status.is_success() {
            return Err(DecisionError::Http {
                status: status.as_u16(),
                body,
            });
        }

        let wire: WireResponse = serde_json::from_str(&body)
            .map_err(|e| DecisionError::InvalidResponse(format!("malformed JSON: {e}")))?;
        let mut answers = IndexMap::new();
        for (k, v) in wire.answers {
            let parsed = parse_wire_answer(&k, v, req.questions.get(&k))?;
            answers.insert(k, parsed);
        }
        Ok(DecisionResponse {
            id: wire.id,
            model: wire.model.unwrap_or_else(|| self.config.model.clone()),
            answers,
            usage: wire.usage,
            latency_ms,
        })
    }

    fn capabilities(&self) -> DecisionCapabilities {
        self.config.capabilities.clone()
    }

    fn model_name(&self) -> &str {
        &self.config.model
    }
}

/// Outcome of probing `GET {endpoint}/v1/models` for `/v1/systemone` capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionProbeOutcome {
    /// Server responded with valid JSON advertising `"decisions"` output modality.
    Supported(DecisionCapabilities),
    /// Server responded 200 with a JSON object that does NOT advertise `"decisions"`.
    Unsupported,
    /// Server was unreachable, returned non-200, or returned malformed/non-object JSON.
    Unreachable,
}

/// Probe `GET {endpoint}/v1/models` using a caller-supplied HTTP client (allowing
/// SSRF-hardened clients with DNS pinning and proxy policy control).
pub async fn probe_decision_capabilities_with_client(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: Option<&str>,
) -> DecisionProbeOutcome {
    let url = format!("{}/v1/models", normalize_endpoint(endpoint));
    let mut req = client.get(&url);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    let Ok(resp) = req.send().await else {
        return DecisionProbeOutcome::Unreachable;
    };
    if !resp.status().is_success() {
        return DecisionProbeOutcome::Unreachable;
    }
    let Ok(json) = resp.json::<serde_json::Value>().await else {
        return DecisionProbeOutcome::Unreachable;
    };
    if !json.is_object() {
        return DecisionProbeOutcome::Unreachable;
    }
    match parse_models_decision_capabilities(&json) {
        Some(caps) => DecisionProbeOutcome::Supported(caps),
        None => DecisionProbeOutcome::Unsupported,
    }
}

/// Probe `GET {endpoint}/v1/models` to detect `/v1/systemone` capability.
///
/// Upstream `llama-server` reports decision support under
/// `data[].architecture.output_modalities` (NOT `/props`), where presence of
/// `"decisions"` enables `/v1/systemone` and absence of `"text"` marks the
/// backend as `decision_only`.
pub async fn probe_decision_capabilities(
    endpoint: &str,
    api_key: Option<&str>,
) -> Option<DecisionCapabilities> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    match probe_decision_capabilities_with_client(&client, endpoint, api_key).await {
        DecisionProbeOutcome::Supported(caps) => Some(caps),
        DecisionProbeOutcome::Unsupported | DecisionProbeOutcome::Unreachable => None,
    }
}

/// Pure parser for `GET /v1/models` JSON payloads.
pub fn parse_models_decision_capabilities(
    payload: &serde_json::Value,
) -> Option<DecisionCapabilities> {
    let data = payload.get("data")?.as_array()?;
    for entry in data {
        let Some(arch) = entry.get("architecture") else {
            continue;
        };
        let out_mods: Vec<&str> = arch
            .get("output_modalities")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        if !out_mods
            .iter()
            .any(|m| m.eq_ignore_ascii_case("decisions") || m.eq_ignore_ascii_case("decision"))
        {
            continue;
        }
        let has_text = out_mods.iter().any(|m| m.eq_ignore_ascii_case("text"));
        let in_mods: Vec<&str> = arch
            .get("input_modalities")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        let supports_vision = in_mods
            .iter()
            .any(|m| m.eq_ignore_ascii_case("image") || m.eq_ignore_ascii_case("vision"))
            || entry
                .get("meta")
                .and_then(|m| m.get("modalities"))
                .and_then(|m| m.get("vision"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        let max_ctx = entry
            .get("meta")
            .and_then(|m| m.get("n_ctx").or_else(|| m.get("n_ctx_train")))
            .or_else(|| entry.get("context_length"))
            .and_then(|v| v.as_u64())
            .map(|v| v as usize);
        return Some(DecisionCapabilities {
            decision_only: !has_text,
            supports_vision,
            max_ctx,
            primitives: vec![
                "noul".to_string(),
                "choice".to_string(),
                "score".to_string(),
            ],
        });
    }
    None
}

/// Authoritative RKNN3 server detection from `/props` metadata fields and model
/// file extension rules (`.rknn` / `.rkllm`), independent of display model names.
///
/// Hosted in `systemone` (compiled unconditionally) and re-exported by
/// `llamacpp` so both feature-gated chat probing and `/v1/systemone` probing
/// share one source of truth.
pub fn is_rknn3_props_fields(
    runtime: Option<&str>,
    build_info: Option<&str>,
    model_path: Option<&str>,
    default_model: Option<&str>,
) -> bool {
    if runtime.is_some_and(|r| r.trim().eq_ignore_ascii_case("rknn3")) {
        return true;
    }
    if build_info.is_some_and(|b| {
        let lower = b.to_ascii_lowercase();
        lower.contains("neomind-rkllm-server") || lower.contains("(rknn3)")
    }) {
        return true;
    }
    [model_path, default_model]
        .into_iter()
        .flatten()
        .any(|path| {
            let lower = path.trim().to_ascii_lowercase();
            lower.ends_with(".rknn") || lower.ends_with(".rkllm")
        })
}

/// Pure parser for `GET /props` JSON payloads to detect RKNN3 servers.
pub fn parse_props_is_rknn3(payload: &serde_json::Value) -> bool {
    is_rknn3_props_fields(
        payload.get("runtime").and_then(|v| v.as_str()),
        payload.get("build_info").and_then(|v| v.as_str()),
        payload.get("model_path").and_then(|v| v.as_str()),
        payload
            .get("default_generation_settings")
            .and_then(|s| s.get("model"))
            .and_then(|v| v.as_str()),
    )
}

/// Probe `GET {endpoint}/props` using a caller-supplied HTTP client to detect
/// whether an external `/v1/systemone` server is backed by `neomind-rkllm-server`.
pub async fn probe_props_is_rknn3_with_client(
    client: &reqwest::Client,
    endpoint: &str,
    api_key: Option<&str>,
) -> Option<bool> {
    let url = format!("{}/props", normalize_endpoint(endpoint));
    let mut req = client.get(&url);
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(key);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let json: serde_json::Value = resp.json().await.ok()?;
    if !json.is_object() {
        return None;
    }
    Some(parse_props_is_rknn3(&json))
}

/// Lightweight fail-open probe of `GET {endpoint}/props` to detect whether an
/// external `/v1/systemone` server is backed by `neomind-rkllm-server` (RKNN3).
pub async fn probe_props_is_rknn3(endpoint: &str, api_key: Option<&str>) -> Option<bool> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()
        .ok()?;
    probe_props_is_rknn3_with_client(&client, endpoint, api_key).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_server(
        status_line: &'static str,
        resp_body: String,
    ) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16384];
            let n = sock.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            let _ = tx.send(req_text);
            let http = format!(
                "HTTP/1.1 {status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            let _ = sock.write_all(http.as_bytes()).await;
        });
        (format!("http://{addr}"), rx)
    }

    #[test]
    fn parse_models_detects_decision_only_vs_hybrid_vs_text() {
        let decision_only = serde_json::json!({
            "data": [{
                "id": "intern-decision-0.8b",
                "architecture": {
                    "input_modalities": ["text", "image"],
                    "output_modalities": ["decisions"]
                },
                "meta": { "n_ctx_train": 4096 }
            }]
        });
        let cap = parse_models_decision_capabilities(&decision_only).unwrap();
        assert!(cap.decision_only);
        assert!(cap.supports_vision);
        assert_eq!(cap.max_ctx, Some(4096));

        let hybrid = serde_json::json!({
            "data": [{
                "id": "hybrid-model",
                "architecture": {
                    "input_modalities": ["text"],
                    "output_modalities": ["text", "decisions"]
                }
            }]
        });
        let hcap = parse_models_decision_capabilities(&hybrid).unwrap();
        assert!(!hcap.decision_only);
        assert!(!hcap.supports_vision);

        let text_only = serde_json::json!({
            "data": [{
                "id": "spark-1.7b",
                "architecture": {
                    "input_modalities": ["text"],
                    "output_modalities": ["text"]
                }
            }]
        });
        assert!(parse_models_decision_capabilities(&text_only).is_none());
    }

    #[tokio::test]
    async fn systemone_sends_single_batched_request_with_top_level_files() {
        let body = serde_json::json!({
            "id": "sysone-1",
            "model": "intern-decision-0.8b",
            "answers": {
                "is_alert": { "type": "noul", "noul": 0.925 },
                "route": {
                    "type": "choice",
                    "choice": "device",
                    "probabilities": { "device": 0.9, "chat": 0.1 },
                    "confidence": 0.8
                },
                "severity": {
                    "type": "score",
                    "score": 2.4,
                    "probabilities": { "0": 0.0, "1": 0.1, "2": 0.4, "3": 0.5 },
                    "legend": { "0": "ok", "1": "low", "2": "high", "3": "crit" },
                    "confidence": 0.72
                }
            },
            "usage": { "input_tokens": 120, "output_tokens": 0 }
        })
        .to_string();
        let (ep, rx) = spawn_mock_server("200 OK", body).await;
        let client =
            SystemOneClient::new(SystemOneConfig::new(ep, "intern-decision-0.8b")).unwrap();
        let req = DecisionRequest {
            model: None,
            state: serde_json::json!({"temp": 68.5}),
            questions: IndexMap::from([
                (
                    "is_alert".to_string(),
                    DecisionQuestion::Noul {
                        instructions: "alert?".to_string(),
                        criteria: None,
                    },
                ),
                (
                    "route".to_string(),
                    DecisionQuestion::Choice {
                        instructions: "domain?".to_string(),
                        criteria: IndexMap::from([
                            ("device".to_string(), "iot".to_string()),
                            ("chat".to_string(), "qa".to_string()),
                        ]),
                    },
                ),
                (
                    "severity".to_string(),
                    DecisionQuestion::Score {
                        instructions: "sev?".to_string(),
                        criteria: vec!["ok".into(), "low".into(), "high".into(), "crit".into()],
                    },
                ),
            ]),
            images: vec![DecisionImage {
                data: "aGVsbG8=".to_string(),
                mime_type: "image/jpeg".to_string(),
            }],
            temperature: None,
            timeout_ms: None,
        };

        let resp = client.decide(req).await.unwrap();
        let raw_req = rx.await.unwrap();
        assert!(raw_req.starts_with("POST /v1/systemone HTTP/1.1"));
        assert!(raw_req.contains("\"files\":[\"data:image/jpeg;base64,aGVsbG8=\"]"));
        assert_eq!(resp.answers.len(), 3);
        assert!((resp.answers["is_alert"].certainty() - 0.85).abs() < 1e-4);
        assert!((resp.answers["route"].certainty() - 0.8).abs() < 1e-4);
        assert!((resp.answers["severity"].certainty() - 0.72).abs() < 1e-4);
        assert_eq!(resp.usage.unwrap().output_tokens, 0);
    }

    #[tokio::test]
    async fn systemone_accepts_results_alias_and_maps_501() {
        let alias_body = serde_json::json!({
            "id": "sysone-2",
            "model": "kev-4b",
            "results": {
                "route": {
                    "answer": "technical",
                    "probabilities": { "billing": 0.05, "technical": 0.95 }
                }
            }
        })
        .to_string();
        let (ep1, _) = spawn_mock_server("200 OK", alias_body).await;
        let c1 = SystemOneClient::new(SystemOneConfig::new(ep1, "kev-4b")).unwrap();
        let r = c1
            .decide(DecisionRequest {
                model: None,
                state: serde_json::json!("timeout"),
                questions: IndexMap::from([(
                    "route".to_string(),
                    DecisionQuestion::Choice {
                        instructions: "pick".to_string(),
                        criteria: IndexMap::from([
                            ("billing".to_string(), "pay".to_string()),
                            ("technical".to_string(), "tech".to_string()),
                        ]),
                    },
                )]),
                images: vec![],
                temperature: None,
                timeout_ms: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            &r.answers["route"],
            DecisionAnswer::Choice { choice, .. } if choice == "technical"
        ));

        let (ep2, _) =
            spawn_mock_server("501 Not Implemented", "not a decision model".into()).await;
        let c2 = SystemOneClient::new(SystemOneConfig::new(ep2, "plain")).unwrap();
        let err = c2
            .decide(DecisionRequest {
                model: None,
                state: serde_json::json!("x"),
                questions: IndexMap::from([(
                    "q".to_string(),
                    DecisionQuestion::Noul {
                        instructions: "yes?".to_string(),
                        criteria: None,
                    },
                )]),
                images: vec![],
                temperature: None,
                timeout_ms: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, DecisionError::UnsupportedModel(_)));
    }

    #[test]
    fn parse_models_detects_vision_from_meta_modalities() {
        let payload = serde_json::json!({
            "data": [{
                "id": "Intern-Decision-0.8B",
                "architecture": { "output_modalities": ["decisions"] },
                "meta": {
                    "n_ctx_train": 4096,
                    "modalities": { "vision": true, "audio": false }
                }
            }]
        });
        let caps = parse_models_decision_capabilities(&payload).expect("decision caps");
        assert!(caps.decision_only);
        assert!(caps.supports_vision);
        assert_eq!(caps.max_ctx, Some(4096));
    }

    #[test]
    fn parse_models_prefers_runtime_n_ctx_over_n_ctx_train() {
        let payload = serde_json::json!({
            "data": [{
                "id": "d1-2b-decision",
                "architecture": { "output_modalities": ["decisions"] },
                "meta": {
                    "n_ctx": 4096,
                    "n_ctx_train": 128000
                }
            }]
        });
        let caps = parse_models_decision_capabilities(&payload).expect("decision caps");
        assert_eq!(caps.max_ctx, Some(4096));
    }

    #[test]
    fn parse_models_handles_real_b12977_vllm_d3_lite_payload() {
        let payload = serde_json::json!({
            "models": [{
                "name": "/models/vllm-d3-lite-Q8_0.gguf",
                "model": "/models/vllm-d3-lite-Q8_0.gguf",
                "type": "model",
                "capabilities": ["completion", "multimodal"]
            }],
            "object": "list",
            "data": [{
                "id": "/models/vllm-d3-lite-Q8_0.gguf",
                "aliases": ["/models/vllm-d3-lite-Q8_0.gguf"],
                "tags": [],
                "object": "model",
                "architecture": {
                    "input_modalities": ["text", "image", "video"],
                    "output_modalities": ["decisions"]
                },
                "created": 1798116316,
                "owned_by": "llamacpp",
                "meta": {
                    "vocab_type": 2,
                    "n_vocab": 248320,
                    "n_ctx": 4096,
                    "n_ctx_train": 262144,
                    "n_embd": 1024,
                    "n_params": 1006672704,
                    "size": 1071054080,
                    "ftype": "Q8_0"
                }
            }]
        });
        let caps = parse_models_decision_capabilities(&payload).expect("decision caps");
        assert!(caps.decision_only);
        assert!(caps.supports_vision);
        assert_eq!(caps.max_ctx, Some(4096));
    }

    #[tokio::test]
    async fn systemone_preserves_question_and_criteria_order_on_wire() {
        let body = serde_json::json!({
            "id": "sysone-order",
            "model": "intern-decision-0.8b",
            "answers": {
                "route": {
                    "type": "choice",
                    "choice": "zeta",
                    "probabilities": { "zeta": 0.7, "alpha": 0.2, "middle": 0.1 }
                }
            }
        })
        .to_string();
        let (ep, rx) = spawn_mock_server("200 OK", body).await;
        let client =
            SystemOneClient::new(SystemOneConfig::new(ep, "intern-decision-0.8b")).unwrap();
        let mut criteria = IndexMap::new();
        criteria.insert("zeta".to_string(), "z".to_string());
        criteria.insert("alpha".to_string(), "a".to_string());
        criteria.insert("middle".to_string(), "m".to_string());
        let mut questions = IndexMap::new();
        questions.insert(
            "z_question".to_string(),
            DecisionQuestion::Choice {
                instructions: "pick".to_string(),
                criteria,
            },
        );
        questions.insert(
            "a_question".to_string(),
            DecisionQuestion::Noul {
                instructions: "ok?".to_string(),
                criteria: None,
            },
        );
        let _ = client
            .decide(DecisionRequest {
                model: None,
                state: serde_json::json!("order check"),
                questions,
                images: vec![],
                temperature: None,
                timeout_ms: None,
            })
            .await
            .unwrap();
        let raw_req = rx.await.unwrap();
        let zq = raw_req.find("\"z_question\"").unwrap();
        let aq = raw_req.find("\"a_question\"").unwrap();
        assert!(zq < aq, "question order lost on wire: {raw_req}");
        let z = raw_req.find("\"zeta\"").unwrap();
        let a = raw_req.find("\"alpha\"").unwrap();
        let m = raw_req.find("\"middle\"").unwrap();
        assert!(z < a && a < m, "criteria order lost on wire: {raw_req}");
    }

    #[tokio::test]
    async fn systemone_ignores_extra_fields_on_noul_answers() {
        let body = serde_json::json!({
            "model": "intern-decision-0.8b",
            "answers": {
                "loaded": {
                    "type": "noul",
                    "noul": 0.91,
                    "confidence": 0.91,
                    "decision": "yes",
                    "probabilities": { "yes": 0.91, "no": 0.09 },
                    "source": "local"
                }
            }
        })
        .to_string();
        let (ep, _) = spawn_mock_server("200 OK", body).await;
        let client =
            SystemOneClient::new(SystemOneConfig::new(ep, "intern-decision-0.8b")).unwrap();
        let resp = client
            .decide(DecisionRequest {
                model: None,
                state: serde_json::json!("check"),
                questions: IndexMap::from([(
                    "loaded".into(),
                    DecisionQuestion::Noul {
                        instructions: "loaded?".into(),
                        criteria: None,
                    },
                )]),
                images: vec![],
                temperature: None,
                timeout_ms: None,
            })
            .await
            .unwrap();
        assert!(matches!(
            resp.answers["loaded"],
            DecisionAnswer::Noul { noul } if (noul - 0.91).abs() < 1e-4
        ));
    }

    #[test]
    fn parse_props_is_rknn3_matches_rkllm_server_and_rejects_standard_llama() {
        let rk_props = serde_json::json!({
            "runtime": "rknn3",
            "mode": "decision",
            "build_info": "neomind-rkllm-server 0.5.6 (rknn3)"
        });
        assert!(parse_props_is_rknn3(&rk_props));

        let rk_by_ext = serde_json::json!({
            "default_generation_settings": {
                "model": "/userdata/models/intern-decision.rknn"
            }
        });
        assert!(parse_props_is_rknn3(&rk_by_ext));

        let llama_props = serde_json::json!({
            "build_info": "b12977-abcdef",
            "default_generation_settings": {
                "model": "/models/Qwen3.5-4B-Q4_K_M.gguf"
            }
        });
        assert!(!parse_props_is_rknn3(&llama_props));
    }
}

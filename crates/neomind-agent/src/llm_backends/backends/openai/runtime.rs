//! `runtime` — split from the former openai.rs monolith.

use super::*;

use std::pin::Pin;

use std::sync::{Arc, RwLock};

use std::time::{Duration, Instant};

use futures::{Stream, StreamExt};

use reqwest::Client;

use neomind_core::llm::backend::{
    BackendMetrics, EventStreamChunk, FinishReason, LlmError, LlmInput, LlmOutput, LlmRuntime,
    StreamEvent, ThinkingEffort, TokenUsage,
};

use neomind_core::message::{Content, ContentPart, ImageDetail, Message, MessageRole};

use crate::llm_backends::backends::think_filter::{GRACE_CHARS, ThinkContentFilter};
use crate::llm_backends::rate_limited_client::{ProviderRateLimits, RateLimitedClient};

use crate::llm_backends::text_tool_calls;

fn content_grace_for_params(params: &neomind_core::llm::backend::GenerationParams) -> usize {
    let disabled = matches!(params.thinking_effort, Some(ThinkingEffort::None))
        || (params.thinking_effort.is_none() && params.thinking_enabled == Some(false));
    if disabled { GRACE_CHARS } else { 0 }
}

fn filter_content_with_grace(raw: &str, content_grace: usize) -> (String, String) {
    let mut filter = ThinkContentFilter::with_grace(content_grace);
    let (mut repaired_thinking, mut clean_content) = filter.feed(raw);
    let (more_thinking, more_content) = filter.finish();
    repaired_thinking.push_str(&more_thinking);
    clean_content.push_str(&more_content);
    filter.log_stats();
    (repaired_thinking, clean_content)
}

async fn emit_filtered_pair(
    tx: &tokio::sync::mpsc::Sender<EventStreamChunk>,
    repaired: String,
    visible: String,
    mut acc_visible: Option<&mut String>,
) {
    if !repaired.is_empty() {
        let _ = tx.send(Ok(StreamEvent::Thinking(repaired))).await;
    }
    if !visible.is_empty() {
        if let Some(ref mut acc) = acc_visible {
            acc.push_str(&visible);
        }
        let _ = tx.send(Ok(StreamEvent::Text(visible))).await;
    }
}

fn stream_connect_error_to_llm_error(
    err: crate::llm_backends::backends::StreamConnectError,
) -> Option<LlmError> {
    use crate::llm_backends::backends::StreamConnectError;
    match err {
        StreamConnectError::HttpStatus {
            status: reqwest::StatusCode::TOO_MANY_REQUESTS,
            body,
        } => {
            tracing::warn!(
                "Rate limited (429) response body: {}",
                &body[..body.floor_char_boundary(500)]
            );
            Some(LlmError::Generation("Rate limited by API".to_string()))
        }
        StreamConnectError::HttpStatus { status, body } => Some(LlmError::Api {
            status: status.as_u16(),
            body,
        }),
        StreamConnectError::Network(msg) => Some(LlmError::Network(msg)),
        StreamConnectError::HeaderTimeout => {
            Some(LlmError::Timeout(stream_header_timeout().as_secs().max(1)))
        }
        StreamConnectError::LoadingTimedOut => {
            Some(LlmError::Generation("Model still loading".to_string()))
        }
        StreamConnectError::Cancelled => None,
    }
}

fn stream_header_timeout() -> std::time::Duration {
    // Edge deployments can pair the platform with slow local backends
    // (llama.cpp on shared GPUs); the previous hard-coded 30s silently
    // failed those requests the moment a decision-layer hint lengthened
    // the prompt. NEOMIND_STREAM_HEADER_TIMEOUT_MS overrides.
    std::env::var("NEOMIND_STREAM_HEADER_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(std::time::Duration::from_millis)
        .unwrap_or(std::time::Duration::from_secs(30))
}

fn is_openai_completion_tokens_model(model: &str) -> bool {
    let m = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    m == "o1"
        || m.starts_with("o1-")
        || m == "o3"
        || m.starts_with("o3-")
        || m == "o4"
        || m.starts_with("o4-")
        || m == "gpt-5"
        || m.starts_with("gpt-5-")
        || m.starts_with("gpt-5.")
        || m == "gpt-6"
        || m.starts_with("gpt-6-")
        || m.starts_with("gpt-6.")
}

/// Check whether a JSON Schema satisfies OpenAI's `strict: true` structured
/// output rules (every object node declares `additionalProperties: false` and
/// lists every property key in `required`).
fn schema_supports_openai_strict(schema: &serde_json::Value) -> bool {
    // OpenAI Structured Outputs strict mode requires the root schema to be an
    // object with `properties` and `additionalProperties: false`.
    let Some(root) = schema.as_object() else {
        return false;
    };
    let root_is_object = root.get("type").and_then(|v| v.as_str()) == Some("object")
        && root.get("properties").and_then(|v| v.as_object()).is_some();
    if !root_is_object {
        return false;
    }
    schema_node_supports_openai_strict(schema)
}

fn schema_node_supports_openai_strict(schema: &serde_json::Value) -> bool {
    let Some(obj) = schema.as_object() else {
        return true;
    };

    // OpenAI strict mode does not support `oneOf`, `not`, or `patternProperties`.
    if obj.contains_key("oneOf") || obj.contains_key("not") || obj.contains_key("patternProperties")
    {
        return false;
    }

    let is_object = obj.get("type").and_then(|v| v.as_str()) == Some("object")
        || obj
            .get("type")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|t| t.as_str() == Some("object")))
        || obj.contains_key("properties");

    if is_object {
        if obj.get("additionalProperties") != Some(&serde_json::Value::Bool(false)) {
            return false;
        }
        let Some(props) = obj.get("properties").and_then(|v| v.as_object()) else {
            return false;
        };
        let required = obj.get("required").and_then(|v| v.as_array());
        for key in props.keys() {
            let is_req =
                required.is_some_and(|arr| arr.iter().any(|r| r.as_str() == Some(key.as_str())));
            if !is_req {
                return false;
            }
        }
        if !props.values().all(schema_node_supports_openai_strict) {
            return false;
        }
    }

    if let Some(items) = obj.get("items") {
        // OpenAI strict JSON Schema requires a single schema object for `items`,
        // rejecting tuple-validation arrays (`"items": [...]`).
        if items.is_array() || !schema_node_supports_openai_strict(items) {
            return false;
        }
    }

    for key in ["anyOf", "allOf"] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array())
            && !arr.iter().all(schema_node_supports_openai_strict)
        {
            return false;
        }
    }

    for key in ["$defs", "definitions"] {
        if let Some(defs) = obj.get(key).and_then(|v| v.as_object())
            && !defs.values().all(schema_node_supports_openai_strict)
        {
            return false;
        }
    }

    true
}

impl CloudRuntime {
    /// Create a new cloud runtime.
    pub fn new(config: CloudConfig) -> Result<Self, LlmError> {
        // Note: Don't set a global timeout — it kills long-running streaming responses
        // from thinking models that can take many minutes.
        // Instead, we use per-request timeouts only for non-streaming requests.
        // Streaming responses have their own timeout via stream_config.max_stream_duration_secs.
        let http_client = Client::builder()
            .pool_max_idle_per_host(10) // Performance: Keep 10 idle connections for concurrent requests
            .pool_idle_timeout(Duration::from_secs(120)) // Close after 120s idle
            .connect_timeout(Duration::from_secs(10)) // Cloud services: 10s connection timeout
            .http2_keep_alive_interval(Duration::from_secs(30)) // Keep HTTP/2 alive
            .http2_keep_alive_timeout(Duration::from_secs(10)) // Keep-alive timeout
            .build()
            .map_err(|e| LlmError::Network(e.to_string()))?;

        // Configure rate limits based on provider
        let limits = ProviderRateLimits::default();
        let (max_requests, window_duration) = match config.provider {
            CloudProvider::Anthropic => limits.anthropic,
            CloudProvider::OpenAI => limits.openai,
            CloudProvider::Google => limits.google,
            CloudProvider::Grok => (50, Duration::from_secs(60)),
            CloudProvider::Qwen => (100, Duration::from_secs(60)),
            CloudProvider::DeepSeek => (100, Duration::from_secs(60)),
            CloudProvider::GLM => (100, Duration::from_secs(60)),
            CloudProvider::MiniMax => (100, Duration::from_secs(60)),
            CloudProvider::Custom => (10, Duration::from_secs(1)),
        };

        let client =
            RateLimitedClient::with_rate_limits(http_client, max_requests, window_duration);

        let model = config.get_model();

        Ok(Self {
            config,
            client,
            model,
            metrics: Arc::new(RwLock::new(BackendMetrics::default())),
            capabilities_override: None,
        })
    }

    /// Set capabilities override from storage/API detection.
    /// This allows using accurate capabilities from the backend instance storage
    /// instead of name-based heuristics.
    pub fn with_capabilities_override(
        mut self,
        supports_multimodal: bool,
        supports_thinking: bool,
        supports_tools: bool,
        max_context: usize,
    ) -> Self {
        self.capabilities_override = Some(CloudCapabilities {
            supports_multimodal,
            supports_thinking,
            supports_tools,
            max_context,
        });
        self
    }

    /// Convert messages to API format (provider-specific).
    /// For Anthropic, uses their image format. For OpenAI/Google, uses OpenAI-style format.
    pub(crate) fn messages_to_api(&self, messages: &[Message]) -> Vec<ApiMessage> {
        let is_anthropic = matches!(self.config.provider, CloudProvider::Anthropic);
        // Whether this model can accept image input. Image parts in history
        // (e.g. an earlier turn with a vision model, or a previous attachment)
        // are stripped for text-only models — otherwise the API rejects the
        // whole request with `unknown variant image_url, expected text`.
        let can_multimodal = self.supports_multimodal();

        messages
            .iter()
            .map(|msg| {
                let content = match &msg.content {
                    Content::Text(text) => ApiContent::Text(text.clone()),
                    Content::Parts(parts) => {
                        let mut stripped_paths: Vec<String> = Vec::new();
                        let mut api_parts: Vec<ApiContentPart> = parts
                            .iter()
                            .filter_map(|part| match part {
                                ContentPart::Text { text } => {
                                    Some(ApiContentPart::Text { text: text.clone() })
                                }
                                ContentPart::ImageUrl { url, detail } => {
                                    // Drop image parts for text-only models; keep
                                    // durable /api/images/ handles in text (NM-231).
                                    if !can_multimodal {
                                        if let Some(path) =
                                            crate::agent::session_album::durable_image_path(url)
                                        {
                                            stripped_paths.push(path.to_string());
                                        }
                                        return None;
                                    }
                                    if is_anthropic {
                                        // Anthropic format: {"type": "image", "source": {...}}
                                        let (media_type, data) = extract_data_url(url);
                                        Some(ApiContentPart::AnthropicImage {
                                            source: AnthropicImageSource {
                                                typ: "base64".to_string(),
                                                media_type,
                                                data,
                                            },
                                        })
                                    } else {
                                        // OpenAI/Google format: {"type": "image_url", "image_url": {"url": "...", "detail": "auto"}}
                                        Some(ApiContentPart::ImageUrl {
                                            image_url: ImageUrlContent {
                                                url: url.clone(),
                                                detail: Some(image_detail_to_string(
                                                    detail.as_ref().unwrap_or(&ImageDetail::Auto),
                                                )),
                                            },
                                        })
                                    }
                                }
                                ContentPart::ImageBase64 {
                                    data,
                                    mime_type,
                                    detail: _,
                                } => {
                                    if !can_multimodal {
                                        return None;
                                    }
                                    if is_anthropic {
                                        // Anthropic format: raw base64 data
                                        Some(ApiContentPart::AnthropicImage {
                                            source: AnthropicImageSource {
                                                typ: "base64".to_string(),
                                                media_type: mime_type.clone(),
                                                data: data.clone(),
                                            },
                                        })
                                    } else {
                                        // OpenAI/Google format: data URL
                                        Some(ApiContentPart::ImageUrl {
                                            image_url: ImageUrlContent {
                                                url: format!(
                                                    "data:{};base64,{}",
                                                    mime_type, data
                                                ),
                                                detail: Some("auto".to_string()),
                                            },
                                        })
                                    }
                                }
                            })
                            .collect();

                        if !can_multimodal && !stripped_paths.is_empty() {
                            let handle_block =
                                crate::agent::session_album::stripped_images_placeholder(
                                    &stripped_paths,
                                );
                            match api_parts.first_mut() {
                                Some(ApiContentPart::Text { text }) => {
                                    for path in &stripped_paths {
                                        if !text.contains(path) {
                                            if !text.ends_with('\n') && !text.is_empty() {
                                                text.push('\n');
                                            }
                                            text.push_str(
                                                &crate::agent::session_album::format_attached_handle(
                                                    None, path,
                                                ),
                                            );
                                        }
                                    }
                                }
                                _ => {
                                    api_parts.insert(
                                        0,
                                        ApiContentPart::Text {
                                            text: handle_block,
                                        },
                                    );
                                }
                            }
                        }

                        // If every part was a stripped image (image-only message),
                        // leave a text placeholder so the message is non-empty (some
                        // APIs reject empty content) and the model knows context was
                        // dropped.
                        if api_parts.is_empty() {
                            api_parts.push(ApiContentPart::Text {
                                text: crate::agent::session_album::stripped_images_placeholder(
                                    &stripped_paths,
                                ),
                            });
                        }

                        ApiContent::Parts(api_parts)
                    }
                };

                ApiMessage {
                    role: match msg.role {
                        MessageRole::System => "system",
                        MessageRole::User => "user",
                        MessageRole::Assistant => "assistant",
                        MessageRole::Tool => "user", // OpenAI uses "user" role for tool results
                    }
                    .to_string(),
                    content,
                    tool_name: msg.tool_name.clone(),
                }
            })
            .collect()
    }

    /// Merge consecutive same-role Anthropic message payloads (`String` or `Array` parts).
    fn merge_anthropic_content(dst: &mut serde_json::Value, src: serde_json::Value) {
        match (dst, src) {
            (serde_json::Value::String(a), serde_json::Value::String(b)) => {
                if a.is_empty() {
                    *a = b;
                } else if !b.is_empty() {
                    a.push_str("\n\n");
                    a.push_str(&b);
                }
            }
            (dst_val, src_val) => {
                let to_parts = |v: serde_json::Value| -> Vec<serde_json::Value> {
                    match v {
                        serde_json::Value::Array(arr) => arr,
                        serde_json::Value::String(s) if !s.is_empty() => {
                            vec![serde_json::json!({"type": "text", "text": s})]
                        }
                        _ => Vec::new(),
                    }
                };
                let mut parts = to_parts(std::mem::replace(dst_val, serde_json::Value::Null));
                parts.extend(to_parts(src_val));
                *dst_val = if parts.is_empty() {
                    serde_json::Value::String(String::new())
                } else {
                    serde_json::Value::Array(parts)
                };
            }
        }
    }

    /// Build an Anthropic-native API request from LlmInput.
    /// Extracts system messages into the top-level `system` field
    /// and converts tool schemas from OpenAI to Anthropic format.
    pub(crate) fn build_anthropic_request(
        &self,
        input: &neomind_core::llm::backend::LlmInput,
        stream: bool,
    ) -> (AnthropicRequest, String) {
        let model = input.model.clone().unwrap_or_else(|| self.model.clone());

        let wants_thinking = input
            .params
            .thinking_effort
            .map(|e| !e.is_disabled())
            .or(input.params.thinking_enabled);

        // Handle max_tokens: Anthropic requires this field
        const MAX_TOKENS_CAP: u32 = 32768;
        let max_tokens = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => MAX_TOKENS_CAP,
            Some(v) => (v as u32).min(MAX_TOKENS_CAP),
            None => {
                if wants_thinking == Some(true) {
                    16384
                } else {
                    8192 // Anthropic default
                }
            }
        };

        // Extract system messages and convert remaining messages
        let mut system_text = String::new();
        let mut messages: Vec<AnthropicApiMessage> = Vec::new();

        for msg in &input.messages {
            match msg.role {
                MessageRole::System => {
                    // Concatenate system messages
                    let text = match &msg.content {
                        Content::Text(t) => t.clone(),
                        Content::Parts(parts) => parts
                            .iter()
                            .filter_map(|p| match p {
                                ContentPart::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    };
                    if !system_text.is_empty() {
                        system_text.push('\n');
                    }
                    system_text.push_str(&text);
                }
                _ => {
                    let role = match msg.role {
                        MessageRole::User => "user",
                        MessageRole::Assistant => "assistant",
                        MessageRole::Tool => "user",
                        MessageRole::System => unreachable!(),
                    };

                    // Convert content to Anthropic format
                    let content_value = match &msg.content {
                        Content::Text(t) => serde_json::Value::String(t.clone()),
                        Content::Parts(parts) => {
                            let api_parts: Vec<serde_json::Value> = parts
                                .iter()
                                .map(|part| match part {
                                    ContentPart::Text { text } => {
                                        serde_json::json!({"type": "text", "text": text})
                                    }
                                    ContentPart::ImageUrl { url, .. } => {
                                        let (media_type, data) = extract_data_url(url);
                                        serde_json::json!({
                                            "type": "image",
                                            "source": {
                                                "type": "base64",
                                                "media_type": media_type,
                                                "data": data
                                            }
                                        })
                                    }
                                    ContentPart::ImageBase64 {
                                        data, mime_type, ..
                                    } => {
                                        let (media_type, raw_b64) = if mime_type.trim().is_empty() {
                                            extract_data_url(data)
                                        } else {
                                            let stripped = data
                                                .strip_prefix("data:")
                                                .and_then(|rest| {
                                                    rest.split_once(";base64,").map(|(_, b)| b)
                                                })
                                                .unwrap_or(data.as_str());
                                            (mime_type.clone(), stripped.to_string())
                                        };
                                        serde_json::json!({
                                            "type": "image",
                                            "source": {
                                                "type": "base64",
                                                "media_type": media_type,
                                                "data": raw_b64
                                            }
                                        })
                                    }
                                })
                                .collect();
                            serde_json::Value::Array(api_parts)
                        }
                    };

                    if let Some(last) = messages.last_mut()
                        && last.role == role
                    {
                        Self::merge_anthropic_content(&mut last.content, content_value);
                    } else {
                        messages.push(AnthropicApiMessage {
                            role: role.to_string(),
                            content: content_value,
                        });
                    }
                }
            }
        }

        // Convert tools from OpenAI format to Anthropic format
        let tools = input.tools.as_ref().map(|tools| {
            tools
                .iter()
                .map(|t| AnthropicTool {
                    name: t.name.clone(),
                    description: Some(t.description.clone()),
                    input_schema: t.parameters.clone(),
                })
                .collect::<Vec<_>>()
        });

        // Unified effort → Anthropic thinking. Anthropic requires
        // `1024 <= budget_tokens < max_tokens` and rejects custom
        // `temperature`/`top_p` when extended thinking is enabled.
        const MIN_ANTHROPIC_THINKING_BUDGET: u32 = 1024;
        const DEFAULT_ANTHROPIC_THINKING_BUDGET: u32 = 10240;
        let thinking = match wants_thinking {
            Some(false) => Some(AnthropicThinking::Disabled),
            None => None,
            Some(true) => {
                if input.params.reasoning_budget == Some(0)
                    || max_tokens <= MIN_ANTHROPIC_THINKING_BUDGET
                {
                    Some(AnthropicThinking::Disabled)
                } else {
                    let desired = input
                        .params
                        .reasoning_budget
                        .filter(|&b| b > 0)
                        .map(|b| b as u32)
                        .unwrap_or(DEFAULT_ANTHROPIC_THINKING_BUDGET);
                    let max_budget = max_tokens
                        .saturating_sub(1024)
                        .max(MIN_ANTHROPIC_THINKING_BUDGET)
                        .min(max_tokens - 1);
                    Some(AnthropicThinking::Enabled {
                        budget_tokens: desired.clamp(MIN_ANTHROPIC_THINKING_BUDGET, max_budget),
                    })
                }
            }
        };
        let thinking_enabled = matches!(thinking, Some(AnthropicThinking::Enabled { .. }));

        let has_tools = tools.as_ref().is_some_and(|t| !t.is_empty());
        // Inject structured JSON / schema constraints into Anthropic `system` when no
        // tools are active so AI Agents and SDK `llm.complete` honor `json_schema`/`json_mode`.
        if !has_tools {
            if let Some(ref schema) = input.params.json_schema {
                let schema_str = serde_json::to_string(schema).unwrap_or_default();
                let hint = format!(
                    "Respond only with a valid JSON object matching this JSON Schema: {schema_str}"
                );
                if !system_text.is_empty() {
                    system_text.push_str("\n\n");
                }
                system_text.push_str(&hint);
            } else if input.params.json_mode == Some(true)
                && !system_text.to_ascii_lowercase().contains("json")
            {
                if !system_text.is_empty() {
                    system_text.push_str("\n\n");
                }
                system_text.push_str("Respond only with valid JSON.");
            }
        }
        let tool_choice = if has_tools && self.capabilities().function_calling {
            input.tool_choice.as_ref().and_then(|tc| {
                use neomind_core::llm::backend::ToolChoice;
                match tc {
                    ToolChoice::Auto => None,
                    ToolChoice::None => Some(serde_json::json!({ "type": "none" })),
                    ToolChoice::Required => Some(serde_json::json!({ "type": "any" })),
                    ToolChoice::Named(name) => {
                        Some(serde_json::json!({ "type": "tool", "name": name }))
                    }
                }
            })
        } else {
            None
        };

        let request = AnthropicRequest {
            model: model.clone(),
            max_tokens,
            system: if system_text.is_empty() {
                None
            } else {
                Some(system_text)
            },
            messages,
            temperature: if thinking_enabled {
                None
            } else {
                input.params.temperature
            },
            top_p: if thinking_enabled {
                None
            } else {
                input.params.top_p
            },
            stop_sequences: input.params.stop.clone(),
            stream,
            tools,
            tool_choice,
            thinking,
        };

        let url = format!(
            "{}{}",
            self.config.get_base_url(),
            self.config.provider.chat_path()
        );

        // === SFT trace hook ===
        // When NEOMIND_TRACE_DIR is set, dump the full Anthropic request
        // (system prompt + messages + tools) the LLM actually received, so
        // SFT training data can be reconstructed with exact input fidelity.
        // Zero overhead when the env var is unset. See memory: minicpm5-neomind-baseline.
        if let Ok(dir) = std::env::var("NEOMIND_TRACE_DIR")
            && let Ok(json) = serde_json::to_string(&request)
        {
            let path = std::path::Path::new(&dir).join("anthropic_trace.jsonl");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{}", json);
            }
        }

        (request, url)
    }

    /// Build the OpenAI-compatible `ChatCompletionRequest` from `LlmInput`.
    ///
    /// Extracted from `generate_openai` / `generate_stream_openai` so the
    /// request body is constructable without performing HTTP — enables unit
    /// tests on the serialized payload (notably `enable_thinking` wiring).
    ///
    /// `stream` controls both the `stream` flag and whether `stream_options`
    /// is populated (OpenAI requires `include_usage: true` to receive token
    /// counts in the final chunk).
    /// Declared provider refined by endpoint sniffing — the param-level view
    /// of where these requests actually go. Protocol-first Cloud AI (and
    /// `--type openai` + vendor endpoint on the CLI) reaches DashScope /
    /// DeepSeek as plain OpenAI-compatible backends, which would otherwise
    /// lose the vendor-specific param wiring (enable_thinking for DashScope
    /// hybrid models, the thinking on/off toggle for DeepSeek) and emit
    /// reasoning_effort where the vendor doesn't accept it. Sniff the base
    /// URL so the gates follow the endpoint regardless of how the backend
    /// was typed; native vendor types pass through unchanged.
    pub(crate) fn param_provider(&self) -> CloudProvider {
        if matches!(
            self.config.provider,
            CloudProvider::OpenAI | CloudProvider::Custom
        ) {
            let base = self.config.get_base_url();
            // Both DashScope regions: cn (dashscope.aliyuncs.com) and the
            // international site (dashscope-intl.aliyuncs.com) — the intl
            // host doesn't contain the cn substring.
            if base.contains("dashscope.aliyuncs.com")
                || base.contains("dashscope-intl.aliyuncs.com")
            {
                return CloudProvider::Qwen;
            }
            if base.contains("api.deepseek.com") {
                return CloudProvider::DeepSeek;
            }
            if base.contains("open.bigmodel.cn") || base.contains("api.z.ai") {
                return CloudProvider::GLM;
            }
            if base.contains("api.minimax.chat") || base.contains("api.minimaxi.com") {
                return CloudProvider::MiniMax;
            }
        }
        self.config.provider
    }

    fn uses_max_completion_tokens(&self, model: &str) -> bool {
        if !matches!(
            self.param_provider(),
            CloudProvider::OpenAI | CloudProvider::Custom
        ) {
            return false;
        }
        let base = self.config.get_base_url().to_ascii_lowercase();
        if base.contains("api.openai.com") || base.contains("openai.azure.com") {
            return true;
        }
        is_openai_completion_tokens_model(model)
    }

    pub(crate) fn build_chat_request(
        &self,
        input: LlmInput,
        stream: bool,
    ) -> ChatCompletionRequest {
        let model = input.model.unwrap_or_else(|| self.model.clone());

        // Handle max_tokens / max_completion_tokens for cloud APIs.
        // MUST set explicitly — many providers (DeepSeek, GLM) default to only ~4096
        // when this field is omitted, which silently truncates tool call JSON mid-output.
        // Newer OpenAI models (o-series, gpt-5, gpt-6) and api.openai.com require
        // `max_completion_tokens` and reject `max_tokens` with HTTP 400.
        const MAX_TOKENS_CAP: u32 = 32768; // 32k — sufficient for agent reasoning + tool call JSON
        let token_limit = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => Some(MAX_TOKENS_CAP),
            Some(v) => Some((v as u32).min(MAX_TOKENS_CAP)),
            None => Some(MAX_TOKENS_CAP),
        };
        let (max_tokens, max_completion_tokens) = if self.uses_max_completion_tokens(&model) {
            (None, token_limit)
        } else {
            (token_limit, None)
        };

        // DashScope (Qwen) documents `enable_thinking: bool` for hybrid
        // thinking models (qwen3.x-plus). Without this knob, thinking defaults
        // ON — `thinking_enabled: Some(false)` set by analyzer.rs / intent.rs /
        // tool_result.rs (gotcha #7) was silently dropped on cloud, while the
        // Ollama path (ollama.rs:826-844) honored it. Other OpenAI-compatible
        // providers may reject unknown fields, so emit ONLY for Qwen.
        // `param_provider()` also catches DashScope reached via --type openai
        // (protocol-first Cloud AI).
        //
        // Unified effort takes precedence: `None` → disable, any other → enable.
        let enable_thinking = if matches!(self.param_provider(), CloudProvider::Qwen) {
            input
                .params
                .thinking_effort
                .map(|e| !e.is_disabled())
                .or(input.params.thinking_enabled)
        } else {
            None
        };

        // OpenAI/GPT-5-style reasoning effort. Maps the unified effort enum to
        // the `reasoning_effort` string the OpenAI-compatible endpoints accept.
        // Emitted only for providers that accept it (OpenAI, Custom, GLM);
        // others reject unknown fields. Gemini via OpenAI-compat also accepts it.
        let reasoning_effort = if matches!(
            self.param_provider(),
            CloudProvider::OpenAI
                | CloudProvider::Custom
                | CloudProvider::GLM
                | CloudProvider::Google
        ) {
            input.params.thinking_effort.map(|e| e.as_str().to_string())
        } else {
            None
        };

        // DeepSeek thinking-mode toggle. DeepSeek defaults thinking ON at
        // `high` effort; an explicit `{"type":"disabled"}` is required to turn
        // it off. Only emitted for DeepSeek (`param_provider()` also catches
        // DeepSeek reached via --type openai).
        let thinking = if matches!(self.param_provider(), CloudProvider::DeepSeek) {
            // Effort takes precedence; otherwise honor thinking_enabled
            // (Some(false) from analyzer.rs / intent.rs — gotcha #7), and
            // default to enabled when unset (DeepSeek's own default).
            let disabled = input
                .params
                .thinking_effort
                .map(|e| e.is_disabled())
                .unwrap_or_else(|| !input.params.thinking_enabled.unwrap_or(true));
            Some(Thinking {
                thinking_type: if disabled { "disabled" } else { "enabled" }.to_string(),
            })
        } else {
            None
        };

        // Text tool-calling fallback (shared with Ollama / llama.cpp —
        // `llm_backends::text_tool_calls`): when the effective capability says
        // the model has no native function calling — `CloudProvider::Custom`
        // defaults to false in the `capabilities()` heuristic, as does any
        // stored override that turned tools off — teach the JSON protocol in
        // the system message so the agent-layer `tool_parser` can act on the
        // reply. Without this, custom OpenAI-compatible endpoints carried the
        // `tools` schema but the model was never taught how to answer, and
        // every tool-aware turn degraded to plain prose. Computed before
        // `input.tools` is moved into the request below. Native providers
        // produce byte-identical messages.
        let supports_native = self.capabilities().function_calling;
        let omit_tools_for_none = matches!(
            input.tool_choice.as_ref(),
            Some(neomind_core::llm::backend::ToolChoice::None)
        ) && matches!(
            self.param_provider(),
            CloudProvider::DeepSeek | CloudProvider::GLM | CloudProvider::MiniMax
        );
        let effective_tools = if omit_tools_for_none {
            None
        } else {
            input.tools
        };
        let messages = text_tool_calls::prepare_messages(
            input.messages,
            effective_tools.as_deref(),
            supports_native,
        );

        let has_tools = effective_tools.as_ref().is_some_and(|t| !t.is_empty());
        let tool_choice = if has_tools && supports_native {
            input.tool_choice.as_ref().and_then(|tc| {
                use neomind_core::llm::backend::ToolChoice;
                match tc {
                    ToolChoice::Auto => None,
                    ToolChoice::None => Some(serde_json::json!("none")),
                    ToolChoice::Required => Some(serde_json::json!("required")),
                    ToolChoice::Named(name) => Some(serde_json::json!({
                        "type": "function",
                        "function": { "name": name }
                    })),
                }
            })
        } else {
            None
        };

        let mut messages = messages;
        let response_format = if has_tools {
            None
        } else if let Some(ref schema) = input.params.json_schema {
            if matches!(
                self.param_provider(),
                CloudProvider::DeepSeek | CloudProvider::MiniMax | CloudProvider::GLM
            ) {
                // Providers without native `json_schema` downgrade to `json_object`, which
                // requires the word "json" in messages and needs the schema text in context.
                let schema_str = serde_json::to_string(schema).unwrap_or_default();
                let hint = format!(
                    "Respond only with a valid JSON object matching this JSON Schema: {schema_str}"
                );
                if let Some(sys) = messages.iter_mut().find(|m| m.role == MessageRole::System) {
                    sys.content = Content::text(format!("{}\n\n{hint}", sys.content.as_text()));
                } else {
                    messages.insert(0, Message::system(hint));
                }
                Some(serde_json::json!({ "type": "json_object" }))
            } else {
                Some(serde_json::json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": "response",
                        "strict": schema_supports_openai_strict(schema),
                        "schema": schema
                    }
                }))
            }
        } else if input.params.json_mode == Some(true) {
            let mentions_json = messages
                .iter()
                .any(|m| m.content.as_text().to_ascii_lowercase().contains("json"));
            if !mentions_json {
                let hint = "Respond with valid JSON.";
                if let Some(sys) = messages.iter_mut().find(|m| m.role == MessageRole::System) {
                    sys.content = Content::text(format!("{}\n\n{hint}", sys.content.as_text()));
                } else {
                    messages.insert(0, Message::system(hint));
                }
            }
            Some(serde_json::json!({ "type": "json_object" }))
        } else {
            None
        };

        let request = ChatCompletionRequest {
            model,
            messages: self.messages_to_api(&messages),
            temperature: input.params.temperature,
            top_p: input.params.top_p,
            max_tokens,
            max_completion_tokens,
            stop: input.params.stop.clone(),
            frequency_penalty: input.params.frequency_penalty,
            presence_penalty: input.params.presence_penalty,
            stream,
            tools: effective_tools.map(|tools| tools.into_iter().map(OpenAiTool::from).collect()),
            tool_choice,
            stream_options: if stream {
                Some(StreamOptions {
                    include_usage: true,
                })
            } else {
                None
            },
            enable_thinking,
            reasoning_effort,
            response_format,
            thinking,
        };

        // === SFT trace hook (OpenAI-compatible path) ===
        // Mirror of `build_anthropic_request`: when NEOMIND_TRACE_DIR is set,
        // dump the full ChatCompletionRequest the LLM received so SFT training
        // data can be reconstructed for OpenAI-compatible backends too. The
        // system prompt rides as `messages[0]` (role "system") on this path —
        // distinct from Anthropic's top-level `system` field. Written to a
        // SEPARATE file (`openai_trace.jsonl`) so teacher (Anthropic = golden
        // traces) and student (e.g. MiniCPM5 served via llama.cpp's /v1)
        // never collide. Zero overhead when the env var is unset.
        // See memory: minicpm5-neomind-baseline.
        if let Ok(dir) = std::env::var("NEOMIND_TRACE_DIR")
            && let Ok(json) = serde_json::to_string(&request)
        {
            let path = std::path::Path::new(&dir).join("openai_trace.jsonl");
            if let Ok(mut f) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
            {
                use std::io::Write;
                let _ = writeln!(f, "{}", json);
            }
        }

        request
    }

    /// Parse tool calls that leaked into the assistant `content` as XML.
    ///
    /// Some local runtimes (e.g. the Nanbeige llama.cpp fork) fail to lift
    /// tool calls into the OpenAI `tool_calls` field: their PEG parser's
    /// `content_before_tools` rule bails when the model emits preamble text
    /// before `<tool_call>`, so the whole call lands in `content` as
    /// `<tool_call><function=name><parameter=k>v</parameter></function></tool_call>`.
    /// This recovers those calls so the agent can still act.
    pub(crate) fn parse_xml_tool_calls(content: &str) -> Vec<serde_json::Value> {
        static BLOCK_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?s)<tool_call>\s*(.*?)\s*</tool_call>").unwrap()
        });
        static FUNC_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?s)<function=([\w-]+)>(.*?)</function>").unwrap()
        });
        static PARAM_RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
            regex::Regex::new(r"(?s)<parameter=([\w-]+)>(.*?)</parameter>").unwrap()
        });
        let mut out = Vec::new();
        for b in BLOCK_RE.captures_iter(content) {
            let inner = b.get(1).map(|m| m.as_str()).unwrap_or("");
            if let Some(fc) = FUNC_RE.captures(inner) {
                let name = fc
                    .get(1)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default();
                let body = fc.get(2).map(|m| m.as_str()).unwrap_or("");
                let mut args = serde_json::Map::new();
                for pc in PARAM_RE.captures_iter(body) {
                    let k = pc
                        .get(1)
                        .map(|m| m.as_str().to_string())
                        .unwrap_or_default();
                    let v = pc
                        .get(2)
                        .map(|m| m.as_str().trim().to_string())
                        .unwrap_or_default();
                    args.insert(k, serde_json::Value::String(v));
                }
                out.push(serde_json::json!({
                    "id": serde_json::Value::Null,
                    "name": name,
                    "arguments": serde_json::Value::Object(args),
                }));
            }
        }
        out
    }

    /// OpenAI-compatible non-streaming generation path.
    pub(crate) async fn generate_openai(
        &self,
        input: neomind_core::llm::backend::LlmInput,
        start_time: Instant,
    ) -> Result<LlmOutput, LlmError> {
        let url = format!(
            "{}{}",
            self.config.get_base_url(),
            self.config.provider.chat_path()
        );

        let content_grace = content_grace_for_params(&input.params);
        let request = self.build_chat_request(input, false);

        // Create rate limit key based on provider and API key hash
        let rate_limit_key = format!(
            "{:?}:{:x}",
            self.config.provider,
            hash_api_key(&self.config.api_key)
        );

        // Build the request
        let req = self
            .client
            .inner()
            .post(&url)
            .header("Authorization", format!("Bearer {}", self.config.api_key))
            .timeout(self.config.timeout())
            .json(&request);

        // Build the request - reqwest::RequestBuilder::build() can fail if headers are invalid
        let built_request = req
            .build()
            .map_err(|e| LlmError::Network(format!("Failed to build HTTP request: {}", e)))?;

        let response = self
            .client
            .execute_request(&rate_limit_key, built_request)
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        if !status.is_success() {
            self.metrics
                .write()
                .unwrap_or_else(|e| {
                    tracing::error!("Failed to acquire write lock on metrics: {}", e);
                    e.into_inner()
                })
                .record_failure();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let chat_response: ChatCompletionResponse =
            serde_json::from_str(&body).map_err(LlmError::Serialization)?;

        let choice = chat_response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::Generation("No choices in response".to_string()))?;

        // Repair think markers misrouted into content before appending tool-call
        // JSON or scanning for XML tool-call fallback.
        let raw_content = choice.message.content.unwrap_or_default();
        let (repaired_thinking, clean_content) =
            filter_content_with_grace(&raw_content, content_grace);

        // Build response text, including tool calls if present
        let mut response_text = clean_content;

        let truncated_finish = choice.finish_reason == "length";
        // Handle native tool calls from OpenAI - preserve JSON format to keep tool ID.
        // Never emit partial or malformed tool calls on length truncation.
        let native_tool_calls = if truncated_finish {
            if choice
                .message
                .tool_calls
                .as_ref()
                .is_some_and(|t| !t.is_empty())
            {
                tracing::warn!(
                    "OpenAI non-stream: dropping tool calls due to finish_reason=length"
                );
            }
            None
        } else if let Some(ref tool_calls) = choice.message.tool_calls {
            if !tool_calls.is_empty() {
                tracing::debug!("OpenAI: received {} native tool calls", tool_calls.len());
                let (tool_calls_json, _) = crate::llm_backends::backends::collect_valid_tool_calls(
                    tool_calls.iter().map(|tc| {
                        (
                            tc.id.as_deref(),
                            Some(tc.function.name.as_str()),
                            tc.function.arguments.as_str(),
                        )
                    }),
                    false,
                );
                if !tool_calls_json.is_empty() {
                    let json_str = serde_json::to_string(&tool_calls_json).unwrap_or_default();
                    response_text.push_str(&json_str);
                    Some(tool_calls_json)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        // Fallback: recover tool calls that leaked into content as XML when the
        // upstream parser (e.g. llama.cpp fork) failed to populate `tool_calls`.
        // See `parse_xml_tool_calls` for the cause.
        let native_tool_calls = if !truncated_finish
            && native_tool_calls.is_none()
            && response_text.contains("<tool_call>")
        {
            let parsed = Self::parse_xml_tool_calls(&response_text);
            if !parsed.is_empty() {
                tracing::debug!(
                    "OpenAI: recovered {} tool call(s) from content XML fallback",
                    parsed.len()
                );
                let json_str = serde_json::to_string(&parsed).unwrap_or_default();
                response_text.push_str(&json_str);
                Some(parsed)
            } else {
                None
            }
        } else {
            native_tool_calls
        };

        let mut thinking = choice.message.reasoning_content.unwrap_or_default();
        thinking.push_str(&repaired_thinking);
        let thinking = if thinking.is_empty() {
            None
        } else {
            Some(thinking)
        };

        let result = Ok(LlmOutput {
            text: response_text,
            finish_reason: match choice.finish_reason.as_str() {
                "stop" => FinishReason::Stop,
                "length" => FinishReason::Length,
                "content_filter" => FinishReason::ContentFilter,
                "tool_calls" => FinishReason::ToolCalls,
                _ => FinishReason::Error,
            },
            usage: chat_response.usage.map(|u| TokenUsage {
                prompt_tokens: u.prompt_tokens,
                completion_tokens: u.completion_tokens,
                total_tokens: u.total_tokens,
            }),
            thinking,
            tool_calls: native_tool_calls,
        });

        // Record metrics
        let latency_ms = start_time.elapsed().as_millis() as u64;
        match &result {
            Ok(output) => {
                let tokens = output.usage.map_or(0, |u| u.completion_tokens as u64);
                self.metrics
                    .write()
                    .unwrap_or_else(|e| {
                        tracing::error!("Failed to acquire write lock on metrics: {}", e);
                        e.into_inner()
                    })
                    .record_success(tokens, latency_ms);
            }
            Err(_) => {
                self.metrics
                    .write()
                    .unwrap_or_else(|e| {
                        tracing::error!("Failed to acquire write lock on metrics: {}", e);
                        e.into_inner()
                    })
                    .record_failure();
            }
        }

        result
    }

    /// Anthropic-native non-streaming generation path.
    pub(crate) async fn generate_anthropic(
        &self,
        input: neomind_core::llm::backend::LlmInput,
        start_time: Instant,
    ) -> Result<LlmOutput, LlmError> {
        let (request, url) = self.build_anthropic_request(&input, false);
        let content_grace = if matches!(request.thinking, Some(AnthropicThinking::Disabled)) {
            GRACE_CHARS
        } else {
            0
        };

        let rate_limit_key = format!(
            "{:?}:{:x}",
            self.config.provider,
            hash_api_key(&self.config.api_key)
        );

        let req = self
            .client
            .inner()
            .post(&url)
            .header("x-api-key", &self.config.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json")
            .timeout(self.config.timeout())
            .json(&request);

        // Build the request - reqwest::RequestBuilder::build() can fail if headers are invalid
        let built_request = req
            .build()
            .map_err(|e| LlmError::Network(format!("Failed to build HTTP request: {}", e)))?;

        let response = self
            .client
            .execute_request(&rate_limit_key, built_request)
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        if !status.is_success() {
            self.metrics
                .write()
                .unwrap_or_else(|e| {
                    tracing::error!("Failed to acquire write lock on metrics: {}", e);
                    e.into_inner()
                })
                .record_failure();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        // Check if the response is an error payload wrapped in HTTP 200
        // (common with proxy/gateway services)
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body)
            && (val.get("error").is_some()
                || (val.get("code").is_some() && val.get("msg").is_some())
                || (val.get("code").is_some() && val.get("success").is_some()))
        {
            self.metrics
                .write()
                .unwrap_or_else(|e| {
                    tracing::error!("Failed to acquire write lock on metrics: {}", e);
                    e.into_inner()
                })
                .record_failure();
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let api_response: AnthropicResponse = serde_json::from_str(&body).map_err(|e| {
            LlmError::Generation(format!(
                "Anthropic deserialization error: {} - body: {}",
                e, body
            ))
        })?;

        // Build response text and thinking from content blocks
        let mut raw_text = String::new();
        let mut thinking_text = String::new();
        let mut tool_calls_json: Vec<serde_json::Value> = Vec::new();

        for block in &api_response.content {
            match block {
                AnthropicContentBlock::Text { text } => {
                    raw_text.push_str(text);
                }
                AnthropicContentBlock::ToolUse { id, name, input } => {
                    tool_calls_json.push(serde_json::json!({
                        "id": id,
                        "name": name,
                        "arguments": input
                    }));
                }
                AnthropicContentBlock::Thinking { thinking, .. } => {
                    if let Some(t) = thinking {
                        thinking_text.push_str(t);
                    }
                }
                AnthropicContentBlock::RedactedThinking { .. } | AnthropicContentBlock::Unknown => {
                }
            }
        }

        let (repaired_thinking, clean_content) =
            filter_content_with_grace(&raw_text, content_grace);
        thinking_text.push_str(&repaired_thinking);
        let mut response_text = clean_content;

        // Append tool calls as JSON if any
        if !tool_calls_json.is_empty() {
            let json_str = serde_json::to_string(&tool_calls_json).unwrap_or_default();
            response_text.push_str(&json_str);
        }

        let finish_reason = match api_response.stop_reason.as_deref() {
            Some("end_turn") => FinishReason::Stop,
            Some("max_tokens") => FinishReason::Length,
            Some("stop_sequence") => FinishReason::Stop,
            Some("tool_use") => FinishReason::ToolCalls,
            _ => FinishReason::Error,
        };

        let result = Ok(LlmOutput {
            text: response_text,
            finish_reason,
            usage: Some(TokenUsage {
                prompt_tokens: api_response.usage.input_tokens,
                completion_tokens: api_response.usage.output_tokens,
                total_tokens: api_response.usage.input_tokens + api_response.usage.output_tokens,
            }),
            thinking: if thinking_text.is_empty() {
                None
            } else {
                Some(thinking_text)
            },
            tool_calls: if tool_calls_json.is_empty() {
                None
            } else {
                Some(tool_calls_json)
            },
        });

        // Record metrics
        let latency_ms = start_time.elapsed().as_millis() as u64;
        match &result {
            Ok(output) => {
                let tokens = output.usage.map_or(0, |u| u.completion_tokens as u64);
                self.metrics
                    .write()
                    .unwrap_or_else(|e| {
                        tracing::error!("Failed to acquire write lock on metrics: {}", e);
                        e.into_inner()
                    })
                    .record_success(tokens, latency_ms);
            }
            Err(_) => {
                self.metrics
                    .write()
                    .unwrap_or_else(|e| {
                        tracing::error!("Failed to acquire write lock on metrics: {}", e);
                        e.into_inner()
                    })
                    .record_failure();
            }
        }

        result
    }

    /// OpenAI-compatible streaming generation path returning structured [`StreamEvent`]s (`P2-1`).
    pub(crate) fn generate_stream_openai_events(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = EventStreamChunk> + Send>>, LlmError> {
        use tokio::sync::mpsc;

        let (tx, rx) = mpsc::channel::<EventStreamChunk>(64);

        let url = format!(
            "{}{}",
            self.config.get_base_url(),
            self.config.provider.chat_path()
        );
        let api_key = self.config.api_key.clone();
        let rate_limiter = self.client.clone();
        let inner_client = self.client.inner().clone();
        let provider = self.config.provider;

        let content_grace = content_grace_for_params(&input.params);
        let request = self.build_chat_request(input, true);
        // Idle timeout for the streaming read (see the bytes_stream loop below):
        // computed OUTSIDE the async-move block so it's a plain owned Duration,
        // not a borrow of `self`.
        let read_idle_timeout = self.config.timeout();

        tokio::spawn(async move {
            // Create rate limit key
            let rate_limit_key = format!("{:?}:{:x}", provider, hash_api_key(&api_key));

            // Acquire rate limit permit before making request
            rate_limiter.acquire(&rate_limit_key).await;

            let result = crate::llm_backends::backends::send_stream_with_retry(
                || {
                    inner_client
                        .post(&url)
                        .header("Authorization", format!("Bearer {}", api_key))
                        .json(&request)
                },
                Some(stream_header_timeout()),
                crate::llm_backends::backends::DEFAULT_STREAM_RETRY_BACKOFFS,
                || tx.is_closed(),
                |_| {
                    futures::future::ready(
                        crate::llm_backends::backends::Loading503Outcome::NotLoading,
                    )
                },
            )
            .await;

            match result {
                Ok(response) => {
                    let mut stream = response.bytes_stream();
                    let mut buffer = Vec::new();
                    let mut content_filter = ThinkContentFilter::with_grace(content_grace);
                    // Accumulate tool calls across chunks (BTreeMap preserves chunk index order)
                    let mut accumulated_tool_calls: std::collections::BTreeMap<
                        u32,
                        AccumulatedToolCall,
                    > = std::collections::BTreeMap::new();
                    // Track length truncation across chunks so [DONE] never flushes partial calls
                    let mut saw_length_truncation = false;
                    // Accumulate content for fallback XML tool-call recovery at [DONE].
                    let mut accumulated_content = String::new();

                    // Idle timeout on the raw HTTP read: without this, a stalled
                    // upstream SSE connection (no chunk within `config.timeout()` —
                    // default 60s) blocks `stream.next()` forever, hanging every
                    // consumer (PermitStream in chat_stream_internal, the
                    // stream_core/multimodal loops) — observed as an 8h eval hang
                    // on Gemma4 QAT. Normal generation emits chunks continuously,
                    // so a 60s zero-chunk gap is unambiguously a dead connection.
                    // `unwrap_or(None)` treats a stall as end-of-stream: the loop
                    // exits and the [DONE] flush path below still runs.
                    while let Some(chunk_result) =
                        tokio::time::timeout(read_idle_timeout, stream.next())
                            .await
                            .unwrap_or(None)
                    {
                        // If the consumer dropped the receiver (chat UI closed,
                        // agent execution cancelled/timed out), stop draining the
                        // upstream HTTP body. Without this check we'd keep pulling
                        // chunks from the provider — burning output tokens and
                        // holding a connection-pool slot — until the model itself
                        // finishes or the upstream connection times out.
                        if tx.is_closed() {
                            tracing::debug!(
                                "Stream consumer dropped, aborting upstream consumption"
                            );
                            return;
                        }
                        match chunk_result {
                            Ok(chunk) => {
                                buffer.extend_from_slice(&chunk);

                                // Process complete lines from buffer
                                let mut search_start = 0;
                                while let Some(nl_pos) =
                                    buffer[search_start..].iter().position(|&b| b == b'\n')
                                {
                                    let line_end = search_start + nl_pos;
                                    let line_bytes = &buffer[..line_end];
                                    let line =
                                        String::from_utf8_lossy(line_bytes).trim().to_string();

                                    // Remove processed line from buffer
                                    buffer = buffer[line_end + 1..].to_vec();
                                    search_start = 0;

                                    if line.is_empty() {
                                        continue;
                                    }
                                    if line == "data: [DONE]" {
                                        let (repaired, visible) = content_filter.finish();
                                        emit_filtered_pair(
                                            &tx,
                                            repaired,
                                            visible,
                                            Some(&mut accumulated_content),
                                        )
                                        .await;
                                        // Flush accumulated tool calls ONLY when not truncated
                                        if !accumulated_tool_calls.is_empty() {
                                            let (tool_calls_json, bad) =
                                                crate::llm_backends::backends::collect_valid_tool_calls(
                                                    accumulated_tool_calls.values().map(|tc| {
                                                        (
                                                            tc.id.as_deref(),
                                                            tc.name.as_deref(),
                                                            tc.arguments.as_str(),
                                                        )
                                                    }),
                                                    saw_length_truncation,
                                                );
                                            accumulated_tool_calls.clear();
                                            if !tool_calls_json.is_empty() {
                                                crate::llm_backends::backends::emit_collected_tool_events(
                                                    &tx,
                                                    &tool_calls_json,
                                                )
                                                .await;
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::ToolCalls,
                                                    )))
                                                    .await;
                                            }
                                            if bad && tool_calls_json.is_empty() {
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::Length,
                                                    )))
                                                    .await;
                                            }
                                        } else if !saw_length_truncation
                                            && accumulated_content.contains("<tool_call>")
                                        {
                                            // Fallback: upstream parser failed to populate
                                            // delta.tool_calls (preamble before <tool_call>
                                            // confused its content_before_tools), so recover
                                            // the calls from accumulated content XML.
                                            let parsed =
                                                Self::parse_xml_tool_calls(&accumulated_content);
                                            if !parsed.is_empty() {
                                                tracing::debug!(
                                                    "OpenAI stream: recovered {} tool call(s) from content XML fallback",
                                                    parsed.len()
                                                );
                                                crate::llm_backends::backends::emit_collected_tool_events(
                                                    &tx,
                                                    &parsed,
                                                )
                                                .await;
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::ToolCalls,
                                                    )))
                                                    .await;
                                            }
                                        }
                                        continue;
                                    }
                                    if let Some(json) = line.strip_prefix("data: ")
                                        && let Ok(evt) =
                                            serde_json::from_str::<StreamChunkEvent>(json)
                                    {
                                        // Emit usage even when 0/MAX so End can
                                        // distinguish invalid meters from missing usage.
                                        if let Some(ref usage) = evt.usage {
                                            let _ = tx
                                                .send(Ok(StreamEvent::Usage {
                                                    prompt_tokens: usage.prompt_tokens,
                                                    completion_tokens: Some(
                                                        usage.completion_tokens,
                                                    ),
                                                }))
                                                .await;
                                        }

                                        if let Some(choice) = evt.choices.first() {
                                            // Handle content through think-marker filter
                                            if let Some(ref content) = choice.delta.content
                                                && !content.is_empty()
                                            {
                                                let (repaired, visible) =
                                                    content_filter.feed(content);
                                                emit_filtered_pair(
                                                    &tx,
                                                    repaired,
                                                    visible,
                                                    Some(&mut accumulated_content),
                                                )
                                                .await;
                                            }

                                            // Handle reasoning_content (thinking)
                                            if let Some(ref reasoning) =
                                                choice.delta.reasoning_content
                                                && !reasoning.is_empty()
                                            {
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Thinking(
                                                        reasoning.clone(),
                                                    )))
                                                    .await;
                                            }

                                            // Handle tool calls (incremental)
                                            if let Some(ref tool_calls) = choice.delta.tool_calls {
                                                for tc in tool_calls {
                                                    let entry = accumulated_tool_calls
                                                        .entry(tc.index)
                                                        .or_insert(AccumulatedToolCall {
                                                            id: None,
                                                            name: None,
                                                            arguments: String::new(),
                                                        });

                                                    if let Some(ref id) = tc.id {
                                                        entry.id = Some(id.clone());
                                                    }

                                                    if let Some(ref func) = tc.function {
                                                        if let Some(ref name) = func.name {
                                                            entry.name = Some(name.clone());
                                                        }
                                                        if let Some(ref args) = func.arguments {
                                                            entry.arguments.push_str(args);
                                                        }
                                                    }
                                                }
                                            }

                                            let finish = choice.finish_reason.as_deref();
                                            if finish == Some("length") {
                                                saw_length_truncation = true;
                                                if !accumulated_tool_calls.is_empty() {
                                                    tracing::warn!(
                                                        count = accumulated_tool_calls.len(),
                                                        "OpenAI stream: dropping partial tool call(s) on finish_reason=length"
                                                    );
                                                    accumulated_tool_calls.clear();
                                                }
                                                let (repaired, visible) = content_filter.finish();
                                                emit_filtered_pair(
                                                    &tx,
                                                    repaired,
                                                    visible,
                                                    Some(&mut accumulated_content),
                                                )
                                                .await;
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::Length,
                                                    )))
                                                    .await;
                                            } else if finish == Some("tool_calls")
                                                && !accumulated_tool_calls.is_empty()
                                            {
                                                let (tool_calls_json, bad) =
                                                        crate::llm_backends::backends::collect_valid_tool_calls(
                                                            accumulated_tool_calls.values().map(
                                                                |tc| {
                                                                    (
                                                                        tc.id.as_deref(),
                                                                        tc.name.as_deref(),
                                                                        tc.arguments.as_str(),
                                                                    )
                                                                },
                                                            ),
                                                            false,
                                                        );
                                                accumulated_tool_calls.clear();
                                                let (repaired, visible) = content_filter.finish();
                                                emit_filtered_pair(
                                                    &tx,
                                                    repaired,
                                                    visible,
                                                    Some(&mut accumulated_content),
                                                )
                                                .await;
                                                if !tool_calls_json.is_empty() {
                                                    crate::llm_backends::backends::emit_collected_tool_events(
                                                            &tx,
                                                            &tool_calls_json,
                                                        )
                                                        .await;
                                                    let _ = tx
                                                        .send(Ok(StreamEvent::Finish(
                                                            FinishReason::ToolCalls,
                                                        )))
                                                        .await;
                                                } else if bad {
                                                    let _ = tx
                                                        .send(Ok(StreamEvent::Finish(
                                                            FinishReason::Length,
                                                        )))
                                                        .await;
                                                }
                                            } else if finish == Some("stop") {
                                                let (repaired, visible) = content_filter.finish();
                                                emit_filtered_pair(
                                                    &tx,
                                                    repaired,
                                                    visible,
                                                    Some(&mut accumulated_content),
                                                )
                                                .await;
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::Stop,
                                                    )))
                                                    .await;
                                            }
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(LlmError::Network(e.to_string()))).await;
                            }
                        }
                    }

                    // Backstop for streams that end without [DONE] (idempotent after [DONE]).
                    let (repaired, visible) = content_filter.finish();
                    emit_filtered_pair(&tx, repaired, visible, None).await;
                    content_filter.log_stats();
                }
                Err(err) => {
                    if let Some(llm_err) = stream_connect_error_to_llm_error(err) {
                        let _ = tx.send(Err(llm_err)).await;
                    }
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }

    /// Anthropic-native streaming generation path returning structured [`StreamEvent`]s (`P2-1`).
    pub(crate) fn generate_stream_anthropic_events(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = EventStreamChunk> + Send>>, LlmError> {
        use tokio::sync::mpsc;

        let (tx, rx) = mpsc::channel::<EventStreamChunk>(64);

        let (request, url) = self.build_anthropic_request(&input, true);
        let content_grace = if matches!(request.thinking, Some(AnthropicThinking::Disabled)) {
            GRACE_CHARS
        } else {
            0
        };
        let api_key = self.config.api_key.clone();
        let rate_limiter = self.client.clone();
        let inner_client = self.client.inner().clone();
        // Idle timeout for the streaming read (see the bytes_stream loop below):
        // owned Duration moved into the async block (not a borrow of `self`).
        let read_idle_timeout = self.config.timeout();

        tokio::spawn(async move {
            let rate_limit_key = format!("Anthropic:{:x}", hash_api_key(&api_key));
            rate_limiter.acquire(&rate_limit_key).await;

            let result = crate::llm_backends::backends::send_stream_with_retry(
                || {
                    inner_client
                        .post(&url)
                        .header("x-api-key", &api_key)
                        .header("anthropic-version", "2023-06-01")
                        .header("content-type", "application/json")
                        .json(&request)
                },
                Some(stream_header_timeout()),
                crate::llm_backends::backends::DEFAULT_STREAM_RETRY_BACKOFFS,
                || tx.is_closed(),
                |_| {
                    futures::future::ready(
                        crate::llm_backends::backends::Loading503Outcome::NotLoading,
                    )
                },
            )
            .await;

            match result {
                Ok(response) => {
                    // If we get JSON instead of an event stream, it's an error wrapped in HTTP 200
                    let content_type = response
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if content_type.contains("application/json") {
                        let body = response.text().await.unwrap_or_default();
                        let _ = tx
                            .send(Err(LlmError::Generation(format!(
                                "Anthropic API error (unexpected JSON response): {}",
                                body
                            ))))
                            .await;
                        return;
                    }

                    let mut stream = response.bytes_stream();
                    let mut buffer = Vec::new();
                    let mut content_filter = ThinkContentFilter::with_grace(content_grace);
                    // Accumulate tool call arguments: (id, name, arguments_json)
                    let mut accumulated_tool_calls: std::collections::HashMap<
                        u32,
                        (Option<String>, Option<String>, String),
                    > = std::collections::HashMap::new();

                    while let Some(chunk_result) =
                        tokio::time::timeout(read_idle_timeout, stream.next())
                            .await
                            .unwrap_or(None)
                    {
                        // If the consumer dropped the receiver (chat UI closed,
                        // agent execution cancelled/timed out), stop draining the
                        // upstream HTTP body. Without this check we'd keep pulling
                        // chunks from the provider — burning output tokens and
                        // holding a connection-pool slot — until the model itself
                        // finishes or the upstream connection times out.
                        if tx.is_closed() {
                            tracing::debug!(
                                "Stream consumer dropped, aborting upstream consumption"
                            );
                            return;
                        }
                        match chunk_result {
                            Ok(chunk) => {
                                buffer.extend_from_slice(&chunk);

                                let mut search_start = 0;
                                while let Some(nl_pos) =
                                    buffer[search_start..].iter().position(|&b| b == b'\n')
                                {
                                    let line_end = search_start + nl_pos;
                                    let line_bytes = &buffer[..line_end];
                                    let line =
                                        String::from_utf8_lossy(line_bytes).trim().to_string();

                                    buffer = buffer[line_end + 1..].to_vec();
                                    search_start = 0;

                                    if line.is_empty() {
                                        continue;
                                    }

                                    if let Some(json) = line.strip_prefix("data: ")
                                        && let Ok(evt) =
                                            serde_json::from_str::<AnthropicStreamEvent>(json)
                                    {
                                        match evt {
                                            AnthropicStreamEvent::ContentBlockStart {
                                                index,
                                                content_block,
                                            } => {
                                                // For tool_use blocks, extract id and name
                                                if content_block
                                                    .get("type")
                                                    .and_then(|v| v.as_str())
                                                    == Some("tool_use")
                                                {
                                                    let id = content_block
                                                        .get("id")
                                                        .and_then(|v| v.as_str())
                                                        .map(|s| s.to_string());
                                                    let name = content_block
                                                        .get("name")
                                                        .and_then(|v| v.as_str())
                                                        .map(|s| s.to_string());
                                                    accumulated_tool_calls
                                                        .entry(index)
                                                        .or_insert((id, name, String::new()));
                                                }
                                            }
                                            AnthropicStreamEvent::ContentBlockDelta {
                                                index,
                                                delta,
                                            } => {
                                                match delta.delta_type.as_str() {
                                                    "thinking_delta" => {
                                                        if let Some(ref thinking) = delta.thinking
                                                            && !thinking.is_empty()
                                                        {
                                                            let _ = tx
                                                                .send(Ok(StreamEvent::Thinking(
                                                                    thinking.clone(),
                                                                )))
                                                                .await;
                                                        }
                                                    }
                                                    "text_delta" => {
                                                        if let Some(ref text) = delta.text
                                                            && !text.is_empty()
                                                        {
                                                            let (repaired, visible) =
                                                                content_filter.feed(text);
                                                            emit_filtered_pair(
                                                                &tx, repaired, visible, None,
                                                            )
                                                            .await;
                                                        }
                                                    }
                                                    "input_json_delta" => {
                                                        // Accumulate tool call arguments
                                                        if let Some(ref partial) =
                                                            delta.partial_json
                                                        {
                                                            let entry = accumulated_tool_calls
                                                                .entry(index)
                                                                .or_insert((
                                                                    None,
                                                                    None,
                                                                    String::new(),
                                                                ));
                                                            entry.2.push_str(partial);
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                            AnthropicStreamEvent::ContentBlockStop { index } => {
                                                // Flush accumulated tool call if present
                                                if let Some((id, name, args_json)) =
                                                    accumulated_tool_calls.remove(&index)
                                                    && name.is_some()
                                                {
                                                    if let Some(args) = crate::llm_backends::backends::parse_tool_arguments_strict(&args_json, false) {
                                                                let _ = tx
                                                                    .send(Ok(StreamEvent::ToolCall {
                                                                        id: id.unwrap_or_default(),
                                                                        name: name.unwrap_or_default(),
                                                                        arguments: args,
                                                                    }))
                                                                    .await;
                                                            } else {
                                                                tracing::warn!(
                                                                    tool = ?name,
                                                                    "Anthropic stream: dropping malformed tool arguments instead of defaulting to {{}}"
                                                                );
                                                                let _ = tx
                                                                    .send(Ok(StreamEvent::Finish(
                                                                        FinishReason::Length,
                                                                    )))
                                                                    .await;
                                                            }
                                                }
                                            }
                                            AnthropicStreamEvent::MessageStop => {
                                                let (repaired, visible) = content_filter.finish();
                                                emit_filtered_pair(&tx, repaired, visible, None)
                                                    .await;
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::Stop,
                                                    )))
                                                    .await;
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(LlmError::Network(e.to_string()))).await;
                            }
                        }
                    }

                    // Backstop for streams ending without `message_stop` (idempotent after MessageStop).
                    let (repaired, visible) = content_filter.finish();
                    emit_filtered_pair(&tx, repaired, visible, None).await;
                    content_filter.log_stats();
                }
                Err(err) => {
                    if let Some(llm_err) = stream_connect_error_to_llm_error(err) {
                        let _ = tx.send(Err(llm_err)).await;
                    }
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }
}

#[cfg(test)]
mod strict_schema_tests {
    use super::*;
    use neomind_core::GenerationParams;

    #[test]
    fn schema_supports_openai_strict_rejects_non_object_root_and_oneof() {
        let valid = serde_json::json!({
            "type": "object",
            "properties": { "status": { "type": "string" } },
            "required": ["status"],
            "additionalProperties": false
        });
        assert!(schema_supports_openai_strict(&valid));

        let non_object_root = serde_json::json!({
            "type": "array",
            "items": { "type": "string" }
        });
        assert!(!schema_supports_openai_strict(&non_object_root));

        let with_oneof = serde_json::json!({
            "type": "object",
            "properties": {
                "val": { "oneOf": [{"type": "string"}, {"type": "number"}] }
            },
            "required": ["val"],
            "additionalProperties": false
        });
        assert!(!schema_supports_openai_strict(&with_oneof));

        let object_without_props = serde_json::json!({
            "type": "object",
            "additionalProperties": false
        });
        assert!(!schema_supports_openai_strict(&object_without_props));
    }

    #[test]
    fn deepseek_json_schema_downgrade_injects_schema_and_json_word_into_messages() {
        let cfg = CloudConfig::deepseek("test-key").with_model("deepseek-chat");
        let rt = CloudRuntime::new(cfg).expect("deepseek runtime");
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "label": { "type": "string" } },
            "required": ["label"],
            "additionalProperties": false
        });
        let input = LlmInput {
            messages: vec![Message::user("Classify the scene")],
            params: GenerationParams {
                json_schema: Some(schema),
                ..Default::default()
            },
            model: None,
            stream: false,
            tools: None,
            tool_choice: None,
        };
        let req = rt.build_chat_request(input, false);
        assert_eq!(
            req.response_format,
            Some(serde_json::json!({ "type": "json_object" }))
        );
        let serialized = serde_json::to_string(&req.messages).unwrap();
        assert!(
            serialized.to_ascii_lowercase().contains("json") && serialized.contains("label"),
            "downgraded DeepSeek request must include JSON word and schema fields: {serialized}"
        );
    }

    #[test]
    fn strict_schema_rejects_tuple_items_and_anthropic_injects_json_schema() {
        let tuple_items = serde_json::json!({
            "type": "object",
            "properties": {
                "pair": { "type": "array", "items": [{"type": "string"}, {"type": "number"}] }
            },
            "required": ["pair"],
            "additionalProperties": false
        });
        assert!(!schema_supports_openai_strict(&tuple_items));

        let custom_glm = CloudRuntime::new(
            CloudConfig::custom("k", "https://open.bigmodel.cn/api/paas/v4")
                .with_model("glm-4-plus"),
        )
        .unwrap();
        assert_eq!(custom_glm.param_provider(), CloudProvider::GLM);

        let custom_minimax = CloudRuntime::new(
            CloudConfig::custom("k", "https://api.minimax.chat/v1").with_model("MiniMax-Text-01"),
        )
        .unwrap();
        assert_eq!(custom_minimax.param_provider(), CloudProvider::MiniMax);

        let anthropic = CloudRuntime::new(
            CloudConfig::anthropic("test-key").with_model("claude-3-5-sonnet-20241022"),
        )
        .unwrap();
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "verdict": { "type": "string" } },
            "required": ["verdict"],
            "additionalProperties": false
        });
        let (req, _url) = anthropic.build_anthropic_request(
            &LlmInput {
                messages: vec![Message::user("Evaluate")],
                params: GenerationParams {
                    json_schema: Some(schema),
                    ..Default::default()
                },
                model: None,
                stream: false,
                tools: None,
                tool_choice: None,
            },
            false,
        );
        let sys = req.system.expect("anthropic system prompt injected");
        assert!(sys.contains("JSON Schema") && sys.contains("verdict"));
    }
}

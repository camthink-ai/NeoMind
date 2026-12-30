//! Ollama LLM backend implementation.
//!
//! Ollama is a local LLM runner that supports various models.
//! This backend communicates with Ollama via its native API.
//!
//! Tool Calling Support:
//! - Models with native tool support (qwen3-vl, etc.): Use Ollama's native tool API
//! - Models without native tool support (gemma3:270m, etc.): Use text-based tool calling

use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use futures::Stream;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use neomind_core::llm::backend::{
    BackendCapabilities, BackendId, BackendMetrics, FinishReason, LlmError, LlmOutput, LlmRuntime,
    ReasoningCapabilities, ReasoningControl, StreamChunk, StreamConfig, ThinkingEffort, TokenUsage,
};
use neomind_core::message::{Content, ContentPart, Message, MessageRole};

use crate::llm_backends::text_tool_calls;

/// Ollama configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OllamaConfig {
    /// Ollama endpoint (default: http://localhost:11434)
    pub endpoint: String,

    /// Model name (e.g., "qwen3-vl:2b", "llama3:8b")
    pub model: String,

    /// Request timeout in seconds (default: 180).
    /// This is deserialized as a number and converted to Duration internally.
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,
}

/// Default timeout in seconds for deserialization.
fn default_timeout_secs() -> u64 {
    300
}

impl OllamaConfig {
    /// Get the timeout as a Duration.
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }

    /// Create a new Ollama config.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            endpoint: "http://localhost:11434".to_string(),
            model: model.into(),
            timeout_secs: 120,
        }
    }

    /// Set a custom endpoint.
    /// Note: Ollama uses native API, not OpenAI-compatible. The endpoint should be like
    /// "http://localhost:11434" (without /v1 suffix). If /v1 is provided, it will be stripped.
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        let mut endpoint = endpoint.into();
        // Strip /v1 suffix if present (Ollama native API doesn't use it)
        if endpoint.ends_with("/v1") {
            endpoint = endpoint
                .strip_suffix("/v1")
                .map(|s| s.to_string())
                .unwrap_or_else(|| endpoint.clone());
            // Also remove trailing slash if present
            endpoint = endpoint.strip_suffix("/").unwrap_or(&endpoint).to_string();
        }
        self.endpoint = endpoint;
        self
    }

    /// Set timeout in seconds.
    pub fn with_timeout_secs(mut self, timeout_secs: u64) -> Self {
        self.timeout_secs = timeout_secs;
        self
    }

    /// Set timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout_secs = timeout.as_secs();
        self
    }
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self::new("qwen3.5:4b")
    }
}

/// Ollama runtime backend.
pub struct OllamaRuntime {
    config: OllamaConfig,
    client: Client,
    model: String,
    metrics: Arc<RwLock<BackendMetrics>>,
    stream_config: StreamConfig,
    /// Optional override for capabilities (from storage/API detection)
    /// If None, capabilities are detected from model name
    capabilities_override: Option<ModelCapability>,
}

impl OllamaRuntime {
    /// Create a new Ollama runtime.
    pub fn new(config: OllamaConfig) -> Result<Self, LlmError> {
        Self::with_stream_config(config, StreamConfig::default())
    }

    /// Create a new Ollama runtime with custom stream configuration.
    pub fn with_stream_config(
        config: OllamaConfig,
        stream_config: StreamConfig,
    ) -> Result<Self, LlmError> {
        tracing::debug!("Creating Ollama runtime with endpoint: {}", config.endpoint);
        tracing::debug!(
            "Stream config: max_thinking_chars={}, max_stream_duration={}s",
            stream_config.max_thinking_chars,
            stream_config.max_stream_duration_secs
        );

        // Configure HTTP client with connection pooling for better performance
        // Note: Don't set a global timeout — it kills long-running streaming responses
        // from thinking models (qwen3.x, deepseek-r1) that can take many minutes.
        // Instead, we use per-request timeouts only for non-streaming requests.
        // Streaming responses have their own timeout via stream_config.max_stream_duration_secs.
        let client = Client::builder()
            .pool_max_idle_per_host(10)
            .pool_idle_timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .http2_keep_alive_interval(Duration::from_secs(30))
            .http2_keep_alive_timeout(Duration::from_secs(10))
            .http2_adaptive_window(true)
            .build()
            .map_err(|e| LlmError::Network(e.to_string()))?;

        let model = config.model.clone();

        Ok(Self {
            config,
            client,
            model,
            metrics: Arc::new(RwLock::new(BackendMetrics::default())),
            stream_config,
            capabilities_override: None,
        })
    }

    /// Set capabilities override from storage/API detection.
    /// This allows using accurate capabilities detected from Ollama's /api/show
    /// instead of name-based heuristics.
    pub fn with_capabilities_override(
        mut self,
        supports_multimodal: bool,
        supports_thinking: bool,
        supports_tools: bool,
        max_context: usize,
    ) -> Self {
        self.capabilities_override = Some(ModelCapability {
            supports_tools,
            supports_thinking,
            supports_multimodal,
            max_context,
        });
        self
    }

    /// Fetch model capabilities from Ollama's /api/show endpoint.
    /// This provides accurate capability detection instead of name-based heuristics.
    pub async fn fetch_capabilities_from_api(&self) -> Option<ModelCapability> {
        let url = format!("{}/api/show", self.config.endpoint);
        let request = serde_json::json!({
            "name": self.model,
            "verbose": false
        });

        match self
            .client
            .post(&url)
            .json(&request)
            .timeout(self.config.timeout())
            .send()
            .await
        {
            Ok(response) if response.status().is_success() => {
                match response.json::<OllamaShowResponse>().await {
                    Ok(show_response) => {
                        let supports_multimodal = show_response.supports_vision();
                        let supports_tools = true; // Most modern Ollama models support tools
                        let supports_thinking = show_response.has_attention_heads();
                        let max_context = show_response.context_length().unwrap_or(128000);
                        let max_context = std::env::var("NEOMIND_MAX_CONTEXT")
                            .ok()
                            .and_then(|v| v.parse::<usize>().ok())
                            .map(|cap| max_context.min(cap))
                            .unwrap_or(max_context);

                        tracing::info!(
                            model = %self.model,
                            multimodal = %supports_multimodal,
                            thinking = %supports_thinking,
                            tools = %supports_tools,
                            max_context = %max_context,
                            "Fetched model capabilities from Ollama API"
                        );

                        Some(ModelCapability {
                            supports_multimodal,
                            supports_thinking,
                            supports_tools,
                            max_context,
                        })
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Failed to parse Ollama show response");
                        None
                    }
                }
            }
            Ok(response) => {
                tracing::warn!(
                    model = %self.model,
                    endpoint = %self.config.endpoint,
                    status = %response.status(),
                    "Ollama show request failed"
                );
                None
            }
            Err(e) => {
                tracing::debug!(error = %e, "Failed to fetch capabilities from Ollama API");
                None
            }
        }
    }

    /// Warm up the model by sending a minimal request.
    ///
    /// This eliminates the ~500ms first-request latency by triggering model loading
    /// during initialization rather than during the first user interaction.
    ///
    /// The warmup request uses minimal tokens (1 token) to reduce overhead.
    pub async fn warmup(&self) -> Result<(), LlmError> {
        tracing::info!(
            "Warming up model: {} (this may take a moment...)",
            self.model
        );

        let url = format!("{}/api/chat", self.config.endpoint);
        let warmup_request = serde_json::json!({
            "model": self.model,
            "messages": [{"role": "user", "content": "hi"}],
            "stream": false,
            "options": {
                "num_predict": 1  // Only generate 1 token for warmup
            }
        });

        let response = self
            .client
            .post(&url)
            .json(&warmup_request)
            .timeout(self.config.timeout())
            .send()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        if response.status().is_success() {
            tracing::info!("Model warmup complete: {}", self.model);
            Ok(())
        } else {
            let status = response.status();
            let error_text = response.text().await.unwrap_or_default();
            tracing::warn!(
                "Model warmup returned non-success status: {} - {}",
                status,
                error_text
            );
            // Don't fail on warmup errors - the model may still work
            Ok(())
        }
    }

    /// Convert messages to Ollama format, optionally injecting tool descriptions.
    fn messages_to_ollama_with_tools(
        &self,
        messages: &[Message],
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
        supports_native_tools: bool,
    ) -> Vec<OllamaMessage> {
        let tool_instructions = if text_tool_calls::needed(supports_native_tools, tools) {
            Some(text_tool_calls::format_teaching())
        } else {
            None
        };

        messages
            .iter()
            .map(|msg| {
                // Extract images from multimodal content
                let images = extract_images_from_content(&msg.content);

                // Extract text content — when real image bytes are attached, omit synthetic
                // `[Image: image/jpeg]` markers produced by `Content::as_text()` so multimodal
                // Ollama models (e.g. qwen3.5:4b) don't treat the turn as a text-only stub.
                let mut text = if !images.is_empty() {
                    match &msg.content {
                        Content::Text(s) => s.clone(),
                        Content::Parts(parts) => parts
                            .iter()
                            .filter_map(|p| match p {
                                ContentPart::Text { text } => Some(text.as_str()),
                                _ => None,
                            })
                            .collect::<Vec<_>>()
                            .join("\n"),
                    }
                } else {
                    msg.text()
                };

                // Inject tool instructions into system message for models without native tool support
                if msg.role == MessageRole::System
                    && let Some(instructions) = &tool_instructions
                {
                    text = format!("{}\n\n{}", text, instructions);
                }

                OllamaMessage {
                    role: match msg.role {
                        MessageRole::User => "user",
                        MessageRole::Assistant => "assistant",
                        MessageRole::System => "system",
                        MessageRole::Tool => "tool",
                    }
                    .to_string(),
                    content: text,
                    images,
                    tool_calls: None,
                    tool_name: msg.tool_name.clone(),
                }
            })
            .collect()
    }
}

/// Extract base64-encoded images from message content.
///
/// This function handles both ImageUrl (which will be fetched) and ImageBase64
/// (which already contains the base64 data).
///
/// For ImageUrl, the URL can be:
/// - A base64 data URL (data:image/png;base64,...)
/// - An HTTP/HTTPS URL (will be fetched and encoded)
/// - A local file path (will be read and encoded)
fn extract_images_from_content(content: &Content) -> Vec<String> {
    let parts = match content {
        Content::Text(_) => return Vec::new(),
        Content::Parts(parts) => parts,
    };

    let mut images = Vec::new();
    let mut dropped_count: usize = 0;

    for part in parts {
        match part {
            ContentPart::ImageUrl { url, .. } => {
                if let Some(img) = extract_image_from_url(url) {
                    images.push(img);
                } else {
                    dropped_count += 1;
                    tracing::error!(
                        url_preview = %url.chars().take(120).collect::<String>(),
                        "[multimodal] Image was DROPPED and will NOT be sent to the LLM. \
                         Ollama backend only supports data:image/...;base64,... URLs. \
                         Pre-encode HTTP/file images to base64 data URLs before dispatch."
                    );
                }
            }
            ContentPart::ImageBase64 { data, .. } => {
                // Already base64 encoded, just remove the mime type prefix if present
                let base64_data = if data.contains(',') {
                    data.split(',').next_back().unwrap_or(data).to_string()
                } else {
                    data.clone()
                };
                images.push(base64_data);
            }
            ContentPart::Text { .. } => {
                // Text part, no image
            }
        }
    }

    if dropped_count > 0 {
        tracing::error!(
            dropped_count,
            kept_count = images.len(),
            "[multimodal] {} image(s) were silently dropped before reaching the LLM",
            dropped_count
        );
    }

    images
}

/// Extract a base64-encoded image from a URL.
///
/// Supports:
/// - Base64 data URLs (data:image/...;base64,...)
/// - HTTP/HTTPS URLs (not yet supported)
/// - Local file paths (not yet supported - requires async I/O)
fn extract_image_from_url(url: &str) -> Option<String> {
    // Check if it's a base64 data URL
    if url.starts_with("data:image/") {
        // Extract the base64 part after the comma
        if let Some(base64_part) = url.split(',').nth(1) {
            return Some(base64_part.to_string());
        }
        return None;
    }

    // Check if it's an HTTP/HTTPS URL
    if url.starts_with("http://") || url.starts_with("https://") {
        // Ollama's native /api/chat only accepts raw base64 arrays, not URLs.
        // This is usually reached when conversation history contains an
        // ImageUrl part (e.g. from an older session or a cross-backend switch).
        // The frontend always sends data: URLs, so this path is rare in
        // production — but when it hits, the image is silently lost, which is
        // a correctness hazard. Log at ERROR level with a recovery hint.
        tracing::error!(
            url_preview = %url.chars().take(120).collect::<String>(),
            "[multimodal] HTTP image URL dropped: Ollama only supports data:image/...;base64,... \
             URLs. Recovery: re-upload the image as a file, or switch to a cloud VLM backend \
             (OpenAI/Claude/Gemini) which accepts HTTP image URLs natively."
        );
        return None;
    }

    // For local file paths, we'd need async file I/O
    // Log that this is not supported and return None
    tracing::warn!(
        "Local file image loading is not yet supported: {}. Use base64 data URLs instead.",
        url
    );
    None
}

#[async_trait::async_trait]
impl LlmRuntime for OllamaRuntime {
    fn backend_id(&self) -> BackendId {
        BackendId::new(BackendId::OLLAMA) // Use Ollama backend ID
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    async fn is_available(&self) -> bool {
        // Try to ping Ollama
        match self
            .client
            .get(format!("{}/api/tags", self.config.endpoint))
            .timeout(Duration::from_secs(10))
            .send()
            .await
        {
            Ok(resp) => resp.status().is_success(),
            _ => false,
        }
    }

    async fn generate(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<LlmOutput, LlmError> {
        let start_time = Instant::now();
        let model = input.model.unwrap_or_else(|| self.model.clone());

        let url = format!("{}/api/chat", self.config.endpoint);
        tracing::debug!("Ollama: calling URL: {}", url);

        // Detect model capabilities — prefer the /api/show override.
        let caps = request_capabilities(self.capabilities_override.as_ref(), &self.model, &model);

        // Handle max_tokens: increased cap for thinking models
        // Thinking models need significant budget for both thinking AND response generation
        const MAX_TOKENS_CAP: usize = 32768; // 32k tokens - sufficient for extended thinking + response
        let num_predict = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => Some(MAX_TOKENS_CAP),
            Some(v) => Some(v.min(MAX_TOKENS_CAP)),
            None => Some(MAX_TOKENS_CAP),
        };

        // Determine tool support and prepare accordingly
        let supports_native_tools = caps.supports_tools;
        let has_tools = input.tools.as_ref().is_some_and(|t| !t.is_empty());

        // Only use native tools parameter for models that support it
        // For other models, tools will be injected into the system message
        let native_tools = if supports_native_tools {
            if let Some(input_tools) = &input.tools {
                if !input_tools.is_empty() {
                    let ollama_tools: Vec<OllamaTool> = input_tools
                        .iter()
                        .map(|tool| OllamaTool {
                            tool_type: "function".to_string(),
                            function: OllamaToolFunction {
                                name: tool.name.clone(),
                                description: tool.description.clone(),
                                parameters: tool.parameters.clone(),
                            },
                        })
                        .collect();
                    tracing::debug!(
                        "Ollama: using native tools API for {} tools",
                        ollama_tools.len()
                    );
                    Some(ollama_tools)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            // Model doesn't support native tools - will use text-based calling
            if has_tools {
                tracing::info!(
                    "Ollama: model {} doesn't support native tools, using text-based tool calling",
                    model
                );
            }
            None
        };

        // Determine context size: use max_context from params, or the model's real context length
        // from /api/show. Never hardcode — the API returns the accurate value (e.g., 131072 for qwen3.5).
        let num_ctx = input.params.max_context.or({
            if caps.max_context > 0 {
                {
                    let cap = std::env::var("NEOMIND_MAX_CONTEXT")
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(usize::MAX);
                    Some(caps.max_context.min(cap))
                }
            } else {
                None // Let Ollama use its default
            }
        });

        let options = if input.params.temperature.is_some()
            || num_predict.is_some()
            || input.params.top_p.is_some()
            || input.params.top_k.is_some()
            || num_ctx.is_some()
        {
            Some(OllamaOptions {
                temperature: input.params.temperature,
                num_predict,
                top_p: input.params.top_p,
                top_k: input.params.top_k,
                num_ctx,
                repeat_penalty: Some(1.05), // Prevent content repetition
                stop: None,
            })
        } else {
            None
        };

        // Thinking: unified effort (preferred) > legacy bool. See translate_thinking.
        let think = translate_thinking(
            caps.supports_thinking,
            input.params.thinking_effort,
            input.params.thinking_enabled,
        );

        // Honor grammar-constrained JSON output when requested on non-tool turns.
        let format: Option<serde_json::Value> = if native_tools.is_none() {
            if let Some(ref schema) = input.params.json_schema {
                Some(schema.clone())
            } else if input.params.json_mode == Some(true) {
                Some(serde_json::Value::String("json".to_string()))
            } else {
                None
            }
        } else {
            None
        };

        // Convert messages with tool injection for non-native models
        let messages = self.messages_to_ollama_with_tools(
            &input.messages,
            input.tools.as_deref(),
            supports_native_tools,
        );

        let request = OllamaChatRequest {
            model: model.clone(),
            messages,
            stream: false,
            options,
            think,
            tools: native_tools,
            format,
        };

        let request_json = serde_json::to_string(&request).map_err(LlmError::Serialization)?;
        tracing::debug!("Ollama: sending request to model: {}", model);

        let response = self
            .client
            .post(&url)
            .header("Content-Type", "application/json")
            .body(request_json)
            .timeout(self.config.timeout())
            .send()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| LlmError::Network(e.to_string()))?;

        if !status.is_success() {
            if let Ok(mut metrics) = self.metrics.write() {
                metrics.record_failure();
            }
            return Err(LlmError::Api {
                status: status.as_u16(),
                body,
            });
        }

        let ollama_response: OllamaChatResponse =
            serde_json::from_str(&body).map_err(LlmError::Serialization)?;

        // Handle response - use content field directly; fall back to thinking if content is empty
        // Ollama already separates content and thinking correctly in the API response.
        let mut response_text = if ollama_response.message.content.is_empty() {
            // Content is empty - use thinking field as fallback (for models like qwen3:1.7b)
            ollama_response.message.thinking.clone()
        } else {
            ollama_response.message.content.clone()
        };

        // Handle native tool calls from Ollama - preserve JSON format to keep tool ID
        let native_tool_calls = if !ollama_response.message.tool_calls.is_empty() {
            tracing::debug!(
                "Ollama: received {} native tool calls",
                ollama_response.message.tool_calls.len()
            );
            // Build JSON array to preserve tool IDs (OpenAI-compatible format)
            let tool_calls_json: Vec<serde_json::Value> = ollama_response
                .message
                .tool_calls
                .iter()
                .map(|tc| {
                    serde_json::json!({
                        "id": tc.id,
                        "name": tc.function.name,
                        "arguments": tc.function.arguments
                    })
                })
                .collect();
            // Keep text serialization for backward compat
            let json_str = serde_json::to_string(&tool_calls_json).unwrap_or_default();
            response_text.push_str(&json_str);
            Some(tool_calls_json)
        } else {
            None
        };

        let has_tool_calls = native_tool_calls.is_some();

        let result = Ok(LlmOutput {
            text: response_text,
            finish_reason: if has_tool_calls {
                FinishReason::ToolCalls
            } else if ollama_response.done {
                FinishReason::Stop
            } else {
                FinishReason::Error
            },
            usage: ollama_response.eval_count.map(|count| TokenUsage {
                prompt_tokens: ollama_response.prompt_eval_count.unwrap_or(0) as u32,
                completion_tokens: count as u32,
                total_tokens: (ollama_response.prompt_eval_count.unwrap_or(0) + count) as u32,
            }),
            // Include thinking content if present
            thinking: if ollama_response.message.thinking.is_empty() {
                None
            } else {
                Some(ollama_response.message.thinking.clone())
            },
            tool_calls: native_tool_calls,
        });

        // Record metrics
        let latency_ms = start_time.elapsed().as_millis() as u64;
        match &result {
            Ok(output) => {
                let tokens = output.usage.map_or(0, |u| u.completion_tokens as u64);
                if let Ok(mut metrics) = self.metrics.write() {
                    metrics.record_success(tokens, latency_ms);
                }
            }
            Err(_) => {
                if let Ok(mut metrics) = self.metrics.write() {
                    metrics.record_failure();
                }
            }
        }

        result
    }

    async fn generate_stream(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
        use tokio::sync::mpsc;

        let (tx, rx) = mpsc::channel(64);

        let model = input.model.unwrap_or_else(|| self.model.clone());
        let url = format!("{}/api/chat", self.config.endpoint);
        let client = self.client.clone();

        // Detect model capabilities — prefer the /api/show override.
        let caps = request_capabilities(self.capabilities_override.as_ref(), &self.model, &model);

        // Handle max_tokens: increased cap for thinking models
        // Thinking models need significant budget for both thinking AND response generation
        const MAX_TOKENS_CAP: usize = 32768; // 32k tokens - sufficient for extended thinking + response
        let num_predict = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => Some(MAX_TOKENS_CAP),
            Some(v) => Some(v.min(MAX_TOKENS_CAP)),
            None => Some(MAX_TOKENS_CAP),
        };

        // Determine tool support and prepare accordingly
        let supports_native_tools = caps.supports_tools;
        let has_tools = input.tools.as_ref().is_some_and(|t| !t.is_empty());

        // Only use native tools parameter for models that support it
        let native_tools = if supports_native_tools {
            if let Some(input_tools) = &input.tools {
                if !input_tools.is_empty() {
                    let ollama_tools: Vec<OllamaTool> = input_tools
                        .iter()
                        .map(|tool| OllamaTool {
                            tool_type: "function".to_string(),
                            function: OllamaToolFunction {
                                name: tool.name.clone(),
                                description: tool.description.clone(),
                                parameters: tool.parameters.clone(),
                            },
                        })
                        .collect();
                    tracing::debug!(
                        "Ollama: using native tools API for {} tools (stream)",
                        ollama_tools.len()
                    );
                    Some(ollama_tools)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            if has_tools {
                tracing::info!(
                    "Ollama: model {} doesn't support native tools, using text-based tool calling (stream)",
                    model
                );
            }
            None
        };

        // Determine context size: use max_context from params, or the model's real context length
        // from /api/show. Never hardcode — the API returns the accurate value (e.g., 131072 for qwen3.5).
        let num_ctx = input.params.max_context.or({
            if caps.max_context > 0 {
                {
                    let cap = std::env::var("NEOMIND_MAX_CONTEXT")
                        .ok()
                        .and_then(|v| v.parse::<usize>().ok())
                        .unwrap_or(usize::MAX);
                    Some(caps.max_context.min(cap))
                }
            } else {
                None // Let Ollama use its default
            }
        });

        let options = if input.params.temperature.is_some()
            || num_predict.is_some()
            || input.params.top_p.is_some()
            || input.params.top_k.is_some()
            || num_ctx.is_some()
        {
            Some(OllamaOptions {
                temperature: input.params.temperature,
                num_predict,
                top_p: input.params.top_p,
                top_k: input.params.top_k,
                num_ctx,
                repeat_penalty: Some(1.05), // Prevent content repetition
                stop: None,
            })
        } else {
            None
        };

        // Thinking: unified effort (preferred) > legacy bool. See translate_thinking.
        let think = translate_thinking(
            caps.supports_thinking,
            input.params.thinking_effort,
            input.params.thinking_enabled,
        );

        // Determine if we should send thinking to the client (for display purposes)
        // — effective unless the user explicitly disabled it.
        let effective_thinking = input
            .params
            .thinking_effort
            .map(|e| !e.is_disabled())
            .or(input.params.thinking_enabled)
            .unwrap_or(caps.supports_thinking);
        let should_send_thinking = effective_thinking;

        // Convert messages with tool injection for non-native models
        let messages = self.messages_to_ollama_with_tools(
            &input.messages,
            input.tools.as_deref(),
            supports_native_tools,
        );

        tracing::debug!(
            "Ollama: generate_stream - URL: {}, messages: {}, native_tools: {}, text_tools: {}",
            url,
            messages.len(),
            native_tools.is_some(),
            !supports_native_tools && has_tools
        );

        // Honor grammar-constrained JSON output when requested on non-tool turns.
        let format: Option<serde_json::Value> = if native_tools.is_none() {
            if let Some(ref schema) = input.params.json_schema {
                Some(schema.clone())
            } else if input.params.json_mode == Some(true) {
                Some(serde_json::Value::String("json".to_string()))
            } else {
                None
            }
        } else {
            None
        };

        // Log request details before creating the request
        tracing::debug!(
            "Ollama: stream request config - has_tools={}, think={:?}",
            native_tools.as_ref().is_some_and(|t| !t.is_empty()),
            think
        );

        // Capture stream_config for use in async block
        let stream_config = self.stream_config.clone();
        // Idle timeout for the streaming byte read (see `next_bytes_or_end`): a
        // stalled upstream SSE connection must force-complete the loop instead
        // of hanging `bytes_stream().next()` forever. openai already had this
        // (commit 162c73ff); ollama was missed.
        let read_idle_timeout = self.config.timeout();

        tokio::spawn(async move {
            let request = OllamaChatRequest {
                model: model.clone(),
                messages,
                stream: true,
                options,
                think,
                tools: native_tools,
                format,
            };

            let request_json = match serde_json::to_string(&request) {
                Ok(json) => {
                    tracing::debug!("Ollama: stream request prepared for model: {}", model);
                    json
                }
                Err(e) => {
                    let _ = tx.send(Err(LlmError::Serialization(e))).await;
                    return;
                }
            };

            let result = client
                .post(&url)
                .header("Content-Type", "application/json")
                .body(request_json)
                .send()
                .await;

            match result {
                Ok(response) => {
                    // BUSINESS LOG: LLM request started
                    tracing::info!("🚀 LLM request started: model={}", model);
                    let status = response.status();
                    if !status.is_success() {
                        let body = response.text().await.unwrap_or_default();
                        tracing::warn!(
                            status = status.as_u16(),
                            body = %body,
                            "Ollama error response"
                        );
                        let _ = tx
                            .send(Err(LlmError::Api {
                                status: status.as_u16(),
                                body,
                            }))
                            .await;
                        return;
                    }

                    // Handle SSE stream
                    let mut byte_stream = response.bytes_stream();
                    let mut buffer = Vec::new();
                    let mut _sent_done = false;
                    let mut tool_calls_sent = false; // Track if tool_calls have been sent
                    let mut total_bytes = 0usize;
                    let mut total_chars = 0usize; // Track total output characters
                    let mut thinking_chars = 0usize; // Track thinking characters separately
                    let mut thinking_start_time: Option<Instant> = None; // Track when thinking started
                    let mut terminate_early = false; // Flag to terminate stream early
                    let mut skip_remaining_thinking = false; // Skip thinking chunks but wait for content
                    let mut thinking_skip_start: Option<Instant> = None; // Track when thinking skip started
                    let mut last_thinking_chunk = String::new(); // Track last thinking chunk for loop detection
                    let mut consecutive_same_thinking = 0usize; // Count consecutive identical thinking chunks
                    let stream_start = Instant::now(); // Track stream duration
                    let mut last_progress_report = Instant::now(); // Track last progress report
                    let mut last_warning_index = 0usize; // Track last warning threshold sent
                    let mut terminate_early_reason: Option<String> = None; // Track reason for early termination

                    while let Some(chunk_result) =
                        super::next_bytes_or_end(&mut byte_stream, read_idle_timeout).await
                    {
                        // If consumer dropped the receiver, stop consuming the
                        // upstream Ollama body — otherwise we keep the local
                        // model running (wasting GPU/CPU) until it finishes.
                        if tx.is_closed() {
                            tracing::debug!(
                                "Stream consumer dropped, aborting upstream Ollama consumption"
                            );
                            return;
                        }
                        // Check for early termination flag
                        if terminate_early {
                            tracing::warn!(
                                "[ollama.rs] Early termination: {}",
                                terminate_early_reason
                                    .as_deref()
                                    .unwrap_or("unknown reason")
                            );
                            // Send error to client
                            let _ = tx
                                .send(Err(LlmError::Generation(
                                    terminate_early_reason
                                        .unwrap_or_else(|| "Stream terminated early".to_string()),
                                )))
                                .await;
                            break;
                        }

                        let elapsed = stream_start.elapsed();

                        // P0.2: Check and report progress at intervals
                        if stream_config.progress_enabled
                            && last_progress_report.elapsed() > Duration::from_secs(5)
                        {
                            let elapsed_secs = elapsed.as_secs();
                            let max_duration =
                                Duration::from_secs(stream_config.max_stream_duration_secs);
                            let remaining = max_duration.saturating_sub(elapsed);

                            // Send progress update through a special content marker
                            // We encode progress as a special comment in the thinking stream
                            let _progress_json = serde_json::json!({
                                "type": "progress",
                                "elapsed": elapsed_secs,
                                "remaining": remaining.as_secs(),
                                "stage": "streaming"
                            })
                            .to_string();

                            tracing::debug!(
                                "Stream progress: {}s elapsed, {}s remaining",
                                elapsed_secs,
                                remaining.as_secs()
                            );

                            last_progress_report = Instant::now();
                        }

                        // P0.2: Check warning thresholds
                        if stream_config.progress_enabled {
                            for (i, threshold) in
                                stream_config.warning_thresholds.iter().enumerate()
                            {
                                if i >= last_warning_index
                                    && elapsed >= Duration::from_secs(*threshold)
                                {
                                    let elapsed_secs = elapsed.as_secs();
                                    let max_duration =
                                        Duration::from_secs(stream_config.max_stream_duration_secs);
                                    let remaining = max_duration.saturating_sub(elapsed);

                                    // Send warning through progress mechanism
                                    let _warning_json = serde_json::json!({
                                        "type": "warning",
                                        "message": format!("执行中... 已耗时 {} 秒，剩余约 {} 秒",
                                            elapsed_secs, remaining.as_secs()),
                                        "elapsed": elapsed_secs,
                                        "remaining": remaining.as_secs()
                                    })
                                    .to_string();

                                    tracing::info!(
                                        "Stream warning at {}s: {}s remaining",
                                        elapsed_secs,
                                        remaining.as_secs()
                                    );

                                    last_warning_index = i + 1;
                                }
                            }
                        }

                        // Check for timeout
                        let max_duration =
                            Duration::from_secs(stream_config.max_stream_duration_secs);
                        if elapsed > max_duration {
                            let error_msg = format!(
                                "Stream timeout after {} seconds",
                                stream_config.max_stream_duration_secs
                            );
                            tracing::warn!("{}", error_msg);
                            let _ = tx.send(Err(LlmError::Generation(error_msg))).await;
                            return;
                        }
                        match chunk_result {
                            Ok(chunk) => {
                                // Empty chunks are normal in HTTP streaming - don't break on them
                                // Just skip empty chunks but continue processing
                                if chunk.is_empty() {
                                    tracing::debug!(
                                        "[ollama.rs] Skipping empty chunk, continuing stream"
                                    );
                                    continue;
                                }
                                total_bytes += chunk.len();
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

                                    let json_str = if let Some(prefix) = line.strip_prefix("data: ")
                                    {
                                        prefix
                                    } else if let Some(prefix) = line.strip_prefix("data:") {
                                        prefix
                                    } else {
                                        &line
                                    };

                                    // Debug: log the raw response
                                    tracing::debug!("Ollama raw response: {}", json_str);

                                    if let Ok(ollama_chunk) =
                                        serde_json::from_str::<OllamaStreamResponse>(json_str)
                                    {
                                        // Handle native tool calls - preserve JSON format to keep tool ID
                                        if !ollama_chunk.message.tool_calls.is_empty() {
                                            // BUSINESS LOG: Tool calls detected
                                            let tool_names: Vec<&str> = ollama_chunk
                                                .message
                                                .tool_calls
                                                .iter()
                                                .map(|t| t.function.name.as_str())
                                                .collect();
                                            tracing::info!(
                                                "🔧 LLM requested {} tool calls: {}",
                                                tool_names.len(),
                                                tool_names.join(", ")
                                            );
                                            // Build JSON array to preserve tool IDs (OpenAI-compatible format)
                                            let tool_calls_json: Vec<serde_json::Value> =
                                                ollama_chunk
                                                    .message
                                                    .tool_calls
                                                    .iter()
                                                    .map(|tc| {
                                                        serde_json::json!({
                                                            "id": tc.id,
                                                            "name": tc.function.name,
                                                            "arguments": tc.function.arguments
                                                        })
                                                    })
                                                    .collect();
                                            let json_str = serde_json::to_string(&tool_calls_json)
                                                .unwrap_or_default();
                                            tracing::debug!(
                                                "Ollama: converted tool_calls to JSON: {}",
                                                json_str
                                            );
                                            let _ = tx.send(Ok((json_str, false))).await;

                                            // CRITICAL FIX: Don't return immediately!
                                            // Continue consuming the stream until done=true to avoid:
                                            // 1. Leaving unconsumed data in the HTTP connection
                                            // 2. Causing issues with subsequent requests
                                            // 3. Leaving the stream in an inconsistent state
                                            //
                                            // Set a flag to ignore any further thinking/content after tool_calls
                                            // But still process the stream until Ollama sends done=true
                                            tracing::debug!(
                                                "[ollama.rs] Tool calls sent, will continue consuming stream until done=true (ignoring further content)"
                                            );
                                            tool_calls_sent = true;
                                            // Don't return here - let the stream continue until done=true
                                            // Continue to the next iteration to process remaining chunks
                                            continue;
                                        }

                                        // IMPORTANT: Skip processing thinking/content if tool_calls were already sent
                                        if tool_calls_sent {
                                            // Skip - don't send any more chunks to the client
                                        } else if !ollama_chunk.message.thinking.is_empty()
                                            && !skip_remaining_thinking
                                        {
                                            // IMPORTANT: Process content BEFORE checking done flag
                                            // The final chunk with done=true may still contain content that must be sent
                                            // CRITICAL FIX: Only send thinking if user requested it AND model supports it
                                            // qwen3 models generate thinking but we filter it out for performance

                                            // Track thinking characters for loop detection
                                            let thinking_content = &ollama_chunk.message.thinking;
                                            thinking_chars += thinking_content.chars().count();
                                            total_chars += thinking_content.chars().count();

                                            // SAFETY CHECK 1: Total characters limit (hard cutoff)
                                            if total_chars > stream_config.max_total_chars {
                                                tracing::error!(
                                                    "[ollama.rs] CRITICAL: Total chars limit reached ({} > {}). Terminating stream to prevent infinite loop.",
                                                    total_chars,
                                                    stream_config.max_total_chars
                                                );
                                                terminate_early_reason = Some(format!(
                                                    "Total output limit reached: {} chars",
                                                    total_chars
                                                ));
                                                terminate_early = true;
                                                break;
                                            }

                                            // Track when thinking started
                                            if thinking_start_time.is_none() {
                                                thinking_start_time = Some(Instant::now());
                                            }

                                            // Check if thinking has gone on too long
                                            if let Some(start) = thinking_start_time
                                                && start.elapsed()
                                                    > stream_config.max_thinking_time()
                                                && !skip_remaining_thinking
                                            {
                                                tracing::warn!(
                                                    "[ollama.rs] Thinking timeout ({:?} elapsed, {} chars). Skipping remaining thinking, waiting for content.",
                                                    start.elapsed(),
                                                    thinking_chars
                                                );
                                                // Skip future thinking chunks but continue stream for content
                                                skip_remaining_thinking = true;
                                                thinking_skip_start = Some(Instant::now());
                                            }

                                            // If thinking was skipped but model keeps producing
                                            // thinking for too long, terminate. 30s grace window
                                            // after skip: if no content arrives in that window,
                                            // the model is in a thinking loop and will burn the
                                            // full stream timeout (default ~20min) before the
                                            // outer guard fires. Cut it short so the caller sees
                                            // a fast failure and can recover (e.g. voice-assistant
                                            // FSM returns to LISTENING, user can retry).
                                            if skip_remaining_thinking
                                                && let Some(skip_start) = thinking_skip_start
                                                && skip_start.elapsed() > Duration::from_secs(30)
                                            {
                                                tracing::warn!(
                                                    "[ollama.rs] Model still producing thinking 30s after skip. Terminating stream."
                                                );
                                                terminate_early = true;
                                                terminate_early_reason = Some("Thinking timeout - model stuck in thinking loop".to_string());
                                            }

                                            // Detect consecutive identical thinking chunks (model stuck in loop)
                                            if thinking_content == &last_thinking_chunk {
                                                consecutive_same_thinking += 1;
                                                if consecutive_same_thinking
                                                    > stream_config.max_thinking_loop
                                                {
                                                    tracing::warn!(
                                                        "[ollama.rs] Model stuck in thinking loop ({} identical chunks: \"{}\"). Skipping remaining thinking, waiting for content.",
                                                        consecutive_same_thinking,
                                                        thinking_content
                                                    );
                                                    // Skip future thinking chunks but continue stream for content
                                                    if !skip_remaining_thinking {
                                                        skip_remaining_thinking = true;
                                                        thinking_skip_start = Some(Instant::now());
                                                    }
                                                }
                                            } else {
                                                consecutive_same_thinking = 0;
                                                last_thinking_chunk = thinking_content.clone();
                                            }

                                            // SAFETY CHECK 2: Detect if model is stuck in thinking loop
                                            if thinking_chars > stream_config.max_thinking_chars {
                                                tracing::warn!(
                                                    "[ollama.rs] Max thinking chars reached ({} > {}). Skipping remaining thinking chunks, waiting for content.",
                                                    thinking_chars,
                                                    stream_config.max_thinking_chars
                                                );
                                                // Skip future thinking chunks but continue stream for content
                                                if !skip_remaining_thinking {
                                                    skip_remaining_thinking = true;
                                                    thinking_skip_start = Some(Instant::now());
                                                }
                                            }

                                            if should_send_thinking {
                                                let _ = tx
                                                    .send(Ok((
                                                        ollama_chunk.message.thinking.clone(),
                                                        true,
                                                    )))
                                                    .await;
                                            } else {
                                                // Skip thinking content - model generated it but we don't want it
                                                tracing::debug!(
                                                    "Ollama generated thinking (len={}, total_thinking={}) but filtering it out (effort={:?}, model_supports={})",
                                                    ollama_chunk.message.thinking.chars().count(),
                                                    thinking_chars,
                                                    input.params.thinking_effort,
                                                    caps.supports_thinking
                                                );
                                                // Don't send thinking chunks to the client
                                            }
                                        }

                                        // Then send response content (final answer)
                                        // Only process content if tool_calls haven't been sent yet
                                        if !tool_calls_sent
                                            && !ollama_chunk.message.content.is_empty()
                                        {
                                            let content = &ollama_chunk.message.content;
                                            // Content from Ollama's message.content is the actual response.
                                            // Thinking is already separated in message.thinking field.
                                            total_chars += content.chars().count();
                                            let _ = tx.send(Ok((content.clone(), false))).await;
                                        }

                                        if ollama_chunk.done {
                                            // BUSINESS LOG: Stream completion summary
                                            // Use accumulated counters, not final chunk (which is often empty)
                                            let actual_content_len =
                                                total_chars.saturating_sub(thinking_chars);

                                            tracing::info!(
                                                "✅ LLM stream complete: thinking={} chars, content={} chars, total_chunks={}, prompt_eval={:?}, eval={:?}",
                                                thinking_chars,
                                                actual_content_len,
                                                total_bytes / 300, // Rough chunk count estimate
                                                ollama_chunk.prompt_eval_count,
                                                ollama_chunk.eval_count
                                            );

                                            // Emit usage even when 0/MAX so End can
                                            // distinguish invalid meters from missing usage.
                                            if let Some(prompt_tokens) =
                                                ollama_chunk.prompt_eval_count
                                            {
                                                let pt = prompt_tokens as u32;
                                                let _ = tx
                                                    .send(Ok((
                                                        format!(
                                                            "\n__NEOMIND_TOKEN_PROMPT:{}__",
                                                            pt
                                                        ),
                                                        false,
                                                    )))
                                                    .await;
                                            }

                                            // A round that ends in tool calls and no prose is
                                            // the ordinary shape of an agentic turn: the model
                                            // went straight to the tool. Two reasons this is not
                                            // the "token budget" warning the comment here used to
                                            // claim — that is the branch below, where nothing at
                                            // all came back. First, this branch is only reached
                                            // when tool calls were parsed and sent, so the model
                                            // did produce something. Second, the code above
                                            // deliberately drops content that arrives *after*
                                            // the tool calls, so a zero here is partly this
                                            // function's own doing. It is logged at debug; the
                                            // tool execution that follows is logged at info, and
                                            // that is the line worth reading.
                                            if actual_content_len == 0 && tool_calls_sent {
                                                tracing::debug!(
                                                    "Stream ended with tool calls and no prose — the ordinary shape of a tool round"
                                                );
                                            } else if actual_content_len == 0 {
                                                tracing::warn!(
                                                    "⚠️  Stream ended with no content! Token budget may have been exhausted during thinking."
                                                );
                                            }

                                            _sent_done = true;
                                            return;
                                        }
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(LlmError::Network(e.to_string()))).await;
                                return;
                            }
                        }
                    }

                    if !_sent_done {
                        // Channel closed without done signal - log this as it might indicate a problem
                        tracing::warn!(
                            "Ollama stream closed prematurely without done signal, {} bytes transferred",
                            total_bytes
                        );
                        // Receiver will handle EOF
                    }
                }
                Err(e) => {
                    tracing::debug!("[ollama.rs] Request failed: {}", e);
                    let _ = tx.send(Err(LlmError::Network(e.to_string()))).await;
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }

    fn max_context_length(&self) -> usize {
        // Prefer capabilities_override (from /api/show), fall back to name-based detection
        self.capabilities_override
            .as_ref()
            .map(|c| c.max_context)
            .unwrap_or_else(|| detect_model_capabilities(&self.model).max_context)
    }

    fn supports_multimodal(&self) -> bool {
        // Prefer the /api/show override; fall back to name detection.
        self.capabilities_override
            .as_ref()
            .map(|c| c.supports_multimodal)
            .unwrap_or_else(|| detect_model_capabilities(&self.model).supports_multimodal)
    }

    fn capabilities(&self) -> BackendCapabilities {
        // Use override if available (from storage/API detection), otherwise detect from name
        let caps = self
            .capabilities_override
            .as_ref()
            .cloned()
            .unwrap_or_else(|| detect_model_capabilities(&self.model));

        let mut builder = BackendCapabilities::builder()
            .streaming()
            .max_context(caps.max_context);

        // Conditionally add capabilities based on model detection
        if caps.supports_multimodal {
            builder = builder.multimodal();
        }
        if caps.supports_thinking {
            builder = builder.thinking_display();
        }
        if caps.supports_tools {
            builder = builder.function_calling();
        }

        // Ollama supports both `think: true/false` and `think: "low"|"medium"|"high"`
        // (see OllamaThink), so declare discrete effort levels when the model thinks.
        builder = builder.reasoning(ReasoningCapabilities {
            supported_efforts: if caps.supports_thinking {
                vec![
                    ThinkingEffort::None,
                    ThinkingEffort::Low,
                    ThinkingEffort::Medium,
                    ThinkingEffort::High,
                ]
            } else {
                Vec::new()
            },
            default_effort: if caps.supports_thinking {
                Some(ThinkingEffort::High)
            } else {
                None
            },
            mandatory: false,
            control: ReasoningControl::Level,
        });

        builder.build()
    }

    fn metrics(&self) -> BackendMetrics {
        self.metrics
            .read()
            .map(|m| m.clone())
            .unwrap_or_else(|_| BackendMetrics::default())
    }
}

// Ollama API types

#[derive(Debug, Serialize)]
struct OllamaChatRequest {
    model: String,
    messages: Vec<OllamaMessage>,
    stream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<OllamaOptions>,
    /// Enable thinking/reasoning output (true/false or "high"/"medium"/"low")
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<OllamaThink>,
    /// Tools for function calling (OpenAI-compatible format)
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<OllamaTool>>,
    /// Output format - "json" or a JSON Schema object for structured output
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<serde_json::Value>,
}

/// Thinking level for Ollama models that support reasoning.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum OllamaThink {
    /// Boolean enable/disable
    Bool(bool),
    /// Reasoning intensity level
    Level(String),
}

impl From<bool> for OllamaThink {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<&str> for OllamaThink {
    fn from(value: &str) -> Self {
        Self::Level(value.to_string())
    }
}

#[derive(Debug, Serialize)]
struct OllamaMessage {
    #[serde(skip_serializing_if = "String::is_empty")]
    role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    content: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    images: Vec<String>,
    /// Tool calls made by the assistant (for multi-turn conversations)
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<serde_json::Value>>,
    /// Tool name for tool result messages (Ollama-specific format)
    /// When role is "tool", this field specifies which tool this result is for
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
}

#[derive(Debug, Serialize)]
struct OllamaOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    temperature: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    num_predict: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_k: Option<u32>,
    /// Context window size - CRITICAL for Qwen3 to prevent repetition loops
    /// Qwen3 requires >= 16k context to avoid infinite repetition (Ollama 0.6.7+ fix)
    #[serde(skip_serializing_if = "Option::is_none")]
    num_ctx: Option<usize>,
    /// Repeat penalty to prevent model from repeating itself (1.0 = disabled, higher = more penalty)
    #[serde(skip_serializing_if = "Option::is_none")]
    repeat_penalty: Option<f32>,
    /// Stop sequences to prevent model from generating unwanted content
    #[serde(skip_serializing_if = "Option::is_none")]
    stop: Option<Vec<String>>,
}

/// Translate the unified `thinking_effort` (falling back to the legacy
/// `thinking_enabled` bool) into Ollama's `think` parameter.
///
/// Precedence: `thinking_effort` > `thinking_enabled`. When the model doesn't
/// support thinking, we never force-enable (send nothing → model default).
/// `None` maps to `Bool(false)` (explicitly disable); `Low`/`Medium` map to
/// Ollama's `think: "low"/"medium"` levels (Ollama 0.6.x+); `High` and above
/// map to `Bool(true)` (full thinking).
fn translate_thinking(
    model_supports_thinking: bool,
    effort: Option<ThinkingEffort>,
    enabled: Option<bool>,
) -> Option<OllamaThink> {
    match effort {
        Some(ThinkingEffort::None) => Some(OllamaThink::Bool(false)),
        Some(ThinkingEffort::Low) if model_supports_thinking => {
            Some(OllamaThink::Level("low".into()))
        }
        Some(ThinkingEffort::Medium) if model_supports_thinking => {
            Some(OllamaThink::Level("medium".into()))
        }
        Some(ThinkingEffort::High | ThinkingEffort::XHigh | ThinkingEffort::Max)
            if model_supports_thinking =>
        {
            Some(OllamaThink::Bool(true))
        }
        // Fall back to the legacy boolean control.
        None => match enabled {
            Some(false) => Some(OllamaThink::Bool(false)),
            Some(true) if model_supports_thinking => Some(OllamaThink::Bool(true)),
            _ => None,
        },
        _ => None,
    }
}

/// Model capability information
#[derive(Debug, Clone)]
pub struct ModelCapability {
    pub supports_tools: bool,
    pub supports_thinking: bool,
    pub supports_multimodal: bool,
    /// Maximum context window in tokens
    pub max_context: usize,
}

/// Resolve capabilities for a request.
///
/// Prefer the accurate `capabilities_override` populated from Ollama's
/// `/api/show` (or a user capability override), falling back to name-based
/// heuristics. The override is only used when the request targets `self.model`
/// — if the caller overrides `input.model` to something else, the cached
/// override may not apply to it, so we fall back to name detection for that
/// model. This mirrors `capabilities()`/`max_context_length()` (which already
/// prefer the override); it fixes `generate`/`generate_stream`, which used
/// name heuristics directly and could send `think: true` to a distilled
/// qwen3 with no attention heads, or never enable thinking for `qwq`/`glm-z1`.
fn request_capabilities(
    self_override: Option<&ModelCapability>,
    self_model: &str,
    model: &str,
) -> ModelCapability {
    if model == self_model
        && let Some(caps) = self_override
    {
        return caps.clone();
    }
    detect_model_capabilities(model)
}

/// Detect model capabilities from model name
///
/// Based on Ollama official documentation: https://docs.ollama.com/capabilities/thinking
/// Supported thinking models: Qwen 3, GPT-OSS, DeepSeek-v3.1, DeepSeek R1
///
/// Context window sizes are based on official model documentation:
/// - Qwen2/Qwen2.5: 32k for most variants, 128k for some
/// - Qwen3/Qwen3-VL: 32k
/// - Llama 3.x: 8k for 8b models
/// - DeepSeek R1: 64k
/// - Mistral: 32k
/// - Gemma: 8k
/// - Phi: 32k for Phi-3
fn detect_model_capabilities(model_name: &str) -> ModelCapability {
    // Models that support thinking/reasoning — single source of truth in
    // neomind-core (`detect_thinking`), covering Qwen3/GPT-OSS/DeepSeek-R1/
    // QwQ/GLM-Z1/o1/o3. The old per-family list here missed `qwq`/`glm-z1`
    // and diverged from the API handler's rule.
    let supports_thinking = neomind_core::llm::detect_thinking(model_name);

    // Tool calling — registry (supports_function_calling) with name fallback.
    let supports_tools = neomind_core::llm::detect_tools_capability(model_name);

    // Multimodal (vision) capability — delegate to neomind-core's layered
    // detection: LiteLLM registry → conservative heuristic → false.
    //
    // This replaces a large per-family pattern list that had false positives
    // (e.g. `qwen3.5` matching text-only models). The centralized detector
    // is the single source of truth — see `neomind_core::llm::capability` and
    // `neomind_core::llm::registry` for the data sources.
    //
    // For accurate runtime detection, prefer `capabilities_override` populated
    // from Ollama's `/api/show` endpoint (returned as the `capabilities` array
    // by the `runtime_capabilities()` method on this struct).
    let supports_multimodal = neomind_core::llm::detect_vision_capability(model_name);

    // Maximum context window: prefer LiteLLM registry (curated, model-specific)
    // then fall back to Ollama-specific context sizes tuned for local models.
    let max_context = neomind_core::llm::registry::lookup_max_input_tokens(model_name)
        .unwrap_or_else(|| detect_model_context(model_name));

    ModelCapability {
        supports_tools,
        supports_thinking,
        supports_multimodal,
        max_context,
    }
}

/// Detect maximum context window size for a model.
///
fn has_token(norm: &str, token: &str) -> bool {
    norm.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part == token)
}

/// Detect model context window size from local model name heuristics.
///
/// Shared by Ollama and llamacpp/API capability lookups so both surfaces agree.
/// Returns the maximum context window in tokens (falls back to 128k for unknown
/// modern models).
pub fn detect_model_context(model_name: &str) -> usize {
    let norm = model_name.to_lowercase().replace('_', "-");

    // Qwen family (qwen3.5/3.6 256k, qwen3/qwen2.5 128k, qwen2-128 128k, legacy 32k)
    if norm.contains("qwen") {
        if norm.contains("qwen3.5")
            || norm.contains("qwen3-5")
            || norm.contains("qwen3.6")
            || norm.contains("qwen3-6")
        {
            return 262_144;
        }
        if norm.contains("qwen3")
            || norm.contains("qwen2.5")
            || norm.contains("qwen2-5")
            || (norm.contains("qwen2") && norm.contains("128"))
        {
            return 131_072;
        }
        return 32_768;
    }

    // Llama 3.1+/4 family (extended context — MUST precede generic llama3/llama-3)
    if norm.contains("llama4")
        || norm.contains("llama-4")
        || norm.contains("llama3.1")
        || norm.contains("llama-3.1")
        || norm.contains("llama3.2")
        || norm.contains("llama-3.2")
        || norm.contains("llama3.3")
        || norm.contains("llama-3.3")
        || norm.contains("llama3.4")
        || norm.contains("llama-3.4")
    {
        return 128_000;
    }

    // Legacy Llama 3.0 family (all 8b/70b/405b are 8k native context)
    if norm.contains("llama3") || norm.contains("llama-3") {
        return 8_192;
    }

    // DeepSeek family
    if norm.contains("deepseek") {
        return 64_000;
    }

    // Mistral family (including ministral/Mistral Small/Mixtral/Large)
    if norm.contains("mistral") || norm.contains("ministral") || norm.contains("mixtral") {
        if norm.contains("ministral") {
            return 128_000;
        }
        if norm.contains("mixtral") {
            return 32_768;
        }
        if norm.contains("large") {
            return 128_000;
        }
        return 32_768;
    }

    // Gemma family (Gemma 4 / Gemma 3 MUST precede legacy Gemma 1/2)
    if norm.contains("gemma4") || norm.contains("gemma-4") {
        if has_token(&norm, "26b") || has_token(&norm, "31b") {
            return 262_144;
        }
        return 131_072;
    }
    if norm.contains("gemma3") || norm.contains("gemma-3") {
        if has_token(&norm, "1b") {
            return 32_768;
        }
        return 131_072;
    }
    if norm.contains("gemma") {
        if norm.contains("gemma2") || norm.contains("gemma-2") {
            return 9_216;
        }
        return 8_192;
    }

    // Phi family
    if norm.starts_with("phi")
        || norm.contains("/phi")
        || norm.contains(":phi")
        || norm.contains("-phi")
    {
        if norm.contains("phi-3") || norm.contains("phi3") {
            return 32_768;
        }
        if norm.contains("phi-2") || norm.contains("phi2") {
            return 2_048;
        }
        return 32_768;
    }

    // Code models
    if norm.contains("codellama") || norm.contains("code-llama") {
        return 16_384;
    }
    if norm.contains("codestral") {
        return 32_768;
    }

    // Safe default for unknown modern models
    128_000
}

/// Tool definition in OpenAI-compatible format for Ollama.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OllamaTool {
    /// Tool type (always "function" for function calling)
    #[serde(rename = "type")]
    tool_type: String,
    /// Function definition
    function: OllamaToolFunction,
}

/// Function definition for tool calling.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OllamaToolFunction {
    /// Function name
    name: String,
    /// Function description
    description: String,
    /// Function parameters as JSON Schema
    parameters: serde_json::Value,
}

/// Response from Ollama /api/show endpoint
#[derive(Debug, Clone, Deserialize)]
struct OllamaShowResponse {
    /// Model name (not always present in /api/show response)
    #[serde(default)]
    #[allow(dead_code)]
    name: Option<String>,
    /// Model capabilities from Ollama API, e.g. ["completion", "vision", "tools", "thinking"]
    #[serde(default)]
    capabilities: Vec<String>,
    /// Model details - Ollama returns flat key-value pairs like "llama.context_length": 8192
    #[serde(default)]
    model_info: std::collections::HashMap<String, serde_json::Value>,
}

impl OllamaShowResponse {
    /// Check if the model supports vision/multimodal.
    /// Prioritizes the Ollama API `capabilities` array (accurate) over model_info heuristic.
    fn supports_vision(&self) -> bool {
        // Priority 1: Check Ollama's capabilities array — the authoritative source
        if self.capabilities.iter().any(|c| c == "vision") {
            return true;
        }
        // Priority 2: Fallback to model_info keys for older Ollama versions
        if self.model_info.keys().any(|k| {
            k.contains(".vision.")
                || k.contains("vision_encoder")
                || k.contains("projector")
                || k.contains("image_token_id")
        }) {
            return true;
        }
        false
    }

    /// Get the context length
    fn context_length(&self) -> Option<usize> {
        for (key, value) in &self.model_info {
            if key.ends_with(".context_length")
                && let Some(v) = value.as_u64()
            {
                return Some(v as usize);
            }
        }
        None
    }

    /// Check if model has attention heads (indicates reasoning capability)
    fn has_attention_heads(&self) -> bool {
        self.model_info
            .keys()
            .any(|k| k.contains(".attention.head_count"))
    }
}

/// Tool call returned by the model.
#[derive(Debug, Clone, Deserialize)]
struct OllamaToolCall {
    /// Tool call ID (for tracking)
    #[allow(dead_code)]
    id: Option<String>,
    /// Type of tool call (always "function")
    #[serde(rename = "type")]
    #[allow(dead_code)]
    call_type: Option<String>,
    /// Function to call
    function: OllamaCalledFunction,
}

/// Function call details.
#[derive(Debug, Clone, Deserialize)]
struct OllamaCalledFunction {
    /// Index of this function call in multi-tool scenarios (Ollama-specific, reserved)
    #[serde(default)]
    _index: Option<usize>,
    /// Function name
    name: String,
    /// Function arguments - can be either a JSON object or string
    #[serde(deserialize_with = "deserialize_arguments")]
    arguments: serde_json::Value,
}

/// Deserialize arguments field - handles both JSON object and string formats
fn deserialize_arguments<'de, D>(deserializer: D) -> Result<serde_json::Value, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ArgumentsVisitor;

    impl<'de> serde::de::Visitor<'de> for ArgumentsVisitor {
        type Value = serde_json::Value;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("a JSON object or string")
        }

        fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            serde_json::from_str(value).map_err(E::custom)
        }

        fn visit_map<M>(self, map: M) -> Result<Self::Value, M::Error>
        where
            M: serde::de::MapAccess<'de>,
        {
            serde_json::Value::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_any(ArgumentsVisitor)
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct OllamaChatResponse {
    model: String,
    created_at: String,
    message: OllamaResponseMessage,
    done: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_eval_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    eval_count: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct OllamaStreamResponse {
    done: bool,
    #[serde(default)]
    message: OllamaResponseMessage,
    /// Prompt tokens evaluated (available in final chunk when done=true)
    #[serde(default)]
    prompt_eval_count: Option<usize>,
    /// Completion tokens generated (available in final chunk when done=true)
    #[serde(default)]
    eval_count: Option<usize>,
}

#[derive(Debug, Deserialize, Default)]
struct OllamaResponseMessage {
    #[serde(default)]
    _role: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    thinking: String,
    /// Tool calls made by the model (OpenAI-compatible format)
    #[serde(default)]
    tool_calls: Vec<OllamaToolCall>,
}

use tokio_stream;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ollama_config() {
        let config = OllamaConfig::new("llama3:8b");
        assert_eq!(config.model, "llama3:8b");
        assert_eq!(config.endpoint, "http://localhost:11434");
    }

    #[test]
    fn test_ollama_config_with_endpoint() {
        let config = OllamaConfig::new("qwen3-vl:2b").with_endpoint("http://192.168.1.100:11434");
        assert_eq!(config.endpoint, "http://192.168.1.100:11434");
    }

    #[test]
    fn test_request_capabilities_prefers_override_for_self_model() {
        let override_caps = ModelCapability {
            supports_tools: true,
            supports_thinking: true,
            supports_multimodal: true,
            max_context: 65536,
        };

        // Request targets self.model → the accurate /api/show override wins
        // over the name heuristic.
        let caps = request_capabilities(Some(&override_caps), "qwen3:32b", "qwen3:32b");
        assert_eq!(caps.max_context, 65536);
        assert!(caps.supports_multimodal);
        assert!(caps.supports_thinking);
    }

    #[test]
    fn test_translate_thinking() {
        // effort takes precedence over the legacy bool.
        assert_eq!(
            translate_thinking(true, Some(ThinkingEffort::None), Some(true)),
            Some(OllamaThink::Bool(false))
        );
        assert_eq!(
            translate_thinking(true, Some(ThinkingEffort::Low), None),
            Some(OllamaThink::Level("low".into()))
        );
        assert_eq!(
            translate_thinking(true, Some(ThinkingEffort::Medium), None),
            Some(OllamaThink::Level("medium".into()))
        );
        assert_eq!(
            translate_thinking(true, Some(ThinkingEffort::High), Some(false)),
            Some(OllamaThink::Bool(true))
        );
        // Fallback to legacy bool when effort is None.
        assert_eq!(
            translate_thinking(true, None, Some(false)),
            Some(OllamaThink::Bool(false))
        );
        assert_eq!(
            translate_thinking(true, None, Some(true)),
            Some(OllamaThink::Bool(true))
        );
        // Never force-enable on a model that doesn't support thinking.
        assert_eq!(
            translate_thinking(false, Some(ThinkingEffort::High), None),
            None
        );
        assert_eq!(
            translate_thinking(false, Some(ThinkingEffort::None), None),
            Some(OllamaThink::Bool(false))
        );
    }

    #[test]
    fn test_request_capabilities_falls_back_to_name_detection_for_other_model() {
        let override_caps = ModelCapability {
            supports_tools: true,
            supports_thinking: true,
            supports_multimodal: true,
            max_context: 65536,
        };

        // The override is for self.model; a request targeting a different
        // model must NOT inherit it — name heuristics apply instead.
        let caps = request_capabilities(Some(&override_caps), "qwen3:32b", "gemma3:4b");
        assert_ne!(
            caps.max_context, 65536,
            "must not inherit the other model's override"
        );
    }

    #[test]
    fn test_request_capabilities_no_override_uses_detection() {
        let caps = request_capabilities(None, "qwen3:32b", "qwen3:32b");
        // No override → name heuristics: qwen3 detects as thinking-capable.
        assert!(caps.supports_thinking);
    }

    #[test]
    fn detect_model_context_handles_modern_gemma_llama_qwen() {
        assert_eq!(detect_model_context("gemma-4-e4b-it"), 131_072);
        assert_eq!(detect_model_context("gemma-4-31b-it"), 262_144);
        assert_eq!(detect_model_context("gemma3:1b"), 32_768);
        assert_eq!(detect_model_context("gemma-3-1b"), 32_768);
        assert_eq!(detect_model_context("gemma3:4b"), 131_072);
        assert_eq!(detect_model_context("gemma-3-4b"), 131_072);
        assert_eq!(detect_model_context("gemma2:9b"), 9_216);
        assert_eq!(detect_model_context("llama-3.2-3b"), 128_000);
        assert_eq!(detect_model_context("llama3.1:8b"), 128_000);
        assert_eq!(detect_model_context("llama3:8b"), 8_192);
        assert_eq!(detect_model_context("llama3:70b"), 8_192);
        assert_eq!(detect_model_context("qwen3.5:4b"), 262_144);
        assert_eq!(detect_model_context("qwen3_5-4b"), 262_144);
        assert_eq!(detect_model_context("qwen3:8b"), 131_072);
        assert_eq!(detect_model_context("phi2"), 2_048);
        assert_eq!(detect_model_context("phi-3:mini"), 32_768);
        assert_eq!(detect_model_context("codellama:7b"), 16_384);
        assert_eq!(detect_model_context("mistral-large"), 128_000);
        assert_eq!(detect_model_context("deepseek-r1:7b"), 64_000);
    }

    #[test]
    fn messages_to_ollama_omits_synthetic_image_marker_when_images_present() {
        let rt = OllamaRuntime::new(OllamaConfig::new("qwen3.5:4b")).expect("ollama runtime");
        let msg = Message::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::text("图里是什么动物？"),
                ContentPart::image_base64("YWJj", "image/jpeg"),
            ]),
        );
        let converted = rt.messages_to_ollama_with_tools(&[msg], None, true);
        assert_eq!(converted.len(), 1);
        assert_eq!(converted[0].images, vec!["YWJj".to_string()]);
        assert_eq!(converted[0].content, "图里是什么动物？");
        assert!(
            !converted[0].content.contains("[Image:"),
            "synthetic [Image: ...] marker must not be sent alongside inline image bytes"
        );
    }
}

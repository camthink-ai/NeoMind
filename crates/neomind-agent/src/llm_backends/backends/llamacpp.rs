//! llama.cpp standalone server backend implementation.
//!
//! Supports the llama.cpp server (llama-server) which provides an OpenAI-compatible
//! API with additional llama.cpp-specific features:
//! - `/v1/chat/completions` for text generation (streaming and non-streaming)
//! - `/health` for health checks
//! - `/props` for server property discovery
//! - `reasoning_content` field for thinking/reasoning models
//! - `cache_prompt` for KV cache reuse

use std::pin::Pin;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use futures::Stream;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use neomind_core::llm::backend::{
    BackendCapabilities, BackendId, BackendMetrics, EventStreamChunk, FinishReason, LlmError,
    LlmOutput, LlmRuntime, ReasoningCapabilities, ReasoningControl, StreamChunk, StreamEvent,
    ThinkingEffort, TokenUsage, adapt_event_stream_to_chunks,
};
use neomind_core::message::{Content, ContentPart, Message, MessageRole};

use super::think_filter::{GRACE_CHARS, ThinkContentFilter};
use crate::llm_backends::text_tool_calls;

/// Default llama.cpp server endpoint.
const DEFAULT_ENDPOINT: &str = "http://127.0.0.1:8080";

/// Default timeout in seconds.
const DEFAULT_TIMEOUT_SECS: u64 = 180;

/// Configuration for llama.cpp backend.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LlamaCppConfig {
    /// llama.cpp server endpoint (default: http://127.0.0.1:8080)
    #[serde(default = "default_endpoint")]
    pub endpoint: String,

    /// Model name (optional — llama.cpp loads the model at server startup).
    /// Leave empty to use the server's loaded model.
    #[serde(default)]
    pub model: String,

    /// Request timeout in seconds (default: 180).
    #[serde(default = "default_timeout_secs")]
    pub timeout_secs: u64,

    /// Optional Bearer token for `--api-key` authentication.
    #[serde(default)]
    pub api_key: Option<String>,

    /// Enable KV cache reuse via `cache_prompt` (default: true).
    #[serde(default = "default_true")]
    pub cache_prompt: bool,

    /// Opt-in: replay verbatim `reasoning_content` on ALL in-window assistant
    /// messages (append-only prefix; needed for MiniCPM5/Qwen thinking
    /// templates and RK1828 `tail` continuation). Token cost: every retained
    /// assistant turn carries its full reasoning, so the context budget counts
    /// it when this runtime is active. Disabled by default so standard contexts
    /// omit reasoning.
    #[serde(default)]
    pub replay_reasoning_content: bool,
}

/// llama-server answers 503 {"error":{"message":"Loading model",...}} while
/// the model is still being loaded into memory — most commonly right after
/// switching to the builtin backend. That's not a failure; the server IS
/// coming up. Failing fast here surfaced a spurious error during backend
/// switches, so both call paths wait for readiness and resend once.
fn is_model_loading(status: reqwest::StatusCode, body: &str) -> bool {
    status == reqwest::StatusCode::SERVICE_UNAVAILABLE && body.contains("Loading model")
}

/// Hybrid llama.cpp templates (including renamed models) honor this per-request
/// switch. Do not infer the caller's intent from the display model name. Absent
/// overrides leave server defaults untouched; effort takes precedence over bool.
fn apply_thinking_override(
    body: &mut serde_json::Value,
    params: &neomind_core::llm::backend::GenerationParams,
    send_reasoning_effort: bool,
) {
    let enabled = params
        .thinking_effort
        .map(|effort| effort != ThinkingEffort::None)
        .or(params.thinking_enabled);
    if let Some(enabled) = enabled {
        body["chat_template_kwargs"]["enable_thinking"] = serde_json::json!(enabled);
    }
    if send_reasoning_effort && let Some(effort) = params.thinking_effort {
        let effort_str = match effort {
            ThinkingEffort::Low => Some("low"),
            ThinkingEffort::Medium => Some("medium"),
            ThinkingEffort::High | ThinkingEffort::XHigh | ThinkingEffort::Max => Some("high"),
            ThinkingEffort::None => None,
        };
        if let Some(level) = effort_str {
            body["reasoning_effort"] = serde_json::json!(level);
        }
    }
    if let Some(budget) = params.reasoning_budget
        && (enabled != Some(false) || budget == 0)
    {
        body["reasoning_budget"] = serde_json::json!(budget);
    }
}

/// Grace-window activation follows the FINAL value sent to the server: every
/// leak in the leakfix-r2 corpus (26/26) sat on requests that disabled
/// thinking, so only those buffer the opening run. Thinking-on requests keep
/// unbuffered first-token streaming; balanced blocks and unclosed opens are
/// repaired without any hold either way.
fn think_grace_for_request(req_body: &serde_json::Value) -> usize {
    if req_body["chat_template_kwargs"]["enable_thinking"] == serde_json::json!(false)
        || req_body.get("reasoning_budget") == Some(&serde_json::json!(0))
    {
        GRACE_CHARS
    } else {
        0
    }
}

/// Poll the server's /health until it answers 200 (model ready) or the
/// deadline passes. llama-server serves /health with 503 during load.
async fn wait_for_llama_model_ready(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &Option<String>,
    timeout: std::time::Duration,
) -> bool {
    let health = format!("{}/health", base_url.trim_end_matches('/'));
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        let mut req = client
            .get(&health)
            .timeout(std::time::Duration::from_secs(2));
        if let Some(key) = api_key {
            req = req.bearer_auth(key);
        }
        if let Ok(r) = req.send().await
            && r.status().is_success()
        {
            return true;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
    false
}

/// One warn line per repaired response so acceptance runs can prove the
/// mechanism fired (grep `think_filter_strip` in server logs) instead of
/// mistaking a non-reproducing trial for a fix.
fn log_think_filter_stats(filter: &ThinkContentFilter) {
    filter.log_stats();
}

fn default_endpoint() -> String {
    DEFAULT_ENDPOINT.to_string()
}

fn default_timeout_secs() -> u64 {
    DEFAULT_TIMEOUT_SECS
}

fn default_true() -> bool {
    true
}

impl LlamaCppConfig {
    /// Get the timeout as a Duration.
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_secs)
    }

    /// Create a new config with the given model name.
    pub fn new(model: impl Into<String>) -> Self {
        Self {
            endpoint: DEFAULT_ENDPOINT.to_string(),
            model: model.into(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            api_key: None,
            cache_prompt: true,
            replay_reasoning_content: false,
        }
    }

    /// Set a custom endpoint.
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }

    /// Set timeout in seconds.
    pub fn with_timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = secs;
        self
    }

    /// Set API key for Bearer token auth.
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    /// Set cache_prompt option.
    pub fn with_cache_prompt(mut self, cache: bool) -> Self {
        self.cache_prompt = cache;
        self
    }

    /// Enable or disable bounded active-turn `reasoning_content` replay.
    pub fn with_replay_reasoning_content(mut self, replay: bool) -> Self {
        self.replay_reasoning_content = replay;
        self
    }

    /// Get the effective base URL (strip trailing slash).
    fn base_url(&self) -> &str {
        self.endpoint.trim_end_matches('/')
    }
}

impl Default for LlamaCppConfig {
    fn default() -> Self {
        Self::new("")
    }
}

/// Capabilities override detected from server or storage.
#[derive(Debug, Clone)]
pub struct LlamaCppCapabilities {
    pub supports_multimodal: bool,
    pub supports_thinking: bool,
    pub supports_tools: bool,
    pub max_context: usize,
    /// Server slot count from /props (concurrency capability info).
    /// `max_context` above is the server's per-request truth (`slot_n_ctx`)
    /// and is reported verbatim; the platform budgets from it directly.
    pub total_slots: Option<usize>,
    /// True when `/props` reported at least one concrete non-placeholder model
    /// identifier (`model_alias`, `model_path`, or `default_generation_settings.model`).
    pub has_concrete_model_name: bool,
    /// True when `/props` identifies an RKNN3 server (`runtime == "rknn3"`,
    /// `neomind-rkllm-server` `build_info`, or `.rknn` / `.rkllm` model file).
    pub is_rknn3: bool,
}

/// Per-slot context a single request can claim on a PARTITIONED server
/// (each slot gets `-c / slots`). Kept for callers that reason about
/// partitioned deployments — the builtin path no longer divides: its spawn
/// is single-slot by default, and /props n_ctx is reported verbatim
/// (dividing it silently shrank the window 4× when the server auto-slotted
/// — the 8K-wedge class). Servers that don't report `total_slots` (older
/// builds) are treated as single-slot.
pub fn per_slot_context(n_ctx: usize, total_slots: Option<usize>) -> usize {
    n_ctx / total_slots.unwrap_or(1).max(1)
}

/// llama.cpp runtime backend.
pub struct LlamaCppRuntime {
    config: LlamaCppConfig,
    client: Client,
    model: String,
    metrics: Arc<RwLock<BackendMetrics>>,
    capabilities_override: Option<LlamaCppCapabilities>,
    is_rknn3: bool,
}

impl LlamaCppRuntime {
    /// Create a new llama.cpp runtime.
    pub fn new(config: LlamaCppConfig) -> Result<Self, LlmError> {
        tracing::debug!(
            "Creating llama.cpp runtime with endpoint: {}",
            config.endpoint
        );

        let client = Client::builder()
            // Don't set a global timeout — it kills streaming responses.
            // The timeout field is only used for non-streaming requests via per-request timeout.
            .pool_max_idle_per_host(10)
            .pool_idle_timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| LlmError::Network(e.to_string()))?;

        let model = config.model.clone();

        Ok(Self {
            config,
            client,
            model,
            metrics: Arc::new(RwLock::new(BackendMetrics::default())),
            capabilities_override: None,
            is_rknn3: false,
        })
    }

    /// Set capabilities override from storage or detection.
    pub fn with_capabilities_override(
        mut self,
        supports_multimodal: bool,
        supports_thinking: bool,
        supports_tools: bool,
        max_context: usize,
    ) -> Self {
        self.capabilities_override = Some(LlamaCppCapabilities {
            supports_multimodal,
            supports_thinking,
            supports_tools,
            max_context,
            total_slots: None,
            has_concrete_model_name: !self.config.model.trim().is_empty(),
            is_rknn3: self.is_rknn3,
        });
        self
    }

    /// Explicitly mark whether this runtime is backed by RKNN3 (`neomind-rkllm-server`),
    /// derived from manifest format rules (`format == "rknn3"`) and/or live `/props`.
    pub fn with_rknn3(mut self, is_rknn3: bool) -> Self {
        self.is_rknn3 = is_rknn3;
        if let Some(ref mut caps) = self.capabilities_override {
            caps.is_rknn3 = is_rknn3;
        }
        self
    }

    fn is_rkllm_endpoint(&self) -> bool {
        self.capabilities_override
            .as_ref()
            .map(|c| c.is_rknn3)
            .unwrap_or(self.is_rknn3)
    }

    fn apply_tools_and_tool_choice(
        &self,
        req_body: &mut serde_json::Value,
        tools: Option<&[neomind_core::llm::backend::ToolDefinition]>,
        tool_choice: Option<&neomind_core::llm::backend::ToolChoice>,
    ) {
        use neomind_core::llm::backend::ToolChoice;
        let supports_native = self.capabilities().function_calling;
        let supports_object_named = self.is_rkllm_endpoint();
        if supports_object_named
            && matches!(tool_choice, Some(ToolChoice::None) | None)
            && req_body.get("reasoning_budget") == Some(&serde_json::json!(0))
        {
            // RKLLM ignores per-request `reasoning_budget: 0`; explicitly
            // disable thinking on summary/no-thinking calls even if `tools`
            // were omitted under context pressure.
            req_body["chat_template_kwargs"]["enable_thinking"] = serde_json::json!(false);
        }
        let Some(tools) = tools.filter(|t| !t.is_empty()) else {
            return;
        };
        let mut filtered_tools: Option<Vec<OpenAiTool>> = None;

        if supports_native && let Some(choice) = tool_choice {
            match choice {
                ToolChoice::Auto => {}
                ToolChoice::None => {
                    req_body["tool_choice"] = serde_json::json!("none");
                }
                ToolChoice::Required => {
                    req_body["tool_choice"] = serde_json::json!("required");
                }
                ToolChoice::Named(name) => {
                    if supports_object_named {
                        req_body["tool_choice"] = serde_json::json!({
                            "type": "function",
                            "function": { "name": name }
                        });
                    } else {
                        // llama-server only parses string tool_choice; simulate Named
                        // via "required" + filtering tools down to the target tool.
                        let narrowed: Vec<OpenAiTool> = tools
                            .iter()
                            .filter(|t| t.name == *name)
                            .cloned()
                            .map(OpenAiTool::from)
                            .collect();
                        if !narrowed.is_empty() {
                            filtered_tools = Some(narrowed);
                        }
                        req_body["tool_choice"] = serde_json::json!("required");
                    }
                }
            }
            if !supports_object_named
                && matches!(choice, ToolChoice::Required | ToolChoice::Named(_))
            {
                const FORCED_TOOL_REASONING_BUDGET: u32 = 256;
                // When the caller already enabled thinking, keep `enable_thinking: true`
                // so llama-server preserves the KV prompt prefix instead of invalidating
                // it mid-turn, and clamp `reasoning_budget` to a positive floor (never `0`,
                // which caused stray `</think>` leaks on forced-close tags, and never
                // unbounded, which stalled small thinking models).
                let thinking_is_enabled = req_body
                    .get("chat_template_kwargs")
                    .and_then(|kw| kw.get("enable_thinking"))
                    .and_then(|v| v.as_bool())
                    == Some(true);
                if thinking_is_enabled {
                    let current = req_body.get("reasoning_budget").and_then(|v| v.as_u64());
                    let bounded = match current {
                        Some(b) if b >= 1 && b <= u64::from(FORCED_TOOL_REASONING_BUDGET) => b,
                        _ => u64::from(FORCED_TOOL_REASONING_BUDGET),
                    };
                    req_body["reasoning_budget"] = serde_json::json!(bounded);
                } else {
                    // llama-server's GBNF grammar for tool_choice="required" +
                    // unbounded thinking can stall small thinking models in long
                    // reasoning loops, while `reasoning_budget: 0` under
                    // `enable_thinking=true` caused a 6.8x spike in stray `</think>`
                    // leaks in Spark-X2.6 A/B eval (6 -> 41 on grace=2048). Disable
                    // thinking at the template boundary and drop `reasoning_budget`
                    // so the parser never desyncs on a forced-close tag.
                    req_body["chat_template_kwargs"]["enable_thinking"] = serde_json::json!(false);
                    if let Some(obj) = req_body.as_object_mut() {
                        obj.remove("reasoning_budget");
                    }
                }
                if req_body
                    .get("max_tokens")
                    .and_then(|v| v.as_u64())
                    .is_none_or(|m| m > 4096)
                {
                    req_body["max_tokens"] = serde_json::json!(4096);
                }
            }
        }

        let final_tools =
            filtered_tools.unwrap_or_else(|| tools.iter().cloned().map(OpenAiTool::from).collect());
        req_body["tools"] = serde_json::json!(final_tools);
    }

    /// Fetch server properties from `/props` endpoint.
    pub async fn fetch_props(&self) -> Option<LlamaCppProps> {
        let url = format!("{}/props", self.config.base_url());

        let req = match &self.config.api_key {
            Some(key) => self.client.get(&url).bearer_auth(key),
            None => self.client.get(&url),
        };

        match req.send().await {
            Ok(resp) if resp.status().is_success() => resp.json::<LlamaCppProps>().await.ok(),
            _ => None,
        }
    }

    /// Detect capabilities from llama.cpp server `/props` endpoint.
    ///
    /// Queries the server for model modalities, context size, and tool support.
    /// Returns `LlamaCppCapabilities` if detection succeeds.
    pub async fn detect_capabilities(&self) -> Option<LlamaCppCapabilities> {
        let props = self.fetch_props().await?;
        let n_ctx = props
            .default_generation_settings
            .as_ref()
            .and_then(|s| s.n_ctx)
            .unwrap_or(128000);

        // `/props` n_ctx is `slot_n_ctx` — what ONE request can claim:
        // per-slot quota on `--parallel` (partitioned) servers, the full
        // unified pool on auto-slotted ones. It is the server's own
        // per-request truth and is what the platform budgets from,
        // verbatim.
        let total_slots = props.total_slots;

        let supports_multimodal = props.modalities.as_ref().map(|m| m.vision).unwrap_or(false);

        let supports_tools = props
            .chat_template_caps
            .as_ref()
            .map(|c| c.supports_tools)
            .unwrap_or(true);

        // Thinking support: check all non-placeholder /props model candidates
        // (and their basename stems without `.gguf`) before falling back to
        // configured `self.config.model`.
        let (model_name, has_concrete_model_name, supports_thinking) =
            resolve_props_thinking_detection(&props, &self.config.model);

        let is_rknn3 = detect_props_is_rknn3(&props);

        tracing::info!(
            model = model_name,
            n_ctx,
            total_slots,
            supports_multimodal,
            supports_tools,
            supports_thinking,
            has_concrete_model_name,
            is_rknn3,
            "Detected llama.cpp capabilities from /props"
        );

        Some(LlamaCppCapabilities {
            supports_multimodal,
            supports_thinking,
            supports_tools,
            max_context: n_ctx,
            total_slots: props.total_slots,
            has_concrete_model_name,
            is_rknn3,
        })
    }

    /// KV-cache reuse breaks mtmd image placement, so image requests opt out.
    /// Auxiliary callers can also pass `Some(false)` to protect Slot 0 KV.
    fn cache_prompt_for(&self, messages: &[ApiMessage], override_flag: Option<bool>) -> bool {
        if override_flag == Some(false) || !self.config.cache_prompt {
            return false;
        }
        let has_image = messages.iter().any(|m| match &m.content {
            ApiContent::Parts(parts) => parts
                .iter()
                .any(|p| matches!(p, ApiContentPart::ImageUrl { .. })),
            ApiContent::Text(_) => false,
        });
        !has_image
    }

    /// Route auxiliary `cache_prompt: Some(false)` calls to the last slot on
    /// multi-slot llama-server instances (`total_slots >= 2`) so they never
    /// evict Slot 0's foreground conversation KV cache.
    fn auxiliary_slot_id(&self, cache_prompt_override: Option<bool>) -> Option<usize> {
        if self.is_rknn3 || cache_prompt_override != Some(false) {
            return None;
        }
        let slots = self.capabilities_override.as_ref()?.total_slots?;
        (slots >= 2).then_some(slots - 1)
    }

    /// Apply optional `id_slot` isolation and GBNF `grammar` constraint to a
    /// non-RKNN3 llama-server request body.
    fn apply_slot_and_grammar(
        &self,
        req_body: &mut serde_json::Value,
        params: &neomind_core::llm::backend::GenerationParams,
    ) {
        if let Some(slot_id) = self.auxiliary_slot_id(params.cache_prompt) {
            req_body["id_slot"] = serde_json::json!(slot_id);
        }
        if !self.is_rknn3
            && let Some(ref grammar) = params.grammar
            && !grammar.trim().is_empty()
        {
            req_body["grammar"] = serde_json::json!(grammar);
        }
    }

    /// Apply grammar-constrained JSON `response_format` when no tools are active.
    ///
    /// llama.cpp converts both `json_schema` and `json_object` into a GBNF grammar
    /// so small models (1B–3B) emit strictly valid JSON. On RKNN3 endpoints, omit
    /// `json_schema` while preserving legacy `json_mode: Some(true)` → `json_object`.
    fn apply_response_format(
        &self,
        req_body: &mut serde_json::Value,
        params: &neomind_core::llm::backend::GenerationParams,
        has_tools: bool,
    ) {
        if has_tools {
            return;
        }
        if !self.is_rknn3
            && let Some(ref schema) = params.json_schema
        {
            req_body["response_format"] = serde_json::json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "response",
                    "strict": true,
                    "schema": schema,
                }
            });
        } else {
            if self.is_rknn3
                && let Some(ref schema) = params.json_schema
                && let Some(msgs) = req_body.get_mut("messages").and_then(|m| m.as_array_mut())
            {
                let schema_str = serde_json::to_string(schema).unwrap_or_default();
                let hint = format!(
                    "Respond only with a valid JSON object matching this JSON Schema: {schema_str}"
                );
                if let Some(sys) = msgs
                    .iter_mut()
                    .find(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
                    && let Some(content) = sys.get_mut("content").and_then(|c| c.as_str())
                {
                    sys["content"] = serde_json::json!(format!("{content}\n\n{hint}"));
                } else {
                    msgs.insert(0, serde_json::json!({"role": "system", "content": hint}));
                }
            }
            if params.json_mode == Some(true) {
                req_body["response_format"] = serde_json::json!({"type": "json_object"});
            }
        }
    }

    /// Check environment opt-in for verbatim `reasoning_content` replay
    /// (`NEOMIND_LLAMACPP_REPLAY_REASONING=1|true|yes`).
    fn env_replay_reasoning_content() -> bool {
        std::env::var("NEOMIND_LLAMACPP_REPLAY_REASONING")
            .map(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false)
    }

    /// Convert messages to OpenAI-compatible format.
    ///
    /// Text-only primaries (Spark / no mmproj) must never receive `image_url`
    /// parts — history still keeps display attachments and companion
    /// delegation leaves those bytes on earlier user turns. Mirror the
    /// CloudRuntime strip so follow-up turns in an image session do not
    /// 500 with `image input is not supported`.
    fn messages_to_api(&self, messages: &[Message]) -> Vec<ApiMessage> {
        let can_multimodal = self.supports_multimodal();
        let replay_reasoning =
            self.config.replay_reasoning_content || Self::env_replay_reasoning_content();
        let native_rknn_tools = self.is_rkllm_endpoint() && self.capabilities().function_calling;

        let mut out: Vec<ApiMessage> = Vec::with_capacity(messages.len());
        for msg in messages {
            let mut content = match &msg.content {
                Content::Text(text) => ApiContent::Text(text.clone()),
                Content::Parts(parts) => {
                    let mut stripped_paths: Vec<String> = Vec::new();
                    let mut api_parts: Vec<ApiContentPart> = parts
                        .iter()
                        .filter_map(|part| match part {
                            ContentPart::Text { text } => {
                                Some(ApiContentPart::Text { text: text.clone() })
                            }
                            ContentPart::ImageUrl { url, .. } => {
                                if !can_multimodal {
                                    if let Some(path) =
                                        crate::agent::session_album::durable_image_path(url)
                                    {
                                        stripped_paths.push(path.to_string());
                                    }
                                    return None;
                                }
                                Some(ApiContentPart::ImageUrl {
                                    image_url: ImageUrlContent {
                                        url: url.clone(),
                                        detail: Some("auto".to_string()),
                                    },
                                })
                            }
                            ContentPart::ImageBase64 {
                                data,
                                mime_type,
                                detail: _,
                            } => {
                                if !can_multimodal {
                                    return None;
                                }
                                Some(ApiContentPart::ImageUrl {
                                    image_url: ImageUrlContent {
                                        url: format!("data:{};base64,{}", mime_type, data),
                                        detail: Some("auto".to_string()),
                                    },
                                })
                            }
                        })
                        .collect();

                    // Text-only primary: fold durable paths into text when
                    // pixels were stripped (NM-231 / session album).
                    if !can_multimodal && !stripped_paths.is_empty() {
                        let handle_block = crate::agent::session_album::stripped_images_placeholder(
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
                                api_parts.insert(0, ApiContentPart::Text { text: handle_block });
                            }
                        }
                    }

                    // Image-only history turn on a text model: keep a
                    // non-empty placeholder so the API accepts the message
                    // and the model knows context was omitted.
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

            let mut role = match msg.role {
                MessageRole::System => "system",
                MessageRole::User => "user",
                MessageRole::Assistant => "assistant",
                MessageRole::Tool => "tool",
            };
            let mut tool_name = msg.tool_name.clone();
            let mut tool_calls: Option<Vec<ApiToolCall>> = None;

            if native_rknn_tools {
                if msg.role == MessageRole::Assistant
                    && msg.tool_calls.as_ref().is_some_and(|t| !t.is_empty())
                {
                    if let Some(ref native_text) = msg.native_assistant_text {
                        content = ApiContent::Text(native_text.clone());
                    }
                    if let Some(ref tcs) = msg.tool_calls {
                        tool_calls = Some(
                            tcs.iter()
                                .enumerate()
                                .map(|(idx, tc)| ApiToolCall {
                                    id: if tc.id.trim().is_empty() {
                                        format!("call_{idx}")
                                    } else {
                                        tc.id.clone()
                                    },
                                    call_type: "function".to_string(),
                                    function: ApiToolCallFunction {
                                        name: tc.name.clone(),
                                        arguments: match &tc.arguments {
                                            serde_json::Value::String(s) => s.clone(),
                                            serde_json::Value::Object(map)
                                                if map.contains_key("_compacted_bytes")
                                                    || map.contains_key("_compacted_lines") =>
                                            {
                                                let mut cleaned = map.clone();
                                                cleaned.remove("_compacted_bytes");
                                                cleaned.remove("_compacted_lines");
                                                serde_json::Value::Object(cleaned).to_string()
                                            }
                                            other => other.to_string(),
                                        },
                                    },
                                })
                                .collect(),
                        );
                    }
                } else if let Some(ref tname) = msg.native_tool_role_name {
                    role = "tool";
                    tool_name = Some(tname.clone());
                    let exact_header = format!("[Tool: {tname} returned]\n");
                    let enriched_prefix = format!("[Tool: {tname} returned] (");
                    if let ApiContent::Text(ref mut text) = content {
                        if let Some(stripped) = text.strip_prefix(&exact_header) {
                            *text = stripped.to_string();
                        } else if text.starts_with(&enriched_prefix)
                            && let Some(nl) = text.find('\n')
                            && text[..nl].ends_with(')')
                        {
                            *text = text[nl + 1..].to_string();
                        }
                    }
                }
            }

            let reasoning_content = if replay_reasoning && msg.role == MessageRole::Assistant {
                msg.reasoning_content
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
            } else {
                None
            };

            let api_msg = ApiMessage {
                role: role.to_string(),
                content,
                tool_name,
                tool_calls,
                reasoning_content,
            };
            if !native_rknn_tools
                && api_msg.role == "assistant"
                && api_msg.tool_calls.is_none()
                && let Some(prev) = out.last_mut()
                && prev.role == "assistant"
                && prev.tool_calls.is_none()
                && let (ApiContent::Text(prev_text), ApiContent::Text(cur_text)) =
                    (&mut prev.content, &api_msg.content)
            {
                if prev_text.is_empty() {
                    *prev_text = cur_text.clone();
                } else if !cur_text.is_empty() {
                    prev_text.push_str("\n\n");
                    prev_text.push_str(cur_text);
                }
                if let Some(cur_reason) = api_msg.reasoning_content {
                    match prev.reasoning_content.as_mut() {
                        Some(prev_reason) if !prev_reason.is_empty() => {
                            prev_reason.push('\n');
                            prev_reason.push_str(&cur_reason);
                        }
                        _ => prev.reasoning_content = Some(cur_reason),
                    }
                }
                continue;
            }
            out.push(api_msg);
        }
        out
    }

    /// Build an authenticated request builder.
    fn auth_request(&self, method: reqwest::Method, url: &str) -> reqwest::RequestBuilder {
        let builder = self.client.request(method, url);
        match &self.config.api_key {
            Some(key) => builder.bearer_auth(key),
            None => builder,
        }
    }
}

#[async_trait::async_trait]
impl LlmRuntime for LlamaCppRuntime {
    fn backend_id(&self) -> BackendId {
        BackendId::new("llamacpp")
    }

    fn model_name(&self) -> &str {
        &self.model
    }

    fn is_rknn3(&self) -> bool {
        self.is_rkllm_endpoint()
    }

    fn replays_reasoning(&self) -> bool {
        self.config.replay_reasoning_content || Self::env_replay_reasoning_content()
    }

    async fn is_available(&self) -> bool {
        let url = format!("{}/health", self.config.base_url());
        match self.auth_request(reqwest::Method::GET, &url).send().await {
            Ok(resp) => resp.status().is_success(),
            Err(_) => false,
        }
    }

    async fn generate(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<LlmOutput, LlmError> {
        let start_time = Instant::now();
        let model = input.model.unwrap_or_else(|| self.model.clone());
        let url = format!("{}/v1/chat/completions", self.config.base_url());

        // Handle max_tokens. When the caller delegates (sentinel usize::MAX or
        // unset), apply a bounded generation cap instead of omitting the field —
        // omitted means UNLIMITED on llama-server, and a runaway generation
        // (observed: 22177 tokens / 7.4 min on prod T4) keeps the slot busy
        // even after the client disconnects (llama-server does not cancel
        // in-flight tasks). 8192 is ~4x a long legitimate answer and still cuts
        // a runaway short.
        //
        // "Per remaining context" needs no client-side arithmetic: empirically
        // (verified 2026-08-17 on b10360 AND prod's 2da6686) llama-server does
        // NOT error when max_tokens exceeds the available context — it clamps
        // generation at the actual context wall (finish=length). The effective
        // bound is therefore min(cap, remaining) with the precise part
        // enforced server-side. The old comment claimed llama.cpp "will error"
        // on overflow; no version in production use does.
        let delegated_cap = || {
            let ctx = self.max_context_length() as u32;
            let cap = 8192u32;
            if ctx > 0 {
                Some(cap.min(ctx))
            } else {
                Some(cap)
            }
        };
        let max_tokens = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => delegated_cap(), // delegated → bounded default
            Some(v) => {
                let cap = self.max_context_length() as u32;
                if cap > 0 {
                    if (v as u32) > cap {
                        delegated_cap()
                    } else {
                        Some(v as u32)
                    }
                } else {
                    Some(v as u32) // context unknown → trust the caller's explicit value
                }
            }
            None => delegated_cap(),
        };

        // Text tool-calling teaching — see `llm_backends::text_tool_calls`.
        // The /props probe (or a user override) decides whether the server's
        // chat template lifts tools natively; when it reports no function
        // calling, teach the JSON protocol in the system message so the
        // agent-layer `tool_parser` can act on the reply.
        let messages = text_tool_calls::prepare_messages(
            input.messages,
            input.tools.as_deref(),
            self.capabilities().function_calling,
        );

        let api_messages = self.messages_to_api(&messages);
        let cache_prompt = self.cache_prompt_for(&api_messages, input.params.cache_prompt);
        let mut req_body = serde_json::json!({
            "messages": api_messages,
            "stream": false,
            "cache_prompt": cache_prompt,
        });
        self.apply_slot_and_grammar(&mut req_body, &input.params);
        apply_thinking_override(&mut req_body, &input.params, self.is_rkllm_endpoint());

        if !model.is_empty() {
            req_body["model"] = serde_json::json!(model);
        }
        if let Some(temp) = input.params.temperature {
            req_body["temperature"] = serde_json::json!(temp);
        }
        if let Some(top_p) = input.params.top_p {
            req_body["top_p"] = serde_json::json!(top_p);
        }
        if let Some(top_k) = input.params.top_k {
            req_body["top_k"] = serde_json::json!(top_k);
        }
        if let Some(max_tokens) = max_tokens {
            req_body["max_tokens"] = serde_json::json!(max_tokens);
        }
        if let Some(ref stop) = input.params.stop {
            req_body["stop"] = serde_json::json!(stop);
        }

        let has_tools = input.tools.as_deref().is_some_and(|t| !t.is_empty());
        self.apply_response_format(&mut req_body, &input.params, has_tools);

        // Tools & tool_choice (must run before `think_grace_for_request` so
        // `chat_template_kwargs.enable_thinking = false` updates grace consistently
        // with `generate_stream_events`).
        self.apply_tools_and_tool_choice(
            &mut req_body,
            input.tools.as_deref(),
            input.tool_choice.as_ref(),
        );
        let content_grace = think_grace_for_request(&req_body);

        // Model-loading gate: on 503 "Loading model" wait for /health (≤60s)
        // and resend once before surfacing an error.
        let (status, body) = {
            let mut retried = false;
            loop {
                let response = self
                    .auth_request(reqwest::Method::POST, &url)
                    .json(&req_body)
                    .timeout(self.config.timeout())
                    .send()
                    .await
                    .map_err(|e| LlmError::Network(e.to_string()))?;
                let status = response.status();
                let body = response
                    .text()
                    .await
                    .map_err(|e| LlmError::Network(e.to_string()))?;
                if !retried && is_model_loading(status, &body) {
                    retried = true;
                    tracing::info!(
                        "llama.cpp model still loading — waiting for readiness (up to 60s)"
                    );
                    let client = Client::builder()
                        .timeout(self.config.timeout())
                        .build()
                        .map_err(|e| LlmError::Network(e.to_string()))?;
                    if wait_for_llama_model_ready(
                        &client,
                        self.config.base_url(),
                        &self.config.api_key,
                        std::time::Duration::from_secs(60),
                    )
                    .await
                    {
                        continue;
                    }
                }
                break (status, body);
            }
        };

        if !status.is_success() {
            self.metrics
                .write()
                .unwrap_or_else(|e| {
                    tracing::error!("Failed to acquire write lock on metrics: {}", e);
                    e.into_inner()
                })
                .record_failure();

            // Check for context overflow and return specific error for retry
            if let Some(overflow) = parse_context_overflow_error(&body, self.max_context_length()) {
                return Err(overflow);
            }

            return Err(LlmError::Generation(format!(
                "llama.cpp API error {}: {}",
                status.as_u16(),
                body
            )));
        }

        let chat_response: ChatCompletionResponse =
            serde_json::from_str(&body).map_err(LlmError::Serialization)?;

        if let Some((cached_tokens, prompt_tokens)) =
            extract_kv_cache_hit(chat_response.usage.as_ref(), chat_response.timings.as_ref())
        {
            tracing::info!(
                category = "kv_cache",
                cached_tokens,
                prompt_tokens,
                hit_ratio = format!("{:.3}", cached_tokens as f64 / prompt_tokens as f64),
                "kv_cache_hit"
            );
        }

        let choice = chat_response
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| LlmError::Generation("No choices in response".to_string()))?;

        // Repair think markers the server misrouted into content (stray
        // `</think>` after a template-consumed opening tag): the opening run
        // belongs to the thinking channel. Run BEFORE tool-call JSON is
        // appended below — the appended JSON must never pass through the
        // filter.
        let raw_content = choice.message.content.unwrap_or_default();
        let mut think_filter = ThinkContentFilter::with_grace(content_grace);
        let (mut repaired_thinking, mut clean_content) = think_filter.feed(&raw_content);
        {
            let (more_thinking, more_content) = think_filter.finish();
            repaired_thinking.push_str(&more_thinking);
            clean_content.push_str(&more_content);
        }
        log_think_filter_stats(&think_filter);

        // Build response text, including tool calls if present
        let mut response_text = clean_content;

        let truncated_finish = choice.finish_reason == "length";
        // Handle tool calls — never emit partial or malformed calls on length truncation
        let native_tool_calls = if truncated_finish {
            if choice
                .message
                .tool_calls
                .as_ref()
                .is_some_and(|t| !t.is_empty())
            {
                tracing::warn!(
                    "llama.cpp non-stream: dropping tool calls due to finish_reason=length"
                );
            }
            None
        } else if let Some(ref tool_calls) = choice.message.tool_calls {
            if !tool_calls.is_empty() {
                tracing::debug!("llama.cpp: received {} native tool calls", tool_calls.len());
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

        // Server-split reasoning first, then any reasoning the filter
        // recovered out of the content channel.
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

    async fn generate_stream(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = StreamChunk> + Send>>, LlmError> {
        let events = self.generate_stream_events(input).await?;
        Ok(adapt_event_stream_to_chunks(events))
    }

    async fn generate_stream_events(
        &self,
        input: neomind_core::llm::backend::LlmInput,
    ) -> Result<Pin<Box<dyn Stream<Item = EventStreamChunk> + Send>>, LlmError> {
        use tokio::sync::mpsc;

        let (tx, rx) = mpsc::channel::<EventStreamChunk>(64);

        let model = input.model.unwrap_or_else(|| self.model.clone());
        let url = format!("{}/v1/chat/completions", self.config.base_url());
        let api_key = self.config.api_key.clone();
        let client = self.client.clone();

        // Handle max_tokens: llama.cpp will error if max_tokens exceeds the model's
        // context window. When the caller delegates (sentinel usize::MAX or unset),
        // apply a bounded generation cap instead of omitting the field — omitted
        // means UNLIMITED on llama-server and a runaway generation (observed:
        // 22177 tokens / 7.4 min on prod T4) blocks a slot even after the client
        // disconnects. See the non-streaming `generate` above for the rationale.
        let max_context = self.max_context_length() as u32;
        let delegated_cap = || {
            let cap = 8192u32;
            if max_context > 0 {
                Some(cap.min(max_context))
            } else {
                Some(cap)
            }
        };
        let max_tokens = match input.params.max_tokens {
            Some(v) if v >= usize::MAX - 1000 => delegated_cap(), // delegated → bounded default
            Some(v) => {
                if max_context > 0 {
                    if (v as u32) > max_context {
                        delegated_cap()
                    } else {
                        Some(v as u32)
                    }
                } else {
                    Some(v as u32) // context unknown → trust the caller's explicit value
                }
            }
            None => delegated_cap(),
        };

        // Same teaching gate as non-streaming `generate` — see
        // `llm_backends::text_tool_calls`.
        let messages = text_tool_calls::prepare_messages(
            input.messages,
            input.tools.as_deref(),
            self.capabilities().function_calling,
        );
        let api_messages = self.messages_to_api(&messages);
        let msg_count = api_messages.len();
        // Image turns must not reuse KV. llama.cpp's mtmd path reports
        // `find_slot: non-consecutive token position` and the model replies
        // as if the picture was never sent.
        let cache_prompt = self.cache_prompt_for(&api_messages, input.params.cache_prompt);

        let mut req_body = serde_json::json!({
            "messages": api_messages,
            "stream": true,
            "cache_prompt": cache_prompt,
            "stream_options": { "include_usage": true },
        });
        self.apply_slot_and_grammar(&mut req_body, &input.params);
        apply_thinking_override(&mut req_body, &input.params, self.is_rkllm_endpoint());

        if !model.is_empty() {
            req_body["model"] = serde_json::json!(model);
        }
        if let Some(temp) = input.params.temperature {
            req_body["temperature"] = serde_json::json!(temp);
        }
        if let Some(top_p) = input.params.top_p {
            req_body["top_p"] = serde_json::json!(top_p);
        }
        if let Some(top_k) = input.params.top_k {
            req_body["top_k"] = serde_json::json!(top_k);
        }
        if let Some(max_tokens) = max_tokens {
            req_body["max_tokens"] = serde_json::json!(max_tokens);
        }

        let has_tools = input.tools.as_deref().is_some_and(|t| !t.is_empty());
        self.apply_response_format(&mut req_body, &input.params, has_tools);

        // Tools & tool_choice (must precede `think_grace_for_request` because
        // forced tool_choice on llama-server disables thinking).
        self.apply_tools_and_tool_choice(
            &mut req_body,
            input.tools.as_deref(),
            input.tool_choice.as_ref(),
        );
        let content_grace = think_grace_for_request(&req_body);

        tracing::info!(
            endpoint = %url,
            model = %model,
            message_count = msg_count,
            has_tools = input.tools.as_ref().is_some_and(|t| !t.is_empty()),
            tool_choice = ?input.tool_choice,
            "llama.cpp generate_stream: sending request"
        );

        // Capture max_context for error reporting inside spawned task
        let max_context_capture = self.max_context_length();
        // Idle timeout for the streaming byte read (see `next_bytes_or_end`): a
        // stalled upstream SSE connection must force-complete the loop instead
        // of hanging `bytes_stream().next()` forever. openai already had this
        // (commit 162c73ff); llamacpp was missed — root cause of the eval
        // mid-stream wedge on thinking-loop stalls.
        let read_idle_timeout = self.config.timeout();

        tokio::spawn(async move {
            let result = crate::llm_backends::backends::send_stream_with_retry(
                || {
                    let mut rb = client.post(&url).json(&req_body);
                    if let Some(ref key) = api_key {
                        rb = rb.bearer_auth(key);
                    }
                    rb
                },
                None,
                crate::llm_backends::backends::DEFAULT_STREAM_RETRY_BACKOFFS,
                || tx.is_closed(),
                |body_text| {
                    let client = client.clone();
                    let url = url.clone();
                    let api_key = api_key.clone();
                    let body_owned = body_text.to_string();
                    async move {
                        if is_model_loading(reqwest::StatusCode::SERVICE_UNAVAILABLE, &body_owned) {
                            tracing::info!(
                                "llama.cpp model still loading (stream) — waiting for readiness (up to 60s)"
                            );
                            let base = url
                                .trim_end_matches('/')
                                .trim_end_matches("/v1/chat/completions")
                                .to_string();
                            if wait_for_llama_model_ready(
                                &client,
                                &base,
                                &api_key,
                                std::time::Duration::from_secs(60),
                            )
                            .await
                            {
                                crate::llm_backends::backends::Loading503Outcome::ReadyRetry
                            } else {
                                crate::llm_backends::backends::Loading503Outcome::TimedOut
                            }
                        } else {
                            crate::llm_backends::backends::Loading503Outcome::NotLoading
                        }
                    }
                },
            )
            .await;

            match result {
                Ok(response) => {
                    let status = response.status();
                    tracing::info!(
                        status = %status.as_u16(),
                        "llama.cpp generate_stream: received response"
                    );

                    let mut stream = response.bytes_stream();
                    let mut buffer = Vec::new();
                    // Repairs think markers the server misrouted into the
                    // content channel (see think_filter.rs); spans the whole
                    // response, flushed at [DONE] and again as a backstop.
                    // Grace hold only when this request disabled thinking.
                    let mut content_filter = ThinkContentFilter::with_grace(content_grace);
                    // Accumulate tool calls across chunks (BTreeMap preserves index order)
                    let mut accumulated_tool_calls: std::collections::BTreeMap<
                        u32,
                        AccumulatedToolCall,
                    > = std::collections::BTreeMap::new();
                    // Track finish_reason=length so [DONE] never flushes partial calls
                    let mut saw_length_truncation = false;
                    // Safety cutoff for external llama-server instances running without
                    // --reasoning-budget: if the model emits 32k+ thinking chars with no
                    // visible content or tool calls (above stream_core's 28k ceiling),
                    // close the stream so the agent loop can retry without wedging the slot.
                    const MAX_PURE_THINKING_CHARS: usize = 32_000;
                    let mut thinking_chars: usize = 0;
                    let mut has_visible_output = false;
                    let mut abort_thinking_stall = false;
                    let mut caller_cancelled = false;

                    loop {
                        let chunk_result = tokio::select! {
                            biased;
                            _ = tx.closed() => {
                                tracing::info!(
                                    "llama.cpp stream receiver dropped; closing upstream HTTP stream"
                                );
                                caller_cancelled = true;
                                break;
                            }
                            next = super::next_bytes_or_end(&mut stream, read_idle_timeout) => match next {
                                Some(item) => item,
                                None => break,
                            },
                        };
                        match chunk_result {
                            Ok(chunk) => {
                                buffer.extend_from_slice(&chunk);

                                let mut search_start = 0;
                                while let Some(nl_pos) =
                                    buffer[search_start..].iter().position(|&b| b == b'\n')
                                {
                                    if tx.is_closed() {
                                        caller_cancelled = true;
                                        break;
                                    }
                                    let line_end = search_start + nl_pos;
                                    let line_bytes = &buffer[..line_end];
                                    let line =
                                        String::from_utf8_lossy(line_bytes).trim().to_string();

                                    buffer = buffer[line_end + 1..].to_vec();
                                    search_start = 0;

                                    if line.is_empty() {
                                        continue;
                                    }
                                    if line == "data: [DONE]" {
                                        // Flush think-marker repair still held back
                                        let (repaired, visible) = content_filter.finish();
                                        if !repaired.is_empty() {
                                            let _ =
                                                tx.send(Ok(StreamEvent::Thinking(repaired))).await;
                                        }
                                        if !visible.is_empty() {
                                            let _ = tx.send(Ok(StreamEvent::Text(visible))).await;
                                        }
                                        // Flush any accumulated tool calls ONLY when not truncated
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
                                        }
                                        continue;
                                    }
                                    if let Some(json) = line.strip_prefix("data: ")
                                        && let Ok(evt) =
                                            serde_json::from_str::<StreamChunkEvent>(json)
                                    {
                                        if (evt.usage.is_some() || evt.timings.is_some())
                                            && let Some((cached_tokens, prompt_tokens)) =
                                                extract_kv_cache_hit(
                                                    evt.usage.as_ref(),
                                                    evt.timings.as_ref(),
                                                )
                                        {
                                            tracing::info!(
                                                category = "kv_cache",
                                                cached_tokens,
                                                prompt_tokens,
                                                hit_ratio = format!(
                                                    "{:.3}",
                                                    cached_tokens as f64 / prompt_tokens as f64
                                                ),
                                                "kv_cache_hit"
                                            );
                                        }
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
                                            // Handle content
                                            if let Some(ref content) = choice.delta.content
                                                && !content.is_empty()
                                            {
                                                let (repaired, visible) =
                                                    content_filter.feed(content);
                                                if !repaired.is_empty() {
                                                    thinking_chars += repaired.chars().count();
                                                    let _ = tx
                                                        .send(Ok(StreamEvent::Thinking(repaired)))
                                                        .await;
                                                }
                                                if !visible.is_empty() {
                                                    has_visible_output = true;
                                                    let _ = tx
                                                        .send(Ok(StreamEvent::Text(visible)))
                                                        .await;
                                                }
                                            }

                                            // Handle reasoning_content (thinking)
                                            if let Some(ref reasoning) =
                                                choice.delta.reasoning_content
                                                && !reasoning.is_empty()
                                            {
                                                thinking_chars += reasoning.chars().count();
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Thinking(
                                                        reasoning.clone(),
                                                    )))
                                                    .await;
                                            }

                                            // Handle tool calls (incremental)
                                            if let Some(ref tool_calls) = choice.delta.tool_calls {
                                                if !tool_calls.is_empty() {
                                                    has_visible_output = true;
                                                }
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

                                            if !has_visible_output
                                                && thinking_chars >= MAX_PURE_THINKING_CHARS
                                            {
                                                tracing::warn!(
                                                    thinking_chars,
                                                    "llama.cpp stream exceeded pure-thinking safety cap without visible output; closing stream early"
                                                );
                                                abort_thinking_stall = true;
                                                break;
                                            }

                                            let finish = choice.finish_reason.as_deref();
                                            if finish == Some("length") {
                                                saw_length_truncation = true;
                                                if !accumulated_tool_calls.is_empty() {
                                                    tracing::warn!(
                                                        count = accumulated_tool_calls.len(),
                                                        "llama.cpp stream: dropping partial tool call(s) on finish_reason=length"
                                                    );
                                                    accumulated_tool_calls.clear();
                                                }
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
                                                if !tool_calls_json.is_empty() {
                                                    if !abort_thinking_stall {
                                                        let (repaired, visible) =
                                                            content_filter.finish();
                                                        if !repaired.is_empty() {
                                                            let _ = tx
                                                                .send(Ok(StreamEvent::Thinking(
                                                                    repaired,
                                                                )))
                                                                .await;
                                                        }
                                                        if !visible.is_empty() {
                                                            let _ = tx
                                                                .send(Ok(StreamEvent::Text(
                                                                    visible,
                                                                )))
                                                                .await;
                                                        }
                                                    }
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
                                                    if !abort_thinking_stall {
                                                        let (repaired, visible) =
                                                            content_filter.finish();
                                                        if !repaired.is_empty() {
                                                            let _ = tx
                                                                .send(Ok(StreamEvent::Thinking(
                                                                    repaired,
                                                                )))
                                                                .await;
                                                        }
                                                        if !visible.is_empty() {
                                                            let _ = tx
                                                                .send(Ok(StreamEvent::Text(
                                                                    visible,
                                                                )))
                                                                .await;
                                                        }
                                                    }
                                                    let _ = tx
                                                        .send(Ok(StreamEvent::Finish(
                                                            FinishReason::Length,
                                                        )))
                                                        .await;
                                                }
                                            } else if finish == Some("stop") {
                                                if !abort_thinking_stall {
                                                    let (repaired, visible) =
                                                        content_filter.finish();
                                                    if !repaired.is_empty() {
                                                        let _ = tx
                                                            .send(Ok(StreamEvent::Thinking(
                                                                repaired,
                                                            )))
                                                            .await;
                                                    }
                                                    if !visible.is_empty() {
                                                        let _ = tx
                                                            .send(Ok(StreamEvent::Text(visible)))
                                                            .await;
                                                    }
                                                }
                                                let _ = tx
                                                    .send(Ok(StreamEvent::Finish(
                                                        FinishReason::Stop,
                                                    )))
                                                    .await;
                                            }
                                        }
                                    }
                                }
                                if abort_thinking_stall || caller_cancelled {
                                    break;
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(LlmError::Network(e.to_string()))).await;
                            }
                        }
                    }

                    // Backstop for streams that end without [DONE]: flush
                    // any think-marker repair still held back and log the
                    // repair once per response (idempotent after [DONE]).
                    // Skip flushing when aborted due to pure-thinking stall or caller cancel.
                    if !abort_thinking_stall && !caller_cancelled {
                        let (repaired, visible) = content_filter.finish();
                        if !repaired.is_empty() {
                            let _ = tx.send(Ok(StreamEvent::Thinking(repaired))).await;
                        }
                        if !visible.is_empty() {
                            let _ = tx.send(Ok(StreamEvent::Text(visible))).await;
                        }
                    }
                    log_think_filter_stats(&content_filter);
                }
                Err(err) => {
                    let llm_err = match err {
                        crate::llm_backends::backends::StreamConnectError::HttpStatus {
                            status: reqwest::StatusCode::TOO_MANY_REQUESTS,
                            ..
                        } => LlmError::Generation("Rate limited by API".to_string()),
                        crate::llm_backends::backends::StreamConnectError::HttpStatus {
                            status,
                            body,
                        } => {
                            if let Some(overflow) =
                                parse_context_overflow_error(&body, max_context_capture)
                            {
                                overflow
                            } else {
                                LlmError::Generation(format!(
                                    "llama.cpp API error {}: {}",
                                    status.as_u16(),
                                    body
                                ))
                            }
                        }
                        crate::llm_backends::backends::StreamConnectError::LoadingTimedOut => {
                            LlmError::Generation(
                                "llama.cpp API error 503: model still loading after 60s"
                                    .to_string(),
                            )
                        }
                        crate::llm_backends::backends::StreamConnectError::HeaderTimeout => {
                            LlmError::Generation(
                                "Timed out waiting for llama.cpp response headers".to_string(),
                            )
                        }
                        crate::llm_backends::backends::StreamConnectError::Network(msg) => {
                            tracing::error!(
                                error = %msg,
                                "llama.cpp generate_stream: HTTP request failed"
                            );
                            LlmError::Network(msg)
                        }
                        crate::llm_backends::backends::StreamConnectError::Cancelled => return,
                    };
                    let _ = tx.send(Err(llm_err)).await;
                }
            }
        });

        Ok(Box::pin(tokio_stream::wrappers::ReceiverStream::new(rx)))
    }

    fn max_context_length(&self) -> usize {
        if let Some(ref caps) = self.capabilities_override {
            caps.max_context
        } else {
            4096
        }
    }

    fn supports_multimodal(&self) -> bool {
        if let Some(ref caps) = self.capabilities_override {
            caps.supports_multimodal
        } else {
            false
        }
    }

    fn capabilities(&self) -> BackendCapabilities {
        let (supports_multimodal, supports_function_calling, supports_thinking, max_context) =
            if let Some(ref caps) = self.capabilities_override {
                (
                    caps.supports_multimodal,
                    caps.supports_tools,
                    caps.supports_thinking,
                    caps.max_context,
                )
            } else {
                // Default: llama.cpp supports streaming and tools via --jinja flag
                (false, true, true, 4096)
            };

        BackendCapabilities {
            streaming: true,
            multimodal: supports_multimodal,
            function_calling: supports_function_calling,
            multiple_models: false, // Model is loaded at server startup
            max_context: Some(max_context),
            modalities: vec!["text".to_string()],
            thinking_display: supports_thinking,
            supports_images: supports_multimodal,
            // Discovery does not yet advertise template-specific toggles.
            // Explicit per-request overrides are forwarded for hybrid templates;
            // do not promise every model can disable mandatory reasoning.
            reasoning: ReasoningCapabilities {
                supported_efforts: Vec::new(),
                default_effort: if supports_thinking {
                    Some(ThinkingEffort::High)
                } else {
                    None
                },
                mandatory: false,
                control: ReasoningControl::ReadOnly,
            },
        }
    }

    fn metrics(&self) -> BackendMetrics {
        self.metrics
            .read()
            .unwrap_or_else(|e| {
                tracing::error!("Failed to acquire read lock on metrics: {}", e);
                e.into_inner()
            })
            .clone()
    }
}

// ---------------------------------------------------------------------------
// API types
// ---------------------------------------------------------------------------

/// Server properties from `/props` endpoint.
#[derive(Debug, Clone, Deserialize)]
pub struct LlamaCppProps {
    /// Default generation parameters
    #[serde(default)]
    pub default_generation_settings: Option<GenerationSettings>,
    /// Number of total slots
    #[serde(default)]
    pub total_slots: Option<usize>,
    /// Server software version
    #[serde(default)]
    pub version: Option<String>,
    /// Explicit runtime identifier advertised by RKNN3 servers (`"rknn3"`)
    #[serde(default)]
    pub runtime: Option<String>,
    /// Server build info banner (e.g. `"neomind-rkllm-server 0.5.4 (rknn3)"`)
    #[serde(default)]
    pub build_info: Option<String>,
    /// Model alias (display name)
    #[serde(default)]
    pub model_alias: Option<String>,
    /// Model file path
    #[serde(default)]
    pub model_path: Option<String>,
    /// Supported modalities
    #[serde(default)]
    pub modalities: Option<Modalities>,
    /// Chat template capabilities
    #[serde(default)]
    pub chat_template_caps: Option<ChatTemplateCaps>,
}

/// Authoritative RKNN3 server detection from live `/props` metadata and model
/// file extension rules (`.rknn` / `.rkllm`), independent of display model names.
pub fn detect_props_is_rknn3(props: &LlamaCppProps) -> bool {
    is_rknn3_props_fields(
        props.runtime.as_deref(),
        props.build_info.as_deref(),
        props.model_path.as_deref(),
        props
            .default_generation_settings
            .as_ref()
            .and_then(|s| s.model.as_deref()),
    )
}

pub use super::systemone::is_rknn3_props_fields;

/// Supported modalities reported by llama.cpp server.
#[derive(Debug, Clone, Deserialize)]
pub struct Modalities {
    /// Whether the model supports vision/image input
    #[serde(default)]
    pub vision: bool,
    /// Whether the model supports audio input
    #[serde(default)]
    pub audio: bool,
}

/// Chat template capabilities reported by llama.cpp server.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ChatTemplateCaps {
    /// Whether the template supports tool calls
    #[serde(default)]
    pub supports_tool_calls: bool,
    /// Whether the template supports tools
    #[serde(default)]
    pub supports_tools: bool,
    /// Whether the template supports parallel tool calls
    #[serde(default)]
    pub supports_parallel_tool_calls: bool,
    /// Whether the template supports system role
    #[serde(default)]
    pub supports_system_role: bool,
}

/// Generation settings from server props.
#[derive(Debug, Clone, Deserialize)]
pub struct GenerationSettings {
    /// Model file path
    #[serde(default)]
    pub model: Option<String>,
    /// Context size
    #[serde(default)]
    pub n_ctx: Option<usize>,
}

fn is_placeholder_model_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("unknown")
        || trimmed.eq_ignore_ascii_case("default")
        || trimmed.eq_ignore_ascii_case("gpt-3.5-turbo")
}

/// Extract basename without `.gguf`/`.bin` extension so GGUF paths like
/// `/models/Qwen3.5-4B-Q4_K_M.gguf` match family prefixes cleanly.
fn model_stem(raw: &str) -> &str {
    let base = raw.trim().rsplit(['/', '\\']).next().unwrap_or(raw.trim());
    for ext in [".gguf", ".GGUF", ".bin", ".BIN"] {
        if let Some(stripped) = base.strip_suffix(ext) {
            return stripped;
        }
    }
    base
}

fn candidate_supports_thinking(candidate: &str) -> bool {
    let stem = model_stem(candidate);
    neomind_core::llm::detect_thinking(candidate)
        || (!stem.is_empty() && stem != candidate && neomind_core::llm::detect_thinking(stem))
}

/// Resolve the display model identifier and thinking capability from llama.cpp `/props`.
/// Evaluates all non-placeholder `/props` model candidates (allowing custom `--alias`
/// deployments whose underlying GGUF path identifies a thinking model) before falling
/// back to `fallback_model` only when `/props` omitted any concrete model name.
fn resolve_props_thinking_detection<'a>(
    props: &'a LlamaCppProps,
    fallback_model: &'a str,
) -> (&'a str, bool, bool) {
    let concrete: Vec<&'a str> = [
        props.model_alias.as_deref(),
        props.model_path.as_deref(),
        props
            .default_generation_settings
            .as_ref()
            .and_then(|s| s.model.as_deref()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|candidate| !is_placeholder_model_name(candidate))
    .collect();

    if concrete.is_empty() {
        let fb = fallback_model.trim();
        return (fb, false, !fb.is_empty() && candidate_supports_thinking(fb));
    }

    let thinking = concrete.iter().any(|c| candidate_supports_thinking(c));
    (concrete[0], true, thinking)
}

#[cfg(test)]
#[allow(dead_code)]
fn resolve_props_model_name<'a>(props: &'a LlamaCppProps, fallback_model: &'a str) -> &'a str {
    resolve_props_thinking_detection(props, fallback_model).0
}

#[derive(Debug, Serialize)]
struct ApiToolCallFunction {
    name: String,
    arguments: String,
}

#[derive(Debug, Serialize)]
struct ApiToolCall {
    id: String,
    #[serde(rename = "type")]
    call_type: String,
    function: ApiToolCallFunction,
}

#[derive(Debug, Serialize)]
struct ApiMessage {
    role: String,
    content: ApiContent,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<Vec<ApiToolCall>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
enum ApiContent {
    Text(String),
    Parts(Vec<ApiContentPart>),
}

#[derive(Debug, Serialize)]
#[serde(tag = "type")]
enum ApiContentPart {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image_url")]
    ImageUrl {
        #[serde(rename = "image_url")]
        image_url: ImageUrlContent,
    },
}

#[derive(Debug, Serialize)]
struct ImageUrlContent {
    url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

/// Tool definition in OpenAI format.
#[derive(Debug, Serialize)]
struct OpenAiTool {
    #[serde(rename = "type")]
    tool_type: String,
    function: OpenAiFunction,
}

#[derive(Debug, Serialize)]
struct OpenAiFunction {
    name: String,
    description: String,
    parameters: serde_json::Value,
}

impl From<neomind_core::llm::backend::ToolDefinition> for OpenAiTool {
    fn from(tool: neomind_core::llm::backend::ToolDefinition) -> Self {
        Self {
            tool_type: "function".to_string(),
            function: OpenAiFunction {
                name: tool.name,
                description: tool.description,
                parameters: tool.parameters,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
struct PromptTokensDetails {
    #[serde(default)]
    cached_tokens: Option<u32>,
}

#[derive(Debug, Default, Deserialize)]
struct LlamaCppTimings {
    #[serde(default)]
    cache_n: Option<u32>,
    #[serde(default)]
    prompt_n: Option<u32>,
}

fn extract_kv_cache_hit(
    usage: Option<&ChatUsage>,
    timings: Option<&LlamaCppTimings>,
) -> Option<(u32, u32)> {
    let cached = timings.and_then(|t| t.cache_n).or_else(|| {
        usage
            .and_then(|u| u.prompt_tokens_details.as_ref())
            .and_then(|d| d.cached_tokens)
    })?;
    let total_prompt = usage.map(|u| u.prompt_tokens).or_else(|| {
        timings.map(|t| {
            t.cache_n
                .unwrap_or(0)
                .saturating_add(t.prompt_n.unwrap_or(0))
        })
    })?;
    if total_prompt > 0 {
        Some((cached, total_prompt))
    } else {
        None
    }
}

/// Parse llama-server / neomind-rkllm-server context overflow error payloads.
fn parse_context_overflow_error(body: &str, fallback_max_ctx: usize) -> Option<LlmError> {
    if !body.contains("exceed_context_size_error")
        && !body.contains("prompt exceeds max_context_len")
    {
        return None;
    }
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let err_obj = parsed.as_ref().and_then(|v| v.get("error"));
    let prompt_tokens = err_obj
        .and_then(|e| e.get("n_prompt_tokens"))
        .and_then(|t| t.as_u64())
        .unwrap_or(0) as usize;
    let max_context = err_obj
        .and_then(|e| e.get("n_ctx"))
        .and_then(|t| t.as_u64())
        .map(|n| n as usize)
        .unwrap_or(fallback_max_ctx);
    Some(LlmError::ContextOverflow {
        prompt_tokens,
        max_context,
    })
}

#[derive(Debug, Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
    #[serde(default)]
    usage: Option<ChatUsage>,
    #[serde(default)]
    timings: Option<LlamaCppTimings>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatMessage,
    finish_reason: String,
}

#[derive(Debug, Deserialize)]
struct ChatMessage {
    #[serde(default)]
    content: Option<String>,
    /// Thinking/reasoning content (llama.cpp-specific)
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<OpenAiToolCallResponse>>,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAiToolCallResponse {
    #[serde(default)]
    id: Option<String>,
    function: OpenAiFunctionCall,
}

#[derive(Debug, Clone, Deserialize)]
struct OpenAiFunctionCall {
    name: String,
    arguments: String,
}

#[derive(Debug, Deserialize)]
struct ChatUsage {
    prompt_tokens: u32,
    completion_tokens: u32,
    total_tokens: u32,
    #[serde(default)]
    prompt_tokens_details: Option<PromptTokensDetails>,
}

/// Accumulated tool call from streaming chunks.
#[derive(Debug, Clone)]
struct AccumulatedToolCall {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

// ---------------------------------------------------------------------------
// Streaming types
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct StreamChunkEvent {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    /// Usage data - only present in the final chunk when stream_options.include_usage=true
    #[serde(default)]
    usage: Option<ChatUsage>,
    #[serde(default)]
    timings: Option<LlamaCppTimings>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    delta: StreamDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    #[serde(default)]
    content: Option<String>,
    /// Thinking/reasoning content (llama.cpp-specific)
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<StreamToolCall>>,
}

#[derive(Debug, Clone, Deserialize)]
struct StreamToolCall {
    index: u32,
    #[serde(default)]
    id: Option<String>,
    function: Option<StreamFunctionCall>,
}

#[derive(Debug, Clone, Deserialize)]
struct StreamFunctionCall {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_llamacpp_thinking_unspecified_preserves_server_default() {
        let mut body = serde_json::json!({"cache_prompt": true});
        apply_thinking_override(&mut body, &Default::default(), true);
        assert_eq!(body, serde_json::json!({"cache_prompt": true}));
    }

    #[test]
    fn test_llamacpp_auxiliary_slot_id_and_grammar() {
        use neomind_core::llm::backend::GenerationParams;
        let make_rt = |total_slots: Option<usize>, is_rknn3: bool| -> LlamaCppRuntime {
            let mut rt = LlamaCppRuntime::new(LlamaCppConfig::new("http://127.0.0.1:1")).unwrap();
            rt.is_rknn3 = is_rknn3;
            if total_slots.is_some() {
                rt.capabilities_override = Some(LlamaCppCapabilities {
                    supports_multimodal: false,
                    supports_thinking: true,
                    supports_tools: true,
                    max_context: 65536,
                    total_slots,
                    has_concrete_model_name: true,
                    is_rknn3,
                });
            }
            rt
        };

        assert_eq!(
            make_rt(Some(2), false).auxiliary_slot_id(Some(false)),
            Some(1)
        );
        assert_eq!(
            make_rt(Some(4), false).auxiliary_slot_id(Some(false)),
            Some(3)
        );
        assert_eq!(make_rt(Some(1), false).auxiliary_slot_id(Some(false)), None);
        assert_eq!(make_rt(None, false).auxiliary_slot_id(Some(false)), None);
        assert_eq!(make_rt(Some(2), false).auxiliary_slot_id(None), None);
        assert_eq!(make_rt(Some(2), false).auxiliary_slot_id(Some(true)), None);
        assert_eq!(make_rt(Some(2), true).auxiliary_slot_id(Some(false)), None);

        let mut body = serde_json::json!({"cache_prompt": false});
        make_rt(Some(2), false).apply_slot_and_grammar(
            &mut body,
            &GenerationParams {
                cache_prompt: Some(false),
                grammar: Some("root ::= \"STUB\" | \"DONE\"".to_string()),
                ..Default::default()
            },
        );
        assert_eq!(body["id_slot"], serde_json::json!(1));
        assert_eq!(
            body["grammar"],
            serde_json::json!("root ::= \"STUB\" | \"DONE\"")
        );

        let mut rk_body = serde_json::json!({"cache_prompt": false});
        make_rt(Some(2), true).apply_slot_and_grammar(
            &mut rk_body,
            &GenerationParams {
                cache_prompt: Some(false),
                grammar: Some("root ::= \"STUB\" | \"DONE\"".to_string()),
                ..Default::default()
            },
        );
        assert!(rk_body.get("id_slot").is_none());
        assert!(rk_body.get("grammar").is_none());

        let mut empty_g_body = serde_json::json!({"cache_prompt": true});
        make_rt(Some(2), false).apply_slot_and_grammar(
            &mut empty_g_body,
            &GenerationParams {
                grammar: Some("   ".to_string()),
                ..Default::default()
            },
        );
        assert!(empty_g_body.get("id_slot").is_none());
        assert!(empty_g_body.get("grammar").is_none());

        // apply_response_format: json_schema on standard llama-server
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "ok": { "type": "boolean" } },
            "required": ["ok"],
            "additionalProperties": false
        });
        let mut schema_body = serde_json::json!({});
        make_rt(Some(2), false).apply_response_format(
            &mut schema_body,
            &GenerationParams {
                json_mode: Some(true),
                json_schema: Some(schema.clone()),
                ..Default::default()
            },
            false,
        );
        assert_eq!(
            schema_body["response_format"],
            serde_json::json!({
                "type": "json_schema",
                "json_schema": {
                    "name": "response",
                    "strict": true,
                    "schema": schema
                }
            })
        );

        // json_mode fallback without schema
        let mut obj_body = serde_json::json!({});
        make_rt(Some(2), false).apply_response_format(
            &mut obj_body,
            &GenerationParams {
                json_mode: Some(true),
                ..Default::default()
            },
            false,
        );
        assert_eq!(
            obj_body["response_format"],
            serde_json::json!({"type": "json_object"})
        );

        // RKNN3 omits json_schema and falls back to json_object only when json_mode is true
        let mut rk_schema_only = serde_json::json!({});
        make_rt(Some(2), true).apply_response_format(
            &mut rk_schema_only,
            &GenerationParams {
                json_schema: Some(schema.clone()),
                ..Default::default()
            },
            false,
        );
        assert!(rk_schema_only.get("response_format").is_none());

        let mut rk_schema_and_mode = serde_json::json!({});
        make_rt(Some(2), true).apply_response_format(
            &mut rk_schema_and_mode,
            &GenerationParams {
                json_mode: Some(true),
                json_schema: Some(schema.clone()),
                ..Default::default()
            },
            false,
        );
        assert_eq!(
            rk_schema_and_mode["response_format"],
            serde_json::json!({"type": "json_object"})
        );

        // Active tools suppress response_format
        let mut tool_body = serde_json::json!({});
        make_rt(Some(2), false).apply_response_format(
            &mut tool_body,
            &GenerationParams {
                json_mode: Some(true),
                json_schema: Some(schema),
                ..Default::default()
            },
            true,
        );
        assert!(tool_body.get("response_format").is_none());
    }

    #[test]
    fn test_llamacpp_thinking_effort_precedes_legacy_boolean() {
        use neomind_core::llm::backend::GenerationParams;
        for (legacy, effort, expected) in [
            (Some(false), None, false),
            (Some(true), None, true),
            (Some(true), Some(ThinkingEffort::None), false),
            (Some(false), Some(ThinkingEffort::Low), true),
            (Some(true), Some(ThinkingEffort::Medium), true),
            (Some(false), Some(ThinkingEffort::High), true),
        ] {
            let params = GenerationParams {
                thinking_enabled: legacy,
                thinking_effort: effort,
                ..Default::default()
            };
            // RKNN3 endpoint forwards `reasoning_effort` when set
            let mut rk_body = serde_json::json!({"chat_template_kwargs": {"other": 1}});
            apply_thinking_override(&mut rk_body, &params, true);
            assert_eq!(rk_body["chat_template_kwargs"]["enable_thinking"], expected);
            assert_eq!(rk_body["chat_template_kwargs"]["other"], 1);
            match effort {
                Some(ThinkingEffort::High) => assert_eq!(rk_body["reasoning_effort"], "high"),
                Some(ThinkingEffort::Low) => assert_eq!(rk_body["reasoning_effort"], "low"),
                Some(ThinkingEffort::Medium) => assert_eq!(rk_body["reasoning_effort"], "medium"),
                Some(ThinkingEffort::XHigh) | Some(ThinkingEffort::Max) => {
                    assert_eq!(rk_body["reasoning_effort"], "high")
                }
                Some(ThinkingEffort::None) | None => {
                    assert!(rk_body.get("reasoning_effort").is_none())
                }
            }

            // Standard GGUF llama-server keeps `enable_thinking` and omits `reasoning_effort`
            let mut gguf_body = serde_json::json!({"chat_template_kwargs": {"other": 1}});
            apply_thinking_override(&mut gguf_body, &params, false);
            assert_eq!(
                gguf_body["chat_template_kwargs"]["enable_thinking"],
                expected
            );
            assert_eq!(gguf_body["chat_template_kwargs"]["other"], 1);
            assert!(
                gguf_body.get("reasoning_effort").is_none(),
                "non-RK GGUF request must never emit reasoning_effort"
            );
        }
    }

    #[test]
    fn test_llamacpp_reasoning_budget_and_cache_prompt_override() {
        use neomind_core::llm::backend::GenerationParams;

        let mut body = serde_json::json!({"cache_prompt": true});
        apply_thinking_override(
            &mut body,
            &GenerationParams {
                thinking_enabled: Some(true),
                reasoning_budget: Some(1536),
                ..Default::default()
            },
            true,
        );
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(body["reasoning_budget"], 1536);

        // Disabled thinking omits positive budget, but honors explicit 0 budget.
        let mut body_off = serde_json::json!({});
        apply_thinking_override(
            &mut body_off,
            &GenerationParams {
                thinking_enabled: Some(false),
                reasoning_budget: Some(1536),
                ..Default::default()
            },
            true,
        );
        assert!(body_off.get("reasoning_budget").is_none());

        let mut body_zero = serde_json::json!({});
        apply_thinking_override(
            &mut body_zero,
            &GenerationParams {
                thinking_enabled: Some(false),
                reasoning_budget: Some(0),
                ..Default::default()
            },
            true,
        );
        assert_eq!(body_zero["reasoning_budget"], 0);

        let runtime = LlamaCppRuntime::new(LlamaCppConfig::default()).unwrap();
        let text_msgs = vec![ApiMessage {
            role: "user".to_string(),
            content: ApiContent::Text("hi".to_string()),
            tool_name: None,
            tool_calls: None,
            reasoning_content: None,
        }];
        assert!(runtime.cache_prompt_for(&text_msgs, None));
        assert!(!runtime.cache_prompt_for(&text_msgs, Some(false)));
    }

    #[tokio::test]
    async fn test_llamacpp_thinking_reaches_http_in_stream_and_nonstream() {
        use futures::StreamExt;
        use std::io::{Read, Write};
        use std::net::TcpListener;
        for streaming in [false, true] {
            for enabled in [false, true] {
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let address = listener.local_addr().unwrap();
                let server = std::thread::spawn(move || {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut headers = Vec::new();
                    while !headers.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        socket.read_exact(&mut byte).unwrap();
                        headers.push(byte[0]);
                        assert!(headers.len() < 8192);
                    }
                    let headers = String::from_utf8(headers).unwrap();
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    let mut bytes = vec![0; length];
                    socket.read_exact(&mut bytes).unwrap();
                    let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                    let (mime, response) = if streaming {
                        (
                            "text/event-stream",
                            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n",
                        )
                    } else {
                        (
                            "application/json",
                            "{\"choices\":[{\"message\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}",
                        )
                    };
                    write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
                    request
                });
                let runtime = LlamaCppRuntime::new(
                    LlamaCppConfig::new("renamed-hybrid-model")
                        .with_endpoint(format!("http://{address}"))
                        .with_timeout_secs(5),
                )
                .unwrap();
                let mut input = neomind_core::llm::backend::LlmInput::new("hello");
                input.params.thinking_enabled = Some(enabled);
                if streaming {
                    let chunks = runtime
                        .generate_stream(input)
                        .await
                        .unwrap()
                        .collect::<Vec<_>>()
                        .await;
                    assert!(!chunks.is_empty());
                    assert!(chunks.iter().all(|chunk| chunk.is_ok()));
                    assert_eq!(
                        chunks
                            .into_iter()
                            .map(|chunk| chunk.unwrap().0)
                            .collect::<String>(),
                        "ok"
                    );
                } else {
                    runtime.generate(input).await.unwrap();
                }
                let request = server.join().unwrap();
                assert_eq!(request["stream"], streaming);
                assert_eq!(request["chat_template_kwargs"]["enable_thinking"], enabled);
            }
        }
    }

    /// Mock SSE/JSON server for the think-filter wiring tests: accepts one
    /// request, replies with `response`, returns the parsed request body.
    fn spawn_once_server(
        response: String,
    ) -> (
        std::net::SocketAddr,
        std::thread::JoinHandle<serde_json::Value>,
    ) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                headers.push(byte[0]);
                assert!(headers.len() < 8192);
            }
            let headers = String::from_utf8(headers).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut bytes = vec![0; length];
            socket.read_exact(&mut bytes).unwrap();
            let response = response.clone();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            )
            .unwrap();
            serde_json::from_slice(&bytes).unwrap()
        });
        (address, server)
    }

    #[tokio::test]
    async fn test_llamacpp_stream_repairs_stray_think_closer_into_thinking_channel() {
        use futures::StreamExt;
        // The stray closer is split across two content deltas to prove the
        // chunk-boundary hold-back works end to end. Thinking DISABLED (the
        // leak mode) reclassifies the opening run into the thinking channel;
        // thinking ON streams without the grace hold, so the marker is
        // stripped but the already-streamed prefix stays visible.
        for (thinking, want_thinking, want_content) in [
            (
                false,
                "Plan first: check the list.</think>",
                "The answer is 42.",
            ),
            (true, "", "Plan first: check the list.The answer is 42."),
        ] {
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Plan first: check the list.\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"</th\"}}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ink>The answer is 42.\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n",
            )
            .to_string();
            let (address, _server) = spawn_once_server(sse);
            let runtime = LlamaCppRuntime::new(
                LlamaCppConfig::new("spark-test").with_endpoint(format!("http://{address}")),
            )
            .unwrap();
            let mut input = neomind_core::llm::backend::LlmInput::new("hello");
            input.params.thinking_enabled = Some(thinking);
            let chunks = runtime
                .generate_stream(input)
                .await
                .unwrap()
                .collect::<Vec<_>>()
                .await;
            assert!(chunks.iter().all(|chunk| chunk.is_ok()));
            let thinking_out: String = chunks
                .iter()
                .filter(|chunk| chunk.as_ref().unwrap().1)
                .map(|chunk| chunk.as_ref().unwrap().0.clone())
                .collect();
            let content: String = chunks
                .iter()
                .filter(|chunk| !chunk.as_ref().unwrap().1)
                .map(|chunk| chunk.as_ref().unwrap().0.clone())
                .collect();
            assert_eq!(thinking_out, want_thinking);
            assert_eq!(content, want_content);
            assert!(!content.contains("</think>"));
        }
    }

    #[tokio::test]
    async fn test_llamacpp_nonstream_repairs_stray_think_closer() {
        let body = "{\"choices\":[{\"message\":{\"content\":\"Plan</think>Answer\",\"reasoning_content\":\"server-reasoning\"},\"finish_reason\":\"stop\"}]}".to_string();
        for (thinking, want_text, want_thinking) in [
            (false, "Answer", "server-reasoningPlan</think>"),
            (true, "PlanAnswer", "server-reasoning"),
        ] {
            let (address, _server) = spawn_once_server(body.clone());
            let runtime = LlamaCppRuntime::new(
                LlamaCppConfig::new("spark-test").with_endpoint(format!("http://{address}")),
            )
            .unwrap();
            let mut input = neomind_core::llm::backend::LlmInput::new("hello");
            input.params.thinking_enabled = Some(thinking);
            let output = runtime.generate(input).await.unwrap();
            assert_eq!(output.text, want_text);
            assert_eq!(output.thinking.as_deref(), Some(want_thinking));
        }
    }

    /// Paced mock SSE server: accepts one request, then performs the given
    /// `(delay_ms, raw bytes)` writes in order, ignoring client disconnects.
    /// The body is close-delimited (no Content-Length) so each write reaches
    /// the client immediately — assertions below therefore measure NeoMind's
    /// own emission timing, not the mock's.
    fn spawn_paced_server(writes: Vec<(u64, String)>) -> std::net::SocketAddr {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(_) => return,
            };
            let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
            let mut headers = Vec::new();
            loop {
                let mut byte = [0];
                if socket.read_exact(&mut byte).is_err() {
                    return;
                }
                headers.push(byte[0]);
                if headers.ends_with(b"\r\n\r\n") {
                    break;
                }
                if headers.len() > 8192 {
                    return;
                }
            }
            let header_str = String::from_utf8_lossy(&headers);
            let length = header_str
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if length > 0 {
                let mut bytes = vec![0; length];
                if socket.read_exact(&mut bytes).is_err() {
                    return;
                }
            }
            let _ = write!(
                socket,
                "HTTP/1.0 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            );
            let _ = socket.flush();
            for (delay_ms, data) in writes {
                std::thread::sleep(Duration::from_millis(delay_ms));
                if socket.write_all(data.as_bytes()).is_err() {
                    return;
                }
                let _ = socket.flush();
            }
        });
        address
    }

    fn paced_input(thinking: Option<bool>) -> neomind_core::llm::backend::LlmInput {
        let mut input = neomind_core::llm::backend::LlmInput::new("hello");
        input.params.thinking_enabled = thinking;
        input
    }

    /// Thinking ON: a short marker-free reply must stream progressively —
    /// the first chunk leaves while the server is still mid-stream, not
    /// buffered until completion.
    #[tokio::test]
    async fn thinking_on_short_reply_streams_before_completion() {
        use futures::StreamExt;
        let address = spawn_paced_server(vec![
            (0, "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n".to_string()),
            (
                3000,
                "data: {\"choices\":[{\"delta\":{\"content\":\" world\"},\"finish_reason\":\"stop\"}]}\n\n"
                    .to_string(),
            ),
            (0, "data: [DONE]\n\n".to_string()),
        ]);
        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("spark-test").with_endpoint(format!("http://{address}")),
        )
        .unwrap();
        let mut stream = runtime
            .generate_stream(paced_input(Some(true)))
            .await
            .unwrap();
        let first = tokio::time::timeout(Duration::from_millis(1500), stream.next())
            .await
            .expect("thinking-on first chunk must not wait for stream end")
            .expect("stream open")
            .expect("chunk ok");
        assert_eq!(first, ("Hello".to_string(), false));
    }

    /// Thinking OFF: the grace hold is active, so a short reply stays held
    /// until the stream completes — no chunk may arrive mid-generation.
    #[tokio::test]
    async fn thinking_off_short_reply_holds_until_completion() {
        use futures::StreamExt;
        let address = spawn_paced_server(vec![
            (
                0,
                "data: {\"choices\":[{\"delta\":{\"content\":\"short answer\"}}]}\n\n".to_string(),
            ),
            (
                3000,
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_string(),
            ),
        ]);
        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("spark-test").with_endpoint(format!("http://{address}")),
        )
        .unwrap();
        let mut stream = runtime
            .generate_stream(paced_input(Some(false)))
            .await
            .unwrap();
        let none = tokio::time::timeout(Duration::from_millis(1500), stream.next()).await;
        assert!(
            none.is_err(),
            "grace hold must keep a short thinking-off reply invisible mid-generation"
        );
    }

    /// Thinking OFF with a reply longer than the grace budget: content is
    /// released as soon as the budget is exceeded — before completion.
    #[tokio::test]
    async fn thinking_off_long_reply_releases_after_grace_budget() {
        use futures::StreamExt;
        let long: String = "a".repeat(GRACE_CHARS + 400);
        let first_write = format!(
            "data: {{\"choices\":[{{\"delta\":{{\"content\":\"{}\"}}}}]}}\n\n",
            long
        );
        let address = spawn_paced_server(vec![
            (0, first_write),
            (
                3000,
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n"
                    .to_string(),
            ),
        ]);
        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("spark-test").with_endpoint(format!("http://{address}")),
        )
        .unwrap();
        let mut stream = runtime
            .generate_stream(paced_input(Some(false)))
            .await
            .unwrap();
        let first = tokio::time::timeout(Duration::from_millis(1500), stream.next())
            .await
            .expect("long reply must release after the grace budget, not at completion")
            .expect("stream open")
            .expect("chunk ok");
        assert!(!first.1);
        assert!(first.0.starts_with("aaa"));
    }

    #[test]
    fn test_llamacpp_config_default() {
        let config = LlamaCppConfig::default();
        assert_eq!(config.endpoint, "http://127.0.0.1:8080");
        assert!(config.model.is_empty());
        assert!(config.cache_prompt);
        assert!(config.api_key.is_none());
    }

    #[test]
    fn test_llamacpp_config_builder() {
        let config = LlamaCppConfig::new("llama-3")
            .with_endpoint("http://192.168.1.100:8080")
            .with_api_key("secret")
            .with_cache_prompt(false)
            .with_timeout_secs(300);

        assert_eq!(config.model, "llama-3");
        assert_eq!(config.endpoint, "http://192.168.1.100:8080");
        assert_eq!(config.api_key, Some("secret".to_string()));
        assert!(!config.cache_prompt);
        assert_eq!(config.timeout_secs, 300);
    }

    #[test]
    fn test_llamacpp_config_base_url() {
        let config = LlamaCppConfig::default();
        assert_eq!(config.base_url(), "http://127.0.0.1:8080");

        let config_with_slash = LlamaCppConfig::default().with_endpoint("http://127.0.0.1:8080/");
        assert_eq!(config_with_slash.base_url(), "http://127.0.0.1:8080");
    }

    #[test]
    fn test_llamacpp_config_serialization() {
        let config = LlamaCppConfig::new("test-model");
        let json = serde_json::to_string(&config).unwrap();
        let parsed: LlamaCppConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.model, "test-model");
        assert!(parsed.cache_prompt);
    }

    #[test]
    fn test_llamacpp_runtime_new() {
        let config = LlamaCppConfig::new("llama-3");
        let runtime = LlamaCppRuntime::new(config).unwrap();
        assert_eq!(runtime.model_name(), "llama-3");
        assert_eq!(runtime.backend_id().as_str(), "llamacpp");
    }

    #[test]
    fn per_slot_context_divides_total_kv_pool() {
        // Auto-slotted server: 128K total pool, 4 slots → 32K per request.
        assert_eq!(per_slot_context(131_072, Some(4)), 32_768);
        assert_eq!(per_slot_context(65_536, Some(2)), 32_768);
        // Odd division floors; a degenerate 0-slot report is clamped to 1.
        assert_eq!(per_slot_context(8_192, Some(3)), 2_730);
        assert_eq!(per_slot_context(8_192, Some(0)), 8_192);
        // Older servers without total_slots report: single-slot, full pool.
        assert_eq!(per_slot_context(131_072, None), 131_072);
    }

    #[test]
    fn test_llamacpp_capabilities() {
        let config = LlamaCppConfig::default();
        let runtime = LlamaCppRuntime::new(config).unwrap();
        let caps = runtime.capabilities();
        assert!(caps.streaming);
        assert!(caps.function_calling);
        assert!(caps.thinking_display);
    }

    #[test]
    fn test_llamacpp_capabilities_override() {
        let config = LlamaCppConfig::default();
        let runtime = LlamaCppRuntime::new(config)
            .unwrap()
            .with_capabilities_override(true, true, true, 32768);
        let caps = runtime.capabilities();
        assert!(caps.streaming);
        assert!(caps.multimodal);
        assert!(caps.function_calling);
        assert!(caps.thinking_display);
        assert_eq!(caps.max_context, Some(32768));
    }

    /// NM-231: Spark / text-only builtin primary must not receive `image_url`
    /// parts when history still carries companion-era attachments (including
    /// follow-up text turns in an image session).
    #[test]
    fn messages_to_api_strips_images_for_text_only_primary() {
        let runtime = LlamaCppRuntime::new(LlamaCppConfig::new("sparkx2.6-1.7b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 32_768);
        assert!(
            !runtime.supports_multimodal(),
            "test fixture must be text-only"
        );

        let history_with_image = Message::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::Text {
                    text: "what is in this picture".to_string(),
                },
                ContentPart::ImageBase64 {
                    data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
                    mime_type: "image/png".to_string(),
                    detail: None,
                },
            ]),
        );
        let image_only = Message::new(
            MessageRole::User,
            Content::Parts(vec![ContentPart::ImageBase64 {
                data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
                mime_type: "image/png".to_string(),
                detail: None,
            }]),
        );
        let followup = Message::new(
            MessageRole::User,
            Content::Text(
                "[The user attached 1 image(s); a local vision model has ALREADY analyzed them]"
                    .to_string(),
            ),
        );

        let api_msgs = runtime.messages_to_api(&[history_with_image, image_only, followup]);

        let mut saw_image = false;
        let mut saw_placeholder = false;
        let mut saw_history_text = false;
        let mut saw_delegation_text = false;
        for msg in &api_msgs {
            match &msg.content {
                ApiContent::Parts(parts) => {
                    for part in parts {
                        match part {
                            ApiContentPart::ImageUrl { .. } => saw_image = true,
                            ApiContentPart::Text { text } => {
                                if text.starts_with("[image content omitted") {
                                    saw_placeholder = true;
                                }
                                if text == "what is in this picture" {
                                    saw_history_text = true;
                                }
                            }
                        }
                    }
                }
                ApiContent::Text(text) => {
                    if text.contains("local vision model has ALREADY analyzed") {
                        saw_delegation_text = true;
                    }
                }
            }
        }
        assert!(
            !saw_image,
            "text-only llama.cpp primary must not receive image_url parts"
        );
        assert!(saw_history_text, "mixed-turn text must survive image strip");
        assert!(
            saw_placeholder,
            "image-only history turn needs a non-empty placeholder"
        );
        assert!(
            saw_delegation_text,
            "companion/OCR summary text must stay on the wire"
        );
    }

    /// Multimodal primary (or intentional vision backend) still gets images.
    #[test]
    fn messages_to_api_keeps_images_for_multimodal_primary() {
        let runtime = LlamaCppRuntime::new(LlamaCppConfig::new("minicpm-v"))
            .unwrap()
            .with_capabilities_override(true, true, true, 32_768);
        assert!(runtime.supports_multimodal());

        let msg = Message::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::Text {
                    text: "describe".to_string(),
                },
                ContentPart::ImageBase64 {
                    data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
                    mime_type: "image/png".to_string(),
                    detail: None,
                },
            ]),
        );
        let api_msgs = runtime.messages_to_api(&[msg]);
        let saw_image = api_msgs.iter().any(|m| match &m.content {
            ApiContent::Parts(parts) => parts
                .iter()
                .any(|p| matches!(p, ApiContentPart::ImageUrl { .. })),
            ApiContent::Text(_) => false,
        });
        assert!(
            saw_image,
            "multimodal llama.cpp primary must still receive image_url parts"
        );
    }

    /// Wire regression: a follow-up text turn with image history must not put
    /// `image_url` into the HTTP body when the primary is text-only.
    #[tokio::test]
    async fn text_only_primary_http_body_has_no_image_url() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                headers.push(byte[0]);
                assert!(headers.len() < 8192);
            }
            let headers = String::from_utf8(headers).unwrap();
            let length = headers
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut bytes = vec![0; length];
            socket.read_exact(&mut bytes).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let response =
                "{\"choices\":[{\"message\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}";
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                response.len()
            )
            .unwrap();
            request
        });

        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b")
                .with_endpoint(format!("http://{address}"))
                .with_timeout_secs(5),
        )
        .unwrap()
        .with_capabilities_override(false, true, true, 32_768);

        let history = Message::new(
            MessageRole::User,
            Content::Parts(vec![
                ContentPart::Text {
                    text: "earlier image turn".to_string(),
                },
                ContentPart::ImageBase64 {
                    data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
                    mime_type: "image/png".to_string(),
                    detail: None,
                },
            ]),
        );
        let followup = Message::user("follow-up without a new image");
        let input = neomind_core::llm::backend::LlmInput {
            messages: vec![history, followup],
            params: Default::default(),
            model: None,
            stream: false,
            tools: None,
            tool_choice: None,
        };
        runtime.generate(input).await.unwrap();
        let request = server.join().unwrap();
        let body = request.to_string();
        assert!(
            !body.contains("image_url") && !body.contains("data:image/"),
            "text-only primary HTTP body must not carry image payloads: {body}"
        );
        assert!(
            body.contains("follow-up without a new image"),
            "follow-up text must remain"
        );
        assert!(
            body.contains("earlier image turn"),
            "history text must remain after strip"
        );
    }
}

#[cfg(test)]
mod per_slot_context_boundary_tests {
    use super::per_slot_context;

    #[test]
    fn missing_slot_report_is_single_slot() {
        // Older llama-server builds don't report total_slots → full window.
        assert_eq!(per_slot_context(32_768, None), 32_768);
    }

    #[test]
    fn zero_slot_report_degenerates_to_single_slot() {
        // A bogus 0 must not divide by zero — max(1) clamps it.
        assert_eq!(per_slot_context(32_768, Some(0)), 32_768);
    }

    #[test]
    fn four_slots_divide_the_pool() {
        assert_eq!(per_slot_context(32_768, Some(4)), 8_192);
        assert_eq!(per_slot_context(131_072, Some(4)), 32_768);
    }

    #[test]
    fn non_dividing_pool_floors() {
        // Integer division floors — 32769/2 = 16384 (conservative, never over).
        assert_eq!(per_slot_context(32_769, Some(2)), 16_384);
    }
}

#[cfg(test)]
mod kv_cache_hit_telemetry_tests {
    use super::*;

    #[test]
    fn extracts_kv_cache_hit_from_llamacpp_timings_and_usage_fallback() {
        let with_timings: ChatCompletionResponse = serde_json::from_str(
            r#"{
                "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1000, "completion_tokens": 12, "total_tokens": 1012},
                "timings": {"cache_n": 800, "prompt_n": 200}
            }"#,
        )
        .expect("deserialize response with timings");
        assert_eq!(
            extract_kv_cache_hit(with_timings.usage.as_ref(), with_timings.timings.as_ref()),
            Some((800, 1000))
        );

        let stream_details: StreamChunkEvent = serde_json::from_str(
            r#"{
                "choices": [],
                "usage": {
                    "prompt_tokens": 600,
                    "completion_tokens": 8,
                    "total_tokens": 608,
                    "prompt_tokens_details": {"cached_tokens": 450}
                }
            }"#,
        )
        .expect("deserialize stream chunk with prompt_tokens_details");
        assert_eq!(
            extract_kv_cache_hit(
                stream_details.usage.as_ref(),
                stream_details.timings.as_ref()
            ),
            Some((450, 600))
        );

        let absent: ChatCompletionResponse = serde_json::from_str(
            r#"{
                "choices": [{"message": {"content": "ok"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 300, "completion_tokens": 5, "total_tokens": 305}
            }"#,
        )
        .expect("deserialize response without cache telemetry");
        assert_eq!(
            extract_kv_cache_hit(absent.usage.as_ref(), absent.timings.as_ref()),
            None
        );
    }

    #[test]
    fn reasoning_content_replay_is_opt_in_and_prefix_stable_verbatim() {
        let long_raw = format!("{}  keep_spaces\n", "r".repeat(600));
        let messages = vec![
            Message::system("system"),
            Message::user("turn 1"),
            Message::assistant("answer 1").with_reasoning_content("old turn thinking\n"),
            Message::user("turn 2"),
            Message::assistant("tool call 1").with_reasoning_content(&long_raw),
            Message::user("[Tool: shell returned]\n{\"ok\":true}"),
            Message::assistant("answer 2").with_reasoning_content("   \n  "),
            Message::user("[Turn Context]\n## Active Task State"),
            Message::user("turn 3"),
        ];

        // Default config: `reasoning_content` is omitted everywhere on wire.
        let default_rt = LlamaCppRuntime::new(LlamaCppConfig::new("sparkx2.6-1.7b")).unwrap();
        let default_api = default_rt.messages_to_api(&messages);
        assert!(default_api.iter().all(|m| m.reasoning_content.is_none()));

        // Opt-in config: all non-blank in-window assistant messages keep verbatim
        // `reasoning_content` (no sliding cutoff mutating turn 1 mid-turn-2, and no
        // trimming/truncation of trailing `\n`, spaces, or >500-char thoughts).
        let replay_rt = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b").with_replay_reasoning_content(true),
        )
        .unwrap();
        let replay_api = replay_rt.messages_to_api(&messages);
        assert_eq!(
            replay_api[2].reasoning_content.as_deref(),
            Some("old turn thinking\n")
        );
        assert_eq!(
            replay_api[4].reasoning_content.as_deref(),
            Some(long_raw.as_str())
        );
        assert_eq!(replay_api[6].reasoning_content, None);
        assert_eq!(replay_api[8].reasoning_content, None);

        // Adding a tool round to turn 2 preserves exact turn 1 + round 1 prefix byte-for-byte.
        let mut next_round = messages[..6].to_vec();
        next_round.push(Message::user("[Turn Context]\n## Active Task State"));
        next_round.push(Message::user(
            "Original user request:\nturn 2\n\nTool-round context:\nnext step",
        ));
        let next_api = replay_rt.messages_to_api(&next_round);
        assert_eq!(
            next_api[2].reasoning_content.as_deref(),
            Some("old turn thinking\n")
        );
        assert_eq!(
            next_api[4].reasoning_content.as_deref(),
            Some(long_raw.as_str())
        );
    }

    #[tokio::test]
    async fn length_finish_never_executes_partial_tool_call_and_drops_malformed_args() {
        use futures::StreamExt;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        async fn spawn_sse(sse: String) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let h = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
            (addr, h)
        }

        let sse_len = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"cmd\\\":\\\"ls\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        let (addr1, _h1) = spawn_sse(sse_len).await;
        let rt1 = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b").with_endpoint(format!("http://{addr1}")),
        )
        .unwrap();
        let chunks1: Vec<_> = rt1
            .generate_stream(neomind_core::llm::backend::LlmInput::new("hi"))
            .await
            .unwrap()
            .collect()
            .await;
        let body1: String = chunks1
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .filter(|(_, t)| !t)
            .map(|(s, _)| s.as_str())
            .collect();
        assert!(
            !body1.contains("\"shell\""),
            "partial tool call leaked: {body1}"
        );
        assert!(body1.contains("__NEOMIND_FINISH:length__"));

        let sse_bad = concat!(
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"function\":{\"name\":\"shell\",\"arguments\":\"{bad\"}}]}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
            "data: [DONE]\n\n",
        )
        .to_string();
        let (addr2, _h2) = spawn_sse(sse_bad).await;
        let rt2 = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b").with_endpoint(format!("http://{addr2}")),
        )
        .unwrap();
        let chunks2: Vec<_> = rt2
            .generate_stream(neomind_core::llm::backend::LlmInput::new("hi"))
            .await
            .unwrap()
            .collect()
            .await;
        let body2: String = chunks2
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .filter(|(_, t)| !t)
            .map(|(s, _)| s.as_str())
            .collect();
        assert!(
            !body2.contains("call_bad"),
            "malformed tool call leaked: {body2}"
        );
        assert!(body2.contains("__NEOMIND_FINISH:length__"));
    }

    #[test]
    fn llamacpp_tool_choice_serialization_matrix_and_named_simulation() {
        use neomind_core::llm::backend::{ToolChoice, ToolDefinition};

        let tools = vec![
            ToolDefinition {
                name: "shell".into(),
                description: "run cmd".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
            ToolDefinition {
                name: "skill".into(),
                description: "load skill".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
        ];

        // 1) llama-server endpoint (non-RK): Required -> "required", None -> "none", Auto -> omitted,
        //    Named("shell") -> simulated with tool_choice="required" + tools filtered to ["shell"].
        let llama_rt = LlamaCppRuntime::new(LlamaCppConfig::new("qwen3-4b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 32768);

        let mut body_auto = serde_json::json!({});
        llama_rt.apply_tools_and_tool_choice(&mut body_auto, Some(&tools), Some(&ToolChoice::Auto));
        assert!(body_auto.get("tool_choice").is_none());
        assert_eq!(body_auto["tools"].as_array().unwrap().len(), 2);

        let mut body_none = serde_json::json!({});
        llama_rt.apply_tools_and_tool_choice(&mut body_none, Some(&tools), Some(&ToolChoice::None));
        assert_eq!(body_none["tool_choice"], "none");

        let mut body_req = serde_json::json!({});
        llama_rt.apply_tools_and_tool_choice(
            &mut body_req,
            Some(&tools),
            Some(&ToolChoice::Required),
        );
        assert_eq!(body_req["tool_choice"], "required");
        assert_eq!(body_req["tools"].as_array().unwrap().len(), 2);
        assert_eq!(body_req["chat_template_kwargs"]["enable_thinking"], false);
        assert!(body_req.get("reasoning_budget").is_none());
        assert_eq!(body_req["max_tokens"], 4096);

        let mut body_named = serde_json::json!({});
        llama_rt.apply_tools_and_tool_choice(
            &mut body_named,
            Some(&tools),
            Some(&ToolChoice::Named("shell".into())),
        );
        assert_eq!(body_named["tool_choice"], "required");
        let narrowed = body_named["tools"].as_array().unwrap();
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0]["function"]["name"], "shell");
        assert_eq!(body_named["chat_template_kwargs"]["enable_thinking"], false);
        assert!(body_named.get("reasoning_budget").is_none());
        assert_eq!(body_named["max_tokens"], 4096);

        // 2) RK neomind-rkllm-server endpoint (flagged via `.with_rknn3(true)`,
        //    independent of model display name) sends object format & keeps all tools.
        let rk_rt = LlamaCppRuntime::new(LlamaCppConfig::new("custom-iot-1.7b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 65536)
            .with_rknn3(true);
        let mut body_rk_named = serde_json::json!({});
        rk_rt.apply_tools_and_tool_choice(
            &mut body_rk_named,
            Some(&tools),
            Some(&ToolChoice::Named("shell".into())),
        );
        assert_eq!(
            body_rk_named["tool_choice"],
            serde_json::json!({"type": "function", "function": {"name": "shell"}})
        );
        assert_eq!(body_rk_named["tools"].as_array().unwrap().len(), 2);
        assert!(body_rk_named.get("chat_template_kwargs").is_none());

        // 3) Unsupported function_calling omits tool_choice cleanly.
        let no_fc_rt = LlamaCppRuntime::new(LlamaCppConfig::new("legacy-model"))
            .unwrap()
            .with_capabilities_override(false, false, false, 8192);
        let mut body_no_fc = serde_json::json!({});
        no_fc_rt.apply_tools_and_tool_choice(
            &mut body_no_fc,
            Some(&tools),
            Some(&ToolChoice::Required),
        );
        assert!(body_no_fc.get("tool_choice").is_none());

        // 4) Non-RK llama-server with replay_reasoning_content=true must NOT be
        // treated as RKLLM (KV cache prefix / enable_thinking untouched on ToolChoice::None).
        let replay_rt = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b").with_replay_reasoning_content(true),
        )
        .unwrap()
        .with_capabilities_override(false, true, true, 65536);
        let mut body_replay = serde_json::json!({"reasoning_budget": 0});
        replay_rt.apply_tools_and_tool_choice(
            &mut body_replay,
            Some(&tools),
            Some(&ToolChoice::None),
        );
        assert!(
            body_replay.get("chat_template_kwargs").is_none(),
            "standard llama-server with replay_reasoning_content must not inject enable_thinking=false"
        );

        // 5) RKLLM with tools=None (stripped under context pressure) and reasoning_budget=0
        // must still explicitly disable thinking.
        let mut body_rk_stripped = serde_json::json!({"reasoning_budget": 0});
        rk_rt.apply_tools_and_tool_choice(&mut body_rk_stripped, None, Some(&ToolChoice::None));
        assert_eq!(
            body_rk_stripped["chat_template_kwargs"]["enable_thinking"],
            false
        );
    }

    #[test]
    fn test_llamacpp_tool_choice_required_preserves_thinking_kv_with_bounded_budget() {
        use neomind_core::llm::backend::{ToolChoice, ToolDefinition};

        let tools = vec![
            ToolDefinition {
                name: "shell".into(),
                description: "run cmd".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
            ToolDefinition {
                name: "skill".into(),
                description: "load skill".into(),
                parameters: serde_json::json!({"type": "object"}),
            },
        ];
        let llama_rt = LlamaCppRuntime::new(LlamaCppConfig::new("sparkx2.6-1.7b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 65536);

        // 1) enable_thinking=true + reasoning_budget=1024 + Required -> keeps thinking=true, clamps to 256.
        let mut body_clamped = serde_json::json!({
            "chat_template_kwargs": { "enable_thinking": true },
            "reasoning_budget": 1024
        });
        llama_rt.apply_tools_and_tool_choice(
            &mut body_clamped,
            Some(&tools),
            Some(&ToolChoice::Required),
        );
        assert_eq!(
            body_clamped["chat_template_kwargs"]["enable_thinking"],
            true
        );
        assert_eq!(body_clamped["reasoning_budget"], 256);
        assert_eq!(body_clamped["max_tokens"], 4096);
        assert_eq!(think_grace_for_request(&body_clamped), 0);

        // 2) enable_thinking=true + no reasoning_budget + Named("shell") -> keeps thinking=true, sets 256, narrows tools.
        let mut body_named = serde_json::json!({
            "chat_template_kwargs": { "enable_thinking": true }
        });
        llama_rt.apply_tools_and_tool_choice(
            &mut body_named,
            Some(&tools),
            Some(&ToolChoice::Named("shell".into())),
        );
        assert_eq!(body_named["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(body_named["reasoning_budget"], 256);
        let narrowed = body_named["tools"].as_array().unwrap();
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0]["function"]["name"], "shell");

        // 3) enable_thinking=true + reasoning_budget=0 + Required -> never leaves 0, clamps to 256.
        let mut body_zero = serde_json::json!({
            "chat_template_kwargs": { "enable_thinking": true },
            "reasoning_budget": 0
        });
        llama_rt.apply_tools_and_tool_choice(
            &mut body_zero,
            Some(&tools),
            Some(&ToolChoice::Required),
        );
        assert_eq!(body_zero["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(body_zero["reasoning_budget"], 256);

        // 4) enable_thinking=true + reasoning_budget=128 + Required -> preserves 128.
        let mut body_small = serde_json::json!({
            "chat_template_kwargs": { "enable_thinking": true },
            "reasoning_budget": 128
        });
        llama_rt.apply_tools_and_tool_choice(
            &mut body_small,
            Some(&tools),
            Some(&ToolChoice::Required),
        );
        assert_eq!(body_small["chat_template_kwargs"]["enable_thinking"], true);
        assert_eq!(body_small["reasoning_budget"], 128);
    }

    #[tokio::test]
    async fn llamacpp_generate_stream_events_separates_text_tool_calls_usage_and_finish() {
        use futures::StreamExt;
        use neomind_core::llm::backend::StreamEvent;
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf);
            let sse = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"Example {\\\"a\\\":1} \"},\"finish_reason\":null}]}\n\n",
                "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"neomind device list\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":42,\"completion_tokens\":9,\"total_tokens\":51}}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
                sse.len(),
                sse
            );
            let _ = socket.write_all(resp.as_bytes());
        });

        let rt = LlamaCppRuntime::new(
            LlamaCppConfig::new("test").with_endpoint(format!("http://{}", addr)),
        )
        .unwrap();
        let events: Vec<_> = rt
            .generate_stream_events(neomind_core::llm::backend::LlmInput::new("hi"))
            .await
            .unwrap()
            .collect()
            .await;

        assert!(
            events
                .iter()
                .any(|e| matches!(e, Ok(StreamEvent::Text(t)) if t.contains("{\"a\":1}")))
        );
        assert!(events.iter().any(|e| matches!(
            e,
            Ok(StreamEvent::ToolCall { id, name, arguments })
            if id == "call_1" && name == "shell" && arguments["command"] == "neomind device list"
        )));
        assert!(events.iter().any(|e| matches!(
            e,
            Ok(StreamEvent::Usage {
                prompt_tokens: 42,
                ..
            })
        )));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Ok(StreamEvent::Finish(FinishReason::ToolCalls))))
        );
    }

    #[test]
    fn resolve_props_model_name_skips_empty_and_placeholder_aliases() {
        let with_blank_alias = LlamaCppProps {
            default_generation_settings: Some(GenerationSettings {
                model: Some("/models/Qwen3-4B-Thinking.gguf".into()),
                n_ctx: Some(32768),
            }),
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: None,
            model_alias: Some("   ".into()),
            model_path: Some("default".into()),
            modalities: None,
            chat_template_caps: None,
        };
        assert_eq!(
            resolve_props_model_name(&with_blank_alias, "sparkx2.6-1.7b"),
            "/models/Qwen3-4B-Thinking.gguf"
        );

        let all_placeholders = LlamaCppProps {
            default_generation_settings: Some(GenerationSettings {
                model: Some("unknown".into()),
                n_ctx: Some(32768),
            }),
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: None,
            model_alias: Some("gpt-3.5-turbo".into()),
            model_path: Some("".into()),
            modalities: None,
            chat_template_caps: None,
        };
        assert_eq!(
            resolve_props_model_name(&all_placeholders, "sparkx2.6-1.7b"),
            "sparkx2.6-1.7b"
        );

        // Bare GGUF path without '-' or "thinking" still resolves Qwen3.5 stem,
        // and custom alias does not hide underlying thinking GGUF path.
        let custom_alias_gguf = LlamaCppProps {
            default_generation_settings: None,
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: None,
            model_alias: Some("local-llm".into()),
            model_path: Some("/models/Qwen3.5_4B.gguf".into()),
            modalities: None,
            chat_template_caps: None,
        };
        let (_, has_concrete, thinking) =
            resolve_props_thinking_detection(&custom_alias_gguf, "local-llm");
        assert!(has_concrete);
        assert!(thinking);

        let non_thinking_gguf = LlamaCppProps {
            default_generation_settings: None,
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: None,
            model_alias: Some("/models/Llama-3.1-8B-Instruct.gguf".into()),
            model_path: Some("/models/Llama-3.1-8B-Instruct.gguf".into()),
            modalities: None,
            chat_template_caps: None,
        };
        let (_, has_concrete_llama, thinking_llama) =
            resolve_props_thinking_detection(&non_thinking_gguf, "sparkx2.6-1.7b");
        assert!(has_concrete_llama);
        assert!(!thinking_llama);
    }

    #[test]
    fn parse_context_overflow_error_handles_llamacpp_and_legacy_rkllm_payloads() {
        let standard = r#"{"error":{"code":400,"message":"request (66120 tokens) exceeds the available context size (65536 tokens)","type":"exceed_context_size_error","n_prompt_tokens":66120,"n_ctx":65536}}"#;
        match parse_context_overflow_error(standard, 32_768) {
            Some(LlmError::ContextOverflow {
                prompt_tokens,
                max_context,
            }) => {
                assert_eq!(prompt_tokens, 66_120);
                assert_eq!(max_context, 65_536);
            }
            other => panic!("expected ContextOverflow, got {other:?}"),
        }

        let legacy_rk = r#"{"error":{"code":400,"message":"prompt exceeds max_context_len","type":"invalid_request_error"}}"#;
        match parse_context_overflow_error(legacy_rk, 65_536) {
            Some(LlmError::ContextOverflow {
                prompt_tokens,
                max_context,
            }) => {
                assert_eq!(prompt_tokens, 0);
                assert_eq!(max_context, 65_536);
            }
            other => panic!("expected legacy ContextOverflow, got {other:?}"),
        }

        let unrelated =
            r#"{"error":{"code":400,"message":"bad json","type":"invalid_request_error"}}"#;
        assert!(parse_context_overflow_error(unrelated, 65_536).is_none());
    }

    #[tokio::test]
    async fn dropping_stream_receiver_aborts_prefill_keepalive_upstream_promptly() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let headers_sent = Arc::new(AtomicBool::new(false));
        let upstream_closed = Arc::new(AtomicBool::new(false));
        let headers_sent_srv = headers_sent.clone();
        let upstream_closed_srv = upstream_closed.clone();

        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = socket.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf);
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: prefill 4096/64020\n\n";
            if socket.write_all(hdr.as_bytes()).is_err() || socket.flush().is_err() {
                upstream_closed_srv.store(true, Ordering::SeqCst);
                return;
            }
            headers_sent_srv.store(true, Ordering::SeqCst);
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(5) {
                std::thread::sleep(std::time::Duration::from_millis(25));
                if socket.write_all(b": prefill 8192/64020\n\n").is_err() || socket.flush().is_err()
                {
                    upstream_closed_srv.store(true, Ordering::SeqCst);
                    return;
                }
            }
        });

        let runtime = LlamaCppRuntime::new(
            LlamaCppConfig::new("sparkx2.6-1.7b")
                .with_endpoint(format!("http://{}", addr))
                .with_timeout_secs(30),
        )
        .unwrap();
        let input = neomind_core::llm::backend::LlmInput::new("hello");

        let stream = runtime.generate_stream(input).await.unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !headers_sent.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(headers_sent.load(Ordering::SeqCst));
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;

        drop(stream);

        let close_deadline = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while !upstream_closed.load(Ordering::SeqCst) && std::time::Instant::now() < close_deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        assert!(
            upstream_closed.load(Ordering::SeqCst),
            "upstream TCP stream must close promptly when receiver drops during prefill keep-alives"
        );
        let _ = server.join();
    }

    #[test]
    fn rknn3_endpoint_preserves_native_tool_calls_and_tool_role_while_standard_keeps_legacy() {
        let mut assistant = Message::assistant(
            "In a previous turn I called the shell tool with ls and received: ok. These results are from earlier and should not be repeated.",
        );
        assistant.tool_calls = Some(vec![neomind_core::message::MessageToolCall {
            id: "".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({"command": "neomind device list"}),
        }]);
        assistant.native_assistant_text = Some("我将查看设备列表。".to_string());

        let mut tool_msg = Message::user("[Tool: shell returned]\n{\"devices\":[]}");
        tool_msg.native_tool_role_name = Some("shell".to_string());

        let msgs = vec![
            Message::system("sys"),
            Message::user("列出设备"),
            assistant,
            tool_msg,
        ];

        // RKNN3 endpoint flagged explicitly via `.with_rknn3(true)` (arbitrary model name)
        let rk_rt = LlamaCppRuntime::new(LlamaCppConfig::new("custom-iot-1.7b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 65536)
            .with_rknn3(true);
        assert!(rk_rt.is_rknn3());
        let rk_api = rk_rt.messages_to_api(&msgs);
        assert_eq!(rk_api[2].role, "assistant");
        assert!(matches!(&rk_api[2].content, ApiContent::Text(t) if t == "我将查看设备列表。"));
        let tcs = rk_api[2]
            .tool_calls
            .as_ref()
            .expect("RKNN3 must emit native tool_calls");
        assert_eq!(tcs.len(), 1);
        assert_eq!(tcs[0].id, "call_0");
        assert_eq!(tcs[0].function.name, "shell");
        assert!(tcs[0].function.arguments.contains("neomind device list"));

        assert_eq!(rk_api[3].role, "tool");
        assert_eq!(rk_api[3].tool_name.as_deref(), Some("shell"));
        assert!(matches!(&rk_api[3].content, ApiContent::Text(t) if t == "{\"devices\":[]}"));

        // RKNN3 also strips enriched `[Tool: shell returned] (cmd: ...)` headers cleanly,
        // strips internal `_compacted_bytes` / `_compacted_lines`, and refuses to slice non-`)` lines.
        let mut enriched_tool =
            Message::user("[Tool: shell returned] (cmd: neomind device list)\n{\"devices\":[]}");
        enriched_tool.native_tool_role_name = Some("shell".to_string());
        let rk_enriched = rk_rt.messages_to_api(&[enriched_tool]);
        assert_eq!(rk_enriched[0].role, "tool");
        assert!(matches!(&rk_enriched[0].content, ApiContent::Text(t) if t == "{\"devices\":[]}"));

        let mut compacted_assistant = Message::assistant("Done");
        compacted_assistant.native_assistant_text = Some("Done".to_string());
        compacted_assistant.tool_calls = Some(vec![neomind_core::message::MessageToolCall {
            id: "c1".into(),
            name: "file_write".into(),
            arguments: serde_json::json!({
                "path": "a.py",
                "content": "x",
                "_compacted_bytes": 100,
                "_compacted_lines": 5
            }),
        }]);
        let rk_compacted = rk_rt.messages_to_api(&[compacted_assistant]);
        let c_args = &rk_compacted[0].tool_calls.as_ref().unwrap()[0]
            .function
            .arguments;
        assert!(!c_args.contains("_compacted_bytes"));
        assert!(!c_args.contains("_compacted_lines"));

        // Non-RK GGUF keeps legacy text-summary + User "[Tool: ...]" even if model name has "rk1828".
        let std_rt = LlamaCppRuntime::new(LlamaCppConfig::new("qwen3-rk1828-gguf"))
            .unwrap()
            .with_capabilities_override(false, true, true, 32768);
        assert!(!std_rt.is_rknn3());
        let std_api = std_rt.messages_to_api(&msgs);
        assert_eq!(std_api[2].role, "assistant");
        assert!(std_api[2].tool_calls.is_none());
        assert!(
            matches!(&std_api[2].content, ApiContent::Text(t) if t.starts_with("In a previous turn I called"))
        );
        assert_eq!(std_api[3].role, "user");
        assert!(
            matches!(&std_api[3].content, ApiContent::Text(t) if t.starts_with("[Tool: shell returned]\n"))
        );
    }

    #[test]
    fn detect_props_is_rknn3_uses_runtime_build_info_and_file_ext_not_model_name() {
        let by_runtime = LlamaCppProps {
            default_generation_settings: None,
            total_slots: Some(1),
            version: None,
            runtime: Some("rknn3".into()),
            build_info: None,
            model_alias: Some("plain-alias".into()),
            model_path: Some("/opt/models/plain-model".into()),
            modalities: None,
            chat_template_caps: None,
        };
        assert!(detect_props_is_rknn3(&by_runtime));

        let by_build_info = LlamaCppProps {
            default_generation_settings: None,
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: Some("neomind-rkllm-server 0.5.4 (rknn3)".into()),
            model_alias: Some("plain-alias".into()),
            model_path: None,
            modalities: None,
            chat_template_caps: None,
        };
        assert!(detect_props_is_rknn3(&by_build_info));

        let by_rknn_ext = LlamaCppProps {
            default_generation_settings: None,
            total_slots: Some(1),
            version: None,
            runtime: None,
            build_info: None,
            model_alias: Some("custom-alias".into()),
            model_path: Some("/opt/models/custom-v1.rknn".into()),
            modalities: None,
            chat_template_caps: None,
        };
        assert!(detect_props_is_rknn3(&by_rknn_ext));

        // GGUF file carrying "RK1828" in model_alias must NOT be misclassified as RKNN3.
        let gguf_with_rk_alias = LlamaCppProps {
            default_generation_settings: Some(GenerationSettings {
                model: Some("/models/Qwen3-4B-Q4_K_M.gguf".into()),
                n_ctx: Some(32768),
            }),
            total_slots: Some(1),
            version: Some("b5000".into()),
            runtime: None,
            build_info: Some("llama-server b5000".into()),
            model_alias: Some("Spark-X2.6-1.7B (RK1828 NPU)".into()),
            model_path: Some("/models/Qwen3-4B-Q4_K_M.gguf".into()),
            modalities: None,
            chat_template_caps: None,
        };
        assert!(!detect_props_is_rknn3(&gguf_with_rk_alias));
    }

    #[test]
    fn messages_to_api_merges_consecutive_plain_assistant_messages() {
        let rt = LlamaCppRuntime::new(LlamaCppConfig::new("sparkx2.6-1.7b"))
            .unwrap()
            .with_capabilities_override(false, true, true, 32768);
        assert!(!rt.is_rkllm_endpoint());
        let msgs = vec![
            Message::user("运行扫描脚本"),
            Message::assistant("已转入后台 t1"),
            Message::assistant("In a previous turn I called shell"),
            Message::user("[Tool: shell returned]\n{\"exit_code\":0}"),
        ];
        let api = rt.messages_to_api(&msgs);
        assert_eq!(api.len(), 3);
        assert_eq!(api[0].role, "user");
        assert_eq!(api[1].role, "assistant");
        assert!(
            matches!(&api[1].content, ApiContent::Text(t) if t == "已转入后台 t1\n\nIn a previous turn I called shell")
        );
        assert_eq!(api[2].role, "user");
    }
}

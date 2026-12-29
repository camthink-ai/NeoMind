// Tests — split from the former openai.rs monolith.
use super::*;
use neomind_core::llm::backend::{LlmInput, LlmRuntime, ThinkingEffort};
use neomind_core::message::{Content, ContentPart, Message, MessageRole};

use neomind_core::llm::backend::GenerationParams;

#[test]
fn test_cloud_config_openai() {
    let config = CloudConfig::openai("sk-test");
    assert_eq!(config.provider, CloudProvider::OpenAI);
    assert_eq!(config.api_key, "sk-test");
}

#[test]
fn test_cloud_config_with_model() {
    let config = CloudConfig::openai("sk-test").with_model("gpt-4o");
    assert_eq!(config.model, Some("gpt-4o".to_string()));
}

#[test]
fn test_cloud_provider_urls() {
    assert_eq!(
        CloudProvider::OpenAI.base_url(),
        "https://api.openai.com/v1"
    );
    assert_eq!(
        CloudProvider::Anthropic.base_url(),
        "https://api.anthropic.com/v1"
    );
    assert_eq!(
        CloudProvider::Google.base_url(),
        "https://generativelanguage.googleapis.com/v1beta"
    );
    assert_eq!(CloudProvider::Grok.base_url(), "https://api.x.ai/v1");
}

#[test]
fn test_anthropic_base_url_normalization() {
    let cfg = |base: &str| CloudConfig {
        api_key: "k".into(),
        provider: CloudProvider::Anthropic,
        model: None,
        base_url: Some(base.into()),
        timeout_secs: 60,
        max_context: None,
    };
    // Ecosystem convention: base without /v1 → client expands it.
    assert_eq!(
        cfg("https://open.bigmodel.cn/api/anthropic").get_base_url(),
        "https://open.bigmodel.cn/api/anthropic/v1"
    );
    assert_eq!(
        cfg("https://api.anthropic.com").get_base_url(),
        "https://api.anthropic.com/v1"
    );
    // Already-/v1 forms pass through untouched (trailing slash trimmed).
    assert_eq!(
        cfg("https://api.anthropic.com/v1").get_base_url(),
        "https://api.anthropic.com/v1"
    );
    assert_eq!(
        cfg("https://open.bigmodel.cn/api/anthropic/v1/").get_base_url(),
        "https://open.bigmodel.cn/api/anthropic/v1"
    );
    // Other providers are not normalized.
    let mut openai_cfg = cfg("https://api.deepseek.com");
    openai_cfg.provider = CloudProvider::Custom;
    assert_eq!(openai_cfg.get_base_url(), "https://api.deepseek.com");
}

#[test]
fn test_anthropic_response_tolerates_thinking_blocks() {
    // GLM's Anthropic-compatible endpoint emits thinking blocks (as does
    // the official API with extended thinking). The response must parse
    // and extraction must keep only text + tool_use.
    let body = r#"{"content":[
            {"type":"thinking","thinking":"reasoning…","signature":"sig"},
            {"type":"redacted_thinking","data":"opaque"},
            {"type":"text","text":"Hello!"},
            {"type":"some_future_block","foo":1}
        ],"stop_reason":"end_turn","usage":{"input_tokens":13,"output_tokens":4}}"#;
    let resp: AnthropicResponse = serde_json::from_str(body).expect("parses");
    let text: String = resp
        .content
        .iter()
        .filter_map(|b| match b {
            AnthropicContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "Hello!");
}

#[test]
fn test_is_vision_model_openai() {
    // OpenAI vision models
    assert!(is_vision_model(&CloudProvider::OpenAI, "gpt-4o"));
    assert!(is_vision_model(&CloudProvider::OpenAI, "gpt-4o-mini"));
    assert!(is_vision_model(&CloudProvider::OpenAI, "gpt-4-turbo"));
    assert!(is_vision_model(
        &CloudProvider::OpenAI,
        "gpt-4-vision-preview"
    ));
    assert!(is_vision_model(
        &CloudProvider::OpenAI,
        "gpt-4-1106-vision-preview"
    ));
    assert!(is_vision_model(&CloudProvider::OpenAI, "o1"));
    // o1-mini is text-only (no vision) — must NOT be reported as multimodal,
    // otherwise image parts get sent and the API rejects them.
    assert!(!is_vision_model(&CloudProvider::OpenAI, "o1-mini"));
    assert!(!is_vision_model(&CloudProvider::OpenAI, "o1-preview"));

    // OpenAI non-vision models
    assert!(!is_vision_model(&CloudProvider::OpenAI, "gpt-4"));
    assert!(!is_vision_model(&CloudProvider::OpenAI, "gpt-4-32k"));
    assert!(!is_vision_model(&CloudProvider::OpenAI, "gpt-3.5-turbo"));
    assert!(!is_vision_model(&CloudProvider::OpenAI, "gpt-3.5"));
}

#[test]
fn test_is_vision_model_anthropic() {
    // Anthropic vision models (all Claude 3+)
    assert!(is_vision_model(&CloudProvider::Anthropic, "claude-3-opus"));
    assert!(is_vision_model(
        &CloudProvider::Anthropic,
        "claude-3-sonnet"
    ));
    assert!(is_vision_model(&CloudProvider::Anthropic, "claude-3-haiku"));
    assert!(is_vision_model(
        &CloudProvider::Anthropic,
        "claude-3-5-sonnet"
    ));
    assert!(is_vision_model(
        &CloudProvider::Anthropic,
        "claude-3.5-sonnet"
    ));

    // Anthropic non-vision models
    assert!(!is_vision_model(&CloudProvider::Anthropic, "claude-2"));
    assert!(!is_vision_model(
        &CloudProvider::Anthropic,
        "claude-instant"
    ));
}

#[test]
fn test_is_vision_model_google() {
    // Google vision models (all Gemini)
    assert!(is_vision_model(&CloudProvider::Google, "gemini-1.5-flash"));
    assert!(is_vision_model(&CloudProvider::Google, "gemini-1.5-pro"));
    assert!(is_vision_model(&CloudProvider::Google, "gemini-pro-vision"));
    assert!(is_vision_model(&CloudProvider::Google, "gemini-2.0-flash"));

    // Non-gemini models
    assert!(!is_vision_model(&CloudProvider::Google, "palm-2"));
}

#[test]
fn test_is_vision_model_qwen() {
    // Qwen explicit VL models
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen-vl"));
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen2-vl"));
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen3-vl"));
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen-max-vl"));

    // Qwen 3.5/3.6/3.7 native-multimodal series (early fusion, all vision)
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen3.5-turbo"));
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen3.5-plus"));
    assert!(is_vision_model(&CloudProvider::Qwen, "qwen3.5-max"));

    // Text-only commercial tiers — MUST stay text. Reporting these as
    // vision causes the API to reject image parts with
    // `unknown variant image_url, expected text`.
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-3.5-plus"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen3-turbo"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen3-plus"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen3-max"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-3-plus"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-max"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-plus"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-turbo"));

    // Non-vision models (older qwen versions without vision support)
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-7b"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-14b"));
    assert!(!is_vision_model(&CloudProvider::Qwen, "qwen-72b"));
}

/// Regression: a text-only model must never receive `image_url` content
/// parts. The original production bug was DeepSeek (text-only) rejecting a
/// whole request with `unknown variant image_url, expected text` because a
/// earlier conversation turn contained an image and the history was replayed
/// verbatim. `messages_to_api` now strips image parts when
/// `supports_multimodal()` is false.
#[test]
fn test_messages_to_api_strips_images_for_text_model() {
    let runtime = CloudRuntime::new(CloudConfig::deepseek("sk-test").with_model("deepseek-chat"))
        .expect("runtime builds");
    // Sanity: this is a text-only model.
    assert!(
        !runtime.supports_multimodal(),
        "deepseek-chat must be detected as text-only for this test to be meaningful"
    );

    // History entry: a user turn with a text part + an image part (e.g. an
    // image that was attached earlier in the conversation).
    let history_msg = Message::new(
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
    // An image-only history turn (text was empty / dropped earlier).
    let image_only_msg = Message::new(
        MessageRole::User,
        Content::Parts(vec![ContentPart::ImageBase64 {
            data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
            mime_type: "image/png".to_string(),
            detail: None,
        }]),
    );
    // Current turn: plain text follow-up sent to the text-only model.
    let followup = Message::new(
        MessageRole::User,
        Content::Text("summarize our conversation".to_string()),
    );

    let api_msgs = runtime.messages_to_api(&[history_msg, image_only_msg, followup]);

    // Walk every content part of every message and assert no image variant
    // survives serialization for a text-only model.
    let mut saw_image = false;
    let mut saw_placeholder = false;
    let mut saw_history_text = false;
    for msg in &api_msgs {
        if let ApiContent::Parts(parts) = &msg.content {
            for part in parts {
                match part {
                    ApiContentPart::ImageUrl { .. } | ApiContentPart::AnthropicImage { .. } => {
                        saw_image = true
                    }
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
    }
    assert!(
        !saw_image,
        "text-only model must not receive image parts in history replay"
    );
    // The text part of a mixed message is preserved (not dropped with the image).
    assert!(
        saw_history_text,
        "text part of a mixed text+image history turn must survive image stripping"
    );
    // The image-only turn collapses to a placeholder so the message is non-empty.
    assert!(
        saw_placeholder,
        "image-only message should be replaced with a text placeholder"
    );
}

/// Counter-test: a vision-capable model keeps the image parts intact.
#[test]
fn test_messages_to_api_keeps_images_for_vision_model() {
    let runtime = CloudRuntime::new(CloudConfig::openai("sk-test").with_model("gpt-4o"))
        .expect("runtime builds");
    assert!(
        runtime.supports_multimodal(),
        "gpt-4o must be detected as multimodal for this test to be meaningful"
    );

    let msg = Message::new(
        MessageRole::User,
        Content::Parts(vec![
            ContentPart::Text {
                text: "describe this".to_string(),
            },
            ContentPart::ImageBase64 {
                data: "ZmFrZS1pbWFnZS1kYXRh".to_string(),
                mime_type: "image/png".to_string(),
                detail: None,
            },
        ]),
    );

    let api_msgs = runtime.messages_to_api(&[msg]);
    let mut saw_image = false;
    if let ApiContent::Parts(parts) = &api_msgs[0].content {
        for part in parts {
            if matches!(part, ApiContentPart::ImageUrl { .. }) {
                saw_image = true;
            }
        }
    }
    assert!(
        saw_image,
        "vision model must retain image parts in serialized output"
    );
}

// ── enable_thinking wiring for DashScope (Qwen) ──────────────────────
//
// Regression test for the silent-drop bug: `LlmInput.params.thinking_enabled`
// was honored by the Ollama path (ollama.rs:826-844) but completely ignored
// by the cloud OpenAI-compatible path. For qwen3.x-plus backends this meant
// `thinking_enabled: Some(false)` set by analyzer.rs / intent.rs /
// tool_result.rs (per gotcha #7) was silently discarded — the model kept
// thinking on, burning tokens and risking DashScope gateway idle timeouts
// on long reasoning under non-streaming mode.
//
// Fix: `ChatCompletionRequest` gained an `enable_thinking: Option<bool>`
// field, populated ONLY for `CloudProvider::Qwen` (DashScope documents
// this field for qwen3 hybrid thinking models). Other providers don't
// accept it; sending it could break strict validators.

#[test]
fn test_qwen_request_emits_enable_thinking_when_disabled() {
    let runtime = CloudRuntime::new(CloudConfig::qwen("sk-test").with_model("qwen3.7-plus"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![Message::new(MessageRole::User, Content::text("hi"))],
        params: GenerationParams {
            thinking_enabled: Some(false),
            ..Default::default()
        },
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert_eq!(
        json["enable_thinking"],
        serde_json::Value::Bool(false),
        "qwen backend must serialize enable_thinking:false when thinking_enabled is Some(false)"
    );
}

#[test]
fn test_qwen_request_omits_enable_thinking_when_default() {
    // When thinking_enabled is None, the field MUST be skipped — letting
    // the model use its default. Hard-coding enable_thinking:false would
    // silently turn off vision reasoning for qwen3.7-plus dashboards.
    let runtime = CloudRuntime::new(CloudConfig::qwen("sk-test").with_model("qwen3.7-plus"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![Message::new(MessageRole::User, Content::text("hi"))],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert!(
        json.get("enable_thinking")
            .map(|v| v.is_null())
            .unwrap_or(true),
        "enable_thinking must be absent when thinking_enabled is None"
    );
}

#[test]
fn test_non_qwen_request_never_emits_enable_thinking() {
    // DeepSeek / GLM / OpenAI / etc. don't accept `enable_thinking`.
    // Sending it could break strict validators on custom OpenAI-compatible
    // servers. The field is DashScope-specific.
    let runtime = CloudRuntime::new(CloudConfig::deepseek("sk-test").with_model("deepseek-chat"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![Message::new(MessageRole::User, Content::text("hi"))],
        params: GenerationParams {
            thinking_enabled: Some(false),
            ..Default::default()
        },
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert!(
        json.get("enable_thinking")
            .map(|v| v.is_null())
            .unwrap_or(true),
        "non-Qwen providers must not receive enable_thinking field"
    );
}

// ── text tool-calling teaching for non-native providers ─────────────
//
// Regression guard for the Custom-endpoint gap: the request always went
// out with the `tools` schema, but models behind custom OpenAI-compatible
// endpoints default to function_calling=false (provider heuristic in
// `capabilities()`) and were never TAUGHT the JSON protocol the
// agent-layer `tool_parser` understands — every tool-aware turn degraded
// to plain prose while the Ollama backend taught its models. The teaching
// must ride the system message exactly when the Ollama backend would
// inject it: no native calling + tools attached.

fn one_tool() -> neomind_core::llm::backend::ToolDefinition {
    neomind_core::llm::backend::ToolDefinition {
        name: "list_devices".to_string(),
        description: "List registered devices".to_string(),
        parameters: serde_json::json!({"type": "object", "properties": {}}),
    }
}

#[test]
fn test_custom_endpoint_teaches_text_tool_calling() {
    let runtime = CloudRuntime::new(
        CloudConfig::custom("sk-test", "http://localhost:8080/v1").with_model("local-model"),
    )
    .expect("runtime builds");

    let input = LlmInput {
        messages: vec![
            Message::new(MessageRole::System, Content::text("You are helpful.")),
            Message::new(MessageRole::User, Content::text("hi")),
        ],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: Some(vec![one_tool()]),
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    let sys = json["messages"][0]["content"]
        .as_str()
        .expect("system content serializes as text");
    assert!(
        sys.contains("Tool Calling Format (JSON)"),
        "custom endpoints default to no native function calling — the system message must teach the JSON protocol"
    );
    assert!(
        sys.starts_with("You are helpful.\n\n"),
        "teaching is appended after the original system prompt"
    );
    assert!(
        json["tools"].is_array(),
        "tools schema still rides the request alongside the teaching"
    );
}

#[test]
fn test_native_tool_provider_skips_text_tool_teaching() {
    // OpenAI sits in the native-function-calling heuristic — the model
    // gets the tools schema only, byte-identical to pre-teaching requests.
    let runtime = CloudRuntime::new(CloudConfig::openai("sk-test").with_model("gpt-4o"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![
            Message::new(MessageRole::System, Content::text("You are helpful.")),
            Message::new(MessageRole::User, Content::text("hi")),
        ],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: Some(vec![one_tool()]),
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    let sys = json["messages"][0]["content"].as_str().expect("text");
    assert!(
        !sys.contains("Tool Calling Format"),
        "native tool-calling providers must not receive the teaching"
    );
}

#[test]
fn test_function_calling_override_skips_text_tool_teaching() {
    // A stored/user override that turns native tools ON for a custom
    // endpoint suppresses the injection — the native protocol wins, and
    // double-teaching would only waste tokens.
    let runtime = CloudRuntime::new(
        CloudConfig::custom("sk-test", "http://localhost:8080/v1").with_model("local-model"),
    )
    .expect("runtime builds")
    .with_capabilities_override(false, false, true, 8192);

    let input = LlmInput {
        messages: vec![Message::new(
            MessageRole::System,
            Content::text("You are helpful."),
        )],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: Some(vec![one_tool()]),
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    let sys = json["messages"][0]["content"].as_str().expect("text");
    assert!(
        !sys.contains("Tool Calling Format"),
        "an override declaring native tool support must suppress the teaching"
    );
}

// ── protocol-first Cloud AI: vendor endpoints via --type openai ──────
//
// The Cloud AI card (and the CLI `--type openai` + vendor endpoint path)
// creates DashScope/DeepSeek backends typed as plain OpenAI-compatible.
// Regression guard: the vendor-specific param wiring must survive —
// `param_provider()` sniffs the endpoint so enable_thinking /
// thinking-toggle follow where the requests actually go, and
// reasoning_effort is NOT sent to vendors that reject it.

fn llm_input_with_thinking_disabled() -> LlmInput {
    LlmInput {
        messages: vec![Message::new(MessageRole::User, Content::text("hi"))],
        params: GenerationParams {
            thinking_enabled: Some(false),
            ..Default::default()
        },
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    }
}

#[test]
fn test_openai_typed_dashscope_endpoint_keeps_enable_thinking() {
    // backend_type "openai" + DashScope endpoint — exactly what the
    // Cloud AI dialog creates for Qwen today. Covers both regions: cn
    // (dashscope.aliyuncs.com) and intl (dashscope-intl.aliyuncs.com).
    for host in [
        "https://dashscope.aliyuncs.com/compatible-mode/v1",
        "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
    ] {
        let cfg = CloudConfig::openai("sk-test")
            .with_model("qwen3.7-plus")
            .with_base_url_opt(Some(host.into()));
        let runtime = CloudRuntime::new(cfg).expect("runtime builds");

        let request = runtime.build_chat_request(llm_input_with_thinking_disabled(), false);
        let json = serde_json::to_value(&request).expect("serialize");
        assert_eq!(
            json["enable_thinking"],
            serde_json::Value::Bool(false),
            "openai-typed DashScope endpoint ({host}) must still wire enable_thinking"
        );
        assert!(
            json.get("reasoning_effort")
                .map(|v| v.is_null())
                .unwrap_or(true),
            "openai-typed DashScope endpoint ({host}) must NOT receive reasoning_effort"
        );
    }
}

#[test]
fn test_openai_typed_deepseek_endpoint_keeps_thinking_toggle() {
    // DeepSeek defaults thinking ON; without the toggle the disable
    // request is silently dropped.
    let cfg = CloudConfig::openai("sk-test")
        .with_model("deepseek-chat")
        .with_base_url_opt(Some("https://api.deepseek.com/v1".into()));
    let runtime = CloudRuntime::new(cfg).expect("runtime builds");

    let request = runtime.build_chat_request(llm_input_with_thinking_disabled(), false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert_eq!(
        json["thinking"]["type"], "disabled",
        "openai-typed DeepSeek endpoint must still emit the thinking disabled toggle"
    );
}

#[test]
fn test_openai_endpoint_unrelated_to_vendors_stays_openai() {
    // A genuinely generic OpenAI-compatible endpoint (vLLM etc.) must not
    // be sniffed into a vendor — reasoning_effort stays available.
    let cfg = CloudConfig::openai("sk-test")
        .with_model("my-model")
        .with_base_url_opt(Some("http://gpu-host:8000/v1".into()));
    let runtime = CloudRuntime::new(cfg).expect("runtime builds");

    let input = LlmInput {
        params: GenerationParams {
            thinking_effort: Some(ThinkingEffort::Medium),
            ..Default::default()
        },
        ..llm_input_with_thinking_disabled()
    };
    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert!(
        json.get("enable_thinking")
            .map(|v| v.is_null())
            .unwrap_or(true),
        "generic endpoint must not receive enable_thinking"
    );
    assert!(
        json.get("thinking").map(|v| v.is_null()).unwrap_or(true),
        "generic endpoint must not receive the DeepSeek thinking toggle"
    );
}

/// SFT contract — OpenAI-compatible path. The `openai_trace.jsonl` hook
/// dumps the ChatCompletionRequest; the system prompt MUST survive as
/// `messages[0]` (role "system"). Without it, student traces (MiniCPM5
/// via llama.cpp's /v1 endpoint) can't be used to diagnose why the model
/// grabs file_write/skill/memory instead of shell. See memory:
/// minicpm5-neomind-baseline.
#[test]
fn openai_request_carries_system_prompt_as_message_for_sft() {
    let runtime = CloudRuntime::new(CloudConfig::openai("sk-test").with_model("gpt-test"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![
            Message::new(MessageRole::System, Content::text("You are NeoMind.")),
            Message::new(MessageRole::User, Content::text("hi")),
        ],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let request = runtime.build_chat_request(input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    let msgs = json["messages"].as_array().expect("messages array");
    assert!(!msgs.is_empty(), "messages must not be empty");
    assert_eq!(
        msgs[0]["role"], "system",
        "system prompt must be messages[0]"
    );
    assert_eq!(msgs[0]["content"], "You are NeoMind.");
}

/// SFT contract — Anthropic path (= golden teacher traces). The
/// `anthropic_trace.jsonl` hook dumps the AnthropicRequest; the system
/// prompt MUST survive serialization as a top-level `system` field. This
/// is the entire reason the hook exists — history previously stored zero
/// system messages, so SFT data had no prompt to train against.
/// See memory: minicpm5-neomind-baseline.
#[test]
fn anthropic_request_carries_system_prompt_as_field_for_sft() {
    let runtime = CloudRuntime::new(CloudConfig::anthropic("sk-test").with_model("claude-test"))
        .expect("runtime builds");

    let input = LlmInput {
        messages: vec![
            Message::new(
                MessageRole::System,
                Content::text("You are NeoMind. Use the shell tool."),
            ),
            Message::new(MessageRole::User, Content::text("create a device")),
        ],
        params: GenerationParams::default(),
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };

    let (request, _url) = runtime.build_anthropic_request(&input, false);
    let json = serde_json::to_value(&request).expect("serialize");
    assert_eq!(
        json["system"].as_str().unwrap(),
        "You are NeoMind. Use the shell tool.",
        "Anthropic trace must carry the system prompt as a top-level field"
    );
}

fn spawn_mock_http_server(
    content_type: &'static str,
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
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            socket.read_exact(&mut byte).unwrap();
            headers.push(byte[0]);
            assert!(headers.len() < 8192);
        }
        let headers_str = String::from_utf8(headers).unwrap();
        let length = headers_str
            .lines()
            .find_map(|line| {
                let (key, value) = line.split_once(':')?;
                key.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        let mut bytes = vec![0; length];
        socket.read_exact(&mut bytes).unwrap();
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.len(),
            response
        )
        .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    });
    (address, server)
}

#[tokio::test]
async fn test_openai_stream_forwards_reasoning_content_and_filters_think_leak() {
    use futures::StreamExt;
    // 1) Reasoning deltas arrive in delta.reasoning_content and <think> tags in
    //    content (including a fake <tool_call> inside <think>) are filtered out.
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Step 1. \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"<think>Plan: <tool_call><function=fake></function></tool_call></think>\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Final answer.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let (addr, _server) = spawn_mock_http_server("text/event-stream", sse);
    let runtime = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let mut input = LlmInput::new("hello");
    input.params.thinking_enabled = Some(true);
    let chunks: Vec<_> = runtime
        .generate_stream(input)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(chunks.iter().all(|c| c.is_ok()));
    let thinking: String = chunks
        .iter()
        .filter(|c| c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    let content: String = chunks
        .iter()
        .filter(|c| !c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    assert!(thinking.contains("Step 1. "));
    assert!(thinking.contains("<function=fake>"));
    assert_eq!(content, "Final answer.");
    assert!(!content.contains("</think>"));
    assert!(!content.contains("<tool_call>"));

    // 2) Orphan </think> when thinking_enabled=false reclassifies opening run.
    let sse_leak = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Internal trace\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"</think>Clean reply.\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let (addr2, _server2) = spawn_mock_http_server("text/event-stream", sse_leak);
    let runtime2 = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr2}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let mut input2 = LlmInput::new("hello");
    input2.params.thinking_enabled = Some(false);
    let chunks2: Vec<_> = runtime2
        .generate_stream(input2)
        .await
        .unwrap()
        .collect()
        .await;
    let thinking2: String = chunks2
        .iter()
        .filter(|c| c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    let content2: String = chunks2
        .iter()
        .filter(|c| !c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    assert_eq!(thinking2, "Internal trace</think>");
    assert_eq!(content2, "Clean reply.");
}

#[tokio::test]
async fn test_openai_non_stream_filters_content_and_merges_reasoning() {
    let body = serde_json::json!({
        "choices": [{
            "message": {
                "content": "Leaked trace</think>Visible answer.",
                "reasoning_content": "Server reasoning. "
            },
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
    .to_string();
    let (addr, _server) = spawn_mock_http_server("application/json", body);
    let runtime = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let mut input = LlmInput::new("hello");
    input.params.thinking_enabled = Some(false);
    let out = runtime.generate(input).await.unwrap();
    assert_eq!(out.text, "Visible answer.");
    assert_eq!(
        out.thinking.as_deref(),
        Some("Server reasoning. Leaked trace</think>")
    );
}

#[test]
fn test_anthropic_request_thinking_budget_and_sampling_guards() {
    let runtime = CloudRuntime::new(CloudConfig::anthropic("sk-test").with_model("claude-test"))
        .expect("runtime builds");

    // 1) Thinking enabled with no explicit max_tokens: budget_tokens < max_tokens
    //    and temperature/top_p must be omitted.
    let input_on = LlmInput {
        messages: vec![Message::new(MessageRole::User, Content::text("hi"))],
        params: GenerationParams {
            thinking_enabled: Some(true),
            temperature: Some(0.6),
            top_p: Some(0.85),
            max_tokens: None,
            ..Default::default()
        },
        model: None,
        stream: false,
        tools: None,
        tool_choice: None,
    };
    let (req_on, _) = runtime.build_anthropic_request(&input_on, false);
    let json_on = serde_json::to_value(&req_on).unwrap();
    assert_eq!(json_on["thinking"]["type"], "enabled");
    let budget = json_on["thinking"]["budget_tokens"].as_u64().unwrap();
    let max_tok = json_on["max_tokens"].as_u64().unwrap();
    assert!(
        budget >= 1024 && budget < max_tok,
        "budget={budget}, max_tokens={max_tok}"
    );
    assert!(json_on.get("temperature").is_none());
    assert!(json_on.get("top_p").is_none());

    // 2) Custom reasoning_budget is clamped strictly below explicit max_tokens.
    let input_clamped = LlmInput {
        params: GenerationParams {
            thinking_enabled: Some(true),
            max_tokens: Some(2048),
            reasoning_budget: Some(50000),
            ..Default::default()
        },
        ..input_on.clone()
    };
    let (req_clamped, _) = runtime.build_anthropic_request(&input_clamped, false);
    let json_clamped = serde_json::to_value(&req_clamped).unwrap();
    assert_eq!(json_clamped["thinking"]["type"], "enabled");
    let budget_c = json_clamped["thinking"]["budget_tokens"].as_u64().unwrap();
    assert!((1024..2048).contains(&budget_c), "budget_c={budget_c}");

    // 3) Tiny max_tokens <= 1024 falls back to disabled instead of violating API constraint.
    let input_tiny = LlmInput {
        params: GenerationParams {
            thinking_enabled: Some(true),
            max_tokens: Some(512),
            temperature: Some(0.6),
            ..Default::default()
        },
        ..input_on.clone()
    };
    let (req_tiny, _) = runtime.build_anthropic_request(&input_tiny, false);
    let json_tiny = serde_json::to_value(&req_tiny).unwrap();
    assert_eq!(json_tiny["thinking"]["type"], "disabled");
    assert!((json_tiny["temperature"].as_f64().unwrap() - 0.6).abs() < 1e-6);

    // 4) Explicit thinking_enabled=false keeps temperature/top_p intact.
    let input_off = LlmInput {
        params: GenerationParams {
            thinking_enabled: Some(false),
            temperature: Some(0.6),
            top_p: Some(0.85),
            ..Default::default()
        },
        ..input_on
    };
    let (req_off, _) = runtime.build_anthropic_request(&input_off, false);
    let json_off = serde_json::to_value(&req_off).unwrap();
    assert_eq!(json_off["thinking"]["type"], "disabled");
    assert!((json_off["temperature"].as_f64().unwrap() - 0.6).abs() < 1e-6);
    assert!((json_off["top_p"].as_f64().unwrap() - 0.85).abs() < 1e-6);
}

#[tokio::test]
async fn test_anthropic_non_stream_extracts_thinking_and_filters_leak() {
    let body = serde_json::json!({
        "content": [
            {"type": "thinking", "thinking": "Step A. ", "signature": "sig"},
            {"type": "text", "text": "Leaked</think>Visible Anthropic answer."}
        ],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 8}
    })
    .to_string();
    let (addr, _server) = spawn_mock_http_server("application/json", body);
    let runtime = CloudRuntime::new(
        CloudConfig::anthropic("sk-test")
            .with_model("claude-test")
            .with_base_url_opt(Some(format!("http://{addr}/v1"))),
    )
    .unwrap();
    let mut input = LlmInput::new("hello");
    input.params.thinking_enabled = Some(false);
    let out = runtime.generate(input).await.unwrap();
    assert_eq!(out.text, "Visible Anthropic answer.");
    assert_eq!(out.thinking.as_deref(), Some("Step A. Leaked</think>"));
}

#[tokio::test]
async fn test_anthropic_stream_forwards_thinking_delta_and_filters_text_delta() {
    use futures::StreamExt;
    let sse = concat!(
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Deep thought.\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"<think>Hidden</think>Final text.\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    )
    .to_string();
    let (addr, _server) = spawn_mock_http_server("text/event-stream", sse);
    let runtime = CloudRuntime::new(
        CloudConfig::anthropic("sk-test")
            .with_model("claude-test")
            .with_base_url_opt(Some(format!("http://{addr}/v1"))),
    )
    .unwrap();
    let mut input = LlmInput::new("hello");
    input.params.thinking_enabled = Some(true);
    let chunks: Vec<_> = runtime
        .generate_stream(input)
        .await
        .unwrap()
        .collect()
        .await;
    assert!(chunks.iter().all(|c| c.is_ok()));
    let thinking: String = chunks
        .iter()
        .filter(|c| c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    let content: String = chunks
        .iter()
        .filter(|c| !c.as_ref().unwrap().1)
        .map(|c| c.as_ref().unwrap().0.as_str())
        .collect();
    assert_eq!(thinking, "Deep thought.Hidden</think>");
    assert_eq!(content, "Final text.");
}

#[tokio::test]
async fn length_finish_never_executes_partial_tool_call_and_drops_malformed_args() {
    use futures::StreamExt;

    // 1) finish_reason = "length" with accumulated tool call MUST NOT emit any tool call JSON
    //    (even at [DONE]), and MUST emit FINISH_LENGTH_MARKER.
    let sse_len = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"shell\",\"arguments\":\"{\\\"command\\\":\\\"date\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let (addr1, _srv1) = spawn_mock_http_server("text/event-stream", sse_len);
    let rt1 = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr1}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let chunks1: Vec<_> = rt1
        .generate_stream(LlmInput::new("hi"))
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
    assert!(
        body1.contains("__NEOMIND_FINISH:length__"),
        "expected length marker in {body1}"
    );

    // 2) Normal tool_calls finish with malformed non-empty args drops that call rather than `{}`.
    let sse_bad = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"function\":{\"name\":\"shell\",\"arguments\":\"{broken\"}}]}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let (addr2, _srv2) = spawn_mock_http_server("text/event-stream", sse_bad);
    let rt2 = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr2}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let chunks2: Vec<_> = rt2
        .generate_stream(LlmInput::new("hi"))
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

    // 3) Mid-body disconnect after streaming starts MUST NOT trigger a second HTTP request.
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr3 = listener.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = hits.clone();
    let _srv3 = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 2048];
            let _ = sock.read(&mut buf).await;
            let partial = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n41\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n\r\n";
            let _ = sock.write_all(partial.as_bytes()).await;
            let _ = sock.flush().await;
            drop(sock); // abrupt mid-body close
        }
    });
    let rt3 = CloudRuntime::new(
        CloudConfig::custom("sk-test", format!("http://{addr3}/v1")).with_model("spark-test"),
    )
    .unwrap();
    let chunks3: Vec<_> = rt3
        .generate_stream(LlmInput::new("hi"))
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "mid-body disconnect must not retry"
    );
    let visible3: String = chunks3
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .map(|(s, _)| s.as_str())
        .collect();
    assert!(visible3.contains("Hello "));
}

#[test]
fn openai_and_anthropic_serialize_tool_choice_matrix_when_capable() {
    use neomind_core::llm::backend::{ToolChoice, ToolDefinition};

    let tools = vec![ToolDefinition {
        name: "shell".into(),
        description: "run cmd".into(),
        parameters: serde_json::json!({"type": "object"}),
    }];

    // OpenAI native capable
    let oai_rt = CloudRuntime::new(CloudConfig::openai("sk-test").with_model("gpt-4o")).unwrap();
    let req_req = oai_rt.build_chat_request(
        LlmInput::new("hi")
            .with_tools(tools.clone())
            .with_tool_choice(ToolChoice::Required),
        false,
    );
    assert_eq!(req_req.tool_choice, Some(serde_json::json!("required")));

    let req_named = oai_rt.build_chat_request(
        LlmInput::new("hi")
            .with_tools(tools.clone())
            .with_tool_choice(ToolChoice::Named("shell".into())),
        false,
    );
    assert_eq!(
        req_named.tool_choice,
        Some(serde_json::json!({"type": "function", "function": {"name": "shell"}}))
    );

    let req_none = oai_rt.build_chat_request(
        LlmInput::new("hi")
            .with_tools(tools.clone())
            .with_tool_choice(ToolChoice::None),
        false,
    );
    assert_eq!(req_none.tool_choice, Some(serde_json::json!("none")));

    // Custom OpenAI without function_calling override -> omits tool_choice
    let custom_rt = CloudRuntime::new(
        CloudConfig::custom("sk-test", "http://127.0.0.1:9999/v1").with_model("custom-model"),
    )
    .unwrap();
    let req_custom = custom_rt.build_chat_request(
        LlmInput::new("hi")
            .with_tools(tools.clone())
            .with_tool_choice(ToolChoice::Required),
        false,
    );
    assert!(req_custom.tool_choice.is_none());

    // Anthropic native
    let ant_rt =
        CloudRuntime::new(CloudConfig::anthropic("sk-test").with_model("claude-sonnet")).unwrap();
    let (ant_req, _) = ant_rt.build_anthropic_request(
        &LlmInput::new("hi")
            .with_tools(tools.clone())
            .with_tool_choice(ToolChoice::Required),
        false,
    );
    assert_eq!(
        ant_req.tool_choice,
        Some(serde_json::json!({"type": "any"}))
    );

    let (ant_named, _) = ant_rt.build_anthropic_request(
        &LlmInput::new("hi")
            .with_tools(tools)
            .with_tool_choice(ToolChoice::Named("shell".into())),
        false,
    );
    assert_eq!(
        ant_named.tool_choice,
        Some(serde_json::json!({"type": "tool", "name": "shell"}))
    );

    // Anthropic: explicit reasoning_budget=0 disables thinking rather than falling back to 10240.
    let params = neomind_core::llm::backend::GenerationParams {
        thinking_enabled: Some(true),
        reasoning_budget: Some(0),
        ..Default::default()
    };
    let (ant_budget_zero, _) = ant_rt.build_anthropic_request(
        &LlmInput::new("summarize")
            .with_params(params)
            .with_tools(vec![ToolDefinition {
                name: "shell".into(),
                description: "shell".into(),
                parameters: serde_json::json!({"type": "object"}),
            }])
            .with_tool_choice(ToolChoice::None),
        false,
    );
    assert_eq!(
        ant_budget_zero.tool_choice,
        Some(serde_json::json!({"type": "none"}))
    );
    assert!(
        matches!(
            ant_budget_zero.thinking,
            Some(super::protocol::AnthropicThinking::Disabled)
        ),
        "reasoning_budget=0 on Anthropic must disable thinking: {:?}",
        ant_budget_zero.thinking
    );

    // Protocol-first DeepSeek (--type openai + api.deepseek.com): ToolChoice::None omits tools/tool_choice.
    let ds_via_oai = CloudRuntime::new(
        CloudConfig::openai("sk-test")
            .with_base_url_opt(Some("https://api.deepseek.com/v1".to_string()))
            .with_model("deepseek-reasoner"),
    )
    .unwrap();
    let ds_none = ds_via_oai.build_chat_request(
        LlmInput::new("summarize")
            .with_tools(vec![ToolDefinition {
                name: "shell".into(),
                description: "shell".into(),
                parameters: serde_json::json!({"type": "object"}),
            }])
            .with_tool_choice(ToolChoice::None),
        false,
    );
    assert!(ds_none.tools.is_none());
    assert!(ds_none.tool_choice.is_none());
}

#[tokio::test]
async fn openai_generate_stream_events_emits_structured_events_and_preserves_json_text() {
    use futures::StreamExt;
    use neomind_core::llm::backend::{FinishReason, LlmInput, LlmRuntime, StreamEvent};
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf);
        let sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"```json\\n{\\\"a\\\":1}\\n```\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":19,\"completion_tokens\":7,\"total_tokens\":26}}\n\n",
            "data: [DONE]\n\n"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{}",
            sse.len(),
            sse
        );
        let _ = socket.write_all(resp.as_bytes());
    });

    let cfg = CloudConfig::openai("test-key")
        .with_model("gpt-4o-mini")
        .with_base_url_opt(Some(format!("http://{}", addr)));
    let rt = CloudRuntime::new(cfg).unwrap();
    let events: Vec<_> = rt
        .generate_stream_events(LlmInput::new("json sample"))
        .await
        .unwrap()
        .collect()
        .await;

    let text: String = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::Text(t)) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    assert!(text.contains("{\"a\":1}"), "JSON text dropped: {text}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::ToolCall { .. })))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Usage {
            prompt_tokens: 19,
            ..
        })
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::Finish(FinishReason::Stop))))
    );
}

#[test]
fn cloud_runtime_max_context_length_precedence() {
    use neomind_core::llm::backend::LlmRuntime;

    // 1. Registry lookup beats broad provider default (Custom/Qwen/MiniMax)
    let qwen_rt = CloudRuntime::new(CloudConfig::qwen("sk-test").with_model("qwen3.5-plus"))
        .expect("qwen runtime builds");
    assert_eq!(qwen_rt.max_context_length(), 991_808);

    // 2. capabilities_override beats registry lookup & provider table
    let caps_rt = CloudRuntime::new(
        CloudConfig::custom("sk-test", "http://localhost:8080/v1").with_model("gpt-4o"),
    )
    .expect("custom runtime builds")
    .with_capabilities_override(true, false, true, 65_536);
    assert_eq!(caps_rt.max_context_length(), 65_536);

    // 3. Explicit CloudConfig.max_context wins over everything
    let cfg_rt = CloudRuntime::new(
        CloudConfig::openai("sk-test")
            .with_model("gpt-4o")
            .with_max_context(262_144),
    )
    .expect("config override runtime builds")
    .with_capabilities_override(true, false, true, 65_536);
    assert_eq!(cfg_rt.max_context_length(), 262_144);
    assert_eq!(cfg_rt.capabilities().max_context, Some(262_144));

    // 4. capabilities_override with max_context == 0 still resolves via registry
    let zero_caps_rt = CloudRuntime::new(CloudConfig::qwen("sk-test").with_model("qwen3.5-plus"))
        .expect("qwen zero-caps runtime builds")
        .with_capabilities_override(true, false, true, 0);
    assert_eq!(zero_caps_rt.max_context_length(), 991_808);
    assert_eq!(zero_caps_rt.capabilities().max_context, Some(991_808));
}

#[test]
fn build_anthropic_request_merges_consecutive_same_role_messages() {
    let rt =
        CloudRuntime::new(CloudConfig::anthropic("sk-test").with_model("claude-3-7-sonnet-latest"))
            .expect("anthropic runtime builds");
    let input = LlmInput {
        model: None,
        messages: vec![
            Message::user("先启动后台任务"),
            Message::assistant("已转入后台 t1，正在运行。"),
            Message::assistant("In a previous turn I called the shell tool and received: ok"),
            Message::new(
                MessageRole::Tool,
                Content::text("[Tool: shell returned]\n{\"exit_code\":0}"),
            ),
            Message::user("后台任务已完成，请汇总。"),
        ],
        tools: None,
        tool_choice: None,
        params: GenerationParams::default(),
        stream: false,
    };
    let (req, _) = rt.build_anthropic_request(&input, false);
    assert_eq!(
        req.messages.len(),
        3,
        "expected user, merged assistant, merged user"
    );
    assert_eq!(req.messages[0].role, "user");
    assert_eq!(req.messages[1].role, "assistant");
    let merged_assistant = req.messages[1].content.as_str().unwrap();
    assert!(merged_assistant.contains("已转入后台 t1"));
    assert!(merged_assistant.contains("In a previous turn I called"));
    assert_eq!(req.messages[2].role, "user");
    let merged_user = req.messages[2].content.as_str().unwrap();
    assert!(merged_user.contains("[Tool: shell returned]"));
    assert!(merged_user.contains("后台任务已完成"));
}

#[test]
fn build_anthropic_request_preserves_explicit_image_base64_mime_type() {
    let rt =
        CloudRuntime::new(CloudConfig::anthropic("sk-test").with_model("claude-3-7-sonnet-latest"))
            .expect("anthropic runtime builds");
    let input = LlmInput {
        model: None,
        messages: vec![Message::from_parts(
            MessageRole::User,
            vec![
                ContentPart::text("Compare both frames"),
                ContentPart::image_base64("ZmFrZS13ZWJw", "image/webp"),
                ContentPart::image_base64("data:image/jpeg;base64,ZmFrZS1qcGVn", "image/jpeg"),
            ],
        )],
        tools: None,
        tool_choice: None,
        params: GenerationParams::default(),
        stream: false,
    };
    let (req, _) = rt.build_anthropic_request(&input, false);
    let parts = req.messages[0].content.as_array().expect("parts array");
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[1]["source"]["media_type"], "image/webp");
    assert_eq!(parts[1]["source"]["data"], "ZmFrZS13ZWJw");
    assert_eq!(parts[2]["source"]["media_type"], "image/jpeg");
    assert_eq!(parts[2]["source"]["data"], "ZmFrZS1qcGVn");
}

#[test]
fn openai_defaults_and_max_completion_tokens_routing() {
    // 1) OpenAI default model is gpt-6-luna and api.openai.com emits
    //    max_completion_tokens (not max_tokens), including for legacy models.
    assert_eq!(CloudProvider::OpenAI.default_model(), "gpt-6-luna");
    let openai_default = CloudRuntime::new(CloudConfig::openai("sk-test")).expect("runtime builds");
    assert_eq!(openai_default.model, "gpt-6-luna");
    let req_default = openai_default.build_chat_request(LlmInput::new("hi"), false);
    let json_default = serde_json::to_value(&req_default).expect("serialize");
    assert_eq!(json_default["max_completion_tokens"], 32768);
    assert!(json_default.get("max_tokens").is_none());

    let openai_legacy =
        CloudRuntime::new(CloudConfig::openai("sk-test").with_model("gpt-4.1-mini"))
            .expect("runtime builds");
    let req_legacy = openai_legacy.build_chat_request(LlmInput::new("hi"), false);
    let json_legacy = serde_json::to_value(&req_legacy).expect("serialize");
    assert_eq!(json_legacy["max_completion_tokens"], 32768);
    assert!(json_legacy.get("max_tokens").is_none());

    // 2) Non-OpenAI hosts reached via CloudConfig::openai keep max_tokens.
    for (host, model) in [
        ("https://open.bigmodel.cn/api/paas/v4", "glm-5"),
        (
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            "qwen-plus",
        ),
        ("https://api.deepseek.com/v1", "deepseek-chat"),
        ("http://gpu-host:8000/v1", "my-model"),
        ("http://gpu-host:8000/v1", "gpt-oss-20b"),
    ] {
        let rt = CloudRuntime::new(
            CloudConfig::openai("sk-test")
                .with_base_url_opt(Some(host.into()))
                .with_model(model),
        )
        .expect("runtime builds");
        let req = rt.build_chat_request(LlmInput::new("hi"), false);
        let json = serde_json::to_value(&req).expect("serialize");
        assert_eq!(
            json["max_tokens"], 32768,
            "host={host} model={model} must emit max_tokens"
        );
        assert!(
            json.get("max_completion_tokens").is_none(),
            "host={host} model={model} must NOT emit max_completion_tokens"
        );
    }

    // 3) Proxied OpenAI new-gen models emit max_completion_tokens.
    for model in ["gpt-6-luna", "gpt-5.4-mini", "openai/o3-mini"] {
        let rt = CloudRuntime::new(
            CloudConfig::custom("sk-test", "https://proxy.internal/v1").with_model(model),
        )
        .expect("runtime builds");
        let req = rt.build_chat_request(LlmInput::new("hi"), false);
        let json = serde_json::to_value(&req).expect("serialize");
        assert_eq!(
            json["max_completion_tokens"], 32768,
            "proxied model={model} must emit max_completion_tokens"
        );
        assert!(
            json.get("max_tokens").is_none(),
            "proxied model={model} must NOT emit max_tokens"
        );
    }

    // 4) Anthropic defaults to claude-sonnet-5-5 and still emits max_tokens.
    assert_eq!(
        CloudProvider::Anthropic.default_model(),
        "claude-sonnet-5-5"
    );
    let anthropic_rt =
        CloudRuntime::new(CloudConfig::anthropic("sk-test")).expect("anthropic runtime builds");
    assert_eq!(anthropic_rt.model, "claude-sonnet-5-5");
    let (anthropic_req, _) = anthropic_rt.build_anthropic_request(&LlmInput::new("hi"), false);
    let anthropic_json = serde_json::to_value(&anthropic_req).expect("serialize");
    assert!(anthropic_json["max_tokens"].as_u64().unwrap() > 0);
    assert!(anthropic_json.get("max_completion_tokens").is_none());
}

#[test]
fn test_openai_response_format_json_mode_and_schema() {
    use neomind_core::llm::backend::GenerationParams;

    let schema = serde_json::json!({
        "type": "object",
        "properties": { "has_cat": { "type": "boolean" } },
        "required": ["has_cat"],
        "additionalProperties": false
    });

    // OpenAI emits strict json_schema
    let oai_rt = CloudRuntime::new(CloudConfig::openai("sk-test")).unwrap();
    let req_schema = oai_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_mode: Some(true),
            json_schema: Some(schema.clone()),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_schema.response_format,
        Some(serde_json::json!({
            "type": "json_schema",
            "json_schema": {
                "name": "response",
                "strict": true,
                "schema": schema
            }
        }))
    );

    // json_mode without schema emits json_object
    let req_obj = oai_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_mode: Some(true),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_obj.response_format,
        Some(serde_json::json!({ "type": "json_object" }))
    );

    // DeepSeek and GLM fall back from json_schema to json_object
    let ds_rt = CloudRuntime::new(CloudConfig::deepseek("sk-test")).unwrap();
    let req_ds = ds_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_schema: Some(schema.clone()),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_ds.response_format,
        Some(serde_json::json!({ "type": "json_object" }))
    );

    let glm_rt = CloudRuntime::new(CloudConfig::glm("sk-test")).unwrap();
    let req_glm = glm_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_schema: Some(schema.clone()),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_glm.response_format,
        Some(serde_json::json!({ "type": "json_object" }))
    );

    // Non-strict schema (missing additionalProperties: false / optional field) emits strict: false
    let non_strict_no_ap = serde_json::json!({
        "type": "object",
        "properties": { "a": { "type": "string" } },
        "required": ["a"]
    });
    let req_non_strict_1 = oai_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_schema: Some(non_strict_no_ap),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_non_strict_1.response_format.as_ref().unwrap()["json_schema"]["strict"],
        false
    );

    let non_strict_opt_prop = serde_json::json!({
        "type": "object",
        "properties": {
            "a": { "type": "string" },
            "b": { "type": "number" }
        },
        "required": ["a"],
        "additionalProperties": false
    });
    let req_non_strict_2 = oai_rt.build_chat_request(
        LlmInput::new("inspect").with_params(GenerationParams {
            json_schema: Some(non_strict_opt_prop),
            ..Default::default()
        }),
        false,
    );
    assert_eq!(
        req_non_strict_2.response_format.as_ref().unwrap()["json_schema"]["strict"],
        false
    );

    // Tools suppress response_format
    let req_tools = oai_rt.build_chat_request(
        LlmInput::new("inspect")
            .with_params(GenerationParams {
                json_mode: Some(true),
                json_schema: Some(schema),
                ..Default::default()
            })
            .with_tools(vec![neomind_core::llm::backend::ToolDefinition {
                name: "shell".into(),
                description: "run".into(),
                parameters: serde_json::json!({"type": "object"}),
            }]),
        false,
    );
    assert!(req_tools.response_format.is_none());
}

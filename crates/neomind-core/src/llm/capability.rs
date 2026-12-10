//! Model capability detection module.
//!
//! Name-based capability detection backed by the LiteLLM registry (vision,
//! reasoning, max_context, function_calling) plus conservative name heuristics
//! for local/Ollama models absent from the registry. The old hand-curated
//! manual table (`models.rs`) and `CapabilityDetector` have been removed —
//! the registry is the single authoritative source for the fields it covers;
//! audio and the tools fallback use name heuristics (no curated data source
//! exists for those).

use crate::llm::registry;

/// Detect vision/multimodal capability from model name.
///
/// 3-tier layered detection:
///
/// **Tier 1 — LiteLLM registry (authoritative for cloud/commercial models):**
/// Looks up the embedded `model_registry.json` (`supports_vision`). Returns
/// immediately if found — this data is curated and refreshed with each release.
///
/// **Tier 2 — Conservative heuristic (for local/Ollama models only):**
/// Only matches *unambiguous* vision-name patterns via `heuristic_vision_match`.
/// Family-name matches (`qwen3`, `gemma3`, `mistral3`) are deliberately **NOT**
/// used — most are text-only, with only specific `-vl`/`-vision` variants
/// supporting multimodal input.
///
/// **Tier 3 — Default `false`:** unknown models are assumed text-only. False
/// negative is recoverable (user override, or runtime API: Ollama `/api/show`,
/// llama.cpp `/props`); false positive causes silent image drops or
/// hallucinated image analysis.
pub fn detect_vision_capability(model: &str) -> bool {
    if let Some(v) = registry::lookup_vision(model) {
        return v;
    }
    registry::heuristic_vision_match(model)
}

/// Detect whether a model supports extended thinking/reasoning (Qwen3,
/// DeepSeek-R1, GPT-OSS, o1/o3, QwQ, GLM-Z1).
///
/// Single source of truth for "thinking model" decisions across the codebase.
/// Historically four sites implemented this independently with divergent
/// rules (`qwen3-vl` was thinking on one path and not another; `qwen2.5`
/// was wrongly flagged; `qwq`/`glm-z1`/`gpt-oss` were missed). All callers
/// should use this function.
///
/// Note: modern multimodal models (qwen3-vl, gemini-flash-thinking, etc.)
/// support both vision and thinking, so `-vl` is NOT excluded here.
pub fn detect_thinking(model: &str) -> bool {
    // Authoritative source first: the LiteLLM registry's `supports_reasoning`
    // field (620+ models marked true, incl. qwen3.5-plus / gpt-5 / deepseek-v4).
    // A definitive Some(false) wins over the name heuristic below — the
    // registry is curated and knows a model is non-reasoning even when its
    // name looks reasoning-ish. None (not in registry) falls through.
    if let Some(reg) = registry::lookup_reasoning(model) {
        return reg;
    }

    let name_lower = model.to_lowercase();

    // Qwen3 family (qwen3, qwen3:2b, qwen3-vl, qwen3.5-plus, …)
    if name_lower.starts_with("qwen3") || name_lower.contains("qwen3-") {
        return true;
    }
    // GPT-OSS (OpenAI's reasoning model)
    if name_lower.contains("gpt-oss") {
        return true;
    }
    // DeepSeek reasoning models (deepseek-r1, deepseek-r1-distill-*, deepseek v3.1)
    if name_lower.contains("deepseek-r1")
        || name_lower.contains("deepseek-r")
        || name_lower.contains("deepseek v3.1")
        || name_lower.contains("deepseek-v3.1")
    {
        return true;
    }
    // MiniCPM4/5 and LFM2.5: the curated builtin manifests ship
    // `default_thinking: true` for these and live builtin deployments
    // stream reasoning_content from them — the name heuristic just didn't
    // know the families, so every /props probe disagreed with the stored
    // catalog entry (permanent "verify the model catalog entry" WARN).
    if name_lower.contains("minicpm4") || name_lower.contains("minicpm5") {
        return true;
    }
    if name_lower.contains("lfm2.5") || name_lower.contains("lfm25") {
        return true;
    }
    // SparkX (builtin catalog uses `Spark-X...` and `sparkx...` with default_thinking=true).
    if name_lower.contains("sparkx") || name_lower.contains("spark-x") {
        return true;
    }
    // LFM3 (LiquidAI, 2026-10): thinks in a leading <think> block before
    // answering (card: "the model first produces a <think>...</think>
    // reasoning block, then responds"). Covers lfm3 and lfm3-vl.
    if name_lower.contains("lfm3") {
        return true;
    }
    // Reasoning families
    if name_lower.contains("qwq")
        || name_lower.contains("glm-z1")
        || name_lower.contains("thinking")
        || name_lower.contains("reasoning")
    {
        return true;
    }
    // o1 / o3 family (use word-ish matching to avoid hitting "o10", "ro1", etc.)
    if name_lower.contains("o1-preview")
        || name_lower.contains("o1-mini")
        || name_lower.contains("o1-pro")
        || name_lower.contains("o3-mini")
        || name_lower.contains("o3-pro")
    {
        return true;
    }
    false
}

/// Detect tool/function-calling capability from model name.
///
/// Registry-first: the LiteLLM `supports_function_calling` field is
/// authoritative when present (community-curated, covers cloud models). For
/// models absent from the registry (local/Ollama, regional), fall back to a
/// conservative name heuristic that assumes tool support except for very
/// small models whose names flag them as sub-1B / tiny.
pub fn detect_tools_capability(model: &str) -> bool {
    if let Some(v) = registry::lookup_function_calling(model) {
        return v;
    }
    let n = model.to_lowercase();
    !n.contains("270m")
        && !n.contains("1b")
        && !n.contains("tiny")
        && !n.contains("micro")
        && !n.contains("nano")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_detect_vision() {
        // 支持视觉的模型
        assert!(detect_vision_capability("gpt-4o"));
        assert!(detect_vision_capability("gpt-4o-mini"));
        assert!(detect_vision_capability("gpt-4-turbo"));
        assert!(detect_vision_capability("qwen-vl-max"));
        assert!(detect_vision_capability("qwen2.5-vl-7b-instruct"));
        assert!(detect_vision_capability("qwen3-vl-plus"));
        assert!(detect_vision_capability("claude-3-5-sonnet"));
        assert!(detect_vision_capability("claude-opus-4"));
        assert!(detect_vision_capability("gemini-2.0-flash"));
        assert!(detect_vision_capability("minimax-vl-01"));
        assert!(detect_vision_capability("glm-4v-plus"));
        assert!(detect_vision_capability("grok-2-vision"));

        // 不支持视觉的模型
        assert!(!detect_vision_capability("gpt-3.5-turbo"));
        assert!(!detect_vision_capability("gpt-4")); // 不带 turbo/vision 的基础版
        assert!(!detect_vision_capability("o1-preview"));
        assert!(!detect_vision_capability("o3-mini"));
        assert!(!detect_vision_capability("qwen-turbo"));
        assert!(!detect_vision_capability("qwen-coder-plus"));
        assert!(!detect_vision_capability("deepseek-chat"));
        assert!(!detect_vision_capability("deepseek-r1"));
        assert!(!detect_vision_capability("glm-4-plus"));
        assert!(!detect_vision_capability("grok-3"));
    }

    #[test]
    fn test_detect_thinking() {
        // Thinking models
        assert!(detect_thinking("qwen3:32b"));
        assert!(detect_thinking("qwen3-vl:2b"), "multimodal + thinking");
        assert!(detect_thinking("qwen3.5-plus"));
        assert!(detect_thinking("deepseek-r1"));
        assert!(detect_thinking("deepseek-r1-distill-llama-8b"));
        assert!(detect_thinking("gpt-oss-20b"));
        assert!(detect_thinking("qwq-32b-preview"));
        assert!(detect_thinking("glm-z1"));
        assert!(detect_thinking("o1-preview"));
        assert!(detect_thinking("o3-mini"));
        // Builtin GGUF families whose curated manifests ship thinking on
        // (live deployments stream reasoning_content from both).
        assert!(detect_thinking("minicpm5-2b"));
        assert!(detect_thinking("minicpm4-8b"));
        assert!(detect_thinking("lfm2.5-2.6b:latest"));
        assert!(detect_thinking("lfm25-2.6b"));
        assert!(detect_thinking("sparkx2.6-1.7b"));
        assert!(detect_thinking("Spark-X2.6-1.7B"));
        // LFM3 (and lfm3-vl): reasoning-first generation.
        assert!(detect_thinking("lfm3-1.7b"));
        assert!(detect_thinking("lfm3-vl-2b"));
        // Older MiniCPM / LFM2 (pre-thinking generations) stay non-thinking.
        assert!(!detect_thinking("minicpm3-4b"));
        assert!(!detect_thinking("lfm2-1.2b"));

        // Non-thinking models
        assert!(
            !detect_thinking("qwen2.5:0.5b"),
            "qwen2.5 is not a thinking model"
        );
        assert!(!detect_thinking("qwen2:7b"));
        assert!(!detect_thinking("llama3.1:8b"));
        assert!(!detect_thinking("gemma3:4b"));
        assert!(!detect_thinking("gpt-4o"));
        assert!(!detect_thinking("mistral"));
    }

    #[test]
    fn test_detect_thinking_uses_registry() {
        // The registry is the authoritative source. qwen3.5-plus is marked
        // supports_reasoning=true there, so detect_thinking must agree even
        // though it also matches the name heuristic.
        assert!(detect_thinking("dashscope/qwen3.5-plus"));
        assert!(
            detect_thinking("qwen3.5-plus"),
            "bare alias falls back to name heuristic"
        );

        // gpt-4o has no supports_reasoning field → falls through to the name
        // heuristic, which correctly says non-thinking.
        assert!(!detect_thinking("gpt-4o"));
    }

    #[test]
    fn test_lookup_reasoning() {
        use crate::llm::registry::lookup_reasoning;
        // Provider-prefixed key resolves; a model without the field returns
        // None (unknown), and an unknown model returns None too.
        assert_eq!(lookup_reasoning("dashscope/qwen3.5-plus"), Some(true));
        // gpt-4o has no supports_reasoning field in the current registry → None.
        assert_eq!(lookup_reasoning("gpt-4o"), None);
        assert_eq!(lookup_reasoning("definitely-not-a-real-model-xyz"), None);
    }

    #[test]
    fn test_lookup_function_calling() {
        use crate::llm::registry::lookup_function_calling;
        // Unknown model returns None (caller falls back to name heuristic).
        assert_eq!(
            lookup_function_calling("definitely-not-a-real-model-xyz"),
            None
        );
    }

    #[test]
    fn test_detect_tools_capability() {
        // Registry-marked tool-capable cloud models.
        assert!(detect_tools_capability("gpt-4o"));
        assert!(detect_tools_capability("claude-3-5-sonnet"));

        // Name fallback: very small models whose names contain explicit
        // size hints (270m / tiny / nano / 1b / micro) are excluded.
        assert!(!detect_tools_capability("gemma3:270m"));
        assert!(!detect_tools_capability("tinyllama"));
        assert!(!detect_tools_capability("nano-3b"));

        // Name fallback: normal-sized unknown models assumed tool-capable.
        assert!(detect_tools_capability("custom-model-7b"));
    }
}

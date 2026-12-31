//! Prompt generation utilities for the NeoMind AI Agent.
//!
//! ## Architecture
//!
//! Three-layer documentation:
//! 1. System prompt (~2,000 tokens) — core decision rules, always loaded
//! 2. CLI `--help` — command details, loaded on demand by LLM running `neomind <cmd> --help`
//! 3. Skill tool — complex workflows and error troubleshooting, loaded on demand

/// Placeholder for current UTC time in prompts.
pub const CURRENT_TIME_PLACEHOLDER: &str = "{{CURRENT_TIME}}";

/// Placeholder for current local time in prompts.
pub const LOCAL_TIME_PLACEHOLDER: &str = "{{LOCAL_TIME}}";

/// Placeholder for system timezone in prompts.
pub const TIMEZONE_PLACEHOLDER: &str = "{{TIMEZONE}}";

/// Single-file system prompt template. Conditional sections (Vision, Thinking)
/// are wrapped in HTML-comment sentinels, stripped at build time based on flags.
/// The slim template is the single canonical prompt — the legacy full template
/// was removed (eval-validated: no regression, ~45% fewer tokens).
const SYSTEM_PROMPT_TEMPLATE: &str = include_str!("system_prompt_slim.md");

const VISION_BEGIN: &str = "<!-- BEGIN_VISION -->";
const VISION_END: &str = "<!-- END_VISION -->";
const NATIVE_VISION_BEGIN: &str = "<!-- BEGIN_NATIVE_VISION -->";
const NATIVE_VISION_END: &str = "<!-- END_NATIVE_VISION -->";
const COMPANION_VISION_BEGIN: &str = "<!-- BEGIN_COMPANION_VISION -->";
const COMPANION_VISION_END: &str = "<!-- END_COMPANION_VISION -->";
const SYSONE_VISION_ONLY_BEGIN: &str = "<!-- BEGIN_SYSONE_VISION_ONLY -->";
const SYSONE_VISION_ONLY_END: &str = "<!-- END_SYSONE_VISION_ONLY -->";
const FULL_VLM_BEGIN: &str = "<!-- BEGIN_FULL_VLM -->";
const FULL_VLM_END: &str = "<!-- END_FULL_VLM -->";
const THINKING_BEGIN: &str = "<!-- BEGIN_THINKING -->";
const THINKING_END: &str = "<!-- END_THINKING -->";

/// Enhanced prompt builder.
#[derive(Debug, Clone)]
pub struct PromptBuilder {
    /// Whether to include thinking mode instructions
    include_thinking: bool,
    /// Whether any vision capability (native or companion VLM) is available
    supports_vision: bool,
    /// Whether the active primary model itself accepts inline image pixels
    native_vision: bool,
    /// Whether only a System One visual decision companion (no full VLM) is available
    sysone_vision_only: bool,
}

impl PromptBuilder {
    /// Create a new prompt builder.
    /// The prompt instructs the LLM to respond in the same language as the user's input.
    pub fn new() -> Self {
        Self {
            include_thinking: true,
            supports_vision: false,
            native_vision: false,
            sysone_vision_only: false,
        }
    }

    /// Enable or disable thinking mode instructions.
    pub fn with_thinking(mut self, include: bool) -> Self {
        self.include_thinking = include;
        self
    }

    /// Enable or disable vision/multimodal capability.
    /// When enabled, adds instructions for processing images.
    pub fn with_vision(mut self, supports_vision: bool) -> Self {
        self.supports_vision = supports_vision;
        self
    }

    /// Indicate whether the active primary model itself supports inline image pixels
    /// (as opposed to a text-only primary backed by a companion VLM).
    pub fn with_native_vision(mut self, native_vision: bool) -> Self {
        self.native_vision = native_vision;
        self
    }

    /// Indicate that vision is provided exclusively by a System One decision
    /// companion (`locate` / structured `questions` only, no open-ended VLM).
    pub fn with_sysone_vision_only(mut self, sysone_vision_only: bool) -> Self {
        self.sysone_vision_only = sysone_vision_only;
        self
    }

    /// Build the enhanced system prompt.
    pub fn build_system_prompt(&self) -> String {
        let template = SYSTEM_PROMPT_TEMPLATE;
        let mut prompt = template.to_string();
        if self.supports_vision {
            // Keep content, strip only the sentinel markers.
            prompt = strip_sentinels(&prompt, VISION_BEGIN, VISION_END);
            if self.sysone_vision_only && !self.native_vision {
                prompt = strip_line_block(&prompt, NATIVE_VISION_BEGIN, NATIVE_VISION_END);
                prompt = strip_line_block(&prompt, COMPANION_VISION_BEGIN, COMPANION_VISION_END);
                prompt = strip_line_block(&prompt, FULL_VLM_BEGIN, FULL_VLM_END);
                prompt = strip_inline_sentinels(
                    &prompt,
                    SYSONE_VISION_ONLY_BEGIN,
                    SYSONE_VISION_ONLY_END,
                );
            } else if self.native_vision {
                prompt = strip_inline_sentinels(&prompt, NATIVE_VISION_BEGIN, NATIVE_VISION_END);
                prompt = strip_line_block(&prompt, COMPANION_VISION_BEGIN, COMPANION_VISION_END);
                prompt = strip_line_block(
                    &prompt,
                    SYSONE_VISION_ONLY_BEGIN,
                    SYSONE_VISION_ONLY_END,
                );
                prompt = strip_inline_sentinels(&prompt, FULL_VLM_BEGIN, FULL_VLM_END);
            } else {
                prompt = strip_line_block(&prompt, NATIVE_VISION_BEGIN, NATIVE_VISION_END);
                prompt =
                    strip_inline_sentinels(&prompt, COMPANION_VISION_BEGIN, COMPANION_VISION_END);
                prompt = strip_line_block(
                    &prompt,
                    SYSONE_VISION_ONLY_BEGIN,
                    SYSONE_VISION_ONLY_END,
                );
                prompt = strip_inline_sentinels(&prompt, FULL_VLM_BEGIN, FULL_VLM_END);
            }
        } else {
            prompt = strip_block(&prompt, VISION_BEGIN, VISION_END);
        }
        if self.include_thinking {
            prompt = strip_sentinels(&prompt, THINKING_BEGIN, THINKING_END);
        } else {
            prompt = strip_block(&prompt, THINKING_BEGIN, THINKING_END);
        }
        // Host facts (OS/kernel/arch/CPU/RAM/LAN IP) — cached summary line
        // from neomind-core; answers "what are you running on" without a
        // tool round-trip (2026-10-15: the model had NO environment source
        // and answered 我不确定 to "你不是运行在ubuntu上吗").
        prompt = prompt.replace("{{HOST_FACTS}}", &neomind_core::host::host_summary());
        prompt
    }
}

impl Default for PromptBuilder {
    fn default() -> Self {
        Self::new()
    }
}

/// Remove a conditional block (markers + content) from the prompt.
/// Also consumes one adjacent newline on each side to avoid blank-line accumulation.
fn strip_block(s: &str, begin: &str, end: &str) -> String {
    match (s.find(begin), s.find(end)) {
        (Some(b), Some(e)) if e >= b => {
            let mut start = b;
            // Consume one preceding newline so we don't leave a dangling blank line.
            if start > 0 && s.as_bytes()[start - 1] == b'\n' {
                start -= 1;
            }
            let mut finish = e + end.len();
            // Consume one trailing newline after the end marker.
            if finish < s.len() && s.as_bytes()[finish] == b'\n' {
                finish += 1;
            }
            let mut out = String::with_capacity(s.len());
            out.push_str(&s[..start]);
            out.push_str(&s[finish..]);
            out
        }
        _ => s.to_string(),
    }
}

/// Strip a single-line conditional block without eating the preceding newline
/// so adjacent single-newline lines (e.g. `## Vision\n...`) stay separated.
fn strip_line_block(s: &str, begin: &str, end: &str) -> String {
    match (s.find(begin), s.find(end)) {
        (Some(b), Some(e)) if e >= b => {
            let mut finish = e + end.len();
            if finish < s.len() && s.as_bytes()[finish] == b'\n' {
                finish += 1;
            }
            let mut out = String::with_capacity(s.len());
            out.push_str(&s[..b]);
            out.push_str(&s[finish..]);
            out
        }
        _ => s.to_string(),
    }
}

/// Strip only the sentinel marker lines, keeping the enclosed content.
fn strip_sentinels(s: &str, begin: &str, end: &str) -> String {
    s.replace(&format!("{}\n", begin), "")
        .replace(&format!("\n{}", end), "")
}

/// Strip inline sentinel markers that sit on the same line as their content.
fn strip_inline_sentinels(s: &str, begin: &str, end: &str) -> String {
    s.replace(begin, "").replace(end, "")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prompt_builder_default() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        assert!(prompt.contains("NeoMind"));
        assert!(prompt.contains("IoT"));
        assert!(prompt.contains("Task and execution"));
        assert!(!prompt.contains("Visual Understanding"));
    }

    #[test]
    fn test_prompt_without_examples() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        assert!(prompt.contains("Task and execution"));
        assert!(!prompt.contains("Example Dialogs"));
    }

    #[test]
    fn test_prompt_without_thinking() {
        let builder = PromptBuilder::new().with_thinking(false);
        let prompt = builder.build_system_prompt();
        assert!(prompt.contains("Task and execution"));
        assert!(!prompt.contains("Thinking Mode"));
    }

    #[test]
    fn test_language_policy_in_prompt() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        assert!(prompt.contains("Identity and language"));
        let prompt_lower = prompt.to_lowercase();
        assert!(prompt_lower.contains("same language"));
    }

    #[test]
    fn test_no_cli_reference_table() {
        // Keep syntax discovery without embedding the CLI reference table.
        let prompt = PromptBuilder::new().build_system_prompt();
        assert!(!prompt.contains("CLI Command Reference"));
        assert!(
            prompt.contains("--help"),
            "unfamiliar syntax has an on-demand discovery path"
        );
    }

    #[test]
    fn test_no_example_responses() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        assert!(!prompt.contains("Example Dialogs"));
    }

    #[test]
    fn test_no_vision_when_disabled() {
        let builder = PromptBuilder::new().with_vision(false);
        let prompt = builder.build_system_prompt();
        assert!(!prompt.contains("Vision"));
    }

    #[test]
    fn test_vision_when_enabled() {
        let companion_only = PromptBuilder::new().with_vision(true).build_system_prompt();
        assert!(companion_only.contains("## Vision\nYou can inspect and analyze images"));
        assert!(
            !companion_only.contains("You have native vision"),
            "text-only primary with companion VLM must not claim native vision"
        );
        assert!(!companion_only.contains("<!-- BEGIN_"));
        assert!(companion_only.contains(".\nFor device/camera images"));

        let native = PromptBuilder::new()
            .with_vision(true)
            .with_native_vision(true)
            .build_system_prompt();
        assert!(native.contains("## Vision\nYou have native vision"));
        assert!(native.contains("WITHOUT calling `vision(prompt=...)`"));
        assert!(native.contains("not inline in this turn.\nFor device/camera images"));
        assert!(!native.contains("<!-- BEGIN_"));

        let sysone_only = PromptBuilder::new()
            .with_vision(true)
            .with_sysone_vision_only(true)
            .build_system_prompt();
        assert!(sysone_only.contains("System One visual decision companion is active"));
        assert!(sysone_only.contains("Do NOT call open `vision(prompt=...)`"));
        assert!(!sysone_only.contains("Use open `prompt` for free description/OCR"));
        assert!(!sysone_only.contains("You have native vision"));
        assert!(!sysone_only.contains("<!-- BEGIN_"));
    }

    #[test]
    fn test_key_rules_preserved() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        // Tier 1 rules must remain
        assert!(prompt.contains("Do not invent resources"));
        assert!(prompt.contains("gather missing facts"));
        assert!(prompt.contains("Parallelize independent reads"));
        assert!(prompt.contains("Platform data comes from the CLI"));
    }

    /// NM-249: do not treat every `accepted` as pending; distinguish async agent
    /// poll-by-ref from device adapter_accepted (report dispatched; verify only on ask).
    #[test]
    fn nm249_accepted_copy_distinguishes_agent_vs_device() {
        let prompt = PromptBuilder::new().build_system_prompt();
        assert!(prompt.contains("adapter_accepted"));
        assert!(prompt.contains("report as dispatched"));
        assert!(prompt.contains("device acknowledgment none"));
        assert!(prompt.contains("physical effect unverified"));
        assert!(prompt.contains("Check device feedback only if the user asked"));
        assert!(!prompt.contains("dispatched to the broker"));
        assert!(prompt.contains("poll by the returned execution reference"));
        assert!(!prompt.contains("Executing/accepted means still pending"));
        assert!(!prompt.contains("weather-forecast-v2_get_weather"));
        // NM-252: capability discovery is task-search first, then schema by id.
        assert!(prompt.contains("extension commands --search"));
        assert!(prompt.contains("extension commands <id>"));
    }

    #[test]
    fn test_conditional_blocks_stripped_when_disabled() {
        let with_all = PromptBuilder::new()
            .with_vision(true)
            .with_thinking(true)
            .build_system_prompt();
        let no_vision = PromptBuilder::new()
            .with_vision(false)
            .build_system_prompt();
        let no_thinking = PromptBuilder::new()
            .with_thinking(false)
            .build_system_prompt();

        assert!(with_all.contains("## Vision"));
        assert!(!no_vision.contains("## Vision"));
        assert!(!no_vision.contains("BEGIN_VISION"));

        assert!(with_all.contains("## Thinking Mode"));
        assert!(!no_thinking.contains("## Thinking Mode"));
        assert!(!no_thinking.contains("BEGIN_THINKING"));

        // Default builder has vision disabled, thinking enabled.
        let default_prompt = PromptBuilder::new().build_system_prompt();
        assert!(!default_prompt.contains("## Vision"));
        assert!(default_prompt.contains("## Thinking Mode"));
    }

    #[test]
    fn test_default_prompt_preserves_rules() {
        // The canonical prompt must keep every hard constraint.
        let prompt = PromptBuilder::new().build_system_prompt();
        assert!(prompt.contains("Identity and language"));
        assert!(prompt.contains("Do not invent resources"));
        assert!(prompt.contains("Parallelize independent reads"));
        assert!(prompt.contains("Live checks and actual operations require evidence"));
        // Base template must stay static (KV-cache friendly); `## Current time`
        // is appended at the tail after assembly in `LlmInterface`.
        assert!(!prompt.contains("{{CURRENT_TIME}}"));
        assert!(!prompt.contains("## Current time"));
        assert!(prompt.contains("## Environment"));
        assert!(prompt.contains("load device-onboarding")); // guided onboarding
    }

    #[test]
    fn test_image_delivery_and_exact_edit_rules_in_prompt() {
        // Regression guards for the watermark-session failure modes:
        // the model replied with `ls` output instead of showing the image,
        // and added unrequested annotations instead of the named text.
        let prompt = PromptBuilder::new().build_system_prompt();
        assert!(
            prompt.contains("Show images you produce"),
            "must instruct embedding tool-produced images via ![...](url)"
        );
        assert!(
            prompt.contains("![short description](url)"),
            "must show the exact markdown image syntax"
        );
        assert!(
            prompt.contains("Edits are exact"),
            "must instruct applying exactly the requested edit"
        );
    }

    #[test]
    fn test_language_policy_covers_reports() {
        // The model answered a Chinese question with an English technical
        // report — the policy must explicitly cover non-conversational replies.
        let prompt = PromptBuilder::new().build_system_prompt();
        assert!(prompt.contains("tool-result summaries included"));
    }
}

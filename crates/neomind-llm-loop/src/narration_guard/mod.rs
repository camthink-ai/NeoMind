//! Narration-without-action guard, the "plan only, don't execute" check and
//! the one-shot narration nudge prompt.
//!
//! Moved verbatim from `neomind-agent/src/agent/context.rs` (M0 extraction);
//! that path re-exports from here.

mod policy;
mod promise;
mod repetition;

#[cfg(test)]
use promise::NARRATION_MAX_CHARS;
#[cfg(test)]
mod tests;

pub use policy::{
    is_agent_no_tools_config_request, narration_nudge_prompt, narration_nudge_prompt_for_mode,
    text_prefers_chinese, user_requested_no_execution,
};
pub use promise::{is_narration_without_action, tail_promises_next_tool_action};
pub use repetition::{
    is_repetitive_narration_loop, is_repetitive_output_loop, sanitize_repetitive_loop_for_history,
    trim_repetitive_loop_tail, trim_repetitive_loop_tail_aborted,
};

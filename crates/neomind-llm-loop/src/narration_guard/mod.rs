//! Narration nudge prompts and script-based language preference check.
//!
//! Moved from `neomind-agent/src/agent/context.rs` (M0 extraction);
//! that path re-exports from here.

mod policy;
mod repetition;

#[cfg(test)]
mod tests;

pub use policy::{
    narration_nudge_prompt_for_mode, narration_required_tool_prompt_for_mode, text_prefers_chinese,
};
pub use repetition::{
    dedupe_duplicate_prose_blocks, is_repetitive_output_loop, sanitize_repetitive_loop_for_history,
    trim_repetitive_loop_tail, trim_repetitive_loop_tail_aborted,
};

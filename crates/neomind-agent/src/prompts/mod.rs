//! Prompt generation and management utilities.
//!
//! This module provides:
//! - **PromptBuilder**: Fluent builder for system prompts
//! - **Role-specific prompts**: Specialized prompts for different agent roles

pub mod builder;
pub mod capability_index;

// Re-export commonly used types
pub use builder::{
    CURRENT_TIME_PLACEHOLDER, LOCAL_TIME_PLACEHOLDER, PromptBuilder, TIMEZONE_PLACEHOLDER,
};
pub use capability_index::CapabilityIndex;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_prompt_builder_basic() {
        let builder = PromptBuilder::new();
        let prompt = builder.build_system_prompt();
        assert!(!prompt.is_empty());
    }
}

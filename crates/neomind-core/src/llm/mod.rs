//! Core LLM traits and types.
//!
//! This module provides abstractions for LLM inference backends.

pub mod backend;
pub mod capability;
pub mod compaction;
pub mod modality;
pub mod registry;

pub use backend::{
    adapt_event_stream_to_chunks, BackendCapabilities, BackendId, EventStreamChunk, FinishReason,
    GenerationParams, LlmError, LlmInput, LlmOutput, LlmRuntime, ReasoningCapabilities,
    ReasoningControl, StreamChunk, StreamEvent, ThinkingEffort, TokenUsage,
};
pub use capability::{detect_thinking, detect_tools_capability, detect_vision_capability};
pub use compaction::{
    compact_messages, estimate_tokens, CompactionConfig, CompactionResult, MessagePriority,
};
pub use modality::{ImageContent, ImageInput, ModalityContent};

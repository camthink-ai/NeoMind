//! Core LLM traits and types.
//!
//! This module provides abstractions for LLM inference backends.

pub mod backend;
pub mod capability;
pub mod compaction;
pub mod modality;
pub mod registry;

pub use backend::{
    BackendCapabilities, BackendId, EventStreamChunk, FinishReason, GenerationParams, LlmError,
    LlmInput, LlmOutput, LlmRuntime, ReasoningCapabilities, ReasoningControl, StreamChunk,
    StreamEvent, ThinkingEffort, TokenUsage, adapt_event_stream_to_chunks,
};
pub use capability::{detect_thinking, detect_tools_capability, detect_vision_capability};
pub use compaction::{
    CompactionConfig, CompactionResult, MessagePriority, compact_messages, estimate_tokens,
};
pub use modality::{ImageContent, ImageInput, ModalityContent};

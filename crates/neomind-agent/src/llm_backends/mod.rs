//! LLM runtime implementation.
//!
//! This module provides LLM inference capabilities with support for:
//! - Ollama (local LLM runner) - default, enabled with `ollama` feature
//! - OpenAI - enabled with `openai` feature
//! - Anthropic - enabled with `anthropic` feature
//! - Google - enabled with `google` feature
//! - xAI - enabled with `xai` feature
//!
//! Merged from neomind-llm crate as part of the lightweight-5-crates refactoring.

pub mod backend_plugin;
pub mod backends;
pub mod instance_manager;
pub mod rate_limited_client;
pub mod text_tool_calls;

// Re-export backend types - available unconditionally for backward compatibility
// (actual instantiation requires appropriate feature)
pub use backends::ollama::{OllamaConfig, OllamaRuntime};

#[cfg(feature = "cloud")]
pub use backends::openai::{CloudConfig, CloudProvider, CloudRuntime};
pub use backends::systemone::{
    DEFAULT_SYSTEMONE_MAX_IMAGE_DIM, DEFAULT_SYSTEMONE_TIMEOUT, DecisionProbeOutcome,
    SystemOneClient, SystemOneConfig, is_rknn3_props_fields, parse_models_decision_capabilities,
    parse_props_is_rknn3, peek_configured_decision_runtime, probe_decision_capabilities,
    probe_decision_capabilities_with_client, probe_props_is_rknn3,
    probe_props_is_rknn3_with_client, resolve_env_decision_runtime,
    resolve_override_decision_runtime, resolve_shared_decision_runtime,
};

// Instance manager
pub use instance_manager::{
    BackendTypeDefinition, LlmBackendInstanceManager, get_instance_manager, set_instance_manager,
    try_get_instance_manager,
};

// Backend creation utilities
pub use backends::create_backend;

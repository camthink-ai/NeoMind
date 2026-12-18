//! Built-in bundled LLM model support (pure logic — no HTTP dependency).
//!
//! `manifest` tracks the downloaded GGUF/package id/version/file/sha256/quant,
//! and `find` locates the bundled inference server binary.

pub mod find;
pub mod manifest;
pub mod runtime;

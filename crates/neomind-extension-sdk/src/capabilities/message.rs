//! Message Capabilities (Unified for Native and WASM)
//!
//! Allows extensions to create and dispatch system or alert messages via the
//! host `MessageManager`.

use serde_json::{json, Value};

#[cfg(not(target_arch = "wasm32"))]
use crate::host::*;

pub type CapabilityError = String;

#[cfg(not(target_arch = "wasm32"))]
pub type Context = ExtensionContext;

#[cfg(target_arch = "wasm32")]
pub type Context = crate::wasm::ExtensionContext;

fn build_send_message_params(
    title: &str,
    message: &str,
    severity: Option<&str>,
    category: Option<&str>,
    source: Option<&str>,
    tags: Option<&[&str]>,
    metadata: Option<&Value>,
) -> Value {
    let mut params = json!({
        "title": title,
        "message": message,
    });
    if let Some(s) = severity {
        params["severity"] = json!(s);
    }
    if let Some(c) = category {
        params["category"] = json!(c);
    }
    if let Some(src) = source {
        params["source"] = json!(src);
    }
    if let Some(t) = tags {
        params["tags"] = json!(t);
    }
    if let Some(m) = metadata {
        params["metadata"] = m.clone();
    }
    params
}

/// Send a system or alert message via the host `MessageManager`.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub async fn send_message(
    context: &Context,
    title: &str,
    message: &str,
    severity: Option<&str>,
    category: Option<&str>,
    source: Option<&str>,
    tags: Option<&[&str]>,
    metadata: Option<&Value>,
) -> Result<Value, CapabilityError> {
    let params = build_send_message_params(title, message, severity, category, source, tags, metadata);
    context
        .invoke_capability(ExtensionCapability::MessageSend, &params)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
pub fn send_message(
    context: &Context,
    title: &str,
    message: &str,
    severity: Option<&str>,
    category: Option<&str>,
    source: Option<&str>,
    tags: Option<&[&str]>,
    metadata: Option<&Value>,
) -> Result<Value, CapabilityError> {
    let params = build_send_message_params(title, message, severity, category, source, tags, metadata);
    context.invoke_capability("message_send", &params)
}

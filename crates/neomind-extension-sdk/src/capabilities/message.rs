//! Message Capabilities (Native)
//!
//! Allows extensions to create and dispatch system or alert messages via the
//! host `MessageManager`.

use serde_json::{json, Value};

use crate::host::*;

pub type CapabilityError = String;
pub type Context = ExtensionContext;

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
    let params =
        build_send_message_params(title, message, severity, category, source, tags, metadata);
    context
        .invoke_capability(ExtensionCapability::MessageSend, &params)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_send_message_params_minimal() {
        let params = build_send_message_params("Alert", "High temp", None, None, None, None, None);
        assert_eq!(params["title"], "Alert");
        assert_eq!(params["message"], "High temp");
        assert!(params.get("severity").is_none());
        assert!(params.get("category").is_none());
        assert!(params.get("source").is_none());
        assert!(params.get("tags").is_none());
        assert!(params.get("metadata").is_none());
    }

    #[test]
    fn test_build_send_message_params_all_fields() {
        let meta = json!({ "sensor": "temp-1" });
        let params = build_send_message_params(
            "Overheat",
            "Exceeded threshold",
            Some("critical"),
            Some("device"),
            Some("modbus-bridge"),
            Some(&["thermal", "urgent"]),
            Some(&meta),
        );
        assert_eq!(params["title"], "Overheat");
        assert_eq!(params["message"], "Exceeded threshold");
        assert_eq!(params["severity"], "critical");
        assert_eq!(params["category"], "device");
        assert_eq!(params["source"], "modbus-bridge");
        assert_eq!(params["tags"], json!(["thermal", "urgent"]));
        assert_eq!(params["metadata"], meta);
    }
}

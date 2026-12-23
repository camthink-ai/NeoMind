//! Extension Call Capabilities (Native)

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::host::*;

pub type CapabilityError = String;

pub type Context = ExtensionContext;

/// Call another extension
pub async fn call(
    context: &Context,
    extension_id: &str,
    command: &str,
    args: &Value,
) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::ExtensionCall,
            &json!({
                "extension_id": extension_id,
                "command": command,
                "args": args,
            }),
        )
        .await
        .map_err(|e| e.to_string())
}

/// Call with typed arguments
pub async fn call_typed<P>(
    context: &Context,
    extension_id: &str,
    command: &str,
    args: &P,
) -> Result<Value, CapabilityError>
where
    P: Serialize,
{
    let args_json = serde_json::to_value(args).map_err(|e| e.to_string())?;
    call(context, extension_id, command, &args_json).await
}

/// Call with typed response
pub async fn call_typed_response<P, R>(
    context: &Context,
    extension_id: &str,
    command: &str,
    args: &P,
) -> Result<R, CapabilityError>
where
    P: Serialize,
    R: for<'de> Deserialize<'de>,
{
    let result = call_typed(context, extension_id, command, args).await?;
    serde_json::from_value(result).map_err(|e| format!("Failed to parse response: {}", e))
}

/// Health check
pub async fn health_check(context: &Context, extension_id: &str) -> Result<bool, CapabilityError> {
    let result = context
        .invoke_capability(
            ExtensionCapability::ExtensionCall,
            &json!({"extension_id": extension_id, "action": "health_check"}),
        )
        .await
        .map_err(|e| e.to_string())?;

    result
        .get("healthy")
        .and_then(|v| v.as_bool())
        .ok_or_else(|| "Invalid response".to_string())
}

/// List extensions
pub async fn list(context: &Context) -> Result<Value, CapabilityError> {
    context
        .invoke_capability(
            ExtensionCapability::ExtensionCall,
            &json!({"action": "list"}),
        )
        .await
        .map_err(|e| e.to_string())
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_extension_call_params() {
        let extension_id = "weather-extension";
        let command = "get_forecast";
        let args = json!({
            "location": "Beijing",
            "days": 3,
        });

        let params = json!({
            "extension_id": extension_id,
            "command": command,
            "args": args,
        });

        assert_eq!(params["extension_id"], "weather-extension");
        assert_eq!(params["command"], "get_forecast");
        assert_eq!(params["args"]["location"], "Beijing");
    }

    #[test]
    fn test_health_check_params() {
        let extension_id = "my-extension";
        let params = json!({
            "extension_id": extension_id,
            "action": "health_check",
        });

        assert_eq!(params["extension_id"], "my-extension");
        assert_eq!(params["action"], "health_check");
    }

    #[test]
    fn test_list_params() {
        let params = json!({"action": "list"});
        assert_eq!(params["action"], "list");
    }

    #[test]
    fn test_typed_args_serialization() {
        #[derive(Serialize)]
        struct ForecastArgs {
            location: String,
            days: u32,
        }

        let args = ForecastArgs {
            location: "Shanghai".to_string(),
            days: 5,
        };

        let args_json = serde_json::to_value(&args).unwrap();
        assert_eq!(args_json["location"], "Shanghai");
        assert_eq!(args_json["days"], 5);
    }

    #[test]
    fn test_typed_response_deserialization() {
        #[derive(Debug, Deserialize, PartialEq)]
        struct ForecastResult {
            temperature: f64,
            condition: String,
        }

        let json = json!({
            "temperature": 25.5,
            "condition": "sunny",
        });

        let result: ForecastResult = serde_json::from_value(json).unwrap();
        assert_eq!(result.temperature, 25.5);
        assert_eq!(result.condition, "sunny");
    }
}

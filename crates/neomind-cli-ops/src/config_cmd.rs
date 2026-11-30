use crate::types::CliResponse;
use crate::ApiClient;
use anyhow::Result;

/// Export full system configuration
pub async fn export_config(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/config/export").await?;
    Ok(CliResponse::success(data, "Configuration exported"))
}

fn unwrap_cli_config_envelope(val: serde_json::Value) -> serde_json::Value {
    if let serde_json::Value::Object(mut map) = val {
        if map.get("success") == Some(&serde_json::Value::Bool(true))
            && map.get("data").is_some_and(|d| d.is_object())
        {
            if let Some(inner) = map.remove("data") {
                return inner;
            }
        }
        serde_json::Value::Object(map)
    } else {
        val
    }
}

/// Import system configuration from JSON
pub async fn import_config(client: &ApiClient, config_json: &str) -> Result<CliResponse> {
    let parsed = unwrap_cli_config_envelope(
        crate::json_arg::parse_json_arg(config_json)
            .map_err(|e| anyhow::anyhow!("Invalid JSON config: {}", e))?,
    );
    // `/api/config/import` expects `ConfigImport { config: ConfigExport, options? }`.
    let body = match parsed {
        serde_json::Value::Object(mut obj) if obj.get("config").is_some_and(|c| c.is_object()) => {
            if let Some(inner) = obj.remove("config") {
                obj.insert("config".to_string(), unwrap_cli_config_envelope(inner));
            }
            serde_json::Value::Object(obj)
        }
        other => serde_json::json!({ "config": other }),
    };
    let data = client.post("/config/import", &body).await?;
    Ok(CliResponse::success(data, "Configuration imported"))
}

/// Validate configuration without applying
pub async fn validate_config(client: &ApiClient, config_json: &str) -> Result<CliResponse> {
    let config = unwrap_cli_config_envelope(
        crate::json_arg::parse_json_arg(config_json)
            .map_err(|e| anyhow::anyhow!("Invalid JSON config: {}", e))?,
    );
    let data = client.post("/config/validate", &config).await?;
    Ok(CliResponse::success(data, "Configuration validated"))
}

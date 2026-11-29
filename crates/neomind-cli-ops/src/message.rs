use crate::types::CliResponse;
use crate::ApiClient;
use anyhow::Result;
use serde_json::json;

/// List messages with optional filters
pub async fn list_messages(
    client: &ApiClient,
    limit: Option<usize>,
    offset: Option<usize>,
    severity: Option<&str>,
    status: Option<&str>,
) -> Result<CliResponse> {
    let mut path = "/messages".to_string();
    let mut params = Vec::new();

    if let Some(l) = limit {
        params.push(format!("limit={}", l));
    }
    if let Some(o) = offset {
        params.push(format!("offset={}", o));
    }
    if let Some(s) = severity {
        params.push(format!("severity={}", s));
    }
    if let Some(st) = status {
        params.push(format!("status={}", st));
    }

    if !params.is_empty() {
        path.push('?');
        path.push_str(&params.join("&"));
    }

    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Messages listed"))
}

/// Get message by ID
pub async fn get_message(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.get(&format!("/messages/{}", id)).await?;
    Ok(CliResponse::success(data, "Message retrieved"))
}

/// Success copy for `message send` — platform message center, not device delivery.
const SEND_SUCCESS_MESSAGE: &str = "Platform message created";

/// Send/create a new message
pub async fn send_message(
    client: &ApiClient,
    title: &str,
    message: &str,
    severity: &str,
    source: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({
        "title": title,
        "message": message,
        "severity": severity,
        "category": "system",
    });
    if let Some(src) = source {
        body["source"] = json!(src);
    }

    let data = client.post("/messages", &body).await?;

    Ok(CliResponse::success(data, SEND_SUCCESS_MESSAGE))
}

/// Acknowledge/read a message
pub async fn acknowledge_message(client: &ApiClient, id: &str) -> Result<CliResponse> {
    client
        .post(&format!("/messages/{}/acknowledge", id), &json!({}))
        .await?;
    Ok(CliResponse::success(
        json!({ "id": id }),
        "Message acknowledged",
    ))
}

/// Delete a message by ID
pub async fn delete_message(client: &ApiClient, id: &str) -> Result<CliResponse> {
    client.delete(&format!("/messages/{}", id)).await?;
    Ok(CliResponse::success(json!({ "id": id }), "Message deleted"))
}

// ---- Message Channel operations ----

/// List all message channels
pub async fn list_channels(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/messages/channels").await?;
    Ok(CliResponse::success(data, "Channels listed"))
}

/// Get channel by name
pub async fn get_channel(client: &ApiClient, name: &str) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let data = client
        .get(&format!("/messages/channels/{}", enc_name))
        .await?;
    Ok(CliResponse::success(data, "Channel retrieved"))
}

/// List available channel types
pub async fn list_channel_types(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/messages/channels/types").await?;
    Ok(CliResponse::success(data, "Channel types listed"))
}

/// Get channel type schema
pub async fn get_channel_type_schema(
    client: &ApiClient,
    channel_type: &str,
) -> Result<CliResponse> {
    let data = client
        .get(&format!("/messages/channels/types/{}/schema", channel_type))
        .await?;
    Ok(CliResponse::success(data, "Channel type schema retrieved"))
}

/// Merge `--config` JSON with repeated `--param key=value` overrides.
///
/// Either form works alone; when both are given, `--param` entries override
/// matching keys of the JSON object. Returns the merged config as a JSON
/// string for [`create_channel`].
pub fn merge_channel_config(config: Option<&str>, param: &[String]) -> Result<String> {
    let mut value: serde_json::Value = match config {
        Some(c) => crate::json_arg::parse_json_arg(c)?,
        None => serde_json::json!({}),
    };
    if !param.is_empty() {
        let overrides = crate::kv::parse_kv_params(param).map_err(|e| anyhow::anyhow!("{}", e))?;
        let Some(obj) = value.as_object_mut() else {
            anyhow::bail!("--config JSON must be an object to combine with --param key=value");
        };
        obj.extend(overrides);
    }
    Ok(value.to_string())
}

/// Create a message channel with a single `POST /messages/channels` request.
///
/// Channel type validity and required config fields are validated server-side,
/// returning a 400/422 `ErrorResponse` with a `.hint` listing valid types or
/// missing fields.
pub async fn create_channel(
    client: &ApiClient,
    name: &str,
    channel_type: &str,
    config: &str,
    enabled: bool,
) -> Result<CliResponse> {
    // Lightweight client-side syntax checks only (no preflight HTTP round-trips).
    if name.trim().is_empty() {
        return Ok(CliResponse::error(
            "Channel name is required. Use --name <NAME>",
            "MISSING_NAME",
        ));
    }

    if channel_type.trim().is_empty() {
        return Ok(CliResponse::error_with_suggestion(
            "Channel type is required. Use --type <TYPE>.",
            "MISSING_TYPE",
            "Run `neomind message channel-types` for available types.",
        ));
    }

    let config_value: serde_json::Value = match crate::json_arg::parse_json_arg(config) {
        Ok(v) if v.is_object() => v,
        Ok(_) => {
            return Ok(CliResponse::error_with_suggestion(
                "Channel config must be a JSON object.",
                "INVALID_JSON",
                format!(
                    "Run `neomind message channel-type-schema {}` for field details.",
                    channel_type
                ),
            ));
        }
        Err(e) => {
            return Ok(CliResponse::error_with_suggestion(
                format!("Invalid config JSON: {}", e),
                "INVALID_JSON",
                format!(
                    "Example for {}: run `neomind message channel-type-schema {}`",
                    channel_type, channel_type
                ),
            ));
        }
    };

    let mut body = json!({});
    // Merge config into body (flattened), then enforce explicit --name, --type, --enabled
    // so --config cannot hijack them.
    if let serde_json::Value::Object(mut map) = config_value {
        map.remove("type");
        body.as_object_mut().unwrap().append(&mut map);
    }
    let obj = body.as_object_mut().unwrap();
    obj.insert("name".to_string(), json!(name));
    obj.insert("channel_type".to_string(), json!(channel_type));
    obj.insert("enabled".to_string(), json!(enabled));
    let data = client.post("/messages/channels", &body).await?;
    Ok(CliResponse::success(data, "Channel created"))
}

/// RFC-3986 percent-encode a single URL path segment (channel names & emails
/// may contain non-ASCII chars, `@`, `+`, spaces, `?`, `#`, `/`).
fn encode_path_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// Update a channel's configuration (and/or enabled state)
pub async fn update_channel(
    client: &ApiClient,
    name: &str,
    config: Option<&str>,
    enabled: Option<bool>,
) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let mut last_data = json!({ "name": name });
    if let Some(cfg) = config {
        let config_value = match crate::json_arg::parse_json_arg(cfg) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid channel config JSON: {}", e),
                    "INVALID_JSON",
                    r#"Pass a JSON object for --config or repeatable --param key=value."#,
                ));
            }
        };
        let body = json!({ "config": config_value });
        last_data = client
            .put(&format!("/messages/channels/{}", enc_name), &body)
            .await?;
    }
    if let Some(en) = enabled {
        let res = toggle_channel_enabled(client, name, en).await?;
        if config.is_none() {
            return Ok(res);
        }
    }
    if config.is_none() && enabled.is_none() {
        return Ok(CliResponse::error_with_suggestion(
            "Provide --config '<JSON>', --param key=value, or --enabled true|false.",
            "MISSING_UPDATE",
            "Example: neomind message channel-update alerts --param url=https://new.example.com/hook",
        ));
    }
    Ok(CliResponse::success(last_data, "Channel updated"))
}

/// Enable or disable a message channel.
pub async fn toggle_channel_enabled(
    client: &ApiClient,
    name: &str,
    enabled: bool,
) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let data = client
        .put(
            &format!("/messages/channels/{}/enabled", enc_name),
            &json!({ "enabled": enabled }),
        )
        .await?;
    let msg = if enabled {
        format!("Channel '{}' enabled", name)
    } else {
        format!("Channel '{}' disabled", name)
    };
    Ok(CliResponse::success(data, msg))
}

/// Get a channel's delivery filter.
pub async fn get_channel_filter(client: &ApiClient, name: &str) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let data = client
        .get(&format!("/messages/channels/{}/filter", enc_name))
        .await?;
    Ok(CliResponse::success(data, "Channel filter retrieved"))
}

/// Update a channel's delivery filter (preserving unspecified fields unless `clear` is set).
pub async fn update_channel_filter(
    client: &ApiClient,
    name: &str,
    min_severity: Option<&str>,
    categories: Option<&str>,
    source_types: Option<&str>,
    clear: bool,
) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let split_csv = |s: &str| -> Vec<String> {
        s.split(',')
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
            .collect()
    };

    let (mut cur_sources, mut cur_cats, mut cur_sev) = if clear {
        (Vec::new(), Vec::new(), None)
    } else {
        match client
            .get(&format!("/messages/channels/{}/filter", enc_name))
            .await
        {
            Ok(cur) => {
                let s = cur
                    .get("source_types")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let c = cur
                    .get("categories")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let sev = cur
                    .get("min_severity")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                (s, c, sev)
            }
            Err(_) => (Vec::new(), Vec::new(), None),
        }
    };

    if let Some(st) = source_types {
        cur_sources = split_csv(st);
    }
    if let Some(ct) = categories {
        cur_cats = split_csv(ct);
    }
    if let Some(sev) = min_severity {
        let t = sev.trim();
        cur_sev = if t.is_empty() || t.eq_ignore_ascii_case("none") {
            None
        } else {
            Some(t.to_ascii_lowercase())
        };
    }

    let body = json!({
        "source_types": cur_sources,
        "categories": cur_cats,
        "min_severity": cur_sev,
    });
    let data = client
        .put(&format!("/messages/channels/{}/filter", enc_name), &body)
        .await?;
    Ok(CliResponse::success(data, "Channel filter updated"))
}

/// List, add, or remove recipients on an email notification channel.
pub async fn manage_channel_recipients(
    client: &ApiClient,
    name: &str,
    add: &[String],
    remove: &[String],
) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    if add.is_empty() && remove.is_empty() {
        let data = client
            .get(&format!("/messages/channels/{}/recipients", enc_name))
            .await?;
        return Ok(CliResponse::success(data, "Channel recipients listed"));
    }
    let mut last = json!({ "channel": name });
    for email in add {
        let e = email.trim();
        if !e.is_empty() {
            last = client
                .post(
                    &format!("/messages/channels/{}/recipients", enc_name),
                    &json!({ "email": e }),
                )
                .await?;
        }
    }
    for email in remove {
        let e = email.trim();
        if !e.is_empty() {
            let enc_email = encode_path_segment(e);
            last = client
                .delete(&format!(
                    "/messages/channels/{}/recipients/{}",
                    enc_name, enc_email
                ))
                .await?;
        }
    }
    Ok(CliResponse::success(last, "Channel recipients updated"))
}

/// Delete a message channel
pub async fn delete_channel(client: &ApiClient, name: &str) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let data = client
        .delete(&format!("/messages/channels/{}", enc_name))
        .await?;
    Ok(CliResponse::success(data, "Channel deleted"))
}

/// Test a channel
pub async fn test_channel(client: &ApiClient, name: &str) -> Result<CliResponse> {
    let enc_name = encode_path_segment(name);
    let data = client
        .post(&format!("/messages/channels/{}/test", enc_name), &json!({}))
        .await?;
    Ok(CliResponse::success(data, "Channel test completed"))
}

#[cfg(test)]
mod tests {
    use super::{merge_channel_config, SEND_SUCCESS_MESSAGE};
    use crate::types::CliResponse;
    use serde_json::json;

    #[test]
    fn send_success_copy_names_platform_message() {
        let response = CliResponse::success(json!({ "id": "msg-1" }), SEND_SUCCESS_MESSAGE);
        assert_eq!(
            response.message.as_deref(),
            Some("Platform message created")
        );
        assert_eq!(response.data.unwrap()["id"], "msg-1");
    }

    #[test]
    fn param_only_builds_config() {
        let out = merge_channel_config(None, &["url=https://x.io/h".into()]).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["url"], "https://x.io/h");
    }

    #[test]
    fn param_overrides_config_json() {
        let out = merge_channel_config(
            Some(r#"{"url":"https://old","timeout_secs":30}"#),
            &["url=https://new".into()],
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["url"], "https://new");
        assert_eq!(v["timeout_secs"], 30);
    }

    #[test]
    fn empty_inputs_yield_empty_object() {
        let out = merge_channel_config(None, &[]).unwrap();
        assert_eq!(out, "{}");
    }

    #[test]
    fn bad_kv_entry_errors() {
        assert!(merge_channel_config(None, &["noequals".into()]).is_err());
    }

    /// P1-5: `create_channel` must issue a single `POST /messages/channels`
    /// without preflight `GET /types` or `GET /types/:t/schema` requests, and
    /// must surface the server's 422 error + hint directly.
    #[tokio::test]
    async fn create_channel_issues_single_post_and_surfaces_server_hint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            // Accept at most 2 connections with a short timeout so any spurious
            // preflight GET would be caught and counted.
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).await.unwrap();
            let req_text = String::from_utf8_lossy(&buf[..n]).to_string();
            requests.push(req_text);

            let body = r#"{"success":false,"error":{"code":"VALIDATION_ERROR","message":"Missing required config field(s) for 'webhook' channel: url","hint":"Required fields for 'webhook': url. Run `neomind message channel-type-schema webhook`."}}"#;
            let reply = format!(
                "HTTP/1.1 422 Unprocessable Entity\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(reply.as_bytes()).await;
            let _ = stream.shutdown().await;
            requests
        });

        let client = crate::ApiClient::with_base_url_and_key(
            &format!("http://{addr}/api"),
            Some("nmk_test".to_string()),
        );
        let err = super::create_channel(&client, "ops-hook", "webhook", "{}", true)
            .await
            .unwrap_err()
            .to_string();

        let requests = server.await.unwrap();
        assert_eq!(
            requests.len(),
            1,
            "create_channel must issue exactly 1 HTTP request, saw: {requests:?}"
        );
        assert!(
            requests[0].starts_with("POST /api/messages/channels "),
            "expected single POST /api/messages/channels, got: {}",
            requests[0]
        );
        assert!(err.contains("422"), "expected 422 status: {err}");
        assert!(
            err.contains("url"),
            "expected missing field in error: {err}"
        );
        assert!(
            err.contains("Hint: Required fields for 'webhook': url"),
            "expected server hint preserved: {err}"
        );
    }
}

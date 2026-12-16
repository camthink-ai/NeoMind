//! Data Push CLI operations.

use anyhow::Result;
use serde_json::json;

use crate::ApiClient;
use crate::types::CliResponse;

/// Parse comma-separated source patterns into a Vec<String>.
/// Empty/blank input → `[]` (matches all sources). Filters blank pieces so
/// "a,,b" → ["a","b"] and "" → [] (previously "" produced the bogus [""]).
fn parse_source_patterns(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

const VALID_EVENT_TYPES: &[&str] = &[
    "device_metric",
    "extension_output",
    "device_online",
    "device_offline",
    "device_transport_online",
    "device_transport_offline",
    "alert_created",
];

fn parse_event_types(s: &str) -> std::result::Result<Vec<String>, String> {
    let mut out = Vec::new();
    for raw in s.split(',') {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            continue;
        }
        if !VALID_EVENT_TYPES.contains(&normalized.as_str()) {
            return Err(format!(
                "Unknown event type '{}'. Valid event types: {}.",
                raw.trim(),
                VALID_EVENT_TYPES.join(", ")
            ));
        }
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    if out.is_empty() {
        return Err(format!(
            "--event-types cannot be empty. Valid event types: {}.",
            VALID_EVENT_TYPES.join(", ")
        ));
    }
    Ok(out)
}

/// Convert a CLI schedule string + optional `--event-types` + source patterns into
/// the canonical tagged `Schedule` JSON object accepted by `/api/data-push`.
fn build_schedule(
    schedule_type: &str,
    event_types: Option<&str>,
    patterns: &[String],
) -> std::result::Result<serde_json::Value, Box<CliResponse>> {
    if schedule_type.trim().eq_ignore_ascii_case("interval") {
        if event_types.is_some() {
            return Err(Box::new(CliResponse::error_with_suggestion(
                "--event-types applies only to event-driven schedules, not --schedule interval",
                "INVALID_SCHEDULE",
                "Omit --event-types for interval schedules or use --schedule event.",
            )));
        }
        return Ok(json!({
            "type": "interval",
            "interval_secs": 60
        }));
    }

    let resolved_events = match event_types {
        Some(raw) => match parse_event_types(raw) {
            Ok(ev) => ev,
            Err(msg) => {
                return Err(Box::new(CliResponse::error_with_suggestion(
                    msg,
                    "INVALID_EVENT_TYPES",
                    "Example: --event-types device_metric,device_online,device_offline",
                )));
            }
        },
        None => {
            let mut ev = vec!["device_metric".to_string(), "extension_output".to_string()];
            if patterns.iter().any(|p| p.ends_with(":__online")) {
                ev.push("device_online".to_string());
                ev.push("device_offline".to_string());
            }
            if patterns
                .iter()
                .any(|p| p.ends_with(":__transport_connected"))
            {
                ev.push("device_transport_online".to_string());
                ev.push("device_transport_offline".to_string());
            }
            ev
        }
    };

    Ok(json!({
        "type": "event_driven",
        "event_types": resolved_events
    }))
}

/// Convert a CLI shorthand schedule string (`"event"` / `"interval"`) into the
/// canonical tagged `Schedule` JSON object accepted by `/api/data-push`.
fn schedule_from_shorthand(s: &str) -> serde_json::Value {
    match s.trim().to_ascii_lowercase().as_str() {
        "interval" => json!({
            "type": "interval",
            "interval_secs": 60
        }),
        _ => json!({
            "type": "event_driven",
            "event_types": ["device_metric", "extension_output"]
        }),
    }
}

/// Lift mistakenly-nested top-level fields (`data_filter`, `schedule`,
/// `template`, `sources`) out of `--config` into the request body, and strip
/// redundant top-level metadata (`name`, `type`, `target_type`) plus normalize
/// common webhook alias `endpoint` → `url`.
///
/// Prevents both silent no-ops and HTTP 422 errors when callers put
/// `"schedule":"event"` or `"sources":"device:a:"` inside `--config`.
fn lift_top_level_fields(config: &mut serde_json::Value, body: &mut serde_json::Value) {
    let Some(obj) = config.as_object_mut() else {
        return;
    };

    if let Some(val) = obj.remove("data_filter") {
        body["data_filter"] = val;
    }

    if let Some(val) = obj.remove("sources") {
        let patterns: Vec<String> = match val {
            serde_json::Value::String(s) => parse_source_patterns(&s),
            serde_json::Value::Array(arr) => arr
                .into_iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        if !patterns.is_empty() {
            if let Some(df) = body.get_mut("data_filter").and_then(|v| v.as_object_mut()) {
                df.insert("source_patterns".into(), json!(patterns));
            } else {
                body["data_filter"] = json!({
                    "source_patterns": patterns,
                    "only_changes": false,
                });
            }
        }
    }

    if let Some(val) = obj.remove("schedule") {
        body["schedule"] = match val {
            serde_json::Value::String(s) => schedule_from_shorthand(&s),
            other => other,
        };
    }

    if let Some(val) = obj.remove("template") {
        body["template"] = val;
    }

    // Strip redundant top-level envelope keys if callers echoed them into --config.
    obj.remove("name");
    obj.remove("type");
    obj.remove("target_type");

    // Common LLM alias: webhook `endpoint` → `url` when `url` is missing.
    if !obj.contains_key("url") {
        if let Some(ep) = obj.remove("endpoint") {
            obj.insert("url".into(), ep);
        }
    } else {
        obj.remove("endpoint");
    }
}

/// List push targets with compact summary.
///
/// Returns id, name, type, and enabled per target.
/// Full config is available via `neomind push-target get <id>`.
pub async fn list_targets(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/data-push").await?;

    let targets: Option<&Vec<serde_json::Value>> = data
        .as_array()
        .or_else(|| data.get("targets").and_then(|v| v.as_array()))
        .or_else(|| data.get("data").and_then(|d| d.as_array()));

    let Some(targets) = targets else {
        return Ok(CliResponse::success(data, "Push targets listed"));
    };

    let total = targets.len();
    let summary: Vec<serde_json::Value> = targets
        .iter()
        .map(|t| {
            json!({
                "id": t.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                "name": t.get("name").and_then(|v| v.as_str()).unwrap_or("(unnamed)"),
                "target_type": t.get("target_type").or_else(|| t.get("type")).cloned().unwrap_or(serde_json::Value::Null),
                "enabled": t.get("enabled").cloned().unwrap_or(serde_json::Value::Null),
                "last_error": t.get("last_error").cloned().unwrap_or(serde_json::Value::Null),
                "last_executed": t.get("last_executed").or_else(|| t.get("updated_at")).cloned().unwrap_or(serde_json::Value::Null),
            })
        })
        .collect();

    Ok(CliResponse::success(
        json!({ "total": total, "targets": summary }),
        format!("{} push target(s) listed", total),
    ))
}

/// Get a push target by ID.
pub async fn get_target(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.get(&format!("/data-push/{}", id)).await?;
    Ok(CliResponse::success(data, "Push target retrieved"))
}

const PUSH_TARGET_CREATED_MSG: &str = "Push target created (OUTBOUND only — forwards NeoMind data to external destination; to simulate/report device telemetry into NeoMind, use 'neomind device write-metric').";

/// Create a push target.
pub async fn create_target(
    client: &ApiClient,
    name: &str,
    target_type: &str,
    config: &str,
    schedule_type: &str,
    source_patterns: &str,
    event_types: Option<&str>,
) -> Result<CliResponse> {
    // 1. Validate name is non-empty
    if name.is_empty() {
        return Ok(CliResponse::error(
            "Target name is required. Use --name <NAME>",
            "MISSING_NAME",
        ));
    }

    // 2. Validate target_type
    if target_type.is_empty() {
        return Ok(CliResponse::error_with_suggestion(
            "Target type is required. Use --type <TYPE>.",
            "MISSING_TYPE",
            "Valid types: webhook, mqtt.",
        ));
    }

    // 3. Validate config is valid JSON
    let mut config_val: serde_json::Value = match crate::json_arg::parse_json_arg(config) {
        Ok(v) => v,
        Err(e) => {
            return Ok(CliResponse::error_with_suggestion(
                format!("Invalid config JSON: {}", e),
                "INVALID_JSON",
                match target_type {
                    "webhook" => "Example: --config '{\"url\":\"https://example.com/webhook\"}'",
                    "mqtt" => {
                        "Example: --config '{\"broker\":\"tcp://broker:1883\",\"topic\":\"neomind/data\"}'"
                    }
                    _ => "Provide a valid JSON object for --config.",
                },
            ));
        }
    };

    // 4. Validate target_type is known
    match target_type {
        "webhook" | "mqtt" => {}
        _ => {
            return Ok(CliResponse::error_with_suggestion(
                format!("Unknown target type '{}'.", target_type),
                "UNKNOWN_TYPE",
                "Valid types: webhook, mqtt.",
            ));
        }
    }

    let patterns = parse_source_patterns(source_patterns);
    let schedule = match build_schedule(schedule_type, event_types, &patterns) {
        Ok(s) => s,
        Err(resp) => return Ok(*resp),
    };

    let mut body = json!({
        "name": name,
        "target_type": target_type,
        "schedule": schedule,
        "data_filter": {
            "source_patterns": patterns,
            "only_changes": false
        }
    });
    // Lift any top-level fields (data_filter/schedule/template/sources) an
    // AI/user may have nested inside --config, then validate & attach config.
    lift_top_level_fields(&mut config_val, &mut body);

    if target_type == "webhook" {
        let has_url = config_val
            .get("url")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_url {
            return Ok(CliResponse::error_with_suggestion(
                "Webhook push target requires 'url' in --config (or pass --url <URL>).",
                "MISSING_URL",
                r#"Example: neomind push create --name my-webhook --type webhook --config '{"url":"https://example.com/webhook"}'"#,
            ));
        }
    } else if target_type == "mqtt" {
        let has_broker = config_val
            .get("broker")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        let has_topic = config_val
            .get("topic")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false);
        if !has_broker || !has_topic {
            return Ok(CliResponse::error_with_suggestion(
                "MQTT push target requires both 'broker' and 'topic' in --config.",
                "MISSING_MQTT_CONFIG",
                r#"Example: neomind push create --name my-mqtt --type mqtt --config '{"broker":"tcp://broker:1883","topic":"neomind/data"}'"#,
            ));
        }
    }

    body["config"] = config_val;

    let data = client.post("/data-push", &body).await?;

    Ok(CliResponse::success(data, PUSH_TARGET_CREATED_MSG))
}

/// Update a push target.
#[allow(clippy::too_many_arguments)]
pub async fn update_target(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    config: Option<&str>,
    enabled: Option<bool>,
    sources: Option<&str>,
    schedule: Option<&str>,
    template: Option<&str>,
    only_changes: Option<bool>,
    event_types: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(c) = config {
        // Parse config; lift any mistakenly-nested top-level fields out so they
        // take effect instead of being silently swallowed by the webhook/mqtt
        // config parser.
        let mut cfg_val: serde_json::Value = match crate::json_arg::parse_json_arg(c) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid --config JSON: {}", e),
                    "INVALID_JSON",
                    r#"Pass a JSON object, e.g. --config {"url":"https://example.com/webhook"}."#,
                ));
            }
        };
        lift_top_level_fields(&mut cfg_val, &mut body);
        if !cfg_val.as_object().is_some_and(|m| m.is_empty()) {
            body["config"] = cfg_val;
        }
    }
    if let Some(e) = enabled {
        body["enabled"] = json!(e);
    }
    // Source filter. only_changes without --sources used to be silently dropped.
    if only_changes.is_some() && sources.is_none() {
        return Ok(CliResponse::error_with_suggestion(
            "--only-changes requires --sources (data_filter is replaced as a whole)",
            "MISSING_SOURCES",
            "Pass both flags, e.g. --sources 'device:temp:' --only-changes",
        ));
    }
    let parsed_patterns = sources.map(parse_source_patterns).unwrap_or_default();
    if sources.is_some() {
        body["data_filter"] = json!({
            "source_patterns": parsed_patterns,
            "only_changes": only_changes.unwrap_or(false),
        });
    }
    if event_types.is_some() || schedule.is_some() {
        let built = match build_schedule(schedule.unwrap_or("event"), event_types, &parsed_patterns)
        {
            Ok(s) => s,
            Err(resp) => return Ok(*resp),
        };
        body["schedule"] = built;
    }
    if let Some(tpl) = template {
        body["template"] = crate::json_arg::parse_json_arg(tpl).unwrap_or_else(|_| json!(tpl));
    }

    let data = client.put(&format!("/data-push/{}", id), &body).await?;
    Ok(CliResponse::success(data, "Push target updated"))
}

/// Delete a push target.
pub async fn delete_target(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.delete(&format!("/data-push/{}", id)).await?;
    Ok(CliResponse::success(data, "Push target deleted"))
}

/// Start a push target.
pub async fn start_target(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client
        .post(&format!("/data-push/{}/start", id), &json!({}))
        .await?;
    Ok(CliResponse::success(data, "Push target started"))
}

/// Stop a push target.
pub async fn stop_target(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client
        .post(&format!("/data-push/{}/stop", id), &json!({}))
        .await?;
    Ok(CliResponse::success(data, "Push target stopped"))
}

/// Test a push target.
pub async fn test_target(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client
        .post(&format!("/data-push/{}/test", id), &json!({}))
        .await?;
    Ok(CliResponse::success(data, "Push target test completed"))
}

/// List delivery logs for a push target.
pub async fn list_logs(client: &ApiClient, id: &str, limit: Option<usize>) -> Result<CliResponse> {
    let path = if let Some(l) = limit {
        format!("/data-push/{}/logs?limit={}", id, l)
    } else {
        format!("/data-push/{}/logs", id)
    };
    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Delivery logs listed"))
}

/// Get push statistics.
pub async fn get_stats(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/data-push/stats").await?;
    Ok(CliResponse::success(data, "Push stats retrieved"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_source_patterns_empty_is_empty_vec_not_empty_string() {
        // Regression: "" used to produce the bogus [""] via split(',').
        assert_eq!(parse_source_patterns(""), Vec::<String>::new());
        assert_eq!(parse_source_patterns("   "), Vec::<String>::new());
    }

    #[test]
    fn parse_source_patterns_splits_trims_and_drops_blanks() {
        assert_eq!(
            parse_source_patterns("device:a:, device:b: "),
            vec!["device:a:", "device:b:"]
        );
        // "a,,b," → ["a","b"] (blank pieces dropped)
        assert_eq!(parse_source_patterns("a,,b,"), vec!["a", "b"]);
    }

    #[test]
    fn lift_top_level_fields_moves_data_filter_and_schedule() {
        let mut config = json!({
            "url": "https://example.com",
            "data_filter": { "source_patterns": ["device:x:"], "only_changes": true },
            "schedule": { "type": "event_driven" }
        });
        let mut body = json!({});
        lift_top_level_fields(&mut config, &mut body);

        // lifted to body top level
        assert_eq!(body["data_filter"]["source_patterns"], json!(["device:x:"]));
        assert_eq!(body["data_filter"]["only_changes"], true);
        assert_eq!(body["schedule"]["type"], "event_driven");
        // removed from config
        assert!(config.get("data_filter").is_none());
        assert!(config.get("schedule").is_none());
        // target-specific config preserved
        assert_eq!(config["url"], "https://example.com");
    }

    #[test]
    fn lift_top_level_fields_noop_when_clean_config() {
        let mut config = json!({ "url": "https://example.com", "headers": {} });
        let mut body = json!({});
        lift_top_level_fields(&mut config, &mut body);
        assert!(body.as_object().unwrap().is_empty());
        assert_eq!(config["url"], "https://example.com");
    }

    #[test]
    fn lift_top_level_fields_normalizes_schedule_string_sources_and_endpoint() {
        let mut config = json!({
            "name": "push-2",
            "endpoint": "https://example.com/hook",
            "schedule": "event",
            "sources": "device:a:, device:b:"
        });
        let mut body = json!({});
        lift_top_level_fields(&mut config, &mut body);
        assert_eq!(config["url"], "https://example.com/hook");
        assert!(config.get("endpoint").is_none());
        assert!(config.get("name").is_none());
        assert_eq!(body["schedule"]["type"], "event_driven");
        assert_eq!(
            body["data_filter"]["source_patterns"],
            json!(["device:a:", "device:b:"])
        );
    }

    #[tokio::test]
    async fn create_target_rejects_missing_webhook_url_locally() {
        let client = crate::ApiClient::with_base_url("http://127.0.0.1:9/api");
        let out = create_target(&client, "push-2", "webhook", "{}", "event", "", None)
            .await
            .unwrap();
        assert!(!out.success);
        assert_eq!(out.code.as_deref(), Some("MISSING_URL"));
    }

    #[test]
    fn build_schedule_validates_and_infers_connectivity_events() {
        let explicit = build_schedule(
            "event",
            Some("device_online, device_offline, alert_created"),
            &[],
        )
        .unwrap();
        assert_eq!(
            explicit["event_types"],
            json!(["device_online", "device_offline", "alert_created"])
        );

        let err = build_schedule("event", Some("bogus_event"), &[]).unwrap_err();
        assert_eq!(err.code.as_deref(), Some("INVALID_EVENT_TYPES"));

        let empty_err = build_schedule("event", Some(" , "), &[]).unwrap_err();
        assert_eq!(empty_err.code.as_deref(), Some("INVALID_EVENT_TYPES"));

        let conflict = build_schedule("interval", Some("device_online"), &[]).unwrap_err();
        assert_eq!(conflict.code.as_deref(), Some("INVALID_SCHEDULE"));

        let inferred = build_schedule(
            "event",
            None,
            &[
                "device:cam01:__online".to_string(),
                "device:cam01:__transport_connected".to_string(),
            ],
        )
        .unwrap();
        assert_eq!(
            inferred["event_types"],
            json!([
                "device_metric",
                "extension_output",
                "device_online",
                "device_offline",
                "device_transport_online",
                "device_transport_offline",
            ])
        );
    }
}

#[cfg(test)]
mod honesty_tests {
    use super::*;

    #[tokio::test]
    async fn only_changes_without_sources_errors() {
        let client = crate::ApiClient::with_base_url("http://127.0.0.1:9/api");
        let out = update_target(
            &client,
            "t1",
            None,
            None,
            None,
            None,
            None,
            None,
            Some(true),
            None,
        )
        .await
        .unwrap();
        assert!(!out.success);
        assert_eq!(out.code.as_deref(), Some("MISSING_SOURCES"));
    }

    #[test]
    fn push_created_message_clarifies_outbound_only_boundary() {
        let data = json!({ "id": "p1" });
        let resp = CliResponse::success(data, PUSH_TARGET_CREATED_MSG);
        let msg = resp.message.as_deref().unwrap_or("");
        assert!(msg.contains("OUTBOUND only"), "{msg}");
        assert!(msg.contains("neomind device write-metric"), "{msg}");
    }
}

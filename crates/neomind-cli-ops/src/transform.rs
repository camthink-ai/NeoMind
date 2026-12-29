use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

/// List all transforms with compact summary.
///
/// Returns id, name, scope, and output_prefix per transform.
/// Full JS code is available via `neomind transform get <id>`.
pub async fn list_transforms(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/automations/transforms").await?;

    let transforms = extract_list_array(&data, "transforms");

    let Some(transforms) = transforms else {
        return Ok(CliResponse::success(data, "Transforms listed"));
    };

    let total = transforms.len();
    let summary: Vec<serde_json::Value> = transforms
        .iter()
        .map(|t| {
            let desc = t
                .get("description")
                .and_then(|v| v.as_str())
                .map(|s| truncate_description(s, 160));
            json!({
                "id": t.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                "name": t.get("name").and_then(|v| v.as_str()).unwrap_or("(unnamed)"),
                "description": desc,
                "origin": t.get("origin").cloned().unwrap_or(serde_json::Value::Null),
                "scope": t.get("scope").cloned().unwrap_or(serde_json::Value::Null),
                "output_prefix": t.get("output_prefix").cloned().unwrap_or(serde_json::Value::Null),
                "enabled": t.get("enabled").cloned().unwrap_or(serde_json::Value::Null),
                "execution_count": t.get("execution_count").cloned().unwrap_or(serde_json::Value::Null),
                "last_executed": t.get("last_executed").cloned().unwrap_or(serde_json::Value::Null),
            })
        })
        .collect();

    Ok(CliResponse::success(
        json!({ "total": total, "transforms": summary }),
        format!("{} transform(s) listed", total),
    ))
}

fn truncate_description(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

/// Helper: extract an array from API response, trying common nesting patterns.
fn extract_list_array(data: &serde_json::Value, key: &str) -> Option<Vec<serde_json::Value>> {
    data.as_array()
        .cloned()
        .or_else(|| data.get(key).and_then(|v| v.as_array()).cloned())
        .or_else(|| data.get("data").and_then(|d| d.as_array()).cloned())
        .or_else(|| {
            data.get("data")
                .and_then(|d| d.get(key))
                .and_then(|v| v.as_array())
                .cloned()
        })
}

/// Percent-encode a single URL path segment (RFC 3986 unreserved set) and guard
/// dot-segments (`.` / `..`) so arbitrary transform names never collide with
/// sibling routes, fragments, or query strings.
fn encode_path_segment(s: &str) -> String {
    if s == "." {
        return "%2E".to_string();
    }
    if s == ".." {
        return "%2E%2E".to_string();
    }
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn looks_like_uuid(s: &str) -> bool {
    let bytes = s.as_bytes();
    bytes.len() == 36
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[18] == b'-'
        && bytes[23] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| matches!(i, 8 | 13 | 18 | 23) || b.is_ascii_hexdigit())
}

/// Resolve a transform ID or unique name to its canonical automation ID.
async fn resolve_transform_id(client: &ApiClient, id_or_name: &str) -> Result<String> {
    let trimmed = id_or_name.trim();
    if trimmed.is_empty() {
        anyhow::bail!("Transform ID or name must not be empty.");
    }
    if looks_like_uuid(trimmed) {
        return Ok(trimmed.to_string());
    }
    let Ok(data) = client.get("/automations/transforms").await else {
        return Ok(trimmed.to_string());
    };
    let Some(transforms) = extract_list_array(&data, "transforms") else {
        return Ok(trimmed.to_string());
    };
    for t in &transforms {
        if t.get("id").and_then(|v| v.as_str()) == Some(trimmed) {
            return Ok(trimmed.to_string());
        }
    }
    let exact: Vec<&str> = transforms
        .iter()
        .filter(|t| t.get("name").and_then(|v| v.as_str()) == Some(trimmed))
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()))
        .collect();
    match exact.as_slice() {
        [single] => return Ok((*single).to_string()),
        many if many.len() > 1 => {
            anyhow::bail!(
                "Multiple transforms match name '{}' ({}). Specify the exact transform ID from `neomind transform list`.",
                trimmed,
                many.join(", ")
            );
        }
        _ => {}
    }
    let ci: Vec<&str> = transforms
        .iter()
        .filter(|t| {
            t.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(trimmed))
        })
        .filter_map(|t| t.get("id").and_then(|v| v.as_str()))
        .collect();
    match ci.as_slice() {
        [single] => Ok((*single).to_string()),
        many if many.len() > 1 => anyhow::bail!(
            "Multiple transforms match name '{}' ({}). Specify the exact transform ID from `neomind transform list`.",
            trimmed,
            many.join(", ")
        ),
        _ => {
            // Avoid colliding with static `/automations/transforms` or `/automations/templates` routes.
            if trimmed.eq_ignore_ascii_case("transforms")
                || trimmed.eq_ignore_ascii_case("templates")
            {
                anyhow::bail!(
                    "Transform '{}' not found — check exact ID or name with `neomind transform list`.",
                    trimmed
                );
            }
            Ok(trimmed.to_string())
        }
    }
}

/// Get transform by ID or unique name
pub async fn get_transform(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.get(&format!("/automations/{}", enc)).await?;
    Ok(CliResponse::success(data, "Transform retrieved"))
}

fn transform_executions_message(count: u64) -> String {
    if count == 0 {
        "0 execution record(s) (read-only log — transforms only run when matching devices report new telemetry; to ingest/simulate device telemetry use 'neomind device write-metric <id> --data ...')".to_string()
    } else {
        format!("{} execution record(s) (read-only log)", count)
    }
}

fn transform_created_message(transform_id: &str) -> String {
    format!(
        "Transform created (passive — runs automatically only on new device telemetry; inspect past runs with read-only 'neomind transform executions {}'. For simulating/reporting device data, use 'neomind device write-metric').",
        transform_id
    )
}

/// Recent execution records of a transform (status / error / output summary).
pub async fn get_transform_executions(
    client: &ApiClient,
    id: &str,
    limit: Option<usize>,
) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let lim = limit.unwrap_or(10);
    let data = client
        .get(&format!("/automations/{}/executions?limit={}", enc, lim))
        .await?;
    let count = data
        .get("count")
        .or_else(|| data.get("data").and_then(|d| d.get("count")))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Ok(CliResponse::success(
        data,
        transform_executions_message(count),
    ))
}

/// Parse scope string to JSON matching API's TransformScope serde format.
///
/// Accepted forms:
/// - `"global"` → `"global"`
/// - `"device_type:TH"` → `{"device_type": "TH"}`
/// - `"device:TH_8f072f7d"` → `{"device": "TH_8f072f7d"}`
///
/// Bare `"device"` / `"device_type"` (no id after `:`) are rejected — that
/// pattern burned an entire eval case wall-clock on Spark overnight
/// (NM-322 `sr-clear-transform[zh]`): the model kept mutating `--code`
/// while the opaque API deserialize error never named the bad scope.
fn parse_transform_scope(scope: &str) -> Result<serde_json::Value, String> {
    let s = scope.trim();
    if s.is_empty() {
        return Err(
            "Invalid --scope (empty). Use `global`, `device:<device_id>`, or `device_type:<type>`."
                .to_string(),
        );
    }
    if s.eq_ignore_ascii_case("global") {
        return Ok(json!("global"));
    }
    if let Some((prefix, rest)) = s.split_once(':') {
        if prefix.eq_ignore_ascii_case("device_type") {
            if rest.is_empty() {
                return Err(
                    "Invalid --scope `device_type:` (missing type). Example: --scope device_type:ne101_camera."
                        .to_string(),
                );
            }
            return Ok(json!({ "device_type": rest }));
        }
        if prefix.eq_ignore_ascii_case("device") {
            if rest.is_empty() {
                return Err(
                    "Invalid --scope `device:` (missing device id). Example: --scope device:sensor-001."
                        .to_string(),
                );
            }
            return Ok(json!({ "device": rest }));
        }
    }
    // Overnight wedge: `--scope device` / `--scope device_type` with no id.
    if s.eq_ignore_ascii_case("device") || s.eq_ignore_ascii_case("device_type") {
        return Err(format!(
            "Invalid --scope `{s}`. Bare `{s}` is not a scope — use `device:<device_id>` \
             (e.g. --scope device:sensor-001), `device_type:<type>`, or `global`. \
             Do not keep rewriting --code for this error; fix --scope first."
        ));
    }
    Err(format!(
        "Invalid --scope `{s}`. Expected `global`, `device:<device_id>`, or `device_type:<type>`."
    ))
}

fn invalid_scope_response(err: String) -> CliResponse {
    CliResponse::error_with_suggestion(
        err,
        "INVALID_SCOPE",
        "Fix --scope to one of: global | device:<id> | device_type:<type>. \
         Example: neomind transform create --name batt100 --scope device:sensor-001 \
         --code \"return input.battery * 100\" --output-prefix thousands",
    )
}

#[derive(Debug, PartialEq, Eq)]
enum DeviceScopeResolution {
    ExactId,
    UniqueMatch(String),
    Ambiguous(Vec<String>),
    NoMatch,
}

fn resolve_device_name_in_list(
    candidate: &str,
    devices: &[serde_json::Value],
) -> DeviceScopeResolution {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return DeviceScopeResolution::NoMatch;
    }
    if devices.iter().any(|d| {
        d.get("device_id")
            .or_else(|| d.get("id"))
            .and_then(|v| v.as_str())
            .is_some_and(|id| id == trimmed)
    }) {
        return DeviceScopeResolution::ExactId;
    }
    let matches: Vec<String> = devices
        .iter()
        .filter(|d| {
            d.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| n.trim().eq_ignore_ascii_case(trimmed))
        })
        .filter_map(|d| {
            d.get("device_id")
                .or_else(|| d.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(String::from)
        })
        .collect();
    match matches.len() {
        0 => DeviceScopeResolution::NoMatch,
        1 => DeviceScopeResolution::UniqueMatch(matches.into_iter().next().unwrap()),
        _ => DeviceScopeResolution::Ambiguous(matches),
    }
}

async fn resolve_device_scope(
    client: &ApiClient,
    scope_json: serde_json::Value,
) -> std::result::Result<(serde_json::Value, Option<String>), CliResponse> {
    let Some(candidate) = scope_json
        .get("device")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
    else {
        return Ok((scope_json, None));
    };
    let Ok(data) = client.get("/devices?limit=1000").await else {
        return Ok((scope_json, None));
    };
    let Some(devices) = extract_list_array(&data, "devices") else {
        return Ok((scope_json, None));
    };
    match resolve_device_name_in_list(&candidate, &devices) {
        DeviceScopeResolution::UniqueMatch(real_id) => {
            let note = format!(
                "Resolved device name '{}' -> device_id '{}'.",
                candidate, real_id
            );
            Ok((json!({ "device": real_id }), Some(note)))
        }
        DeviceScopeResolution::Ambiguous(ids) => Err(CliResponse::error(
            format!(
                "Device name '{}' matches multiple devices ({}). Specify the exact device_id via `--scope device:<device_id>`.",
                candidate,
                ids.join(", ")
            ),
            "AMBIGUOUS_DEVICE_NAME",
        )),
        DeviceScopeResolution::ExactId | DeviceScopeResolution::NoMatch => Ok((scope_json, None)),
    }
}

/// Create a new transform
#[allow(clippy::too_many_arguments)]
pub async fn create_transform(
    client: &ApiClient,
    name: &str,
    scope: &str,
    js_code: &str,
    output_prefix: Option<&str>,
    description: Option<&str>,
    enabled: Option<bool>,
    origin: Option<&str>,
) -> Result<CliResponse> {
    let raw_scope_json = match parse_transform_scope(scope) {
        Ok(v) => v,
        Err(e) => return Ok(invalid_scope_response(e)),
    };
    let (scope_json, scope_note) = match resolve_device_scope(client, raw_scope_json).await {
        Ok(res) => res,
        Err(resp) => return Ok(resp),
    };
    let definition = json!({
        "scope": scope_json,
        "js_code": js_code,
        "output_prefix": output_prefix.unwrap_or("transform"),
    });
    let mut body = json!({
        "name": name,
        "description": description.unwrap_or(""),
        "enabled": enabled.unwrap_or(true),
        "type": "transform",
        "definition": definition,
    });
    if let Some(o) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        body["origin"] = json!(o);
    }
    let data = client.post("/automations", &body).await?;
    let transform_id = data
        .get("automation")
        .or_else(|| data.get("data").and_then(|d| d.get("automation")))
        // The create response carries the id directly under `automation`
        // ({"automation":{"id":...}}); the metadata path was legacy. Prefer
        // both before giving up — "unknown" in the success hint sent users
        // (and models) to `transform executions unknown`.
        .and_then(|a| {
            a.get("id").and_then(|v| v.as_str()).or_else(|| {
                a.get("metadata")
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
            })
        })
        .unwrap_or("unknown")
        .to_string();
    let base_msg = transform_created_message(&transform_id);
    let msg = match scope_note {
        Some(note) => format!("{note} {base_msg}"),
        None => base_msg,
    };
    Ok(CliResponse::success(data, msg))
}

/// Update transform
#[allow(clippy::too_many_arguments)]
pub async fn update_transform(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
    js_code: Option<&str>,
    scope: Option<&str>,
    output_prefix: Option<&str>,
    enabled: Option<bool>,
    origin: Option<&str>,
) -> Result<CliResponse> {
    let mut definition = json!({});
    let mut scope_note = None;
    if let Some(code) = js_code {
        definition["js_code"] = json!(code);
    }
    if let Some(s) = scope {
        let raw_scope_json = match parse_transform_scope(s) {
            Ok(v) => v,
            Err(e) => return Ok(invalid_scope_response(e)),
        };
        let (resolved_scope, note) = match resolve_device_scope(client, raw_scope_json).await {
            Ok(res) => res,
            Err(resp) => return Ok(resp),
        };
        definition["scope"] = resolved_scope;
        scope_note = note;
    }
    if let Some(op) = output_prefix {
        definition["output_prefix"] = json!(op);
    }
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(d) = description {
        body["description"] = json!(d);
    }
    if let Some(e) = enabled {
        body["enabled"] = json!(e);
    }
    if let Some(o) = origin.map(str::trim).filter(|s| !s.is_empty()) {
        body["origin"] = json!(o);
    }
    if definition
        .as_object()
        .map(|o| !o.is_empty())
        .unwrap_or(false)
    {
        body["definition"] = definition;
    }
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.put(&format!("/automations/{}", enc), &body).await?;
    let msg = match scope_note {
        Some(note) => format!("{note} Transform updated"),
        None => "Transform updated".to_string(),
    };
    Ok(CliResponse::success(data, msg))
}

/// Delete transform
pub async fn delete_transform(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    client.delete(&format!("/automations/{}", enc)).await?;
    Ok(CliResponse::success(
        json!({ "id": resolved }),
        "Transform deleted",
    ))
}

/// Enable a transform (unified form, equivalent to `update <id> --enabled true`).
pub async fn enable_transform(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let body = json!({ "enabled": true });
    let data = client.put(&format!("/automations/{}", enc), &body).await?;
    Ok(CliResponse::success(data, "Transform enabled"))
}

/// Disable a transform (unified form, equivalent to `update <id> --enabled false`).
pub async fn disable_transform(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id).await?;
    let enc = encode_path_segment(&resolved);
    let body = json!({ "enabled": false });
    let data = client.put(&format!("/automations/{}", enc), &body).await?;
    Ok(CliResponse::success(data, "Transform disabled"))
}

/// List virtual metrics from transforms
pub async fn list_virtual_metrics(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/automations/transforms/metrics").await?;
    Ok(CliResponse::success(data, "Virtual metrics listed"))
}

/// Extract `js_code` from a `GET /automations/{id}` response.
pub fn extract_transform_js_code(data: &serde_json::Value) -> Option<&str> {
    [
        "/automation/definition/js_code",
        "/data/automation/definition/js_code",
        "/definition/js_code",
        "/data/definition/js_code",
        "/automation/js_code",
        "/js_code",
    ]
    .iter()
    .filter_map(|ptr| data.pointer(ptr).and_then(|v| v.as_str()))
    .map(str::trim)
    .find(|s| !s.is_empty())
}

/// Test transform code
pub async fn test_transform_code(
    client: &ApiClient,
    code: &str,
    input_data: serde_json::Value,
) -> Result<CliResponse> {
    let body = json!({
        "code": code,
        "input_data": input_data,
    });
    let data = client
        .post("/automations/transforms/test-code", &body)
        .await?;
    Ok(CliResponse::success(data, "Transform code tested"))
}

/// Fetch an existing transform by ID or unique name and test its saved `js_code`.
pub async fn test_existing_transform(
    client: &ApiClient,
    id_or_name: &str,
    input_data: serde_json::Value,
) -> Result<CliResponse> {
    let resolved = resolve_transform_id(client, id_or_name).await?;
    let enc = encode_path_segment(&resolved);
    let data = client.get(&format!("/automations/{}", enc)).await?;
    let code = extract_transform_js_code(&data).ok_or_else(|| {
        anyhow::anyhow!(
            "Transform '{}' has no js_code to test — pass --code '<JS>' explicitly.",
            id_or_name
        )
    })?;
    test_transform_code(client, code, input_data).await
}

/// List transform data sources
pub async fn list_transform_data_sources(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/automations/transforms/data-sources").await?;
    Ok(CliResponse::success(data, "Transform data sources listed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_scope_accepts_global_device_and_device_type() {
        assert_eq!(parse_transform_scope("global").unwrap(), json!("global"));
        assert_eq!(
            parse_transform_scope("device:sensor-001").unwrap(),
            json!({ "device": "sensor-001" })
        );
        assert_eq!(
            parse_transform_scope("device_type:ne101_camera").unwrap(),
            json!({ "device_type": "ne101_camera" })
        );
        // Prefix case is ignored; id casing is preserved.
        assert_eq!(
            parse_transform_scope("Device:sensor-001").unwrap(),
            json!({ "device": "sensor-001" })
        );
        assert_eq!(
            parse_transform_scope("DEVICE_TYPE:Ne101_Camera").unwrap(),
            json!({ "device_type": "Ne101_Camera" })
        );
    }

    #[test]
    fn parse_scope_rejects_bare_device_overnight_wedge() {
        // Positive: overnight failure mode must be caught before API.
        let err = parse_transform_scope("device").unwrap_err();
        assert!(err.contains("Bare `device`"), "{err}");
        assert!(
            err.contains("device:sensor-001") || err.contains("device:<"),
            "{err}"
        );

        let err2 = parse_transform_scope("device_type").unwrap_err();
        assert!(err2.contains("Bare `device_type`"), "{err2}");
    }

    #[test]
    fn parse_scope_rejects_empty_suffix_and_unknown() {
        assert!(
            parse_transform_scope("device:")
                .unwrap_err()
                .contains("missing")
        );
        assert!(
            parse_transform_scope("device_type:")
                .unwrap_err()
                .contains("missing")
        );
        assert!(
            parse_transform_scope("fleet")
                .unwrap_err()
                .contains("Expected")
        );
        assert!(parse_transform_scope("").unwrap_err().contains("empty"));
    }

    #[test]
    fn extract_transform_js_code_handles_nested_and_missing_shapes() {
        let wrapped = json!({
            "automation": {
                "id": "t1",
                "definition": { "js_code": "return input * 2;" }
            }
        });
        assert_eq!(
            extract_transform_js_code(&wrapped),
            Some("return input * 2;")
        );

        let data_wrapped = json!({
            "data": {
                "definition": { "js_code": "  return input + 1;  " }
            }
        });
        assert_eq!(
            extract_transform_js_code(&data_wrapped),
            Some("return input + 1;")
        );

        let direct = json!({ "definition": { "js_code": "return 42;" } });
        assert_eq!(extract_transform_js_code(&direct), Some("return 42;"));

        let empty_or_missing = json!({ "automation": { "definition": { "js_code": "   " } } });
        assert_eq!(extract_transform_js_code(&empty_or_missing), None);
        assert_eq!(extract_transform_js_code(&json!({})), None);
    }

    #[test]
    fn transform_messages_clarify_passive_and_readonly_semantics() {
        let zero = transform_executions_message(0);
        assert!(zero.contains("read-only log"), "{zero}");
        assert!(zero.contains("neomind device write-metric"), "{zero}");

        let nonzero = transform_executions_message(3);
        assert!(nonzero.contains("3 execution record(s)"), "{nonzero}");
        assert!(nonzero.contains("read-only log"), "{nonzero}");

        let created = transform_created_message("tf-123");
        assert!(created.contains("passive"), "{created}");
        assert!(
            created.contains("read-only 'neomind transform executions tf-123'"),
            "{created}"
        );
        assert!(created.contains("neomind device write-metric"), "{created}");
    }

    #[test]
    fn truncate_description_handles_short_and_multibyte_strings() {
        assert_eq!(truncate_description("short", 160), "short");
        let long_zh = "猫".repeat(165);
        let truncated = truncate_description(&long_zh, 160);
        assert!(truncated.ends_with("..."));
        assert_eq!(truncated.chars().count(), 163);
    }

    #[test]
    fn resolve_device_name_in_list_matches_unique_name_only() {
        let devices = vec![
            json!({ "device_id": "9999", "name": "1010" }),
            json!({ "device_id": "dup1", "name": "CamA" }),
            json!({ "device_id": "dup2", "name": "cama" }),
        ];
        // Exact ID stays untouched (ExactId)
        assert_eq!(
            resolve_device_name_in_list("9999", &devices),
            DeviceScopeResolution::ExactId
        );
        // Unique display name resolves to device_id
        assert_eq!(
            resolve_device_name_in_list("1010", &devices),
            DeviceScopeResolution::UniqueMatch("9999".to_string())
        );
        // Ambiguous returns candidate IDs; unknown returns NoMatch
        assert_eq!(
            resolve_device_name_in_list("CamA", &devices),
            DeviceScopeResolution::Ambiguous(vec!["dup1".to_string(), "dup2".to_string()])
        );
        assert_eq!(
            resolve_device_name_in_list("missing", &devices),
            DeviceScopeResolution::NoMatch
        );
    }

    #[tokio::test]
    async fn resolve_device_scope_requests_limit_1000_and_errors_on_ambiguity() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let body = json!({
            "success": true,
            "data": {
                "devices": [
                    { "device_id": "d1", "name": "DupCam" },
                    { "device_id": "d2", "name": "dupcam" }
                ]
            }
        })
        .to_string();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
            req
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let err = super::resolve_device_scope(&client, json!({ "device": "DupCam" }))
            .await
            .expect_err("ambiguous name must fail");
        assert!(!err.success);
        let err_text = err.error.unwrap_or_default();
        assert!(
            err_text.contains("d1") && err_text.contains("d2"),
            "{err_text}"
        );

        let req = server.await.unwrap();
        assert!(
            req.starts_with("GET /api/devices?limit=1000 "),
            "expected limit=1000 query, got: {req}"
        );
    }
}

use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use base64::Engine;
use serde_json::json;
use std::collections::BTreeMap;

/// Maximum devices before skipping metric enrichment (token budget protection).
const MAX_DEVICES_FOR_ENRICHMENT: usize = 50;
/// Maximum devices shown per type group before truncation (large payloads
/// are safely slimmed into `$cached:` digests downstream by the agent).
const MAX_DEVICES_PER_TYPE: usize = 500;

/// List devices grouped by type with metric schema and example values.
///
/// Internal flow:
/// 1. GET /devices → device list
/// 2. Group by `device_type` field
/// 3. For each group, pick 1 online device as example
/// 4. GET /devices/{id}/current for each example (parallel)
/// 5. Build grouped response
pub async fn list_devices(
    client: &ApiClient,
    device_type: Option<&str>,
    status: Option<&str>,
    summary: bool,
) -> Result<CliResponse> {
    let mut path = "/devices?limit=500".to_string();
    if let Some(dt) = device_type {
        path.push_str(&format!("&device_type={}", dt));
    }
    if let Some(s) = status {
        path.push_str(&format!("&status={}", s));
    }
    let data = client.get(&path).await?;

    // Extract device array from API response
    let devices = extract_device_array(&data);
    let returned = devices.len();
    // Prefer server pagination.total — never pretend returned==total when capped.
    let total = data
        .get("pagination")
        .and_then(|p| p.get("total"))
        .and_then(|v| v.as_u64())
        .map(|n| n as usize)
        .unwrap_or(returned);
    let truncated = returned < total;

    if total == 0 && returned == 0 {
        let available_types = if let Some(filter_dt) = device_type {
            let all_types = if let Ok(all_data) = client.get("/devices?limit=500").await {
                extract_unique_device_types(&extract_device_array(&all_data))
            } else {
                Vec::new()
            };
            all_types
                .into_iter()
                .filter(|dt| !dt.eq_ignore_ascii_case(filter_dt))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let mut payload = json!({
            "summary": {
                "total": 0,
                "returned": 0,
                "truncated": false,
                "enrichment_skipped": false,
                "online": 0,
                "offline": 0,
                "type_count": 0
            },
            "types": [],
            "ungrouped": []
        });
        let msg = if let Some(filter_dt) = device_type
            && !available_types.is_empty()
        {
            payload["available_device_types"] = json!(available_types);
            let hint = format!(
                "No devices matched --device-type '{}'. Available device_type values: {}.",
                filter_dt,
                available_types.join(", ")
            );
            payload["hint"] = json!(hint);
            hint
        } else {
            "No devices found".to_string()
        };
        return Ok(CliResponse::success(payload, msg));
    }

    // Single online口径: status == "online" (same as per-type group counts).
    let online_count = devices.iter().filter(|d| device_is_online(d)).count();
    let offline_count = returned.saturating_sub(online_count);

    // Group by device_type
    let mut typed_groups: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
    let mut ungrouped_devices: Vec<serde_json::Value> = Vec::new();

    for device in &devices {
        match device
            .get("device_type")
            .or_else(|| device.get("type"))
            .and_then(|v| v.as_str())
        {
            Some(dt) if !dt.is_empty() => {
                typed_groups
                    .entry(dt.to_string())
                    .or_default()
                    .push(device.clone());
            }
            _ => {
                ungrouped_devices.push(device.clone());
            }
        }
    }

    let enrichment_skipped = returned > MAX_DEVICES_FOR_ENRICHMENT;

    // Optional compact output: counts only, no per-device payload.
    if summary {
        let type_count = typed_groups.len() + usize::from(!ungrouped_devices.is_empty());
        return Ok(CliResponse::success(
            json!({
                "summary": {
                    "total": total,
                    "returned": returned,
                    "truncated": truncated,
                    "enrichment_skipped": enrichment_skipped,
                    "online": online_count,
                    "offline": offline_count,
                    "type_count": type_count,
                },
                "note": "summary only; run without --summary for device IDs and details",
            }),
            format!("{total} devices ({online_count} online on this page of {returned})"),
        ));
    }

    // Enrich with example metrics if within budget
    let enrich = !enrichment_skipped;

    // Build type groups
    let mut types_response = Vec::new();
    if enrich {
        // Collect example device IDs for parallel fetch
        let example_ids: Vec<(String, String)> = typed_groups
            .iter()
            .filter_map(|(type_name, devs)| {
                // Pick first online device as example
                let example = devs
                    .iter()
                    .find(|d| device_is_online(d))
                    .or_else(|| devs.first())?;
                let id = extract_device_id(example)?;
                Some((type_name.clone(), id))
            })
            .collect();

        // Fetch example metrics (sequential, types are few)
        let example_results = fetch_examples(client, &example_ids).await;

        for (type_name, devs) in &typed_groups {
            let (field_names, command_names) = if let Some(example_id) = example_ids
                .iter()
                .find(|(t, _)| t == type_name)
                .map(|(_, id)| id.as_str())
                && let Some(metrics) = example_results.get(example_id)
            {
                build_example(metrics)
            } else {
                (json!([]), json!([]))
            };
            types_response.push(build_type_group_entry(
                type_name,
                devs,
                command_names,
                field_names,
            ));
        }
    } else {
        // Too many devices — skip enrichment, just return groups
        for (type_name, devs) in &typed_groups {
            types_response.push(build_type_group_entry(
                type_name,
                devs,
                json!([]),
                json!([]),
            ));
        }
    }

    // Surface active online and controllable device types first so stale offline
    // types never bury live devices in large inventories.
    types_response.sort_by(|a, b| {
        let online_a = a.get("online").and_then(|v| v.as_u64()).unwrap_or(0);
        let online_b = b.get("online").and_then(|v| v.as_u64()).unwrap_or(0);
        let has_cmds_a = a
            .get("command_fields")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty());
        let has_cmds_b = b
            .get("command_fields")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| !arr.is_empty());
        let name_a = a.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let name_b = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
        online_b
            .cmp(&online_a)
            .then_with(|| has_cmds_b.cmp(&has_cmds_a))
            .then_with(|| name_a.cmp(name_b))
    });

    // Build ungrouped entries (same 4-state fields as typed list)
    let ungrouped_response: Vec<serde_json::Value> =
        ungrouped_devices.iter().map(compact_device_entry).collect();

    let mut response = json!({
        "summary": {
            "total": total,
            "returned": returned,
            "truncated": truncated,
            "enrichment_skipped": enrichment_skipped,
            "online": online_count,
            "offline": offline_count,
            "type_count": typed_groups.len(),
        },
        "types": types_response,
        "ungrouped": ungrouped_response,
    });
    if truncated {
        response["skipped_reason"] = json!(format!(
            "page returned {returned} of {total}; filter with --device-type / --status or page via API"
        ));
    }
    if enrichment_skipped {
        response["enrichment_note"] = json!(format!(
            "metric_fields skipped for >{MAX_DEVICES_FOR_ENRICHMENT} devices on this page; use device get <id>"
        ));
    }

    Ok(CliResponse::success(response, "Devices listed"))
}

/// Collect up to 20 online device IDs for a type group (most recently seen first).
fn collect_online_device_ids(devs: &[serde_json::Value]) -> Vec<String> {
    let mut online: Vec<&serde_json::Value> = devs.iter().filter(|d| device_is_online(d)).collect();
    online.sort_by(
        |a, b| match (device_last_seen_epoch_ms(a), device_last_seen_epoch_ms(b)) {
            (Some(ta), Some(tb)) => tb.cmp(&ta),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        },
    );
    online
        .into_iter()
        .filter_map(extract_device_id)
        .take(20)
        .collect()
}

/// Build a single `types[]` group object with `online_ids`, `command_fields`, and
/// `devices` ordered ahead of `metric_fields`.
fn build_type_group_entry(
    type_name: &str,
    devs: &[serde_json::Value],
    command_names: serde_json::Value,
    field_names: serde_json::Value,
) -> serde_json::Value {
    let group_online = devs.iter().filter(|d| device_is_online(d)).count();
    let mut obj = serde_json::Map::new();
    obj.insert("type".to_string(), json!(type_name));
    obj.insert("online".to_string(), json!(group_online));
    obj.insert("offline".to_string(), json!(devs.len() - group_online));
    if group_online > 0 {
        obj.insert(
            "online_ids".to_string(),
            json!(collect_online_device_ids(devs)),
        );
    }
    obj.insert("command_fields".to_string(), command_names);
    obj.insert("devices".to_string(), build_device_list(devs));
    obj.insert("metric_fields".to_string(), field_names);
    serde_json::Value::Object(obj)
}

/// Unified online check — must match per-type `group_online` counting.
fn device_is_online(d: &serde_json::Value) -> bool {
    d.get("status").and_then(|v| v.as_str()) == Some("online")
}

/// Compact list entry with 4-state connection fields (additive).
fn compact_device_entry(d: &serde_json::Value) -> serde_json::Value {
    let id = extract_device_id(d).unwrap_or_default();
    let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let dev_status = d
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    json!({
        "id": id,
        "name": name,
        "status": dev_status,
        "online": d.get("online").cloned().unwrap_or(serde_json::Value::Null),
        "transport_connected": d.get("transport_connected").cloned().unwrap_or(serde_json::Value::Null),
        "last_seen": d.get("last_seen").cloned().unwrap_or(serde_json::Value::Null),
        "effective_offline_timeout_secs": d.get("effective_offline_timeout_secs").cloned().unwrap_or(serde_json::Value::Null),
    })
}

/// Fetch example metrics for multiple devices sequentially.
/// Types are typically 2-5, so sequential is fast enough.
async fn fetch_examples(
    client: &ApiClient,
    ids: &[(String, String)],
) -> BTreeMap<String, serde_json::Value> {
    let mut map = BTreeMap::new();
    for (_, id) in ids {
        match client.get(&format!("/devices/{}/current", id)).await {
            Ok(data) => {
                map.insert(id.clone(), data);
            }
            Err(_) => continue,
        }
    }
    map
}

/// Sanitize a metric value for LLM consumption.
/// Truncates long non-binary strings to avoid wasting tokens.
///
/// **Image / binary payloads are passed through UNTRUNCATED, regardless of
/// caller.** A char-truncated base64 or image URL is useless garbage — it
/// can't be decoded, analyzed, or followed. The agent's streaming slim layer
/// (`LargeDataCache`) turns large payloads into `$cached:` refs that the
/// `vision` tool resolves back to the full bytes; terminal callers can scope
/// with `--metric`.
///
/// This check is **data-type-based, not env-based.** The previous
/// `NEOMIND_JSON`-gated passthrough silently failed across in-process
/// dispatch, subprocess, and nested (e.g. `python → neomind`) call chains,
/// truncating `device get --metric image_data` to 60 chars and starving the
/// `$cached` mechanism (`<truncated, 42307 bytes total>` → vision sees
/// nothing). Detecting by content is reliable in every call chain.
fn sanitize_metric_value(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => {
            // Never truncate image / binary data — see doc comment above.
            if is_image_value(s) || looks_like_base64_blob(s) {
                return val.clone();
            }
            // Non-image long string: truncate so a terminal isn't flooded.
            if s.len() > 80 {
                let prefix = &s[..s.floor_char_boundary(60)];
                json!(format!(
                    "{}... <truncated, {} bytes total>",
                    prefix,
                    s.len()
                ))
            } else {
                val.clone()
            }
        }
        _ => val.clone(),
    }
}

/// Heuristic: a long string made purely of the base64 alphabet (no
/// whitespace, punctuation, or multi-byte text) is almost certainly raw
/// binary (image/audio/etc.) emitted without a `data:` prefix — e.g. some
/// device firmwares send NE301 `image_data` as bare base64. Like image URLs,
/// these must not be char-truncated.
fn looks_like_base64_blob(s: &str) -> bool {
    s.len() > 512
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// Resolve the payload root for a `/devices/{id}/current` JSON value — supports
/// both unwrapped payloads (`{device, metrics, commands}`) and legacy wrapped
/// envelopes (`{data: {device, metrics, commands}}`).
fn device_current_root_mut(val: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
    if val.get("metrics").is_some() || val.get("commands").is_some() || val.get("device").is_some()
    {
        Some(val)
    } else {
        val.get_mut("data")
    }
}

/// Sanitize the full /devices/{id}/current response to truncate binary metric values.
/// Converts inline `data:image/...;base64,...` data URLs AND bare base64 image blobs
/// (e.g. EK410's 161KB `frame_preview_b64` BMP) to `/api/images/` file URLs so the
/// agent gets a short URL and never floods tool output before `commands`.
fn sanitize_device_current(data: &serde_json::Value, device_id: &str) -> serde_json::Value {
    let mut result = data.clone();
    // Navigate to metrics and sanitize each metric's value
    if let Some(m) = device_current_root_mut(&mut result)
        .and_then(|root| root.get_mut("metrics"))
        .and_then(|v| v.as_object_mut())
    {
        for (name, info) in m.iter_mut() {
            if let Some(obj) = info.as_object_mut() {
                if let Some(val) = obj.get_mut("value") {
                    *val = sanitize_metric_value(val);
                    // Materialize both `data:image/...;base64,...` and bare base64
                    // image blobs (BMP/PNG/JPEG/GIF/WebP) as `/api/images/...` files
                    // so the agent gets a compact URL instead of 160KB of base64.
                    if let Some(s) = val.as_str()
                        && let Some(url) = materialize_data_url(s, device_id, name)
                            .or_else(|| materialize_bare_base64_image(s, device_id, name))
                    {
                        *val = json!(url);
                    }
                }
                compact_metric_entry_fields(name, obj);
            }
        }
        reorder_metrics_image_first(m);
    }
    // CLI discovery must match the invoke input contract. Raw API
    // `/devices/:id/current` still returns full protocol defs (samples /
    // payload_template) for the web UI; this projection keeps name /
    // description / param defs + params_example, plus a structured
    // `shell_example` `{command, params}` matching `extension commands --search`.
    project_commands_for_cli(&mut result, device_id);
    // Ensure key order is always `device` -> `commands` -> `metrics` (preserve_order
    // is enabled workspace-wide) so command definitions are never buried behind large
    // metric lists or truncated by `head`/byte-budget slices.
    reorder_device_current_keys(&mut result);
    result
}

/// Strip redundant/empty boilerplate keys from each metric entry in `device get`
/// / `device latest` so large telemetry objects fit comfortably in LLM context
/// without needing brittle `head`/`tail` pipes.
fn compact_metric_entry_fields(
    metric_key: &str,
    obj: &mut serde_json::Map<String, serde_json::Value>,
) {
    if obj.get("name").and_then(|v| v.as_str()) == Some(metric_key) {
        obj.shift_remove("name");
    }
    if obj
        .get("unit")
        .is_some_and(|v| v.is_null() || v.as_str() == Some(""))
    {
        obj.shift_remove("unit");
    }
    if obj.get("is_virtual").and_then(|v| v.as_bool()) == Some(false) {
        obj.shift_remove("is_virtual");
    }
}

fn metric_is_non_empty_for_sort(val: Option<&serde_json::Value>) -> bool {
    match val {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Array(a)) => !a.is_empty(),
        Some(serde_json::Value::Object(m)) => !m.is_empty(),
        _ => true,
    }
}

fn metric_is_image_priority(info: &serde_json::Value) -> bool {
    info.get("value")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.starts_with("/api/images/") || is_image_value(s))
}

/// Sort `metrics` deterministically so image metrics appear FIRST, followed by
/// populated metrics alphabetically, and empty/null metrics last.
fn reorder_metrics_image_first(metrics: &mut serde_json::Map<String, serde_json::Value>) {
    let mut entries: Vec<(String, serde_json::Value)> =
        std::mem::take(metrics).into_iter().collect();
    entries.sort_by(|(ka, va), (kb, vb)| {
        let rank = |v: &serde_json::Value| -> u8 {
            if metric_is_image_priority(v) {
                0
            } else if metric_is_non_empty_for_sort(v.get("value")) {
                1
            } else {
                2
            }
        };
        rank(va).cmp(&rank(vb)).then_with(|| ka.cmp(kb))
    });
    for (k, v) in entries {
        metrics.insert(k, v);
    }
}

/// Reorder top-level keys of a `/devices/{id}/current` payload so `device` and
/// `commands` always appear BEFORE `metrics`.
fn reorder_device_current_keys(data: &mut serde_json::Value) {
    let Some(obj) = device_current_root_mut(data).and_then(|r| r.as_object_mut()) else {
        return;
    };
    let mut ordered = serde_json::Map::with_capacity(obj.len());
    for priority_key in ["device", "commands"] {
        if let Some(v) = obj.shift_remove(priority_key) {
            ordered.insert(priority_key.to_string(), v);
        }
    }
    // Preserve any remaining non-metrics metadata keys before metrics
    let metrics_val = obj.shift_remove("metrics");
    for (k, v) in std::mem::take(obj) {
        ordered.insert(k, v);
    }
    if let Some(m) = metrics_val {
        ordered.insert("metrics".to_string(), m);
    }
    *obj = ordered;
}

/// Project `commands` to the invoke input contract for CLI/agent use.
fn project_commands_for_cli(data: &mut serde_json::Value, device_id: &str) {
    let Some(commands) = device_current_root_mut(data)
        .and_then(|root| root.get_mut("commands"))
        .and_then(|v| v.as_array_mut())
    else {
        return;
    };
    for cmd in commands.iter_mut() {
        *cmd = project_one_command_for_cli(cmd, device_id);
    }
}

fn project_one_command_for_cli(cmd: &serde_json::Value, device_id: &str) -> serde_json::Value {
    match serde_json::from_value::<neomind_devices::CommandDefinition>(cmd.clone()) {
        Ok(def) => {
            let spec = neomind_devices::command_validation::command_spec_from_definition(&def);
            let mut proj = neomind_devices::command_validation::invoke_projection(&spec);
            attach_device_shell_example(&mut proj, device_id, &spec.name);
            proj
        }
        Err(_) => {
            // Fall back to a minimal name/description/parameters slice when the
            // payload is not a full CommandDefinition — never invent samples.
            let name = cmd
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mut proj = json!({
                "name": name,
                "description": cmd.get("description").cloned().unwrap_or(json!("")),
                "parameters": cmd.get("parameters").cloned().unwrap_or(json!([])),
            });
            if !name.is_empty() {
                attach_device_shell_example(&mut proj, device_id, &name);
            }
            proj
        }
    }
}

/// POSIX single-quote an argument for the shell tokenizer / `/bin/sh`.
///
/// Embedded `'` become `'\''` so a verbatim paste through the agent shell
/// tokenizer (and real shells) yields `s` byte-identical.
pub fn shell_single_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for c in s.chars() {
        if c == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// Structured shell tool example `{command, params}` for `device control`.
///
/// Matches `extension commands --search` so every model-facing discovery path
/// teaches one canonical quote-free invocation shape. Returns `None` when
/// `params` is not a JSON object — callers omit `shell_example` rather than
/// invent a broken one.
pub fn device_control_shell_example(
    device_id: &str,
    cmd_name: &str,
    params: &serde_json::Value,
) -> Option<serde_json::Value> {
    let contract =
        neomind_core::command_contract::find_domain_command_contract("device", "control")?;
    if contract.validate_primary_json(params).is_err() {
        return None;
    }
    let command = format!("neomind device control {device_id} {cmd_name}");
    let effective_params = if params.as_object().is_some_and(|m| m.is_empty()) {
        None
    } else {
        Some(params)
    };
    Some(neomind_core::command_contract::build_structured_shell_example(&command, effective_params))
}

/// Terminal CLI string example `neomind device control <id> <cmd> --params '<JSON>'`.
/// Retained for human terminal compatibility / quoting round-trip checks.
pub fn device_control_cli_example(
    device_id: &str,
    cmd_name: &str,
    params: &serde_json::Value,
) -> Option<String> {
    if !params.is_object() {
        return None;
    }
    let json = serde_json::to_string(params).ok()?;
    Some(format!(
        "neomind device control {device_id} {cmd_name} --params {}",
        shell_single_quote(&json)
    ))
}

/// Attach `shell_example` only when a validated `params_example` is present.
fn attach_device_shell_example(proj: &mut serde_json::Value, device_id: &str, cmd_name: &str) {
    let Some(params) = proj.get("params_example").cloned() else {
        return;
    };
    let Some(example) = device_control_shell_example(device_id, cmd_name, &params) else {
        return;
    };
    if let Some(map) = proj.as_object_mut() {
        map.insert("shell_example".into(), example);
    }
}

/// Validate a single path segment used when materializing image data URLs.
/// Strictly allows `[A-Za-z0-9._-]`, non-empty, no `..`, and no leading `.`.
fn is_safe_image_path_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment.starts_with('.')
        && !segment.contains("..")
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// If `s` is a `data:image/...;base64,...` data URL, save the decoded bytes
/// to `data/images/{device_id}/{metric_name}/{timestamp}.{ext}` and return the
/// `/api/images/...` URL. Returns `None` for non-data-URL values or if the
/// file write fails (caller falls back to the original value).
///
/// This completes the v0.9.6 base64→URL migration at the CLI layer: the agent
/// gets a short URL it can pass directly to `vision(image="/api/images/...")`,
/// eliminating the $cached / python-extraction loops that broke on every model.
fn materialize_data_url(s: &str, device_id: &str, metric_name: &str) -> Option<String> {
    // Only handle data URLs
    if !s.starts_with("data:") {
        return None;
    }
    if !is_safe_image_path_segment(device_id) || !is_safe_image_path_segment(metric_name) {
        tracing::warn!(
            device_id = device_id,
            metric = metric_name,
            "Rejected unsafe device_id or metric_name in materialize_data_url"
        );
        return None;
    }
    // Parse "data:image/jpeg;base64,/9j/..."
    let comma_pos = s.find(',')?;
    let mime_part = &s[5..comma_pos]; // "image/jpeg;base64"
    let (mime, is_base64) = {
        let parts: Vec<&str> = mime_part.split(';').collect();
        let mime = parts.first()?; // "image/jpeg"
        let is_base64 = parts.contains(&"base64");
        (mime.to_string(), is_base64)
    };
    if !is_base64 {
        return None;
    }
    let b64_data = &s[comma_pos + 1..];
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_data)
        .ok()?;

    // Determine extension from mime
    let ext = match mime.as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "bin",
    };

    // Compute content hash for dedup (same image → same file)
    let hash = {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let mut hasher = DefaultHasher::new();
        bytes.hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    };

    // Resolve data_dir from env (set by the server/dispatch context)
    let data_dir = crate::auto_auth::data_dir_for_paths();
    let images_dir = neomind_core::paths::images_dir_for(std::path::Path::new(&data_dir));
    if std::fs::create_dir_all(&images_dir).is_err() {
        return None;
    }
    let canon_images = std::fs::canonicalize(&images_dir).ok()?;

    // Create device/metric subdirectory to match the URL structure:
    // /api/images/{device_id}/{metric_name}/{filename}
    let metric_dir = images_dir.join(device_id).join(metric_name);
    if std::fs::create_dir_all(&metric_dir).is_err() {
        return None;
    }
    let canon_metric = std::fs::canonicalize(&metric_dir).ok()?;
    if !canon_metric.starts_with(&canon_images) {
        tracing::warn!(
            device_id = device_id,
            metric = metric_name,
            "Rejected materialized image path escaping images_dir"
        );
        return None;
    }

    let filename = format!("{}.{}", hash, ext);
    let filepath = canon_metric.join(&filename);

    // Dedup: skip write if file already exists with same content hash
    if !filepath.exists() && std::fs::write(&filepath, &bytes).is_err() {
        return None;
    }

    let url = format!("/api/images/{}/{}/{}", device_id, metric_name, filename);

    tracing::debug!(
        device_id = device_id,
        metric = metric_name,
        bytes = bytes.len(),
        url = %url,
        "Materialized data URL to image file"
    );

    Some(url)
}

/// Detect image file extension from decoded binary magic bytes.
fn detect_image_ext_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 2 && &bytes[..2] == b"BM" {
        return Some("bmp");
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some("gif");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    None
}

/// Materialize a bare base64 image string (without `data:image/...;base64,` prefix,
/// e.g. EK410's `frame_preview_b64` 400×300 BMP) into `/api/images/...`.
/// Only triggers when `looks_like_base64_blob(s)` holds AND the decoded bytes start
/// with a recognized image magic header, so non-image strings are never altered.
fn materialize_bare_base64_image(s: &str, device_id: &str, metric_name: &str) -> Option<String> {
    if !looks_like_base64_blob(s) {
        return None;
    }
    if !is_safe_image_path_segment(device_id) || !is_safe_image_path_segment(metric_name) {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(s).ok()?;
    let ext = detect_image_ext_from_bytes(&bytes)?;
    let mime = match ext {
        "bmp" => "image/bmp",
        "png" => "image/png",
        "jpg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    let synthetic = format!("data:{};base64,{}", mime, s);
    materialize_data_url(&synthetic, device_id, metric_name)
}

/// Extract device array from API response (handles unwrapped and legacy shapes).
fn extract_device_array(data: &serde_json::Value) -> Vec<serde_json::Value> {
    data.get("devices")
        .or_else(|| data.get("data").and_then(|d| d.get("devices")))
        .and_then(|v| v.as_array())
        .or_else(|| data.as_array())
        .map(|arr| arr.to_vec())
        .unwrap_or_default()
}

/// Extract device ID from a device object.
fn extract_device_id(device: &serde_json::Value) -> Option<String> {
    device
        .get("device_id")
        .or_else(|| device.get("id"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

/// Build metric field names and command names from /current response.
///
/// Only field/command *names* are returned — per-device sample values were
/// dropped because they bloated `device list` output (AI-inference fields
/// like `virtual.*` ran to thousands of chars each). The agent fetches real
/// values on demand via `device get <id>` instead of reading a stale sample.
fn build_example(current_data: &serde_json::Value) -> (serde_json::Value, serde_json::Value) {
    let response_data =
        if current_data.get("metrics").is_some() || current_data.get("commands").is_some() {
            current_data
        } else {
            current_data.get("data").unwrap_or(current_data)
        };
    let metrics = response_data.get("metrics");
    let commands = response_data.get("commands");

    // Extract metric field names (names only — no values)
    let mut field_names: Vec<serde_json::Value> = Vec::new();
    if let Some(metrics_obj) = metrics.and_then(|m| m.as_object()) {
        for (name, info) in metrics_obj {
            if info.get("value").is_some_and(|v| !v.is_null()) {
                field_names.push(json!(name));
            }
        }
    }

    // Extract command names
    let command_names: Vec<serde_json::Value> = commands
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|cmd| cmd.get("name").and_then(|n| n.as_str()).map(|s| json!(s)))
                .collect()
        })
        .unwrap_or_default();

    (json!(field_names), json!(command_names))
}

fn is_priority_anomaly_device(d: &serde_json::Value) -> bool {
    if !device_is_online(d) {
        return true;
    }
    for key in ["name", "status"] {
        if let Some(s) = d.get(key).and_then(|v| v.as_str()) {
            let lower = s.to_lowercase();
            if [
                "offline", "error", "fault", "critical", "overheat", "alarm", "alert", "warn",
            ]
            .iter()
            .any(|kw| lower.contains(kw))
            {
                return true;
            }
        }
    }
    false
}

/// Extract a descending sort key for `last_seen` (handles RFC3339 strings and
/// integer Unix timestamps in seconds, milliseconds, microseconds, or nanoseconds).
fn device_last_seen_epoch_ms(d: &serde_json::Value) -> Option<i64> {
    let v = d.get("last_seen")?;
    if let Some(n) = v.as_i64() {
        if n <= 0 {
            return None;
        }
        // Normalize ns (>= 1e18), µs (>= 1e15), ms (>= 1e12), and s (< 1e12).
        let ms = if n >= 1_000_000_000_000_000_000 {
            n / 1_000_000
        } else if n >= 1_000_000_000_000_000 {
            n / 1_000
        } else if n >= 1_000_000_000_000 {
            n
        } else {
            n.saturating_mul(1000)
        };
        return (ms > 0).then_some(ms);
    }
    if let Some(s) = v.as_str()
        && let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s.trim())
    {
        let ms = dt.timestamp_millis();
        return (ms > 0).then_some(ms);
    }
    None
}

/// Build device list for a type group, prioritizing abnormal/offline devices
/// first (and most recently seen first within each bucket) while capping at
/// MAX_DEVICES_PER_TYPE.
fn build_device_list(devs: &[serde_json::Value]) -> serde_json::Value {
    let total = devs.len();
    let mut anomalies: Vec<&serde_json::Value> = devs
        .iter()
        .filter(|d| is_priority_anomaly_device(d))
        .collect();
    let mut healthy: Vec<&serde_json::Value> = devs
        .iter()
        .filter(|d| !is_priority_anomaly_device(d))
        .collect();
    let cmp_recency = |a: &&serde_json::Value, b: &&serde_json::Value| -> std::cmp::Ordering {
        match (device_last_seen_epoch_ms(a), device_last_seen_epoch_ms(b)) {
            (Some(ta), Some(tb)) => tb.cmp(&ta),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    };
    anomalies.sort_by(cmp_recency);
    healthy.sort_by(cmp_recency);
    anomalies.extend(healthy);
    let list: Vec<serde_json::Value> = anomalies
        .into_iter()
        .take(MAX_DEVICES_PER_TYPE)
        .map(compact_device_entry)
        .collect();

    let mut result = json!({ "list": list });
    if total > MAX_DEVICES_PER_TYPE {
        result["total"] = json!(total);
        result["truncated"] = json!(true);
    }
    result
}

/// Get device details (metadata + commands + metrics) via /current endpoint.
/// When `commands_only` is true, omits `metrics` so callers inspecting supported
/// commands get a compact payload with metadata + projected commands only.
pub async fn get_device(
    client: &ApiClient,
    id: &str,
    metrics: &[String],
    commands_only: bool,
) -> Result<CliResponse> {
    let data = client.get(&format!("/devices/{}/current", id)).await?;
    let mut sanitized = sanitize_device_current(&data, id);
    if commands_only {
        omit_metrics_for_commands_view(&mut sanitized);
    } else if !metrics.is_empty() {
        filter_metrics(&mut sanitized, metrics);
    }
    // RO success: facts only — no follow-up write/read tutorial in suggestion.
    Ok(CliResponse::success(sanitized, "Device details retrieved"))
}

/// Remove `metrics` when `--commands` was requested so the response stays compact
/// and focused on device metadata + available control commands.
fn omit_metrics_for_commands_view(data: &mut serde_json::Value) {
    if let Some(obj) = device_current_root_mut(data).and_then(|r| r.as_object_mut()) {
        obj.shift_remove("metrics");
    }
}

/// Reduce a /devices/{id}/current response to one or more requested metric fields.
///
/// Metric keys may contain dots (e.g. `values.battery`), so this is a flat
/// key lookup on `metrics`, NOT a JSON-pointer path. If any requested keys
/// exist, retains only those matches and notes any missing keys in `_note`. If
/// none match, leaves all metrics intact and attaches a `_note` explaining the miss.
fn filter_metrics(data: &mut serde_json::Value, fields: &[String]) {
    let mut requested: Vec<&str> = Vec::new();
    for field in fields {
        let trimmed = field.trim();
        if !trimmed.is_empty() && !requested.contains(&trimmed) {
            requested.push(trimmed);
        }
    }
    if requested.is_empty() {
        return;
    }
    let Some(root) = device_current_root_mut(data) else {
        return;
    };
    let (matched_any, missing) = match root.get_mut("metrics").and_then(|v| v.as_object_mut()) {
        Some(metrics) => {
            let missing: Vec<&str> = requested
                .iter()
                .copied()
                .filter(|k| !metrics.contains_key(*k))
                .collect();
            let matched_any = missing.len() < requested.len();
            if matched_any {
                metrics.retain(|k, _| requested.contains(&k.as_str()));
            }
            (matched_any, missing)
        }
        None => return,
    };
    if !missing.is_empty()
        && let Some(d) = root.as_object_mut()
    {
        let note = if matched_any {
            format!("metric(s) not found: {}", missing.join(", "))
        } else {
            format!(
                "metric(s) not found: {}; showing all current metrics",
                missing.join(", ")
            )
        };
        d.insert("_note".into(), serde_json::json!(note));
    }
}

/// Merge optional `--topic` / `--command-topic` flags and normalize common
/// MQTT topic key aliases (`topic` / `telemetryTopic` → `telemetry_topic`,
/// `commandTopic` → `command_topic`) inside `connection_config`.
pub fn build_connection_config(
    config: Option<serde_json::Value>,
    topic: Option<&str>,
    command_topic: Option<&str>,
) -> serde_json::Value {
    let mut cfg = match config {
        Some(serde_json::Value::Object(map)) => serde_json::Value::Object(map),
        Some(other) => other,
        None => json!({}),
    };
    if let Some(obj) = cfg.as_object_mut() {
        if !obj.contains_key("telemetry_topic")
            && let Some(v) = obj.remove("topic").or_else(|| obj.remove("telemetryTopic"))
        {
            obj.insert("telemetry_topic".to_string(), v);
        }
        if !obj.contains_key("command_topic")
            && let Some(v) = obj.remove("commandTopic")
        {
            obj.insert("command_topic".to_string(), v);
        }
        if let Some(t) = topic.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("telemetry_topic".to_string(), json!(t));
        }
        if let Some(ct) = command_topic.map(str::trim).filter(|s| !s.is_empty()) {
            obj.insert("command_topic".to_string(), json!(ct));
        }
    }
    cfg
}

/// Create a new device
#[allow(clippy::too_many_arguments)]
pub async fn create_device(
    client: &ApiClient,
    name: &str,
    device_type: &str,
    adapter_type: &str,
    device_id: Option<&str>,
    connection_config: Option<serde_json::Value>,
    adapter_id: Option<&str>,
) -> Result<CliResponse> {
    create_device_with_sample(
        client,
        name,
        device_type,
        adapter_type,
        device_id,
        connection_config,
        adapter_id,
        None,
    )
    .await
}

/// Create a new device, optionally inferring/creating a missing custom device type
/// from `sample_uplink` JSON and seeding webhook `curl_example` with it.
#[allow(clippy::too_many_arguments)]
pub async fn create_device_with_sample(
    client: &ApiClient,
    name: &str,
    device_type: &str,
    adapter_type: &str,
    device_id: Option<&str>,
    connection_config: Option<serde_json::Value>,
    adapter_id: Option<&str>,
    sample_uplink: Option<&str>,
) -> Result<CliResponse> {
    let trimmed_sample = sample_uplink.map(str::trim).filter(|s| !s.is_empty());
    if let Some(sample) = trimmed_sample {
        let type_path = format!("/device-types/{}", encode_path_segment(device_type));
        let type_missing = matches!(
            client.get(&type_path).await,
            Err(ref e)
                if e.to_string().contains("404")
                    || e.to_string().to_ascii_lowercase().contains("not found")
        );
        if type_missing {
            let type_resp = create_device_type(
                client,
                Some(device_type),
                name,
                None,
                None,
                &[],
                &[],
                Some(sample),
                None,
            )
            .await?;
            if !type_resp.success {
                return Ok(type_resp);
            }
        }
    }

    let conn_cfg = build_connection_config(connection_config, None, None);
    let mut body = json!({
        "name": name,
        "device_type": device_type,
        "adapter_type": adapter_type,
        "connection_config": conn_cfg
    });
    let mut explicit_id_set = false;
    if let Some(id) = device_id {
        // Only forward non-empty strings — clap passes empty string when the
        // user explicitly sets `--id ""`, treat that as "auto-generate".
        if !id.is_empty() {
            body["device_id"] = json!(id);
            explicit_id_set = true;
        }
    }
    // When `--id` is omitted and `--name` is a clean ASCII slug containing `-` or `_`
    // (e.g. "Greenhouse-Sensor" / "greenhouse-sensor"), use its lowercase slug as
    // `device_id` if no device with that ID exists yet.
    if !explicit_id_set {
        let trimmed_name = name.trim();
        let is_ascii_slug = (2..=64).contains(&trimmed_name.len())
            && trimmed_name
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && trimmed_name
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && (trimmed_name.contains('-') || trimmed_name.contains('_'))
            && trimmed_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if is_ascii_slug {
            let candidate_id = trimmed_name.to_ascii_lowercase();
            let check_path = format!("/devices/{}", encode_path_segment(&candidate_id));
            if matches!(
                client.get(&check_path).await,
                Err(ref e) if e.to_string().contains("404") || e.to_string().to_ascii_lowercase().contains("not found")
            ) {
                body["device_id"] = json!(candidate_id);
            }
        }
    }
    if let Some(cid) = adapter_id.map(str::trim).filter(|s| !s.is_empty()) {
        body["adapter_id"] = json!(cid);
    }

    let mut data = client.post("/devices", &body).await.map_err(|e| {
        let msg = e.to_string();
        if msg.contains("Device type template") && msg.contains("not found") {
            let base = msg.split("\nHint:").next().unwrap_or(&msg);
            anyhow::anyhow!(
                "{base}\nHint: Built-in device types only cover preloaded hardware. Either re-run 'neomind device create' with --sample '{{\"temp\":25}}' to auto-register a custom type in one step, or register one explicitly with `neomind device types create --id {device_type} --name \"{device_type}\" --metric temp_c:float:°C`."
            )
        } else {
            e
        }
    })?;

    // For webhook devices, automatically enrich with the ingest webhook URL so
    // the caller immediately gets a ready-to-test endpoint in one turn.
    let mut msg = "Device created".to_string();
    if adapter_type.eq_ignore_ascii_case("webhook") {
        let created_id = data
            .get("device_id")
            .or_else(|| data.get("id"))
            .and_then(|v| v.as_str())
            .or(device_id)
            .map(str::to_string);
        if let Some(did) = created_id
            && let Ok(wh) = client.get(&format!("/devices/{}/webhook-url", did)).await
            && let Some(url) = wh
                .get("webhook_url")
                .or_else(|| wh.get("url"))
                .and_then(|v| v.as_str())
        {
            if let Some(obj) = data.as_object_mut() {
                let sample_payload_str = trimmed_sample
                    .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
                    .map(|val| {
                        if val.as_object().is_some_and(|m| m.contains_key("data")) {
                            val.to_string()
                        } else {
                            json!({ "data": val }).to_string()
                        }
                    })
                    .unwrap_or_else(|| r#"{"data":{}}"#.to_string());
                obj.insert("webhook_url".to_string(), json!(url));
                obj.insert("metrics_ingested".to_string(), json!(0));
                obj.insert(
                    "curl_example".to_string(),
                    json!(format!(
                        "curl -X POST '{}' -H 'Content-Type: application/json' -d '{}'",
                        url, sample_payload_str
                    )),
                );
                if let Some(raw_sample) = trimmed_sample {
                    let wm_cmd = format!(
                        "neomind device write-metric {} --data '{}'",
                        did, raw_sample
                    );
                    obj.insert("write_metric_example".to_string(), json!(&wm_cmd));
                    msg = format!(
                        "Device created (schema only, 0 metrics ingested yet). Push actual telemetry via `{}` or POST to {}",
                        wm_cmd, url
                    );
                } else {
                    msg = format!(
                        "Device created (0 metrics ingested yet; webhook ingest URL: {}). Push telemetry via `neomind device write-metric {} --data '<JSON>'` or POST to webhook_url.",
                        url, did
                    );
                }
                if crate::api_client::is_loopback_base_url(client.base_url()) {
                    let local_url = format!(
                        "{}/devices/{}/webhook",
                        client.base_url().trim_end_matches('/'),
                        did
                    );
                    if local_url != url {
                        obj.insert("local_webhook_url".to_string(), json!(&local_url));
                        msg.push_str(&format!(" (local host scripts: POST to {})", local_url));
                    }
                }
            } else {
                msg = format!("Device created (webhook ingest URL: {})", url);
            }
        }
    }

    Ok(CliResponse::success(data, msg))
}

/// Update device
pub async fn update_device(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    connection_config: Option<serde_json::Value>,
    adapter_id: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(n) = name {
        let clean = n.trim();
        let clean = clean.strip_prefix("name=").unwrap_or(clean);
        body["name"] = json!(clean);
    }
    if let Some(config) = connection_config {
        body["connection_config"] = build_connection_config(Some(config), None, None);
    }
    if let Some(cid) = adapter_id.map(str::trim).filter(|s| !s.is_empty()) {
        body["adapter_id"] = json!(cid);
    }

    let data = client.put(&format!("/devices/{}", id), &body).await?;
    Ok(CliResponse::success(data, "Device updated"))
}

/// Delete device
pub async fn delete_device(client: &ApiClient, id: &str) -> Result<CliResponse> {
    client.delete(&format!("/devices/{}", id)).await?;
    Ok(CliResponse::success(json!({ "id": id }), "Device deleted"))
}

/// Get latest metrics for a device (compact metrics view without command schemas).
pub async fn get_latest_metrics(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.get(&format!("/devices/{}/current", id)).await?;
    let mut sanitized = sanitize_device_current(&data, id);
    if let Some(obj) = device_current_root_mut(&mut sanitized).and_then(|r| r.as_object_mut()) {
        obj.shift_remove("commands");
    }
    Ok(CliResponse::success(sanitized, "Latest metrics retrieved"))
}

fn filter_latest_metrics(val: &mut serde_json::Value, filter: &[String]) {
    if filter.is_empty() {
        return;
    }
    if let Some(root) = device_current_root_mut(val)
        && let Some(metrics_obj) = root.get_mut("metrics").and_then(|v| v.as_object_mut())
    {
        metrics_obj.retain(|k, _| filter.iter().any(|f| f == k));
    }
}

/// Fetch latest metrics for zero (all devices, capped at 25), one (backward-compatible
/// single-device shape), or multiple device IDs, with optional metric filtering.
pub async fn get_latest_metrics_multi(
    client: &ApiClient,
    ids: &[String],
    metrics: &[String],
) -> Result<CliResponse> {
    let filter: Vec<String> = join_history_metrics(metrics)
        .map(|s| s.split(',').map(str::to_string).collect())
        .unwrap_or_default();

    if ids.len() == 1 {
        let mut resp = get_latest_metrics(client, &ids[0]).await?;
        if let Some(ref mut d) = resp.data {
            filter_latest_metrics(d, &filter);
        }
        return Ok(resp);
    }

    let target_ids: Vec<String> = if ids.is_empty() {
        let data = client.get("/devices").await?;
        let arr = data
            .as_array()
            .or_else(|| data.get("devices").and_then(|v| v.as_array()))
            .or_else(|| {
                data.get("data").and_then(|d| {
                    d.as_array()
                        .or_else(|| d.get("devices").and_then(|v| v.as_array()))
                })
            });
        arr.map(|list| {
            list.iter()
                .filter_map(|item| {
                    item.get("id")
                        .or_else(|| item.get("device_id"))
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                })
                .take(25)
                .collect()
        })
        .unwrap_or_default()
    } else {
        ids.to_vec()
    };

    let mut items = Vec::with_capacity(target_ids.len());
    for id in &target_ids {
        match get_latest_metrics(client, id).await {
            Ok(mut resp) => {
                if let Some(mut d) = resp.data.take() {
                    filter_latest_metrics(&mut d, &filter);
                    items.push(d);
                } else {
                    items.push(json!({ "device_id": id }));
                }
            }
            Err(e) => {
                items.push(json!({ "device_id": id, "error": e.to_string() }));
            }
        }
    }
    let count = items.len();
    Ok(CliResponse::success(
        json!({ "count": count, "devices": items }),
        format!("Latest metrics retrieved for {} device(s)", count),
    ))
}

/// Parse RFC3339/ISO-8601 timestamp or Unix seconds/milliseconds into Unix seconds.
pub fn parse_history_timestamp(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.timestamp());
    }
    if let Ok(num) = trimmed.parse::<i64>() {
        if num.unsigned_abs() >= 1_000_000_000_000 {
            return Some(num / 1000);
        }
        return Some(num);
    }
    None
}

fn join_history_metrics(metrics: &[String]) -> Option<String> {
    let mut deduped: Vec<&str> = Vec::new();
    for raw in metrics {
        for part in raw.split(',') {
            let name = part.trim();
            if !name.is_empty() && !deduped.contains(&name) {
                deduped.push(name);
            }
        }
    }
    if deduped.is_empty() {
        None
    } else {
        Some(deduped.join(","))
    }
}

/// Get historical telemetry data for a device
pub async fn get_telemetry_history(
    client: &ApiClient,
    id: &str,
    metrics: &[String],
    time_range: Option<&str>,
    compress: bool,
    limit: Option<usize>,
) -> Result<CliResponse> {
    get_telemetry_history_with_bounds(client, id, metrics, time_range, compress, limit, None, None)
        .await
}

#[allow(clippy::too_many_arguments)]
pub async fn get_telemetry_history_with_bounds(
    client: &ApiClient,
    id: &str,
    metrics: &[String],
    time_range: Option<&str>,
    compress: bool,
    limit: Option<usize>,
    start: Option<&str>,
    end: Option<&str>,
) -> Result<CliResponse> {
    let mut path = format!("/devices/{}/telemetry", id);
    let mut params = Vec::new();
    if let Some(m) = join_history_metrics(metrics) {
        params.push(format!("metric={}", m));
    }
    let parsed_start = match start {
        Some(raw) => match parse_history_timestamp(raw) {
            Some(ts) => Some(ts),
            None => {
                return Ok(CliResponse::error_with_suggestion(
                    format!(
                        "Invalid --start timestamp '{}': expected RFC3339 (e.g. 2026-12-14T00:00:00Z) or Unix seconds/ms",
                        raw
                    ),
                    "INVALID_TIME_RANGE",
                    "Use RFC3339 format like 2026-12-14T00:00:00Z, or Unix epoch seconds/milliseconds.",
                ));
            }
        },
        None => None,
    };
    let parsed_end = match end {
        Some(raw) => match parse_history_timestamp(raw) {
            Some(ts) => Some(ts),
            None => {
                return Ok(CliResponse::error_with_suggestion(
                    format!(
                        "Invalid --end timestamp '{}': expected RFC3339 (e.g. 2026-12-15T00:00:00Z) or Unix seconds/ms",
                        raw
                    ),
                    "INVALID_TIME_RANGE",
                    "Use RFC3339 format like 2026-12-15T00:00:00Z, or Unix epoch seconds/milliseconds.",
                ));
            }
        },
        None => None,
    };
    if parsed_start.is_some() || parsed_end.is_some() {
        if let Some(s) = parsed_start {
            params.push(format!("start={}", s));
        }
        if let Some(e) = parsed_end {
            params.push(format!("end={}", e));
        }
    } else if let Some(tr) = time_range {
        // Parse --time-range (e.g., "1h", "24h", "7d", "30d") to Unix seconds and set start
        let end_ts = chrono::Utc::now().timestamp();
        let Some(start_ts) = parse_time_range_to_timestamp(tr, end_ts) else {
            return Ok(CliResponse::error_with_suggestion(
                format!(
                    "Invalid --time-range '{}': expected forms like 30m, 30min, 2h, 2hr, 7d, 1w, 1wk, 1mo",
                    tr
                ),
                "INVALID_TIME_RANGE",
                "Use a positive number plus unit: s/m|min/h|hr/d|day/w|wk/mo|month (e.g. --time-range 30min).",
            ));
        };
        params.push(format!("start={}", start_ts));
        params.push(format!("end={}", end_ts));
    }
    if compress {
        params.push("compress=true".to_string());
    }
    if let Some(n) = limit {
        params.push(format!("limit={}", n));
    }
    if !params.is_empty() {
        path.push('?');
        path.push_str(&params.join("&"));
    }

    let data = client.get(&path).await?;
    // Post-process: if the response contains image-bearing metrics, replace
    // each such metric's data-point array with a compact summary. This
    // prevents the response from being dominated by hundreds of 271KB+
    // base64 strings when the LLM asks for image history. The latest
    // snapshot's value is preserved so the downstream streaming-layer slim
    // can cache it as a `$cached:` reference for the `vision` tool.
    let summarized = summarize_image_history(&data, id);
    // RO success: facts only — truncation / empty recovery stays in data fields.
    Ok(CliResponse::success(
        summarized,
        "Telemetry history retrieved",
    ))
}

/// If the telemetry history response contains image-bearing metrics,
/// replace each such metric's data-point array with a compact summary
/// object. This prevents the response from being dominated by hundreds of
/// 271KB+ base64 strings when the LLM asks for image history (e.g.
/// `device history <ID> --metric values.image --time-range 24h` would
/// otherwise return 288 snapshots × 271KB ≈ 78MB of base64).
///
/// Detection: samples first / middle / last data points; if any value
/// is a `data:image/` URL or an HTTP(S) URL ending in a known image
/// extension, the metric is treated as image-bearing.
///
/// The summary preserves the newest snapshot's full value as
/// `latest_value` so the downstream streaming-layer slim can cache it
/// as a `$cached:` reference for the `vision` tool. All earlier
/// snapshots are summarized away (page count, time range, average
/// interval, actionable note).
///
/// Extremes are computed from timestamps, never from array position —
/// the telemetry API returns newest-first pages, and the original
/// first/last implementation ended up with `earliest_ts` holding the
/// NEWEST point and `latest_value` pointing at the OLDEST frame.
///
/// Counting contract: telemetry stores ONE point per
/// (device, metric, second) — same-key writes overwrite
/// (`timeseries/write.rs`), so a camera bursting several frames in one
/// second leaves a single point. Point counts therefore UNDERCOUNT saved
/// frames and must never be presented as "number of images". This summary
/// reports `page_count`, `truncated`, and (single-metric queries only)
/// `telemetry_point_total` from pagination; exact frame counting belongs
/// to the image FILE store (one file per frame), not to telemetry points.
///
/// Non-image metrics pass through untouched, so a multi-metric history
/// request (no `--metric` filter) only transforms the image-bearing ones.
fn summarize_image_history(data: &serde_json::Value, device_id: &str) -> serde_json::Value {
    let mut result = data.clone();

    // Support both unwrapped payloads (`{device_id, data: {...}, pagination}`)
    // returned by ApiClient and legacy wrapped envelopes (`{success, data: {...}}`).
    let wrapped = data.get("success").is_some()
        || data
            .pointer("/data/data")
            .and_then(|v| v.as_object())
            .is_some();
    let root = if wrapped {
        data.get("data").unwrap_or(data)
    } else {
        data
    };

    // Pagination context from the telemetry payload: `/pagination`.
    // Two response generations, both supported:
    // - single-metric (and legacy servers): top-level {total, next_cursor}
    //   describe THE queried metric;
    // - multi-metric (2026-11-10 contract): top-level total/next_cursor are
    //   omitted (no single value can represent independent per-metric
    //   paging) and `per_metric: {<name>: {total, next_cursor}}` carries
    //   the truth. Resolve per-metric stats so the summary stops reporting
    //   "truncation unknown" when the real totals are one field away.
    let page_limit = root.pointer("/pagination/limit").and_then(|v| v.as_u64());
    let top_total = root.pointer("/pagination/total").and_then(|v| v.as_u64());
    let top_cursor = root
        .pointer("/pagination/next_cursor")
        .map(|v| !v.is_null())
        .unwrap_or(false);
    let single_metric_query = root
        .get("metrics")
        .and_then(|v| v.as_array())
        .map(|m| m.len() == 1)
        .unwrap_or(false);
    let query_total = if single_metric_query { top_total } else { None };
    let has_next_page = if single_metric_query {
        top_cursor
    } else {
        false
    };
    // Per-metric stats from the multi-metric contract (absent on legacy /
    // single-metric responses).
    let per_metric_pagination = root.pointer("/pagination/per_metric");
    let metric_stats = |name: &str| -> Option<(u64, bool)> {
        if single_metric_query {
            // Backward-compatible path: top-level fields ARE this metric's.
            return top_total.map(|t| (t, top_cursor));
        }
        let entry = per_metric_pagination?.get(name)?;
        let total = entry.get("total").and_then(|v| v.as_u64())?;
        let has_cursor = entry
            .get("next_cursor")
            .map(|v| !v.is_null())
            .unwrap_or(false);
        Some((total, has_cursor))
    };

    // Navigate to the telemetry payload's `data` map (metric name -> data points).
    let data_obj = match (if wrapped {
        result.pointer_mut("/data/data")
    } else {
        result.get_mut("data")
    })
    .and_then(|v| v.as_object_mut())
    {
        Some(obj) => obj,
        None => return result, // unexpected shape — pass through untouched
    };

    for (metric_name, metric_data) in data_obj.iter_mut() {
        let points = match metric_data.as_array() {
            Some(arr) if !arr.is_empty() => arr,
            _ => continue,
        };

        // Sample up to 3 points (first / middle / last) for cheap detection.
        let mid = points.len() / 2;
        let last = points.len() - 1;
        let sample_indices: [usize; 3] = [0, mid, last];
        let is_image = sample_indices.iter().any(|&i| {
            points
                .get(i)
                .and_then(|p| p.get("value"))
                .and_then(|v| v.as_str())
                .map(is_image_value)
                .unwrap_or(false)
        });

        if !is_image {
            continue; // non-image metric — pass through untouched
        }

        let page_count = points.len();

        // Ordering-independent extremes: the API returns newest-first, so
        // never trust array position. earliest/latest are min/max over the
        // page's timestamps; `latest_value` belongs to the max-timestamp
        // point.
        let mut earliest_ts: Option<i64> = None;
        let mut latest_ts: Option<i64> = None;
        let mut latest_value: Option<serde_json::Value> = None;
        let mut url_points: Vec<(i64, String)> = Vec::new();
        for point in points.iter() {
            if let Some(ts) = point.get("timestamp").and_then(|v| v.as_i64()) {
                let ts_key = (ts_to_ms(ts), ts);
                if earliest_ts.is_none_or(|e| ts_key < (ts_to_ms(e), e)) {
                    earliest_ts = Some(ts);
                }
                if latest_ts.is_none_or(|l| ts_key >= (ts_to_ms(l), l)) {
                    latest_ts = Some(ts);
                    latest_value = point.get("value").cloned();
                }
                if let Some(url) = point.get("value").and_then(|v| v.as_str())
                    && is_url_image_value(url)
                {
                    url_points.push((ts, url.to_string()));
                }
            }
        }
        url_points.sort_by(|a, b| {
            (ts_to_ms(a.0), a.0)
                .cmp(&(ts_to_ms(b.0), b.0))
                .then_with(|| a.1.cmp(&b.1))
        });
        url_points.dedup();

        // Page-level truncation. An attributable total is authoritative:
        // a cursor on an exactly-full last page must not override
        // `total == page_count` (the handler used to emit that cursor
        // whenever the page length merely equalled the limit). Without a
        // total, a cursor means more pages; a page shorter than the limit
        // is complete; a full page with neither signal is UNKNOWN.
        let (_, metric_has_cursor) =
            metric_stats(metric_name).unwrap_or((query_total.unwrap_or(0), has_next_page));
        let attributable_total = if single_metric_query {
            query_total
        } else {
            metric_stats(metric_name).map(|(t, _)| t)
        };
        let truncated: Option<bool> = if let Some(total) = attributable_total {
            Some((page_count as u64) < total)
        } else if metric_has_cursor {
            Some(true)
        } else {
            page_limit
                .filter(|limit| (page_count as u64) < *limit)
                .map(|_| false)
        };

        // Interval in true milliseconds (supports both ms and legacy s timestamps).
        let interval_avg_ms = match (earliest_ts, latest_ts) {
            (Some(e), Some(l)) if page_count > 1 => {
                let e_ms = ts_to_ms(e);
                let l_ms = ts_to_ms(l);
                if l_ms > e_ms {
                    Some((l_ms - e_ms) / (page_count as i64 - 1))
                } else {
                    None
                }
            }
            _ => None,
        };

        let time_window = match (earliest_ts, latest_ts) {
            (Some(e), Some(l)) => format!(" between {} and {}", format_ts(e), format_ts(l)),
            _ => String::new(),
        };

        let mut summary = serde_json::Map::new();
        summary.insert("_image_history_summary".to_string(), json!(true));
        summary.insert("metric".to_string(), json!(metric_name));
        summary.insert("device_id".to_string(), json!(device_id));
        summary.insert("page_count".to_string(), json!(page_count));
        if let Some(t) = truncated {
            summary.insert("truncated".to_string(), json!(t));
        }
        // Exact point total: top-level only for single-metric queries
        // (legacy + current), otherwise the per-metric contract.
        if let Some(total) = attributable_total {
            summary.insert("telemetry_point_total".to_string(), json!(total));
        }
        if let Some(e) = earliest_ts {
            summary.insert("earliest_ts".to_string(), json!(e));
        }
        if let Some(l) = latest_ts {
            summary.insert("latest_ts".to_string(), json!(l));
        }
        if let Some(iv) = interval_avg_ms {
            summary.insert("interval_avg_ms".to_string(), json!(iv));
        }
        if let Some(v) = latest_value {
            summary.insert("latest_value".to_string(), v);
        }
        let frames_suffix = if !url_points.is_empty() {
            let total_url_points = url_points.len();
            let sampled: Vec<(i64, String)> = if total_url_points <= MAX_IMAGE_HISTORY_FRAMES {
                url_points
            } else {
                let mut picked_indices = Vec::with_capacity(MAX_IMAGE_HISTORY_FRAMES);
                for i in 0..MAX_IMAGE_HISTORY_FRAMES {
                    let idx = (i * (total_url_points - 1)) / (MAX_IMAGE_HISTORY_FRAMES - 1);
                    if picked_indices.last().copied() != Some(idx) {
                        picked_indices.push(idx);
                    }
                }
                picked_indices
                    .into_iter()
                    .map(|idx| url_points[idx].clone())
                    .collect()
            };
            let frames_sampled = total_url_points > sampled.len();
            summary.insert(
                "frames".to_string(),
                json!(
                    sampled
                        .iter()
                        .map(|(ts, url)| json!({
                            "timestamp": ts,
                            "time": format_ts(*ts),
                            "url": url,
                        }))
                        .collect::<Vec<_>>()
                ),
            );
            summary.insert("frames_sampled".to_string(), json!(frames_sampled));
            " Historical frame URLs (oldest to newest) are listed in `frames`."
        } else {
            ""
        };
        summary.insert(
            "note".to_string(),
            json!(format!(
                "{page_count} telemetry point(s){window}{more}. Points are deduplicated per second: a camera bursting several frames in one second leaves ONE point, so point counts undercount saved images — the image file store keeps one file per frame (data/images/<device_id>/<metric>/, filename timestamp = platform ingest time in seconds). The newest frame is in `latest_value`.{frames_suffix}",
                page_count = page_count,
                window = time_window,
                more = match truncated {
                    Some(true) => " (page truncated — more follow)",
                    Some(false) => "",
                    None => " (truncation unknown — more pages may follow)",
                },
                frames_suffix = frames_suffix,
            )),
        );

        *metric_data = serde_json::Value::Object(summary);
    }

    result
}

const MAX_IMAGE_HISTORY_FRAMES: usize = 12;

/// True when `s` is a URL-backed image reference (`/api/images/...` or
/// `http(s)://...<ext>`), excluding inline `data:image/...` base64 blobs.
fn is_url_image_value(s: &str) -> bool {
    !s.starts_with("data:image/") && is_image_value(s)
}

/// Heuristic: is this string value an image payload (data URL or URL
/// pointing at an image resource)?
fn is_image_value(s: &str) -> bool {
    if s.starts_with("data:image/") {
        return true;
    }
    // Internal file-backed image URL (since v0.9.6 images are stored as
    // /api/images/... URLs, not base64). Recognize it so device history can
    // summarize image metrics and guide the agent to the vision tool.
    if s.starts_with("/api/images/") {
        return true;
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        let lower = s.to_lowercase();
        // Strip query string before checking extension.
        let path = lower.split('?').next().unwrap_or(&lower);
        const EXTS: &[&str] = &[".jpg", ".jpeg", ".png", ".gif", ".webp", ".bmp"];
        return EXTS.iter().any(|ext| path.ends_with(ext));
    }
    false
}

/// Normalize Unix seconds or milliseconds to comparable milliseconds.
fn ts_to_ms(ts: i64) -> i64 {
    if ts < 100_000_000_000 {
        ts.saturating_mul(1_000)
    } else {
        ts
    }
}

/// Format a Unix timestamp (seconds or milliseconds) as an RFC 3339 string.
/// Falls back to the raw integer if the timestamp is out of range.
fn format_ts(ts: i64) -> String {
    let dt = if ts >= 100_000_000_000 {
        chrono::DateTime::from_timestamp_millis(ts)
    } else {
        chrono::DateTime::from_timestamp(ts, 0)
    };
    dt.map(|d| d.to_rfc3339()).unwrap_or_else(|| ts.to_string())
}

/// Parse a human-readable time range string (e.g., "1h", "24h", "7d", "30d") to a start timestamp.
fn parse_time_range_to_timestamp(range: &str, now_ts: i64) -> Option<i64> {
    let range = range.trim().to_ascii_lowercase();
    if range.is_empty() {
        return None;
    }
    // Split numeric prefix from alphabetic unit suffix ("30min", "7days", "1mo").
    let split = range
        .char_indices()
        .find(|(_, c)| c.is_ascii_alphabetic())
        .map(|(i, _)| i)
        .unwrap_or(range.len());
    let (num_str, unit) = range.split_at(split);
    if num_str.is_empty() || unit.is_empty() {
        return None;
    }
    let num: i64 = num_str.parse().ok()?;
    if num <= 0 {
        return None;
    }
    let secs = match unit {
        "s" | "sec" | "secs" | "second" | "seconds" => num,
        "m" | "min" | "mins" | "minute" | "minutes" => num * 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => num * 3600,
        "d" | "day" | "days" => num * 86400,
        "w" | "wk" | "wks" | "week" | "weeks" => num * 7 * 86400,
        "mo" | "month" | "months" => num * 30 * 86400,
        _ => return None,
    };
    Some(now_ts - secs)
}

/// Send control command to a device
pub async fn control_device(
    client: &ApiClient,
    id: &str,
    command: &str,
    params: serde_json::Value,
) -> Result<CliResponse> {
    let body = json!({ "params": params });
    let data = client
        .post(&format!("/devices/{}/command/{}", id, command), &body)
        .await
        .map_err(|e| {
            let msg = e.to_string();
            let is_unknown_cmd = msg.contains("not in this device type's template")
                || msg.contains("not found in template")
                || msg.contains("Unknown command")
                || msg.contains("no commands");
            let cmd_lower = command.trim().to_ascii_lowercase();
            let looks_like_telemetry = matches!(
                cmd_lower.as_str(),
                "report"
                    | "telemetry"
                    | "push"
                    | "upload"
                    | "ingest"
                    | "publish"
                    | "send_data"
                    | "write"
                    | "write_metric"
            );
            if is_unknown_cmd && !msg.contains("write-metric") {
                if looks_like_telemetry {
                    anyhow::anyhow!(
                        "{msg}\nHint: 'device control' is ONLY for downlink device commands (check supported commands with 'neomind device get {id} --commands'). To report/push telemetry data to a device, use 'neomind device write-metric {id} --data '{{\"temp\":25}}'' (or HTTP POST to 'neomind device webhook-url {id}' for webhook devices)."
                    )
                } else {
                    anyhow::anyhow!(
                        "{msg}\nHint: inspect supported downlink commands and parameter names with 'neomind device get {id} --commands'. NEVER call 'device write-metric' as a fallback for a failed control command — write-metric only overwrites server-side stored telemetry and does NOT actuate hardware."
                    )
                }
            } else if !msg.contains("device get")
                && (msg.contains("400")
                    || msg.contains("422")
                    || msg.to_ascii_lowercase().contains("parameter")
                    || msg.to_ascii_lowercase().contains("invalid")
                    || msg.to_ascii_lowercase().contains("missing")
                    || msg.to_ascii_lowercase().contains("schema"))
            {
                anyhow::anyhow!(
                    "{msg}\nHint: check exact command parameters via 'neomind device get {id} --commands' and retry with valid downlink parameters (never overwrite stored sensor metrics as a fallback)."
                )
            } else {
                e
            }
        })?;
    let dispatched = data
        .get("sent")
        .or_else(|| data.pointer("/data/sent"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let delivery = data
        .get("delivery")
        .or_else(|| data.pointer("/data/delivery"));
    let msg = if delivery.and_then(|v| v.as_str()) == Some("physical_effect_verified") {
        "Command verified via device state feedback"
    } else if delivery.and_then(|v| v.as_str()) == Some("device_acknowledged") {
        "Command acknowledged by device (physical effect unverified — do not retry unless asked)"
    } else if dispatched {
        "Command dispatched to device transport (adapter accepted, device has NOT confirmed physical execution — report as dispatched, do not claim device confirmed, and do not retry or send clear unless the user asks)"
    } else {
        "Command sent"
    };
    Ok(CliResponse::success(data, msg))
}

fn compact_device_types_payload(data: serde_json::Value) -> serde_json::Value {
    let Some(types) = data.get("device_types").and_then(|v| v.as_array()) else {
        return data;
    };
    let compact: Vec<serde_json::Value> = types
        .iter()
        .map(|item| {
            let metrics = item.get("metrics").and_then(|v| v.as_array());
            let commands = item.get("commands").and_then(|v| v.as_array());
            let metric_fields: Vec<serde_json::Value> = metrics
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("name").and_then(|n| n.as_str()).map(|s| json!(s)))
                        .collect()
                })
                .unwrap_or_default();
            let command_names: Vec<serde_json::Value> = commands
                .map(|arr| {
                    arr.iter()
                        .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(|s| json!(s)))
                        .collect()
                })
                .unwrap_or_default();
            let mut obj = serde_json::Map::new();
            for key in ["device_type", "name", "description", "categories", "mode"] {
                if let Some(v) = item.get(key) {
                    obj.insert(key.to_string(), v.clone());
                }
            }
            obj.insert(
                "metrics_count".to_string(),
                json!(metrics.map(|a| a.len()).unwrap_or(0)),
            );
            obj.insert("metric_fields".to_string(), json!(metric_fields));
            obj.insert(
                "commands_count".to_string(),
                json!(commands.map(|a| a.len()).unwrap_or(0)),
            );
            obj.insert("command_names".to_string(), json!(command_names));
            serde_json::Value::Object(obj)
        })
        .collect();
    json!({
        "count": compact.len(),
        "device_types": compact,
    })
}

/// List device types (compact by default so all types fit in one view).
pub async fn list_device_types(client: &ApiClient, full: bool) -> Result<CliResponse> {
    let data = client.get("/device-types").await?;
    let payload = if full {
        data
    } else {
        compact_device_types_payload(data)
    };
    Ok(CliResponse::success(payload, "Device types listed"))
}

/// Get device type by ID
pub async fn get_device_type(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client.get(&format!("/device-types/{}", id)).await?;
    Ok(CliResponse::success(data, "Device type retrieved"))
}

/// Convert a display name to a snake_case ASCII device type ID.
/// Non-ASCII names (e.g., "温湿度传感器") fall back to a deterministic slug
/// (`custom_<8-hex>`) so `--id` omission never produces an empty ID.
pub(crate) fn name_to_type_id(name: &str) -> String {
    let id: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let mut result = String::new();
    let mut prev_underscore = false;
    for ch in id.chars() {
        if ch == '_' {
            if !prev_underscore {
                result.push(ch);
            }
            prev_underscore = true;
        } else {
            result.push(ch);
            prev_underscore = false;
        }
    }
    let trimmed = result.trim_matches('_').to_string();
    if !trimmed.is_empty() {
        return trimmed;
    }
    // Deterministic FNV-1a 32-bit fallback for purely non-ASCII names.
    let mut h: u32 = 0x811c9dc5;
    for b in name.as_bytes() {
        h ^= *b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    format!("custom_{:08x}", h)
}

/// Normalize metric data type aliases into canonical `MetricDataType` strings.
fn normalize_metric_data_type(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "int" | "integer" | "i64" | "i32" | "u32" | "u64" => "Integer",
        "bool" | "boolean" => "Boolean",
        "str" | "string" | "text" => "String",
        "binary" | "bytes" => "Binary",
        "array" | "list" => "Array",
        _ => "Float",
    }
}

/// Parse a concise metric shorthand: `<name>[:<type>[:<unit>]]`
/// Examples: `"temp_c:float:°C"`, `"humidity:Float:%"`, `"running:bool"`, `"pressure"`
pub fn parse_metric_shorthand(spec: &str) -> Result<serde_json::Value> {
    let parts: Vec<&str> = spec.splitn(3, ':').map(str::trim).collect();
    let name = parts.first().copied().unwrap_or("");
    if name.is_empty() {
        anyhow::bail!("empty metric name in --metric '{}'", spec);
    }
    let unit = parts.get(2).copied().unwrap_or("");
    if name.contains(',')
        || parts.get(1).is_some_and(|s| s.contains(','))
        || unit.contains(',')
        || unit.contains(':')
    {
        anyhow::bail!(
            "invalid --metric '{}': each --metric defines ONE metric (<name>[:<type>[:<unit>]]). Repeat --metric for multiple metrics, e.g. --metric kw:float:kW --metric amp:float:A",
            spec
        );
    }
    let data_type = parts
        .get(1)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_metric_data_type(s))
        .unwrap_or("Float");
    Ok(json!({
        "name": name,
        "display_name": name,
        "data_type": data_type,
        "unit": unit,
    }))
}

/// Parse a concise command shorthand: `<name>[:<param1>[,<param2>...]]`
/// Examples: `"stop"`, `"reboot"`, `"set_speed:speed"`, `"set_rgb:r,g,b"`
pub fn parse_command_shorthand(spec: &str) -> Result<serde_json::Value> {
    let mut parts = spec.splitn(2, ':');
    let name = parts.next().unwrap_or("").trim();
    if name.is_empty() {
        anyhow::bail!("empty command name in --command '{}'", spec);
    }
    let params: Vec<serde_json::Value> = parts
        .next()
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let mut kv = p.splitn(2, '=');
                    let pname = kv.next().unwrap_or("").trim();
                    let ptype = kv
                        .next()
                        .map(normalize_metric_data_type)
                        .unwrap_or("String");
                    json!({
                        "name": pname,
                        "display_name": pname,
                        "data_type": ptype,
                        "required": true,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let payload_template = if params.is_empty() {
        format!(r#"{{"command":"{}"}}"#, name)
    } else {
        let fields: Vec<String> = params
            .iter()
            .filter_map(|p| p.get("name").and_then(|v| v.as_str()))
            .map(|n| format!(r#""{}":"${{{}}}""#, n, n))
            .collect();
        format!(r#"{{"command":"{}",{}}}"#, name, fields.join(","))
    };

    Ok(json!({
        "name": name,
        "display_name": name,
        "description": "",
        "payload_template": payload_template,
        "parameters": params,
    }))
}

/// Normalize legacy/loose command objects (`{"id":"on","name":"Turn On","params":[]}`)
/// into canonical `CommandDefinition` (`name`, `display_name`, `parameters`).
fn normalize_commands_array(val: serde_json::Value) -> Vec<serde_json::Value> {
    let arr = match val {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(_) => vec![val],
        _ => return Vec::new(),
    };
    arr.into_iter()
        .map(|mut item| {
            if let Some(obj) = item.as_object_mut() {
                if let Some(id) = obj.remove("id") {
                    if let Some(prev_name) = obj.get("name").cloned() {
                        obj.entry("display_name".to_string()).or_insert(prev_name);
                    }
                    obj.insert("name".to_string(), id);
                }
                if !obj.contains_key("parameters")
                    && let Some(p) = obj.remove("params")
                {
                    obj.insert("parameters".to_string(), p);
                }
                if !obj.contains_key("display_name")
                    && let Some(n) = obj.get("name").cloned()
                {
                    obj.insert("display_name".to_string(), n);
                }
            }
            item
        })
        .collect()
}

/// Create a new device type (supports `--sample` MDL inference, `--metric`/`--command`
/// shorthands, and/or full `--metrics`/`--commands` JSON).
#[allow(clippy::too_many_arguments)]
pub async fn create_device_type(
    client: &ApiClient,
    id: Option<&str>,
    name: &str,
    metrics: Option<serde_json::Value>,
    commands: Option<serde_json::Value>,
    metric_specs: &[String],
    command_specs: &[String],
    sample_uplink: Option<&str>,
    sample_downlink: Option<&str>,
) -> Result<CliResponse> {
    let device_type = id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .unwrap_or_else(|| name_to_type_id(name));

    let mut merged_metrics: Vec<serde_json::Value> = Vec::new();
    let mut merged_commands: Vec<serde_json::Value> = Vec::new();
    let mut uplink_samples: Vec<serde_json::Value> = Vec::new();

    // 1. If a raw JSON sample is supplied, run deterministic backend MDL inference.
    if let Some(sample) = sample_uplink.map(str::trim).filter(|s| !s.is_empty()) {
        let gen_body = json!({
            "device_name": name,
            "description": "",
            "uplink_example": sample,
            "downlink_example": sample_downlink.unwrap_or(""),
        });
        let generated = client.post("/devices/generate-mdl", &gen_body).await?;
        let inner = generated.get("data").unwrap_or(&generated);
        if let Some(arr) = inner
            .get("uplink")
            .and_then(|u| u.get("metrics"))
            .or_else(|| inner.get("metrics"))
            .and_then(|v| v.as_array())
        {
            merged_metrics.extend(arr.iter().cloned());
        }
        if let Some(arr) = inner
            .get("downlink")
            .and_then(|d| d.get("commands"))
            .or_else(|| inner.get("commands"))
            .and_then(|v| v.as_array())
        {
            merged_commands.extend(arr.iter().cloned());
        }
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(sample) {
            uplink_samples.push(parsed);
        }
    }

    // 2. Append explicit JSON metrics / commands if provided.
    if let Some(m) = metrics {
        match m {
            serde_json::Value::Array(arr) => merged_metrics.extend(arr),
            serde_json::Value::Object(_) => merged_metrics.push(m),
            _ => {}
        }
    }
    if let Some(c) = commands {
        merged_commands.extend(normalize_commands_array(c));
    }

    // 3. Append concise `--metric` / `--command` shorthands (dedup by name).
    for spec in metric_specs {
        let item = parse_metric_shorthand(spec)?;
        let mname = item["name"].as_str().unwrap_or("");
        merged_metrics.retain(|x| x.get("name").and_then(|v| v.as_str()) != Some(mname));
        merged_metrics.push(item);
    }
    for spec in command_specs {
        let item = parse_command_shorthand(spec)?;
        let cname = item["name"].as_str().unwrap_or("");
        merged_commands.retain(|x| x.get("name").and_then(|v| v.as_str()) != Some(cname));
        merged_commands.push(item);
    }

    if merged_metrics.is_empty() && merged_commands.is_empty() {
        return Ok(CliResponse::error_with_suggestion(
            "Provide at least one metric or command via --sample '<JSON>', --metric name[:type[:unit]], or --metrics '[...]'.",
            "MISSING_SCHEMA",
            r#"Example: neomind device types create --id custom_pump --name "Pump" --metric temp_c:float:°C --command stop"#,
        ));
    }

    let body = json!({
        "device_type": device_type,
        "name": name,
        "description": "",
        "categories": [],
        "mode": "simple",
        "metrics": merged_metrics,
        "uplink_samples": uplink_samples,
        "parameters": [],
        "commands": merged_commands,
    });

    let data = client.post("/device-types", &body).await?;
    Ok(CliResponse::success(
        json!({
            "device_type": device_type,
            "name": name,
            "metric_count": body["metrics"].as_array().map(|a| a.len()).unwrap_or(0),
            "command_count": body["commands"].as_array().map(|a| a.len()).unwrap_or(0),
            "result": data,
        }),
        format!(
            "Device type '{}' created ({} metric(s), {} command(s))",
            device_type,
            body["metrics"].as_array().map(|a| a.len()).unwrap_or(0),
            body["commands"].as_array().map(|a| a.len()).unwrap_or(0),
        ),
    ))
}

/// Incrementally update an existing device type (GET → merge → POST upsert).
#[allow(clippy::too_many_arguments)]
pub async fn update_device_type(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    add_metrics: &[String],
    remove_metrics: &[String],
    add_commands: &[String],
    metrics_override: Option<serde_json::Value>,
    commands_override: Option<serde_json::Value>,
) -> Result<CliResponse> {
    let existing = client.get(&format!("/device-types/{}", id)).await?;
    let cur = existing
        .get("device_type")
        .filter(|v| v.is_object())
        .unwrap_or(&existing);

    let final_name = name
        .map(|s| s.to_string())
        .or_else(|| cur.get("name").and_then(|v| v.as_str()).map(str::to_string))
        .unwrap_or_else(|| id.to_string());

    let mut metrics: Vec<serde_json::Value> = if let Some(ov) = metrics_override {
        match ov {
            serde_json::Value::Array(a) => a,
            serde_json::Value::Object(_) => vec![ov],
            _ => Vec::new(),
        }
    } else {
        cur.get("metrics")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };

    for rm in remove_metrics {
        let target = rm.trim();
        metrics.retain(|m| m.get("name").and_then(|v| v.as_str()) != Some(target));
    }
    for spec in add_metrics {
        let item = parse_metric_shorthand(spec)?;
        let mname = item["name"].as_str().unwrap_or("");
        metrics.retain(|x| x.get("name").and_then(|v| v.as_str()) != Some(mname));
        metrics.push(item);
    }

    let mut commands: Vec<serde_json::Value> = if let Some(ov) = commands_override {
        normalize_commands_array(ov)
    } else {
        cur.get("commands")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    for spec in add_commands {
        let item = parse_command_shorthand(spec)?;
        let cname = item["name"].as_str().unwrap_or("");
        commands.retain(|x| x.get("name").and_then(|v| v.as_str()) != Some(cname));
        commands.push(item);
    }

    let mut body = json!({
        "device_type": id,
        "name": final_name,
        "description": cur.get("description").and_then(|v| v.as_str()).unwrap_or(""),
        "categories": cur.get("categories").cloned().unwrap_or_else(|| json!([])),
        "mode": cur.get("mode").and_then(|v| v.as_str()).unwrap_or("simple"),
        "metrics": metrics,
        "uplink_samples": cur.get("uplink_samples").cloned().unwrap_or_else(|| json!([])),
        "parameters": cur.get("parameters").cloned().unwrap_or_else(|| json!([])),
        "commands": commands,
    });
    if let Some(obj) = body.as_object_mut() {
        for key in [
            "default_offline_timeout_secs",
            "store_raw",
            "builtin_version",
            "ct_prov",
        ] {
            if let Some(v) = cur.get(key)
                && !v.is_null()
            {
                obj.insert(key.to_string(), v.clone());
            }
        }
    }

    let data = client.post("/device-types", &body).await?;
    Ok(CliResponse::success(
        json!({
            "device_type": id,
            "name": final_name,
            "metric_count": body["metrics"].as_array().map(|a| a.len()).unwrap_or(0),
            "command_count": body["commands"].as_array().map(|a| a.len()).unwrap_or(0),
            "result": data,
        }),
        format!(
            "Device type '{}' updated ({} metric(s), {} command(s))",
            id,
            body["metrics"].as_array().map(|a| a.len()).unwrap_or(0),
            body["commands"].as_array().map(|a| a.len()).unwrap_or(0),
        ),
    ))
}

/// Delete device type
pub async fn delete_device_type(client: &ApiClient, id: &str) -> Result<CliResponse> {
    client.delete(&format!("/device-types/{}", id)).await?;
    Ok(CliResponse::success(
        json!({ "id": id }),
        "Device type deleted",
    ))
}

/// RFC-3986 percent-encode a single URL path segment.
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

/// Trigger payload field analysis for a pending draft device.
pub async fn analyze_draft(client: &ApiClient, device_id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(device_id);
    let data = client
        .post(&format!("/devices/drafts/{}/analyze", enc_id), &json!({}))
        .await?;
    Ok(CliResponse::success(data, "Draft payload analyzed"))
}

/// Suggest matching existing device types for a pending draft device.
pub async fn suggest_draft_types(client: &ApiClient, device_id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(device_id);
    let data = client
        .get(&format!("/devices/drafts/{}/suggest-types", enc_id))
        .await?;
    Ok(CliResponse::success(
        data,
        "Matching device types suggested",
    ))
}

/// List pending device drafts (auto-discovered devices awaiting approval)
pub async fn list_drafts(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/devices/drafts").await?;
    Ok(CliResponse::success(data, "Device drafts listed"))
}

/// Get a specific device draft
pub async fn get_draft(client: &ApiClient, device_id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(device_id);
    let data = client.get(&format!("/devices/drafts/{}", enc_id)).await?;
    Ok(CliResponse::success(data, "Device draft retrieved"))
}

/// Approve a device draft
pub async fn approve_draft(
    client: &ApiClient,
    device_id: &str,
    name: Option<&str>,
    device_type: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(n) = name {
        body["device_name"] = json!(n);
    }
    if let Some(t) = device_type {
        body["existing_type"] = json!(t);
    }
    let enc_id = encode_path_segment(device_id);
    let data = client
        .post(&format!("/devices/drafts/{}/approve", enc_id), &body)
        .await?;
    Ok(CliResponse::success(data, "Device draft approved"))
}

/// Reject a device draft
pub async fn reject_draft(client: &ApiClient, device_id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(device_id);
    client
        .post(&format!("/devices/drafts/{}/reject", enc_id), &json!({}))
        .await?;
    Ok(CliResponse::success(
        json!({ "id": device_id }),
        "Device draft rejected",
    ))
}

/// Get auto-discovery configuration
pub async fn get_onboard_config(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/devices/drafts/config").await?;
    Ok(CliResponse::success(data, "Onboard config retrieved"))
}

/// Update auto-discovery configuration
pub async fn update_onboard_config(
    client: &ApiClient,
    enabled: Option<bool>,
    max_samples: Option<u32>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(e) = enabled {
        body["enabled"] = json!(e);
    }
    if let Some(m) = max_samples {
        body["max_samples"] = json!(m);
    }
    let data = client.put("/devices/drafts/config", &body).await?;
    Ok(CliResponse::success(data, "Onboard config updated"))
}

/// Write metric data point for a device
pub async fn write_metric(
    client: &ApiClient,
    id: &str,
    metric: &str,
    value: serde_json::Value,
    timestamp: Option<i64>,
) -> Result<CliResponse> {
    write_metric_with_options(client, id, metric, value, timestamp, None, None).await
}

/// Write metric data point for a device with optional virtual/AI provenance and display unit.
pub async fn write_metric_with_options(
    client: &ApiClient,
    id: &str,
    metric: &str,
    value: serde_json::Value,
    timestamp: Option<i64>,
    source: Option<&str>,
    unit: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({
        "metric": metric,
        "value": value,
    });
    if let Some(ts) = timestamp {
        body["timestamp"] = json!(ts);
    }
    if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
        body["source"] = json!(src);
        if matches!(src, "ai" | "virtual") {
            body["is_virtual"] = json!(true);
        }
    }
    if let Some(u) = unit.map(str::trim).filter(|s| !s.is_empty()) {
        body["unit"] = json!(u);
    }
    let data = client
        .post(&format!("/devices/{}/metrics", id), &body)
        .await?;
    Ok(CliResponse::success(
        data,
        format!(
            "Wrote metric '{metric}' to NeoMind's server-side store for device '{id}' \
             (virtual/simulated/direct metric write — NOT transmitted downstream to physical hardware; \
             use 'neomind device control {id} <command>' to send a downlink command)"
        ),
    ))
}

/// Normalize plausible 10-digit Unix seconds (`1e9..1e10`) to milliseconds.
fn normalize_unix_ts_ms(ts: i64) -> i64 {
    if (1_000_000_000..10_000_000_000).contains(&ts) {
        ts.saturating_mul(1000)
    } else {
        ts
    }
}

/// Parse flexible CLI timestamps (`-6h`, `-30m`, `-2d`, `-90s`, `+5m`, `now`,
/// ISO-8601 / RFC 3339, or Unix seconds/milliseconds) into Unix milliseconds.
pub fn parse_flexible_timestamp_ms(raw: &str) -> Result<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("timestamp cannot be empty");
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "now" | "0" | "0s" | "0m" | "0h" | "0d") {
        return Ok(chrono::Utc::now().timestamp_millis());
    }

    // Relative offset: `-6h`, `-30m`, `-2d`, `-90s`, `+5m`, or unsigned positive `30m`/`1h`/`2h`.
    if let Some(unit_ch) = lower.chars().last()
        && matches!(unit_ch, 's' | 'm' | 'h' | 'd')
    {
        let num_part = &lower[..lower.len() - 1];
        let valid_num = if num_part.starts_with('-') || num_part.starts_with('+') {
            num_part.len() > 1 && num_part[1..].bytes().all(|b| b.is_ascii_digit())
        } else {
            !num_part.is_empty() && num_part.bytes().all(|b| b.is_ascii_digit())
        };
        if valid_num && let Ok(amount) = num_part.parse::<i64>() {
            let unit_ms: i64 = match unit_ch {
                's' => 1_000,
                'm' => 60_000,
                'h' => 3_600_000,
                'd' => 86_400_000,
                _ => unreachable!(),
            };
            let delta_ms = amount.saturating_mul(unit_ms);
            return Ok(chrono::Utc::now()
                .timestamp_millis()
                .saturating_add(delta_ms));
        }
    }

    if let Ok(n) = trimmed.parse::<i64>() {
        return Ok(normalize_unix_ts_ms(n));
    }

    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(trimmed) {
        return Ok(dt.timestamp_millis());
    }

    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(trimmed, fmt) {
            use chrono::TimeZone as _;
            let ts_ms = match chrono::Local.from_local_datetime(&ndt).earliest() {
                Some(dt) => dt.timestamp_millis(),
                None => chrono::Utc.from_utc_datetime(&ndt).timestamp_millis(),
            };
            return Ok(ts_ms);
        }
    }

    anyhow::bail!(
        "Unrecognized timestamp '{trimmed}'. Accepted formats: relative offsets ('-6h', '-30m', '-2d'), ISO-8601 ('2026-12-16T10:00:00Z' or '2026-12-16 10:00:00'), or Unix ms/s."
    )
}

fn parse_timestamp_json_value(v: &serde_json::Value) -> Result<i64> {
    if let Some(i) = v.as_i64() {
        return Ok(normalize_unix_ts_ms(i));
    }
    if let Some(f) = v.as_f64()
        && f.is_finite()
    {
        return Ok(normalize_unix_ts_ms(f.round() as i64));
    }
    if let Some(s) = v.as_str() {
        return parse_flexible_timestamp_ms(s);
    }
    anyhow::bail!("Expected timestamp number or string, got {v}")
}

/// One timestamped multi-field batch point extracted from `--data`.
pub type SeriesPointEntry = (Option<i64>, serde_json::Map<String, serde_json::Value>);

/// Extract multi-timestamp batch points from `--data` when the caller supplies
/// a canonical JSON array of timestamped metric objects:
/// `[{"timestamp": "-2h", "temperature": 21.5, "humidity": 52}, ...]`
///
/// Raw metric values are preserved as JSON so API-side template schema validation
/// can enforce scalar field types cleanly while untyped arrays/objects remain valid.
/// Returns `Ok(None)` when `payload` is a single snapshot object.
pub fn extract_series_points(
    payload: serde_json::Value,
    default_ts: Option<i64>,
) -> Result<Option<Vec<SeriesPointEntry>>> {
    let Some(arr) = payload.as_array() else {
        return Ok(None);
    };
    if arr.is_empty() {
        anyhow::bail!("Batch --data array must contain at least one point object");
    }
    let mut points = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| {
            anyhow::anyhow!(
                "Batch --data array element #{idx} must be a JSON object with timestamp and metric fields"
            )
        })?;
        let mut ts_opt: Option<i64> = None;
        for ts_key in ["timestamp", "ts", "time"] {
            if let Some(tv) = obj.get(ts_key)
                && !tv.is_null()
            {
                ts_opt = Some(parse_timestamp_json_value(tv)?);
                break;
            }
        }
        let effective_ts = ts_opt.or(default_ts);

        let source_map = if let Some(inner) = obj.get("data").and_then(|v| v.as_object()) {
            inner
        } else {
            obj
        };
        let mut data_map = serde_json::Map::new();
        for (k, v) in source_map {
            let key = k.trim();
            if key.is_empty() || matches!(key, "_raw" | "timestamp" | "ts" | "time" | "quality") {
                continue;
            }
            data_map.insert(key.to_string(), v.clone());
        }
        if data_map.is_empty() {
            anyhow::bail!(
                "Batch --data array element #{idx} has no metric fields besides timestamp"
            );
        }
        points.push((effective_ts, data_map));
    }
    Ok(Some(points))
}

/// Extract sorted `(metric_name, value)` pairs from a batch JSON telemetry object.
/// Unwraps a webhook-style `{"data": {...}}` envelope when only envelope keys
/// (`data`, `timestamp`, `quality`) are present at the top level. Raw JSON values
/// are passed through for API-side schema validation and storage normalization.
pub fn extract_batch_metric_entries(
    payload: serde_json::Value,
) -> Result<Vec<(String, serde_json::Value)>> {
    let top = payload.as_object().ok_or_else(|| {
        anyhow::anyhow!(
            "Batch --data must be a JSON object (e.g. '{{\"temperature\":30,\"humidity\":60}}') or a JSON array of timestamped points (e.g. '[{{\"timestamp\":\"-2h\",\"temperature\":21.5}},{{\"timestamp\":\"-1h\",\"temperature\":22.5}}]')"
        )
    })?;
    let source_map = if let Some(inner) = top.get("data").and_then(|v| v.as_object()) {
        let is_webhook_envelope = top
            .keys()
            .all(|k| matches!(k.as_str(), "data" | "timestamp" | "quality"));
        if is_webhook_envelope { inner } else { top }
    } else {
        top
    };
    let mut entries: Vec<(String, serde_json::Value)> = Vec::with_capacity(source_map.len());
    for (k, v) in source_map {
        let key = k.trim();
        if key.is_empty() || key == "_raw" {
            continue;
        }
        entries.push((key.to_string(), v.clone()));
    }
    if entries.is_empty() {
        anyhow::bail!(
            "Batch --data JSON object has no metric fields (example: '{{\"temperature\":30,\"humidity\":60}}')"
        );
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

/// Write multiple metrics (or a multi-timestamp series) from a JSON payload in one CLI command and API request.
pub async fn write_metrics_batch(
    client: &ApiClient,
    id: &str,
    payload: serde_json::Value,
    timestamp: Option<i64>,
    source: Option<&str>,
    unit: Option<&str>,
) -> Result<CliResponse> {
    if let Some(series_points) = extract_series_points(payload.clone(), timestamp)? {
        let point_count = series_points.len();
        let mut total_values = 0usize;
        let mut metric_names = std::collections::BTreeSet::new();
        let points_json: Vec<serde_json::Value> = series_points
            .into_iter()
            .map(|(ts_opt, data_map)| {
                total_values += data_map.len();
                for k in data_map.keys() {
                    metric_names.insert(k.clone());
                }
                let mut pt = json!({
                    "data": serde_json::Value::Object(data_map),
                });
                if let Some(ts) = ts_opt {
                    pt["timestamp"] = json!(ts);
                }
                pt
            })
            .collect();
        let mut body = json!({
            "points": points_json,
        });
        if let Some(ts) = timestamp {
            body["timestamp"] = json!(ts);
        }
        if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
            body["source"] = json!(src);
            if matches!(src, "ai" | "virtual") {
                body["is_virtual"] = json!(true);
            }
        }
        if let Some(u) = unit.map(str::trim).filter(|s| !s.is_empty()) {
            body["unit"] = json!(u);
        }
        let resp_data = client
            .post(&format!("/devices/{}/metrics", id), &body)
            .await?;
        let metrics_joined: Vec<String> = metric_names.into_iter().collect();
        return Ok(CliResponse::success(
            resp_data,
            format!(
                "Wrote {point_count} point(s) ({total_values} metric value(s)) \
                 to NeoMind's server-side store for device '{id}' ({}) \
                 (virtual/simulated/direct metric write — NOT transmitted downstream to physical hardware; \
                 use 'neomind device control {id} <command>' to send a downlink command)",
                metrics_joined.join(", ")
            ),
        ));
    }

    let envelope_ts = if timestamp.is_none()
        && let Some(top) = payload.as_object()
        && top.get("data").and_then(|v| v.as_object()).is_some()
        && let Some(tv) = top.get("timestamp")
        && !tv.is_null()
    {
        Some(parse_timestamp_json_value(tv)?)
    } else {
        None
    };

    let entries = extract_batch_metric_entries(payload)?;
    let count = entries.len();
    let mut metric_names: Vec<String> = Vec::with_capacity(count);
    let mut data_map = serde_json::Map::with_capacity(count);
    for (metric, value) in entries {
        metric_names.push(metric.clone());
        data_map.insert(metric, value);
    }
    let mut body = json!({
        "data": serde_json::Value::Object(data_map),
    });
    if let Some(ts) = timestamp.or(envelope_ts) {
        body["timestamp"] = json!(ts);
    }
    if let Some(src) = source.map(str::trim).filter(|s| !s.is_empty()) {
        body["source"] = json!(src);
        if matches!(src, "ai" | "virtual") {
            body["is_virtual"] = json!(true);
        }
    }
    if let Some(u) = unit.map(str::trim).filter(|s| !s.is_empty()) {
        body["unit"] = json!(u);
    }
    let resp_data = client
        .post(&format!("/devices/{}/metrics", id), &body)
        .await?;
    Ok(CliResponse::success(
        resp_data,
        format!(
            "Wrote {count} metric(s) to NeoMind's server-side store for device '{id}' ({}) \
             (virtual/simulated/direct metric write — NOT transmitted downstream to physical hardware; \
             use 'neomind device control {id} <command>' to send a downlink command)",
            metric_names.join(", ")
        ),
    ))
}

/// Get webhook URL for a device
pub async fn get_webhook_url(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let data = client
        .get(&format!("/devices/{}/webhook-url", id))
        .await
        .map_err(|e| {
            let msg = e.to_string();
            if msg.contains("write-metric") {
                e
            } else {
                anyhow::anyhow!(
                    "{msg}\nHint: Only '--adapter-type webhook' devices have a webhook URL. Create with '--adapter-type webhook', or push simulated telemetry directly with 'neomind device write-metric {id} --data '{{\"temp\":25}}''."
                )
            }
        })?;
    Ok(CliResponse::success(data, "Webhook URL retrieved"))
}

fn extract_unique_device_types(devices: &[serde_json::Value]) -> Vec<String> {
    let mut set = std::collections::BTreeSet::new();
    for d in devices {
        if let Some(dt) = d
            .get("device_type")
            .or_else(|| d.get("type"))
            .and_then(|v| v.as_str())
            && !dt.trim().is_empty()
        {
            set.insert(dt.trim().to_string());
        }
    }
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a fake data URL of the requested byte size.
    fn fake_data_url(bytes: usize, mime: &str) -> String {
        let prefix = format!("data:{};base64,", mime);
        let pad = bytes.saturating_sub(prefix.len());
        format!("{}{}", prefix, "A".repeat(pad))
    }

    /// Build a typical API response shape wrapping a telemetry payload.
    fn wrap_telemetry(device_id: &str, data_obj: serde_json::Value) -> serde_json::Value {
        json!({
            "success": true,
            "data": {
                "device_id": device_id,
                "data": data_obj,
                "start": 0,
                "end": 0
            }
        })
    }

    /// CLI `device get` projects commands to the `--params` input contract:
    /// name / description / parameters / params_example, and omits protocol
    /// samples / payload_template that confuse models into wrapping envelopes.
    #[test]
    fn sanitize_projects_commands_to_params_example_contract() {
        let raw = json!({
            "data": {
                "device": {"id": "eink-1"},
                "metrics": {},
                "commands": [{
                    "name": "render_text",
                    "display_name": "Render Text",
                    "description": "Display text",
                    "payload_template": "{\"cmd\":\"render_text\",\"params\":{\"text\":\"${text}\"}}",
                    "samples": [{"cmd":"render_text","params":{"text":"weather"}}],
                    "parameters": [{
                        "name": "text",
                        "data_type": "String",
                        "required": true
                    }]
                }]
            }
        });
        let out = sanitize_device_current(&raw, "eink-1");
        let cmd = &out["data"]["commands"][0];
        assert_eq!(cmd["name"], "render_text");
        assert_eq!(cmd["description"], "Display text");
        assert_eq!(cmd["params_example"]["text"], "Hello");
        assert_eq!(
            cmd["shell_example"],
            json!({
                "command": "neomind device control eink-1 render_text",
                "params": { "text": "Hello" }
            }),
            "device shell_example must be canonical structured {{command, params}}: {cmd}"
        );
        assert!(cmd.get("samples").is_none(), "samples omitted: {cmd}");
        assert!(
            cmd.get("payload_template").is_none(),
            "payload_template omitted: {cmd}"
        );
        assert!(
            cmd["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["name"] == "text" && p["required"] == true)
        );
    }

    /// No validated params_example → omit shell_example (do not invent one).
    #[test]
    fn shell_example_omitted_without_params_example() {
        let mut proj = json!({
            "name": "render_text",
            "description": "Display text",
            "parameters": [{"name": "text", "required": true}],
        });
        attach_device_shell_example(&mut proj, "eink-1", "render_text");
        assert!(
            proj.get("shell_example").is_none(),
            "must omit broken executable example: {proj}"
        );
    }

    #[test]
    fn shell_single_quote_escapes_embedded_apostrophe() {
        assert_eq!(shell_single_quote("a"), "'a'");
        assert_eq!(shell_single_quote("it's"), "'it'\\''s'");
        assert_eq!(
            device_control_cli_example("d1", "render_text", &json!({"text": "你好 it's ok"}))
                .as_deref(),
            Some(r#"neomind device control d1 render_text --params '{"text":"你好 it'\''s ok"}'"#)
        );
        assert_eq!(
            device_control_shell_example("d1", "render_text", &json!({"text": "你好 it's ok"})),
            Some(json!({
                "command": "neomind device control d1 render_text",
                "params": { "text": "你好 it's ok" }
            }))
        );
        assert!(device_control_shell_example("d1", "x", &json!([])).is_none());
        assert!(device_control_cli_example("d1", "x", &json!([])).is_none());
    }

    /// `--metric` keeps only the requested field; metric keys with dots
    /// (`values.battery`) must match as flat keys, not JSON-pointer paths.
    #[test]
    fn test_filter_single_metric_keeps_only_requested() {
        let mut resp = json!({
            "data": {
                "metrics": {
                    "values.battery": {"value": 84, "unit": "%", "timestamp": 1000},
                    "temperature": {"value": 25.0, "unit": "C", "timestamp": 1000},
                    "values.image": {"value": "data:image/jpeg;base64,AAAA", "unit": null, "timestamp": 1000}
                },
                "device": {"id": "dev-001"}
            }
        });
        filter_metrics(&mut resp, &["values.battery".to_string()]);
        let metrics = resp["data"]["metrics"].as_object().unwrap();
        assert_eq!(metrics.len(), 1, "only the requested field remains");
        assert!(
            metrics.contains_key("values.battery"),
            "dotted key matched as flat key"
        );
        assert!(
            !metrics.contains_key("values.image"),
            "big inference-ish field dropped"
        );
        assert_eq!(
            resp["data"]["device"]["id"], "dev-001",
            "metadata untouched"
        );
    }

    /// Missing field falls back to all metrics + a `_note`, not an error.
    #[test]
    fn test_filter_single_metric_missing_field_adds_note() {
        let mut resp = json!({
            "data": {
                "metrics": {
                    "values.battery": {"value": 84, "unit": "%", "timestamp": 1000}
                }
            }
        });
        filter_metrics(&mut resp, &["values.nonexistent".to_string()]);
        assert_eq!(
            resp["data"]["metrics"].as_object().unwrap().len(),
            1,
            "all metrics kept when field absent"
        );
        let note = resp["data"]["_note"].as_str().unwrap();
        assert!(
            note.contains("not found"),
            "note explains the miss: {}",
            note
        );
    }

    /// No `data.metrics` at all is a no-op (must not panic).
    #[test]
    fn test_filter_single_metric_no_metrics_is_noop() {
        let mut resp = json!({"data": {"device": {"id": "dev-001"}}});
        filter_metrics(&mut resp, &["values.battery".to_string()]);
        assert_eq!(resp["data"]["device"]["id"], "dev-001");
    }

    /// Single image metric → array replaced with summary object, latest
    /// value preserved for downstream slim.
    #[test]
    fn test_summarize_single_image_metric_replaced() {
        let device_id = "dev-001";
        let metric = "values.image";
        let url = fake_data_url(40_000, "image/jpeg");
        let response = wrap_telemetry(
            device_id,
            json!({
                metric: [
                    {"timestamp": 1000, "value": fake_data_url(40_000, "image/jpeg")},
                    {"timestamp": 2000, "value": fake_data_url(40_000, "image/jpeg")},
                    {"timestamp": 3000, "value": url.clone()}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);

        let summary = &out["data"]["data"][metric];
        assert_eq!(summary["_image_history_summary"], true);
        assert_eq!(summary["page_count"], 3);
        assert_eq!(summary["metric"], metric);
        assert_eq!(summary["device_id"], device_id);
        assert_eq!(summary["earliest_ts"], 1000);
        assert_eq!(summary["latest_ts"], 3000);
        assert_eq!(
            summary["interval_avg_ms"],
            1_000_000, // (3000-1000)*1000/(3-1) — true milliseconds
        );
        // latest_value carries the FULL data URL of the NEWEST point
        // (slim layer will cache it).
        assert_eq!(summary["latest_value"], url);
        // Note mentions count + latest_value; no write/vision-leading tip.
        let note = summary["note"].as_str().unwrap();
        assert!(
            note.contains("3 telemetry point"),
            "note should mention point count: {}",
            note
        );
        assert!(
            note.contains("latest_value"),
            "note should mention latest_value: {}",
            note
        );
        assert!(
            !note.contains("vision"),
            "note must not urge vision tool: {}",
            note
        );
    }

    /// Mixed request (image metric + numeric metric) → only the image
    /// metric is summarized, the numeric metric flows through untouched.
    #[test]
    fn test_summarize_mixed_metrics_only_image_replaced() {
        let device_id = "dev-002";
        let response = wrap_telemetry(
            device_id,
            json!({
                "values.image": [
                    {"timestamp": 1000, "value": fake_data_url(40_000, "image/png")}
                ],
                "values.temperature": [
                    {"timestamp": 1000, "value": 23.5},
                    {"timestamp": 2000, "value": 24.0}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);

        // Image metric transformed.
        assert_eq!(
            out["data"]["data"]["values.image"]["_image_history_summary"],
            true
        );
        assert_eq!(out["data"]["data"]["values.image"]["page_count"], 1);
        // Multi-metric query → no per-metric point total (pagination total
        // spans all metrics and cannot be attributed).
        assert!(
            out["data"]["data"]["values.image"]
                .get("telemetry_point_total")
                .is_none()
        );

        // Numeric metric untouched.
        assert!(out["data"]["data"]["values.temperature"].is_array());
        assert_eq!(out["data"]["data"]["values.temperature"][0]["value"], 23.5);
    }

    /// Empty history (no data points) → pass through untouched.
    #[test]
    fn test_summarize_empty_history_untouched() {
        let device_id = "dev-003";
        let response = wrap_telemetry(
            device_id,
            json!({
                "values.image": []
            }),
        );

        let out = summarize_image_history(&response, device_id);
        // Empty array stays empty array (not turned into a summary).
        assert!(out["data"]["data"]["values.image"].is_array());
    }

    /// URL-form image values (http/https + image extension) are detected
    /// just like data URLs.
    #[test]
    fn test_summarize_detects_image_urls() {
        let device_id = "dev-004";
        let response = wrap_telemetry(
            device_id,
            json!({
                "snapshots": [
                    {"timestamp": 1000, "value": "https://camera.example.com/snapshots/img1.jpg"},
                    {"timestamp": 2000, "value": "https://camera.example.com/snapshots/img2.jpg?token=abc"}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["snapshots"];
        assert_eq!(summary["_image_history_summary"], true);
        assert_eq!(summary["page_count"], 2);
        assert_eq!(
            summary["latest_value"],
            "https://camera.example.com/snapshots/img2.jpg?token=abc"
        );
    }

    /// v0.9.6 regression guard: image metrics now store `/api/images/...` URLs
    /// (file-backed), not base64. `is_image_value` must recognize them so
    /// `device history` still synthesizes the image summary + latest_value.
    #[test]
    fn test_summarize_detects_api_images_urls() {
        let device_id = "dev-004b";
        let response = wrap_telemetry(
            device_id,
            json!({
                "values.image": [
                    {"timestamp": 1000, "value": "/api/images/dev-004b/values.image/1700000000.jpg"},
                    {"timestamp": 2000, "value": "/api/images/dev-004b/values.image/1700000001.jpg"}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["values.image"];
        assert_eq!(summary["_image_history_summary"], true);
        assert_eq!(summary["page_count"], 2);
        assert_eq!(
            summary["latest_value"],
            "/api/images/dev-004b/values.image/1700000001.jpg"
        );
    }

    /// The telemetry API returns newest-first pages; extremes and
    /// `latest_value` must come from timestamps, not array position.
    /// Truncation and the single-metric point total come from pagination.
    #[test]
    fn test_summarize_descending_page_and_pagination() {
        let device_id = "dev-101";
        let mut response = wrap_telemetry(
            device_id,
            json!({
                "image_data": [
                    // Newest first — the API's actual order. Two of these
                    // are same-second burst frames (one telemetry point).
                    {"timestamp": 1794221191, "value": "/api/images/dev-101/image_data/1794221191_new.jpg"},
                    {"timestamp": 1794185758, "value": "/api/images/dev-101/image_data/1794185758_mid1.jpg"},
                    {"timestamp": 1794185758, "value": "/api/images/dev-101/image_data/1794185758_mid2.jpg"},
                    {"timestamp": 1794183570, "value": "/api/images/dev-101/image_data/1794183570_old.jpg"}
                ]
            }),
        );
        response["data"]["metrics"] = json!(["image_data"]);
        response["data"]["pagination"] = json!({
            "offset": 0, "limit": 100, "total": 356, "next_cursor": 1794183570
        });

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert_eq!(summary["page_count"], 4);
        assert_eq!(summary["truncated"], true, "next_cursor present");
        assert_eq!(summary["telemetry_point_total"], 356);
        assert_eq!(
            summary["earliest_ts"], 1794183570,
            "min regardless of order"
        );
        assert_eq!(summary["latest_ts"], 1794221191, "max regardless of order");
        assert_eq!(
            summary["latest_value"], "/api/images/dev-101/image_data/1794221191_new.jpg",
            "latest_value is the NEWEST frame, not points.last()"
        );
        assert_eq!(
            summary["interval_avg_ms"],
            (1794221191 - 1794183570) * 1000 / 3
        );
        let note = summary["note"].as_str().unwrap();
        assert!(
            note.contains("one file per frame"),
            "note states the frame-count basis (file store, not points): {}",
            note
        );
        assert!(note.contains("undercount"));
        assert!(
            !note.contains("1970-01-21"),
            "note must render real dates, not 1970: {}",
            note
        );
    }

    /// Untruncated single page → truncated=false, exact total reported,
    /// no truncation tag in the note.
    #[test]
    fn test_summarize_untruncated_single_page() {
        let device_id = "dev-102";
        let mut response = wrap_telemetry(
            device_id,
            json!({
                "image_data": [
                    {"timestamp": 1794183570, "value": "/api/images/dev-102/image_data/a.jpg"},
                    {"timestamp": 1794183580, "value": "/api/images/dev-102/image_data/b.jpg"},
                    {"timestamp": 1794183590, "value": "/api/images/dev-102/image_data/c.jpg"}
                ]
            }),
        );
        response["data"]["metrics"] = json!(["image_data"]);
        response["data"]["pagination"] = json!({
            "offset": 0, "limit": 100, "total": 3, "next_cursor": null
        });

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert_eq!(summary["truncated"], false);
        assert_eq!(summary["telemetry_point_total"], 3);
        assert_eq!(
            summary["latest_value"],
            "/api/images/dev-102/image_data/c.jpg"
        );
        let note = summary["note"].as_str().unwrap();
        assert!(!note.contains("truncated"), "note: {}", note);
    }

    /// Exactly-full page, no cursor, total says all points delivered →
    /// truncated=false. A page whose length equals the limit must NOT be
    /// reported as "more follow" when the total proves otherwise.
    #[test]
    fn test_summarize_exactly_full_page_not_truncated() {
        let device_id = "dev-103";
        let mut points = Vec::new();
        for i in 0..100 {
            points.push(json!({
                "timestamp": 1794183570 + i,
                "value": format!("/api/images/dev-103/image_data/{i}.jpg")
            }));
        }
        let mut response = wrap_telemetry(device_id, json!({"image_data": points}));
        response["data"]["metrics"] = json!(["image_data"]);
        response["data"]["pagination"] = json!({
            "offset": 0, "limit": 100, "total": 100, "next_cursor": null
        });

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert_eq!(summary["page_count"], 100);
        assert_eq!(
            summary["truncated"], false,
            "total == page count — all delivered"
        );
        assert_eq!(summary["telemetry_point_total"], 100);
        let note = summary["note"].as_str().unwrap();
        assert!(!note.contains("truncated"), "note: {}", note);
        assert!(!note.contains("unknown"), "note: {}", note);
    }

    /// A cursor on an exactly-full page must not win over `total == page`.
    /// The handler used to set next_cursor whenever page_len >= limit.
    #[test]
    fn test_summarize_cursor_does_not_override_exact_total() {
        let device_id = "dev-103b";
        let mut points = Vec::new();
        for i in 0..100 {
            points.push(json!({
                "timestamp": 1794183570 + i,
                "value": format!("/api/images/dev-103b/image_data/{i}.jpg")
            }));
        }
        let mut response = wrap_telemetry(device_id, json!({"image_data": points}));
        response["data"]["metrics"] = json!(["image_data"]);
        response["data"]["pagination"] = json!({
            "offset": 0, "limit": 100, "total": 100, "next_cursor": 1794183570
        });

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert_eq!(summary["truncated"], false);
        assert_eq!(summary["telemetry_point_total"], 100);
    }

    /// CONSUMPTION-contract test (2026-11-10): a hand-built API response
    /// in the exact shape `build_pagination` emits — this validates the
    /// CLI consumer, NOT the handler's assembly (that is covered by the
    /// api-side contract tests and the zero-model isolated-API smoke).
    /// Scenario: first metric EMPTY (the incident shape), image metric
    /// with a full 100-point page but 400 total + a next_cursor in
    /// `per_metric`. The summary must read per_metric BY METRIC NAME —
    /// reporting the image metric's real total/cursor instead of
    /// "truncation unknown" — while legacy single-metric responses keep
    /// the top-level path.
    #[test]
    fn test_summarize_consumes_per_metric_pagination_contract() {
        let device_id = "dev-110";
        let mut points = Vec::new();
        for i in 0..100 {
            points.push(json!({
                "timestamp": 1794183570 + i,
                "value": format!("/api/images/dev-110/image_data/{i}.jpg")
            }));
        }
        let mut response = wrap_telemetry(
            device_id,
            json!({
                "values.devSn": [],       // first metric: EMPTY (incident shape)
                "image_data": points
            }),
        );
        response["data"]["metrics"] = json!(["values.devSn", "image_data"]);
        // Golden multi-metric pagination EXACTLY as the API's
        // build_pagination(None, ...) emits: no top-level total/cursor,
        // per_metric carries each metric's truth.
        response["data"]["pagination"] = json!({
            "offset": 0,
            "limit": 100,
            "per_metric": {
                "values.devSn": {"total": 0},
                "image_data": {"total": 400, "next_cursor": 1794183600}
            }
        });

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert_eq!(summary["page_count"], 100);
        assert_eq!(
            summary["truncated"], true,
            "per_metric cursor => more pages"
        );
        assert_eq!(
            summary["telemetry_point_total"], 400,
            "per_metric total surfaces instead of 'truncation unknown'"
        );
        // The empty first metric is NOT summarized (no points) and never
        // leaks a page-level total again.
        assert!(out["data"]["data"]["values.devSn"].is_array());
        // Legacy single-metric responses (top-level total/cursor, no
        // per_metric key) still work — covered by the dedicated tests above.
    }

    /// No pagination context at all (synthetic/legacy shape) → truncation
    /// is UNKNOWN: the field is omitted and the note says so, rather than
    /// guessing false.
    #[test]
    fn test_summarize_truncation_unknown_omitted() {
        let device_id = "dev-104";
        let response = wrap_telemetry(
            device_id,
            json!({
                "image_data": [
                    {"timestamp": 1794183570, "value": "/api/images/dev-104/image_data/a.jpg"}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"]["image_data"];
        assert!(
            summary.get("truncated").is_none(),
            "unknown truncation must be omitted, got {}",
            summary["truncated"]
        );
        let note = summary["note"].as_str().unwrap();
        assert!(
            note.contains("truncation unknown"),
            "note flags the unknown: {}",
            note
        );
    }

    /// Non-image history (numeric only) → completely untouched.
    #[test]
    fn test_summarize_non_image_history_passthrough() {
        let device_id = "dev-005";
        let original = wrap_telemetry(
            device_id,
            json!({
                "values.temperature": [
                    {"timestamp": 1000, "value": 23.5},
                    {"timestamp": 2000, "value": 24.0}
                ]
            }),
        );

        let out = summarize_image_history(&response_clone(&original), device_id);
        assert_eq!(out, original, "non-image response must be unchanged");
    }

    fn response_clone(v: &serde_json::Value) -> serde_json::Value {
        v.clone()
    }

    /// Unexpected response shape (no /data/data path) → pass through
    /// untouched, do not crash.
    #[test]
    fn test_summarize_unexpected_shape_passthrough() {
        let weird = json!({
            "success": true,
            "data": "just a string, not an object"
        });
        let out = summarize_image_history(&weird, "dev-x");
        assert_eq!(out, weird);

        let weird2 = json!({"no_data_key": true});
        let out2 = summarize_image_history(&weird2, "dev-x");
        assert_eq!(out2, weird2);
    }

    /// is_image_value heuristic coverage.
    #[test]
    fn test_is_image_value_heuristic() {
        assert!(is_image_value("data:image/jpeg;base64,/9j/4AAQ"));
        assert!(is_image_value("data:image/png;base64,iVBORw0KGgo="));
        assert!(is_image_value("https://example.com/img.jpg"));
        assert!(is_image_value("http://cam.local/snap.PNG"));
        assert!(is_image_value("https://cdn.com/x.JPEG"));
        assert!(is_image_value(
            "https://cdn.com/path/img.webp?token=long-signed-url-xyz"
        ));

        // Negative cases.
        assert!(!is_image_value("https://example.com/page.html"));
        assert!(!is_image_value("https://example.com/api/data"));
        assert!(!is_image_value("data:application/json;base64,e30="));
        assert!(!is_image_value("just a regular string"));
        assert!(!is_image_value("23.5"));
    }

    /// Image / binary payloads are NEVER char-truncated by
    /// sanitize_metric_value, regardless of the `NEOMIND_JSON` env. The old
    /// env-gated passthrough was unreliable across in-process / subprocess /
    /// nested call chains; the new logic is data-type-based, so these tests
    /// call the function directly.
    #[test]
    fn test_sanitize_metric_value_image_passthrough_no_env() {
        // data: image URL — the NE301 `device get --metric image_data` case
        // that was being truncated to "<truncated, 42307 bytes total>".
        let data_url = format!("data:image/jpeg;base64,{}", "A".repeat(42_000));
        let out = sanitize_metric_value(&json!(data_url))
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            !out.contains("<truncated"),
            "data:image/ must not be truncated: {}",
            &out[..out.len().min(80)]
        );
        assert!(out.starts_with("data:image/jpeg;base64,"));

        // Internal file-backed image URL (v0.9.6 storage format).
        let internal = "/api/images/ne301-1/image_data/1700000001.jpg";
        let out = sanitize_metric_value(&json!(internal))
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(out, internal);

        // External image URL (>80 bytes, image extension).
        let ext = format!(
            "https://cdn.example.com/cam/snapshots/deep-path/signed-token-{}.jpg",
            "a".repeat(100)
        );
        let out = sanitize_metric_value(&json!(ext))
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(out, ext);
    }

    /// Bare base64 (no `data:` prefix) >512 chars of pure base64 alphabet is
    /// treated as raw binary and passed through untruncated.
    #[test]
    fn test_sanitize_metric_value_bare_base64_passthrough() {
        let blob = "A".repeat(5_000);
        let out = sanitize_metric_value(&json!(blob))
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(out, blob);
    }

    /// Non-image long text is still truncated (terminal friendliness).
    #[test]
    fn test_sanitize_metric_value_truncates_plain_long_text() {
        let long = "ordinary telemetry note with spaces and words ".repeat(50);
        let out = sanitize_metric_value(&json!(long))
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            out.contains("<truncated"),
            "non-image long text should be truncated: {}",
            &out[..out.len().min(80)]
        );
    }

    /// Short strings pass through unchanged.
    #[test]
    fn test_sanitize_metric_value_short_passthrough() {
        let out = sanitize_metric_value(&json!("23.5"))
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(out, "23.5");
    }

    /// format_ts converts SECOND timestamps to RFC 3339 (point timestamps
    /// are seconds; the old millis interpretation rendered 1970 dates).
    #[test]
    fn test_format_ts_converts_seconds() {
        // 2026-11-09T00:19:30Z — the first NE301 frame of 2026-11-09
        // (08:19:30 Asia/Shanghai).
        let s = format_ts(1_794_183_570_i64);
        assert!(s.starts_with("2026-11-09T00:19:30"), "got {}", s);
    }

    /// After ApiClient unwraps ApiResponse, `/devices/{id}/current` arrives
    /// flat (`{device, metrics, commands}`): sanitization, command projection,
    /// and `--metric` filtering must work directly on the unwrapped shape.
    #[test]
    fn sanitize_and_filter_work_on_unwrapped_device_current() {
        let raw = json!({
            "device": {"id": "eink-1"},
            "metrics": {
                "values.battery": {"value": 88, "unit": "%", "timestamp": 1000},
                "temperature": {"value": 24.5, "unit": "C", "timestamp": 1000}
            },
            "commands": [{
                "name": "render_text",
                "display_name": "Render Text",
                "description": "Display text",
                "payload_template": "{\"cmd\":\"render_text\"}",
                "samples": [{"cmd": "render_text"}],
                "parameters": [{
                    "name": "text",
                    "data_type": "String",
                    "required": true
                }]
            }]
        });
        let mut out = sanitize_device_current(&raw, "eink-1");
        assert!(out.get("data").is_none(), "must remain single-layer: {out}");
        assert_eq!(
            out["commands"][0]["shell_example"]["command"],
            "neomind device control eink-1 render_text"
        );
        assert!(out["commands"][0].get("payload_template").is_none());

        filter_metrics(&mut out, &["values.battery".to_string()]);
        let metrics = out["metrics"].as_object().unwrap();
        assert_eq!(metrics.len(), 1);
        assert!(metrics.contains_key("values.battery"));
    }

    /// After ApiClient unwraps ApiResponse, `/devices/{id}/telemetry` arrives
    /// with `device_id`, `data`, `pagination`, and `metrics` at top level.
    #[test]
    fn summarize_image_history_works_on_unwrapped_telemetry() {
        let device_id = "dev-001";
        let metric = "values.image";
        let url = fake_data_url(40_000, "image/jpeg");
        let unwrapped = json!({
            "device_id": device_id,
            "metrics": [metric],
            "pagination": { "limit": 50, "total": 2, "next_cursor": null },
            "data": {
                metric: [
                    {"timestamp": 2000, "value": url.clone()},
                    {"timestamp": 1000, "value": fake_data_url(40_000, "image/jpeg")}
                ]
            }
        });
        let out = summarize_image_history(&unwrapped, device_id);
        let summary = &out["data"][metric];
        assert_eq!(summary["_image_history_summary"], true);
        assert_eq!(summary["page_count"], 2);
        assert_eq!(summary["telemetry_point_total"], 2);
        assert_eq!(summary["truncated"], false);
        assert_eq!(summary["latest_value"], url);
    }

    #[test]
    fn parse_time_range_accepts_multi_char_units() {
        let now = 1_700_000_000_i64;
        assert_eq!(
            parse_time_range_to_timestamp("30min", now),
            Some(now - 30 * 60)
        );
        assert_eq!(
            parse_time_range_to_timestamp("2hr", now),
            Some(now - 2 * 3600)
        );
        assert_eq!(
            parse_time_range_to_timestamp("7days", now),
            Some(now - 7 * 86400)
        );
        assert_eq!(
            parse_time_range_to_timestamp("1wk", now),
            Some(now - 7 * 86400)
        );
        assert_eq!(
            parse_time_range_to_timestamp("1mo", now),
            Some(now - 30 * 86400)
        );
        assert_eq!(
            parse_time_range_to_timestamp("24h", now),
            Some(now - 24 * 3600)
        );
    }

    #[test]
    fn parse_time_range_rejects_invalid() {
        let now = 1_700_000_000_i64;
        assert!(parse_time_range_to_timestamp("bogus", now).is_none());
        assert!(parse_time_range_to_timestamp("0h", now).is_none());
        assert!(parse_time_range_to_timestamp("-1h", now).is_none());
        assert!(parse_time_range_to_timestamp("30", now).is_none());
    }

    #[test]
    fn device_is_online_uses_status_only() {
        assert!(device_is_online(
            &json!({"status": "online", "online": false})
        ));
        assert!(!device_is_online(
            &json!({"status": "offline", "online": true})
        ));
        assert!(!device_is_online(&json!({"online": true})));
    }

    #[test]
    fn compact_device_entry_exposes_four_state_fields() {
        let entry = compact_device_entry(&json!({
            "id": "d1",
            "name": "Cam",
            "status": "online",
            "online": true,
            "transport_connected": true,
            "last_seen": null,
            "effective_offline_timeout_secs": 300
        }));
        assert_eq!(entry["transport_connected"], true);
        assert!(entry["last_seen"].is_null());
        assert_eq!(entry["effective_offline_timeout_secs"], 300);
    }

    #[tokio::test]
    async fn list_devices_reports_pagination_total_and_truncation() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = json!({
                "success": true,
                "data": {
                    "devices": [
                        {"id":"d1","name":"A","status":"online","device_type":"cam","online":true,"transport_connected":true,"last_seen":null,"effective_offline_timeout_secs":60}
                    ],
                    "count": 1,
                    "pagination": {"page":1,"limit":100,"total":150,"total_pages":2}
                }
            }).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });
        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = list_devices(&client, None, None, true).await.unwrap();
        assert!(out.success);
        let s = &out.data.as_ref().unwrap()["summary"];
        assert_eq!(s["total"], 150);
        assert_eq!(s["returned"], 1);
        assert_eq!(s["truncated"], true);
        assert_eq!(s["online"], 1);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn get_device_ro_success_has_no_suggestion() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = json!({
                "success": true,
                "data": {
                    "id": "d1",
                    "name": "Sensor",
                    "status": "online",
                    "metrics": {"temperature": {"value": 21.5}}
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = get_device(&client, "d1", &[], false).await.unwrap();
        assert!(out.success);
        assert!(
            out.suggestion.is_none(),
            "RO device get must not carry a follow-up suggestion: {:?}",
            out.suggestion
        );
        server.await.unwrap();
    }

    #[serial_test::serial]
    #[test]
    fn sanitize_orders_commands_before_metrics_and_materializes_bare_base64_bmp() {
        let _lock = crate::auto_auth::DATA_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("NEOMIND_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_DATA_DIR", tmp.path()) };

        // Construct a >512-byte bare base64 BMP (EK410 frame_preview_b64 shape)
        let mut bmp_bytes = vec![0u8; 600];
        bmp_bytes[0] = b'B';
        bmp_bytes[1] = b'M';
        let bare_b64 = base64::engine::general_purpose::STANDARD.encode(&bmp_bytes);
        assert!(looks_like_base64_blob(&bare_b64));

        // Intentionally put `metrics` BEFORE `commands` in input to verify reordering
        let raw = json!({
            "device": {"id": "dc7ec7d9", "name": "EK410-dc7ec7d9"},
            "metrics": {
                "frame_preview_b64": {"value": bare_b64},
                "battery_percent": {"value": 98}
            },
            "commands": [{
                "name": "render_text",
                "display_name": "Render Text",
                "description": "Display text",
                "parameters": [{"name": "text", "data_type": "String", "required": true}]
            }]
        });

        let out = sanitize_device_current(&raw, "dc7ec7d9");

        // 1. Key order must be device -> commands -> metrics
        let keys: Vec<&String> = out.as_object().unwrap().keys().collect();
        let cmd_idx = keys.iter().position(|k| k.as_str() == "commands").unwrap();
        let metrics_idx = keys.iter().position(|k| k.as_str() == "metrics").unwrap();
        assert!(
            cmd_idx < metrics_idx,
            "commands must precede metrics in serialized output, got keys: {keys:?}"
        );

        // 2. Bare base64 BMP must be materialized to /api/images/.../*.bmp
        let preview_val = out["metrics"]["frame_preview_b64"]["value"]
            .as_str()
            .expect("materialized preview URL");
        assert!(
            preview_val.starts_with("/api/images/dc7ec7d9/frame_preview_b64/")
                && preview_val.ends_with(".bmp"),
            "expected materialized .bmp URL, got {preview_val}"
        );

        match prev {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_DATA_DIR", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_DATA_DIR") },
        }
    }

    #[tokio::test]
    async fn get_device_commands_only_omits_metrics_and_keeps_commands() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = json!({
                "success": true,
                "data": {
                    "device": {"id": "dc7ec7d9", "name": "EK410"},
                    "metrics": {"battery_percent": {"value": 100}, "heap_free": {"value": 12345}},
                    "commands": [{
                        "name": "render_text",
                        "display_name": "Render Text",
                        "description": "Display text",
                        "parameters": [{"name": "text", "data_type": "String", "required": true}]
                    }]
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = get_device(&client, "dc7ec7d9", &[], true).await.unwrap();
        assert!(out.success);
        let data = out.data.unwrap();
        assert!(
            data.get("metrics").is_none(),
            "--commands must omit metrics"
        );
        assert_eq!(data["commands"][0]["name"], "render_text");
        assert!(data["commands"][0].get("shell_example").is_some());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn control_device_dispatched_message_discourages_retry() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = json!({
                "success": true,
                "data": {
                    "sent": true,
                    "delivery_note": "delivered to 1 adapter(s) (broker publish); device acknowledgment: none; physical effect unverified"
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = control_device(
            &client,
            "dc7ec7d9",
            "render_text",
            json!({"text": "Hello", "color": "black", "bg": "white"}),
        )
        .await
        .unwrap();
        assert!(out.success);
        assert!(
            out.message
                .as_deref()
                .unwrap_or("")
                .contains("do not retry"),
            "dispatched message should discourage redundant retry/clear: {:?}",
            out.message
        );
        server.await.unwrap();
    }

    #[serial_test::serial]
    #[test]
    fn materialize_data_url_rejects_path_traversal_and_allows_safe_segments() {
        let _lock = crate::auto_auth::DATA_DIR_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("NEOMIND_DATA_DIR");
        let tmp = tempfile::tempdir().unwrap();
        // SAFETY: Test-scoped environment override serialized within the test harness.
        unsafe { std::env::set_var("NEOMIND_DATA_DIR", tmp.path()) };

        let data_url = "data:image/png;base64,iVBORw0KGgo=";

        // Traversal / unsafe device_id and metric_name must be rejected
        for (bad_dev, bad_metric) in [
            ("../escape", "image"),
            ("cam-01", "../../etc"),
            ("a/b", "image"),
            ("cam-01", "a\\b"),
            (".hidden", "image"),
            ("cam-01", ".hidden"),
            ("foo..bar", "image"),
            ("cam-01", "foo..bar"),
            ("", "image"),
            ("cam-01", ""),
            ("cam:01", "image"),
        ] {
            assert!(
                materialize_data_url(data_url, bad_dev, bad_metric).is_none(),
                "expected traversal/unsafe ({bad_dev:?}, {bad_metric:?}) to return None"
            );
        }

        // Valid device_id and metric_name materialize inside images_dir
        let url = materialize_data_url(data_url, "cam-01", "values.image")
            .expect("valid data URL should materialize");
        assert!(url.starts_with("/api/images/cam-01/values.image/"));
        assert!(url.ends_with(".png"));

        let filename = url.rsplit('/').next().unwrap();
        let expected_path = tmp
            .path()
            .join("images")
            .join("cam-01")
            .join("values.image")
            .join(filename);
        assert!(
            expected_path.exists(),
            "materialized file should exist inside images_dir: {}",
            expected_path.display()
        );

        match prev {
            // SAFETY: Test-scoped environment override serialized within the test harness.
            Some(v) => unsafe { std::env::set_var("NEOMIND_DATA_DIR", v) },
            // SAFETY: Test-scoped environment override serialized within the test harness.
            None => unsafe { std::env::remove_var("NEOMIND_DATA_DIR") },
        }
    }

    #[test]
    fn name_to_type_id_handles_non_ascii_names() {
        assert_eq!(name_to_type_id("Temp Sensor"), "temp_sensor");
        let zh = name_to_type_id("温湿度传感器");
        assert!(zh.starts_with("custom_"), "got {zh}");
        assert_eq!(zh.len(), "custom_".len() + 8);
    }

    #[test]
    fn metric_and_command_shorthand_parsers_build_canonical_mdl() {
        let m = parse_metric_shorthand("temp_c:float:°C").unwrap();
        assert_eq!(m["name"], "temp_c");
        assert_eq!(m["data_type"], "Float");
        assert_eq!(m["unit"], "°C");

        let b = parse_metric_shorthand("running:bool").unwrap();
        assert_eq!(b["data_type"], "Boolean");

        let c = parse_command_shorthand("set_speed:speed=float,mode").unwrap();
        assert_eq!(c["name"], "set_speed");
        assert_eq!(c["parameters"].as_array().unwrap().len(), 2);
        assert_eq!(c["parameters"][0]["data_type"], "Float");
        assert_eq!(c["parameters"][1]["data_type"], "String");

        assert!(parse_metric_shorthand("kw:float:kW,amp:float:A").is_err());
        assert!(parse_metric_shorthand("kw:string,amp:string").is_err());
    }

    #[test]
    fn build_connection_config_normalizes_topic_and_merges_flags() {
        let cfg = build_connection_config(
            Some(json!({"topic": "old/up", "commandTopic": "old/down"})),
            Some("factory/pump1/up"),
            None,
        );
        assert_eq!(cfg["telemetry_topic"], "factory/pump1/up");
        assert_eq!(cfg["command_topic"], "old/down");
        assert!(cfg.get("topic").is_none());
    }

    #[test]
    fn join_history_metrics_splits_trims_and_dedups() {
        assert_eq!(join_history_metrics(&[]), None);
        assert_eq!(join_history_metrics(&["  ".into(), " , ".into()]), None);
        assert_eq!(
            join_history_metrics(&["vibration_mm_s".into(), " temp_c , vibration_mm_s ".into()]),
            Some("vibration_mm_s,temp_c".to_string())
        );
    }

    #[test]
    fn build_device_list_retains_large_fleet_and_prioritizes_anomalies() {
        let mut devs = Vec::with_capacity(180);
        for i in 0..178usize {
            devs.push(json!({
                "id": format!("node-{i:03}"),
                "name": format!("Normal-{i:03}"),
                "status": "online",
                "online": true
            }));
        }
        devs.push(json!({
            "id": "chiller-168",
            "name": "Chiller-168-CRITICAL-OVERHEAT",
            "status": "online",
            "online": true
        }));
        devs.push(json!({
            "id": "valve-174",
            "name": "Valve-174-FAULT-OFFLINE",
            "status": "offline",
            "online": false
        }));

        let built = build_device_list(&devs);
        let list = built["list"].as_array().unwrap();
        assert_eq!(
            list.len(),
            180,
            "all 180 devices must be retained (no silent cap at 20)"
        );
        assert!(built.get("truncated").is_none());
        let first_two: Vec<&str> = list[..2]
            .iter()
            .map(|d| d["id"].as_str().unwrap())
            .collect();
        assert_eq!(first_two, vec!["chiller-168", "valve-174"]);
    }

    #[test]
    fn compact_device_types_payload_strips_verbose_schemas_and_preserves_summary() {
        let raw = json!({
            "device_types": [
                {
                    "device_type": "ne101_camera",
                    "name": "CamThink NE101",
                    "description": "Low-power camera",
                    "categories": ["Camera", "Sensing"],
                    "mode": "full",
                    "metrics": [
                        {"name": "ts", "display_name": "Timestamp", "data_type": "Integer"},
                        {"name": "values.battery", "display_name": "Battery", "data_type": "Integer", "unit": "%"}
                    ],
                    "commands": [
                        {"name": "capture", "display_name": "Capture", "parameters": []}
                    ],
                    "uplink_samples": [{"huge": "blob"}]
                }
            ]
        });
        let compact = compact_device_types_payload(raw);
        assert_eq!(compact["count"], 1);
        let entry = &compact["device_types"][0];
        assert_eq!(entry["device_type"], "ne101_camera");
        assert_eq!(entry["name"], "CamThink NE101");
        assert_eq!(entry["description"], "Low-power camera");
        assert_eq!(entry["categories"], json!(["Camera", "Sensing"]));
        assert_eq!(entry["metrics_count"], 2);
        assert_eq!(entry["metric_fields"], json!(["ts", "values.battery"]));
        assert_eq!(entry["commands_count"], 1);
        assert_eq!(entry["command_names"], json!(["capture"]));
        assert!(entry.get("metrics").is_none());
        assert!(entry.get("commands").is_none());
        assert!(entry.get("uplink_samples").is_none());
    }

    #[test]
    fn extract_batch_metric_entries_handles_flat_envelope_and_nested() {
        let flat = extract_batch_metric_entries(json!({
            "temperature": 30,
            "humidity": 60,
            "condition": "Sunny",
            "nested": {"pm25": 7}
        }))
        .expect("flat batch payload must parse");
        assert_eq!(flat.len(), 4);
        assert_eq!(flat[0], ("condition".to_string(), json!("Sunny")));
        assert_eq!(flat[1], ("humidity".to_string(), json!(60)));
        assert_eq!(flat[2], ("nested".to_string(), json!({"pm25": 7})));
        assert_eq!(flat[3], ("temperature".to_string(), json!(30)));

        let wrapped = extract_batch_metric_entries(json!({
            "timestamp": 1700000000,
            "data": {"temp": 25.5}
        }))
        .expect("webhook envelope must unwrap data");
        assert_eq!(wrapped, vec![("temp".to_string(), json!(25.5))]);

        assert!(extract_batch_metric_entries(json!({})).is_err());
        assert!(extract_batch_metric_entries(json!(42)).is_err());

        let now_ms = chrono::Utc::now().timestamp_millis();
        let rel = parse_flexible_timestamp_ms("-6h").expect("-6h must parse");
        assert!(
            (now_ms - rel - 6 * 3_600_000).abs() < 5_000,
            "expected ~6h ago, diff={}",
            now_ms - rel
        );
        for zero_form in ["now", "0", "0s", "0m", "0h", "0d"] {
            let z = parse_flexible_timestamp_ms(zero_form).expect("zero offset must parse");
            assert!(
                (z - now_ms).abs() < 5_000,
                "expected ~now for {zero_form}, diff={}",
                z - now_ms
            );
        }
        let plus_30m = parse_flexible_timestamp_ms("30m").expect("unsigned 30m must parse");
        assert!(
            (plus_30m - now_ms - 30 * 60_000).abs() < 5_000,
            "expected +30m, diff={}",
            plus_30m - now_ms
        );
        let plus_2h = parse_flexible_timestamp_ms("+2h").expect("+2h must parse");
        assert!(
            (plus_2h - now_ms - 2 * 3_600_000).abs() < 5_000,
            "expected +2h, diff={}",
            plus_2h - now_ms
        );
        assert!(parse_flexible_timestamp_ms("1.5h").is_err());
        assert!(parse_flexible_timestamp_ms("abc").is_err());
        assert_eq!(
            parse_flexible_timestamp_ms("1700000000").expect("10-digit seconds"),
            1_700_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ms("1700000000000").expect("13-digit ms"),
            1_700_000_000_000
        );
        assert_eq!(
            parse_flexible_timestamp_ms("2026-12-16T10:00:00Z").expect("RFC3339"),
            chrono::DateTime::parse_from_rfc3339("2026-12-16T10:00:00Z")
                .unwrap()
                .timestamp_millis()
        );

        let pts = extract_series_points(
            json!([
                {"timestamp": "2026-12-16T08:00:00Z", "temperature": 21.5, "humidity": 52},
                {"timestamp": "2026-12-16T09:00:00Z", "temperature": 22.8, "humidity": 55}
            ]),
            None,
        )
        .expect("series array must parse")
        .expect("series array returns Some");
        assert_eq!(pts.len(), 2);
        assert_eq!(pts[0].1.get("temperature"), Some(&json!(21.5)));

        assert!(
            extract_series_points(json!({"temperature": 22.5}), None)
                .expect("object payload returns Ok")
                .is_none(),
            "non-array payload must fall back to snapshot mode"
        );
    }

    #[test]
    fn filter_metrics_supports_multiple_fields_and_notes_missing() {
        use clap::Parser;

        let parsed = crate::dispatch::commands::Args::try_parse_from([
            "neomind",
            "device",
            "get",
            "9999",
            "--metric",
            "values.battery",
            "--metric",
            "values.image",
        ])
        .expect("repeated --metric flags must parse");
        match parsed.command {
            crate::dispatch::commands::Command::Device {
                device_cmd: crate::dispatch::commands::DeviceCommand::Get { metric, .. },
            } => assert_eq!(metric, vec!["values.battery", "values.image"]),
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let parsed_csv = crate::dispatch::commands::Args::try_parse_from([
            "neomind",
            "device",
            "get",
            "9999",
            "--metrics",
            "values.battery,values.temp_f",
        ])
        .expect("comma-separated --metrics alias must parse");
        match parsed_csv.command {
            crate::dispatch::commands::Command::Device {
                device_cmd:
                    crate::dispatch::commands::DeviceCommand::Get {
                        metric, metrics, ..
                    },
            } => {
                assert!(metric.is_empty());
                assert_eq!(metrics.as_deref(), Some("values.battery,values.temp_f"));
            }
            other => panic!("unexpected parsed command: {other:?}"),
        }

        let mut payload = json!({
            "device": { "id": "9999" },
            "metrics": {
                "values.battery": { "value": 76 },
                "values.temp_f": { "value": 32.0 },
                "values.image": { "value": "/api/images/9999/values.image/1.jpg" }
            }
        });
        filter_metrics(
            &mut payload,
            &[
                "values.battery".to_string(),
                "values.image".to_string(),
                "values.missing".to_string(),
            ],
        );
        let m = payload["metrics"].as_object().unwrap();
        assert_eq!(m.len(), 2);
        assert!(m.contains_key("values.battery"));
        assert!(m.contains_key("values.image"));
        assert!(
            payload["_note"]
                .as_str()
                .unwrap()
                .contains("values.missing")
        );

        let mut all_missing = json!({
            "metrics": { "values.battery": { "value": 76 } }
        });
        filter_metrics(&mut all_missing, &["nope".to_string(), "nope".to_string()]);
        assert_eq!(all_missing["metrics"].as_object().unwrap().len(), 1);
        assert_eq!(
            all_missing["_note"].as_str().unwrap(),
            "metric(s) not found: nope; showing all current metrics"
        );
    }

    #[test]
    fn summarize_image_history_preserves_chronological_url_frames() {
        let device_id = "cam-east";
        let metric = "values.image";
        let response = wrap_telemetry(
            device_id,
            json!({
                metric: [
                    {"timestamp": 1700000400, "value": "/api/images/cam-east/values.image/4.jpg"},
                    {"timestamp": 1700000300, "value": "/api/images/cam-east/values.image/3.jpg"},
                    {"timestamp": 1700000200, "value": "/api/images/cam-east/values.image/2.jpg"},
                    {"timestamp": 1700000100, "value": "/api/images/cam-east/values.image/1.jpg"}
                ]
            }),
        );

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"][metric];
        assert_eq!(summary["frames_sampled"], false);
        assert_eq!(
            summary["latest_value"],
            "/api/images/cam-east/values.image/4.jpg"
        );
        let frames = summary["frames"].as_array().expect("frames array expected");
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0]["timestamp"], 1700000100);
        assert_eq!(frames[0]["time"], format_ts(1700000100));
        assert_eq!(frames[0]["url"], "/api/images/cam-east/values.image/1.jpg");
        assert_eq!(frames[3]["timestamp"], 1700000400);
        assert_eq!(frames[3]["url"], "/api/images/cam-east/values.image/4.jpg");
        let note = summary["note"].as_str().unwrap();
        assert!(note.contains("frames"));
        assert!(!note.contains("vision"));
    }

    #[test]
    fn summarize_image_history_uniformly_samples_many_url_frames() {
        let device_id = "cam-west";
        let metric = "values.image";
        let points: Vec<serde_json::Value> = (0..30)
            .rev()
            .map(|i| {
                json!({
                    "timestamp": 1700000000 + i * 60,
                    "value": format!("/api/images/cam-west/values.image/{i}.jpg"),
                })
            })
            .collect();
        let response = wrap_telemetry(device_id, json!({ metric: points }));

        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"][metric];
        assert_eq!(summary["frames_sampled"], true);
        let frames = summary["frames"].as_array().expect("frames array expected");
        assert_eq!(frames.len(), MAX_IMAGE_HISTORY_FRAMES);
        assert_eq!(frames[0]["timestamp"], 1700000000);
        assert_eq!(frames[11]["timestamp"], 1700000000 + 29 * 60);
        for pair in frames.windows(2) {
            assert!(
                pair[0]["timestamp"].as_i64().unwrap() < pair[1]["timestamp"].as_i64().unwrap(),
                "sampled timestamps must be strictly ascending"
            );
        }
    }

    #[test]
    fn summarize_image_history_omits_frames_for_inline_base64() {
        let device_id = "cam-b64";
        let metric = "values.image";
        let response = wrap_telemetry(
            device_id,
            json!({
                metric: [
                    {"timestamp": 1000, "value": fake_data_url(40_000, "image/jpeg")},
                    {"timestamp": 2000, "value": fake_data_url(40_000, "image/jpeg")}
                ]
            }),
        );
        let out = summarize_image_history(&response, device_id);
        let summary = &out["data"]["data"][metric];
        assert!(
            summary.get("frames").is_none(),
            "inline base64 must not populate frames array"
        );
        assert!(summary.get("frames_sampled").is_none());
    }

    #[test]
    fn extract_unique_device_types_sorts_and_dedups() {
        let devs = vec![
            json!({"id": "a", "device_type": "process_pump"}),
            json!({"id": "b", "device_type": "cnc_spindle"}),
            json!({"id": "c", "device_type": "cnc_spindle"}),
            json!({"id": "d", "type": "coldroom_sensor"}),
        ];
        assert_eq!(
            super::extract_unique_device_types(&devs),
            vec!["cnc_spindle", "coldroom_sensor", "process_pump"]
        );
    }

    #[test]
    fn sanitize_device_current_places_image_metrics_first_and_compacts_boilerplate() {
        let raw = json!({
            "device": {"id": "79A215"},
            "metrics": {
                "ai_result.empty": {"name": "ai_result.empty", "value": null, "unit": "", "is_virtual": false},
                "device_info.firmware": {"name": "device_info.firmware", "value": "4.3.1", "unit": "", "is_virtual": false},
                "frame_rate": {"name": "frame_rate", "value": 30, "unit": "", "is_virtual": false},
                "image_data": {"name": "image_data", "value": "/api/images/79A215/image_data/1.jpg", "unit": "", "is_virtual": false},
                "metadata.quality": {"name": "metadata.quality", "value": 60, "unit": "%", "is_virtual": false}
            },
            "commands": []
        });
        let out = sanitize_device_current(&raw, "79A215");
        let metrics = out["metrics"].as_object().unwrap();
        let keys: Vec<&str> = metrics.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec![
                "image_data",
                "device_info.firmware",
                "frame_rate",
                "metadata.quality",
                "ai_result.empty",
            ]
        );
        let img = metrics["image_data"].as_object().unwrap();
        assert!(img.get("name").is_none());
        assert!(img.get("unit").is_none());
        assert!(img.get("is_virtual").is_none());
        assert_eq!(metrics["metadata.quality"]["unit"], "%");
    }

    #[test]
    fn build_device_list_sorts_recency_within_anomaly_and_online_buckets() {
        let devs = vec![
            json!({"id": "on-old", "status": "online", "online": true, "last_seen": "2026-12-16T01:00:00Z"}),
            json!({"id": "off-old", "status": "offline", "online": false, "last_seen": "2026-12-15T01:00:00Z"}),
            json!({"id": "on-new", "status": "online", "online": true, "last_seen": "2026-12-17T01:00:00Z"}),
            json!({"id": "off-new", "status": "offline", "online": false, "last_seen": "2026-12-16T23:58:00Z"}),
        ];
        let built = build_device_list(&devs);
        let ids: Vec<&str> = built["list"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| d["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, vec!["off-new", "off-old", "on-new", "on-old"]);
    }

    #[tokio::test]
    async fn get_latest_metrics_strips_commands_and_keeps_compacted_image_first_metrics() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = json!({
                "success": true,
                "data": {
                    "device": {"id": "cam-1", "name": "Camera 1"},
                    "commands": [{"name": "capture"}, {"name": "sleep"}],
                    "metrics": {
                        "z_temp": {"name": "z_temp", "value": 21.5, "unit": "", "is_virtual": false},
                        "image_data": {"name": "image_data", "value": "/api/images/cam-1/frame.png", "unit": "", "is_virtual": false}
                    }
                }
            })
            .to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(resp.as_bytes()).await.unwrap();
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = get_latest_metrics(&client, "cam-1").await.unwrap();
        assert!(out.success);
        let data = out.data.unwrap();
        assert!(
            data.get("commands").is_none(),
            "device latest must strip commands: {data:?}"
        );
        let metrics = data["metrics"].as_object().unwrap();
        let keys: Vec<&String> = metrics.keys().collect();
        assert_eq!(keys.first().map(|s| s.as_str()), Some("image_data"));
        assert!(metrics["z_temp"].get("unit").is_none());
        assert!(metrics["z_temp"].get("is_virtual").is_none());
        server.await.unwrap();
    }

    #[tokio::test]
    async fn control_device_attaches_write_metric_hint_only_on_unknown_command() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let responses = [
                "Command 'bogus' was NOT sent: it is not in this device type's template. Available commands: render_text.",
                "Command 'render_text' was NOT sent: missing required top-level params: text.",
            ];
            for msg in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = json!({
                    "success": false,
                    "error": msg
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let unknown_err = control_device(&client, "ek-1", "bogus", json!({}))
            .await
            .expect_err("unknown command must fail")
            .to_string();
        assert!(
            unknown_err.contains("write-metric"),
            "unknown command error should keep write-metric telemetry hint: {unknown_err}"
        );

        let param_err = control_device(&client, "ek-1", "render_text", json!({}))
            .await
            .expect_err("missing param must fail")
            .to_string();
        assert!(
            !param_err.contains("write-metric"),
            "param validation error on known command must NOT attach irrelevant write-metric hint: {param_err}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn write_metric_and_batch_messages_clarify_inbound_db_only_and_control_hint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = json!({
                    "success": true,
                    "data": { "device_id": "ek-1", "written": true }
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let single_resp = write_metric(&client, "ek-1", "temp", json!(23.5), None)
            .await
            .expect("single write_metric succeeds");
        let single_msg = single_resp.message.as_deref().unwrap_or("");
        assert!(
            single_msg.contains("server-side store"),
            "unexpected single write_metric message: {single_msg}"
        );
        assert!(
            single_msg.contains("NOT transmitted downstream to physical hardware"),
            "unexpected single write_metric message: {single_msg}"
        );
        assert!(
            single_msg.contains("neomind device control ek-1 <command>"),
            "missing control hint in single write_metric: {single_msg}"
        );

        let batch_resp = write_metrics_batch(
            &client,
            "ek-1",
            json!({"treatment_plan": "ok"}),
            None,
            None,
            None,
        )
        .await
        .expect("batch write_metrics_batch succeeds");
        let batch_msg = batch_resp.message.as_deref().unwrap_or("");
        assert!(
            batch_msg.contains("server-side store"),
            "unexpected batch message: {batch_msg}"
        );
        assert!(
            batch_msg.contains("NOT transmitted downstream to physical hardware"),
            "unexpected batch message: {batch_msg}"
        );
        assert!(
            batch_msg.contains("neomind device control ek-1 <command>"),
            "missing control hint in batch message: {batch_msg}"
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn control_device_receipt_distinguishes_adapter_accepted_from_device_acknowledged() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let payloads = [
                json!({
                    "success": true,
                    "data": { "sent": true, "delivery": { "adapter_accepted": { "adapters": 1 } } }
                }),
                json!({
                    "success": true,
                    "data": { "sent": true, "delivery": "device_acknowledged" }
                }),
            ];
            for payload in payloads {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = socket.read(&mut buf).await;
                let body = payload.to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
            }
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let adapter_resp = control_device(&client, "ek-1", "render_text", json!({"text": "hi"}))
            .await
            .expect("adapter_accepted control succeeds");
        let adapter_msg = adapter_resp.message.as_deref().unwrap_or("");
        assert!(
            adapter_msg.contains("device has NOT confirmed"),
            "expected unconfirmed warning: {adapter_msg}"
        );
        assert!(
            adapter_msg.contains("do not claim device confirmed"),
            "expected no-claim guidance: {adapter_msg}"
        );

        let ack_resp = control_device(&client, "ek-1", "render_text", json!({"text": "hi"}))
            .await
            .expect("device_acknowledged control succeeds");
        let ack_msg = ack_resp.message.as_deref().unwrap_or("");
        assert!(
            ack_msg.contains("acknowledged by device"),
            "expected acknowledged receipt: {ack_msg}"
        );
        assert!(
            !ack_msg.contains("device has NOT confirmed"),
            "device_acknowledged must not report unconfirmed: {ack_msg}"
        );
        server.await.unwrap();
    }

    #[test]
    fn device_last_seen_normalizes_units_and_rejects_epoch_zero() {
        assert_eq!(device_last_seen_epoch_ms(&json!({"last_seen": 0})), None);
        assert_eq!(
            device_last_seen_epoch_ms(&json!({"last_seen": "1970-01-01T00:00:00Z"})),
            None
        );
        assert_eq!(
            device_last_seen_epoch_ms(&json!({"last_seen": 1_700_000_000_i64})),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            device_last_seen_epoch_ms(&json!({"last_seen": 1_700_000_000_000_i64})),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            device_last_seen_epoch_ms(&json!({"last_seen": 1_700_000_000_000_000_i64})),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            device_last_seen_epoch_ms(&json!({"last_seen": 1_700_000_000_000_000_000_i64})),
            Some(1_700_000_000_000)
        );
    }

    #[tokio::test]
    async fn list_devices_prioritizes_online_and_controllable_types_first() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("");
                let body = if path.starts_with("/api/devices?") {
                    json!({
                        "success": true,
                        "data": {
                            "devices": [
                                {"id":"tm-1","name":"TM","status":"offline","device_type":"TM","online":false,"transport_connected":false,"last_seen":null,"effective_offline_timeout_secs":300},
                                {"id":"cust-1","name":"Custom","status":"offline","device_type":"custom_z","online":false,"transport_connected":false,"last_seen":null,"effective_offline_timeout_secs":300},
                                {"id":"act-1","name":"Actuator","status":"offline","device_type":"actuator_a","online":false,"transport_connected":false,"last_seen":null,"effective_offline_timeout_secs":300},
                                {"id":"disp-1","name":"Display","status":"online","device_type":"display_z","online":true,"transport_connected":true,"last_seen":"2026-12-17T10:00:00Z","effective_offline_timeout_secs":180}
                            ],
                            "count": 4,
                            "pagination": {"page":1,"limit":500,"total":4,"total_pages":1}
                        }
                    })
                } else if path == "/api/devices/disp-1/current" {
                    json!({
                        "success": true,
                        "data": {
                            "metrics": {"battery": {"value": 95}},
                            "commands": [{"name": "render_text"}, {"name": "clear"}]
                        }
                    })
                } else if path == "/api/devices/act-1/current" {
                    json!({
                        "success": true,
                        "data": {
                            "metrics": {"state": {"value": "idle"}},
                            "commands": [{"name": "toggle"}]
                        }
                    })
                } else {
                    json!({
                        "success": true,
                        "data": {
                            "metrics": {"val": {"value": 1}},
                            "commands": []
                        }
                    })
                }
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let client = crate::ApiClient::with_base_url(&format!("http://{addr}/api"));
        let out = list_devices(&client, None, None, false).await.unwrap();
        drop(server);
        assert!(out.success);
        let types = out.data.as_ref().unwrap()["types"].as_array().unwrap();
        let ordered: Vec<&str> = types
            .iter()
            .filter_map(|t| t.get("type").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(ordered, vec!["display_z", "actuator_a", "TM", "custom_z"]);
        assert_eq!(types[0]["online_ids"], json!(["disp-1"]));
        assert!(types[1].get("online_ids").is_none());
        let keys: Vec<&String> = types[0].as_object().unwrap().keys().collect();
        let pos_cmds = keys.iter().position(|k| *k == "command_fields").unwrap();
        let pos_devs = keys.iter().position(|k| *k == "devices").unwrap();
        let pos_metrics = keys.iter().position(|k| *k == "metric_fields").unwrap();
        assert!(pos_cmds < pos_metrics && pos_devs < pos_metrics);
    }

    #[test]
    fn parse_history_timestamp_handles_rfc3339_secs_ms_and_invalid() {
        assert_eq!(
            parse_history_timestamp("2026-12-14T00:00:00Z"),
            Some(1_797_206_400)
        );
        assert_eq!(parse_history_timestamp("1797206400"), Some(1_797_206_400));
        assert_eq!(
            parse_history_timestamp("1797206400000"),
            Some(1_797_206_400)
        );
        assert_eq!(parse_history_timestamp("not-a-timestamp"), None);
        assert_eq!(parse_history_timestamp(""), None);
    }
}

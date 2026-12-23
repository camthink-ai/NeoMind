use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

/// Percent-encode a single path segment (dashboard IDs may be non-ASCII names).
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

/// Widget types that normally expect a live `data_source` binding.
fn expects_data_source(component_type: &str) -> bool {
    matches!(
        component_type,
        "value-card"
            | "metric-card"
            | "counter"
            | "led-indicator"
            | "sparkline"
            | "progress-bar"
            | "gauge"
            | "kpi-group"
            | "line-chart"
            | "area-chart"
            | "bar-chart"
            | "pie-chart"
            | "toggle-switch"
            | "image-display"
            | "image-history"
            | "device-card"
    )
}

fn is_bound_data_source(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Null => false,
        serde_json::Value::Object(o) => !o.is_empty(),
        serde_json::Value::Array(a) => a.iter().any(is_bound_data_source),
        _ => true,
    }
}

/// Collect IDs of newly persisted data-bound widgets that still lack `data_source`.
fn unbound_component_ids(components: &[serde_json::Value]) -> Vec<String> {
    components
        .iter()
        .filter_map(|c| {
            let ct = c.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if !expects_data_source(ct) {
                return None;
            }
            let has_ds = c
                .get("data_source")
                .or_else(|| c.get("dataSource"))
                .is_some_and(is_bound_data_source);
            if has_ds {
                return None;
            }
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            Some(format!("{id} ({ct})"))
        })
        .collect()
}

/// Parse flexible expiration strings (`"24"`, `"24h"`, `"7d"`, `"30m"`, `"never"`, `"0"`)
/// into `Option<i64>` hours expected by `POST /api/dashboards/:id/share`.
fn parse_expires_in_hours(raw: &str) -> Result<Option<i64>> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s == "never" || s == "none" || s == "0" {
        return Ok(None);
    }
    if let Ok(hours) = s.parse::<i64>() {
        if hours < 0 {
            anyhow::bail!("--expires must be positive hours (e.g. 24, 24h, 7d), got '{raw}'");
        }
        return Ok(if hours == 0 { None } else { Some(hours) });
    }
    if let Some(num) = s.strip_suffix('h') {
        let h: i64 = num.trim().parse().map_err(|_| {
            anyhow::anyhow!("invalid --expires '{raw}': use hours like 24, 24h, or days like 7d")
        })?;
        if h <= 0 {
            anyhow::bail!("--expires must be > 0, got '{raw}'");
        }
        return Ok(Some(h));
    }
    if let Some(num) = s.strip_suffix('d') {
        let d: i64 = num.trim().parse().map_err(|_| {
            anyhow::anyhow!("invalid --expires '{raw}': use hours like 24, 24h, or days like 7d")
        })?;
        if d <= 0 {
            anyhow::bail!("--expires must be > 0, got '{raw}'");
        }
        return Ok(Some(d.saturating_mul(24)));
    }
    if let Some(num) = s.strip_suffix('m') {
        let m: i64 = num.trim().parse().map_err(|_| {
            anyhow::anyhow!("invalid --expires '{raw}': use hours like 24, 24h, or days like 7d")
        })?;
        if m <= 0 {
            anyhow::bail!("--expires must be > 0, got '{raw}'");
        }
        return Ok(Some(((m + 59) / 60).max(1)));
    }
    anyhow::bail!("invalid --expires '{raw}': expected integer hours (e.g. 24), 24h, 7d, or never")
}

/// Normalize a single `data_source` object so common snake_case / camelCase
/// variants written by models (`device_id`/`deviceId`, `metric`/`metric_id`,
/// `agent_id`, `extension_id`) map cleanly to the canonical fields expected by
/// the dashboard renderer (`sourceId`/`id`, `field`/`metricId`, `agentId`, …).
fn normalize_data_source(ds: &mut serde_json::Value) {
    if let Some(arr) = ds.as_array_mut() {
        for item in arr.iter_mut() {
            normalize_data_source(item);
        }
        return;
    }
    let Some(obj) = ds.as_object_mut() else {
        return;
    };
    let is_system = obj.get("source").and_then(|v| v.as_str()) == Some("system")
        || obj.get("type").and_then(|v| v.as_str()) == Some("system")
        || obj.contains_key("systemMetric")
        || obj.contains_key("system_metric");
    if is_system {
        let raw_metric = obj
            .get("metricId")
            .or_else(|| obj.get("property"))
            .or_else(|| obj.get("systemMetric"))
            .or_else(|| obj.get("system_metric"))
            .or_else(|| obj.get("metric"))
            .or_else(|| obj.get("metric_id"))
            .or_else(|| obj.get("field"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("cpu_usage");
        let mapped = match raw_metric {
            "used_memory" => "used_memory_gb",
            "free_memory" => "free_memory_gb",
            "available_memory" => "available_memory_gb",
            "total_memory" => "total_memory_gb",
            "uptime" => "uptime_secs",
            "device_count" => "devices_total",
            "online_devices" => "devices_online",
            "offline_devices" => "devices_offline",
            other => other,
        }
        .to_string();
        let scope = obj
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| matches!(*s, "host" | "neomind"))
            .map(str::to_string)
            .unwrap_or_else(|| {
                if matches!(
                    mapped.as_str(),
                    "process_cpu_percent"
                        | "process_memory_mb"
                        | "process_threads"
                        | "data_dir_mb"
                        | "uptime_secs"
                        | "uptime"
                        | "devices_total"
                        | "device_count"
                        | "devices_online"
                        | "online_devices"
                        | "devices_offline"
                        | "offline_devices"
                        | "active_alerts"
                        | "alerts_today"
                        | "rules_total"
                        | "rules_enabled"
                        | "rules_triggered_today"
                        | "agents_total"
                        | "agents_active"
                        | "transforms_total"
                        | "transforms_enabled"
                        | "messages_total"
                        | "llm_backends_total"
                        | "llm_active_backend"
                        | "llm_status"
                        | "mqtt_status"
                        | "database_status"
                        | "extensions_total"
                        | "host_summary_md"
                        | "services_summary_md"
                        | "version"
                ) {
                    "neomind".to_string()
                } else {
                    "host".to_string()
                }
            });
        obj.insert("source".to_string(), json!("system"));
        obj.insert("id".to_string(), json!(scope));
        obj.insert("type".to_string(), json!("system"));
        obj.insert("metricId".to_string(), json!(mapped.clone()));
        obj.insert("property".to_string(), json!(mapped.clone()));
        obj.insert("field".to_string(), json!(mapped));
        return;
    }
    // Device ID aliases → sourceId + id
    let dev_id = obj
        .get("sourceId")
        .or_else(|| obj.get("deviceId"))
        .or_else(|| obj.get("device_id"))
        .or_else(|| obj.get("source_id"))
        .or_else(|| obj.get("id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(did) = dev_id {
        obj.entry("sourceId".to_string())
            .or_insert_with(|| json!(did));
        obj.entry("id".to_string()).or_insert_with(|| json!(did));
        if obj
            .get("type")
            .and_then(|v| v.as_str())
            .map(|t| t == "device")
            .unwrap_or(false)
            && obj.get("source").is_none()
        {
            obj.insert("source".to_string(), json!("device"));
        }
    }
    // Metric aliases → field + metricId
    let metric = obj
        .get("metricId")
        .or_else(|| obj.get("metric_id"))
        .or_else(|| obj.get("field"))
        .or_else(|| obj.get("metric"))
        .or_else(|| obj.get("metric_name"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    if let Some(m) = metric {
        obj.entry("metricId".to_string())
            .or_insert_with(|| json!(m));
        obj.entry("field".to_string()).or_insert_with(|| json!(m));
    }
    // Agent / Extension aliases
    if !obj.contains_key("agentId")
        && let Some(aid) = obj.remove("agent_id")
    {
        obj.insert("agentId".to_string(), aid);
    }
    if !obj.contains_key("extensionId")
        && let Some(eid) = obj.remove("extension_id")
    {
        obj.insert("extensionId".to_string(), eid);
    }
}

/// Normalize one component object (or `update-component --set` patch).
fn normalize_component_obj(comp: &mut serde_json::Value) {
    let Some(obj) = comp.as_object_mut() else {
        return;
    };
    if !obj.contains_key("type")
        && let Some(ct) = obj
            .remove("component_type")
            .or_else(|| obj.remove("componentType"))
    {
        obj.insert("type".to_string(), ct);
    }
    if !obj.contains_key("data_source")
        && let Some(ds) = obj.remove("dataSource")
    {
        obj.insert("data_source".to_string(), ds);
    }
    if let Some(ds) = obj.get_mut("data_source") {
        normalize_data_source(ds);
    }
    if let Some(cfg) = obj.get_mut("config").and_then(|v| v.as_object_mut()) {
        if let Some(ds) = cfg.get_mut("dataSource") {
            normalize_data_source(ds);
        }
        if let Some(ds) = cfg.get_mut("data_source") {
            normalize_data_source(ds);
        }
    }
}

/// Normalize `--components` JSON into a canonical array of component objects.
///
/// Accepts:
/// - a JSON array `[...]`
/// - a wrapper object `{"components": [...]}` or `{"params": [...]}`
/// - a single component object `{"type": "...", ...}` (or `{"component_type": "..."}`)
/// - an ID-keyed map `{"card-1": {"type": "...", ...}, ...}` (injects `"id"` from key)
pub fn normalize_components_array(val: serde_json::Value) -> serde_json::Value {
    let mut current = val;
    for _ in 0..4 {
        match current {
            serde_json::Value::Object(mut map)
                if map.contains_key("components") || map.contains_key("params") =>
            {
                if let Some(inner) = map.remove("components").or_else(|| map.remove("params")) {
                    if inner.is_array() || inner.is_object() {
                        current = inner;
                        continue;
                    }
                    // Restore key and fall through if inner is neither array nor object.
                    map.insert("components".to_string(), inner);
                }
                current = serde_json::Value::Object(map);
                break;
            }
            other => {
                current = other;
                break;
            }
        }
    }

    let mut arr = match current {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(map) => {
            if map.contains_key("type")
                || map.contains_key("component_type")
                || map.contains_key("componentType")
            {
                vec![serde_json::Value::Object(map)]
            } else if !map.is_empty()
                && map.values().all(|v| {
                    v.as_object().is_some_and(|o| {
                        o.contains_key("type")
                            || o.contains_key("component_type")
                            || o.contains_key("componentType")
                    })
                })
            {
                map.into_iter()
                    .map(|(k, mut v)| {
                        if let Some(obj) = v.as_object_mut() {
                            obj.entry("id".to_string()).or_insert_with(|| json!(k));
                        }
                        v
                    })
                    .collect()
            } else {
                vec![serde_json::Value::Object(map)]
            }
        }
        other => return other,
    };
    // Unwrap JSON-encoded component object strings inside arrays
    // (e.g. `["{\"id\":\"card-1\",\"type\":\"markdown-display\",...}"]`),
    // and collapse `[id_string, component_object]` 2-tuples emitted by small
    // models (`["markdown-display-1", {"type": "markdown-display", ...}]`).
    for item in &mut arr {
        if let serde_json::Value::String(s) = item {
            let trimmed = s.trim();
            if trimmed.starts_with('{')
                && let Ok(parsed @ serde_json::Value::Object(_)) =
                    serde_json::from_str::<serde_json::Value>(trimmed)
            {
                *item = parsed;
            }
        }
    }
    if arr.len() == 2 && arr[0].is_string() && arr[1].is_object() {
        let cid = arr[0].as_str().unwrap_or("").trim().to_string();
        if !cid.is_empty() && !cid.starts_with('{') {
            let mut obj_val = arr.pop().unwrap();
            arr.clear();
            if let Some(obj) = obj_val.as_object_mut() {
                obj.entry("id".to_string()).or_insert_with(|| json!(cid));
            }
            arr.push(obj_val);
        }
    }
    for item in &mut arr {
        normalize_component_obj(item);
    }
    serde_json::Value::Array(arr)
}

/// Parse `dashboard update-component --set`: accepts either a JSON object
/// (`'{"title":"Battery Level"}'`) OR `key=value` shorthand (`title=Battery Level`).
pub fn parse_component_set_patch(raw: &str) -> Result<serde_json::Value> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return crate::json_arg::parse_json_arg(trimmed);
    }
    if let Ok(v) = crate::json_arg::parse_json_arg(trimmed)
        && v.is_object()
    {
        return Ok(v);
    }
    if let Some((k, v)) = trimmed.split_once('=') {
        let key = k.trim();
        if !key.is_empty() && !key.contains(char::is_whitespace) {
            let val_raw = v.trim();
            let val_unquoted = val_raw
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| {
                    val_raw
                        .strip_prefix('\'')
                        .and_then(|s| s.strip_suffix('\''))
                });
            let parsed_val = if let Some(s) = val_unquoted {
                json!(s)
            } else if val_raw.eq_ignore_ascii_case("true") {
                json!(true)
            } else if val_raw.eq_ignore_ascii_case("false") {
                json!(false)
            } else if let Ok(n) = val_raw.parse::<i64>() {
                json!(n)
            } else if let Ok(f) = val_raw.parse::<f64>() {
                json!(f)
            } else if val_raw.starts_with('{') || val_raw.starts_with('[') {
                serde_json::from_str(val_raw).unwrap_or_else(|_| json!(val_raw))
            } else {
                json!(val_raw)
            };
            let mut map = serde_json::Map::new();
            map.insert(key.to_string(), parsed_val);
            return Ok(serde_json::Value::Object(map));
        }
    }
    crate::json_arg::parse_json_arg(raw)
}

/// Compact grid-occupancy summary computed from a dashboard's components —
/// lets the agent place new widgets without a follow-up get or blind guessing.
/// Returns (occupied_rows_desc, next_free_y). Grid is 12 columns.
fn grid_summary(components: &[serde_json::Value]) -> (String, u64) {
    const MAX_GRID_ROWS: usize = 10_000;
    let mut occupied: Vec<bool> = Vec::new();
    for c in components {
        let pos = c.get("position");
        let y = pos
            .and_then(|p| p.get("y"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let h = pos
            .and_then(|p| p.get("h"))
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1);
        let y_start = (y as usize).min(MAX_GRID_ROWS);
        let bottom = (y.saturating_add(h) as usize).min(MAX_GRID_ROWS);
        if occupied.len() < bottom {
            occupied.resize(bottom, false);
        }
        for row in occupied.iter_mut().take(bottom).skip(y_start) {
            *row = true;
        }
    }
    let rows: Vec<String> = {
        let mut out = Vec::new();
        let mut i = 0;
        while i < occupied.len() {
            if occupied[i] {
                let start = i;
                while i < occupied.len() && occupied[i] {
                    i += 1;
                }
                out.push(if start == i - 1 {
                    format!("{}", start)
                } else {
                    format!("{}-{}", start, i - 1)
                });
            } else {
                i += 1;
            }
        }
        out
    };
    (
        if rows.is_empty() {
            "none".to_string()
        } else {
            rows.join(",")
        },
        occupied.len() as u64,
    )
}

/// Extract the components array from a GET / add-components API response.
/// Handles unwrapped payloads directly and falls back to legacy nested `data`.
fn response_components(data: &serde_json::Value) -> Vec<serde_json::Value> {
    data.get("components")
        .or_else(|| {
            data.get("data").and_then(|d| {
                d.get("components")
                    .or_else(|| d.get("data").and_then(|dd| dd.get("components")))
            })
        })
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// List all dashboards with compact summary.
///
/// Returns only id, name, and component count per dashboard — NOT the full
/// component tree.  Full data is available via `neomind dashboard get <id>`.
/// This avoids returning 1MB+ JSON that gets truncated before the LLM can
/// count the dashboards.
pub async fn list_dashboards(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/dashboards").await?;

    // Extract the dashboard array from nested API response
    let dashboards = data
        .get("dashboards")
        .or_else(|| data.get("data").and_then(|d| d.get("dashboards")))
        .and_then(|v| v.as_array());

    let Some(dashboards) = dashboards else {
        // Fallback: return raw data if structure is unexpected
        return Ok(CliResponse::success(data, "Dashboards listed"));
    };

    let total = dashboards.len();
    let summary: Vec<serde_json::Value> = dashboards
        .iter()
        .map(|d| {
            let id = d.get("id").and_then(|v| v.as_str()).unwrap_or("?");
            let name = d
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("(unnamed)");
            let comp_count = d
                .get("components")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            // Collect component type distribution
            let type_counts: std::collections::BTreeMap<String, usize> = d
                .get("components")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    let mut map = std::collections::BTreeMap::new();
                    for c in arr {
                        if let Some(ct) = c.get("type").and_then(|v| v.as_str()) {
                            *map.entry(ct.to_string()).or_insert(0) += 1;
                        }
                    }
                    map
                })
                .unwrap_or_default();
            let component_types: Vec<serde_json::Value> = type_counts
                .iter()
                .map(|(t, c)| json!({ "type": t, "count": c }))
                .collect();

            json!({
                "id": id,
                "name": name,
                "components": comp_count,
                "component_types": component_types,
            })
        })
        .collect();

    Ok(CliResponse::success(
        json!({
            "total": total,
            "dashboards": summary,
        }),
        format!("{} dashboard(s) listed", total),
    ))
}

/// Get dashboard by ID (or name — server resolves both).
pub async fn get_dashboard(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(id);
    let mut data = client.get(&format!("/dashboards/{}", enc_id)).await?;
    let comps = response_components(&data);
    let (occupied, next_free_y) = grid_summary(&comps);
    if let Some(obj) = data.as_object_mut() {
        obj.insert(
            "grid".to_string(),
            json!({
                "columns": 12,
                "unit": "grid_cells",
                "occupied_rows": occupied,
                "next_free_y": next_free_y,
                "component_count": comps.len(),
            }),
        );
    }
    Ok(CliResponse::success(
        data,
        format!(
            "Dashboard retrieved — {} component(s); see data.grid for layout facts",
            comps.len()
        ),
    ))
}

/// Create a new dashboard
pub async fn create_dashboard(
    client: &ApiClient,
    name: &str,
    description: Option<&str>,
    template: Option<&str>,
    layout: Option<serde_json::Value>,
    components: Option<serde_json::Value>,
) -> Result<CliResponse> {
    let mut body = json!({
        "name": name,
    });
    if let Some(desc) = description {
        body["description"] = json!(desc);
    }
    if let Some(tmpl) = template {
        body["template"] = json!(tmpl);
    }
    if let Some(layout_value) = layout {
        body["layout"] = layout_value;
    }
    if let Some(components_value) = components {
        body["components"] = normalize_components_array(components_value);
    }

    let data = client.post("/dashboards", &body).await?;
    let comps = response_components(&data);
    let unbound = unbound_component_ids(&comps);
    let msg = if unbound.is_empty() {
        "Dashboard created".to_string()
    } else {
        format!(
            "Dashboard created — WARNING: {} widget(s) have no data_source bound: {}. Bind live metrics with `neomind dashboard update-component <ID> --component-id <CID> --set '{{\"data_source\":{{\"type\":\"telemetry\",\"source\":\"device\",\"id\":\"<device_id>\",\"field\":\"<metric>\",\"sourceId\":\"<device_id>\",\"metricId\":\"<metric>\"}}}}'`",
            unbound.len(),
            unbound.join(", ")
        )
    };

    Ok(CliResponse::success(data, msg))
}

/// Update dashboard
pub async fn update_dashboard(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
    layout: Option<serde_json::Value>,
    components: Option<serde_json::Value>,
) -> Result<CliResponse> {
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(desc) = description {
        body["description"] = json!(desc);
    }
    if let Some(layout_value) = layout {
        body["layout"] = layout_value;
    }
    if let Some(components_value) = components {
        body["components"] = normalize_components_array(components_value);
    }

    let enc_id = encode_path_segment(id);
    let data = client
        .put(&format!("/dashboards/{}", enc_id), &body)
        .await?;
    Ok(CliResponse::success(data, "Dashboard updated"))
}

/// Delete dashboard
pub async fn delete_dashboard(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let enc_id = encode_path_segment(id);
    client.delete(&format!("/dashboards/{}", enc_id)).await?;
    Ok(CliResponse::success(
        json!({ "id": id }),
        "Dashboard deleted",
    ))
}

/// Update ONE component of a dashboard (deep-merge patch)
pub async fn update_component(
    client: &ApiClient,
    id: &str,
    component_id: &str,
    mut set: serde_json::Value,
) -> Result<CliResponse> {
    normalize_component_obj(&mut set);
    let body = json!({ "set": set });
    let enc_id = encode_path_segment(id);
    let enc_cid = encode_path_segment(component_id);
    let data = client
        .patch(
            &format!("/dashboards/{}/components/{}", enc_id, enc_cid),
            &body,
        )
        .await?;
    let updated_id = data
        .get("component_id")
        .or_else(|| data.get("data").and_then(|d| d.get("component_id")))
        .and_then(|v| v.as_str())
        .unwrap_or(component_id)
        .to_string();
    let warnings: Vec<&str> = data
        .get("warnings")
        .or_else(|| data.get("data").and_then(|d| d.get("warnings")))
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|w| w.as_str()).collect())
        .unwrap_or_default();
    let msg = if warnings.is_empty() {
        format!("Component '{}' updated", updated_id)
    } else {
        format!(
            "Component '{}' updated | WARNING: {}",
            updated_id,
            warnings.join("; ")
        )
    };
    Ok(CliResponse::success(data, msg))
}

/// Add components to a dashboard (append mode)
pub async fn add_components(
    client: &ApiClient,
    id: &str,
    components: serde_json::Value,
) -> Result<CliResponse> {
    let body = json!({
        "components": normalize_components_array(components),
    });
    let enc_id = encode_path_segment(id);
    let data = client
        .post(&format!("/dashboards/{}/components", enc_id), &body)
        .await?;
    let comps = response_components(&data);
    let ids: Vec<String> = comps
        .iter()
        .filter_map(|c| c.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .collect();
    let (_occupied, next_free_y) = grid_summary(&comps);
    let unbound = unbound_component_ids(&comps);
    let mut msg = format!(
        "Components added (total: {}): {} — types verified, next free row: y={} (no re-fetch needed)",
        comps.len(),
        if ids.is_empty() {
            "?".to_string()
        } else {
            ids.join(", ")
        },
        next_free_y
    );
    if !unbound.is_empty() {
        msg.push_str(&format!(
            " | WARNING: {} widget(s) have no data_source bound: {} — bind with `update-component`",
            unbound.len(),
            unbound.join(", ")
        ));
    }
    Ok(CliResponse::success(data, msg))
}

/// Remove components from a dashboard by ID
pub async fn remove_components(
    client: &ApiClient,
    id: &str,
    ids: serde_json::Value,
) -> Result<CliResponse> {
    let normalized_ids = match ids {
        serde_json::Value::Array(arr) => serde_json::Value::Array(arr),
        serde_json::Value::Object(mut map) => {
            if let Some(serde_json::Value::Array(arr)) = map.remove("ids") {
                serde_json::Value::Array(arr)
            } else {
                anyhow::bail!("--ids must be a JSON array of component ID strings");
            }
        }
        serde_json::Value::String(s) if !s.trim().is_empty() => {
            serde_json::Value::Array(vec![serde_json::Value::String(s.trim().to_string())])
        }
        _ => anyhow::bail!("--ids must be a JSON array of component ID strings"),
    };
    let body = json!({
        "ids": normalized_ids,
    });
    let enc_id = encode_path_segment(id);
    let data = client
        .delete_with_body(&format!("/dashboards/{}/components", enc_id), &body)
        .await?;
    let inner = if data.get("removed").is_some() || data.get("remaining").is_some() {
        &data
    } else {
        data.get("data").unwrap_or(&data)
    };
    let removed = inner["removed"].as_u64().unwrap_or(0);
    let remaining = inner["remaining"].as_u64().unwrap_or(0);
    Ok(CliResponse::success(
        data,
        format!("Removed {} component(s), {} remaining", removed, remaining),
    ))
}

/// Share dashboard
pub async fn share_dashboard(
    client: &ApiClient,
    id: &str,
    public: bool,
    expires: Option<&str>,
) -> Result<CliResponse> {
    let mut body = json!({
        "permissions": {"allow_interactive": public},
    });
    if let Some(exp) = expires
        && let Some(hours) = parse_expires_in_hours(exp)?
    {
        body["expires_in_hours"] = json!(hours);
    }

    let enc_id = encode_path_segment(id);
    let data = client
        .post(&format!("/dashboards/{}/share", enc_id), &body)
        .await?;
    // The API returns origin-relative paths on purpose (the web UI prepends its
    // own window.location.origin). CLI/agent callers have no page origin to
    // borrow, so the model was left handing users a bare "/share/ds_…".
    let origin = resolve_device_reachable_origin(client).await;
    let data = absolutize_share_urls(data, &origin);
    Ok(CliResponse::success(data, "Dashboard shared"))
}

/// Rewrite origin-relative `share_url` / `snapshot_url` into absolute URLs.
/// Values that are already absolute (or missing) are left untouched.
fn absolutize_share_urls(mut data: serde_json::Value, origin: &str) -> serde_json::Value {
    let Some(obj) = data.as_object_mut() else {
        return data;
    };
    let origin = origin.trim_end_matches('/');
    for key in ["share_url", "snapshot_url"] {
        if let Some(v) = obj.get_mut(key)
            && let Some(s) = v.as_str()
            && s.starts_with('/')
        {
            *v = json!(format!("{}{}", origin, s));
        }
    }
    data
}

/// Parameters for `neomind dashboard snapshot`.
#[derive(Debug, Clone, Default)]
pub struct SnapshotArgs {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fit: Option<String>,
    pub format: Option<String>,
    pub quality: Option<u8>,
    pub max_kb: Option<u32>,
    pub theme: Option<String>,
    pub rotate: Option<u16>,
    pub out: Option<String>,
    pub share_url: bool,
}

fn build_snapshot_query(args: &SnapshotArgs) -> String {
    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    if let Some(w) = args.width {
        pairs.push(("w", w.to_string()));
    }
    if let Some(h) = args.height {
        pairs.push(("h", h.to_string()));
    }
    if let Some(fit) = args.fit.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        pairs.push(("fit", fit.to_string()));
    }
    if let Some(fmt) = args
        .format
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        pairs.push(("format", fmt.to_string()));
    }
    if let Some(quality) = args.quality {
        pairs.push(("quality", quality.to_string()));
    }
    if let Some(max_kb) = args.max_kb {
        pairs.push(("max_kb", max_kb.to_string()));
    }
    if let Some(theme) = args
        .theme
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        pairs.push(("theme", theme.to_string()));
    }
    if let Some(rotate) = args.rotate {
        pairs.push(("rotate", rotate.to_string()));
    }
    pairs
        .into_iter()
        .map(|(k, v)| format!("{}={}", k, encode_path_segment(&v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn sanitize_slug(raw: &str) -> String {
    let slug: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "board".to_string()
    } else {
        trimmed.chars().take(32).collect()
    }
}

async fn resolve_device_reachable_origin(client: &ApiClient) -> String {
    let origin = client.origin_url();
    if crate::api_client::is_loopback_base_url(&origin)
        && let Ok(info) = client.get("/system/network-info").await
        && let Some(lan_url) = info
            .get("server_url")
            .or_else(|| info.pointer("/data/server_url"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().trim_end_matches('/'))
            .filter(|s| !s.is_empty() && !crate::api_client::is_loopback_base_url(s))
    {
        return lan_url.to_string();
    }
    origin
}

/// Render a live dashboard snapshot to disk (and optionally return a public `snapshot_url`).
pub async fn snapshot_dashboard(
    client: &ApiClient,
    id: &str,
    args: &SnapshotArgs,
) -> Result<CliResponse> {
    let enc_id = encode_path_segment(id);
    let qs = build_snapshot_query(args);
    let endpoint = if qs.is_empty() {
        format!("/dashboards/{}/snapshot", enc_id)
    } else {
        format!("/dashboards/{}/snapshot?{}", enc_id, qs)
    };

    let (bytes, content_type, snap_w, snap_h) = client.get_bytes(&endpoint).await?;
    let fmt_lower = args
        .format
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase());
    let is_ek410 = content_type
        .as_deref()
        .is_some_and(|ct| ct.contains("ek410"))
        || matches!(
            fmt_lower.as_deref(),
            Some("ek410-frame")
                | Some("ek410_frame")
                | Some("ek410")
                | Some("ek410-raw")
                | Some("ek410_raw")
                | Some("raw4bpp")
        );
    let is_jpg = !is_ek410
        && (content_type
            .as_deref()
            .is_some_and(|ct| ct.contains("jpeg") || ct.contains("jpg"))
            || matches!(fmt_lower.as_deref(), Some("jpg") | Some("jpeg")));
    let ext = if is_ek410 {
        "bin"
    } else if is_jpg {
        "jpg"
    } else {
        "png"
    };

    let (saved_path, image_url) = if let Some(out_path) = args.out.as_deref() {
        let p = std::path::PathBuf::from(out_path);
        if let Some(parent) = p.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&p, &bytes)?;
        (p.to_string_lossy().to_string(), None)
    } else if is_ek410 {
        let ts = chrono::Utc::now().timestamp_millis();
        let filename = format!("dashboard-{}-ek410-frame-{}.{}", sanitize_slug(id), ts, ext);
        let p = std::env::temp_dir().join(&filename);
        std::fs::write(&p, &bytes)?;
        (p.to_string_lossy().to_string(), None)
    } else {
        let ts = chrono::Utc::now().timestamp_millis();
        let filename = format!("dashboard-{}-{}.{}", sanitize_slug(id), ts, ext);
        let data_dir = crate::data_dir::resolve(None)
            .unwrap_or_else(|_| std::path::PathBuf::from(crate::auto_auth::resolve_data_dir()));
        let images_dir = neomind_core::paths::images_dir_for(&data_dir);
        if std::fs::create_dir_all(&images_dir).is_ok() {
            let p = images_dir.join(&filename);
            if std::fs::write(&p, &bytes).is_ok() {
                (
                    p.to_string_lossy().to_string(),
                    Some(format!("/api/images/{}", filename)),
                )
            } else {
                let p = std::env::temp_dir().join(&filename);
                std::fs::write(&p, &bytes)?;
                (p.to_string_lossy().to_string(), None)
            }
        } else {
            let p = std::env::temp_dir().join(&filename);
            std::fs::write(&p, &bytes)?;
            (p.to_string_lossy().to_string(), None)
        }
    };

    let mut share_url_full: Option<String> = None;
    let mut snapshot_url_full: Option<String> = None;
    if args.share_url {
        let now = chrono::Utc::now().timestamp();
        let existing_token = client
            .get(&format!("/dashboards/{}/share", enc_id))
            .await
            .ok()
            .and_then(|v| {
                let arr = v
                    .as_array()
                    .or_else(|| v.get("data").and_then(|d| d.as_array()))?;
                arr.iter()
                    .find(|item| {
                        let interactive = item
                            .pointer("/permissions/allow_interactive")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(false);
                        let expired = item
                            .get("expires_at")
                            .and_then(|e| e.as_i64())
                            .is_some_and(|exp| exp <= now);
                        !interactive && !expired
                    })
                    .and_then(|item| item.get("token").and_then(|t| t.as_str()))
                    .map(str::to_string)
            });

        let token = match existing_token {
            Some(t) => Some(t),
            None => client
                .post(
                    &format!("/dashboards/{}/share", enc_id),
                    &json!({ "permissions": { "allow_interactive": false } }),
                )
                .await
                .ok()
                .and_then(|v| {
                    v.get("token")
                        .or_else(|| v.pointer("/data/token"))
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                }),
        };

        if let Some(tok) = token {
            let origin = resolve_device_reachable_origin(client).await;
            share_url_full = Some(format!("{}/share/{}", origin, tok));
            snapshot_url_full = Some(if qs.is_empty() {
                format!("{}/api/share/{}/snapshot", origin, tok)
            } else {
                format!("{}/api/share/{}/snapshot?{}", origin, tok, qs)
            });
        }
    }

    let mut payload = json!({
        "dashboard_id": id,
        "path": saved_path,
        "format": ext,
        "bytes": bytes.len(),
        "width": snap_w,
        "height": snap_h,
    });
    if let Some(u) = image_url.as_ref() {
        payload["image_url"] = json!(u);
    }
    if let Some(su) = share_url_full.as_ref() {
        payload["share_url"] = json!(su);
    }
    if let Some(sn) = snapshot_url_full.as_ref() {
        payload["snapshot_url"] = json!(sn);
    }

    let dims = match (snap_w, snap_h) {
        (Some(w), Some(h)) => format!("{}x{}", w, h),
        _ => "auto".to_string(),
    };
    let msg = match (image_url.as_deref(), snapshot_url_full.as_deref()) {
        (Some(iu), Some(sn)) => format!(
            "Rendered snapshot ({}, {} bytes) at {} (image_url: {}, snapshot_url: {})",
            dims,
            bytes.len(),
            saved_path,
            iu,
            sn
        ),
        (Some(iu), None) => format!(
            "Rendered snapshot ({}, {} bytes) at {} (image_url: {})",
            dims,
            bytes.len(),
            saved_path,
            iu
        ),
        (None, Some(sn)) => format!(
            "Rendered snapshot ({}, {} bytes) at {} (snapshot_url: {})",
            dims,
            bytes.len(),
            saved_path,
            sn
        ),
        (None, None) => format!(
            "Rendered snapshot ({}, {} bytes) at {}",
            dims,
            bytes.len(),
            saved_path
        ),
    };

    Ok(CliResponse::success(payload, msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn grid_summary_reports_occupied_and_next_free_y() {
        let comps = vec![
            json!({"position":{"x":0,"y":0,"w":4,"h":2}}),
            json!({"position":{"x":4,"y":2,"w":4,"h":1}}),
        ];
        let (occupied, next) = grid_summary(&comps);
        assert_eq!(occupied, "0-2");
        assert_eq!(next, 3);
    }

    #[test]
    fn parse_expires_in_hours_handles_common_forms() {
        assert_eq!(parse_expires_in_hours("24").unwrap(), Some(24));
        assert_eq!(parse_expires_in_hours("24h").unwrap(), Some(24));
        assert_eq!(parse_expires_in_hours("7d").unwrap(), Some(168));
        assert_eq!(parse_expires_in_hours("30m").unwrap(), Some(1));
        assert_eq!(parse_expires_in_hours("never").unwrap(), None);
        assert_eq!(parse_expires_in_hours("0").unwrap(), None);
        assert!(parse_expires_in_hours("invalid").is_err());
        assert!(parse_expires_in_hours("-5").is_err());
    }

    #[test]
    fn unbound_component_ids_flags_only_missing_data_bound_widgets() {
        let comps = vec![
            json!({"id": "c1", "type": "value-card", "data_source": {"type": "device", "sourceId": "d1"}}),
            json!({"id": "c2", "type": "line-chart"}),
            json!({"id": "c3", "type": "markdown-display", "config": {"content": "hello"}}),
            json!({"id": "c4", "type": "kpi-group", "data_source": []}),
            json!({"id": "c5", "type": "pie-chart", "data_source": [{}, null]}),
            json!({"id": "c6", "type": "kpi-group", "data_source": [{"type": "device", "sourceId": "d1"}]}),
        ];
        assert_eq!(
            unbound_component_ids(&comps),
            vec!["c2 (line-chart)", "c4 (kpi-group)", "c5 (pie-chart)"]
        );
    }

    #[test]
    fn normalize_components_array_fixes_snake_and_camel_data_source_keys() {
        let input = json!({
            "id": "c1",
            "component_type": "value-card",
            "dataSource": {
                "type": "device",
                "device_id": "pump-A",
                "metric_id": "temp_c"
            }
        });
        let out = normalize_components_array(input);
        let arr = out.as_array().unwrap();
        assert_eq!(arr[0]["type"], "value-card");
        assert_eq!(arr[0]["data_source"]["sourceId"], "pump-A");
        assert_eq!(arr[0]["data_source"]["id"], "pump-A");
        assert_eq!(arr[0]["data_source"]["field"], "temp_c");
        assert_eq!(arr[0]["data_source"]["metricId"], "temp_c");
        assert_eq!(arr[0]["data_source"]["source"], "device");

        let multi = json!({
            "id": "c2",
            "type": "kpi-group",
            "data_source": [
                { "type": "device", "device_id": "d1", "metric": "temp" },
                { "source": "system", "metric": "used_memory" }
            ]
        });
        let out_multi = normalize_components_array(multi);
        assert_eq!(out_multi[0]["data_source"][0]["sourceId"], "d1");
        assert_eq!(out_multi[0]["data_source"][0]["metricId"], "temp");
        assert_eq!(out_multi[0]["data_source"][1]["metricId"], "used_memory_gb");
    }

    #[test]
    fn normalize_components_array_unwraps_wrappers_and_id_maps() {
        let wrapped = json!({"components": [{"type": "markdown-display", "title": "Hello"}]});
        let arr = normalize_components_array(wrapped);
        assert_eq!(arr.as_array().unwrap().len(), 1);
        assert_eq!(arr[0]["type"], "markdown-display");

        let double_wrapped = json!({"params": {"params": [{"type": "gauge", "title": "G"}]}});
        let arr_dw = normalize_components_array(double_wrapped);
        assert_eq!(arr_dw.as_array().unwrap().len(), 1);
        assert_eq!(arr_dw[0]["type"], "gauge");

        let keyed = json!({
            "card-1": {"type": "value-card", "title": "Temp"}
        });
        let arr2 = normalize_components_array(keyed);
        assert_eq!(arr2.as_array().unwrap().len(), 1);
        assert_eq!(arr2[0]["id"], "card-1");
        assert_eq!(arr2[0]["type"], "value-card");
    }

    #[test]
    fn parse_component_set_patch_supports_json_and_key_value_shorthand() {
        let from_json = parse_component_set_patch(r#"{"title":"Battery"}"#).unwrap();
        assert_eq!(from_json["title"], "Battery");

        let from_kv = parse_component_set_patch("title=Battery Level").unwrap();
        assert_eq!(from_kv["title"], "Battery Level");

        let from_num = parse_component_set_patch("refresh_secs=30").unwrap();
        assert_eq!(from_num["refresh_secs"], 30);
    }

    #[test]
    fn normalize_components_array_unwraps_json_strings_and_id_object_tuples() {
        let str_wrapped = json!([
            r#"{"id":"markdown-display-1","type":"markdown-display","title":"Markdown Display"}"#
        ]);
        let out = normalize_components_array(str_wrapped);
        let arr = out.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["id"], "markdown-display-1");
        assert_eq!(arr[0]["type"], "markdown-display");

        let tuple_pair = json!([
            "markdown-display-1",
            {"type": "markdown-display", "title": "Hello World"}
        ]);
        let out2 = normalize_components_array(tuple_pair);
        let arr2 = out2.as_array().unwrap();
        assert_eq!(arr2.len(), 1);
        assert_eq!(arr2[0]["id"], "markdown-display-1");
        assert_eq!(arr2[0]["type"], "markdown-display");
    }

    #[test]
    fn sanitize_slug_falls_back_to_board_for_non_ascii_names() {
        assert_eq!(sanitize_slug("冷库监控"), "board");
        assert_eq!(sanitize_slug("   "), "board");
        assert_eq!(sanitize_slug("Cold Room #1"), "Cold-Room--1");
    }

    #[tokio::test]
    async fn resolve_device_reachable_origin_upgrades_loopback_to_lan_ip() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let body = r#"{"success":true,"data":{"server_url":"http://192.168.31.25:9375/"}}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            }
        });

        let loopback_client =
            ApiClient::with_base_url(&format!("http://127.0.0.1:{}/api", addr.port()));
        assert_eq!(
            resolve_device_reachable_origin(&loopback_client).await,
            "http://192.168.31.25:9375"
        );

        let lan_client = ApiClient::with_base_url("http://10.0.0.5:9375/api");
        assert_eq!(
            resolve_device_reachable_origin(&lan_client).await,
            "http://10.0.0.5:9375"
        );
    }

    #[test]
    fn absolutize_share_urls_prefixes_relative_paths_with_origin() {
        let data = json!({
            "token": "ds_abc",
            "share_url": "/share/ds_abc",
            "snapshot_url": "/api/share/ds_abc/snapshot",
        });
        let out = absolutize_share_urls(data, "http://192.168.31.25:9375/");
        assert_eq!(out["share_url"], "http://192.168.31.25:9375/share/ds_abc");
        assert_eq!(
            out["snapshot_url"],
            "http://192.168.31.25:9375/api/share/ds_abc/snapshot"
        );
        // Untouched fields pass through.
        assert_eq!(out["token"], "ds_abc");

        // Already-absolute values are left alone (no double prefix).
        let abs = json!({"share_url": "https://example.com/share/ds_abc"});
        assert_eq!(
            absolutize_share_urls(abs, "http://10.0.0.5:9375")["share_url"],
            "https://example.com/share/ds_abc"
        );

        // Missing keys / non-object payloads do not panic.
        let sparse = json!({"token": "ds_abc"});
        assert_eq!(absolutize_share_urls(sparse, "http://x")["token"], "ds_abc");
        let arr = json!([1, 2]);
        assert!(absolutize_share_urls(arr, "http://x").is_array());
    }
}

use crate::ApiClient;
use crate::types::CliResponse;
use anyhow::Result;
use serde_json::json;

/// Resolve an agent identifier (id OR name) to its UUID.
///
/// Agent CLI commands accept a human-readable name as well as a UUID: if the
/// given id isn't valid (GET /agents/{id} 404s), list agents and return the
/// UUID of the one whose `name` matches (case-insensitive). If nothing
/// matches, return the input unchanged so the downstream call surfaces the
/// real error (no silent masking). Agents are created with auto-generated
/// UUIDs; users and the AI agent naturally refer to them by name.
async fn resolve_agent_id(client: &ApiClient, id_or_name: &str) -> Result<String> {
    // Fast path: already a valid id.
    if client.get(&format!("/agents/{}", id_or_name)).await.is_ok() {
        return Ok(id_or_name.to_string());
    }
    // Slow path: list + match by name.
    if let Ok(data) = client.get("/agents").await {
        let agents = data
            .as_array()
            .or_else(|| data.get("agents").and_then(|v| v.as_array()))
            .or_else(|| data.get("data").and_then(|d| d.as_array()))
            .or_else(|| {
                data.get("data")
                    .and_then(|d| d.get("agents"))
                    .and_then(|v| v.as_array())
            });
        if let Some(agents) = agents {
            let want = id_or_name.to_lowercase();
            for a in agents {
                let agent = a.get("agent").unwrap_or(a);
                let name_matches = agent
                    .get("name")
                    .and_then(|n| n.as_str())
                    .map(|s| s.to_lowercase() == want)
                    .unwrap_or(false);
                if name_matches && let Some(id) = agent.get("id").and_then(|i| i.as_str()) {
                    return Ok(id.to_string());
                }
            }
        }
    }
    Ok(id_or_name.to_string())
}

/// List all agents with compact summary.
///
/// Returns id, name, status, schedule type, execution mode, and stats per agent.
/// Full agent config is available via `neomind agent get <id>`.
pub async fn list_agents(client: &ApiClient) -> Result<CliResponse> {
    let data = client.get("/agents").await?;

    let agents = data
        .as_array()
        .or_else(|| data.get("agents").and_then(|v| v.as_array()))
        .or_else(|| {
            data.get("data").and_then(|d| d.as_array()).or_else(|| {
                data.get("data")
                    .and_then(|d| d.get("agents"))
                    .and_then(|v| v.as_array())
            })
        });

    let Some(agents) = agents else {
        return Ok(CliResponse::success(data, "Agents listed"));
    };

    let total = agents.len();
    let insert_non_null = |map: &mut serde_json::Map<String, serde_json::Value>,
                           key: &str,
                           val: serde_json::Value| {
        if !val.is_null() {
            map.insert(key.to_string(), val);
        }
    };
    let summary: Vec<serde_json::Value> = agents
        .iter()
        .map(|a| {
            let a = a.get("agent").unwrap_or(a);
            // No optimistic defaults — missing/null fields are omitted for compact context.
            let schedule_type = a
                .get("trigger")
                .and_then(|t| t.get("kind"))
                .cloned()
                .or_else(|| a.get("schedule_type").cloned())
                .unwrap_or(serde_json::Value::Null);
            let last_error = a
                .get("last_error")
                .cloned()
                .or_else(|| a.get("error_message").cloned())
                .or_else(|| a.get("error").cloned())
                .or_else(|| a.pointer("/stats/error_message").cloned())
                .unwrap_or(serde_json::Value::Null);
            let avg_duration_ms = a
                .get("avg_duration_ms")
                .cloned()
                .or_else(|| a.pointer("/stats/avg_duration_ms").cloned())
                .unwrap_or(serde_json::Value::Null);
            let mut obj = serde_json::Map::new();
            obj.insert(
                "id".into(),
                json!(a.get("id").and_then(|v| v.as_str()).unwrap_or("?")),
            );
            obj.insert(
                "name".into(),
                json!(
                    a.get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("(unnamed)")
                ),
            );
            obj.insert(
                "status".into(),
                json!(
                    a.get("status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown")
                ),
            );
            insert_non_null(
                &mut obj,
                "execution_mode",
                a.get("execution_mode")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(&mut obj, "schedule_type", schedule_type);
            insert_non_null(
                &mut obj,
                "llm_backend_id",
                a.get("llm_backend_id")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(
                &mut obj,
                "notify",
                a.get("notify").cloned().unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(&mut obj, "last_error", last_error);
            insert_non_null(
                &mut obj,
                "last_execution_at",
                a.get("last_execution_at")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(
                &mut obj,
                "execution_count",
                a.get("execution_count")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(
                &mut obj,
                "success_count",
                a.get("success_count")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(
                &mut obj,
                "error_count",
                a.get("error_count")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
            insert_non_null(&mut obj, "avg_duration_ms", avg_duration_ms);
            serde_json::Value::Object(obj)
        })
        .collect();

    Ok(CliResponse::success(
        json!({ "total": total, "agents": summary }),
        format!("{} agent(s) listed", total),
    ))
}

/// Get agent by ID
pub async fn get_agent(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let data = client.get(&format!("/agents/{}", id)).await?;
    Ok(CliResponse::success(data, "Agent retrieved"))
}

fn notify_on_is_judgment(notify: Option<&str>) -> bool {
    let Some(notify_json) = notify else {
        return false;
    };
    parse_notify_arg(notify_json).ok().is_some_and(|parsed| {
        parsed
            .get("on")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("judgment"))
            || parsed.get("on_alert").and_then(|v| v.as_bool()) == Some(true)
    })
}

/// Parse `--notify` JSON in either v1 (`on`) or v2 (`on_complete`/`on_alert`/`on_failure`) shape.
///
/// v1 remains the default Chat/CLI path; v2 fields are accepted additively so
/// clean-slate agents can round-trip without a second flag. Mixed shapes that
/// set both `on` and any v2 bool are rejected so the server never has to guess.
#[allow(clippy::result_large_err)]
pub fn parse_notify_arg(raw: &str) -> Result<serde_json::Value, CliResponse> {
    let trimmed = raw.trim();
    // Accept concise shorthand for small models / CLI ergonomics:
    // e.g. `on_alert=true`, `alert`, `on_complete=true`, `complete`, `failure`.
    if !trimmed.starts_with('{') {
        let lower = trimmed.to_ascii_lowercase();
        if lower == "alert" || lower == "on_alert" || lower == "on_alert=true" {
            return Ok(json!({
                "channels": ["IM"],
                "on_complete": false,
                "on_alert": true,
                "on_failure": false,
            }));
        }
        if lower == "complete"
            || lower == "always"
            || lower == "on_complete"
            || lower == "on_complete=true"
        {
            return Ok(json!({
                "channels": ["IM"],
                "on_complete": true,
                "on_alert": false,
                "on_failure": false,
            }));
        }
        if lower == "failure" || lower == "on_failure" || lower == "on_failure=true" {
            return Ok(json!({
                "channels": ["IM"],
                "on_complete": false,
                "on_alert": false,
                "on_failure": true,
            }));
        }
    }
    let parsed = crate::json_arg::parse_json_arg(trimmed).map_err(|e| {
        CliResponse::error(
            format!(
                "--notify is not valid JSON: {e} — expected v1 \
                 {{\"channels\":[\"IM\"],\"on\":\"failure|always|judgment\"}} or v2 \
                 {{\"channels\":[\"IM\"],\"on_complete\":true,\"on_alert\":false,\"on_failure\":true}}."
            ),
            "INVALID_NOTIFY_JSON",
        )
    })?;
    let obj = parsed.as_object().ok_or_else(|| {
        CliResponse::error("--notify must be a JSON object.", "INVALID_NOTIFY_JSON")
    })?;

    let has_v1 = obj.contains_key("on");
    let has_v2 = [
        "on_complete",
        "on_alert",
        "on_failure",
        "alert_depends_on",
        "pending_confirmation",
    ]
    .iter()
    .any(|k| obj.contains_key(*k));
    if has_v1 && has_v2 {
        return Err(CliResponse::error_with_suggestion(
            "--notify mixes v1 `on` with v2 on_complete/on_alert/on_failure fields.",
            "NOTIFY_SHAPE_MIXED",
            "Use either {\"channels\":[...],\"on\":\"failure|always|alert|judgment\"} or \
             {\"channels\":[...],\"on_complete\":bool,\"on_alert\":bool,\"on_failure\":bool}.",
        ));
    }
    if has_v1 {
        let on = obj.get("on").and_then(|v| v.as_str()).unwrap_or("");
        if !matches!(
            on.to_ascii_lowercase().as_str(),
            "failure" | "always" | "alert" | "on_alert" | "judgment"
        ) {
            return Err(CliResponse::error(
                format!(
                    "--notify.on must be failure|always|alert|judgment (got '{on}'). Use \"alert\" \
                     for conditional anomaly alerts & gated controlled actions."
                ),
                "INVALID_NOTIFY_ON",
            ));
        }
        return Ok(parsed);
    }
    if has_v2 {
        for key in [
            "on_complete",
            "on_alert",
            "on_failure",
            "pending_confirmation",
        ] {
            if let Some(v) = obj.get(key)
                && !v.is_boolean()
                && !v.is_null()
            {
                return Err(CliResponse::error(
                    format!("--notify.{key} must be a boolean when present."),
                    "INVALID_NOTIFY_V2_FIELD",
                ));
            }
        }
        return Ok(parsed);
    }
    // Bare channels-only object is valid (API defaults on=failure / v2 defaults).
    Ok(parsed)
}

/// Parse `--tool-policy`: shorthand `disabled` / `unrestricted`, or Scoped JSON.
///
/// Wire shape matches `ToolPolicy`'s default externally-tagged serde:
/// `"disabled"` | `"unrestricted"` | `{"scoped":{"allowed_tools":[...],"allowed_commands":[...]}}`.
/// Also accepts a friendly `{"kind":"scoped",...}` object and normalizes it.
#[allow(clippy::result_large_err)]
pub fn parse_tool_policy_arg(raw: &str) -> Result<serde_json::Value, CliResponse> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("disabled") {
        return Ok(json!("disabled"));
    }
    if trimmed.eq_ignore_ascii_case("unrestricted") {
        return Ok(json!("unrestricted"));
    }
    let parsed = crate::json_arg::parse_json_arg(trimmed).map_err(|e| {
        CliResponse::error(
            format!(
                "--tool-policy is not valid: {e} — use `disabled`, `unrestricted`, or \
                 {{\"scoped\":{{\"allowed_tools\":[\"shell\"],\"allowed_commands\":[]}}}}."
            ),
            "INVALID_TOOL_POLICY",
        )
    })?;
    if parsed.is_string() {
        let s = parsed.as_str().unwrap_or("");
        if matches!(s, "disabled" | "unrestricted") {
            return Ok(parsed);
        }
        return Err(CliResponse::error(
            format!("--tool-policy string must be disabled|unrestricted (got '{s}')."),
            "INVALID_TOOL_POLICY",
        ));
    }
    if let Some(obj) = parsed.as_object() {
        // Already externally tagged: {"scoped": {...}}
        if let Some(scoped) = obj.get("scoped") {
            let mut inner = scoped.as_object().cloned().unwrap_or_default();
            inner
                .entry("allowed_tools".to_string())
                .or_insert(json!([]));
            inner
                .entry("allowed_commands".to_string())
                .or_insert(json!([]));
            return Ok(json!({ "scoped": inner }));
        }
        // Friendly {"kind":"scoped", ...} → normalize
        if obj.get("kind").and_then(|v| v.as_str()) == Some("scoped")
            || obj.contains_key("allowed_tools")
        {
            let allowed_tools = obj
                .get("allowed_tools")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let allowed_commands = obj
                .get("allowed_commands")
                .cloned()
                .unwrap_or_else(|| json!([]));
            return Ok(json!({
                "scoped": {
                    "allowed_tools": allowed_tools,
                    "allowed_commands": allowed_commands,
                }
            }));
        }
        return Err(CliResponse::error(
            "--tool-policy object must be {\"scoped\":{...}} or {\"kind\":\"scoped\",...}.",
            "INVALID_TOOL_POLICY",
        ));
    }
    Err(CliResponse::error(
        "--tool-policy must be `disabled`, `unrestricted`, or a scoped JSON object.",
        "INVALID_TOOL_POLICY",
    ))
}

/// Parse `--input-requirements` as an InputContract (`{"requirements":[...]}`)
/// or a bare requirements array.
#[allow(clippy::result_large_err)]
pub fn parse_input_arg(raw: &str) -> Result<serde_json::Value, CliResponse> {
    let parsed = crate::json_arg::parse_json_arg(raw).map_err(|e| {
        CliResponse::error(
            format!(
                "--input-requirements is not valid JSON: {e} — expected \
                 {{\"requirements\":[{{\"key\":\"...\",\"source\":{{...}},...}}]}}."
            ),
            "INVALID_INPUT_JSON",
        )
    })?;
    if let Some(arr) = parsed.as_array() {
        return Ok(json!({ "requirements": arr }));
    }
    if let Some(obj) = parsed.as_object() {
        if !obj.contains_key("requirements") {
            return Err(CliResponse::error(
                "--input-requirements object must include a `requirements` array.",
                "INVALID_INPUT_JSON",
            ));
        }
        if !obj
            .get("requirements")
            .map(|v| v.is_array())
            .unwrap_or(false)
        {
            return Err(CliResponse::error(
                "--input-requirements.requirements must be a JSON array.",
                "INVALID_INPUT_JSON",
            ));
        }
        return Ok(parsed);
    }
    Err(CliResponse::error(
        "--input-requirements must be an object with `requirements` or a bare requirements array.",
        "INVALID_INPUT_JSON",
    ))
}

/// Attach optional clean-slate (v2) fields to a create/update body without
/// removing v1 keys. Returns an error response when a flag fails to parse.
#[allow(clippy::result_large_err)]
pub fn attach_v2_optional_fields(
    body: &mut serde_json::Value,
    tool_policy: Option<&str>,
    input: Option<&str>,
) -> Result<(), CliResponse> {
    if let Some(raw) = tool_policy {
        body["tool_policy"] = parse_tool_policy_arg(raw)?;
    }
    if let Some(raw) = input {
        body["input"] = parse_input_arg(raw)?;
    }
    Ok(())
}

/// Map a parsed notify object onto the v1 `AgentNotify` wire shape for the
/// default create/update path. v2 three-way fields are projected so they are
/// not silently dropped by `AgentNotify` (which only declares `on`).
///
/// Full NotifyPolicy is preserved on `agent plan-preview` / v2 endpoints.
pub fn notify_for_v1_body(parsed: serde_json::Value) -> serde_json::Value {
    if parsed.get("on").is_some() {
        return parsed;
    }
    let channels = parsed.get("channels").cloned().unwrap_or_else(|| json!([]));
    let on_complete = parsed
        .get("on_complete")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let on_alert = parsed
        .get("on_alert")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let on = if on_alert {
        "judgment"
    } else if on_complete {
        "always"
    } else {
        "failure"
    };
    json!({ "channels": channels, "on": on })
}

/// Resolve CLI `--no-tools` / `--allowed-tools` into an API `tool_config` payload.
///
/// Returns `Ok(None)` when neither flag is set (leave API default). Conflicts
/// with judgment notify are rejected here so create/update stay symmetric.
#[allow(clippy::result_large_err)] // CliResponse is the CLI error surface by design
fn resolve_tool_config_flags(
    no_tools: bool,
    allowed_tools: Option<&str>,
    notify: Option<&str>,
) -> Result<Option<serde_json::Value>, CliResponse> {
    if no_tools && allowed_tools.is_some() {
        return Err(CliResponse::error(
            "Cannot combine --no-tools with --allowed-tools — pick one.",
            "NO_TOOLS_CONFLICTS_WITH_ALLOWED_TOOLS",
        ));
    }
    if no_tools {
        if notify_on_is_judgment(notify) {
            return Err(CliResponse::error_with_suggestion(
                "--no-tools conflicts with --notify on=judgment (judgment alerts need shell to send messages).",
                "NO_TOOLS_CONFLICTS_WITH_JUDGMENT_NOTIFY",
                "Use `--allowed-tools shell` with judgment notify, or switch notify to `always`/`failure` with `--no-tools`.",
            ));
        }
        return Ok(Some(json!({
            "enabled": false,
            "allowed_tools": [],
        })));
    }
    if let Some(raw) = allowed_tools {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("all") {
            return Ok(Some(json!({
                "enabled": true,
                "allowed_tools": [],
            })));
        }
        let list: Vec<String> = trimmed
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if notify_on_is_judgment(notify) && !list.iter().any(|t| t.eq_ignore_ascii_case("shell")) {
            return Err(CliResponse::error_with_suggestion(
                "--allowed-tools without `shell` conflicts with --notify on=judgment (judgment alerts need shell to send messages).",
                "ALLOWED_TOOLS_OMITS_SHELL_FOR_JUDGMENT",
                "Include `shell` in --allowed-tools, or switch notify to `always`/`failure`.",
            ));
        }
        return Ok(Some(json!({
            "enabled": true,
            "allowed_tools": list,
        })));
    }
    Ok(None)
}

/// Append API soft-warning text into the CLI success message so Chat models see it.
fn message_with_warnings(base: String, data: &serde_json::Value) -> String {
    let mut warnings: Vec<&str> = Vec::new();
    for arr in [
        data.get("warnings").and_then(|v| v.as_array()),
        data.get("effective_plan")
            .and_then(|p| p.get("warnings"))
            .and_then(|v| v.as_array()),
    ]
    .into_iter()
    .flatten()
    {
        for w in arr.iter().filter_map(|v| v.as_str()) {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
    }
    let mut msg = if warnings.is_empty() {
        base
    } else {
        format!("{base} Warnings: {}", warnings.join("; "))
    };
    if let Some(plan) = data.get("effective_plan") {
        if let Some(summary) = plan.get("trigger_summary").and_then(|v| v.as_str()) {
            msg = format!("{msg} effective_plan: {summary}");
        } else {
            msg = format!("{msg} effective_plan: present");
        }
    }
    msg
}

/// Format a dry-run / test outcome into a compact, actionable summary covering
/// status, collected inputs, tool calls, notification readiness, and conclusion.
pub fn dry_run_outcome_message(data: &serde_json::Value, agent_id: &str) -> String {
    if data.get("still_executing").and_then(|v| v.as_bool()) == Some(true) {
        return format!(
            "Agent dry-run still executing in background (id: {agent_id}; not written to formal history)"
        );
    }

    let mut parts: Vec<String> = Vec::new();
    let status = data
        .pointer("/execution/status")
        .and_then(|v| v.as_str())
        .unwrap_or("completed");
    parts.push(format!("status={status}"));

    if let Some(skip_reason) = data
        .pointer("/input_summary/skip_reason")
        .or_else(|| data.pointer("/execution/evidence/skip_reason"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("skip_reason={skip_reason}"));
    }

    if let Some(metrics) = data
        .pointer("/input_summary/metrics_collected")
        .and_then(|v| v.as_u64())
    {
        let missing = data
            .pointer("/input_summary/missing_keys")
            .and_then(|v| v.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        if missing > 0 {
            parts.push(format!("inputs={metrics} (missing={missing})"));
        } else {
            parts.push(format!("inputs={metrics}"));
        }
    }

    if let Some(tools) = data
        .pointer("/execution/tool_calls")
        .and_then(|v| v.as_array())
        && !tools.is_empty()
    {
        let failed = tools
            .iter()
            .filter(|t| t.get("success").and_then(|s| s.as_bool()) == Some(false))
            .count();
        if failed > 0 {
            parts.push(format!("tool_calls={} ({failed} failed)", tools.len()));
        } else {
            parts.push(format!("tool_calls={}", tools.len()));
        }
    }

    if let Some(verdict) = data
        .pointer("/execution/alert_verdict")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        parts.push(format!("alert={verdict}"));
    }

    if let Some(np) = data.get("notify_preview")
        && let Some(reason) = np.get("reason").and_then(|v| v.as_str())
    {
        parts.push(format!("notify=\"{reason}\""));
    }

    let summary = data
        .pointer("/execution/conclusion")
        .or_else(|| data.pointer("/execution/brief_text"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let clipped: String = s.chars().take(140).collect();
            if s.chars().count() > 140 {
                format!("{clipped}…")
            } else {
                clipped
            }
        });
    if let Some(c) = summary {
        parts.push(format!("conclusion=\"{c}\""));
    }

    let base = format!(
        "Agent dry-run completed (id: {agent_id}; not written to formal history): {}",
        parts.join(", ")
    );
    message_with_warnings(base, data)
}

/// Create a new agent
///
/// Compiles CLI flags into an [`AgentSpecDraft`]-shaped JSON body and POSTs
/// `/agents/v2` (legacy POST `/agents` is refused on the production binary).
/// Merge repeatable `--metrics` CLI arguments into a single string accepted
/// by `create_agent` / `update_agent`. When multiple flags are supplied, JSON
/// arrays/objects and `device:metric` shorthand entries are combined into a
/// single JSON array string.
pub fn merge_metrics_args(entries: &[String]) -> Option<String> {
    let non_empty: Vec<&str> = entries
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();
    match non_empty.as_slice() {
        [] => None,
        [single] => Some((*single).to_string()),
        many => {
            let mut merged: Vec<serde_json::Value> = Vec::new();
            for entry in many {
                if entry.starts_with('[') || entry.starts_with('{') {
                    match crate::json_arg::parse_json_arg(entry) {
                        Ok(serde_json::Value::Array(arr)) => merged.extend(arr),
                        Ok(obj @ serde_json::Value::Object(_)) => merged.push(obj),
                        _ => return Some(non_empty.join(",")),
                    }
                } else {
                    for item in entry.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                        if let Some((d, f)) = item
                            .split_once(':')
                            .or_else(|| item.split_once('/'))
                            .or_else(|| item.split_once('.'))
                        {
                            merged.push(json!({ "device_id": d, "metric_name": f }));
                        } else {
                            merged.push(json!({ "metric_name": item }));
                        }
                    }
                }
            }
            Some(serde_json::Value::Array(merged).to_string())
        }
    }
}

fn unique_input_key(
    candidate: String,
    fallback: &str,
    seen: &mut std::collections::HashSet<String>,
) -> String {
    if seen.insert(candidate.clone()) {
        return candidate;
    }
    if fallback != candidate && seen.insert(fallback.to_string()) {
        return fallback.to_string();
    }
    let base = if fallback.is_empty() {
        candidate.as_str()
    } else {
        fallback
    };
    let mut n = 2usize;
    loop {
        let next = format!("{base}_{n}");
        if seen.insert(next.clone()) {
            return next;
        }
        n += 1;
    }
}

fn compile_input_requirements(
    device_ids: Option<&str>,
    metrics: Option<&str>,
    resources: Option<&str>,
) -> std::result::Result<Vec<serde_json::Value>, Box<CliResponse>> {
    let mut requirements = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    let mut parsed_device_ids: Vec<String> = Vec::new();
    if let Some(ids) = device_ids {
        let trimmed = ids.trim();
        parsed_device_ids = if trimmed.starts_with('[') {
            serde_json::from_str::<Vec<String>>(trimmed).unwrap_or_else(|_| {
                trimmed
                    .trim_matches(|c| c == '[' || c == ']')
                    .split(',')
                    .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        } else {
            trimmed
                .split(',')
                .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        for id in &parsed_device_ids {
            let key = unique_input_key(id.clone(), id, &mut seen_keys);
            requirements.push(json!({
                "key": key,
                "source": { "kind": "whole_device", "device_id": id },
                "params": {},
                "timeout_secs": 10,
                "result_type": "structured_json",
                "freshness": { "kind": "any" },
                "on_missing": "report_stale",
            }));
        }
    }
    let single_device_id = if parsed_device_ids.len() == 1 {
        Some(parsed_device_ids[0].as_str())
    } else {
        None
    };
    if let Some(metrics_str) = metrics {
        let trimmed = metrics_str.trim();
        if trimmed.starts_with('[') || trimmed.starts_with('{') {
            let parsed: serde_json::Value = match crate::json_arg::parse_json_arg(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    return Err(Box::new(CliResponse::error_with_suggestion(
                        format!("Invalid JSON in --metrics: {e}"),
                        "INVALID_JSON",
                        "Pass a JSON array or shorthand `dev1:metric1,dev2:metric2`",
                    )));
                }
            };
            let metric_items: Vec<&serde_json::Value> = if let Some(arr) = parsed.as_array() {
                arr.iter().collect()
            } else if parsed.is_object() {
                vec![&parsed]
            } else {
                vec![]
            };
            // Pre-count display_name occurrences so shared labels across multiple
            // devices (e.g. "Calibrated Temp" on coldroom-01 & coldroom-02) fall
            // back cleanly to `device_id:field` instead of 422 duplicate input key.
            let mut display_counts: std::collections::HashMap<&str, usize> =
                std::collections::HashMap::new();
            for m in &metric_items {
                if let Some(dn) = m.get("display_name").and_then(|v| v.as_str()) {
                    *display_counts.entry(dn).or_insert(0) += 1;
                }
            }
            for m in metric_items {
                let device_id = m
                    .get("device_id")
                    .and_then(|v| v.as_str())
                    .or(single_device_id)
                    .unwrap_or("unknown");
                let field = m
                    .get("metric_name")
                    .or_else(|| m.get("field"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("value");
                let fallback = format!("{device_id}:{field}");
                let candidate = m
                    .get("display_name")
                    .and_then(|v| v.as_str())
                    .filter(|dn| display_counts.get(dn).copied().unwrap_or(0) <= 1)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| fallback.clone());
                let key = unique_input_key(candidate, &fallback, &mut seen_keys);
                requirements.push(json!({
                    "key": key,
                    "source": { "kind": "device_metric", "device_id": device_id, "field": field },
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": "metric",
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                }));
            }
        } else {
            // Shorthand: "sensor_temp:temperature,sensor_hum:humidity" OR bare metric names when a single --device-ids is provided.
            for item in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                let (device_id, field) = match item
                    .split_once(':')
                    .or_else(|| item.split_once('/'))
                    .or_else(|| item.split_once('.'))
                {
                    Some((d, f)) => (d, f),
                    None => match single_device_id {
                        Some(dev) if item != dev => (dev, item),
                        _ => (item, "*"),
                    },
                };
                let source = if field == "*" {
                    json!({ "kind": "whole_device", "device_id": device_id })
                } else {
                    json!({ "kind": "device_metric", "device_id": device_id, "field": field })
                };
                let fallback = format!("{device_id}:{field}");
                let key = unique_input_key(fallback.clone(), &fallback, &mut seen_keys);
                requirements.push(json!({
                    "key": key,
                    "source": source,
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": if field == "*" { "structured_json" } else { "metric" },
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                }));
            }
        }
    }
    if let Some(res_str) = resources {
        let parsed: serde_json::Value = match crate::json_arg::parse_json_arg(res_str) {
            Ok(v) => v,
            Err(e) => {
                return Err(Box::new(CliResponse::error_with_suggestion(
                    format!("Invalid JSON in --resources: {e}"),
                    "INVALID_JSON",
                    "Pass a JSON array, e.g. --resources '[{\"resource_type\":\"device\",\"resource_id\":\"device-001\",\"name\":\"cam\"}]'",
                )));
            }
        };
        if let Some(arr) = parsed.as_array() {
            for (i, r) in arr.iter().enumerate() {
                let rtype = r
                    .get("resource_type")
                    .or_else(|| r.get("type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("device");
                let rid = r
                    .get("resource_id")
                    .or_else(|| r.get("id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let fallback = format!("{rid}_{i}");
                let candidate = r
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| format!("r{i}"));
                let key = unique_input_key(candidate, &fallback, &mut seen_keys);
                let (source, operation) = match rtype {
                    "metric" | "Metric" => {
                        let clean = rid.strip_prefix("device:").unwrap_or(rid);
                        let mut parts = clean.splitn(2, ':');
                        let device_id = parts.next().unwrap_or(clean);
                        let field = parts.next().unwrap_or("value");
                        (
                            json!({ "kind": "device_metric", "device_id": device_id, "field": field }),
                            None,
                        )
                    }
                    "extension" | "Extension" | "extension_metric" | "ExtensionMetric"
                    | "extension_tool" | "ExtensionTool" => {
                        let clean = rid.strip_prefix("extension:").unwrap_or(rid);
                        let (id, op) = match clean.split_once(':') {
                            Some((ext, op)) if !op.is_empty() => (ext, Some(op.to_string())),
                            _ => (clean, None),
                        };
                        (json!({ "kind": "extension_instance", "id": id }), op)
                    }
                    _ => (
                        json!({ "kind": "whole_device", "device_id": rid.strip_prefix("device:").unwrap_or(rid) }),
                        None,
                    ),
                };
                let mut req_obj = json!({
                    "key": key,
                    "source": source,
                    "params": r.get("config").cloned().unwrap_or_else(|| json!({})),
                    "timeout_secs": 10,
                    "result_type": "structured_json",
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                });
                if let Some(op) = operation {
                    req_obj["operation"] = json!(op);
                }
                requirements.push(req_obj);
            }
        }
    }
    Ok(requirements)
}

/// Derive default `InputRequirement` entries from concrete sources in an event
/// trigger's `filter` JSON (`sources` / `any` / `all`, or flat `device_id`) when
/// the caller configured an event filter without repeating `--device-ids`.
///
/// Wildcard sources (`"all"`, `"*"`, empty) are ignored so wildcard listeners do
/// not fabricate bogus device IDs.
fn derive_inputs_from_event_filter(filter: &serde_json::Value) -> Vec<serde_json::Value> {
    let mut requirements = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    let mut seen_sources = std::collections::HashSet::new();

    let mut push_source = |source_type: &str, id: &str, field: Option<&str>| {
        let id = id.trim();
        if id.is_empty() || id.eq_ignore_ascii_case("all") || id == "*" {
            return;
        }
        let field_norm = field.map(str::trim).filter(|f| !f.is_empty() && *f != "*");
        let dedup_key = format!(
            "{}:{}:{}",
            source_type.to_ascii_lowercase(),
            id,
            field_norm.unwrap_or("*")
        );
        if !seen_sources.insert(dedup_key) {
            return;
        }
        match source_type.to_ascii_lowercase().as_str() {
            "device" => {
                let (fallback, source, result_type) = if let Some(f) = field_norm {
                    (
                        format!("{id}:{f}"),
                        json!({ "kind": "device_metric", "device_id": id, "field": f }),
                        "metric",
                    )
                } else {
                    (
                        id.to_string(),
                        json!({ "kind": "whole_device", "device_id": id }),
                        "structured_json",
                    )
                };
                let key = unique_input_key(fallback.clone(), &fallback, &mut seen_keys);
                requirements.push(json!({
                    "key": key,
                    "source": source,
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": result_type,
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                }));
            }
            "extension" => {
                let fallback = match field_norm {
                    Some(op) => format!("ext:{id}:{op}"),
                    None => format!("ext:{id}"),
                };
                let key = unique_input_key(fallback.clone(), &fallback, &mut seen_keys);
                let mut req = json!({
                    "key": key,
                    "source": { "kind": "extension_instance", "id": id },
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": "structured_json",
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                });
                if let Some(op) = field_norm {
                    req["operation"] = json!(op);
                }
                requirements.push(req);
            }
            "ai" | "agent" => {
                let f = field_norm.unwrap_or("*");
                let fallback = format!("ai:{id}:{f}");
                let key = unique_input_key(fallback.clone(), &fallback, &mut seen_keys);
                requirements.push(json!({
                    "key": key,
                    "source": { "kind": "upstream_ai", "agent_id": id, "field": f },
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": "structured_json",
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                }));
            }
            _ => {}
        }
    };

    let owned_obj;
    let obj = match filter {
        serde_json::Value::Object(map) => map,
        serde_json::Value::String(raw) => {
            match serde_json::from_str::<serde_json::Value>(raw.trim()) {
                Ok(serde_json::Value::Object(map)) => {
                    owned_obj = map;
                    &owned_obj
                }
                _ => return requirements,
            }
        }
        _ => return requirements,
    };

    if let Some(dev_id) = obj.get("device_id").and_then(|v| v.as_str()) {
        let field = obj.get("field").and_then(|v| v.as_str());
        push_source("device", dev_id, field);
    }
    for key in ["sources", "any", "all"] {
        if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
            for entry in arr {
                let Some(eobj) = entry.as_object() else {
                    continue;
                };
                let stype = eobj
                    .get("type")
                    .or_else(|| eobj.get("source_type"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("device");
                let id = eobj
                    .get("id")
                    .or_else(|| eobj.get("device_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let field = eobj
                    .get("field")
                    .or_else(|| eobj.get("metric"))
                    .and_then(|v| v.as_str());
                push_source(stype, id, field);
            }
        }
    }

    requirements
}

fn compile_requirements_from_json_lists(
    device_ids: Option<&Vec<serde_json::Value>>,
    metrics: Option<&Vec<serde_json::Value>>,
    resources: Option<&Vec<serde_json::Value>>,
) -> Vec<serde_json::Value> {
    let mut requirements = Vec::new();
    let mut seen_keys = std::collections::HashSet::new();
    if let Some(ids) = device_ids {
        for id_val in ids {
            if let Some(dev_id) = id_val.as_str() {
                let key = unique_input_key(dev_id.to_string(), dev_id, &mut seen_keys);
                requirements.push(json!({
                    "key": key,
                    "source": { "kind": "whole_device", "device_id": dev_id },
                    "params": {},
                    "timeout_secs": 10,
                    "result_type": "structured_json",
                    "freshness": { "kind": "any" },
                    "on_missing": "report_stale",
                }));
            }
        }
    }
    if let Some(arr) = metrics {
        let mut display_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for m in arr {
            if let Some(dn) = m.get("display_name").and_then(|v| v.as_str()) {
                *display_counts.entry(dn).or_insert(0) += 1;
            }
        }
        for m in arr {
            let device_id = m
                .get("device_id")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let field = m
                .get("metric_name")
                .or_else(|| m.get("field"))
                .and_then(|v| v.as_str())
                .unwrap_or("value");
            let fallback = format!("{device_id}:{field}");
            let candidate = m
                .get("display_name")
                .and_then(|v| v.as_str())
                .filter(|dn| display_counts.get(dn).copied().unwrap_or(0) <= 1)
                .map(|s| s.to_string())
                .unwrap_or_else(|| fallback.clone());
            let key = unique_input_key(candidate, &fallback, &mut seen_keys);
            requirements.push(json!({
                "key": key,
                "source": { "kind": "device_metric", "device_id": device_id, "field": field },
                "params": {},
                "timeout_secs": 10,
                "result_type": "metric",
                "freshness": { "kind": "any" },
                "on_missing": "report_stale",
            }));
        }
    }
    if let Some(arr) = resources {
        for (i, r) in arr.iter().enumerate() {
            let rtype = r
                .get("resource_type")
                .or_else(|| r.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("device");
            let rid = r
                .get("resource_id")
                .or_else(|| r.get("id"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let fallback = format!("{rid}_{i}");
            let candidate = r
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("r{i}"));
            let key = unique_input_key(candidate, &fallback, &mut seen_keys);
            let (source, operation) = match rtype {
                "metric" | "Metric" => {
                    let clean = rid.strip_prefix("device:").unwrap_or(rid);
                    let mut parts = clean.splitn(2, ':');
                    let device_id = parts.next().unwrap_or(clean);
                    let field = parts.next().unwrap_or("value");
                    (
                        json!({ "kind": "device_metric", "device_id": device_id, "field": field }),
                        None,
                    )
                }
                "extension" | "Extension" | "extension_metric" | "ExtensionMetric"
                | "extension_tool" | "ExtensionTool" => {
                    let clean = rid.strip_prefix("extension:").unwrap_or(rid);
                    let (ext_id, op) = match clean.split_once(':') {
                        Some((ext, op)) if !op.is_empty() => (ext, Some(op.to_string())),
                        _ => (clean, None),
                    };
                    (json!({ "kind": "extension_instance", "id": ext_id }), op)
                }
                _ => (
                    json!({ "kind": "whole_device", "device_id": rid.strip_prefix("device:").unwrap_or(rid) }),
                    None,
                ),
            };
            let mut req_obj = json!({
                "key": key,
                "source": source,
                "params": r.get("config").cloned().unwrap_or_else(|| json!({})),
                "timeout_secs": 10,
                "result_type": "structured_json",
                "freshness": { "kind": "any" },
                "on_missing": "report_stale",
            });
            if let Some(op) = operation {
                req_obj["operation"] = json!(op);
            }
            requirements.push(req_obj);
        }
    }
    requirements
}

#[allow(clippy::too_many_arguments)]
pub async fn create_agent(
    client: &ApiClient,
    name: &str,
    user_prompt: &str,
    description: Option<&str>,
    schedule_type: Option<&str>,
    schedule_config: Option<&str>,
    event_filter: Option<&str>,
    timezone: Option<&str>,
    llm_backend: Option<&str>,
    system_prompt: Option<&str>,
    execution_mode: Option<&str>,
    output_schema: Option<&str>,
    memory_mode: Option<&str>,
    notify: Option<&str>,
    no_tools: bool,
    allowed_tools: Option<&str>,
    device_ids: Option<&str>,
    resources: Option<&str>,
    metrics: Option<&str>,
    commands: Option<&str>,
    max_chain_depth: Option<usize>,
    priority: Option<u8>,
    context_window_size: Option<usize>,
    tool_policy: Option<&str>,
    input: Option<&str>,
) -> Result<CliResponse> {
    let _ = (memory_mode, max_chain_depth, priority, context_window_size);

    let schedule_type_val = schedule_type.unwrap_or("event");
    let trigger = match schedule_type_val {
        "interval" => {
            let secs = match schedule_config {
                Some(config) => match config.parse::<u64>() {
                    Ok(s) => s,
                    Err(_) => {
                        return Ok(CliResponse::error(
                            format!(
                                "--schedule-config '{config}' is not a plain number of SECONDS — pass e.g. --schedule-config 300 for a 5-minute interval"
                            ),
                            "INVALID_SCHEDULE_CONFIG",
                        ));
                    }
                },
                None => 300,
            };
            json!({ "kind": "interval", "every_secs": secs })
        }
        "cron" => {
            let expr = schedule_config.unwrap_or("0 * * * *").to_string();
            let tz = timezone.unwrap_or("UTC").to_string();
            json!({ "kind": "cron", "expr": expr, "timezone": tz })
        }
        "manual" => json!({ "kind": "manual" }),
        _ => {
            // event (default) — also accept a JSON object passed via
            // --schedule-config when --event-filter is omitted (common
            // small-model flag confusion). Reject non-object/invalid
            // --schedule-config explicitly rather than silently dropping it.
            let filter = if let Some(ef) = event_filter {
                crate::json_arg::parse_json_arg(ef)
                    .map_err(|e| anyhow::anyhow!("--event-filter is not valid JSON: {}", e))?
            } else if let Some(sc) = schedule_config.map(str::trim).filter(|s| !s.is_empty()) {
                let parsed = crate::json_arg::parse_json_arg(sc).map_err(|e| {
                    anyhow::anyhow!(
                        "--schedule-config is not valid event filter JSON (for --schedule-type event, pass a JSON object via --event-filter): {}",
                        e
                    )
                })?;
                if !parsed.is_object() {
                    anyhow::bail!(
                        "--schedule-config for --schedule-type event must be a JSON object (e.g. '{{\"sources\":[{{\"type\":\"device\",\"id\":\"...\"}}]}}'); prefer --event-filter"
                    );
                }
                parsed
            } else {
                json!({})
            };
            json!({ "kind": "event", "filter": filter })
        }
    };

    // InputContract: --input-requirements wins; else compile device/metric/resource
    // flags; for event triggers with concrete --event-filter sources, auto-derive
    // matching inputs so event-driven agents never start with empty bindings.
    let input_contract = if let Some(raw) = input {
        match parse_input_arg(raw) {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        }
    } else {
        let mut requirements = match compile_input_requirements(device_ids, metrics, resources) {
            Ok(r) => r,
            Err(resp) => return Ok(*resp),
        };
        if requirements.is_empty() && schedule_type_val == "event" {
            requirements = derive_inputs_from_event_filter(&trigger["filter"]);
        }
        json!({ "requirements": requirements })
    };

    let has_resources = input_contract
        .get("requirements")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty());

    // When the caller omits --execution-mode but provides both bound inputs and
    // --output-schema (without explicit tool enablement), infer `structured` so
    // schema outputs publish automatically and small/vision models avoid tool loops.
    let exec_mode = execution_mode.unwrap_or_else(|| {
        let tool_policy_allows_structured = tool_policy
            .map(str::trim)
            .is_none_or(|p| p.eq_ignore_ascii_case("disabled"));
        if output_schema.is_some()
            && has_resources
            && allowed_tools.is_none()
            && tool_policy_allows_structured
        {
            "structured"
        } else {
            "focused"
        }
    });

    if exec_mode == "focused" && !has_resources {
        if no_tools {
            return Ok(CliResponse::error_with_suggestion(
                "Focused mode with --no-tools requires at least one bound source (--device-ids, --metrics, --resources, --input-requirements, or concrete --event-filter sources). Do NOT switch to --execution-mode free with --no-tools because the agent would have neither bound inputs nor tools.",
                "FOCUSED_REQUIRES_RESOURCES",
                "Bind the target device/metrics with `--device-ids <id>` or `--metrics '[{\"device_id\":\"<id>\",\"metric\":\"<m>\"}]'` and keep `--execution-mode focused --no-tools`.",
            ));
        }
        return Ok(CliResponse::error_with_suggestion(
            "Focused mode requires at least one bound source (--device-ids, --metrics, --resources, --input-requirements, or concrete --event-filter sources). Bind the target device first, or pass --execution-mode free only for genuinely unbound global tasks (e.g. weather/news/all-device patrol).",
            "FOCUSED_REQUIRES_RESOURCES",
            "Bind the target device (`--device-ids <real-id>` or `--metrics '[…]'`) to run safely in single-pass focused/structured mode. Only use `--execution-mode free` when the task truly has no specific device to bind.",
        ));
    }

    // tool_policy: explicit flag wins; else --no-tools / --allowed-tools; else
    // focused & structured default to disabled (or shell-scoped for judgment notify)
    // so bound/edge agents never silently turn into unrestricted `free` loops.
    let resolved_tool_policy = if let Some(raw) = tool_policy {
        match parse_tool_policy_arg(raw) {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        }
    } else if no_tools {
        if notify_on_is_judgment(notify) {
            return Ok(CliResponse::error_with_suggestion(
                "--no-tools conflicts with --notify on=judgment (judgment alerts need shell to send messages).",
                "NO_TOOLS_CONFLICTS_WITH_JUDGMENT_NOTIFY",
                "Use `--allowed-tools shell` with judgment notify, or switch notify to `always`/`failure` with `--no-tools`.",
            ));
        }
        json!("disabled")
    } else if let Some(raw) = allowed_tools {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("all") {
            json!("unrestricted")
        } else {
            let list: Vec<String> = trimmed
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if notify_on_is_judgment(notify)
                && !list.iter().any(|t| t.eq_ignore_ascii_case("shell"))
            {
                return Ok(CliResponse::error_with_suggestion(
                    "--allowed-tools without `shell` conflicts with --notify on=judgment (judgment alerts need shell to send messages).",
                    "ALLOWED_TOOLS_OMITS_SHELL_FOR_JUDGMENT",
                    "Include `shell` in --allowed-tools, or switch notify to `always`/`failure`.",
                ));
            }
            json!({ "scoped": { "allowed_tools": list, "allowed_commands": [] } })
        }
    } else if exec_mode == "structured" || exec_mode == "focused" {
        if notify_on_is_judgment(notify) {
            json!({ "scoped": { "allowed_tools": ["shell"], "allowed_commands": [] } })
        } else {
            json!("disabled")
        }
    } else {
        json!("unrestricted")
    };

    let notify_policy = if let Some(raw) = notify {
        match parse_notify_arg(raw) {
            Ok(parsed) => notify_to_policy(parsed),
            Err(resp) => return Ok(resp),
        }
    } else {
        json!({
            "channels": [],
            "on_complete": false,
            "on_alert": false,
            "alert_depends_on": [],
            "on_failure": true,
            "pending_confirmation": false,
        })
    };

    let output = if let Some(schema_json) = output_schema {
        let (fields, explicit_publish) = parse_output_schema_arg(schema_json)?;
        json!({
            "fields": fields,
            "publish": explicit_publish.unwrap_or(exec_mode == "structured"),
        })
    } else {
        json!({ "fields": [], "publish": false })
    };

    let prompt = if let Some(sp) = system_prompt {
        format!("{sp}\n\n{user_prompt}")
    } else {
        user_prompt.to_string()
    };

    let mut controlled_actions = if let Some(cmd_raw) = commands {
        match parse_commands_to_controlled_actions(cmd_raw) {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        }
    } else {
        vec![]
    };
    if !controlled_actions.is_empty() {
        let req_keys: Vec<serde_json::Value> = input_contract
            .get("requirements")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|r| {
                        r.get("source")
                            .and_then(|s| s.get("kind"))
                            .and_then(|k| k.as_str())
                            != Some("caller_payload")
                    })
                    .filter_map(|r| r.get("key").and_then(|k| k.as_str()))
                    .map(|k| json!(k))
                    .collect()
            })
            .unwrap_or_default();
        if !req_keys.is_empty() {
            for action in &mut controlled_actions {
                if let Some(obj) = action.as_object_mut() {
                    let is_empty = obj
                        .get("depends_on")
                        .and_then(|v| v.as_array())
                        .is_none_or(|a| a.is_empty());
                    if is_empty {
                        obj.insert("depends_on".to_string(), json!(req_keys));
                    }
                }
            }
        }
    }

    let mut draft = json!({
        "name": name,
        "user_prompt": prompt,
        "trigger": trigger,
        "pacing": {},
        "input": input_contract,
        "tool_policy": resolved_tool_policy,
        "output": output,
        "notify": notify_policy,
        "controlled_actions": controlled_actions,
    });
    if let Some(desc) = description {
        draft["description"] = json!(desc);
    }
    if let Some(backend) = llm_backend {
        match resolve_llm_backend_id(client, backend).await {
            Ok(resolved) => draft["llm_backend_id"] = json!(resolved),
            Err(err_resp) => return Ok(err_resp),
        }
    }

    let data = client.post("/agents", &draft).await?;
    let agent_id = data
        .get("agent")
        .and_then(|a| a.get("id"))
        .or_else(|| data.get("id"))
        .or_else(|| data.get("data").and_then(|d| d.get("id")))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();

    let base = format!(
        "Agent created and active (id: {agent_id}). {}",
        create_next_step(&agent_id, schedule_type)
    );
    Ok(CliResponse::success(
        data.clone(),
        message_with_warnings(base, &data),
    ))
}

/// Resolve an `--llm-backend` argument (exact `id`, unique display `name`, or
/// unique `model` name) to its canonical backend instance `id`.
///
/// Prevents agents from silently storing a broken display name (e.g.
/// `edge-vlm-2b` instead of `openai_c78fd6fd`). If `/llm-backends` cannot be
/// queried (for instance in isolated unit tests that only mock `/agents`), the
/// raw value is passed through untouched.
#[allow(clippy::result_large_err)]
async fn resolve_llm_backend_id(
    client: &ApiClient,
    raw: &str,
) -> std::result::Result<String, CliResponse> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CliResponse::error_with_suggestion(
            "--llm-backend cannot be empty or whitespace".to_string(),
            "INVALID_LLM_BACKEND",
            "Pass a backend ID from `neomind llm list`, or omit --llm-backend to use the active default.",
        ));
    }
    if trimmed.starts_with("builtin-decision-") {
        return Err(CliResponse::error_with_suggestion(
            format!(
                "Backend '{trimmed}' is a System One decision companion (/v1/systemone) and cannot be used as an AI-Agent chat/VLM backend"
            ),
            "INVALID_LLM_BACKEND",
            "Pass a chat or VLM backend ID from `neomind llm list`, or omit --llm-backend to use the active default (System One fast-path activates automatically).",
        ));
    }
    if trimmed.eq_ignore_ascii_case("local") || trimmed.eq_ignore_ascii_case("local-brief") {
        return Ok(trimmed.to_string());
    }
    let Ok(resp) = client.get("/llm-backends?include_vlm=true").await else {
        return Ok(trimmed.to_string());
    };
    let Some(backends) = resp.get("backends").and_then(|v| v.as_array()) else {
        return Ok(trimmed.to_string());
    };
    if backends.is_empty() {
        return Ok(trimmed.to_string());
    }
    // 1. Exact ID match
    for b in backends {
        if let Some(id) = b.get("id").and_then(|v| v.as_str())
            && id == trimmed
        {
            return Ok(id.to_string());
        }
    }
    // 2. Unique case-insensitive name match (ambiguity errors instead of falling through)
    let name_matches: Vec<&str> = backends
        .iter()
        .filter_map(|b| {
            let name = b.get("name").and_then(|v| v.as_str())?;
            let id = b.get("id").and_then(|v| v.as_str())?;
            name.eq_ignore_ascii_case(trimmed).then_some(id)
        })
        .collect();
    if name_matches.len() == 1 {
        return Ok(name_matches[0].to_string());
    }
    // 3. Unique case-insensitive model match (only when name did not ambiguously match)
    if name_matches.is_empty() {
        let model_matches: Vec<&str> = backends
            .iter()
            .filter_map(|b| {
                let model = b.get("model").and_then(|v| v.as_str())?;
                let id = b.get("id").and_then(|v| v.as_str())?;
                model.eq_ignore_ascii_case(trimmed).then_some(id)
            })
            .collect();
        if model_matches.len() == 1 {
            return Ok(model_matches[0].to_string());
        }
    }

    let choices: Vec<String> = backends
        .iter()
        .filter_map(|b| {
            let id = b.get("id").and_then(|v| v.as_str())?;
            let name = b.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let model = b.get("model").and_then(|v| v.as_str()).unwrap_or("");
            let mm = b
                .pointer("/capabilities/supports_multimodal")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Some(format!(
                "{id} (name={name}, model={model}, multimodal={mm})"
            ))
        })
        .collect();
    Err(CliResponse::error_with_suggestion(
        format!(
            "Unknown or ambiguous --llm-backend '{trimmed}'. Available backends: {}",
            choices.join("; ")
        ),
        "INVALID_LLM_BACKEND",
        "Pass one of the exact backend IDs listed above (from `neomind llm list`).",
    ))
}

fn parse_output_schema_arg(schema_json: &str) -> Result<(Vec<serde_json::Value>, Option<bool>)> {
    let trimmed = schema_json.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        let parsed: serde_json::Value = crate::json_arg::parse_json_arg(trimmed).map_err(|e| {
            anyhow::anyhow!(
                "--output-schema is not valid JSON: {} — expected a JSON array or comma-separated field names like `status,summary`",
                e
            )
        })?;
        let explicit_publish = parsed.get("publish").and_then(|v| v.as_bool());
        let (field_items, explicitly_empty): (Vec<&serde_json::Value>, bool) =
            if let Some(arr) = parsed.as_array() {
                (arr.iter().collect(), arr.is_empty())
            } else if let Some(arr) = parsed.get("fields").and_then(|v| v.as_array()) {
                (arr.iter().collect(), arr.is_empty())
            } else if parsed.get("name").is_some() {
                (vec![&parsed], false)
            } else if parsed.as_object().is_some_and(|m| m.is_empty()) {
                (vec![], true)
            } else {
                (vec![], false)
            };
        let mut fields: Vec<serde_json::Value> = Vec::with_capacity(field_items.len());
        for (idx, f) in field_items.iter().enumerate() {
            let name = f
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "--output-schema item #{idx} is missing a non-empty string `name` field"
                    )
                })?;
            let mut write_targets = f
                .get("write_targets")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if write_targets.is_empty()
                && let Some(dev_id) = f.get("target_device").and_then(|v| v.as_str())
            {
                let target = if dev_id.trim() == "trigger_device" {
                    json!({ "kind": "trigger_device" })
                } else {
                    json!({ "kind": "device", "device_id": dev_id.trim() })
                };
                let mut wt = serde_json::Map::new();
                wt.insert("target".into(), target);
                if let Some(m) = f.get("target_metric").and_then(|v| v.as_str()) {
                    wt.insert("metric".into(), json!(m));
                }
                if let Some(u) = f.get("unit").and_then(|v| v.as_str()) {
                    wt.insert("unit".into(), json!(u));
                }
                write_targets.push(serde_json::Value::Object(wt));
            }
            let field_type = if let Some(ft) = f.get("field_type").filter(|v| !v.is_null()) {
                Some(ft.clone())
            } else if let Some(t) = f.get("type").and_then(|v| v.as_str()) {
                match t.trim().to_ascii_lowercase().as_str() {
                    "bool" | "boolean" => Some(json!({ "type": "boolean" })),
                    "num" | "number" | "float" | "int" | "integer" => {
                        Some(json!({ "type": "number" }))
                    }
                    "text" | "str" | "string" => Some(json!({ "type": "text" })),
                    "enum" | "choice" => {
                        let raw_vals: Vec<String> = f
                            .get("values")
                            .or_else(|| f.get("options"))
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut deduped = Vec::with_capacity(raw_vals.len());
                        let mut seen = std::collections::HashSet::new();
                        for v in raw_vals {
                            if seen.insert(v.clone()) {
                                deduped.push(v);
                            }
                        }
                        if deduped.len() < 2 {
                            anyhow::bail!(
                                "--output-schema field '{name}' with type='enum' requires at least 2 distinct non-empty values in `values`"
                            );
                        }
                        Some(json!({ "type": "enum", "values": deduped }))
                    }
                    "score" => {
                        let raw_vals: Vec<String> = f
                            .get("values")
                            .or_else(|| f.get("levels"))
                            .or_else(|| f.get("options"))
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut deduped = Vec::with_capacity(raw_vals.len());
                        let mut seen = std::collections::HashSet::new();
                        for v in raw_vals {
                            if seen.insert(v.clone()) {
                                deduped.push(v);
                            }
                        }
                        if deduped.len() < 2 {
                            anyhow::bail!(
                                "--output-schema field '{name}' with type='score' requires at least 2 distinct non-empty rubric levels in `values` (or `levels`)"
                            );
                        }
                        Some(json!({ "type": "score", "values": deduped }))
                    }
                    "bounded_int" | "bounded-int" | "int_range" => {
                        let bounds = f
                            .get("values")
                            .or_else(|| f.get("range"))
                            .and_then(|v| v.as_array())
                            .and_then(|arr| {
                                if arr.len() == 2 {
                                    Some((arr[0].as_i64()?, arr[1].as_i64()?))
                                } else {
                                    None
                                }
                            })
                            .or_else(|| Some((f.get("min")?.as_i64()?, f.get("max")?.as_i64()?)));
                        let Some((lo, hi)) = bounds else {
                            anyhow::bail!(
                                "--output-schema field '{name}' with type='bounded_int' requires integer bounds in `values: [min, max]` (or `range` / `min`+`max`)"
                            );
                        };
                        if lo >= hi {
                            anyhow::bail!(
                                "--output-schema field '{name}' with type='bounded_int' requires min < max (got [{lo}, {hi}])"
                            );
                        }
                        Some(json!({ "type": "bounded_int", "values": [lo, hi] }))
                    }
                    other => anyhow::bail!(
                        "--output-schema field '{name}' has unsupported type '{other}'. Expected boolean, number, text, enum, score, or bounded_int"
                    ),
                }
            } else {
                None
            };
            let mut obj = serde_json::Map::new();
            obj.insert("name".into(), json!(name));
            obj.insert(
                "depends_on".into(),
                f.get("depends_on").cloned().unwrap_or_else(|| json!([])),
            );
            obj.insert(
                "description".into(),
                f.get("description").cloned().unwrap_or(json!(null)),
            );
            if let Some(ft) = field_type {
                obj.insert("field_type".into(), ft);
            }
            if !write_targets.is_empty() {
                obj.insert("write_targets".into(), json!(write_targets));
            }
            fields.push(serde_json::Value::Object(obj));
        }
        if fields.is_empty() && !explicitly_empty {
            anyhow::bail!(
                "--output-schema parsed 0 fields from JSON. Expected a JSON array of field objects with `name` (not a key-value map), e.g. \
                 '[{{\"name\":\"status\",\"description\":\"...\"}},{{\"name\":\"risk_score\",\"description\":\"...\",\"write_targets\":[{{\"target\":{{\"kind\":\"device\",\"device_id\":\"<id>\"}},\"metric\":\"<metric>\"}}]}}]'"
            );
        }
        Ok((fields, explicit_publish))
    } else {
        let fields = trimmed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|name| json!({ "name": name, "depends_on": [], "description": null }))
            .collect();
        Ok((fields, None))
    }
}

/// Parse `--commands` JSON (V1 `{device_id, command_name}`, V2 `{name, destination}`,
/// or shorthand `"device:<id>:<cmd>"` / `"<id>:<cmd>"`, comma-separated or JSON array)
/// into V2 `ControlledAction` JSON entries.
#[allow(clippy::result_large_err)]
fn parse_commands_to_controlled_actions(
    raw: &str,
) -> std::result::Result<Vec<serde_json::Value>, CliResponse> {
    let trimmed_raw = raw.trim();
    let items: Vec<serde_json::Value> = if trimmed_raw.starts_with('[')
        || trimmed_raw.starts_with('{')
        || trimmed_raw.starts_with('"')
    {
        let parsed: serde_json::Value = crate::json_arg::parse_json_arg(trimmed_raw).map_err(|e| {
            CliResponse::error_with_suggestion(
                format!("Invalid JSON in --commands: {e}"),
                "INVALID_JSON",
                "Pass a JSON array or shorthand `device:<id>:<cmd>`, e.g. --commands '[{\"device_id\":\"d1\",\"command_name\":\"boost_cooling\"}]'",
            )
        })?;
        if let Some(arr) = parsed.as_array() {
            arr.clone()
        } else if parsed.is_object() || parsed.is_string() {
            vec![parsed]
        } else {
            return Ok(vec![]);
        }
    } else {
        // Bare shorthand: "device:fan_02:boost" or "d1:turn_on,d2:boost"
        trimmed_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .collect()
    };
    let mut actions = Vec::new();
    for item in items {
        if let Some(s) = item.as_str() {
            let trimmed = s.trim();
            let parsed_pair = if let Some(rest) = trimmed.strip_prefix("device:") {
                rest.split_once(':')
            } else {
                trimmed.split_once(':')
            };
            if let Some((dev, cmd)) = parsed_pair {
                let dev = dev.trim();
                let cmd = cmd.trim();
                if !dev.is_empty() && !cmd.is_empty() {
                    actions.push(json!({
                        "name": cmd,
                        "destination": format!("device:{dev}"),
                        "params": {},
                        "depends_on": [],
                        "idempotent": true,
                    }));
                }
            }
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let name = obj
            .get("name")
            .or_else(|| obj.get("command_name"))
            .or_else(|| obj.get("command"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let destination = if let Some(dest) = obj.get("destination").and_then(|v| v.as_str()) {
            dest.trim().to_string()
        } else if let Some(dev) = obj.get("device_id").and_then(|v| v.as_str()) {
            format!("device:{}", dev.trim())
        } else {
            String::new()
        };
        if name.is_empty() || destination.is_empty() {
            continue;
        }
        let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));
        let depends_on = obj
            .get("depends_on")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let idempotent = obj
            .get("idempotent")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        actions.push(json!({
            "name": name,
            "destination": destination,
            "params": params,
            "depends_on": depends_on,
            "idempotent": idempotent,
        }));
    }
    Ok(actions)
}

/// Normalize `channels` entries to strings (`{"type":"im"}` / `{"name":"IM"}` -> `"IM"`).
fn normalize_notify_channels(val: Option<&serde_json::Value>) -> serde_json::Value {
    let Some(arr) = val.and_then(|v| v.as_array()) else {
        return json!([]);
    };
    let out: Vec<serde_json::Value> = arr
        .iter()
        .filter_map(|item| {
            if let Some(s) = item.as_str() {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(json!(if t.eq_ignore_ascii_case("im") {
                        "IM"
                    } else {
                        t
                    }));
                }
            } else if let Some(obj) = item.as_object() {
                let raw = obj
                    .get("name")
                    .or_else(|| obj.get("id"))
                    .or_else(|| obj.get("type"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !raw.is_empty() {
                    return Some(json!(if raw.eq_ignore_ascii_case("im") {
                        "IM"
                    } else {
                        raw
                    }));
                }
            }
            None
        })
        .collect();
    json!(out)
}

/// Normalize `--notify` JSON onto the `NotifyPolicy` wire shape for `POST /agents`.
pub fn notify_to_policy(parsed: serde_json::Value) -> serde_json::Value {
    let normalized_channels = normalize_notify_channels(parsed.get("channels"));
    if parsed.get("on_complete").is_some()
        || parsed.get("on_alert").is_some()
        || parsed.get("on_failure").is_some()
    {
        let mut out = parsed.clone();
        if let Some(obj) = out.as_object_mut() {
            obj.insert("channels".to_string(), normalized_channels);
            obj.entry("on_complete".to_string()).or_insert(json!(false));
            obj.entry("on_alert".to_string()).or_insert(json!(false));
            obj.entry("on_failure".to_string()).or_insert(json!(false));
            obj.entry("alert_depends_on".to_string())
                .or_insert(json!([]));
            obj.entry("pending_confirmation".to_string())
                .or_insert(json!(false));
            obj.remove("on");
        }
        return out;
    }
    let channels = normalized_channels;
    let on = parsed
        .get("on")
        .and_then(|v| v.as_str())
        .unwrap_or("failure")
        .to_ascii_lowercase();
    match on.as_str() {
        "always" => json!({
            "channels": channels,
            "on_complete": true,
            "on_alert": false,
            "alert_depends_on": [],
            "on_failure": true,
            "pending_confirmation": false,
        }),
        "alert" | "on_alert" => json!({
            "channels": channels,
            "on_complete": false,
            "on_alert": true,
            "alert_depends_on": [],
            "on_failure": true,
            "pending_confirmation": false,
        }),
        "judgment" => {
            let has_channels = channels.as_array().is_some_and(|a| !a.is_empty());
            json!({
                "channels": channels,
                "on_complete": false,
                "on_alert": has_channels,
                "alert_depends_on": [],
                "on_failure": false,
                "pending_confirmation": !has_channels,
            })
        }
        _ => json!({
            "channels": channels,
            "on_complete": false,
            "on_alert": false,
            "alert_depends_on": [],
            "on_failure": true,
            "pending_confirmation": false,
        }),
    }
}

/// What to do after creating an agent, given how it is scheduled.
///
/// Split out from the receipt so it can be asserted. The receipt used to read
/// "created paused — it will NOT run until activated", which was never true:
/// `create_agent` sets `AgentStatus::Active`, and has since the field existed.
/// A model that believed it issued a redundant `control active` and carried a
/// wrong picture of the state into everything it told the user afterwards.
///
/// The line that actually closes the loop depends on the schedule. A `manual`
/// agent never runs on its own, so "here is how to start it" is the useful
/// sentence there — and for everything else it is "here is how to see it ran".
fn create_next_step(agent_id: &str, schedule_type: Option<&str>) -> String {
    match schedule_type.unwrap_or("event") {
        "manual" => {
            format!("It never runs on its own — start it with `neomind agent invoke {agent_id}`.")
        }
        "event" => format!(
            "It runs when its bound sources report; `neomind agent latest-execution {agent_id}` \
             shows the last run."
        ),
        _ => format!(
            "It runs on its schedule; `neomind agent latest-execution {agent_id}` shows the last \
             run, and `neomind agent invoke {agent_id}` runs it now."
        ),
    }
}

/// Update agent
#[allow(clippy::too_many_arguments)]
pub async fn update_agent(
    client: &ApiClient,
    id: &str,
    name: Option<&str>,
    description: Option<&str>,
    llm_backend: Option<&str>,
    system_prompt: Option<&str>,
    user_prompt: Option<&str>,
    schedule_type: Option<&str>,
    schedule_config: Option<&str>,
    event_filter: Option<&str>,
    timezone: Option<&str>,
    execution_mode: Option<&str>,
    output_schema: Option<&str>,
    memory_mode: Option<&str>,
    notify: Option<&str>,
    no_tools: bool,
    allowed_tools: Option<&str>,
    device_ids: Option<&str>,
    resources: Option<&str>,
    metrics: Option<&str>,
    commands: Option<&str>,
    max_chain_depth: Option<usize>,
    priority: Option<u8>,
    context_window_size: Option<usize>,
    tool_policy: Option<&str>,
    input: Option<&str>,
) -> Result<CliResponse> {
    // V1-only knobs — AgentSpecPatch has no home for these (create already
    // discards the same set). Keep the CLI flags for help/compat, do not put
    // them on the wire (deny_unknown_fields is off; they would vanish silently).
    let _ = (memory_mode, max_chain_depth, priority, context_window_size);

    let has_any_update_flag = name.is_some()
        || description.is_some()
        || llm_backend.is_some()
        || system_prompt.is_some()
        || user_prompt.is_some()
        || schedule_type.is_some()
        || schedule_config.is_some()
        || event_filter.is_some()
        || timezone.is_some()
        || execution_mode.is_some()
        || output_schema.is_some()
        || notify.is_some()
        || no_tools
        || allowed_tools.is_some()
        || device_ids.is_some()
        || resources.is_some()
        || metrics.is_some()
        || commands.is_some()
        || tool_policy.is_some()
        || input.is_some();
    if !has_any_update_flag {
        return Ok(CliResponse::error_with_suggestion(
            "No fields specified to update",
            "NO_UPDATE_FIELDS",
            "Pass at least one update flag (e.g. --prompt, --schedule-type/--every, --output-schema, --notify, or --name).",
        ));
    }

    let id = resolve_agent_id(client, id).await?;
    let mut body = json!({});
    if let Some(n) = name {
        body["name"] = json!(n);
    }
    if let Some(desc) = description {
        body["description"] = json!(desc);
    }
    if let Some(backend) = llm_backend {
        match resolve_llm_backend_id(client, backend).await {
            Ok(resolved) => body["llm_backend_id"] = json!(resolved),
            Err(err_resp) => return Ok(err_resp),
        }
    }
    if let Some(prompt) = system_prompt {
        body["system_prompt"] = json!(prompt);
    }
    if let Some(prompt) = user_prompt {
        body["user_prompt"] = json!(prompt);
    }
    if schedule_config.is_some() && schedule_type.is_none() {
        return Ok(CliResponse::error_with_suggestion(
            "--schedule-config requires --schedule-type (interval|cron|event|manual)",
            "MISSING_SCHEDULE_TYPE",
            "Pass both flags together, e.g. --schedule-type interval --schedule-config 300",
        ));
    }
    // Mirror schedule merge: when tool flags change without --notify, GET the
    // existing notify so judgment×no-tools / judgment×no-shell still conflict.
    let existing_notify_owned;
    let notify_for_tools = if (no_tools || allowed_tools.is_some()) && notify.is_none() {
        let existing = client.get(&format!("/agents/{}", id)).await?;
        let agent = existing.get("agent").unwrap_or(&existing);
        existing_notify_owned = agent.get("notify").cloned().map(|v| v.to_string());
        existing_notify_owned.as_deref()
    } else {
        notify
    };
    let tool_config = match resolve_tool_config_flags(no_tools, allowed_tools, notify_for_tools) {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };
    if let Some(tc) = tool_config {
        body["tool_config"] = tc;
    }
    // Schedule: rebuild when type is set; otherwise merge --event-filter /
    // --timezone into the existing schedule so partial updates do not wipe it.
    if let Some(st) = schedule_type {
        let mut schedule = json!({"schedule_type": st});
        match st {
            "interval" => {
                if let Some(config) = schedule_config {
                    match config.parse::<u64>() {
                        Ok(secs) => schedule["interval_seconds"] = json!(secs),
                        Err(_) => {
                            return Ok(CliResponse::error(
                                format!(
                                    "--schedule-config '{}' is not a plain number of SECONDS — pass e.g. --schedule-config 300",
                                    config
                                ),
                                "INVALID_SCHEDULE_CONFIG",
                            ));
                        }
                    }
                }
            }
            "cron" => {
                if let Some(config) = schedule_config {
                    schedule["cron_expression"] = json!(config);
                }
            }
            "event" => {
                if event_filter.is_none()
                    && let Some(config) = schedule_config.map(str::trim).filter(|s| !s.is_empty())
                {
                    let parsed = crate::json_arg::parse_json_arg(config).map_err(|e| {
                        anyhow::anyhow!(
                            "--schedule-config is not valid event filter JSON (for --schedule-type event, pass a JSON object via --event-filter): {}",
                            e
                        )
                    })?;
                    if !parsed.is_object() {
                        anyhow::bail!(
                            "--schedule-config for --schedule-type event must be a JSON object (e.g. '{{\"sources\":[{{\"type\":\"device\",\"id\":\"...\"}}]}}'); prefer --event-filter"
                        );
                    }
                    schedule["event_filter"] = parsed;
                }
            }
            _ => {}
        }
        if let Some(ef) = event_filter {
            schedule["event_filter"] = crate::json_arg::parse_json_arg(ef)
                .map_err(|e| anyhow::anyhow!("--event-filter is not valid JSON: {}", e))?;
        }
        if let Some(tz) = timezone {
            schedule["timezone"] = json!(tz);
        }
        body["schedule"] = schedule;
    } else if event_filter.is_some() || timezone.is_some() {
        let existing = client.get(&format!("/agents/{}", id)).await?;
        let agent = existing.get("agent").unwrap_or(&existing);
        // Reconstruct a v1-ish schedule object from TriggerSpec for partial merge.
        let mut schedule = match agent.get("trigger") {
            Some(t) if t.get("kind").and_then(|k| k.as_str()) == Some("interval") => json!({
                "schedule_type": "interval",
                "interval_seconds": t.get("every_secs").cloned().unwrap_or(json!(300)),
            }),
            Some(t) if t.get("kind").and_then(|k| k.as_str()) == Some("cron") => json!({
                "schedule_type": "cron",
                "cron_expression": t.get("expr").cloned().unwrap_or(json!("0 * * * *")),
                "timezone": t.get("timezone").cloned().unwrap_or(json!("UTC")),
            }),
            Some(t) if t.get("kind").and_then(|k| k.as_str()) == Some("manual") => json!({
                "schedule_type": "manual",
            }),
            Some(t) => json!({
                "schedule_type": "event",
                "event_filter": t.get("filter").cloned().unwrap_or(json!({})),
            }),
            None => json!({ "schedule_type": "event" }),
        };
        if let Some(ef) = event_filter {
            schedule["event_filter"] = crate::json_arg::parse_json_arg(ef)
                .map_err(|e| anyhow::anyhow!("--event-filter is not valid JSON: {}", e))?;
        }
        if let Some(tz) = timezone {
            schedule["timezone"] = json!(tz);
        }
        body["schedule"] = schedule;
    }
    if let Some(cmd_raw) = commands {
        match parse_commands_to_controlled_actions(cmd_raw) {
            Ok(actions) => body["controlled_actions"] = json!(actions),
            Err(resp) => return Ok(resp),
        }
    }
    if let Some(em) = execution_mode {
        body["execution_mode"] = json!(em);
    }
    let mut explicit_publish_from_schema: Option<bool> = None;
    if let Some(schema_json) = output_schema {
        let (fields, explicit_publish) = parse_output_schema_arg(schema_json)?;
        explicit_publish_from_schema = explicit_publish;
        // V2 AgentSpecPatch expects `output: { fields, publish }`.
        body["output"] = json!({
            "fields": fields,
            "publish": explicit_publish.unwrap_or(false),
        });
    }
    if let Some(notify_json) = notify {
        match parse_notify_arg(notify_json) {
            Ok(parsed) => body["notify"] = notify_to_policy(parsed),
            Err(resp) => return Ok(resp),
        }
    }
    if let Err(resp) = attach_v2_optional_fields(&mut body, tool_policy, input) {
        return Ok(resp);
    }
    if let Some(ids) = device_ids {
        let trimmed = ids.trim();
        let id_list: Vec<String> = if trimmed.starts_with('[') {
            serde_json::from_str::<Vec<String>>(trimmed).unwrap_or_else(|_| {
                trimmed
                    .trim_matches(|c| c == '[' || c == ']')
                    .split(',')
                    .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
        } else {
            trimmed
                .split(',')
                .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                .filter(|s| !s.is_empty())
                .collect()
        };
        body["device_ids"] = json!(id_list);
    }
    if let Some(res_str) = resources {
        // Malformed JSON must FAIL, not silently drop the binding — the agent
        // would be created without its resources while the caller believes it
        // succeeded (focused-validation bypass / free-mode degradation).
        let parsed: serde_json::Value = match crate::json_arg::parse_json_arg(res_str) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid JSON in --resources: {e}"),
                    "INVALID_JSON",
                    "Pass a JSON array, e.g. --resources '[{\"type\":\"device\",\"id\":\"device-001\"}]'",
                ));
            }
        };
        body["resources"] = parsed;
    }
    if let Some(metrics_str) = metrics {
        let trimmed = metrics_str.trim();
        let parsed: serde_json::Value = if trimmed.starts_with('[') || trimmed.starts_with('{') {
            match crate::json_arg::parse_json_arg(trimmed) {
                Ok(serde_json::Value::Array(arr)) => serde_json::Value::Array(arr),
                Ok(obj @ serde_json::Value::Object(_)) => serde_json::Value::Array(vec![obj]),
                Ok(_) => {
                    return Ok(CliResponse::error_with_suggestion(
                        "Invalid --metrics value: expected a JSON array, JSON object, or `device_id:metric` shorthand.",
                        "INVALID_JSON",
                        "Pass e.g. --metrics '[{\"device_id\":\"sensor-01\",\"metric_name\":\"temperature\"}]' or --metrics 'sensor-01:temperature'",
                    ));
                }
                Err(e) => {
                    return Ok(CliResponse::error_with_suggestion(
                        format!("Invalid JSON in --metrics: {e}"),
                        "INVALID_JSON",
                        "Pass a JSON array, e.g. --metrics '[{\"device_id\":\"sensor-01\",\"metric_name\":\"temperature\"}]' or shorthand --metrics 'sensor-01:temperature'",
                    ));
                }
            }
        } else {
            // Bare shorthand: "device_id:metric_name,device2:field2" (matches create_agent).
            let items: Vec<serde_json::Value> = trimmed
                .split(',')
                .filter_map(|part| {
                    let p = part.trim();
                    if p.is_empty() {
                        return None;
                    }
                    let clean = p.strip_prefix("device:").unwrap_or(p);
                    let (dev, field) = clean.split_once(':')?;
                    Some(json!({
                        "device_id": dev.trim(),
                        "metric_name": field.trim(),
                    }))
                })
                .collect();
            if items.is_empty() {
                return Ok(CliResponse::error_with_suggestion(
                    format!(
                        "Invalid --metrics shorthand '{trimmed}': expected `device_id:metric_name`"
                    ),
                    "INVALID_JSON",
                    "Pass e.g. --metrics 'sensor-01:temperature' or JSON array '[{\"device_id\":\"sensor-01\",\"metric_name\":\"temperature\"}]'",
                ));
            }
            serde_json::Value::Array(items)
        };
        body["metrics"] = parsed;
    }

    // Fetch existing agent when partial updates need to preserve existing fields
    // (e.g. --system-prompt without --user-prompt, cron without --timezone, or --output-schema / --execution-mode).
    let cron_missing_tz = body.get("schedule").is_some_and(|s| {
        s.get("schedule_type").and_then(|v| v.as_str()) == Some("cron")
            && s.get("timezone").is_none()
    });
    let event_missing_explicit_inputs = body.get("schedule").is_some_and(|s| {
        s.get("schedule_type").and_then(|v| v.as_str()) == Some("event")
            && s.get("event_filter").is_some()
    }) && body.get("input").is_none()
        && body.get("device_ids").is_none()
        && body.get("metrics").is_none()
        && body.get("resources").is_none();
    let needs_existing_for_merge = (body.get("system_prompt").is_some()
        && body.get("user_prompt").is_none())
        || cron_missing_tz
        || event_missing_explicit_inputs
        || (body.get("output").is_some() && body.get("execution_mode").is_none())
        || (body.get("execution_mode").is_some() && body.get("output").is_none())
        || (matches!(execution_mode, Some("structured" | "focused"))
            && body.get("tool_policy").is_none()
            && body.get("tool_config").is_none()
            && notify.is_none());
    let existing_agent_snapshot = if needs_existing_for_merge {
        client
            .get(&format!("/agents/{}", id))
            .await
            .ok()
            .map(|v| v.get("agent").cloned().unwrap_or(v))
    } else {
        None
    };

    // Compile remaining keys into an AgentSpecPatch for PUT /agents/:id.
    let mut patch = json!({});
    if let Some(v) = body.get("name") {
        patch["name"] = v.clone();
    }
    if let Some(v) = body.get("description") {
        patch["description"] = v.clone();
    }
    if let Some(v) = body.get("user_prompt") {
        patch["user_prompt"] = v.clone();
    }
    if let Some(sys) = body.get("system_prompt").and_then(|v| v.as_str())
        && !sys.trim().is_empty()
    {
        if let Some(up) = patch.get("user_prompt").and_then(|v| v.as_str()) {
            patch["user_prompt"] = json!(format!("{sys}\n\n{up}"));
        } else if let Some(prev_up) = existing_agent_snapshot
            .as_ref()
            .and_then(|a| a.get("user_prompt"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            patch["user_prompt"] = json!(format!("{sys}\n\n{prev_up}"));
        } else {
            patch["user_prompt"] = json!(sys);
        }
    }
    if let Some(v) = body.get("llm_backend_id") {
        patch["llm_backend_id"] = v.clone();
    }
    if let Some(v) = body.get("controlled_actions") {
        patch["controlled_actions"] = v.clone();
    }
    if let Some(v) = body.get("tool_policy") {
        patch["tool_policy"] = v.clone();
    }
    if let Some(v) = body.get("input") {
        patch["input"] = v.clone();
    }
    if let Some(v) = body.get("notify") {
        // Already NotifyPolicy-shaped (see notify_for_v2_draft above).
        patch["notify"] = v.clone();
    }
    // tool_config → tool_policy when explicit tool_policy absent
    if patch.get("tool_policy").is_none() {
        if let Some(tc) = body.get("tool_config") {
            if tc.get("enabled") == Some(&json!(false)) {
                patch["tool_policy"] = json!("disabled");
            } else if let Some(list) = tc.get("allowed_tools").and_then(|a| a.as_array()) {
                if !list.is_empty() {
                    patch["tool_policy"] = json!({
                        "scoped": { "allowed_tools": list, "allowed_commands": [] }
                    });
                } else if tc.get("enabled") == Some(&json!(true)) {
                    patch["tool_policy"] = json!("unrestricted");
                }
            }
        } else if matches!(execution_mode, Some("structured" | "focused")) {
            let existing_on_alert = notify.is_none()
                && existing_agent_snapshot
                    .as_ref()
                    .and_then(|a| a.get("notify"))
                    .and_then(|n| n.get("on_alert"))
                    .and_then(|v| v.as_bool())
                    == Some(true);
            if notify_on_is_judgment(notify) || existing_on_alert {
                patch["tool_policy"] =
                    json!({ "scoped": { "allowed_tools": ["shell"], "allowed_commands": [] } });
            } else {
                patch["tool_policy"] = json!("disabled");
            }
        } else if execution_mode == Some("free") {
            patch["tool_policy"] = json!("unrestricted");
        }
    }
    // Compile legacy resource binding flags into V2 InputContract when explicit
    // --input-requirements was not supplied.
    if patch.get("input").is_none()
        && (body.get("device_ids").is_some()
            || body.get("metrics").is_some()
            || body.get("resources").is_some())
    {
        let requirements = compile_requirements_from_json_lists(
            body.get("device_ids").and_then(|v| v.as_array()),
            body.get("metrics").and_then(|v| v.as_array()),
            body.get("resources").and_then(|v| v.as_array()),
        );
        patch["input"] = json!({ "requirements": requirements });
    }
    if let Some(sched) = body.get("schedule") {
        let st = sched
            .get("schedule_type")
            .and_then(|v| v.as_str())
            .unwrap_or("event");
        let trigger = match st {
            "interval" => json!({
                "kind": "interval",
                "every_secs": sched.get("interval_seconds").and_then(|v| v.as_u64()).unwrap_or(300)
            }),
            "cron" => {
                let preserved_tz = existing_agent_snapshot
                    .as_ref()
                    .and_then(|a| a.get("trigger"))
                    .and_then(|t| t.get("timezone"))
                    .and_then(|v| v.as_str());
                json!({
                    "kind": "cron",
                    "expr": sched.get("cron_expression").and_then(|v| v.as_str()).unwrap_or("0 * * * *"),
                    "timezone": sched
                        .get("timezone")
                        .and_then(|v| v.as_str())
                        .or(preserved_tz)
                        .unwrap_or("UTC"),
                })
            }
            "manual" => json!({ "kind": "manual" }),
            _ => json!({
                "kind": "event",
                "filter": sched.get("event_filter").cloned().unwrap_or(json!({}))
            }),
        };
        patch["trigger"] = trigger;
        if patch.get("input").is_none() && st == "event" {
            let existing_has_inputs = existing_agent_snapshot
                .as_ref()
                .and_then(|a| a.get("input"))
                .and_then(|i| i.get("requirements"))
                .and_then(|r| r.as_array())
                .is_some_and(|arr| !arr.is_empty());
            if !existing_has_inputs {
                let derived = derive_inputs_from_event_filter(&patch["trigger"]["filter"]);
                if !derived.is_empty() {
                    patch["input"] = json!({ "requirements": derived });
                }
            }
        }
    }
    if let Some(mut out_obj) = body.get("output").cloned() {
        let publish = explicit_publish_from_schema.unwrap_or_else(|| {
            if let Some(em) = body.get("execution_mode").and_then(|v| v.as_str()) {
                em == "structured"
            } else {
                existing_agent_snapshot
                    .as_ref()
                    .and_then(|a| a.get("output"))
                    .and_then(|o| o.get("publish"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            }
        });
        out_obj["publish"] = json!(publish);
        patch["output"] = out_obj;
    } else if let Some(em) = body.get("execution_mode").and_then(|v| v.as_str())
        && let Some(mut existing_out) = existing_agent_snapshot
            .as_ref()
            .and_then(|a| a.get("output"))
            .cloned()
    {
        existing_out["publish"] = json!(em == "structured");
        patch["output"] = existing_out;
    }

    if patch.as_object().is_some_and(|m| m.is_empty()) {
        return Ok(CliResponse::error_with_suggestion(
            "No fields specified to update",
            "NO_UPDATE_FIELDS",
            "Pass at least one update flag (e.g. --prompt, --schedule-type/--every, --output-schema, --notify, or --name).",
        ));
    }

    let data = client.put(&format!("/agents/{}", id), &patch).await?;
    Ok(CliResponse::success(
        data.clone(),
        message_with_warnings("Agent updated".to_string(), &data),
    ))
}

/// Delete agent
pub async fn delete_agent(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    client.delete(&format!("/agents/{}", id)).await?;
    Ok(CliResponse::success(json!({ "id": id }), "Agent deleted"))
}

/// Control agent status (active/paused)
pub async fn control_agent(client: &ApiClient, id: &str, status: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let body = json!({ "status": status });
    let data = client
        .post(&format!("/agents/{}/status", id), &body)
        .await?;
    Ok(CliResponse::success(data, "Agent status updated"))
}

/// Invoke agent with optional input.
///
/// The endpoint waits up to 60s; this call waits up to 70s so it always
/// receives the endpoint's structured answer — a finished run's conclusion,
/// or `status: "Executing"` for a run that continues in the background. A
/// client-side timeout must never read as "the execution failed".
///
/// When `dry_run` is true, posts to `/agents/{id}/invoke` with `dry_run: true`
/// (authorized trial; API routes to the dry-run / structured-test path). Formal
/// invoke remains the default when the flag is omitted.
pub async fn invoke_agent(
    client: &ApiClient,
    id: &str,
    input: Option<&str>,
) -> Result<CliResponse> {
    invoke_agent_with_options(client, id, input, false).await
}

pub async fn invoke_agent_with_options(
    client: &ApiClient,
    id: &str,
    input: Option<&str>,
    dry_run: bool,
) -> Result<CliResponse> {
    invoke_agent_with_payload(client, id, input, None, dry_run).await
}

/// `POST /agents/{id}/invoke` answers HTTP 409 only when the run was NOT accepted
/// (`AgentError::Busy`, raised before any side effect) — the one case in which
/// re-sending the same invoke is safe. Any other error may come from a run that
/// already started, so a loose substring such as "busy" (an LLM backend error can
/// contain it) must not trigger a retry: that re-executed tool side effects.
fn is_invoke_not_accepted(msg: &str) -> bool {
    // `ApiClient::post_timeout` formats non-2xx as `API error (<status>): <message>`.
    msg.starts_with("API error (409")
}

pub async fn invoke_agent_with_payload(
    client: &ApiClient,
    id: &str,
    input: Option<&str>,
    data_json: Option<&str>,
    dry_run: bool,
) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let mut body = match input {
        Some(text) => json!({ "input": text }),
        None => json!({}),
    };
    if let Some(raw_data) = data_json {
        let parsed = match crate::json_arg::parse_json_arg(raw_data) {
            Ok(v) => v,
            Err(e) => {
                return Ok(CliResponse::error_with_suggestion(
                    format!("Invalid JSON in --data: {e}"),
                    "INVALID_JSON",
                    "Pass a valid JSON object/value, e.g. --data '{\"zone\":\"A\"}'",
                ));
            }
        };
        body["data"] = parsed;
    }
    if dry_run {
        body["dry_run"] = json!(true);
    }
    let invoke_path = format!("/agents/{}/invoke", id);
    let mut attempts = 0usize;
    let data = loop {
        match client.post_timeout(&invoke_path, &body, 70).await {
            Ok(d) => break d,
            Err(e) => {
                if is_invoke_not_accepted(&e.to_string()) && attempts < 12 {
                    attempts += 1;
                    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                    continue;
                }
                return Err(e);
            }
        }
    };
    let message = if dry_run {
        dry_run_outcome_message(&data, &id)
    } else {
        invoke_outcome_message(&data, &id)
    };
    Ok(CliResponse::success(data, &message))
}

/// Normalize common LLM shorthand fields in an AgentSpecDraft JSON object
/// before sending to `POST /agents/plan-preview`.
pub fn normalize_agent_draft(mut draft: serde_json::Value) -> serde_json::Value {
    let Some(obj) = draft.as_object_mut() else {
        return draft;
    };
    // Alias: "prompt" -> "user_prompt", falling back to description when present
    if !obj.contains_key("user_prompt") {
        if let Some(p) = obj.remove("prompt") {
            obj.insert("user_prompt".into(), p);
        } else if let Some(desc) = obj
            .get("description")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            obj.insert("user_prompt".into(), json!(desc.trim()));
        }
    }
    // Lift shorthand "schedule_type" into "trigger" when "trigger" is absent
    if !obj.contains_key("trigger")
        && let Some(st) = obj.remove("schedule_type")
    {
        obj.insert("trigger".into(), st);
    }
    // Normalize string trigger shorthand (e.g. "manual", "event", "interval", or descriptive text)
    if let Some(t_str) = obj
        .get("trigger")
        .and_then(|v| v.as_str())
        .map(str::to_string)
    {
        let lower = t_str.trim().to_ascii_lowercase();
        let normalized_trigger = if lower == "manual" {
            json!({ "kind": "manual" })
        } else if lower == "interval" {
            json!({ "kind": "interval", "every_secs": 300 })
        } else if lower.starts_with("cron:") {
            let expr = t_str.trim()[5..].trim();
            json!({ "kind": "cron", "expr": expr, "timezone": "UTC" })
        } else if lower == "event"
            || lower.contains("event")
            || lower.contains("report")
            || lower.contains("data")
            || t_str.contains("上报")
            || t_str.contains("触发")
        {
            json!({ "kind": "event", "filter": {} })
        } else {
            json!({ "kind": "manual" })
        };
        obj.insert("trigger".into(), normalized_trigger);
    } else if !obj.contains_key("trigger") {
        obj.insert("trigger".into(), json!({ "kind": "manual" }));
    }
    // Default missing input contract (lifting shorthand "binding": "<device_id>" if present)
    if !obj.contains_key("input") {
        let mut reqs = Vec::new();
        if let Some(binding_dev) = obj
            .remove("binding")
            .and_then(|v| v.as_str().map(str::to_string))
            && !binding_dev.trim().is_empty()
        {
            reqs.push(json!({
                "key": "device",
                "source": { "kind": "whole_device", "device_id": binding_dev.trim() },
                "timeout_secs": 10,
                "result_type": "structured_json",
                "freshness": { "kind": "any" },
                "on_missing": "skip"
            }));
        }
        obj.insert("input".into(), json!({ "requirements": reqs }));
    }
    // Default missing tool_policy
    if !obj.contains_key("tool_policy") {
        obj.insert("tool_policy".into(), json!("disabled"));
    }
    draft
}

/// Static EffectivePlan preview from an AgentSpecDraft (zero external reads).
///
/// POST `/agents/plan-preview` with `{ "draft": ... }`. Does not create an agent.
pub async fn plan_preview_agent(client: &ApiClient, draft_json: &str) -> Result<CliResponse> {
    let raw_draft = crate::json_arg::parse_json_arg(draft_json).map_err(|e| {
        anyhow::anyhow!(
            "--draft is not valid JSON: {e} — expected an AgentSpecDraft object \
             (name, user_prompt, trigger, input, tool_policy, notify, …)."
        )
    })?;
    let draft = normalize_agent_draft(raw_draft);
    let body = json!({ "draft": draft });
    let data = client.post("/agents/plan-preview", &body).await?;
    Ok(CliResponse::success(
        data.clone(),
        message_with_warnings(
            "Agent plan preview (static; zero external reads)".into(),
            &data,
        ),
    ))
}

#[cfg(test)]
mod draft_normalize_tests {
    use super::{dry_run_outcome_message, message_with_warnings, normalize_agent_draft};
    use serde_json::json;

    #[test]
    fn normalize_agent_draft_handles_prompt_binding_and_string_trigger() {
        let out = normalize_agent_draft(json!({
            "name": "battery-watcher",
            "prompt": "Check battery and summarize",
            "binding": "sensor-001",
            "trigger": "sensor-001 reports new data"
        }));
        assert_eq!(out["user_prompt"], "Check battery and summarize");
        assert_eq!(out["trigger"]["kind"], "event");
        assert_eq!(out["tool_policy"], "disabled");
        assert_eq!(
            out["input"]["requirements"][0]["source"]["device_id"],
            "sensor-001"
        );
    }

    #[test]
    fn normalize_agent_draft_handles_schedule_type_and_missing_prompt() {
        let out = normalize_agent_draft(json!({
            "name": "d08-agent-11",
            "schedule_type": "manual"
        }));
        assert_eq!(out["name"], "d08-agent-11");
        assert!(out.get("user_prompt").is_none());
        assert_eq!(out["trigger"]["kind"], "manual");
        assert_eq!(out["tool_policy"], "disabled");
        assert_eq!(out["input"]["requirements"], json!([]));

        let with_desc = normalize_agent_draft(json!({
            "name": "d08-agent-12",
            "description": "Check offline devices",
            "schedule_type": "manual"
        }));
        assert_eq!(with_desc["user_prompt"], "Check offline devices");
    }

    #[test]
    fn message_with_warnings_merges_and_deduplicates() {
        let data = json!({
            "warnings": ["w1", "shared"],
            "effective_plan": {
                "trigger_summary": "Manual",
                "warnings": ["shared", "w2"]
            }
        });
        let msg = message_with_warnings("OK".into(), &data);
        assert!(msg.contains("Warnings: w1; shared; w2"), "{msg}");
        assert!(msg.contains("effective_plan: Manual"), "{msg}");
    }

    #[test]
    fn dry_run_outcome_message_surfaces_inputs_notify_and_conclusion() {
        let data = json!({
            "dry_run": true,
            "execution": {
                "status": "completed",
                "alert_verdict": "criteria_not_met",
                "tool_calls": [{"name": "shell", "success": true}],
                "conclusion": "All sensors nominal."
            },
            "input_summary": {
                "metrics_collected": 3,
                "missing_keys": ["cam"]
            },
            "notify_preview": {
                "would_notify": false,
                "reason": "Gated: alert criteria not met"
            },
            "warnings": ["IM has no bound chats"]
        });
        let msg = dry_run_outcome_message(&data, "ag-1");
        assert!(msg.contains("status=completed"), "{msg}");
        assert!(msg.contains("inputs=3 (missing=1)"), "{msg}");
        assert!(msg.contains("tool_calls=1"), "{msg}");
        assert!(msg.contains("alert=criteria_not_met"), "{msg}");
        assert!(msg.contains("Gated: alert criteria not met"), "{msg}");
        assert!(msg.contains("All sensors nominal."), "{msg}");
        assert!(msg.contains("Warnings: IM has no bound chats"), "{msg}");
    }
}

/// Authorized dry-run / structured test for a saved agent.
///
/// POST `/agents/{id}/test` — existing structured L0 path. Prefer
/// `agent invoke --dry-run` for the clean-slate dry-run envelope once cut over.
pub async fn test_agent(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let data = client
        .post_timeout(&format!("/agents/{}/test", id), &json!({}), 70)
        .await?;
    let msg = dry_run_outcome_message(&data, &id);
    Ok(CliResponse::success(data, msg))
}

/// Render the invoke outcome for the caller. "Still executing" is a
/// lifecycle fact, NOT a business failure — the message says the run
/// continues and names the poll command instead of reading as an error.
pub fn invoke_outcome_message(data: &serde_json::Value, agent_id: &str) -> String {
    if data.get("still_executing").and_then(|v| v.as_bool()) == Some(true) {
        return format!(
            "Agent run started and still executing in the background — it will finish and record \
             its result. Poll with: neomind agent latest-execution {agent_id}"
        );
    }
    // Prefer structured JSON (legacy Structured parity), then conclusion text.
    if let Some(sr) = data
        .pointer("/execution/structured_result")
        .or_else(|| data.get("structured_result"))
        && !sr.is_null()
    {
        return format!("Agent invoked — structured_result={sr}");
    }
    if let Some(c) = data
        .pointer("/execution/conclusion")
        .or_else(|| data.get("conclusion"))
        .and_then(|v| v.as_str())
    {
        let preview: String = c.chars().take(160).collect();
        return format!("Agent invoked — conclusion={preview}");
    }
    "Agent invoked".to_string()
}

/// Get agent memory
pub async fn get_agent_memory(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let data = client.get(&format!("/agents/{}/memory", id)).await?;
    Ok(CliResponse::success(data, "Agent memory retrieved"))
}

/// Clear agent memory
pub async fn clear_agent_memory(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    client.delete(&format!("/agents/{}/memory", id)).await?;
    Ok(CliResponse::success(json!({}), "Agent memory cleared"))
}

/// Get agent execution history
pub async fn get_agent_executions(
    client: &ApiClient,
    id: &str,
    limit: Option<usize>,
    offset: Option<usize>,
) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let mut path = format!("/agents/{}/executions", id);
    let mut params = Vec::new();
    if let Some(l) = limit {
        params.push(format!("limit={}", l));
    }
    if let Some(o) = offset {
        params.push(format!("offset={}", o));
    }
    if !params.is_empty() {
        path.push('?');
        path.push_str(&params.join("&"));
    }

    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Agent executions retrieved"))
}

/// Get latest agent execution
pub async fn get_latest_execution(client: &ApiClient, id: &str) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    if let Ok(data) = client.get(&format!("/agents/{id}/latest-execution")).await {
        return Ok(CliResponse::success(data, "Latest execution retrieved"));
    }
    let path = format!("/agents/{}/executions?limit=1", id);
    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Latest execution retrieved"))
}

/// Get agent conversation (user messages)
pub async fn get_conversation(
    client: &ApiClient,
    id: &str,
    limit: Option<usize>,
) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let mut path = format!("/agents/{}/messages", id);
    if let Some(l) = limit {
        path.push_str(&format!("?limit={}", l));
    }
    let data = client.get(&path).await?;
    Ok(CliResponse::success(data, "Agent conversation retrieved"))
}

/// The body `POST /agents/{id}/messages` expects.
///
/// The key is `message_type`, not `type`: `AddUserMessageRequest` declares the
/// former, and the API has no `deny_unknown_fields` — so a wrong key is
/// accepted and silently dropped, and the tag never reaches storage. It was
/// `type` until this was noticed; the assertion below is the only thing that
/// catches that class of mistake, since nothing else reads the body.
fn user_message_body(message: &str, message_type: Option<&str>) -> serde_json::Value {
    let mut body = json!({ "content": message });
    if let Some(mt) = message_type {
        body["message_type"] = json!(mt);
    }
    body
}

/// Send message to agent
pub async fn send_message(
    client: &ApiClient,
    id: &str,
    message: &str,
    message_type: Option<&str>,
) -> Result<CliResponse> {
    let id = resolve_agent_id(client, id).await?;
    let body = user_message_body(message, message_type);
    let data = client
        .post(&format!("/agents/{}/messages", id), &body)
        .await?;
    Ok(CliResponse::success(data, "Message sent"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invoke_retry_only_on_real_409() {
        let conflict = format!(
            "API error ({}): agent is busy",
            reqwest::StatusCode::CONFLICT
        );
        assert!(is_invoke_not_accepted(&conflict));

        // A run that WAS accepted and then failed with "busy" in its error text must
        // not be retried — its tool side effects already happened.
        assert!(!is_invoke_not_accepted(
            "API error (500 Internal Server Error): LLM error: LLM backend 'x' busy: permit wait timed out"
        ));
        assert!(!is_invoke_not_accepted(
            "API error (400 Bad Request): agent is busy-ish"
        ));
        assert!(!is_invoke_not_accepted(
            "http_timeout: POST /agents/a/invoke"
        ));
    }

    /// The field name is the whole point — a wrong one is dropped in silence,
    /// because `AddUserMessageRequest` has no `deny_unknown_fields` to catch it.
    #[test]
    fn the_message_body_uses_the_key_the_api_declares() {
        let body = user_message_body("hello", Some("note"));
        assert_eq!(body["content"], json!("hello"));
        assert_eq!(
            body["message_type"],
            json!("note"),
            "must match AddUserMessageRequest::message_type"
        );
        assert!(
            body.get("type").is_none(),
            "the old key would be silently discarded by the API"
        );
    }

    #[test]
    fn the_type_key_is_omitted_when_there_is_none() {
        let body = user_message_body("hello", None);
        assert_eq!(body, json!({ "content": "hello" }));
    }

    /// The receipt must match what the API actually does: `create_agent` sets
    /// `AgentStatus::Active`. It used to tell the model the agent was created
    /// paused — which sent it into a redundant `control active` and left it
    /// holding a wrong picture of the state for everything it said afterwards.
    #[test]
    fn the_next_step_never_claims_the_agent_was_created_paused() {
        for schedule in [
            None,
            Some("interval"),
            Some("cron"),
            Some("event"),
            Some("manual"),
        ] {
            let step = super::create_next_step("agent-1", schedule);
            assert!(
                !step.to_lowercase().contains("paused"),
                "the receipt for {schedule:?} still talks about paused: {step}"
            );
        }
    }

    /// A manual agent never runs on its own, so the useful sentence is how to
    /// start it — not how to look at a run that will not happen.
    #[test]
    fn manual_agents_are_told_to_be_started_by_hand() {
        let step = super::create_next_step("agent-7", Some("manual"));
        assert!(step.contains("never runs on its own"), "{step}");
        assert!(step.contains("agent invoke agent-7"), "{step}");
    }

    /// Everything else runs on its own; point at the evidence.
    #[test]
    fn scheduled_agents_are_pointed_at_their_last_run() {
        for schedule in [Some("interval"), Some("cron"), Some("event"), None] {
            let step = super::create_next_step("agent-7", schedule);
            assert!(
                step.contains("agent latest-execution agent-7"),
                "{schedule:?}: {step}"
            );
        }
    }

    #[test]
    fn no_tools_writes_disabled_tool_config() {
        let tc = resolve_tool_config_flags(true, None, None)
            .expect("ok")
            .expect("some");
        assert_eq!(tc["enabled"], json!(false));
        assert_eq!(tc["allowed_tools"], json!([]));
    }

    #[test]
    fn allowed_tools_shell_and_all_reset() {
        let shell = resolve_tool_config_flags(false, Some("shell"), None)
            .expect("ok")
            .expect("some");
        assert_eq!(shell["enabled"], json!(true));
        assert_eq!(shell["allowed_tools"], json!(["shell"]));

        let all = resolve_tool_config_flags(false, Some("all"), None)
            .expect("ok")
            .expect("some");
        assert_eq!(all["enabled"], json!(true));
        assert_eq!(all["allowed_tools"], json!([]));
    }

    #[test]
    fn no_tools_conflicts_with_allowed_and_judgment() {
        let err = resolve_tool_config_flags(true, Some("shell"), None).expect_err("conflict");
        assert_eq!(
            err.code.as_deref(),
            Some("NO_TOOLS_CONFLICTS_WITH_ALLOWED_TOOLS")
        );

        let err =
            resolve_tool_config_flags(true, None, Some(r#"{"channels":["IM"],"on":"judgment"}"#))
                .expect_err("judgment conflict");
        assert_eq!(
            err.code.as_deref(),
            Some("NO_TOOLS_CONFLICTS_WITH_JUDGMENT_NOTIFY")
        );

        let err = resolve_tool_config_flags(
            false,
            Some("memory"),
            Some(r#"{"channels":["IM"],"on":"judgment"}"#),
        )
        .expect_err("allowlist without shell");
        assert_eq!(
            err.code.as_deref(),
            Some("ALLOWED_TOOLS_OMITS_SHELL_FOR_JUDGMENT")
        );
    }

    #[test]
    fn warnings_append_into_cli_message() {
        let data = json!({"warnings": ["a", "b"]});
        let msg = message_with_warnings("Agent updated".into(), &data);
        assert!(msg.contains("Warnings: a; b"), "{msg}");
    }

    #[test]
    fn notify_accepts_v1_on_and_v2_three_way() {
        let v1 = parse_notify_arg(r#"{"channels":["IM"],"on":"always"}"#).expect("v1");
        assert_eq!(v1["on"], json!("always"));

        let v2 = parse_notify_arg(
            r#"{"channels":["test-channel"],"on_complete":true,"on_alert":false,"on_failure":true}"#,
        )
        .expect("v2");
        assert_eq!(v2["on_complete"], json!(true));
        assert_eq!(v2["on_alert"], json!(false));
        assert_eq!(v2["on_failure"], json!(true));

        let mixed = parse_notify_arg(r#"{"channels":["IM"],"on":"failure","on_complete":true}"#)
            .expect_err("mixed");
        assert_eq!(mixed.code.as_deref(), Some("NOTIFY_SHAPE_MIXED"));

        let projected = notify_for_v1_body(v2.clone());
        assert_eq!(projected["on"], json!("always"));
        assert_eq!(projected["channels"], json!(["test-channel"]));

        let policy = notify_to_policy(v1);
        assert_eq!(policy["on_complete"], json!(true));
        assert_eq!(policy["on_failure"], json!(true));
        assert!(policy.get("on").is_none());
        let from_policy = notify_to_policy(v2);
        assert_eq!(from_policy["on_complete"], json!(true));
        assert!(from_policy.get("on").is_none());

        let v1_alert =
            parse_notify_arg(r#"{"channels":["ops-webhook"],"on":"alert"}"#).expect("v1 alert");
        let alert_policy = notify_to_policy(v1_alert);
        assert_eq!(alert_policy["on_alert"], json!(true));
        assert_eq!(alert_policy["on_complete"], json!(false));
        assert_eq!(alert_policy["on_failure"], json!(true));
        assert_eq!(alert_policy["channels"], json!(["ops-webhook"]));
    }

    #[test]
    fn output_schema_rejects_object_map_without_named_fields() {
        let err = parse_output_schema_arg(
            r#"{"status":{"type":"string"},"risk_score":{"type":"number"},"write_targets":[{"target":{"kind":"device","device_id":"coldroom-01"},"metric":"ai_risk_score"}]}"#,
        )
        .expect_err("object map without name entries must error instead of silently dropping fields");
        assert!(err.to_string().contains("parsed 0 fields"), "{err}");

        let (fields, _) = parse_output_schema_arg(
            r#"[{"name":"status","description":"状态"},{"name":"risk_score","write_targets":[{"target":{"kind":"device","device_id":"coldroom-01"},"metric":"ai_risk_score"}]}]"#,
        )
        .expect("array schema with write_targets");
        assert_eq!(fields.len(), 2);
        assert!(fields[1]["write_targets"].is_array());
    }

    #[test]
    fn output_schema_supports_score_and_bounded_int_shorthand() {
        let (fields, _) = parse_output_schema_arg(
            r#"[
                {"name":"risk","type":"score","levels":["1: safe","2: minor","3: severe"]},
                {"name":"workers","type":"bounded_int","range":[0,20]},
                {"name":"vehicles","type":"bounded_int","min":0,"max":10}
            ]"#,
        )
        .expect("score and bounded_int shorthands must parse");
        assert_eq!(fields.len(), 3);
        assert_eq!(
            fields[0]["field_type"],
            json!({"type":"score","values":["1: safe","2: minor","3: severe"]})
        );
        assert_eq!(
            fields[1]["field_type"],
            json!({"type":"bounded_int","values":[0,20]})
        );
        assert_eq!(
            fields[2]["field_type"],
            json!({"type":"bounded_int","values":[0,10]})
        );

        let err_score =
            parse_output_schema_arg(r#"[{"name":"risk","type":"score","values":["only_one"]}]"#)
                .expect_err("score with <2 levels must error");
        assert!(err_score.to_string().contains("at least 2"), "{err_score}");

        let err_bounds =
            parse_output_schema_arg(r#"[{"name":"workers","type":"bounded_int","values":[10,5]}]"#)
                .expect_err("bounded_int with min >= max must error");
        assert!(err_bounds.to_string().contains("min < max"), "{err_bounds}");
    }

    #[test]
    fn tool_policy_and_input_attach_without_dropping_v1_keys() {
        let mut body = json!({
            "name": "x",
            "user_prompt": "y",
            "execution_mode": "focused",
            "schedule": {"schedule_type": "manual"},
            "tool_config": {"enabled": false, "allowed_tools": []},
        });
        attach_v2_optional_fields(
            &mut body,
            Some("disabled"),
            Some(r#"{"requirements":[{"key":"weather_now","source":{"kind":"extension_instance","id":"weather_cn"},"timeout_secs":10,"result_type":"structured_json","freshness":{"kind":"any"},"on_missing":"report_stale"}]}"#),
        )
        .expect("attach");
        assert_eq!(body["tool_policy"], json!("disabled"));
        assert!(body["input"]["requirements"].as_array().unwrap().len() == 1);
        // v1 path untouched
        assert_eq!(body["execution_mode"], json!("focused"));
        assert_eq!(body["tool_config"]["enabled"], json!(false));
    }

    #[test]
    fn effective_plan_surfaces_in_cli_message() {
        let data = json!({
            "effective_plan": {
                "trigger_summary": "cron 0 9 * * * Asia/Shanghai",
                "warnings": ["pending_confirmation:channel"]
            }
        });
        let msg = message_with_warnings("Agent created".into(), &data);
        assert!(
            msg.contains("effective_plan: cron 0 9 * * * Asia/Shanghai"),
            "{msg}"
        );
        assert!(
            msg.contains("Warnings: pending_confirmation:channel"),
            "{msg}"
        );
    }

    #[test]
    fn cli_ergonomics_commands_and_notify_shorthand() {
        let actions = parse_commands_to_controlled_actions(
            r#"[{"device_id":"cooler_01","command_name":"turn_on"},"device:fan_02:boost"]"#,
        )
        .expect("parse commands");
        assert_eq!(actions.len(), 2);
        assert_eq!(actions[0]["name"], json!("turn_on"));
        assert_eq!(actions[0]["destination"], json!("device:cooler_01"));
        assert_eq!(actions[1]["name"], json!("boost"));
        assert_eq!(actions[1]["destination"], json!("device:fan_02"));

        let alert_shorthand = parse_notify_arg("on_alert=true").expect("alert shorthand");
        let alert_policy = notify_to_policy(alert_shorthand);
        assert_eq!(alert_policy["on_alert"], json!(true));
        assert_eq!(alert_policy["channels"], json!(["IM"]));

        let obj_channels = notify_to_policy(json!({
            "channels": [{"type": "im"}],
            "on_complete": true
        }));
        assert_eq!(obj_channels["channels"], json!(["IM"]));
        assert_eq!(obj_channels["on_complete"], json!(true));
    }
}

#[cfg(test)]
mod invoke_outcome_tests {
    use super::invoke_outcome_message;
    use serde_json::json;

    #[test]
    fn executing_renders_as_lifecycle_not_failure() {
        let msg = invoke_outcome_message(
            &json!({"status": "Executing", "still_executing": true}),
            "agent-7",
        );
        assert!(msg.contains("still executing"), "{msg}");
        assert!(
            msg.contains("neomind agent latest-execution agent-7"),
            "{msg}"
        );
        // Not phrased as an error the model would retry or apologize for.
        assert!(!msg.to_lowercase().contains("failed"));
        assert!(!msg.to_lowercase().contains("error"));
    }

    #[test]
    fn finished_renders_neutral_message() {
        let msg = invoke_outcome_message(
            &json!({"status": "Completed", "still_executing": false}),
            "agent-7",
        );
        assert_eq!(msg, "Agent invoked");
    }

    #[test]
    fn finished_with_structured_result_surfaces_json() {
        let msg = invoke_outcome_message(
            &json!({
                "execution": {
                    "structured_result": {"temp": 21.5},
                    "conclusion": "ignored when structured present"
                },
                "still_executing": false
            }),
            "agent-7",
        );
        assert!(msg.contains("structured_result"), "{msg}");
        assert!(msg.contains("21.5"), "{msg}");
    }

    #[test]
    fn shorthand_metrics_pair_with_single_device_id() {
        let single_device_id = Some("greenhouse-01");
        let parsed: Vec<(&str, &str)> = "temperature,humidity"
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|item| {
                match item
                    .split_once(':')
                    .or_else(|| item.split_once('/'))
                    .or_else(|| item.split_once('.'))
                {
                    Some((d, f)) => (d, f),
                    None => match single_device_id {
                        Some(dev) if item != dev => (dev, item),
                        _ => (item, "*"),
                    },
                }
            })
            .collect();
        assert_eq!(
            parsed,
            vec![
                ("greenhouse-01", "temperature"),
                ("greenhouse-01", "humidity")
            ]
        );
    }

    #[tokio::test]
    async fn update_agent_rejects_empty_no_flag_patch_without_http_call() {
        let client = crate::ApiClient::with_base_url("http://127.0.0.1:9/api");
        let resp = super::update_agent(
            &client, "agt_123", None, None, None, None, None, None, None, None, None, None, None,
            None, None, false, None, None, None, None, None, None, None, None, None, None,
        )
        .await
        .expect("0-flag update must return structured CliResponse error");
        assert!(!resp.success);
        assert_eq!(resp.code.as_deref(), Some("NO_UPDATE_FIELDS"));
    }

    #[test]
    fn multi_device_metrics_disambiguate_duplicate_display_names() {
        let raw = r#"[
            {"device_id":"coldroom-01","metric_name":"temp_cal","display_name":"Calibrated Temp"},
            {"device_id":"coldroom-02","metric_name":"temp_cal","display_name":"Calibrated Temp"},
            {"device_id":"coldroom-01","metric_name":"humidity_pct","display_name":"Humidity"}
        ]"#;
        let reqs =
            super::compile_input_requirements(Some("coldroom-01,coldroom-02"), Some(raw), None)
                .expect("compile ok");
        let keys: Vec<&str> = reqs
            .iter()
            .filter_map(|r| r.get("key").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                "coldroom-01",
                "coldroom-02",
                "coldroom-01:temp_cal",
                "coldroom-02:temp_cal",
                "Humidity",
            ]
        );
    }

    #[test]
    fn merge_metrics_args_combines_json_and_shorthand() {
        let entries = vec![
            r#"[{"device_id":"coldroom-01","metric_name":"temp_cal"}]"#.to_string(),
            "coldroom-02:temp_cal".to_string(),
        ];
        let merged = super::merge_metrics_args(&entries).expect("merged");
        let parsed: serde_json::Value = serde_json::from_str(&merged).expect("valid json");
        assert_eq!(parsed.as_array().unwrap().len(), 2);
        assert_eq!(parsed[0]["device_id"], "coldroom-01");
        assert_eq!(parsed[1]["device_id"], "coldroom-02");
        assert_eq!(parsed[1]["metric_name"], "temp_cal");
    }

    #[tokio::test]
    async fn focused_requires_resources_mentions_free_mode() {
        let client = crate::ApiClient::with_base_url("http://127.0.0.1:9/api");
        let resp = super::create_agent(
            &client,
            "DailyLogMonitor",
            "Check logs",
            None,
            Some("cron"),
            Some("0 8 * * *"),
            None,
            Some("UTC"),
            None,
            None,
            None,
            None,
            None,
            None,
            false,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .expect("returns structured error");
        assert!(!resp.success);
        assert_eq!(resp.code.as_deref(), Some("FOCUSED_REQUIRES_RESOURCES"));
        assert!(
            resp.error
                .as_deref()
                .unwrap_or("")
                .contains("--execution-mode free"),
            "{:?}",
            resp.error
        );
    }

    #[test]
    fn update_agent_requirements_disambiguate_duplicate_display_names() {
        let metrics = serde_json::json!([
            {"device_id":"coldroom-01","metric_name":"humidity_pct","display_name":"Humidity"},
            {"device_id":"coldroom-02","metric_name":"humidity_pct","display_name":"Humidity"},
            {"device_id":"chiller-01","metric_name":"coolant_temp_c","display_name":"Coolant"}
        ]);
        let reqs = super::compile_requirements_from_json_lists(None, metrics.as_array(), None);
        let keys: Vec<&str> = reqs
            .iter()
            .filter_map(|r| r.get("key").and_then(|v| v.as_str()))
            .collect();
        assert_eq!(
            keys,
            vec![
                "coldroom-01:humidity_pct",
                "coldroom-02:humidity_pct",
                "Coolant"
            ]
        );
    }

    #[test]
    fn derive_inputs_from_event_filter_binds_concrete_sources_and_skips_wildcards() {
        let reqs = super::derive_inputs_from_event_filter(&serde_json::json!({
            "sources": [
                {"type": "device", "id": "9999"},
                {"type": "device", "id": "9999"},
                {"type": "device", "id": "sensor-1", "field": "temperature"},
                {"type": "device", "id": "all"},
                {"type": "extension", "id": "weather", "field": "current"}
            ]
        }));
        assert_eq!(reqs.len(), 3);
        assert_eq!(
            reqs[0]["source"],
            serde_json::json!({"kind": "whole_device", "device_id": "9999"})
        );
        assert_eq!(
            reqs[1]["source"],
            serde_json::json!({"kind": "device_metric", "device_id": "sensor-1", "field": "temperature"})
        );
        assert_eq!(
            reqs[2]["source"],
            serde_json::json!({"kind": "extension_instance", "id": "weather"})
        );
        assert_eq!(reqs[2]["operation"], serde_json::json!("current"));

        let flat = super::derive_inputs_from_event_filter(&serde_json::json!({
            "device_id": "cam-02"
        }));
        assert_eq!(flat.len(), 1);
        assert_eq!(
            flat[0]["source"],
            serde_json::json!({"kind": "whole_device", "device_id": "cam-02"})
        );
    }
}

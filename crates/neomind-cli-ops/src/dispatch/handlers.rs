//! Data-command handlers for in-process dispatch.
//!
//! Each handler returns `(CliResponse, OutputFormat)` instead of printing
//! directly, so the same logic serves both the real binary (which prints via
//! `format_output`) and the in-process dispatcher (which returns the data to
//! the agent without touching stdout).

use super::DispatchContext;
use crate::types::{CliResponse, OutputFormat};
use anyhow::Result;

/// Parse `--ids` for `dashboard remove-components`, accepting a JSON array
/// (`'["c1","c2"]'`), bare single ID (`w-legacy-f2`), or CSV (`w1,w2`).
pub(crate) fn parse_component_ids_arg(raw: &str) -> Result<serde_json::Value> {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && !trimmed.starts_with('[')
        && !trimmed.starts_with('{')
        && !trimmed.starts_with('"')
    {
        let items: Vec<serde_json::Value> = trimmed
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| serde_json::Value::String(s.to_string()))
            .collect();
        if !items.is_empty() {
            return Ok(serde_json::Value::Array(items));
        }
    }
    crate::json_arg::parse_json_arg(raw)
}

const MAX_TRANSFORM_BODY_FILE_BYTES: u64 = 1024 * 1024;

fn read_bounded_regular_file(
    path: &std::path::Path,
    flag_name: &str,
    max_bytes: u64,
) -> Result<String> {
    use std::io::Read;
    // Check path metadata before opening so FIFOs/sockets/devices cannot block `File::open`.
    let meta = std::fs::metadata(path)
        .map_err(|e| anyhow::anyhow!("failed to inspect {flag_name} '{}': {e}", path.display()))?;
    if !meta.is_file() {
        anyhow::bail!("{flag_name} '{}' must be a regular file", path.display());
    }
    if meta.len() > max_bytes {
        anyhow::bail!(
            "{flag_name} '{}' is too large ({} bytes; max {} bytes)",
            path.display(),
            meta.len(),
            max_bytes
        );
    }
    let file = std::fs::File::open(path)
        .map_err(|e| anyhow::anyhow!("failed to open {flag_name} '{}': {e}", path.display()))?;
    let fmeta = file
        .metadata()
        .map_err(|e| anyhow::anyhow!("failed to inspect {flag_name} '{}': {e}", path.display()))?;
    if !fmeta.is_file() {
        anyhow::bail!("{flag_name} '{}' must be a regular file", path.display());
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| anyhow::anyhow!("failed to read {flag_name} '{}': {e}", path.display()))?;
    if (buf.len() as u64) > max_bytes {
        anyhow::bail!(
            "{flag_name} '{}' is too large (> {} bytes)",
            path.display(),
            max_bytes
        );
    }
    String::from_utf8(buf)
        .map_err(|e| anyhow::anyhow!("{flag_name} '{}' is not valid UTF-8: {e}", path.display()))
}

fn parse_transform_body_object(
    raw: Option<&str>,
    body_file: Option<&std::path::Path>,
) -> Result<Option<serde_json::Map<String, serde_json::Value>>> {
    let owned_raw;
    let body_str = if let Some(s) = raw.filter(|s| !s.trim().is_empty()) {
        s
    } else if let Some(path) = body_file {
        owned_raw = read_bounded_regular_file(path, "--body-file", MAX_TRANSFORM_BODY_FILE_BYTES)?;
        if owned_raw.trim().is_empty() {
            anyhow::bail!("--body-file '{}' is empty", path.display());
        }
        owned_raw.as_str()
    } else {
        return Ok(None);
    };
    let val = crate::json_arg::parse_json_arg(body_str)?;
    let obj = val.as_object().cloned().ok_or_else(|| {
        anyhow::anyhow!(
            "transform --body / --body-file must be a JSON object with keys such as name, scope, code, output_prefix, description"
        )
    })?;
    Ok(Some(obj))
}

fn body_str(
    body: &Option<serde_json::Map<String, serde_json::Value>>,
    keys: &[&str],
) -> Option<String> {
    let obj = body.as_ref()?;
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_transform_scope_from_body(
    body: &Option<serde_json::Map<String, serde_json::Value>>,
) -> anyhow::Result<Option<String>> {
    let Some(obj) = body.as_ref() else {
        return Ok(None);
    };
    let Some(val) = obj.get("scope") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    if let Some(s) = val.as_str() {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }
    if let Some(so) = val.as_object() {
        if let Some(d) = so.get("device").and_then(|v| v.as_str()) {
            let d = d.trim();
            if !d.is_empty() {
                return Ok(Some(format!("device:{d}")));
            }
        }
        if let Some(dt) = so.get("device_type").and_then(|v| v.as_str()) {
            let dt = dt.trim();
            if !dt.is_empty() {
                return Ok(Some(format!("device_type:{dt}")));
            }
        }
    }
    anyhow::bail!(
        "invalid `scope` in --body ({val}): expected \"global\", \"device:<id>\", \"device_type:<type>\", or {{\"device\":\"<id>\"}} / {{\"device_type\":\"<type>\"}}"
    )
}

fn ensure_non_empty_transform_code(text: String, source_label: &str) -> Result<String> {
    if text.trim().is_empty() {
        anyhow::bail!(
            "transform JS code from {source_label} is empty (do not pass empty code or /dev/null — pass the full JS via shell `params` or `--body`)"
        );
    }
    Ok(text)
}

fn resolve_transform_code(
    code: Option<&str>,
    code_file: Option<&std::path::Path>,
    code_base64: Option<&str>,
    body: &Option<serde_json::Map<String, serde_json::Value>>,
) -> Result<Option<String>> {
    use base64::Engine;
    if let Some(c) = code {
        return Ok(Some(ensure_non_empty_transform_code(
            c.to_string(),
            "--code",
        )?));
    }
    if let Some(b64) = code_base64 {
        let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(cleaned)
            .map_err(|e| anyhow::anyhow!("invalid --code-base64 payload: {e}"))?;
        let text = String::from_utf8(bytes)
            .map_err(|e| anyhow::anyhow!("--code-base64 did not decode to valid UTF-8: {e}"))?;
        return Ok(Some(ensure_non_empty_transform_code(
            text,
            "--code-base64",
        )?));
    }
    if let Some(path) = code_file {
        let text = read_bounded_regular_file(path, "--code-file", MAX_TRANSFORM_BODY_FILE_BYTES)?;
        return Ok(Some(ensure_non_empty_transform_code(
            text,
            &format!("--code-file '{}'", path.display()),
        )?));
    }
    if let Some(obj) = body.as_ref() {
        if let Some(b64) = obj
            .get("code_base64")
            .or_else(|| obj.get("js_code_base64"))
            .and_then(|v| v.as_str())
        {
            let cleaned: String = b64.chars().filter(|c| !c.is_whitespace()).collect();
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(cleaned)
                .map_err(|e| anyhow::anyhow!("invalid body.code_base64 payload: {e}"))?;
            let text = String::from_utf8(bytes)
                .map_err(|e| anyhow::anyhow!("body.code_base64 is not valid UTF-8: {e}"))?;
            return Ok(Some(ensure_non_empty_transform_code(
                text,
                "body.code_base64",
            )?));
        }
        for key in ["code", "js_code"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                return Ok(Some(ensure_non_empty_transform_code(
                    s.to_string(),
                    &format!("body.{key}"),
                )?));
            }
        }
    }
    Ok(None)
}
// Bring all clap command types into scope.
#[allow(unused_imports)]
use super::commands::*;

/// Returns true for extension subcommands that operate purely on the local
/// filesystem (`validate`, `create`, `build`, or explicit `--offline` mode for
/// `install`/`uninstall`/`get`) and must run out-of-process in the full CLI.
pub fn is_local_extension_command(cmd: &ExtensionCommand) -> bool {
    matches!(
        cmd,
        ExtensionCommand::Validate { .. }
            | ExtensionCommand::Create { .. }
            | ExtensionCommand::Build { .. }
            | ExtensionCommand::Install { offline: true, .. }
            | ExtensionCommand::Uninstall { offline: true, .. }
            | ExtensionCommand::Get { offline: true, .. }
    )
}

pub async fn run_extension_cmd(cmd: ExtensionCommand) -> Result<(CliResponse, OutputFormat)> {
    run_extension_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_extension_cmd_with_context(
    cmd: ExtensionCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    // Local-only subcommands (validate/create/build or explicit --offline) are
    // handled by the binary directly — they touch the local filesystem and
    // print to stdout. The dispatcher pre-filters them via
    // `is_local_extension_command`, so reaching this handler with a local
    // command is a programming error.
    if is_local_extension_command(&cmd) {
        anyhow::bail!(
            "local extension subcommands are not handled in-process; they must run as a subprocess"
        );
    }

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        ExtensionCommand::List { verbose: _ } => crate::extension::list_extensions(&client).await?,
        ExtensionCommand::Get {
            id_or_path,
            offline: false,
        } => crate::extension::get_extension(&client, &id_or_path).await?,
        ExtensionCommand::Install {
            package,
            offline: false,
        } => crate::extension::install_extension_file(&client, &package).await?,
        ExtensionCommand::Uninstall {
            id,
            yes: _,
            offline: false,
        } => crate::extension::uninstall_extension(&client, &id).await?,
        ExtensionCommand::Status { id } => match id {
            Some(id) => crate::extension::get_extension_status(&client, &id).await?,
            // Bare `extension status` — list with health fields instead of clap
            // missing_required (Stage-3 overnight: extension-status-diagnose ×3).
            None => crate::extension::list_extensions(&client).await?,
        },
        ExtensionCommand::Logs { id, lines } => match id {
            Some(id) => crate::extension::get_extension_logs(&client, &id, lines).await?,
            None => {
                let mut resp = crate::extension::list_extensions(&client).await?;
                resp = resp.with_suggestion(
                    "Pass an extension ID: `neomind extension logs <ID> [--lines N]`. Discover IDs with `neomind extension list` or `neomind extension status`.",
                );
                resp
            }
        },
        ExtensionCommand::MarketInstall {
            extension_id,
            version,
        } => {
            crate::extension::install_extension_market(&client, &extension_id, version.as_deref())
                .await?
        }
        ExtensionCommand::MarketList {
            filter,
            search,
            verbose,
        } => {
            crate::extension::list_marketplace(&client, filter.or(search).as_deref(), verbose)
                .await?
        }
        ExtensionCommand::Reload { id } => crate::extension::reload_extension(&client, &id).await?,
        ExtensionCommand::Config { id, set } => match set {
            Some(json_str) => match crate::json_arg::parse_json_arg(&json_str) {
                Ok(config) => {
                    crate::extension::update_extension_config(&client, &id, config).await?
                }
                Err(e) => crate::types::CliResponse::error_with_suggestion(
                    format!("Invalid --set JSON: {}", e),
                    "INVALID_JSON",
                    r#"Pass a JSON object, e.g. --set {"key":"value"}."#,
                ),
            },
            None => crate::extension::get_extension_config(&client, &id).await?,
        },
        ExtensionCommand::Commands {
            id,
            search,
            command,
            all,
        } => {
            if let Some(q) = search {
                crate::extension::search_extension_commands(&client, &q, id.as_deref()).await?
            } else {
                let id = id.expect("clap requires id without --search");
                crate::extension::list_extension_commands(&client, &id, command.as_deref(), all)
                    .await?
            }
        }
        ExtensionCommand::Invoke {
            extension_id,
            command,
            params,
            params_file,
            prepared_operation_id,
        } => {
            // NM-247: host context wins for structured params + ticket
            // (no re-stringify; model never needs to echo the token).
            let host = super::host_context::peek_extension_invoke_host_context();
            let host_ticket = host.as_ref().and_then(|h| h.prepared_operation_id.clone());
            let ticket = host_ticket.as_deref().or(prepared_operation_id.as_deref());
            let host_params = host.and_then(|h| h.structured_params);
            crate::extension::invoke_extension_command(
                &client,
                &extension_id,
                &command,
                params.as_deref(),
                params_file.as_deref(),
                ticket,
                host_params,
            )
            .await?
        }
        // Local commands are guarded above; any other variant is a bug.
        _ => unreachable!("unhandled extension subcommand reached run_extension_cmd"),
    };

    Ok((response, output_format))
}

pub async fn run_llm_cmd(cmd: LlmCommand) -> Result<(CliResponse, OutputFormat)> {
    run_llm_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_llm_cmd_with_context(
    cmd: LlmCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::llm::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        LlmCommand::List {} => list_backends(&client).await?,
        LlmCommand::Get { id } => get_backend(&client, &id).await?,
        LlmCommand::Models { endpoint } => list_ollama_models(&client, Some(&endpoint)).await?,
        LlmCommand::Create {
            name,
            r#type,
            endpoint,
            model,
            api_key,
            temperature,
        } => {
            create_backend(
                &client,
                &name,
                &r#type,
                &endpoint,
                &model,
                api_key.as_deref(),
                temperature,
            )
            .await?
        }
        LlmCommand::Update {
            id,
            name,
            model,
            endpoint,
            api_key,
            temperature,
        } => {
            update_backend(
                &client,
                &id,
                name.as_deref(),
                model.as_deref(),
                endpoint.as_deref(),
                api_key.as_deref(),
                temperature,
            )
            .await?
        }
        LlmCommand::Delete { id } => delete_backend(&client, &id).await?,
        LlmCommand::Activate { id } => activate_backend(&client, &id).await?,
        LlmCommand::Test { id } => test_backend(&client, &id).await?,
        LlmCommand::DecisionStatus {} => decision_status(&client).await?,
        LlmCommand::Decide {
            state,
            noul,
            choice,
            options,
            score,
            min,
            max,
            questions,
            batch,
            concurrency,
            images,
            backend,
        } => {
            decide(
                &client,
                DecideArgs {
                    state,
                    noul,
                    choice,
                    options,
                    score,
                    min,
                    max,
                    questions,
                    batch,
                    concurrency,
                    images,
                    backend,
                },
            )
            .await?
        }
    };

    Ok((response, output_format))
}

pub async fn run_device_cmd(cmd: DeviceCommand) -> Result<(CliResponse, OutputFormat)> {
    run_device_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_device_cmd_with_context(
    cmd: DeviceCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::device::*;

    let client = ctx.api_client();
    let base_format = ctx.output_format();

    let (response, output_format) = match cmd {
        DeviceCommand::List {
            device_type,
            status,
            summary,
        } => (
            list_devices(&client, device_type.as_deref(), status.as_deref(), summary).await?,
            base_format,
        ),
        DeviceCommand::Get {
            id,
            mut metric,
            metrics,
            commands,
        } => {
            if let Some(ms) = metrics {
                for item in ms.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    metric.push(item.to_string());
                }
            }
            (
                get_device(&client, &id, &metric, commands).await?,
                base_format,
            )
        }
        DeviceCommand::Create {
            name,
            device_type,
            adapter_type,
            device_id,
            topic,
            command_topic,
            connector,
            config,
            sample,
        } => {
            let parsed_cfg = if let Some(config_str) = config {
                Some(crate::json_arg::parse_json_arg(&config_str)?)
            } else {
                None
            };
            let connection_config = Some(build_connection_config(
                parsed_cfg,
                topic.as_deref(),
                command_topic.as_deref(),
            ));
            let resolved_type =
                device_type.unwrap_or_else(|| crate::device::name_to_type_id(&name));
            (
                create_device_with_sample(
                    &client,
                    &name,
                    &resolved_type,
                    &adapter_type,
                    device_id.as_deref(),
                    connection_config,
                    connector.as_deref(),
                    sample.as_deref(),
                )
                .await?,
                base_format,
            )
        }
        DeviceCommand::Update {
            id,
            name,
            topic,
            command_topic,
            connector,
            config,
        } => {
            let parsed_cfg = if let Some(config_str) = config {
                Some(crate::json_arg::parse_json_arg(&config_str)?)
            } else {
                None
            };
            let connection_config =
                if parsed_cfg.is_some() || topic.is_some() || command_topic.is_some() {
                    Some(build_connection_config(
                        parsed_cfg,
                        topic.as_deref(),
                        command_topic.as_deref(),
                    ))
                } else {
                    None
                };
            (
                update_device(
                    &client,
                    &id,
                    name.as_deref(),
                    connection_config,
                    connector.as_deref(),
                )
                .await?,
                base_format,
            )
        }
        DeviceCommand::Delete { id } => (delete_device(&client, &id).await?, base_format),
        DeviceCommand::Latest { ids, metrics } => (
            get_latest_metrics_multi(&client, &ids, &metrics).await?,
            base_format,
        ),
        DeviceCommand::History {
            id,
            metric,
            time_range,
            compress,
            limit,
            start,
            end,
        } => (
            get_telemetry_history_with_bounds(
                &client,
                &id,
                &metric,
                time_range.as_deref(),
                compress.unwrap_or(false),
                limit,
                start.as_deref(),
                end.as_deref(),
            )
            .await?,
            base_format,
        ),
        DeviceCommand::Control {
            id,
            command,
            params,
            param,
        } => {
            let mut params_json = if let Some(params_str) = params {
                crate::json_arg::parse_object_json_or_kv(&params_str)?
            } else {
                serde_json::json!({})
            };
            if !param.is_empty() {
                let overrides =
                    crate::kv::parse_kv_params(&param).map_err(|e| anyhow::anyhow!("{}", e))?;
                let Some(obj) = params_json.as_object_mut() else {
                    anyhow::bail!(
                        "--params JSON must be an object to combine with --param key=value"
                    );
                };
                obj.extend(overrides);
            }
            (
                control_device(&client, &id, &command, params_json).await?,
                base_format,
            )
        }
        DeviceCommand::Types { type_cmd } => {
            return run_device_type_cmd(client, type_cmd, base_format).await;
        }
        DeviceCommand::WriteMetric {
            id,
            id_flag,
            metric,
            value,
            data,
            timestamp,
            source,
            unit,
        } => {
            let id = id
                .or(id_flag)
                .ok_or_else(|| anyhow::anyhow!("device ID is required"))?;
            let timestamp_ms = timestamp
                .as_deref()
                .map(crate::device::parse_flexible_timestamp_ms)
                .transpose()?;
            let resp = if let Some(raw_data) = data {
                let payload = crate::json_arg::parse_json_arg(&raw_data)?;
                write_metrics_batch(
                    &client,
                    &id,
                    payload,
                    timestamp_ms,
                    source.as_deref(),
                    unit.as_deref(),
                )
                .await?
            } else {
                let metric = metric
                    .ok_or_else(|| anyhow::anyhow!("--metric (or --data '<JSON>') is required"))?;
                let value = value
                    .ok_or_else(|| anyhow::anyhow!("--value (or --data '<JSON>') is required"))?;
                // Try parsing value as number, bool, then fallback to string
                let value_json = if let Ok(n) = value.parse::<f64>() {
                    serde_json::json!(n)
                } else if let Ok(b) = value.parse::<bool>() {
                    serde_json::json!(b)
                } else {
                    serde_json::json!(value)
                };
                write_metric_with_options(
                    &client,
                    &id,
                    &metric,
                    value_json,
                    timestamp_ms,
                    source.as_deref(),
                    unit.as_deref(),
                )
                .await?
            };
            (resp, base_format)
        }
        DeviceCommand::WebhookUrl { id } => (get_webhook_url(&client, &id).await?, base_format),
        DeviceCommand::Drafts { draft_cmd } => {
            return run_draft_cmd_with_context(draft_cmd, ctx).await;
        }
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run device draft management commands.
pub async fn run_draft_cmd(cmd: DraftCommand) -> Result<(CliResponse, OutputFormat)> {
    run_draft_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_draft_cmd_with_context(
    cmd: DraftCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::device::*;

    let client = ctx.api_client();
    let base_format = ctx.output_format();
    let response = match cmd {
        DraftCommand::List {} => (list_drafts(&client).await?, base_format),
        DraftCommand::Get { id } => (get_draft(&client, &id).await?, base_format),
        DraftCommand::Approve { id, name, r#type } => (
            approve_draft(&client, &id, name.as_deref(), r#type.as_deref()).await?,
            base_format,
        ),
        DraftCommand::Reject { id } => (reject_draft(&client, &id).await?, base_format),
        DraftCommand::Analyze { id } => (analyze_draft(&client, &id).await?, base_format),
        DraftCommand::SuggestTypes { id } => {
            (suggest_draft_types(&client, &id).await?, base_format)
        }
        DraftCommand::Config {
            enabled,
            max_samples,
        } => {
            if enabled.is_some() || max_samples.is_some() {
                (
                    update_onboard_config(&client, enabled, max_samples).await?,
                    base_format,
                )
            } else {
                (get_onboard_config(&client).await?, base_format)
            }
        }
    };

    Ok((response.0, response.1))
}

/// Run device type management commands.
pub async fn run_device_type_cmd(
    client: crate::ApiClient,
    cmd: DeviceTypeCommand,
    output_format: crate::types::OutputFormat,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::device::*;

    let response = match cmd {
        DeviceTypeCommand::List { full } => list_device_types(&client, full).await?,
        DeviceTypeCommand::Get { id } => get_device_type(&client, &id).await?,
        DeviceTypeCommand::Create {
            id_pos,
            id,
            name,
            metric,
            command,
            sample,
            downlink_sample,
            metrics,
            commands,
        } => {
            let resolved_id = id.or(id_pos);
            let resolved_name = name
                .or_else(|| resolved_id.clone())
                .ok_or_else(|| anyhow::anyhow!("either --name or --id/<ID> is required"))?;
            let metrics_json = if let Some(m_str) = metrics {
                Some(crate::json_arg::parse_json_arg(&m_str)?)
            } else {
                None
            };
            let commands_json = if let Some(cmds_str) = commands {
                Some(crate::json_arg::parse_json_arg(&cmds_str)?)
            } else {
                None
            };
            create_device_type(
                &client,
                resolved_id.as_deref(),
                &resolved_name,
                metrics_json,
                commands_json,
                &metric,
                &command,
                sample.as_deref(),
                downlink_sample.as_deref(),
            )
            .await?
        }
        DeviceTypeCommand::Update {
            id,
            name,
            add_metric,
            remove_metric,
            add_command,
            metrics,
            commands,
        } => {
            let metrics_json = if let Some(m_str) = metrics {
                Some(crate::json_arg::parse_json_arg(&m_str)?)
            } else {
                None
            };
            let commands_json = if let Some(c_str) = commands {
                Some(crate::json_arg::parse_json_arg(&c_str)?)
            } else {
                None
            };
            update_device_type(
                &client,
                &id,
                name.as_deref(),
                &add_metric,
                &remove_metric,
                &add_command,
                metrics_json,
                commands_json,
            )
            .await?
        }
        DeviceTypeCommand::Delete { id } => delete_device_type(&client, &id).await?,
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run dashboard management commands.
pub async fn run_dashboard_cmd(cmd: DashboardCommand) -> Result<(CliResponse, OutputFormat)> {
    run_dashboard_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_dashboard_cmd_with_context(
    cmd: DashboardCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::dashboard::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let (response, output_format) = match cmd {
        DashboardCommand::List {} => {
            let resp = list_dashboards(&client).await?;
            (resp, output_format)
        }
        DashboardCommand::Get { id } => {
            let resp = get_dashboard(&client, &id).await?;
            (resp, output_format)
        }
        DashboardCommand::Create {
            name,
            description,
            template,
            layout,
            components,
        } => {
            let layout_json = if let Some(layout_str) = layout {
                Some(crate::json_arg::parse_json_arg(&layout_str)?)
            } else {
                None
            };
            let components_json = if let Some(components_str) = components {
                Some(crate::json_arg::parse_json_arg(&components_str)?)
            } else {
                None
            };
            let resp = create_dashboard(
                &client,
                &name,
                description.as_deref(),
                template.as_deref(),
                layout_json,
                components_json,
            )
            .await?;
            (resp, output_format)
        }
        DashboardCommand::Update {
            id,
            name,
            description,
            layout,
            components,
            replace_all,
        } => {
            // Explicit gate: --components replaces the ENTIRE component array.
            // Small models repeatedly reach for it when they mean "add" or
            // "tweak one widget" — without this gate those mistakes silently
            // wipe the dashboard. Fail loudly with the right command instead.
            if components.is_some() && !replace_all {
                return Err(anyhow::anyhow!(
                    "--components replaces ALL dashboard components and needs an explicit --replace-all confirmation.\n\
                     Most likely you want one of these instead (prefer shell {{command, params}}):\n\
                     - ADD widgets:    {{\"command\":\"neomind dashboard add-components {id}\",\"params\":[<component objects>]}}\n\
                     - TWEAK one widget: {{\"command\":\"neomind dashboard update-component {id} --component-id <cid>\",\"params\":{{...}}}}\n\
                     - TRULY replace everything: re-run with --replace-all"
                        .replace("{id}", &id)
                ));
            }
            let layout_json = if let Some(layout_str) = layout {
                Some(crate::json_arg::parse_json_arg(&layout_str)?)
            } else {
                None
            };
            let components_json = if let Some(components_str) = components {
                Some(crate::json_arg::parse_json_arg(&components_str)?)
            } else {
                None
            };
            let resp = update_dashboard(
                &client,
                &id,
                name.as_deref(),
                description.as_deref(),
                layout_json,
                components_json,
            )
            .await?;
            (resp, output_format)
        }
        DashboardCommand::Delete { id } => (delete_dashboard(&client, &id).await?, output_format),
        DashboardCommand::AddComponents { id, components } => {
            // Propagate parse errors — a silent empty-array fallback made
            // malformed JSON "succeed" with zero components added, and the
            // model retried in a confused loop (observed ×5 in evals).
            let comps = crate::json_arg::parse_json_arg(&components)?;
            let resp = add_components(&client, &id, comps).await?;
            (resp, output_format)
        }
        DashboardCommand::UpdateComponent {
            id,
            component_id_pos,
            component_id,
            set,
            title,
        } => {
            let component_id = component_id.or(component_id_pos).ok_or_else(|| {
                anyhow::anyhow!(
                    "component ID is required: pass `--component-id <CID>` or as the second positional argument"
                )
            })?;
            let mut patch = match set.as_deref() {
                Some(raw) => parse_component_set_patch(raw)?,
                None => serde_json::json!({}),
            };
            if let Some(t) = title {
                let obj = patch.as_object_mut().ok_or_else(|| {
                    anyhow::anyhow!("--set must be a JSON object when combined with --title")
                })?;
                obj.insert("title".to_string(), serde_json::json!(t));
            }
            let resp = update_component(&client, &id, &component_id, patch).await?;
            (resp, output_format)
        }
        DashboardCommand::RemoveComponents { id, ids } => {
            let ids_val = parse_component_ids_arg(&ids)?;
            let resp = remove_components(&client, &id, ids_val).await?;
            (resp, output_format)
        }
        DashboardCommand::Share {
            id,
            public,
            expires,
        } => {
            let resp =
                share_dashboard(&client, &id, public.unwrap_or(false), expires.as_deref()).await?;
            (resp, output_format)
        }
        DashboardCommand::Snapshot {
            id,
            width,
            height,
            fit,
            image_format,
            quality,
            max_kb,
            theme,
            rotate,
            out,
            share_url,
        } => {
            let resp = snapshot_dashboard(
                &client,
                &id,
                &SnapshotArgs {
                    width,
                    height,
                    fit,
                    format: image_format,
                    quality,
                    max_kb,
                    theme,
                    rotate,
                    out,
                    share_url,
                },
            )
            .await?;
            (resp, output_format)
        }
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run rule management commands.
pub async fn run_rule_cmd(cmd: RuleCommand) -> Result<(CliResponse, OutputFormat)> {
    run_rule_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_rule_cmd_with_context(
    cmd: RuleCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::rule::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        RuleCommand::List => list_rules(&client).await?,
        RuleCommand::Get { id } => get_rule(&client, &id).await?,
        RuleCommand::Create {
            body,
            name,
            description,
            enabled,
            trigger_device,
            metric,
            source,
            operator,
            threshold,
            notify,
            severity,
            cooldown,
            for_duration,
        } => {
            let json_body = match body {
                Some(b) => {
                    let merged =
                        crate::rule::merge_rule_create_name_into_body(&b, name.as_deref())?;
                    match crate::json_arg::parse_json_arg(&merged) {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                let cond_missing = obj.get("condition").is_none_or(|v| v.is_null());
                                if cond_missing
                                    && operator.is_some()
                                    && threshold.is_some()
                                    && (source.is_some()
                                        || (trigger_device.is_some() && metric.is_some()))
                                {
                                    let rule_name = obj
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .or(name.as_deref())
                                        .unwrap_or("rule");
                                    let fast = crate::rule::RuleFastPathArgs {
                                        name: rule_name,
                                        description: description.as_deref(),
                                        enabled,
                                        trigger_device: trigger_device.as_deref(),
                                        metric: metric.as_deref(),
                                        source: source.as_deref(),
                                        operator: operator.as_deref().unwrap_or_default(),
                                        threshold: threshold.unwrap_or_default(),
                                        notify: notify.as_deref(),
                                        severity: severity.as_deref(),
                                        cooldown,
                                        for_duration,
                                    };
                                    if let Ok(built) = crate::rule::build_rule_body(&fast)
                                        && let Some(cond) = built.get("condition")
                                    {
                                        obj.insert("condition".to_string(), cond.clone());
                                    }
                                }
                                let actions_empty = match obj.get("actions") {
                                    None => true,
                                    Some(v) if v.is_null() => true,
                                    Some(v) => v.as_array().is_some_and(|a| a.is_empty()),
                                };
                                if actions_empty
                                    && let Some(msg) =
                                        notify.as_deref().map(str::trim).filter(|s| !s.is_empty())
                                {
                                    let sev = severity.as_deref().unwrap_or("warning");
                                    obj.insert(
                                        "actions".to_string(),
                                        serde_json::json!([{
                                            "type": "notify",
                                            "message": msg,
                                            "severity": sev,
                                        }]),
                                    );
                                }
                                if !obj.contains_key("description")
                                    && let Some(desc) = description
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                {
                                    obj.insert("description".to_string(), serde_json::json!(desc));
                                }
                                if !obj.contains_key("enabled")
                                    && let Some(en) = enabled
                                {
                                    obj.insert("enabled".to_string(), serde_json::json!(en));
                                }
                                if !obj.contains_key("cooldown")
                                    && !obj.contains_key("cooldown_ms")
                                    && let Some(cd) = cooldown
                                {
                                    obj.insert("cooldown".to_string(), serde_json::json!(cd));
                                }
                                if !obj.contains_key("for_duration")
                                    && !obj.contains_key("for_duration_ms")
                                    && let Some(fd) = for_duration
                                {
                                    obj.insert("for_duration".to_string(), serde_json::json!(fd));
                                }
                            }
                            crate::rule::normalize_rule_body_sources(&mut val);
                            val.to_string()
                        }
                        _ => merged,
                    }
                }
                None => {
                    let Some(name) = name else {
                        anyhow::bail!("--name is required on the flag fast path (or use --body)");
                    };
                    let Some(operator) = operator else {
                        anyhow::bail!(
                            "--operator is required on the flag fast path (or use --body)"
                        );
                    };
                    let Some(threshold) = threshold else {
                        anyhow::bail!(
                            "--threshold is required on the flag fast path (or use --body)"
                        );
                    };
                    let fast = crate::rule::RuleFastPathArgs {
                        name: &name,
                        description: description.as_deref(),
                        enabled,
                        trigger_device: trigger_device.as_deref(),
                        metric: metric.as_deref(),
                        source: source.as_deref(),
                        operator: &operator,
                        threshold,
                        notify: notify.as_deref(),
                        severity: severity.as_deref(),
                        cooldown,
                        for_duration,
                    };
                    crate::rule::build_rule_body(&fast)?.to_string()
                }
            };
            create_rule(&client, &json_body).await?
        }
        RuleCommand::Update {
            id,
            id_flag,
            body,
            name,
            description,
            trigger_device,
            metric,
            source,
            operator,
            threshold,
            notify,
            severity,
            cooldown,
            for_duration,
            enabled,
            enable,
            disable,
        } => {
            let enabled = enable.or(enabled).or(disable.then_some(false));
            let explicit_id = id.or(id_flag);
            let (rule_id, patch_name) = match (explicit_id, name) {
                (Some(i), n) => (i, n),
                (None, Some(n)) => (n, None),
                (None, None) => anyhow::bail!(
                    "rule ID is required: pass it positionally (`rule update <ID> ...`), as `--id <ID>`, or identify an existing rule with `--name <NAME>`.\nHint: list rules with: neomind rule list"
                ),
            };
            match body {
                Some(b) => {
                    let normalized = match crate::json_arg::parse_json_arg(&b) {
                        Ok(mut val) => {
                            crate::rule::normalize_rule_body_sources(&mut val);
                            val.to_string()
                        }
                        Err(_) => b,
                    };
                    update_rule(&client, &rule_id, &normalized).await?
                }
                None => {
                    let has_any = patch_name.is_some()
                        || description.is_some()
                        || enabled.is_some()
                        || trigger_device.is_some()
                        || metric.is_some()
                        || source.is_some()
                        || operator.is_some()
                        || threshold.is_some()
                        || notify.is_some()
                        || severity.is_some()
                        || cooldown.is_some()
                        || for_duration.is_some();
                    if !has_any {
                        anyhow::bail!(
                            "nothing to update: pass a JSON body via shell params \
                             ({{command:\"neomind rule update <ID>\", params:{{...}}}}) \
                             or fast-path flags (--name / --enabled / --trigger-device + --metric + \
                             --operator + --threshold / --notify / --for-duration / --cooldown)"
                        );
                    }
                    let patch = crate::rule::RuleFastPatchArgs {
                        name: patch_name.as_deref(),
                        description: description.as_deref(),
                        enabled,
                        trigger_device: trigger_device.as_deref(),
                        metric: metric.as_deref(),
                        source: source.as_deref(),
                        operator: operator.as_deref(),
                        threshold,
                        notify: notify.as_deref(),
                        severity: severity.as_deref(),
                        cooldown,
                        for_duration,
                    };
                    update_rule_fast(&client, &rule_id, &patch).await?
                }
            }
        }
        RuleCommand::Delete { id } => delete_rule(&client, &id).await?,
        RuleCommand::Enable { id } => enable_rule(&client, &id).await?,
        RuleCommand::Disable { id } => disable_rule(&client, &id).await?,
        RuleCommand::Test { id, input } => {
            let input_json = match input {
                Some(raw) => crate::json_arg::parse_json_arg(&raw)?,
                None => serde_json::json!({}),
            };
            test_rule(&client, &id, input_json).await?
        }
        RuleCommand::History { id } => get_rule_history(&client, &id).await?,
        RuleCommand::Explain { id } => explain_rule(&client, &id).await?,
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run transform management commands.
pub async fn run_transform_cmd(cmd: TransformCommand) -> Result<(CliResponse, OutputFormat)> {
    run_transform_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_transform_cmd_with_context(
    cmd: TransformCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::transform::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        TransformCommand::List => list_transforms(&client).await?,
        TransformCommand::Get { id } => get_transform(&client, &id).await?,
        TransformCommand::Executions { id, limit } => {
            get_transform_executions(&client, &id, limit).await?
        }
        TransformCommand::Create {
            body,
            body_file,
            name,
            scope,
            code,
            code_file,
            code_base64,
            output_prefix,
            description,
            enabled,
            origin,
        } => {
            let body_obj = parse_transform_body_object(body.as_deref(), body_file.as_deref())?;
            let resolved_name = name
                .or_else(|| body_str(&body_obj, &["name"]))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "transform name is required: pass --name <NAME> or include \"name\" in --body / shell `params`"
                    )
                })?;
            let resolved_scope = match scope {
                Some(s) => s,
                None => extract_transform_scope_from_body(&body_obj)?
                    .unwrap_or_else(|| "global".to_string()),
            };
            let resolved_code = resolve_transform_code(
                code.as_deref(),
                code_file.as_deref(),
                code_base64.as_deref(),
                &body_obj,
            )?
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "transform JS code is required: pass --code <JS>, --code-base64 <B64>, --code-file <PATH>, or include \"code\"/\"js_code\" in --body / shell `params`"
                )
            })?;
            let resolved_prefix =
                output_prefix.or_else(|| body_str(&body_obj, &["output_prefix", "outputPrefix"]));
            let resolved_desc = description.or_else(|| body_str(&body_obj, &["description"]));
            let resolved_enabled = enabled.or_else(|| {
                body_obj
                    .as_ref()
                    .and_then(|o| o.get("enabled"))
                    .and_then(|v| v.as_bool())
            });
            let resolved_origin = origin
                .or_else(|| body_str(&body_obj, &["origin"]))
                .or_else(|| ctx.caller_origin.clone())
                .or_else(|| Some("cli".to_string()));
            create_transform(
                &client,
                &resolved_name,
                &resolved_scope,
                &resolved_code,
                resolved_prefix.as_deref(),
                resolved_desc.as_deref(),
                resolved_enabled,
                resolved_origin.as_deref(),
            )
            .await?
        }
        TransformCommand::Update {
            id,
            id_flag,
            body,
            body_file,
            name,
            description,
            code,
            code_file,
            code_base64,
            scope,
            output_prefix,
            enabled,
            origin,
        } => {
            let body_obj = parse_transform_body_object(body.as_deref(), body_file.as_deref())?;
            let body_name = body_str(&body_obj, &["name"]);
            let resolved_id = id.or(id_flag).or_else(|| body_str(&body_obj, &["id"]));
            let explicit_name = name.or(body_name);
            let (target_id, new_name) = match (resolved_id.as_deref(), explicit_name.as_deref()) {
                (Some(i), n) => (i, n),
                (None, Some(n)) => (n, None),
                (None, None) => anyhow::bail!(
                    "transform ID is required: pass it positionally (`neomind transform update <ID> ...`), as `--id <ID>`, or identify an existing transform with `--name <NAME>`."
                ),
            };
            let resolved_code = resolve_transform_code(
                code.as_deref(),
                code_file.as_deref(),
                code_base64.as_deref(),
                &body_obj,
            )?;
            let resolved_scope = match scope {
                Some(s) => Some(s),
                None => extract_transform_scope_from_body(&body_obj)?,
            };
            let resolved_prefix =
                output_prefix.or_else(|| body_str(&body_obj, &["output_prefix", "outputPrefix"]));
            let resolved_desc = description.or_else(|| body_str(&body_obj, &["description"]));
            let resolved_enabled = enabled.or_else(|| {
                body_obj
                    .as_ref()
                    .and_then(|o| o.get("enabled"))
                    .and_then(|v| v.as_bool())
            });
            let resolved_origin = origin.or_else(|| body_str(&body_obj, &["origin"]));
            update_transform(
                &client,
                target_id,
                new_name,
                resolved_desc.as_deref(),
                resolved_code.as_deref(),
                resolved_scope.as_deref(),
                resolved_prefix.as_deref(),
                resolved_enabled,
                resolved_origin.as_deref(),
            )
            .await?
        }
        TransformCommand::Delete { id } => delete_transform(&client, &id).await?,
        TransformCommand::Enable { id } => enable_transform(&client, &id).await?,
        TransformCommand::Disable { id } => disable_transform(&client, &id).await?,
        TransformCommand::Metrics => list_virtual_metrics(&client).await?,
        TransformCommand::TestCode { id, code, input } => {
            let input_json = crate::json_arg::parse_json_arg(&input)?;
            match (code.as_deref(), id.as_deref()) {
                (Some(c), _) => test_transform_code(&client, c, input_json).await?,
                (None, Some(target)) => {
                    test_existing_transform(&client, target, input_json).await?
                }
                (None, None) => anyhow::bail!(
                    "either --code '<JS>' or an existing transform <ID|NAME> is required for `neomind transform test-code`"
                ),
            }
        }
        TransformCommand::DataSources => list_transform_data_sources(&client).await?,
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run agent management commands.
pub async fn run_agent_cmd(cmd: AgentCommand) -> Result<(CliResponse, OutputFormat)> {
    run_agent_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_agent_cmd_with_context(
    cmd: AgentCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::agent_cmd::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        AgentCommand::List => list_agents(&client).await?,
        AgentCommand::Get { id } => get_agent(&client, &id).await?,
        AgentCommand::Create {
            name,
            prompt,
            description,
            schedule_type,
            schedule_config,
            every,
            event_filter,
            timezone,
            llm_backend,
            system_prompt,
            execution_mode,
            output_schema,
            memory_mode,
            notify,
            no_tools,
            allowed_tools,
            tool_policy,
            input_requirements,
            device_ids,
            resources,
            metrics,
            commands,
            max_chain_depth,
            priority,
            context_window_size,
        } => {
            // Handle --every shortcut: parse duration to interval schedule, unless
            // caller explicitly requested `--schedule-type manual` or `event`.
            let explicit_non_interval = schedule_type.as_deref().is_some_and(|st| {
                st.eq_ignore_ascii_case("manual") || st.eq_ignore_ascii_case("event")
            });
            let (resolved_st, resolved_sc) =
                if let (Some(dur), false) = (&every, explicit_non_interval) {
                    let secs = parse_duration(dur);
                    (Some("interval".to_string()), Some(secs.to_string()))
                } else {
                    (schedule_type.clone(), schedule_config.clone())
                };
            let merged_metrics = crate::agent_cmd::merge_metrics_args(&metrics);
            create_agent(
                &client,
                &name,
                &prompt,
                description.as_deref(),
                resolved_st.as_deref(),
                resolved_sc.as_deref(),
                event_filter.as_deref(),
                timezone.as_deref(),
                llm_backend.as_deref(),
                system_prompt.as_deref(),
                execution_mode.as_deref(),
                output_schema.as_deref(),
                memory_mode.as_deref(),
                notify.as_deref(),
                no_tools,
                allowed_tools.as_deref(),
                device_ids.as_deref(),
                resources.as_deref(),
                merged_metrics.as_deref(),
                commands.as_deref(),
                max_chain_depth,
                priority,
                context_window_size,
                tool_policy.as_deref(),
                input_requirements.as_deref(),
            )
            .await?
        }
        AgentCommand::Update {
            id,
            name,
            prompt,
            description,
            llm_backend,
            system_prompt,
            schedule_type,
            schedule_config,
            every,
            no_tools,
            allowed_tools,
            tool_policy,
            input_requirements,
            event_filter,
            timezone,
            execution_mode,
            output_schema,
            memory_mode,
            notify,
            device_ids,
            resources,
            metrics,
            commands,
            max_chain_depth,
            priority,
            context_window_size,
        } => {
            let explicit_non_interval = schedule_type.as_deref().is_some_and(|st| {
                st.eq_ignore_ascii_case("manual") || st.eq_ignore_ascii_case("event")
            });
            let (resolved_st, resolved_sc) =
                if let (Some(dur), false) = (&every, explicit_non_interval) {
                    let secs = parse_duration(dur);
                    (Some("interval".to_string()), Some(secs.to_string()))
                } else {
                    (schedule_type.clone(), schedule_config.clone())
                };
            let merged_metrics = crate::agent_cmd::merge_metrics_args(&metrics);
            update_agent(
                &client,
                &id,
                name.as_deref(),
                description.as_deref(),
                llm_backend.as_deref(),
                system_prompt.as_deref(),
                prompt.as_deref(),
                resolved_st.as_deref(),
                resolved_sc.as_deref(),
                event_filter.as_deref(),
                timezone.as_deref(),
                execution_mode.as_deref(),
                output_schema.as_deref(),
                memory_mode.as_deref(),
                notify.as_deref(),
                no_tools,
                allowed_tools.as_deref(),
                device_ids.as_deref(),
                resources.as_deref(),
                merged_metrics.as_deref(),
                commands.as_deref(),
                max_chain_depth,
                priority,
                context_window_size,
                tool_policy.as_deref(),
                input_requirements.as_deref(),
            )
            .await?
        }
        AgentCommand::Delete { id } => delete_agent(&client, &id).await?,
        AgentCommand::Control { id, status } => control_agent(&client, &id, &status).await?,
        AgentCommand::Invoke {
            id,
            input,
            input_flag,
            data,
            dry_run,
        } => {
            let effective_input = input.or(input_flag);
            invoke_agent_with_payload(
                &client,
                &id,
                effective_input.as_deref(),
                data.as_deref(),
                dry_run,
            )
            .await?
        }
        AgentCommand::PlanPreview { draft } => plan_preview_agent(&client, &draft).await?,
        AgentCommand::Test { id } => test_agent(&client, &id).await?,
        AgentCommand::Memory { id } => get_agent_memory(&client, &id).await?,
        AgentCommand::ClearMemory { id } => clear_agent_memory(&client, &id).await?,
        AgentCommand::Executions { id, limit, offset } => {
            get_agent_executions(&client, &id, limit, offset).await?
        }
        AgentCommand::LatestExecution { id } => get_latest_execution(&client, &id).await?,
        AgentCommand::Conversation { id, limit } => get_conversation(&client, &id, limit).await?,
        AgentCommand::SendMessage {
            id,
            message,
            message_type,
        } => send_message(&client, &id, &message, message_type.as_deref()).await?,
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run message management commands.
pub async fn run_message_cmd(cmd: MessageCommand) -> Result<(CliResponse, OutputFormat)> {
    run_message_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_message_cmd_with_context(
    cmd: MessageCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::message::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        MessageCommand::List {
            limit,
            offset,
            severity,
            status,
        } => {
            list_messages(
                &client,
                limit,
                offset,
                severity.as_deref(),
                status.as_deref(),
            )
            .await?
        }
        MessageCommand::Get { id } => get_message(&client, &id).await?,
        MessageCommand::Send {
            title,
            body,
            severity,
            source,
        } => send_message(&client, &title, &body, &severity, source.as_deref()).await?,
        MessageCommand::Read { id } => acknowledge_message(&client, &id).await?,
        MessageCommand::Delete { id } => delete_message(&client, &id).await?,
        MessageCommand::ChannelList => list_channels(&client).await?,
        MessageCommand::ChannelGet { name } => get_channel(&client, &name).await?,
        MessageCommand::ChannelTypes => list_channel_types(&client).await?,
        MessageCommand::ChannelTypeSchema { channel_type } => {
            get_channel_type_schema(&client, &channel_type).await?
        }
        MessageCommand::ChannelCreate {
            name,
            channel_type,
            url,
            config,
            param,
            enabled,
        } => {
            let mut all_params = Vec::with_capacity(param.len() + 1);
            if let Some(u) = url {
                all_params.push(format!("url={}", u));
            }
            all_params.extend(param);
            let config_json = merge_channel_config(config.as_deref(), &all_params)?;
            let parsed_cfg: serde_json::Value =
                serde_json::from_str(&config_json).unwrap_or_default();
            let resolved_type = if let Some(ct) = channel_type
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                ct
            } else if let Some(ct) = parsed_cfg
                .get("channel_type")
                .or_else(|| parsed_cfg.get("type"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ct.to_string()
            } else if parsed_cfg
                .get("url")
                .and_then(|v| v.as_str())
                .is_some_and(|s| !s.trim().is_empty())
            {
                "webhook".to_string()
            } else {
                anyhow::bail!(
                    "--channel-type (--type) is required unless a webhook `url` is provided via --url, --param url=..., or --config '{{\"url\":\"...\"}}'. Run `neomind message channel-types` to see available types."
                );
            };
            create_channel(&client, &name, &resolved_type, &config_json, enabled).await?
        }
        MessageCommand::ChannelUpdate {
            name,
            name_flag,
            config,
            param,
            enabled,
        } => {
            let ch_name = name
                .or(name_flag)
                .ok_or_else(|| anyhow::anyhow!("channel name is required"))?;
            let cfg = if config.is_some() || !param.is_empty() {
                Some(merge_channel_config(config.as_deref(), &param)?)
            } else {
                None
            };
            update_channel(&client, &ch_name, cfg.as_deref(), enabled).await?
        }
        MessageCommand::ChannelEnable { name } => {
            toggle_channel_enabled(&client, &name, true).await?
        }
        MessageCommand::ChannelDisable { name } => {
            toggle_channel_enabled(&client, &name, false).await?
        }
        MessageCommand::ChannelFilter {
            name,
            min_severity,
            categories,
            source_types,
            clear,
        } => {
            if clear || min_severity.is_some() || categories.is_some() || source_types.is_some() {
                update_channel_filter(
                    &client,
                    &name,
                    min_severity.as_deref(),
                    categories.as_deref(),
                    source_types.as_deref(),
                    clear,
                )
                .await?
            } else {
                get_channel_filter(&client, &name).await?
            }
        }
        MessageCommand::ChannelRecipients { name, add, remove } => {
            manage_channel_recipients(&client, &name, &add, &remove).await?
        }
        MessageCommand::ChannelDelete { name } => delete_channel(&client, &name).await?,
        MessageCommand::ChannelTest { name } => test_channel(&client, &name).await?,
    };

    // Format and print output
    Ok((response, output_format))
}

/// Run push management commands.
pub async fn run_push_cmd(cmd: PushCommand) -> Result<(CliResponse, OutputFormat)> {
    run_push_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_push_cmd_with_context(
    cmd: PushCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::data_push::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let response = match cmd {
        PushCommand::List => list_targets(&client).await?,
        PushCommand::Get { id } => get_target(&client, &id).await?,
        PushCommand::Create {
            name,
            target_type,
            url,
            config,
            schedule,
            sources,
            event_types,
        } => {
            let t_type = target_type.as_deref().unwrap_or("webhook");
            let merged_cfg: String = if let Some(u) = url {
                let base = config.as_deref().unwrap_or("{}");
                let mut val =
                    crate::json_arg::parse_json_arg(base).unwrap_or_else(|_| serde_json::json!({}));
                if let Some(obj) = val.as_object_mut() {
                    obj.entry("url".to_string())
                        .or_insert_with(|| serde_json::json!(u));
                }
                val.to_string()
            } else {
                config.unwrap_or_else(|| "{}".to_string())
            };
            let sched = schedule.as_deref().unwrap_or("event");
            let src = sources.as_deref().unwrap_or("");
            create_target(
                &client,
                &name,
                t_type,
                &merged_cfg,
                sched,
                src,
                event_types.as_deref(),
            )
            .await?
        }
        PushCommand::Update {
            id,
            name,
            config,
            enabled,
            sources,
            schedule,
            template,
            only_changes,
            event_types,
        } => {
            update_target(
                &client,
                &id,
                name.as_deref(),
                config.as_deref(),
                enabled,
                sources.as_deref(),
                schedule.as_deref(),
                template.as_deref(),
                only_changes,
                event_types.as_deref(),
            )
            .await?
        }
        PushCommand::Delete { id } => delete_target(&client, &id).await?,
        PushCommand::Start { id } => start_target(&client, &id).await?,
        PushCommand::Stop { id } => stop_target(&client, &id).await?,
        PushCommand::Enable { id } => start_target(&client, &id).await?,
        PushCommand::Disable { id } => stop_target(&client, &id).await?,
        PushCommand::Test { id } => test_target(&client, &id).await?,
        PushCommand::Logs { id, limit } => list_logs(&client, &id, Some(limit)).await?,
        PushCommand::Stats => get_stats(&client).await?,
    };

    Ok((response, output_format))
}

/// Run widget management commands.
pub async fn run_widget_cmd(cmd: WidgetCommand) -> Result<(CliResponse, OutputFormat)> {
    run_widget_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_widget_cmd_with_context(
    cmd: WidgetCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::widget::*;

    let client = ctx.api_client();
    let output_format = ctx.output_format();

    let (response, output_format) = match cmd {
        WidgetCommand::List {} => {
            let resp = list_widgets(&client).await?;
            (resp, output_format)
        }
        WidgetCommand::Get { id } => {
            let resp = get_widget(&client, &id).await?;
            (resp, output_format)
        }
        WidgetCommand::Bundle { id } => {
            let resp = get_widget_bundle(&client, &id).await?;
            (resp, output_format)
        }
        WidgetCommand::Create {
            name,
            widget_type,
            output,
            install,
        } => {
            let resp = create_widget(&name, &widget_type, output.as_deref())?;
            let resp = if install {
                // `widget create` wrote manifest.json + bundle.js under
                // `directory`; register them via the install path — no manual
                // packaging/tar needed (the create→install gap with a manual
                // tar step was agent friction even strong models stumbled on).
                let dir = resp
                    .data
                    .as_ref()
                    .and_then(|d| d.get("directory"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                if dir.is_empty() {
                    return Err(anyhow::anyhow!(
                        "widget create --install: could not resolve scaffold directory"
                    ));
                }
                install_widget_file(&client, &dir).await?
            } else {
                resp
            };
            (resp, output_format)
        }
        WidgetCommand::Install { file } => {
            (install_widget_file(&client, &file).await?, output_format)
        }
        WidgetCommand::Uninstall { id } => (uninstall_widget(&client, &id).await?, output_format),
        WidgetCommand::Validate { path } => (validate_widget(&path)?, output_format),
        WidgetCommand::MarketList { filter } => {
            let resp = list_marketplace_widgets(&client, filter.as_deref()).await?;
            (resp, output_format)
        }
        WidgetCommand::MarketInstall { id, version } => (
            install_widget_market(&client, &id, version.as_deref()).await?,
            output_format,
        ),
    };

    // Format and print output
    Ok((response, output_format))
}

pub async fn run_system_cmd(cmd: SystemCommand) -> Result<(CliResponse, OutputFormat)> {
    run_system_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_system_cmd_with_context(
    cmd: SystemCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let client = ctx.api_client();
    let base_format = ctx.output_format();

    let result = match cmd {
        SystemCommand::Info {} => {
            let resp = crate::system::system_info(&client).await?;
            (resp, base_format)
        }
        SystemCommand::Health {} => {
            let resp = crate::system::system_health(&client).await?;
            (resp, base_format)
        }
        SystemCommand::Stats {} => {
            let resp = crate::system::system_stats(&client).await?;
            (resp, base_format)
        }
    };
    Ok(result)
}

pub async fn run_data_cmd(
    cmd: crate::dispatch::commands::DataCommand,
) -> Result<(CliResponse, OutputFormat)> {
    run_data_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_data_cmd_with_context(
    cmd: crate::dispatch::commands::DataCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::dispatch::commands::DataCommand;
    let client = ctx.api_client();
    let base_format = ctx.output_format();
    let result = match cmd {
        DataCommand::List { source_type } => {
            let path = match &source_type {
                Some(t) => format!("/data/sources?source_type={}", t),
                None => "/data/sources".to_string(),
            };
            let data = client.get(&path).await?;
            let inner = data.get("data").cloned().unwrap_or(data.clone());
            let total = data.get("total").and_then(|t| t.as_u64()).unwrap_or(0);
            let lines: Vec<String> = inner
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .map(|s| {
                            format!(
                                "{:<48} {:<10} {}",
                                s.get("id").and_then(|v| v.as_str()).unwrap_or("?"),
                                s.get("source_type").and_then(|v| v.as_str()).unwrap_or("?"),
                                s.get("field").and_then(|v| v.as_str()).unwrap_or(""),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut msg = lines.join("\n");
            if total > 0 {
                msg.push_str(&format!("\n{} data source(s)", total));
            }
            (
                CliResponse::success(
                    inner,
                    if msg.is_empty() {
                        "No data sources".to_string()
                    } else {
                        msg
                    },
                ),
                base_format,
            )
        }
        DataCommand::Query {
            source,
            metric,
            hours,
            start,
            end,
            limit,
            bucketed,
            aggregate,
        } => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let effective_end = end.unwrap_or(now);
            let effective_start =
                start.or_else(|| hours.map(|h| effective_end.saturating_sub(h.max(0) * 3600)));

            let encode_val = |s: &str| -> String {
                let mut out = String::with_capacity(s.len());
                for b in s.bytes() {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        out.push(b as char);
                    } else {
                        out.push_str(&format!("%{:02X}", b));
                    }
                }
                out
            };

            let mut params = vec![
                format!("source={}", encode_val(&source)),
                format!("metric={}", encode_val(&metric)),
            ];
            if let Some(s) = effective_start {
                params.push(format!("start={}", s));
            }
            if end.is_some() || effective_start.is_some() {
                params.push(format!("end={}", effective_end));
            }
            if let Some(l) = limit {
                params.push(format!("limit={}", l));
            }
            if bucketed {
                params.push("bucketed=true".to_string());
            }
            if let Some(ref agg) = aggregate {
                params.push(format!("aggregate={}", encode_val(agg)));
            }

            let path = format!("/telemetry?{}", params.join("&"));
            let data = client.get(&path).await?;
            let msg = if let Some(ref agg) = aggregate {
                let val = data
                    .get("value")
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "null".to_string());
                let count = data.get("count").and_then(|c| c.as_u64()).unwrap_or(0);
                format!("{}:{} {} = {} ({} points)", source, metric, agg, val, count)
            } else {
                let count = data.get("count").and_then(|c| c.as_u64()).unwrap_or(0);
                let total = data
                    .get("total_count")
                    .and_then(|c| c.as_u64())
                    .unwrap_or(count);
                format!(
                    "{}:{}: {} point(s) (total {})",
                    source, metric, count, total
                )
            };
            (CliResponse::success(data, msg), base_format)
        }
    };
    Ok(result)
}

pub async fn run_config_cmd(
    cmd: crate::dispatch::commands::ConfigCommand,
) -> Result<(CliResponse, OutputFormat)> {
    run_config_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_config_cmd_with_context(
    cmd: crate::dispatch::commands::ConfigCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    use crate::dispatch::commands::ConfigCommand;
    let client = ctx.api_client();
    let base_format = ctx.output_format();

    let result = match cmd {
        ConfigCommand::Export { output } => {
            let resp = crate::config_cmd::export_config(&client).await?;
            if let Some(out_path) = output {
                if let Some(parent) = std::path::Path::new(&out_path).parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        anyhow::anyhow!("cannot create parent directory for '{}': {}", out_path, e)
                    })?;
                }
                let rendered = serde_json::to_string_pretty(&resp.data)?;
                std::fs::write(&out_path, &rendered).map_err(|e| {
                    anyhow::anyhow!("cannot write config file '{}': {}", out_path, e)
                })?;
                (
                    CliResponse::success(
                        serde_json::json!({
                            "written": true,
                            "path": out_path,
                            "bytes": rendered.len(),
                        }),
                        format!("Configuration exported to {}", out_path),
                    ),
                    base_format,
                )
            } else {
                (resp, base_format)
            }
        }
        ConfigCommand::Import { file } => {
            let config_json = std::fs::read_to_string(&file)
                .map_err(|e| anyhow::anyhow!("cannot read config file '{}': {}", file, e))?;
            (
                crate::config_cmd::import_config(&client, &config_json).await?,
                base_format,
            )
        }
        ConfigCommand::Validate { file } => {
            let config_json = std::fs::read_to_string(&file)
                .map_err(|e| anyhow::anyhow!("cannot read config file '{}': {}", file, e))?;
            (
                crate::config_cmd::validate_config(&client, &config_json).await?,
                base_format,
            )
        }
    };
    Ok(result)
}

pub async fn run_settings_cmd(cmd: SettingsCommand) -> Result<(CliResponse, OutputFormat)> {
    run_settings_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_settings_cmd_with_context(
    cmd: SettingsCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let client = ctx.api_client();
    let base_format = ctx.output_format();

    let result = match cmd {
        SettingsCommand::List {} => {
            let resp = crate::settings::list_settings(&client).await?;
            (resp, base_format)
        }
        SettingsCommand::Timezone {} => {
            let resp = crate::settings::get_timezone(&client).await?;
            (resp, base_format)
        }
        SettingsCommand::SetTimezone { timezone } => {
            let resp = crate::settings::update_timezone(&client, &timezone).await?;
            (resp, base_format)
        }
        SettingsCommand::Timezones {} => {
            let resp = crate::settings::list_timezones(&client).await?;
            (resp, base_format)
        }
        SettingsCommand::Retention {} => {
            let resp = crate::settings::get_retention(&client).await?;
            (resp, base_format)
        }
        SettingsCommand::SetRetention {
            enabled,
            interval_hours,
            default_retention,
            image_retention,
            system_metrics_retention,
            max_images_mb,
            max_telemetry_mb,
            min_free_disk_percent,
        } => {
            let resp = crate::settings::update_retention_with_quotas(
                &client,
                enabled,
                interval_hours,
                default_retention,
                image_retention,
                system_metrics_retention,
                max_images_mb,
                max_telemetry_mb,
                min_free_disk_percent,
            )
            .await?;
            (resp, base_format)
        }
        SettingsCommand::Cleanup {} => {
            let resp = crate::settings::trigger_cleanup(&client).await?;
            (resp, base_format)
        }
    };
    Ok(result)
}

pub async fn run_connector_cmd(cmd: ConnectorCommand) -> Result<(CliResponse, OutputFormat)> {
    run_connector_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_connector_cmd_with_context(
    cmd: ConnectorCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let client = ctx.api_client();
    let base_format = ctx.output_format();

    let result = match cmd {
        ConnectorCommand::List {} => {
            let resp = crate::connector::list_connectors(&client).await?;
            (resp, base_format)
        }
        ConnectorCommand::Get { id } => {
            let resp = crate::connector::get_connector(&client, &id).await?;
            (resp, base_format)
        }
        ConnectorCommand::Create {
            connector_type,
            name,
            host,
            port,
            tls,
            username,
            password,
            topics,
        } => {
            let resp = crate::connector::create_connector(
                &client,
                &name,
                Some(&connector_type),
                &host,
                port,
                tls, // Option<bool>; create_connector defaults to false when None
                username.as_deref(),
                password.as_deref(),
                topics.as_deref(),
            )
            .await?;
            (resp, base_format)
        }
        ConnectorCommand::Update {
            id,
            name,
            host,
            port,
            tls,
            username,
            password,
            topics,
            disable,
        } => {
            let enabled = disable.map(|d| !d);
            let tls_val = tls;
            let resp = crate::connector::update_connector(
                &client,
                &id,
                name.as_deref(),
                host.as_deref(),
                port,
                tls_val,
                username.as_deref(),
                password.as_deref(),
                topics.as_deref(),
                enabled,
            )
            .await?;
            (resp, base_format)
        }
        ConnectorCommand::Delete { id } => {
            let resp = crate::connector::delete_connector(&client, &id).await?;
            (resp, base_format)
        }
        ConnectorCommand::Enable { id } => {
            let resp = crate::connector::update_connector(
                &client,
                &id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(true),
            )
            .await?;
            (resp, base_format)
        }
        ConnectorCommand::Disable { id } => {
            let resp = crate::connector::update_connector(
                &client,
                &id,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                Some(false),
            )
            .await?;
            (resp, base_format)
        }
        ConnectorCommand::Test { id } => {
            let resp = crate::connector::test_connector(&client, &id).await?;
            (resp, base_format)
        }
        ConnectorCommand::Subscriptions {} => {
            let resp = crate::connector::list_subscriptions(&client).await?;
            (resp, base_format)
        }
        ConnectorCommand::Subscribe { topic, qos } => {
            let resp = crate::connector::subscribe_topic(&client, &topic, Some(qos)).await?;
            (resp, base_format)
        }
        ConnectorCommand::Unsubscribe { topic } => {
            let resp = crate::connector::unsubscribe_topic(&client, &topic).await?;
            (resp, base_format)
        }
    };
    Ok(result)
}

pub async fn run_login_cmd(
    data_dir: Option<String>,
    force: bool,
) -> Result<(CliResponse, OutputFormat)> {
    run_login_cmd_with_context(data_dir, force, &DispatchContext::default()).await
}

pub async fn run_login_cmd_with_context(
    data_dir: Option<String>,
    force: bool,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let fmt = ctx.output_format();
    let resp = crate::auth_cmd::run_login(data_dir, force).await?;
    Ok((resp, fmt))
}

pub async fn run_logout_cmd() -> Result<(CliResponse, OutputFormat)> {
    run_logout_cmd_with_context(&DispatchContext::default()).await
}

pub async fn run_logout_cmd_with_context(
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let fmt = ctx.output_format();
    let resp = crate::auth_cmd::run_logout().await?;
    Ok((resp, fmt))
}

pub async fn run_whoami_cmd() -> Result<(CliResponse, OutputFormat)> {
    run_whoami_cmd_with_context(&DispatchContext::default()).await
}

pub async fn run_whoami_cmd_with_context(
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let fmt = ctx.output_format();
    let resp = crate::auth_cmd::run_whoami_with_context(ctx).await?;
    Ok((resp, fmt))
}

pub async fn run_user_cmd(user_cmd: UserCommand) -> Result<(CliResponse, OutputFormat)> {
    run_user_cmd_with_context(user_cmd, &DispatchContext::default()).await
}

pub async fn run_user_cmd_with_context(
    user_cmd: UserCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let fmt = ctx.output_format();
    let resp = match user_cmd {
        UserCommand::List { data_dir } => crate::user_cmd::run_list_users(data_dir).await?,
        UserCommand::ResetPassword { username, data_dir } => {
            crate::user_cmd::run_reset_password(data_dir, &username).await?
        }
        UserCommand::SetRole {
            username,
            role,
            data_dir,
        } => crate::user_cmd::run_set_role(data_dir, &username, &role).await?,
    };
    Ok((resp, fmt))
}

/// Run API key management commands — via the RUNNING SERVER's HTTP endpoints
/// (`/api/auth/keys`), not by touching `api_keys.redb` directly.
///
/// Why HTTP: the key store's write path runs the crypto chain
/// (hash_api_key + encrypt_str against the install's encryption_key) and
/// holds the live in-memory key table — a second writer from outside the
/// server process would race it (the server's DashMap stays authoritative
/// until its next reload). The endpoints exist, are auth-protected, and
/// auto_auth already provisions the agent key, so in-process dispatchers
/// (agent shell, tauri pre-dispatch) reach them with zero setup. The
/// `--data-dir` flag is therefore about the RUNNING server's store, not a
/// local path this command opens.
pub async fn run_api_key_cmd(key_cmd: ApiKeyCommand) -> Result<(CliResponse, OutputFormat)> {
    run_api_key_cmd_with_context(key_cmd, &DispatchContext::default()).await
}

pub async fn run_api_key_cmd_with_context(
    key_cmd: ApiKeyCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let fmt = ctx.output_format();
    let client = ctx.api_client();
    let resp = match key_cmd {
        ApiKeyCommand::Create { name, .. } => {
            let out = client
                .post("/auth/keys", &serde_json::json!({ "name": name }))
                .await?;
            CliResponse::success(
                serde_json::json!({
                    "api_key": out.get("api_key").cloned().unwrap_or(serde_json::Value::Null),
                    "info": out.get("info").cloned().unwrap_or(serde_json::Value::Null),
                }),
                "API key created. IMPORTANT: save the key now — it will not be shown again."
                    .to_string(),
            )
        }
        ApiKeyCommand::List { .. } => {
            let out = client.get("/auth/keys").await?;
            CliResponse::success(
                out.get("keys").cloned().unwrap_or_default(),
                "API keys listed".to_string(),
            )
        }
        ApiKeyCommand::Delete {
            name,
            id_opt,
            name_opt,
            ..
        } => {
            let (target, explicit_id, explicit_name) = if let Some(id_val) = id_opt {
                (id_val.trim().to_string(), true, false)
            } else if let Some(name_val) = name_opt {
                (name_val.trim().to_string(), false, true)
            } else {
                (name.trim().to_string(), false, false)
            };
            if target.is_empty() {
                return Ok((
                    CliResponse::error_with_suggestion(
                        "API key name or ID must not be empty".to_string(),
                        "INVALID_ARGUMENT",
                        "Run 'neomind api-key list' to see existing keys",
                    ),
                    fmt,
                ));
            }
            let out = client.get("/auth/keys").await?;
            let arr = out
                .get("keys")
                .and_then(|k| k.as_array())
                .cloned()
                .unwrap_or_default();
            let matches: Vec<&serde_json::Value> = if explicit_id {
                arr.iter()
                    .filter(|k| k.get("id").and_then(|i| i.as_str()) == Some(target.as_str()))
                    .collect()
            } else if explicit_name {
                arr.iter()
                    .filter(|k| k.get("name").and_then(|n| n.as_str()) == Some(target.as_str()))
                    .collect()
            } else {
                let id_matches: Vec<&serde_json::Value> = arr
                    .iter()
                    .filter(|k| k.get("id").and_then(|i| i.as_str()) == Some(target.as_str()))
                    .collect();
                if !id_matches.is_empty() {
                    id_matches
                } else {
                    arr.iter()
                        .filter(|k| k.get("name").and_then(|n| n.as_str()) == Some(target.as_str()))
                        .collect()
                }
            };
            match matches.as_slice() {
                [] => CliResponse::error_with_suggestion(
                    format!("API key '{target}' not found"),
                    "NOT_FOUND",
                    "Run 'neomind api-key list' to see existing keys",
                ),
                [first, rest @ ..] => {
                    let id = first.get("id").and_then(|i| i.as_str()).unwrap_or_default();
                    let resolved_name = first
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or(target.as_str());
                    client.delete(&format!("/auth/keys/{id}")).await?;
                    let note = if rest.is_empty() {
                        String::new()
                    } else {
                        format!(
                            " ({} more key(s) share this name — rerun to delete the next)",
                            rest.len()
                        )
                    };
                    CliResponse::success(
                        serde_json::json!({ "deleted_id": id, "name": resolved_name }),
                        format!("Deleted API key '{resolved_name}' (id {id}){note}"),
                    )
                }
            }
        }
    };
    Ok((resp, fmt))
}

/// Run operation ledger inspection commands (`operation get` / `operation list`).
pub async fn run_operation_cmd(cmd: OperationCommand) -> Result<(CliResponse, OutputFormat)> {
    run_operation_cmd_with_context(cmd, &DispatchContext::default()).await
}

pub async fn run_operation_cmd_with_context(
    cmd: OperationCommand,
    ctx: &DispatchContext,
) -> Result<(CliResponse, OutputFormat)> {
    let client = ctx.api_client();
    let fmt = ctx.output_format();
    let resp = match cmd {
        OperationCommand::Get { id } => crate::operation::get_operation(&client, &id).await?,
        OperationCommand::List {
            session_id,
            status,
            limit,
        } => {
            crate::operation::list_operations(
                &client,
                session_id.as_deref(),
                status.as_deref(),
                limit,
            )
            .await?
        }
    };
    Ok((resp, fmt))
}

#[cfg(test)]
mod handler_helper_tests {
    use super::parse_component_ids_arg;
    use serde_json::json;

    #[test]
    fn parse_component_ids_arg_accepts_json_bare_and_csv() {
        assert_eq!(
            parse_component_ids_arg(r#"["c1","c2"]"#).unwrap(),
            json!(["c1", "c2"])
        );
        assert_eq!(
            parse_component_ids_arg("w-legacy-f2").unwrap(),
            json!(["w-legacy-f2"])
        );
        assert_eq!(
            parse_component_ids_arg("w1, w2").unwrap(),
            json!(["w1", "w2"])
        );
    }

    #[test]
    fn resolve_transform_code_rejects_empty_and_dev_null() {
        assert!(super::resolve_transform_code(Some(""), None, None, &None).is_err());
        assert!(super::resolve_transform_code(Some("   \n\t "), None, None, &None).is_err());
        #[cfg(unix)]
        assert!(
            super::resolve_transform_code(
                None,
                Some(std::path::Path::new("/dev/null")),
                None,
                &None,
            )
            .is_err()
        );
        let empty_body = serde_json::from_value(json!({"code": ""})).unwrap();
        assert!(super::resolve_transform_code(None, None, None, &Some(empty_body)).is_err());
        let ok_body = serde_json::from_value(json!({"code": "return {};"})).unwrap();
        assert_eq!(
            super::resolve_transform_code(None, None, None, &Some(ok_body)).unwrap(),
            Some("return {};".to_string())
        );
    }

    #[test]
    fn transform_create_accepts_params_alias_for_body() {
        use clap::Parser;
        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            cmd: super::TransformCommand,
        }
        let parsed = TestCli::try_parse_from([
            "transform",
            "create",
            "--params",
            r#"{"name":"x","scope":"device:1","code":"return {};"}"#,
        ])
        .expect("--params alias must parse");
        match parsed.cmd {
            super::TransformCommand::Create { body, .. } => {
                assert!(body.unwrap().contains("return {};"));
            }
            _ => panic!("expected Create"),
        }
    }

    #[test]
    fn parse_transform_body_object_supports_body_file() {
        let dir =
            std::env::temp_dir().join(format!("neomind-body-file-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let good = dir.join("rule.json");
        std::fs::write(
            &good,
            r#"{"name":"cat","scope":"device:9999","code":"return {};","origin":"extension:demo-ext"}"#,
        )
        .unwrap();
        let parsed = super::parse_transform_body_object(None, Some(&good))
            .unwrap()
            .unwrap();
        assert_eq!(parsed["name"], "cat");
        assert_eq!(parsed["scope"], "device:9999");

        let bad_arr = dir.join("arr.json");
        std::fs::write(&bad_arr, "[1,2,3]").unwrap();
        assert!(super::parse_transform_body_object(None, Some(&bad_arr)).is_err());

        let missing = dir.join("missing.json");
        assert!(super::parse_transform_body_object(None, Some(&missing)).is_err());

        let too_big = dir.join("big.json");
        let big_payload = vec![b' '; (super::MAX_TRANSFORM_BODY_FILE_BYTES as usize) + 1];
        std::fs::write(&too_big, big_payload).unwrap();
        let big_err = super::parse_transform_body_object(None, Some(&too_big))
            .unwrap_err()
            .to_string();
        assert!(big_err.contains("too large"), "{big_err}");

        assert!(super::parse_transform_body_object(None, Some(&dir)).is_err());

        // `--code-file` must enforce the same regular-file and 1 MiB bounds as `--body-file`.
        let good_code = dir.join("good.js");
        std::fs::write(&good_code, "return { ok: 1 };").unwrap();
        assert_eq!(
            super::resolve_transform_code(None, Some(&good_code), None, &None)
                .unwrap()
                .as_deref(),
            Some("return { ok: 1 };")
        );
        let big_code_err = super::resolve_transform_code(None, Some(&too_big), None, &None)
            .unwrap_err()
            .to_string();
        assert!(big_code_err.contains("too large"), "{big_code_err}");
        assert!(super::resolve_transform_code(None, Some(&dir), None, &None).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clap_rejects_conflicting_body_and_extension_command_flags() {
        use clap::Parser;
        assert!(
            super::Args::try_parse_from([
                "neomind",
                "transform",
                "create",
                "--body",
                "{}",
                "--body-file",
                "/tmp/x.json",
            ])
            .is_err()
        );
        assert!(
            super::Args::try_parse_from([
                "neomind",
                "transform",
                "update",
                "tf-1",
                "--body",
                "{}",
                "--body-file",
                "/tmp/x.json",
            ])
            .is_err()
        );
        assert!(
            super::Args::try_parse_from([
                "neomind",
                "extension",
                "commands",
                "--search",
                "weather",
                "--command",
                "get_weather",
            ])
            .is_err()
        );
        assert!(
            super::Args::try_parse_from([
                "neomind",
                "extension",
                "commands",
                "--search",
                "weather",
                "--all",
            ])
            .is_err()
        );
    }
}

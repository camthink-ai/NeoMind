//! Rules engine handlers.

use axum::{
    Json,
    extract::{Path, Query, State},
};
use chrono;
use serde_json::{Value, json};

use neomind_devices::MetricDataType as DeviceMetricDataType;
use neomind_rules::{
    ComparisonOperator, CompiledRule, LogicalOperator, NotifySeverity, RuleAction, RuleCondition,
    RuleId, RuleTrigger,
};

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

/// Detailed rule info for API responses.
#[derive(Debug, serde::Serialize)]
struct RuleDetailDto {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    enabled: bool,
    trigger_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_triggered: Option<String>,
    created_at: String,
    updated_at: String,
    trigger: Value,
    condition: Value,    // Changed to Value to handle different condition types
    actions: Vec<Value>, // Changed to Value for frontend-compatible format
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cooldown: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    for_duration: Option<u64>,
    dsl_preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<Value>, // Frontend UI state for proper restoration on edit
}

/// Simple rule info for list responses.
#[derive(Debug, serde::Serialize)]
struct RuleDto {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    enabled: bool,
    trigger_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_triggered: Option<String>,
    created_at: String,
    updated_at: String,
    trigger: Value,
    condition: Value,
    actions: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cooldown: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    for_duration: Option<u64>,
    dsl_preview: String,
}

/// Request body for enabling/disabling a rule.
#[derive(utoipa::ToSchema, Debug, serde::Deserialize)]
pub struct SetRuleStatusRequest {
    pub enabled: bool,
}

fn lookup_input_for_source<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    source_key: &str,
    query_source_key: &str,
    metric: &str,
    allow_generic_value: bool,
) -> Option<&'a serde_json::Value> {
    if !source_key.is_empty()
        && let Some(v) = obj.get(source_key)
    {
        return Some(v);
    }
    if !query_source_key.is_empty()
        && query_source_key != source_key
        && let Some(v) = obj.get(query_source_key)
    {
        return Some(v);
    }
    if allow_generic_value {
        for key in ["value", "input"] {
            if let Some(v) = obj.get(key) {
                return Some(v);
            }
        }
    }
    if !metric.is_empty() {
        if let Some(v) = obj.get(metric) {
            return Some(v);
        }
        if let Some(tail) = metric.rsplit('.').next()
            && tail != metric
            && let Some(v) = obj.get(tail)
        {
            return Some(v);
        }
        // Dotted nested-object walk: e.g. `{"values": {"battery": 15}}` for `values.battery`.
        if metric.contains('.') {
            let mut cur: Option<&serde_json::Value> = None;
            for (idx, part) in metric.split('.').enumerate() {
                cur = if idx == 0 {
                    obj.get(part)
                } else {
                    cur.and_then(|v| v.as_object()).and_then(|m| m.get(part))
                };
                if cur.is_none() {
                    break;
                }
            }
            if cur.is_some() {
                return cur;
            }
        }
        // Full DataSourceId key match for single-leaf rules only:
        // e.g. `{"device:freezer-c-02:temp_cal": -13.5}` for `temp_cal`.
        // Never enable on compound (`Logical`) rules where multiple devices
        // share the same metric name — exact source_key / query_source_key
        // already matched above, and fuzzy suffix matching would cross-contaminate
        // a partial-override test onto another device's leaf condition.
        if allow_generic_value {
            let suffix = format!(":{metric}");
            if let Some((_, v)) = obj
                .iter()
                .find(|(k, _)| k.matches(':').count() >= 2 && k.ends_with(&suffix))
            {
                return Some(v);
            }
        }
    }
    None
}

#[cfg_attr(not(test), allow(dead_code))]
fn lookup_input_field<'a>(
    obj: &'a serde_json::Map<String, serde_json::Value>,
    metric: &str,
) -> Option<&'a serde_json::Value> {
    lookup_input_for_source(obj, "", "", metric, true)
}

fn extract_input_for_source(
    body: &serde_json::Value,
    source_key: &str,
    query_source_key: &str,
    metric: &str,
    allow_generic_value: bool,
) -> (Option<f64>, Option<String>) {
    if let Some(obj) = body.as_object() {
        if let Some(v) = lookup_input_for_source(
            obj,
            source_key,
            query_source_key,
            metric,
            allow_generic_value,
        ) {
            return (v.as_f64(), v.as_str().map(str::to_string));
        }
        return (None, None);
    }
    if allow_generic_value {
        return (body.as_f64(), body.as_str().map(str::to_string));
    }
    (None, None)
}

fn collect_condition_leaf_metrics(cond: &RuleCondition, out: &mut Vec<String>) {
    match cond {
        RuleCondition::Comparison { source, .. } | RuleCondition::Range { source, .. } => {
            let key = source.field_path.clone();
            if !out.contains(&key) {
                out.push(key);
            }
        }
        RuleCondition::Logical { conditions, .. } => {
            for sub in conditions {
                collect_condition_leaf_metrics(sub, out);
            }
        }
    }
}

fn logical_operator_label(op: neomind_rules::LogicalOperator) -> &'static str {
    match op {
        neomind_rules::LogicalOperator::And => "and",
        neomind_rules::LogicalOperator::Or => "or",
        neomind_rules::LogicalOperator::Not => "not",
    }
}

struct RuleConditionTestOutcome {
    condition_met: bool,
    value_used: Option<neomind_rules::RuleValue>,
    value_source: &'static str,
    matched_input: bool,
    operator: String,
    threshold: Option<f64>,
    range_min: Option<f64>,
    range_max: Option<f64>,
    sub_results: Option<Vec<serde_json::Value>>,
    detail: serde_json::Value,
}

fn eval_rule_condition_for_test<'a>(
    state: &'a ServerState,
    condition: &'a RuleCondition,
    body: Option<&'a serde_json::Value>,
    allow_generic_value: bool,
) -> std::pin::Pin<
    Box<
        dyn std::future::Future<Output = Result<RuleConditionTestOutcome, ErrorResponse>>
            + Send
            + 'a,
    >,
> {
    Box::pin(async move {
        match condition {
            RuleCondition::Logical {
                operator,
                conditions,
            } => {
                if conditions.is_empty() {
                    return Err(ErrorResponse::bad_request(
                        "Cannot test logical condition with no sub-conditions.",
                    ));
                }
                let mut child_outcomes = Vec::with_capacity(conditions.len());
                for sub in conditions {
                    child_outcomes
                        .push(eval_rule_condition_for_test(state, sub, body, false).await?);
                }
                let condition_met = match operator {
                    neomind_rules::LogicalOperator::And => {
                        child_outcomes.iter().all(|c| c.condition_met)
                    }
                    neomind_rules::LogicalOperator::Or => {
                        child_outcomes.iter().any(|c| c.condition_met)
                    }
                    neomind_rules::LogicalOperator::Not => {
                        !child_outcomes.iter().any(|c| c.condition_met)
                    }
                };
                let mut distinct_sources: Vec<&'static str> = Vec::new();
                let mut matched_input = false;
                let mut sub_results = Vec::with_capacity(child_outcomes.len());
                for c in child_outcomes {
                    matched_input |= c.matched_input;
                    if !distinct_sources.contains(&c.value_source) {
                        distinct_sources.push(c.value_source);
                    }
                    sub_results.push(c.detail);
                }
                let value_source = if distinct_sources.len() == 1 {
                    distinct_sources[0]
                } else {
                    "mixed"
                };
                let op_label = logical_operator_label(*operator);
                let detail = json!({
                    "condition_type": "logical",
                    "operator": op_label,
                    "value_source": value_source,
                    "condition_met": condition_met,
                    "sub_results": sub_results,
                });
                Ok(RuleConditionTestOutcome {
                    condition_met,
                    value_used: None,
                    value_source,
                    matched_input,
                    operator: op_label.to_string(),
                    threshold: None,
                    range_min: None,
                    range_max: None,
                    sub_results: Some(sub_results),
                    detail,
                })
            }
            RuleCondition::Comparison {
                source,
                operator,
                threshold,
                threshold_value,
            } => {
                eval_leaf_condition_for_test(
                    state,
                    source,
                    Some((*operator, *threshold, threshold_value.as_deref())),
                    None,
                    body,
                    allow_generic_value,
                )
                .await
            }
            RuleCondition::Range { source, min, max } => {
                eval_leaf_condition_for_test(
                    state,
                    source,
                    None,
                    Some((*min, *max)),
                    body,
                    allow_generic_value,
                )
                .await
            }
        }
    })
}

async fn eval_leaf_condition_for_test(
    state: &ServerState,
    source: &neomind_core::datasource::DataSourceId,
    comparison: Option<(ComparisonOperator, f64, Option<&str>)>,
    range: Option<(f64, f64)>,
    body: Option<&serde_json::Value>,
    allow_generic_value: bool,
) -> Result<RuleConditionTestOutcome, ErrorResponse> {
    let metric = source.field_path.clone();
    let source_key = source.storage_key();

    // For Device sources, resolve device name → device ID.
    // Extension/Transform sources use the ID as-is.
    let query_source = if source.source_type == neomind_core::datasource::DataSourceType::Device {
        let device_id = match state
            .devices
            .service
            .get_device_by_name(&source.source_id)
            .await
        {
            Some(device) => {
                tracing::debug!(
                    source_name = %source.source_id,
                    resolved_device_id = %device.device_id,
                    "Resolved device name to device ID"
                );
                device.device_id
            }
            None => source.source_id.clone(),
        };
        neomind_core::datasource::DataSourceId::device(&device_id, &source.field_path)
    } else {
        source.clone()
    };
    let query_source_key = query_source.storage_key();

    let (input_value, input_text) = body
        .map(|b| {
            extract_input_for_source(
                b,
                &source_key,
                &query_source_key,
                &metric,
                allow_generic_value,
            )
        })
        .unwrap_or((None, None));

    // Get current value from the value provider
    let mut current_value = state
        .automation
        .rule_engine
        .get_value_provider()
        .get_by_source(&query_source);

    // User-supplied test input takes priority over live/historical data.
    let mut used_input_value = false;
    if let Some(n) = input_value {
        current_value = Some(neomind_rules::RuleValue::Number(n));
        used_input_value = true;
    } else if let Some(s) = input_text {
        current_value = Some(neomind_rules::RuleValue::Text(s));
        used_input_value = true;
    }

    // Virtual-metric shortcut (on-demand evaluation).
    if current_value.is_none()
        && query_source.source_type == neomind_core::datasource::DataSourceType::Device
        && neomind_rules::VIRTUAL_METRICS.contains(&query_source.field_path.as_str())
    {
        if query_source.field_path == neomind_rules::DEVICE_ONLINE_METRIC {
            let status = state
                .devices
                .service
                .get_device_connection_status(&query_source.source_id)
                .await;
            let val = if matches!(status, neomind_devices::ConnectionStatus::Connected) {
                1.0
            } else {
                0.0
            };
            current_value = Some(neomind_rules::RuleValue::Number(val));
        } else if query_source.field_path == neomind_rules::DEVICE_TRANSPORT_CONNECTED_METRIC {
            let connected = state
                .devices
                .service
                .get_all_device_statuses()
                .await
                .get(&query_source.source_id)
                .map(|s| s.transport_connected)
                .unwrap_or(false);
            current_value = Some(neomind_rules::RuleValue::Number(if connected {
                1.0
            } else {
                0.0
            }));
        } else if query_source.field_path == "__last_seen_age_secs" {
            let last_seen = state
                .devices
                .service
                .get_device_last_seen(&query_source.source_id)
                .await;
            if last_seen > 0 {
                let age = (chrono::Utc::now().timestamp() - last_seen).max(0) as f64;
                let offline_timeout = state
                    .devices
                    .service
                    .effective_offline_timeout(&query_source.source_id)
                    as f64;
                let metric_value = if age >= offline_timeout { age } else { 0.0 };
                current_value = Some(neomind_rules::RuleValue::Number(metric_value));
            } else {
                return Err(ErrorResponse::bad_request(format!(
                    "Cannot test rule: device '{}' has never reported data (last_seen=0), \
                     so `__last_seen_age_secs` is undefined. Wait for the device to publish \
                     at least one telemetry point, then retry.",
                    query_source.source_id
                ))
                .with_hint(
                    "1. Verify the device is online and publishing: neomind device get <ID>\n\
                     2. Send a test data point: neomind device write-metric <ID> --metric <METRIC> --value <VALUE>\n\
                     3. Then retry the rule test.",
                ));
            }
        }
    } else if current_value.is_none()
        && query_source.source_type == neomind_core::datasource::DataSourceType::Extension
        && query_source.field_path == neomind_rules::EXTENSION_ONLINE_METRIC
    {
        let running = state
            .extensions
            .runtime
            .list()
            .await
            .iter()
            .any(|e| e.metadata.id == query_source.source_id && e.is_running);
        current_value = Some(neomind_rules::RuleValue::Number(if running {
            1.0
        } else {
            0.0
        }));
    }

    let telemetry_source_id = match query_source.source_type {
        neomind_core::datasource::DataSourceType::Device => {
            format!("device:{}", query_source.source_id)
        }
        neomind_core::datasource::DataSourceType::Extension => {
            format!("extension:{}", query_source.source_id)
        }
        neomind_core::datasource::DataSourceType::Transform => {
            format!("transform:{}", query_source.source_id)
        }
        neomind_core::datasource::DataSourceType::Ai => {
            format!("ai:{}", query_source.source_id)
        }
        neomind_core::datasource::DataSourceType::System => {
            format!("system:{}", query_source.source_id)
        }
    };
    let metric_variants = vec![
        metric.clone(),
        format!("values.{}", metric),
        format!("value.{}", metric),
        format!("data.{}", metric),
        format!("telemetry.{}", metric),
    ];

    let mut telemetry_value: Option<neomind_rules::RuleValue> = None;
    let mut historical_source = "none";

    if current_value.is_none() {
        for metric_variant in &metric_variants {
            let result = state
                .devices
                .telemetry
                .latest(&telemetry_source_id, metric_variant)
                .await;
            match result {
                Ok(Some(point)) => {
                    telemetry_value = match &point.value {
                        neomind_devices::MetricValue::Float(v) => {
                            Some(neomind_rules::RuleValue::Number(*v))
                        }
                        neomind_devices::MetricValue::Integer(v) => {
                            Some(neomind_rules::RuleValue::Number(*v as f64))
                        }
                        neomind_devices::MetricValue::Boolean(v) => {
                            Some(neomind_rules::RuleValue::Number(if *v { 1.0 } else { 0.0 }))
                        }
                        neomind_devices::MetricValue::String(s) => {
                            Some(neomind_rules::RuleValue::Text(s.clone()))
                        }
                        _ => None,
                    };
                    if telemetry_value.is_some() {
                        historical_source = "historical";
                        break;
                    }
                }
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(
                        "Failed to query time series for {}/{}: {}",
                        telemetry_source_id,
                        metric_variant,
                        e
                    );
                    continue;
                }
            }
        }
    }

    let is_current = current_value.is_some();
    let used_value = current_value.or(telemetry_value);
    let value_source = if used_input_value {
        "input"
    } else if is_current {
        "current"
    } else {
        historical_source
    };

    let Some(rv) = used_value.as_ref() else {
        return Err(ErrorResponse::bad_request(format!(
            "Cannot test rule: source '{}' has no data for metric '{}'.",
            query_source_key, metric
        ))
        .with_hint(
            "The data source must have produced data at least once before testing rules.\n\
             1. Check source status: neomind device get <ID> / neomind extension get <ID>\n\
             2. Send test data: neomind device write-metric <ID> --metric <METRIC> --value <VALUE>\n\
             3. Or pass `--input` with test values, then retry: neomind rule test <RULE_ID>",
        ));
    };

    let (condition_met, op_label, threshold_opt, range_min, range_max, detail) =
        if let Some((op, threshold, threshold_value)) = comparison {
            let met = match rv {
                neomind_rules::RuleValue::Number(v) => op.evaluate(*v, threshold),
                neomind_rules::RuleValue::Text(s) => {
                    let fallback = threshold.to_string();
                    let t = threshold_value.unwrap_or(&fallback);
                    op.evaluate_str(s, t)
                }
            };
            let sym = op.symbol().to_string();
            let detail = json!({
                "condition_type": "comparison",
                "source": query_source_key,
                "metric": metric,
                "operator": sym,
                "threshold": threshold,
                "value_used": rv,
                "value_source": value_source,
                "condition_met": met,
            });
            (met, sym, Some(threshold), None, None, detail)
        } else if let Some((min, max)) = range {
            let met = rv
                .as_number()
                .map(|v| v >= min && v <= max)
                .unwrap_or(false);
            let detail = json!({
                "condition_type": "range",
                "source": query_source_key,
                "metric": metric,
                "operator": "between",
                "range_min": min,
                "range_max": max,
                "value_used": rv,
                "value_source": value_source,
                "condition_met": met,
            });
            (
                met,
                "between".to_string(),
                None,
                Some(min),
                Some(max),
                detail,
            )
        } else {
            unreachable!("leaf condition must be comparison or range");
        };

    Ok(RuleConditionTestOutcome {
        condition_met,
        value_used: used_value,
        value_source,
        matched_input: used_input_value,
        operator: op_label,
        threshold: threshold_opt,
        range_min,
        range_max,
        sub_results: None,
        detail,
    })
}

/// Convert ComparisonOperator to symbol string for frontend
fn operator_to_symbol(op: &ComparisonOperator) -> &'static str {
    match op {
        ComparisonOperator::GreaterThan => ">",
        ComparisonOperator::LessThan => "<",
        ComparisonOperator::GreaterEqual => ">=",
        ComparisonOperator::LessEqual => "<=",
        ComparisonOperator::Equal => "==",
        ComparisonOperator::NotEqual => "!=",
        ComparisonOperator::Contains => "contains",
        ComparisonOperator::StartsWith => "starts_with",
        ComparisonOperator::EndsWith => "ends_with",
        ComparisonOperator::Regex => "regex",
    }
}

/// Convert NotifySeverity to frontend-compatible string
fn notify_severity_to_string(severity: &NotifySeverity) -> &'static str {
    match severity {
        NotifySeverity::Info => "info",
        NotifySeverity::Warning => "warning",
        NotifySeverity::Critical => "critical",
        NotifySeverity::Emergency => "emergency",
    }
}

/// Convert RuleCondition to frontend-compatible JSON Value
fn condition_to_json(cond: &RuleCondition) -> Value {
    match cond {
        RuleCondition::Comparison {
            source,
            operator,
            threshold,
            threshold_value,
        } => {
            let mut json = json!({
                "condition_type": "comparison",
                "source": source.storage_key(),
                "source_type": match source.source_type {
                    neomind_core::datasource::DataSourceType::Device => "device",
                    neomind_core::datasource::DataSourceType::Extension => "extension",
                    neomind_core::datasource::DataSourceType::Transform => "transform",
                    neomind_core::datasource::DataSourceType::Ai => "ai",
                    neomind_core::datasource::DataSourceType::System => "system",
                },
                "source_id": source.source_id,
                "metric": source.field_path,
                "operator": operator_to_symbol(operator),
                "threshold": threshold,
            });
            if let Some(tv) = threshold_value {
                json["threshold_value"] = json!(tv);
            }
            json
        }
        RuleCondition::Range { source, min, max } => {
            json!({
                "condition_type": "range",
                "source": source.storage_key(),
                "source_type": match source.source_type {
                    neomind_core::datasource::DataSourceType::Device => "device",
                    neomind_core::datasource::DataSourceType::Extension => "extension",
                    neomind_core::datasource::DataSourceType::Transform => "transform",
                    neomind_core::datasource::DataSourceType::Ai => "ai",
                    neomind_core::datasource::DataSourceType::System => "system",
                },
                "source_id": source.source_id,
                "metric": source.field_path,
                "operator": "between",
                "min": min,
                "max": max,
            })
        }
        RuleCondition::Logical {
            operator,
            conditions,
        } => {
            json!({
                "condition_type": "logical",
                "operator": match operator {
                    LogicalOperator::And => "and",
                    LogicalOperator::Or => "or",
                    LogicalOperator::Not => "not",
                },
                "conditions": conditions.iter().map(condition_to_json).collect::<Vec<_>>(),
            })
        }
    }
}

/// Convert RuleAction to frontend-compatible JSON Value
fn action_to_json(action: &RuleAction) -> Value {
    match action {
        RuleAction::Notify { message, severity } => {
            json!({
                "type": "notify",
                "message": message,
                "severity": notify_severity_to_string(severity),
            })
        }
        RuleAction::Execute {
            target,
            target_type,
            command,
            params,
        } => {
            json!({
                "type": "execute",
                "target": target,
                "target_type": match target_type {
                    neomind_rules::ExecuteTarget::Device => "device",
                    neomind_rules::ExecuteTarget::Extension => "extension",
                },
                "command": command,
                "params": params,
            })
        }
        RuleAction::TriggerAgent {
            agent_id,
            input,
            data,
        } => {
            json!({
                "type": "trigger_agent",
                "agent_id": agent_id,
                "input": input,
                "data": data,
            })
        }
        RuleAction::RunOperator { agent_id } => {
            json!({
                "type": "run_operator",
                "agent_id": agent_id,
            })
        }
    }
}

impl From<&CompiledRule> for RuleDetailDto {
    fn from(rule: &CompiledRule) -> Self {
        // Convert RuleCondition to frontend-compatible JSON format
        let condition_json = rule
            .condition
            .as_ref()
            .map(condition_to_json)
            .unwrap_or_else(|| json!({"condition_type": "none"}));

        // Convert actions to frontend-compatible format
        let actions_json: Vec<Value> = rule.actions.iter().map(action_to_json).collect();

        // Convert trigger
        let trigger_json = match &rule.trigger {
            RuleTrigger::DataChange { sources } => json!({
                "trigger_type": "data_change",
                "sources": sources.iter().map(|s: &neomind_core::datasource::DataSourceId| s.storage_key()).collect::<Vec<_>>(),
            }),
            RuleTrigger::Schedule { cron } => json!({
                "trigger_type": "schedule",
                "cron": cron,
            }),
            RuleTrigger::Manual => json!({
                "trigger_type": "manual",
            }),
        };

        Self {
            id: rule.id.to_string(),
            name: rule.name.clone(),
            description: rule.description.clone(),
            enabled: rule.enabled,
            trigger_count: rule.state.trigger_count,
            last_triggered: rule.state.last_triggered.map(|dt| dt.to_rfc3339()),
            created_at: rule.created_at.to_rfc3339(),
            updated_at: rule.updated_at.to_rfc3339(),
            trigger: trigger_json,
            condition: condition_json,
            actions: actions_json,
            tags: if rule.tags.is_empty() {
                None
            } else {
                Some(rule.tags.clone())
            },
            cooldown: Some(rule.cooldown.as_millis() as u64),
            for_duration: rule.for_duration.map(|d| d.as_millis() as u64),
            dsl_preview: rule.dsl_preview.clone(),
            source: rule.source.clone(),
        }
    }
}

/// List rules.
///
/// GET /api/rules
#[utoipa::path(
    get,
    path = "/api/rules",
    tag = "rules",
    responses(
        (status = 200, description = "All rules"),
    )
)]
pub async fn list_rules_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    let rules = state.automation.rule_engine.list_rules().await;
    let dtos: Vec<RuleDto> = rules
        .into_iter()
        .map(|r| {
            let actions_json: Vec<Value> = r.actions.iter().map(action_to_json).collect();
            let condition_json = r
                .condition
                .as_ref()
                .map(condition_to_json)
                .unwrap_or_else(|| json!({"condition_type": "none"}));
            let trigger_json = match &r.trigger {
                RuleTrigger::DataChange { sources } => json!({
                    "trigger_type": "data_change",
                    "sources": sources.iter().map(|s| s.storage_key()).collect::<Vec<_>>(),
                }),
                RuleTrigger::Schedule { cron } => json!({
                    "trigger_type": "schedule",
                    "cron": cron,
                }),
                RuleTrigger::Manual => json!({
                    "trigger_type": "manual",
                }),
            };

            RuleDto {
                id: r.id.to_string(),
                name: r.name,
                description: r.description.clone(),
                enabled: r.enabled,
                trigger_count: r.state.trigger_count,
                last_triggered: r.state.last_triggered.map(|dt| dt.to_rfc3339()),
                created_at: r.created_at.to_rfc3339(),
                updated_at: r.updated_at.to_rfc3339(),
                trigger: trigger_json,
                condition: condition_json,
                actions: actions_json,
                tags: if r.tags.is_empty() {
                    None
                } else {
                    Some(r.tags.clone())
                },
                cooldown: Some(r.cooldown.as_millis() as u64),
                for_duration: r.for_duration.map(|d| d.as_millis() as u64),
                dsl_preview: r.dsl_preview.clone(),
            }
        })
        .collect();

    ok(json!({
        "rules": dtos,
        "count": dtos.len(),
    }))
}

/// Get a rule by ID.
///
/// GET /api/rules/:id
#[utoipa::path(
    get,
    path = "/api/rules/{id}",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    responses(
        (status = 200, description = "One rule"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_rule_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    let rule = state
        .automation
        .rule_engine
        .get_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    let dto = RuleDetailDto::from(&rule);
    let history = state
        .automation
        .rule_engine
        .get_rule_history(&rule_id)
        .await;

    ok(json!({
        "rule": dto,
        "history": history,
    }))
}

/// Update a rule.
///
/// PUT /api/rules/:id
#[utoipa::path(
    put,
    path = "/api/rules/{id}",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Rule updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_rule_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(mut req): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    use crate::validator::{validate_required_string, validate_string_length};

    // Fail-loud validation on update: reject unknown top-level keys (such as
    // CLI flat flags `trigger_device`, `metric`, `operator`, `threshold`,
    // `for_duration_ms`, `cooldown_ms`, `duration`) and misplaced timing keys
    // nested inside `condition` rather than letting serde silently drop them.
    const UPDATE_ALLOWED_FIELDS: &[&str] = &[
        "id",
        "name",
        "description",
        "enabled",
        "source",
        "trigger",
        "condition",
        "actions",
        "tags",
        "cooldown",
        "for_duration",
        "state",
        "dsl_preview",
        "created_at",
        "updated_at",
    ];
    let top_obj = req
        .as_object()
        .ok_or_else(|| ErrorResponse::bad_request("Rule update body must be a JSON object"))?;
    let unknown_top: Vec<&str> = top_obj
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !UPDATE_ALLOWED_FIELDS.contains(k))
        .collect();
    if !unknown_top.is_empty() {
        return Err(ErrorResponse::bad_request(format!(
            "Unknown rule update fields: {}. Supported fields: {}.",
            unknown_top.join(", "),
            UPDATE_ALLOWED_FIELDS.join(", ")
        ))
        .with_hint(
            "Top-level timing keys are 'for_duration' (ms) and 'cooldown' (ms), not 'for_duration_ms'/'cooldown_ms'/'duration'. \
             For single-metric updates use CLI flags: neomind rule update <ID> [--name <NAME>] [--threshold <VAL>] [--notify <TEXT>] [--severity <SEV>] [--cooldown <MS>] [--for-duration <MS>]."
                .to_string(),
        ));
    }
    if let Some(cond) = top_obj.get("condition") {
        let nested_timing = find_nested_timing_in_condition(cond);
        if !nested_timing.is_empty() {
            return Err(ErrorResponse::bad_request(format!(
                "Misplaced timing field(s) {} inside 'condition'.",
                nested_timing.join(", ")
            ))
            .with_hint(
                "Place 'for_duration' (ms) and 'cooldown' (ms) at the top level of the rule JSON, not inside 'condition'."
                    .to_string(),
            ));
        }
    }

    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    // Unknown-field rejection: a body mixing valid fields with unrecognized
    // ones (e.g. create-style flag names such as "trigger_device") must fail
    // loudly instead of silently dropping the unknown half and reporting a
    // no-op update as success (T4 552 trace full--multi-turn-correction--en--r0:
    // `rule update --body '{"name":...,"trigger_device":"sensor-002",...}'`
    // returned success with the rule still pointing at sensor-001). The whole
    // request is rejected; nothing is written.
    const UPDATE_FIELDS: &[&str] = &[
        "name",
        "description",
        "enabled",
        "source",
        "condition",
        "trigger",
        "actions",
    ];
    // Keys the full-definition path deserializes into CompiledRule; accepted
    // so a frontend full-rule PUT (tags/cooldown/…) is not rejected, but they
    // do not count as update fields on their own.
    const PASSTHROUGH_KEYS: &[&str] = &[
        "id",
        "tags",
        "cooldown",
        "for_duration",
        "state",
        "dsl_preview",
        "created_at",
        "updated_at",
    ];
    let obj = req
        .as_object()
        .ok_or_else(|| ErrorResponse::bad_request("Rule update body must be a JSON object"))?;
    let unknown: Vec<&str> = obj
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !UPDATE_FIELDS.contains(k) && !PASSTHROUGH_KEYS.contains(k))
        .collect();
    if !unknown.is_empty() {
        return Err(ErrorResponse::bad_request(format!(
            "Unknown rule update fields: {}. Supported update fields: {}. The request was NOT applied. \
             To change what a rule watches, send the full definition (trigger/condition/actions).",
            unknown.join(", "),
            UPDATE_FIELDS.join(", ")
        ))
        .with_hint(
            "Rule update accepts name/description/enabled/source or a full trigger/condition/actions \
             definition; unknown fields are rejected so a silent no-op update cannot report success."
                .to_string(),
        ));
    }
    if !obj.keys().any(|k| UPDATE_FIELDS.contains(&k.as_str())) {
        return Err(ErrorResponse::bad_request(format!(
            "No supported update fields in body (supported: {}). The request was NOT applied.",
            UPDATE_FIELDS.join(", ")
        )));
    }
    // Metadata keys only take effect on the full-definition path (with
    // trigger/condition/actions, where the whole body is deserialized into
    // CompiledRule and tags/cooldown/for_duration are applied). In a partial
    // update they would be accepted-but-ignored — recreating the silent
    // no-op-success defect — so reject them there instead. On the full path,
    // id/state/created_at/updated_at/dsl_preview remain server-authoritative
    // (overridden from the stored rule / regenerate) by design.
    const METADATA_KEYS: &[&str] = &[
        "id",
        "tags",
        "cooldown",
        "for_duration",
        "state",
        "dsl_preview",
        "created_at",
        "updated_at",
    ];
    let has_full_definition = obj
        .keys()
        .any(|k| matches!(k.as_str(), "condition" | "trigger" | "actions"));
    if !has_full_definition {
        let misused: Vec<&str> = obj
            .keys()
            .map(|k| k.as_str())
            .filter(|k| METADATA_KEYS.contains(k))
            .collect();
        if !misused.is_empty() {
            return Err(ErrorResponse::bad_request(format!(
                "Fields {} are only applied in full-definition updates (with trigger/condition/actions); \
                 in a partial update they would be silently ignored, so the request was NOT applied.",
                misused.join(", ")
            ))
            .with_hint(
                "Send the full rule definition (trigger/condition/actions, plus optional \
                 tags/cooldown/for_duration) to change those fields; partial updates accept only \
                 name/description/enabled/source."
                    .to_string(),
            ));
        }
    }
    // Type checks for the scalar partial fields: a wrong-typed field must be
    // rejected, not silently treated as absent.
    if let Some(v) = obj.get("name")
        && !v.is_string()
    {
        return Err(ErrorResponse::bad_request("'name' must be a string"));
    }
    if let Some(v) = obj.get("description")
        && !v.is_null()
        && !v.is_string()
    {
        return Err(ErrorResponse::bad_request(
            "'description' must be a string or null",
        ));
    }
    if let Some(v) = obj.get("enabled")
        && !v.is_boolean()
    {
        return Err(ErrorResponse::bad_request("'enabled' must be a boolean"));
    }

    // Extract fields from request (clone before potential move)
    let name = req.get("name").and_then(|v| v.as_str()).map(String::from);
    let description = req
        .get("description")
        .and_then(|v| v.as_str())
        .map(String::from);
    let enabled = req.get("enabled").and_then(|v| v.as_bool());
    let source = req.get("source").cloned();

    // Validate name if provided
    if let Some(ref name_value) = name {
        validate_required_string(name_value, "name")?;
        validate_string_length(name_value, "name", 1, 100)?;
    }

    // Validate description if provided
    if let Some(ref desc_value) = description {
        validate_string_length(desc_value, "description", 0, 500)?;
    }

    // Check if the request contains full rule definition (condition, trigger, actions)
    let has_full_definition = req.get("condition").is_some()
        || req.get("trigger").is_some()
        || req.get("actions").is_some();

    if has_full_definition {
        let existing = state
            .automation
            .rule_engine
            .get_rule(&rule_id)
            .await
            .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

        // Normalize `RuleDetailDto`'s `{"condition_type": "none"}` placeholder back to null
        // so round-tripping a Schedule/Manual rule through PUT /api/rules/:id succeeds,
        // and inherit omitted top-level CompiledRule fields from the existing rule so
        // callers updating e.g. only `condition` or `actions` don't hit `missing field trigger`.
        if let Some(obj) = req.as_object_mut() {
            if obj
                .get("condition")
                .and_then(|c| c.get("condition_type"))
                .and_then(|v| v.as_str())
                == Some("none")
            {
                obj.insert("condition".to_string(), serde_json::Value::Null);
            }
            if let Ok(existing_val) = serde_json::to_value(&existing)
                && let Some(existing_obj) = existing_val.as_object()
            {
                for key in [
                    "trigger",
                    "name",
                    "actions",
                    "condition",
                    "for_duration",
                    "cooldown",
                    "tags",
                    "description",
                ] {
                    if !obj.contains_key(key)
                        && let Some(val) = existing_obj.get(key)
                    {
                        obj.insert(key.to_string(), val.clone());
                    }
                }
            }
        }
        // Full update: deserialize the entire JSON body as a CompiledRule
        let mut rule: CompiledRule = serde_json::from_value(req)
            .map_err(|e| ErrorResponse::bad_request(format!("Invalid rule data: {}", e)))?;

        // Preserve the original ID
        rule.id = rule_id.clone();

        // Override name if provided at top level
        if let Some(name) = name {
            rule.name = name;
        }

        // Override description if provided
        if let Some(description) = description {
            rule.description = Some(description);
        }

        // Set source from frontend if provided
        rule.source = source;

        // Preserve runtime state, created_at, and enabled from existing rule
        rule.state = existing.state.clone();
        rule.created_at = existing.created_at;
        rule.enabled = enabled.unwrap_or(existing.enabled);
        let existing = Some(existing);
        rule.updated_at = chrono::Utc::now();

        // Finalize: auto-generate dsl_preview, extract trigger sources
        rule.finalize();

        // changed covers ALL writable fields on this path: compare the new
        // definition against the stored one with volatile keys (id, runtime
        // state, timestamps) stripped. An identical full body is a legal
        // idempotent update: report changed=false and skip the rewrite.
        let strip_volatile = |mut v: serde_json::Value| {
            if let Some(map) = v.as_object_mut() {
                for key in ["id", "state", "created_at", "updated_at"] {
                    map.remove(key);
                }
            }
            v
        };
        if let Some(ref old) = existing
            && strip_volatile(serde_json::to_value(&rule).unwrap_or_default())
                == strip_volatile(serde_json::to_value(old).unwrap_or_default())
        {
            return ok(json!({
                "rule": RuleDetailDto::from(old),
                "updated": true,
                "changed": false,
            }));
        }

        // Validate cron expression for Schedule triggers
        validate_rule_cron(&rule)?;

        // Validate rule against available resources
        {
            let context = build_validation_context(&state).await;
            let result = neomind_rules::RuleValidator::validate_rule(
                &rule.condition,
                &rule.actions,
                &context,
            );
            if !result.is_valid {
                let detail = result
                    .errors
                    .iter()
                    .map(|e| {
                        format!(
                            "- {}{}",
                            e.message,
                            e.field
                                .as_ref()
                                .map(|f| format!(" ({})", f))
                                .unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(ErrorResponse::bad_request(format!(
                    "Rule references unavailable resources:\n{}",
                    detail
                )));
            }
        }

        // Enforce minimum cooldown for virtual-metric rules (e.g. __last_seen_age_secs).
        // Prevents 60s-tick alert spam.
        validate_virtual_metric_policy(&rule)?;

        // Update the rule in the engine
        state
            .automation
            .rule_engine
            .update_rule(rule.clone())
            .await
            .map_err(|e| ErrorResponse::internal(format!("Failed to update rule: {}", e)))?;

        // Persist to store
        if let Some(ref store) = state.automation.rule_store
            && let Err(e) = store.save(&rule)
        {
            tracing::warn!("Failed to save rule to store: {}", e);
        }

        return ok(json!({
            "rule": RuleDetailDto::from(&rule),
            "updated": true,
            "changed": true,
        }));
    }

    // Partial update: get the current rule and update only provided fields
    let mut rule = state
        .automation
        .rule_engine
        .get_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    // Idempotent updates (same values as stored) are legal: report
    // changed=false and leave the stored rule — including updated_at —
    // untouched instead of bumping the timestamp on a no-op.
    let changed = name.as_deref().is_some_and(|n| n != rule.name)
        || description
            .as_deref()
            .is_some_and(|d| rule.description.as_deref() != Some(d))
        || source
            .as_ref()
            .is_some_and(|s| rule.source.as_ref() != Some(s))
        || enabled.is_some_and(|e| e != rule.enabled);
    if !changed {
        return ok(json!({
            "rule": RuleDetailDto::from(&rule),
            "updated": true,
            "changed": false,
        }));
    }

    // Update fields
    if let Some(name) = name {
        rule.name = name;
    }

    if let Some(description) = description {
        rule.description = Some(description);
    }

    // Update source if provided
    if let Some(source) = source {
        rule.source = Some(source);
    }

    // Handle enable/disable
    if let Some(enabled) = enabled {
        rule.enabled = enabled;
    }

    // Finalize to update timestamps etc.
    rule.finalize();

    // Update the rule
    state
        .automation
        .rule_engine
        .update_rule(rule.clone())
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to update rule: {}", e)))?;

    // Also update in persistent store
    if let Some(ref store) = state.automation.rule_store {
        if let Err(e) = store.save(&rule) {
            tracing::warn!("Failed to update rule in store: {}", e);
            // Don't fail the request if persistence fails
        } else {
            tracing::debug!("Updated rule {} in persistent store", rule_id);
        }
    }

    ok(json!({
        "rule": RuleDetailDto::from(&rule),
        "updated": true,
        "changed": true,
    }))
}

/// Delete a rule.
///
/// DELETE /api/rules/:id
#[utoipa::path(
    delete,
    path = "/api/rules/{id}",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    responses(
        (status = 200, description = "Rule deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_rule_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    let removed = state
        .automation
        .rule_engine
        .remove_rule(&rule_id)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to delete rule: {}", e)))?;

    if !removed {
        return Err(ErrorResponse::not_found("Rule"));
    }

    // Also remove from persistent store
    if let Some(ref store) = state.automation.rule_store {
        if let Err(e) = store.delete(&rule_id) {
            tracing::warn!("Failed to delete rule from store: {}", e);
            // Don't fail the request if persistence fails
        } else {
            tracing::debug!("Deleted rule {} from persistent store", rule_id);
        }
    }

    ok(json!({
        "rule_id": id,
        "deleted": true,
    }))
}

/// Enable or disable a rule.
///
/// POST /api/rules/:id/enable
#[utoipa::path(
    post,
    path = "/api/rules/{id}/enable",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    request_body = SetRuleStatusRequest,
    responses(
        (status = 200, description = "Rule enabled/disabled"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn set_rule_status_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Json(req): Json<SetRuleStatusRequest>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    state
        .automation
        .rule_engine
        .set_enabled(&rule_id, req.enabled)
        .await
        .map_err(|e| match e {
            neomind_rules::RuleError::NotFound(_) => ErrorResponse::not_found("Rule"),
            other => ErrorResponse::internal(format!(
                "Failed to {} rule: {}",
                if req.enabled { "enable" } else { "disable" },
                other
            )),
        })?;

    // Also update in persistent store
    if let Some(ref store) = state.automation.rule_store
        && let Some(rule) = state.automation.rule_engine.get_rule(&rule_id).await
    {
        if let Err(e) = store.save(&rule) {
            tracing::warn!("Failed to update rule status in store: {}", e);
            // Don't fail the request if persistence fails
        } else {
            tracing::debug!("Updated rule {} status in persistent store", rule_id);
        }
    }

    ok(json!({
        "rule_id": id,
        "enabled": req.enabled,
    }))
}

/// Test a rule.
///
/// POST /api/rules/:id/test
#[utoipa::path(
    post,
    path = "/api/rules/{id}/test",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Dry-run evaluation against current data"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn test_rule_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Query(params): Query<std::collections::HashMap<String, String>>,
    body: Option<axum::Json<serde_json::Value>>,
) -> HandlerResult<serde_json::Value> {
    // Check if we should also execute actions (not just test condition)
    let execute_actions = params
        .get("execute")
        .map(|v| v == "true" || v == "1")
        .unwrap_or(false);

    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    // Get the rule
    let rule = state
        .automation
        .rule_engine
        .get_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    // Debug: Log the source field to understand the data structure
    tracing::debug!(
        rule_id = %id,
        rule_source = ?rule.source,
        "Rule source field for testing"
    );

    // Extract condition info — v2 model uses Comparison/Range/Logical variants
    let condition = rule
        .condition
        .as_ref()
        .ok_or_else(|| ErrorResponse::bad_request("Cannot test rule: no condition defined"))?;

    let is_logical = matches!(condition, RuleCondition::Logical { .. });
    let body_json = body.as_ref().map(|b| &b.0);
    let non_empty_input_obj = body_json
        .and_then(|v| v.as_object())
        .filter(|obj| !obj.is_empty());

    // Fast-fail before live lookup if a non-empty input object matches zero leaf metrics/sources.
    if let Some(obj) = non_empty_input_obj {
        let mut leaf_sources: Vec<(String, String, String)> = Vec::new();
        fn collect_sources(cond: &RuleCondition, out: &mut Vec<(String, String, String)>) {
            match cond {
                RuleCondition::Comparison { source, .. } | RuleCondition::Range { source, .. } => {
                    out.push((
                        source.storage_key(),
                        source.source_id.clone(),
                        source.field_path.clone(),
                    ));
                }
                RuleCondition::Logical { conditions, .. } => {
                    for sub in conditions {
                        collect_sources(sub, out);
                    }
                }
            }
        }
        collect_sources(condition, &mut leaf_sources);
        let mut any_match = false;
        for (src_key, src_id, metric) in &leaf_sources {
            let resolved_key = match state.devices.service.get_device_by_name(src_id).await {
                Some(dev) => neomind_core::datasource::DataSourceId::device(&dev.device_id, metric)
                    .storage_key(),
                None => src_key.clone(),
            };
            if let Some(v) =
                lookup_input_for_source(obj, src_key, &resolved_key, metric, !is_logical)
                && (v.as_f64().is_some() || v.as_str().is_some())
            {
                any_match = true;
                break;
            }
        }
        if !any_match && !leaf_sources.is_empty() {
            let keys: Vec<&String> = obj.keys().collect();
            let mut expected = Vec::new();
            collect_condition_leaf_metrics(condition, &mut expected);
            let example = if is_logical {
                let pairs: Vec<String> = expected
                    .iter()
                    .map(|m| format!("\"{m}\": <value>"))
                    .collect();
                format!("{{{}}}", pairs.join(", "))
            } else {
                format!(
                    "{{\"{}\": <value>}}` or `{{\"value\": <value>}}",
                    expected[0]
                )
            };
            return Err(ErrorResponse::bad_request(format!(
                "Test input keys {:?} did not match rule metric(s) {:?}{} with a valid numeric/string test value.",
                keys,
                expected,
                if is_logical { "" } else { " (or 'value'/'input')" }
            ))
            .with_hint(format!(
                "Pass `{}` to `--input` (pass `{{}}` to test against live telemetry).",
                example
            )));
        }
    }

    let outcome = eval_rule_condition_for_test(&state, condition, body_json, !is_logical).await?;
    let condition_met = outcome.condition_met;

    // If execute=true and condition is met, actually execute the rule actions
    let execution_result = if execute_actions && condition_met {
        tracing::info!(
            rule_id = %id,
            rule_name = %rule.name,
            "Executing rule actions via test endpoint"
        );
        Some(state.automation.rule_engine.execute_rule(&rule_id).await)
    } else {
        None
    };

    let mut response = json!({
        "rule_id": id,
        "rule_name": rule.name,
        "condition_met": condition_met,
        "value_used": outcome.value_used,
        "value_source": outcome.value_source,
        "threshold": outcome.threshold,
        "operator": outcome.operator,
    });

    // Add range bounds for Range conditions
    if let (Some(min), Some(max)) = (outcome.range_min, outcome.range_max) {
        response["range_min"] = json!(min);
        response["range_max"] = json!(max);
    }

    // Add per-sub-condition breakdown for Logical conditions
    if let Some(sub_results) = outcome.sub_results {
        response["sub_results"] = json!(sub_results);
    }

    // Add execution result if actions were executed
    if let Some(ref result) = execution_result {
        response["executed"] = json!(true);
        response["execution_result"] = json!({
            "success": result.success,
            "actions_executed": result.actions_executed,
            "error": result.error,
            "duration_ms": result.duration_ms
        });
    }

    ok(response)
}

/// Manually trigger a rule.
///
/// POST /api/rules/:id/trigger — evaluates the rule condition and executes actions
/// if the condition is met. This is the entry point for `RuleTrigger::Manual` rules.
#[utoipa::path(
    post,
    path = "/api/rules/{id}/trigger",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    responses(
        (status = 200, description = "Manual execution recorded"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn trigger_rule_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    let result = state.automation.rule_engine.execute_rule(&rule_id).await;
    if !result.success && result.error.as_deref() == Some("Rule not found") {
        return Err(ErrorResponse::not_found(format!("Rule '{}' not found", id)));
    }
    ok(json!({
        "rule_id": id,
        "success": result.success,
        "actions_executed": result.actions_executed,
        "error": result.error,
        "duration_ms": result.duration_ms,
    }))
}

/// Check condition JSON recursively for misplaced top-level timing keys
/// (`for_duration` / `cooldown` belong at the rule root, not inside `condition`).
fn find_nested_timing_in_condition(cond: &serde_json::Value) -> Vec<&'static str> {
    let mut found = Vec::new();
    let Some(obj) = cond.as_object() else {
        return found;
    };
    for key in ["for_duration", "for_duration_ms", "cooldown", "cooldown_ms"] {
        if obj.contains_key(key) {
            found.push(key);
        }
    }
    if let Some(arr) = obj.get("conditions").and_then(|v| v.as_array()) {
        for sub in arr {
            for k in find_nested_timing_in_condition(sub) {
                if !found.contains(&k) {
                    found.push(k);
                }
            }
        }
    }
    found
}

/// Create rule.
///
/// POST /api/rules — accepts a JSON body representing a CompiledRule.
#[utoipa::path(
    post,
    path = "/api/rules",
    tag = "rules",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Rule created"),
    )
)]
pub async fn create_rule_handler(
    State(state): State<ServerState>,
    Json(mut req): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    use crate::validator::{validate_required_string, validate_string_length};

    // Fail-loud validation on create: reject unknown top-level keys (such as
    // CLI flat flags `trigger_device`, `metric`, `operator`, `threshold`,
    // `for_duration_ms`, `cooldown_ms`, `duration`) and misplaced timing keys
    // nested inside `condition` rather than letting serde silently drop them.
    const CREATE_ALLOWED_FIELDS: &[&str] = &[
        "id",
        "name",
        "description",
        "enabled",
        "source",
        "trigger",
        "condition",
        "actions",
        "tags",
        "cooldown",
        "for_duration",
        "state",
        "dsl_preview",
        "created_at",
        "updated_at",
    ];
    let top_obj = req
        .as_object()
        .ok_or_else(|| ErrorResponse::bad_request("Rule create body must be a JSON object"))?;
    let unknown_top: Vec<&str> = top_obj
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !CREATE_ALLOWED_FIELDS.contains(k))
        .collect();
    if !unknown_top.is_empty() {
        return Err(ErrorResponse::bad_request(format!(
            "Unknown rule create fields: {}. Supported fields: {}.",
            unknown_top.join(", "),
            CREATE_ALLOWED_FIELDS.join(", ")
        ))
        .with_hint(
            "Top-level timing keys are 'for_duration' (ms) and 'cooldown' (ms), not 'for_duration_ms'/'cooldown_ms'/'duration'. \
             For single-metric rules use CLI flags: neomind rule create --name <NAME> --trigger-device <ID> --metric <M> --operator <OP> --threshold <VAL> [--for-duration <MS>] [--cooldown <MS>]."
                .to_string(),
        ));
    }
    if let Some(cond) = top_obj.get("condition") {
        let nested_timing = find_nested_timing_in_condition(cond);
        if !nested_timing.is_empty() {
            return Err(ErrorResponse::bad_request(format!(
                "Misplaced timing field(s) {} inside 'condition'.",
                nested_timing.join(", ")
            ))
            .with_hint(
                "Place 'for_duration' (ms) and 'cooldown' (ms) at the top level of the rule JSON, not inside 'condition'."
                    .to_string(),
            ));
        }
    }

    // Validate name
    let name = req
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ErrorResponse::bad_request("Missing 'name' field"))?;
    validate_required_string(name, "name")?;
    validate_string_length(name, "name", 1, 100)?;

    // Validate description if provided
    if let Some(desc) = req.get("description").and_then(|v| v.as_str()) {
        validate_string_length(desc, "description", 0, 500)?;
    }

    // Default the trigger to DataChange when absent. Condition-based rules
    // (the overwhelmingly common case) all want DataChange, and the engine
    // auto-extracts sources via `RuleTrigger::from_condition` during
    // `finalize()`. Forcing every API consumer to spell out
    // `{"trigger":{"trigger_type":"data_change"}}` is a footgun — without
    // this default the canonical skill example (which omits `trigger`)
    // fails with "missing field `trigger`", and agents get trapped
    // cycling through wrong enum shapes (string / externally-tagged /
    // flat) even when the 400-error hint shows the correct one.
    if req.get("trigger").is_none()
        && let Some(obj) = req.as_object_mut()
    {
        obj.insert(
            "trigger".to_string(),
            serde_json::json!({"trigger_type": "data_change"}),
        );
    }

    // Deserialize JSON body into a CompiledRule
    let mut rule: CompiledRule = serde_json::from_value(req)
        .map_err(|e| {
            let err_msg = format!("{}", e);
            ErrorResponse::bad_request(format!("Invalid rule data: {}", err_msg)).with_hint(
                format!(
                    "Provide a valid JSON rule object. Required fields: 'name'. \
                     `trigger` defaults to {{\"trigger_type\":\"data_change\"}} when omitted. \
                     Condition types: 'comparison', 'range', 'logical'. \
                     Action types: 'notify', 'execute', 'trigger_agent', 'run_operator'. \
                     Trigger shape (internally tagged, field is 'trigger_type'): \
                     {{\"trigger\":{{\"trigger_type\":\"data_change\"}}}} | \
                     {{\"trigger\":{{\"trigger_type\":\"schedule\",\"cron\":\"* * * * *\"}}}} | \
                     {{\"trigger\":{{\"trigger_type\":\"manual\"}}}}. \
                     Minimal working example: \
                     {{\"name\":\"x\",\"trigger\":{{\"trigger_type\":\"data_change\"}},\
                      \"condition\":{{\"condition_type\":\"comparison\",\"source\":\"device:sensor-001:values.battery\",\
                      \"operator\":\"less_than\",\"threshold\":20.0}},\
                      \"actions\":[{{\"type\":\"notify\",\"message\":\"low\",\"severity\":\"warning\"}}]}}. \
                     Error detail: {}", err_msg
                )
            )
        })?;

    // Ensure fresh timestamps for new rules (serde default = epoch)
    let now = chrono::Utc::now();
    if rule.created_at.timestamp() == 0 {
        rule.created_at = now;
    }
    rule.updated_at = now;

    // Finalize: auto-generate dsl_preview, extract trigger sources
    rule.finalize();

    // DataChange rules without a condition evaluate nothing; fail loudly so callers
    // notice missing/malformed condition payloads instead of saving an inert rule.
    if matches!(rule.trigger, RuleTrigger::DataChange { .. }) && rule.condition.is_none() {
        return Err(ErrorResponse::bad_request(
            "DataChange rule requires a non-empty 'condition' (e.g. {\"condition_type\":\"comparison\",\"source\":\"device:<id>:<metric>\",\"operator\":\"greater_than\",\"threshold\":30}).",
        ));
    }

    // Validate cron expression for Schedule triggers
    validate_rule_cron(&rule)?;

    // Validate rule against available resources (reject rules referencing
    // non-existent devices/metrics/agents at creation time)
    {
        let context = build_validation_context(&state).await;
        let result =
            neomind_rules::RuleValidator::validate_rule(&rule.condition, &rule.actions, &context);
        if !result.is_valid {
            let detail = result
                .errors
                .iter()
                .map(|e| {
                    format!(
                        "- {}{}",
                        e.message,
                        e.field
                            .as_ref()
                            .map(|f| format!(" ({})", f))
                            .unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return Err(ErrorResponse::bad_request(format!(
                "Rule references unavailable resources:\n{}",
                detail
            )));
        }
    }

    // Enforce minimum cooldown for virtual-metric rules (e.g. __last_seen_age_secs).
    // Prevents 60s-tick alert spam.
    validate_virtual_metric_policy(&rule)?;

    // Add the rule to the engine
    state
        .automation
        .rule_engine
        .add_rule(rule.clone())
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to create rule: {}", e)))?;
    let rule_id = rule.id.clone();

    // Persist rule to store if available
    if let Some(ref store) = state.automation.rule_store {
        match store.save(&rule) {
            Ok(()) => tracing::debug!("Saved rule {} to persistent store", rule_id),
            Err(e) => tracing::warn!("Failed to save rule to store: {}", e),
        }
    }

    ok(json!({
        "rule": RuleDetailDto::from(&rule),
    }))
}

/// Get rule execution history.
///
/// GET /api/rules/:id/history
#[utoipa::path(
    get,
    path = "/api/rules/{id}/history",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    responses(
        (status = 200, description = "Execution history of a rule"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_rule_history_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    // Check if rule exists
    let _rule = state
        .automation
        .rule_engine
        .get_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    // Try persistent store first, fall back to in-memory
    let history = if let Some(ref store) = state.automation.rule_store {
        match store.load_history(&rule_id) {
            Ok(h) if !h.is_empty() => h,
            _ => {
                state
                    .automation
                    .rule_engine
                    .get_rule_history(&rule_id)
                    .await
            }
        }
    } else {
        state
            .automation
            .rule_engine
            .get_rule_history(&rule_id)
            .await
    };

    ok(json!({
        "rule_id": id,
        "executions": history,
    }))
}

/// Explain a rule's current state (read-only).
///
/// GET /api/rules/:id/explain
#[utoipa::path(
    get,
    path = "/api/rules/:id/explain",
    tag = "rules",
    params(
        ("id" = String, Path, description = "Rule id"),
    ),
    responses(
        (status = 200, description = "Read-only explanation: per-condition source/value/age/result (unknown when no value), for_duration progress, cooldown status, last execution evidence; executes nothing"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_rule_explain_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
) -> HandlerResult<serde_json::Value> {
    let rule_id = RuleId::from_string(&id)
        .map_err(|_| ErrorResponse::bad_request(format!("Invalid rule ID: {}", id)))?;

    state
        .automation
        .rule_engine
        .get_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    let explanation = state
        .automation
        .rule_engine
        .explain_rule(&rule_id)
        .await
        .ok_or_else(|| ErrorResponse::not_found("Rule"))?;

    ok(serde_json::to_value(explanation).unwrap_or(json!({})))
}

/// Export all rules as JSON.
///
/// GET /api/rules/export
#[utoipa::path(
    get,
    path = "/api/rules/export",
    tag = "rules",
    responses(
        (status = 200, description = "All rules as an importable JSON document"),
    )
)]
pub async fn export_rules_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    // Get all rules
    let rules = state.automation.rule_engine.list_rules().await;

    // Build export structure
    let export = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "exported_at": chrono::Utc::now().to_rfc3339(),
        "count": rules.len(),
        "rules": rules,
    });

    ok(export)
}

/// Import rules from JSON.
///
/// POST /api/rules/import
#[utoipa::path(
    post,
    path = "/api/rules/import",
    tag = "rules",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Rules imported (merged or replaced)"),
    )
)]
pub async fn import_rules_handler(
    State(state): State<ServerState>,
    Json(req): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    let rules_data = req
        .get("rules")
        .and_then(|v| v.as_array())
        .ok_or_else(|| ErrorResponse::bad_request("Missing 'rules' array"))?;

    let mut imported = 0;
    let mut skipped = 0;
    let mut errors = Vec::new();

    for rule_value in rules_data {
        // Deserialize each rule from JSON
        match serde_json::from_value::<CompiledRule>(rule_value.clone()) {
            Ok(mut rule) => {
                // Finalize and enforce the same safety invariants as create/update
                // (cron syntax + virtual-metric / AI-agent feedback-loop cooldown).
                rule.finalize();

                let name = rule_value
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| rule.name.clone());

                if let Err(err) =
                    validate_rule_cron(&rule).and_then(|_| validate_virtual_metric_policy(&rule))
                {
                    errors.push(format!("Rule {}: {}", name, err.message));
                    skipped += 1;
                    continue;
                }

                match state.automation.rule_engine.add_rule(rule).await {
                    Ok(_) => imported += 1,
                    Err(e) => {
                        errors.push(format!("Rule {}: {}", name, e));
                        skipped += 1;
                    }
                }
            }
            Err(e) => {
                let name = rule_value
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                errors.push(format!("Rule {}: invalid format - {}", name, e));
                skipped += 1;
            }
        }
    }

    ok(json!({
        "imported": imported,
        "skipped": skipped,
        "errors": errors,
    }))
}

/// Get available resources for rule validation.
/// Now uses DeviceTypeTemplate for actual device capabilities instead of hardcoded mappings.
///
/// GET /api/rules/resources
#[utoipa::path(
    get,
    path = "/api/rules/resources",
    tag = "rules",
    responses(
        (status = 200, description = "Devices/metrics available as rule trigger resources"),
    )
)]
pub async fn get_resources_handler(
    State(state): State<ServerState>,
) -> HandlerResult<serde_json::Value> {
    use neomind_devices::ConnectionStatus;
    use neomind_rules::{CommandInfo, DeviceInfo, MetricDataType, MetricInfo, ParameterInfo};

    let mut devices = Vec::new();

    // Get all devices with their templates
    let all_devices = state.devices.service.list_devices();

    // Optimize: collect unique device_types, batch get and pre-convert templates
    use std::collections::{HashMap, HashSet};

    let unique_types: HashSet<_> = all_devices.iter().map(|d| &d.device_type).collect();

    // Pre-convert all templates to (metrics, commands) pairs
    let mut template_data_map: HashMap<String, (Vec<MetricInfo>, Vec<CommandInfo>)> =
        HashMap::new();

    for device_type in unique_types {
        if let Some(tpl) = state.devices.service.get_template(device_type) {
            // Pre-convert metrics
            let metrics: Vec<MetricInfo> = tpl
                .metrics
                .into_iter()
                .map(|m| MetricInfo {
                    name: m.name,
                    data_type: convert_metric_data_type(m.data_type),
                    unit: if m.unit.is_empty() {
                        None
                    } else {
                        Some(m.unit)
                    },
                    min_value: m.min,
                    max_value: m.max,
                })
                .collect();

            // Pre-convert commands
            let commands: Vec<CommandInfo> = tpl
                .commands
                .into_iter()
                .map(|c| CommandInfo {
                    name: c.name,
                    description: if c.display_name.is_empty() {
                        c.description.clone()
                    } else {
                        c.display_name
                    },
                    parameters: c
                        .parameters
                        .into_iter()
                        .map(|p| ParameterInfo {
                            name: p.name,
                            param_type: format!("{:?}", p.data_type),
                            required: true,
                            default_value: p
                                .default_value
                                .and_then(|v| serde_json::to_value(v).ok()),
                        })
                        .collect(),
                })
                .collect();

            template_data_map.insert(device_type.clone(), (metrics, commands));
        }
    }

    // Now loop and look up pre-converted data
    for device in all_devices {
        let (metrics, commands) = template_data_map
            .get(&device.device_type)
            .cloned()
            .unwrap_or_else(|| {
                // Fallback to generic metrics if no template found
                (
                    vec![MetricInfo {
                        name: "value".to_string(),
                        data_type: MetricDataType::Number,
                        unit: None,
                        min_value: None,
                        max_value: None,
                    }],
                    vec![
                        CommandInfo {
                            name: "on".to_string(),
                            description: "Turn on".to_string(),
                            parameters: vec![],
                        },
                        CommandInfo {
                            name: "off".to_string(),
                            description: "Turn off".to_string(),
                            parameters: vec![],
                        },
                    ],
                )
            });

        // Check device online status
        let status = state
            .devices
            .service
            .get_device_connection_status(&device.device_id)
            .await;
        let online = matches!(status, ConnectionStatus::Connected);

        devices.push(DeviceInfo {
            id: device.device_id.clone(),
            name: device.name.clone(),
            device_type: device.device_type.clone(),
            metrics,
            commands,
            online,
        });
    }

    // Message categories available for rule actions
    let message_categories = vec![
        neomind_rules::AlertChannelInfo {
            id: "alert".to_string(),
            name: "Alert".to_string(),
            channel_type: "alert".to_string(),
            enabled: true,
        },
        neomind_rules::AlertChannelInfo {
            id: "system".to_string(),
            name: "System".to_string(),
            channel_type: "system".to_string(),
            enabled: true,
        },
        neomind_rules::AlertChannelInfo {
            id: "business".to_string(),
            name: "Business".to_string(),
            channel_type: "business".to_string(),
            enabled: true,
        },
    ];

    ok(json!({
        "devices": devices,
        "message_categories": message_categories,
    }))
}

/// Convert DeviceTypeTemplate MetricDataType to Rules Engine MetricDataType
fn convert_metric_data_type(dt: DeviceMetricDataType) -> neomind_rules::MetricDataType {
    match dt {
        DeviceMetricDataType::Integer => neomind_rules::MetricDataType::Number,
        DeviceMetricDataType::Float => neomind_rules::MetricDataType::Number,
        DeviceMetricDataType::String => neomind_rules::MetricDataType::String,
        DeviceMetricDataType::Boolean => neomind_rules::MetricDataType::Boolean,
        DeviceMetricDataType::Binary => neomind_rules::MetricDataType::String, // Binary as base64 string
        DeviceMetricDataType::Enum { .. } => neomind_rules::MetricDataType::Enum(vec![]),
        DeviceMetricDataType::Array { .. } => neomind_rules::MetricDataType::String, // Arrays as JSON string
    }
}

/// Build a [`ValidationContext`] populated with registered devices and extensions.
///
/// This is shared between `validate_rule_handler` and `create_rule_handler` so that
/// rule creation rejects rules that reference non-existent resources.
async fn build_validation_context(state: &ServerState) -> neomind_rules::ValidationContext {
    use neomind_devices::MetricValue;
    use neomind_rules::{DeviceInfo, MetricDataType, MetricInfo, ValidationContext};
    use std::collections::{HashMap, HashSet};

    let mut context = ValidationContext::new();

    // Collect any AI Agent declarative `write_targets` targeting specific devices so
    // rules referencing those AI-written metrics pass validation even before the first run.
    let mut ai_writeback_metrics: HashMap<String, Vec<(String, MetricDataType, Option<String>)>> =
        HashMap::new();
    if let Some(rt) = state.agents.clean_slate.read().await.as_ref() {
        for (spec, _) in rt.list() {
            for field in &spec.output.fields {
                let mapped_type = match &field.field_type {
                    Some(neomind_ai_agent::model::OutputFieldType::Boolean) => {
                        MetricDataType::Boolean
                    }
                    Some(neomind_ai_agent::model::OutputFieldType::Number)
                    | Some(neomind_ai_agent::model::OutputFieldType::Score(_))
                    | Some(neomind_ai_agent::model::OutputFieldType::BoundedInt(_))
                    | None => {
                        MetricDataType::Number
                    }
                    Some(neomind_ai_agent::model::OutputFieldType::Enum(_))
                    | Some(neomind_ai_agent::model::OutputFieldType::Text) => {
                        MetricDataType::String
                    }
                };
                for wt in &field.write_targets {
                    if let neomind_ai_agent::model::DeviceTargetRef::Device { device_id } =
                        &wt.target
                    {
                        let metric_name = wt
                            .metric
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| field.name.trim())
                            .to_string();
                        if !metric_name.is_empty() {
                            ai_writeback_metrics
                                .entry(device_id.clone())
                                .or_default()
                                .push((metric_name, mapped_type.clone(), wt.unit.clone()));
                        }
                    }
                }
            }
        }
    }

    let all_devices = state.devices.service.list_devices();
    for device in all_devices {
        let mut metrics = build_device_metrics_for_validation(&state.devices.service, &device);
        let mut known_names: HashSet<String> = metrics.iter().map(|m| m.name.clone()).collect();

        // Include live observed / dynamically written metrics (e.g. AI write-back or transform
        // virtual metrics) already present on this device.
        if let Ok(current) = state
            .devices
            .service
            .get_current_metrics(&device.device_id)
            .await
        {
            for (name, val) in current {
                if !name.is_empty() && known_names.insert(name.clone()) {
                    let data_type = match val {
                        MetricValue::Float(_) | MetricValue::Integer(_) => MetricDataType::Number,
                        MetricValue::Boolean(_) => MetricDataType::Boolean,
                        _ => MetricDataType::String,
                    };
                    metrics.push(MetricInfo {
                        name,
                        data_type,
                        unit: None,
                        min_value: None,
                        max_value: None,
                    });
                }
            }
        }

        // Include metrics declared by active AI Agents' `write_targets` for this device.
        if let Some(declared) = ai_writeback_metrics.get(&device.device_id) {
            for (name, data_type, unit) in declared {
                if !name.is_empty() && known_names.insert(name.clone()) {
                    metrics.push(MetricInfo {
                        name: name.clone(),
                        data_type: data_type.clone(),
                        unit: unit.clone(),
                        min_value: None,
                        max_value: None,
                    });
                }
            }
        }

        context.add_device(DeviceInfo {
            id: device.device_id.clone(),
            name: device.name.clone(),
            device_type: device.device_type.clone(),
            metrics,
            commands: build_device_commands_for_validation(&state.devices.service, &device),
            online: true,
        });
    }

    for ext in state.extensions.runtime.list().await {
        context.add_extension(neomind_rules::validator::ExtensionInfo {
            id: ext.metadata.id,
            name: ext.metadata.name,
            metrics: ext.metrics.into_iter().map(|m| m.name).collect(),
        });
    }

    context
}

/// Build the command list for rule validation from the device-type template.
/// Mirrors `build_device_metrics_for_validation` — commands were previously
/// hardcoded to `vec![]` (the 2026-06-29 metrics fix missed commands),
/// causing ALL Execute actions on device targets to fail validation with
/// "Command not supported". Surfaced by the runtime rule→Execute eval case.
fn build_device_commands_for_validation(
    service: &neomind_devices::DeviceService,
    device: &neomind_devices::DeviceConfig,
) -> Vec<neomind_rules::CommandInfo> {
    if let Some(template) = service.get_template(&device.device_type) {
        return template
            .commands
            .iter()
            .map(|c| neomind_rules::CommandInfo {
                name: c.name.clone(),
                description: c.description.clone(),
                parameters: vec![],
            })
            .collect();
    }
    Vec::new()
}

/// Build the metric list for rule validation.
///
/// Source of truth is the device-type template (so rules can reference real
/// template metrics like `values.battery` on `ne101_camera`). Falls back to
/// legacy hardcoded behavior ONLY when no template is registered, to preserve
/// existing behavior for ad-hoc device types without a registered template.
fn build_device_metrics_for_validation(
    service: &neomind_devices::DeviceService,
    device: &neomind_devices::DeviceConfig,
) -> Vec<neomind_rules::MetricInfo> {
    use neomind_devices::MetricDataType as DevicesMetricDataType;
    use neomind_rules::{MetricDataType, MetricInfo};

    // Preferred: pull real metrics from the registered device-type template.
    if let Some(template) = service.get_template(&device.device_type)
        && !template.metrics.is_empty()
    {
        return template
            .metrics
            .iter()
            .map(|m| MetricInfo {
                name: m.name.clone(),
                data_type: match m.data_type {
                    DevicesMetricDataType::Float | DevicesMetricDataType::Integer => {
                        MetricDataType::Number
                    }
                    DevicesMetricDataType::Boolean => MetricDataType::Boolean,
                    // String / Array / Binary / Enum all map to String for
                    // rule-validation purposes (rules compare against the
                    // string representation of the value).
                    _ => MetricDataType::String,
                },
                unit: if m.unit.is_empty() {
                    None
                } else {
                    Some(m.unit.clone())
                },
                min_value: m.min,
                max_value: m.max,
            })
            .collect();
    }

    // Legacy fallback: hardcoded metric shapes for ad-hoc device types that
    // have no registered template. Preserves pre-fix behavior so we don't
    // break existing rule validations on minimal test installs.
    let mut metrics = Vec::new();
    match device.device_type.as_str() {
        "sensor" | "temperature_sensor" => {
            metrics.push(MetricInfo {
                name: "temperature".to_string(),
                data_type: MetricDataType::Number,
                unit: Some("°C".to_string()),
                min_value: Some(-50.0),
                max_value: Some(150.0),
            });
        }
        _ => {
            metrics.push(MetricInfo {
                name: "value".to_string(),
                data_type: MetricDataType::Number,
                unit: None,
                min_value: None,
                max_value: None,
            });
        }
    }
    metrics
}

/// Enforce minimum cooldown for virtual-metric rules and AI-agent ↔ rule feedback loops.
fn validate_virtual_metric_policy(rule: &CompiledRule) -> Result<(), ErrorResponse> {
    if let Err(msg) = neomind_rules::RuleValidator::validate_virtual_metric_cooldown(rule) {
        let hint = if msg.contains("feedback loops") {
            "Set 'cooldown' to at least 60000 ms (60 seconds) when a rule reads AI agent \
             outputs (ai:*) and triggers an agent, to prevent Agent ↔ Rule execution storms."
        } else {
            "Set 'cooldown' to at least 60000 ms (60 seconds) when using virtual connectivity \
             metrics (`__online` or `__last_seen_age_secs`) in the condition. Production \
             deployments typically use 5 min – 1 h to avoid alert fatigue."
        };
        return Err(ErrorResponse::bad_request(msg).with_hint(hint.to_string()));
    }
    Ok(())
}

/// Validate the cron expression of a Schedule-type rule.
///
/// Returns `Err` with a user-friendly message if the cron syntax is invalid.
fn validate_rule_cron(rule: &CompiledRule) -> Result<(), ErrorResponse> {
    if let neomind_rules::RuleTrigger::Schedule { ref cron } = rule.trigger {
        neomind_core::cron::normalize(cron)
            .parse::<cron::Schedule>()
            .map_err(|e| {
                ErrorResponse::bad_request(format!(
                    "Invalid cron expression '{}': {}. \
                 Use standard 5-field cron (min hour day month weekday), e.g. '0 */5 * * *'.",
                    cron, e
                ))
            })?;
    }
    Ok(())
}

/// Validate a rule against available resources.
///
/// POST /api/rules/validate
#[utoipa::path(
    post,
    path = "/api/rules/validate",
    tag = "rules",
    request_body = serde_json::Value,
    responses(
        (status = 200, description = "Validation report (nothing saved)"),
    )
)]
pub async fn validate_rule_handler(
    State(state): State<ServerState>,
    Json(req): Json<serde_json::Value>,
) -> HandlerResult<serde_json::Value> {
    use neomind_rules::{RuleCondition, RuleValidator};

    // Parse condition from request — v2 uses tagged enum format
    let condition: Option<RuleCondition> = if let Some(cond_value) = req.get("condition") {
        Some(
            serde_json::from_value(cond_value.clone())
                .map_err(|e| ErrorResponse::bad_request(format!("Invalid condition: {}", e)))?,
        )
    } else {
        None
    };

    // Build validation context
    let context = build_validation_context(&state).await;

    // Parse actions if present — v2 uses tagged enum format
    let actions: Vec<RuleAction> =
        if let Some(actions_arr) = req.get("actions").and_then(|v| v.as_array()) {
            actions_arr
                .iter()
                .filter_map(|av| serde_json::from_value(av.clone()).ok())
                .collect()
        } else {
            vec![]
        };

    // Validate
    let mut result = RuleValidator::validate_rule(&condition, &actions, &context);

    // Mirror create/update/import cooldown policy (virtual metrics + AI feedback loops)
    // so `/api/rules/validate` matches `POST /api/rules`. Preserve `CompiledRule`'s
    // 60s default when `cooldown` is omitted (matching serde deserialization).
    let mut probe = CompiledRule::new("_validate");
    probe.condition = condition;
    probe.actions = actions;
    if let Some(cooldown_ms) = req.get("cooldown").and_then(|v| v.as_u64()) {
        probe.cooldown = std::time::Duration::from_millis(cooldown_ms);
    }
    probe.finalize();
    if let Err(msg) = RuleValidator::validate_virtual_metric_cooldown(&probe) {
        result
            .errors
            .push(neomind_rules::validator::ValidationIssue {
                code: "COOLDOWN_TOO_SHORT".to_string(),
                message: msg,
                field: Some("cooldown".to_string()),
                severity: neomind_rules::validator::ValidationSeverity::Error,
            });
        result.is_valid = false;
    }

    ok(json!({
        "valid": result.is_valid,
        "errors": result.errors,
        "warnings": result.warnings,
    }))
}

#[cfg(test)]
mod action_dto_tests {
    use super::action_to_json;

    /// M2-4: the rule detail DTO must carry the operator action — the editor
    /// renders actions from this JSON, so an action missing here is an action
    /// the user cannot see or edit.
    #[test]
    fn run_operator_action_reaches_the_dto() {
        let json = action_to_json(&neomind_rules::RuleAction::RunOperator {
            agent_id: "cam01-view".to_string(),
        });

        assert_eq!(json["type"], "run_operator");
        assert_eq!(json["agent_id"], "cam01-view");
    }

    /// Adding a fourth action must not have shifted the three already stored
    /// and already rendered.
    #[test]
    fn existing_action_dtos_are_unchanged() {
        let notify = action_to_json(&neomind_rules::RuleAction::Notify {
            message: "m".to_string(),
            severity: neomind_rules::NotifySeverity::Info,
        });
        assert_eq!(notify["type"], "notify");
        assert_eq!(notify["message"], "m");
        assert_eq!(notify["severity"], "info");

        let trigger = action_to_json(&neomind_rules::RuleAction::TriggerAgent {
            agent_id: "a-1".to_string(),
            input: None,
            data: None,
        });
        assert_eq!(trigger["type"], "trigger_agent");
        assert_eq!(trigger["agent_id"], "a-1");
    }
}

#[cfg(test)]
mod online_virtual_metric_tests {
    use super::*;
    use std::time::Duration;

    async fn wait_for_trigger_count(
        engine: &neomind_rules::RuleEngine,
        rule_id: &RuleId,
        expected: u64,
    ) -> u64 {
        for _ in 0..100 {
            if let Some(rule) = engine.get_rule(rule_id).await
                && rule.state.trigger_count >= expected
            {
                return rule.state.trigger_count;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        engine
            .get_rule(rule_id)
            .await
            .map(|r| r.state.trigger_count)
            .unwrap_or(0)
    }

    fn make_online_rule(name: &str, device_id: &str, target: f64) -> CompiledRule {
        let mut rule = CompiledRule::new(name);
        rule.cooldown = Duration::from_secs(0);
        let condition = RuleCondition::Comparison {
            source: neomind_core::datasource::DataSourceId::device(
                device_id,
                neomind_rules::DEVICE_ONLINE_METRIC,
            ),
            operator: ComparisonOperator::Equal,
            threshold: target,
            threshold_value: None,
        };
        rule.condition = Some(condition);
        rule.trigger = neomind_rules::RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![neomind_rules::RuleAction::Notify {
            message: format!("{} fired", name),
            severity: neomind_rules::NotifySeverity::Info,
        }];
        rule.finalize();
        rule
    }

    #[tokio::test]
    async fn device_online_event_dedup_and_test_rule_handler_work_end_to_end() {
        use neomind_core::NeoMindEvent;
        use neomind_devices::{
            ConnectionConfig, ConnectionStatus, DeviceConfig, DeviceTypeTemplate,
        };

        let state = ServerState::new_for_testing().await;
        state
            .devices
            .service
            .register_template(DeviceTypeTemplate::new("webhook_sensor", "Webhook Sensor"))
            .await
            .expect("register template");

        state
            .devices
            .service
            .registry()
            .register_device(DeviceConfig {
                device_id: "cam01".to_string(),
                name: "Camera 01".to_string(),
                device_type: "webhook_sensor".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .expect("register device");

        let online_rule = make_online_rule("Device Online", "cam01", 1.0);
        let online_id = online_rule.id.clone();
        let offline_rule = make_online_rule("Device Offline", "cam01", 0.0);
        let offline_id = offline_rule.id.clone();

        state
            .automation
            .rule_engine
            .add_rule(online_rule)
            .await
            .expect("add online rule");
        state
            .automation
            .rule_engine
            .add_rule(offline_rule)
            .await
            .expect("add offline rule");

        // 1. On-demand test_rule_handler before any EventBus events arrive.
        let initial_resp = test_rule_handler(
            State(state.clone()),
            Path(online_id.to_string()),
            Query(std::collections::HashMap::new()),
            None,
        )
        .await
        .expect("initial test_rule_handler")
        .0
        .data
        .expect("data payload");
        assert_eq!(initial_resp["condition_met"], false);
        assert_eq!(initial_resp["value_used"], json!(0.0));
        assert_eq!(initial_resp["value_source"], json!("current"));

        state
            .devices
            .service
            .update_device_status("cam01", ConnectionStatus::Connected)
            .await;

        let connected_resp = test_rule_handler(
            State(state.clone()),
            Path(online_id.to_string()),
            Query(std::collections::HashMap::new()),
            None,
        )
        .await
        .expect("connected test_rule_handler")
        .0
        .data
        .expect("data payload");
        assert_eq!(connected_resp["condition_met"], true);
        assert_eq!(connected_resp["value_used"], json!(1.0));
        assert_eq!(connected_resp["value_source"], json!("current"));

        // 2. Start EventBus rule-engine service and verify consecutive edge deduplication.
        state.init_rule_engine_events().await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        let event_bus = state
            .core
            .event_bus
            .as_ref()
            .expect("event_bus must be present")
            .clone();

        // First DeviceOnline transitions None -> Some(true): fires once.
        assert!(
            event_bus
                .publish(NeoMindEvent::DeviceOnline {
                    device_id: "cam01".to_string(),
                    device_type: "webhook_sensor".to_string(),
                    timestamp: chrono::Utc::now().timestamp(),
                })
                .await
        );
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &online_id, 1).await,
            1
        );

        // Consecutive DeviceOnline must be deduplicated even though cooldown is 0s.
        event_bus
            .publish(NeoMindEvent::DeviceOnline {
                device_id: "cam01".to_string(),
                device_type: "webhook_sensor".to_string(),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            state
                .automation
                .rule_engine
                .get_rule(&online_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            1
        );

        // DeviceOffline transitions Some(true) -> Some(false): fires offline rule once.
        event_bus
            .publish(NeoMindEvent::DeviceOffline {
                device_id: "cam01".to_string(),
                reason: Some("timeout".to_string()),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &offline_id, 1).await,
            1
        );

        // Consecutive DeviceOffline must also be deduplicated.
        event_bus
            .publish(NeoMindEvent::DeviceOffline {
                device_id: "cam01".to_string(),
                reason: Some("still offline".to_string()),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            state
                .automation
                .rule_engine
                .get_rule(&offline_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            1
        );

        // Second transition Some(false) -> Some(true) fires online rule again.
        event_bus
            .publish(NeoMindEvent::DeviceOnline {
                device_id: "cam01".to_string(),
                device_type: "webhook_sensor".to_string(),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &online_id, 2).await,
            2
        );
    }

    #[tokio::test]
    async fn compound_online_rule_evaluates_after_startup_seed_without_device_online_event() {
        use neomind_core::NeoMindEvent;
        use neomind_core::datasource::DataSourceId;
        use neomind_devices::{
            ConnectionConfig, ConnectionStatus, DeviceConfig, DeviceTypeTemplate,
        };
        use neomind_rules::{DEVICE_ONLINE_METRIC, RuleTrigger};

        let state = ServerState::new_for_testing().await;
        state
            .devices
            .service
            .registry()
            .register_template(DeviceTypeTemplate::new("sensor_t", "Temp Sensor"))
            .await
            .expect("register template");
        state
            .devices
            .service
            .registry()
            .register_device(DeviceConfig {
                device_id: "therm-01".to_string(),
                name: "Therm 01".to_string(),
                device_type: "sensor_t".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .expect("register device");
        state
            .devices
            .service
            .update_device_status("therm-01", ConnectionStatus::Connected)
            .await;

        let mut compound = CompiledRule::new("High Temp While Online");
        compound.condition = Some(RuleCondition::Logical {
            operator: neomind_rules::LogicalOperator::And,
            conditions: vec![
                RuleCondition::Comparison {
                    source: DataSourceId::device("therm-01", "temp"),
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 30.0,
                    threshold_value: None,
                },
                RuleCondition::Comparison {
                    source: DataSourceId::device("therm-01", DEVICE_ONLINE_METRIC),
                    operator: ComparisonOperator::Equal,
                    threshold: 1.0,
                    threshold_value: None,
                },
            ],
        });
        compound.actions.push(RuleAction::Notify {
            message: "high temp while online".to_string(),
            severity: NotifySeverity::Warning,
        });
        compound.cooldown = Duration::from_secs(0);
        compound.trigger = RuleTrigger::from_condition(&compound.condition);
        compound.finalize();
        neomind_rules::RuleValidator::validate_virtual_metric_cooldown(&compound)
            .expect("__online compound rule with cooldown=0 must pass validator");
        let compound_id = compound.id.clone();

        state
            .automation
            .rule_engine
            .add_rule(compound)
            .await
            .expect("add compound rule");
        state.init_rule_engine_events().await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Publish ONLY a temperature metric (no DeviceOnline event after startup):
        // seeded `__online=1.0` allows the AND rule to fire immediately.
        let event_bus = state.core.event_bus.as_ref().expect("event_bus").clone();
        event_bus
            .publish(NeoMindEvent::DeviceMetric {
                device_id: "therm-01".to_string(),
                metric: "temp".to_string(),
                value: neomind_core::MetricValue::Float(35.0),
                timestamp: chrono::Utc::now().timestamp(),
                quality: None,
                is_virtual: None,
            })
            .await;

        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &compound_id, 1).await,
            1
        );
    }

    #[tokio::test]
    async fn device_transport_connected_virtual_metric_and_update_device_status_sync() {
        use neomind_core::NeoMindEvent;
        use neomind_core::datasource::DataSourceId;
        use neomind_devices::{
            ConnectionConfig, ConnectionStatus, DeviceConfig, DeviceTypeTemplate,
        };
        use neomind_rules::{DEVICE_TRANSPORT_CONNECTED_METRIC, LogicalOperator, RuleTrigger};

        let state = ServerState::new_for_testing().await;
        state
            .devices
            .service
            .register_template(DeviceTypeTemplate::new("mqtt_sensor", "MQTT Sensor"))
            .await
            .expect("register template");
        state
            .devices
            .service
            .register_device(DeviceConfig {
                device_id: "mqtt-01".to_string(),
                name: "MQTT 01".to_string(),
                device_type: "mqtt_sensor".to_string(),
                adapter_type: "webhook".to_string(),
                connection_config: ConnectionConfig::default(),
                adapter_id: None,
                last_seen: 0,
                offline_timeout_secs: None,
            })
            .await
            .expect("register device");

        let mut transport_off_rule = CompiledRule::new("Transport Offline Rule");
        transport_off_rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::device("mqtt-01", DEVICE_TRANSPORT_CONNECTED_METRIC),
            operator: ComparisonOperator::Equal,
            threshold: 0.0,
            threshold_value: None,
        });
        transport_off_rule.trigger = RuleTrigger::from_condition(&transport_off_rule.condition);
        transport_off_rule.actions.push(RuleAction::Notify {
            message: "transport dropped".to_string(),
            severity: NotifySeverity::Warning,
        });
        transport_off_rule.cooldown = Duration::from_secs(0);
        transport_off_rule.finalize();
        let transport_off_id = transport_off_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(transport_off_rule)
            .await
            .expect("add transport rule");

        let mut online_rule = make_online_rule("Runtime Status Online", "mqtt-01", 1.0);
        online_rule.condition = Some(RuleCondition::Logical {
            operator: LogicalOperator::And,
            conditions: vec![RuleCondition::Comparison {
                source: DataSourceId::device("mqtt-01", neomind_rules::DEVICE_ONLINE_METRIC),
                operator: ComparisonOperator::Equal,
                threshold: 1.0,
                threshold_value: None,
            }],
        });
        online_rule.trigger = RuleTrigger::from_condition(&online_rule.condition);
        online_rule.finalize();
        let online_id = online_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(online_rule)
            .await
            .expect("add online rule");

        // Before events: test_rule_handler sees initial transport_connected == 0.0
        let initial_resp = test_rule_handler(
            State(state.clone()),
            Path(transport_off_id.to_string()),
            Query(std::collections::HashMap::new()),
            None,
        )
        .await
        .expect("initial transport test_rule_handler")
        .0
        .data
        .expect("data");
        assert_eq!(initial_resp["condition_met"], true);
        assert_eq!(initial_resp["value_used"], json!(0.0));

        state.init_rule_engine_events().await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        let event_bus = state.core.event_bus.as_ref().expect("event_bus").clone();
        event_bus
            .publish(NeoMindEvent::DeviceTransportOnline {
                device_id: "mqtt-01".to_string(),
                client_id: "c1".to_string(),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        event_bus
            .publish(NeoMindEvent::DeviceTransportOffline {
                device_id: "mqtt-01".to_string(),
                client_id: "c1".to_string(),
                reason: Some("disconnect".to_string()),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &transport_off_id, 1).await,
            1
        );

        // Consecutive duplicate DeviceTransportOffline is deduplicated
        event_bus
            .publish(NeoMindEvent::DeviceTransportOffline {
                device_id: "mqtt-01".to_string(),
                client_id: "c1".to_string(),
                reason: Some("disconnect".to_string()),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            state
                .automation
                .rule_engine
                .get_rule(&transport_off_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            1
        );

        // update_device_status must publish DeviceOnline on transition -> fires online rule
        state
            .devices
            .service
            .update_device_status("mqtt-01", ConnectionStatus::Connected)
            .await;
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &online_id, 1).await,
            1
        );
    }

    #[tokio::test]
    async fn extension_online_virtual_metric_tracks_lifecycle_events() {
        use neomind_core::NeoMindEvent;
        use neomind_core::datasource::DataSourceId;
        use neomind_rules::{EXTENSION_ONLINE_METRIC, RuleTrigger, ValueProvider};

        let state = ServerState::new_for_testing().await;
        let mut ext_off_rule = CompiledRule::new("Extension Down Rule");
        ext_off_rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::extension("ext-weather", EXTENSION_ONLINE_METRIC),
            operator: ComparisonOperator::Equal,
            threshold: 0.0,
            threshold_value: None,
        });
        ext_off_rule.trigger = RuleTrigger::from_condition(&ext_off_rule.condition);
        ext_off_rule.actions.push(RuleAction::Notify {
            message: "extension offline".to_string(),
            severity: NotifySeverity::Critical,
        });
        ext_off_rule.cooldown = Duration::from_secs(0);
        ext_off_rule.finalize();
        let ext_off_id = ext_off_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(ext_off_rule)
            .await
            .expect("add ext rule");

        state.init_rule_engine_events().await;
        tokio::time::sleep(Duration::from_millis(30)).await;

        let event_bus = state.core.event_bus.as_ref().expect("event_bus").clone();
        event_bus
            .publish(NeoMindEvent::ExtensionLifecycle {
                extension_id: "ext-weather".to_string(),
                state: "started".to_string(),
                message: None,
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            state
                .automation
                .rule_engine
                .get_rule(&ext_off_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            0
        );

        event_bus
            .publish(NeoMindEvent::ExtensionLifecycle {
                extension_id: "ext-weather".to_string(),
                state: "stopped".to_string(),
                message: None,
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        assert_eq!(
            wait_for_trigger_count(&state.automation.rule_engine, &ext_off_id, 1).await,
            1
        );

        // Consecutive offline lifecycle state ("error") is deduplicated
        event_bus
            .publish(NeoMindEvent::ExtensionLifecycle {
                extension_id: "ext-weather".to_string(),
                state: "error".to_string(),
                message: Some("boom".to_string()),
                timestamp: chrono::Utc::now().timestamp(),
            })
            .await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            state
                .automation
                .rule_engine
                .get_rule(&ext_off_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            1
        );

        // Verify startup lifecycle suppression populates value_provider without firing rules
        let state2 = ServerState::new_for_testing().await;
        let mut ext_on_rule = CompiledRule::new("Extension Up Rule");
        ext_on_rule.condition = Some(RuleCondition::Comparison {
            source: DataSourceId::extension("ext-boot", EXTENSION_ONLINE_METRIC),
            operator: ComparisonOperator::Equal,
            threshold: 1.0,
            threshold_value: None,
        });
        ext_on_rule.trigger = RuleTrigger::from_condition(&ext_on_rule.condition);
        ext_on_rule.actions.push(RuleAction::Notify {
            message: "extension online".to_string(),
            severity: NotifySeverity::Info,
        });
        ext_on_rule.cooldown = Duration::from_secs(0);
        ext_on_rule.finalize();
        let ext_on_id = ext_on_rule.id.clone();
        state2
            .automation
            .rule_engine
            .add_rule(ext_on_rule)
            .await
            .expect("add ext up rule");
        state2.init_rule_engine_events().await;
        tokio::time::sleep(Duration::from_millis(20)).await;

        state2
            .suppress_extension_lifecycle_triggers
            .store(true, std::sync::atomic::Ordering::Release);
        let bus2 = state2.core.event_bus.as_ref().expect("event_bus").clone();
        bus2.publish(NeoMindEvent::ExtensionLifecycle {
            extension_id: "ext-boot".to_string(),
            state: "registered".to_string(),
            message: None,
            timestamp: chrono::Utc::now().timestamp(),
        })
        .await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            state2
                .automation
                .rule_engine
                .get_rule(&ext_on_id)
                .await
                .unwrap()
                .state
                .trigger_count,
            0,
            "boot-time ExtensionLifecycle must not trigger __online == 1 while suppressed"
        );
        assert_eq!(
            state2
                .automation
                .value_provider
                .get_by_source(&DataSourceId::extension(
                    "ext-boot",
                    EXTENSION_ONLINE_METRIC
                )),
            Some(neomind_rules::RuleValue::Number(1.0)),
            "suppressed ExtensionLifecycle must still hydrate value_provider"
        );
    }

    #[tokio::test]
    async fn test_rule_handler_resolves_metric_key_and_rejects_unmatched_keys() {
        let state = ServerState::new_for_testing().await;
        let source =
            neomind_core::datasource::DataSourceId::device("coldroom-01", "values.temp_cal");
        let mut rule = CompiledRule::new("Metric Key Test");
        rule.cooldown = Duration::from_secs(0);
        rule.condition = Some(RuleCondition::Comparison {
            source: source.clone(),
            operator: ComparisonOperator::GreaterThan,
            threshold: 4.0,
            threshold_value: None,
        });
        rule.trigger = neomind_rules::RuleTrigger::from_condition(&rule.condition);
        rule.actions = vec![neomind_rules::RuleAction::Notify {
            message: "Hot".to_string(),
            severity: neomind_rules::NotifySeverity::Warning,
        }];
        rule.finalize();
        let rule_id = rule.id.clone();
        state
            .automation
            .value_provider
            .update_from_data_source_id(&source, 3.5)
            .await;
        state
            .automation
            .rule_engine
            .add_rule(rule)
            .await
            .expect("add rule");

        // 1. Leaf metric name (`{"temp_cal": 29.5}`) matches `values.temp_cal`.
        let resp1 = test_rule_handler(
            State(state.clone()),
            Path(rule_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(serde_json::json!({ "temp_cal": 29.5 }))),
        )
        .await
        .expect("leaf metric name should succeed")
        .0
        .data
        .expect("data payload");
        assert_eq!(resp1["value_source"], json!("input"));
        assert_eq!(resp1["value_used"], json!(29.5));
        assert_eq!(resp1["condition_met"], true);

        // 2. Full field path (`{"values.temp_cal": 2.0}`) matches `values.temp_cal`.
        let resp2 = test_rule_handler(
            State(state.clone()),
            Path(rule_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(serde_json::json!({ "values.temp_cal": 2.0 }))),
        )
        .await
        .expect("full metric path should succeed")
        .0
        .data
        .expect("data payload");
        assert_eq!(resp2["value_source"], json!("input"));
        assert_eq!(resp2["value_used"], json!(2.0));
        assert_eq!(resp2["condition_met"], false);

        // 3. Canonical `{"value": 12.0}` continues to work.
        let resp3 = test_rule_handler(
            State(state.clone()),
            Path(rule_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(serde_json::json!({ "value": 12.0 }))),
        )
        .await
        .expect("canonical value key should succeed")
        .0
        .data
        .expect("data payload");
        assert_eq!(resp3["value_source"], json!("input"));
        assert_eq!(resp3["value_used"], json!(12.0));

        // 4. Empty `{}` falls back to live/historical lookup rather than erroring.
        let resp4 = test_rule_handler(
            State(state.clone()),
            Path(rule_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(serde_json::json!({}))),
        )
        .await
        .expect("empty object should fall back cleanly")
        .0
        .data
        .expect("data payload");
        assert_eq!(resp4["value_source"], json!("current"));
        assert_eq!(resp4["value_used"], json!(3.5));

        // 5. Unmatched keys (`{"unrelated": 1}`) must fail cleanly (400), never silently falling back.
        let err5 = test_rule_handler(
            State(state),
            Path(rule_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(serde_json::json!({ "unrelated": 1 }))),
        )
        .await
        .expect_err("unmatched key must return bad_request");
        assert_eq!(err5.status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[test]
    fn lookup_input_field_handles_nested_dots_and_full_datasource_id_keys() {
        let nested = json!({ "values": { "battery": 15 } });
        assert_eq!(
            lookup_input_field(nested.as_object().unwrap(), "values.battery"),
            Some(&json!(15))
        );
        let ds_key = json!({ "device:freezer-c-02:temp_cal": -13.5 });
        assert_eq!(
            lookup_input_field(ds_key.as_object().unwrap(), "temp_cal"),
            Some(&json!(-13.5))
        );
        let unrelated = json!({ "temperature": 25 });
        assert_eq!(
            lookup_input_field(unrelated.as_object().unwrap(), "values.temp_cal"),
            None
        );
    }

    #[tokio::test]
    async fn test_rule_handler_evaluates_logical_and_or_not_and_range() {
        use neomind_core::datasource::DataSourceId;
        use neomind_rules::LogicalOperator;

        let state = ServerState::new_for_testing().await;
        let temp_src = DataSourceId::device("coldroom-02", "temp_cal");
        let hum_src = DataSourceId::device("coldroom-02", "humidity_pct");
        state
            .automation
            .value_provider
            .update_from_data_source_id(&temp_src, 5.0)
            .await;
        state
            .automation
            .value_provider
            .update_from_data_source_id(&hum_src, 60.0)
            .await;

        let mut and_rule = CompiledRule::new("Temp and Humidity");
        and_rule.cooldown = Duration::from_secs(0);
        and_rule.condition = Some(RuleCondition::Logical {
            operator: LogicalOperator::And,
            conditions: vec![
                RuleCondition::Comparison {
                    source: temp_src.clone(),
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 4.0,
                    threshold_value: None,
                },
                RuleCondition::Comparison {
                    source: hum_src.clone(),
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 70.0,
                    threshold_value: None,
                },
            ],
        });
        and_rule.trigger = neomind_rules::RuleTrigger::from_condition(&and_rule.condition);
        and_rule.finalize();
        let and_id = and_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(and_rule)
            .await
            .unwrap();

        // 1. Live values: temp=5 (>4 true), humidity=60 (>70 false) -> AND is false
        let live_and = test_rule_handler(
            State(state.clone()),
            Path(and_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({}))),
        )
        .await
        .expect("AND live test")
        .0
        .data
        .unwrap();
        assert_eq!(live_and["condition_met"], false);
        assert_eq!(live_and["operator"], "and");
        assert_eq!(live_and["value_source"], "current");
        assert_eq!(live_and["sub_results"].as_array().unwrap().len(), 2);

        // 2. Partial override: override humidity to 80, keep live temp=5 -> mixed, true
        let partial_and = test_rule_handler(
            State(state.clone()),
            Path(and_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({ "humidity_pct": 80.0 }))),
        )
        .await
        .expect("AND partial override")
        .0
        .data
        .unwrap();
        assert_eq!(partial_and["condition_met"], true);
        assert_eq!(partial_and["value_source"], "mixed");
        assert_eq!(partial_and["sub_results"][0]["value_source"], "current");
        assert_eq!(partial_and["sub_results"][1]["value_source"], "input");

        // 3. Unmatched key on compound rule must return 400
        let err = test_rule_handler(
            State(state.clone()),
            Path(and_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({ "unrelated": 42 }))),
        )
        .await
        .expect_err("unmatched key must fail");
        assert_eq!(err.status, axum::http::StatusCode::BAD_REQUEST);

        // 4. Two devices sharing same metric name disambiguated by full source key
        let d1 = DataSourceId::device("room-a", "temp");
        let d2 = DataSourceId::device("room-b", "temp");
        let mut cross_or = CompiledRule::new("Cross Device OR");
        cross_or.cooldown = Duration::from_secs(0);
        cross_or.condition = Some(RuleCondition::Logical {
            operator: LogicalOperator::Or,
            conditions: vec![
                RuleCondition::Comparison {
                    source: d1,
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 30.0,
                    threshold_value: None,
                },
                RuleCondition::Comparison {
                    source: d2,
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 30.0,
                    threshold_value: None,
                },
            ],
        });
        cross_or.trigger = neomind_rules::RuleTrigger::from_condition(&cross_or.condition);
        cross_or.finalize();
        let or_id = cross_or.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(cross_or)
            .await
            .unwrap();

        let or_resp = test_rule_handler(
            State(state.clone()),
            Path(or_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({
                "device:room-a:temp": 20.0,
                "device:room-b:temp": 35.0
            }))),
        )
        .await
        .expect("cross-device OR")
        .0
        .data
        .unwrap();
        assert_eq!(or_resp["condition_met"], true);
        assert_eq!(or_resp["operator"], "or");
        assert_eq!(or_resp["sub_results"][0]["condition_met"], false);
        assert_eq!(or_resp["sub_results"][1]["condition_met"], true);

        // 5. NOT condition
        let mut not_rule = CompiledRule::new("Not Hot");
        not_rule.cooldown = Duration::from_secs(0);
        not_rule.condition = Some(RuleCondition::Logical {
            operator: LogicalOperator::Not,
            conditions: vec![RuleCondition::Comparison {
                source: temp_src.clone(),
                operator: ComparisonOperator::GreaterThan,
                threshold: 4.0,
                threshold_value: None,
            }],
        });
        not_rule.trigger = neomind_rules::RuleTrigger::from_condition(&not_rule.condition);
        not_rule.finalize();
        let not_id = not_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(not_rule)
            .await
            .unwrap();

        let not_false = test_rule_handler(
            State(state.clone()),
            Path(not_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({ "temp_cal": 6.0 }))),
        )
        .await
        .expect("NOT false")
        .0
        .data
        .unwrap();
        assert_eq!(not_false["condition_met"], false);
        assert_eq!(not_false["operator"], "not");

        let not_true = test_rule_handler(
            State(state.clone()),
            Path(not_id.to_string()),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({ "temp_cal": 2.0 }))),
        )
        .await
        .expect("NOT true")
        .0
        .data
        .unwrap();
        assert_eq!(not_true["condition_met"], true);

        // 6. Range condition checks both min and max
        let mut range_rule = CompiledRule::new("In Range");
        range_rule.cooldown = Duration::from_secs(0);
        range_rule.condition = Some(RuleCondition::Range {
            source: temp_src,
            min: 2.0,
            max: 8.0,
        });
        range_rule.trigger = neomind_rules::RuleTrigger::from_condition(&range_rule.condition);
        range_rule.finalize();
        let range_id = range_rule.id.clone();
        state
            .automation
            .rule_engine
            .add_rule(range_rule)
            .await
            .unwrap();

        for (val, expected) in [(1.0, false), (5.0, true), (9.0, false)] {
            let r = test_rule_handler(
                State(state.clone()),
                Path(range_id.to_string()),
                Query(std::collections::HashMap::new()),
                Some(axum::Json(json!({ "temp_cal": val }))),
            )
            .await
            .expect("range test")
            .0
            .data
            .unwrap();
            assert_eq!(r["condition_met"], expected, "val={val}");
            assert_eq!(r["operator"], "between");
            assert_eq!(r["range_min"], json!(2.0));
            assert_eq!(r["range_max"], json!(8.0));
        }
    }

    #[tokio::test]
    async fn set_rule_status_handler_returns_404_for_missing_or_deleted_rule() {
        let state = ServerState::new_for_testing().await;
        let missing_id = RuleId::new().to_string();

        for enabled in [false, true] {
            let err = set_rule_status_handler(
                State(state.clone()),
                Path(missing_id.clone()),
                Json(SetRuleStatusRequest { enabled }),
            )
            .await
            .expect_err("missing rule must return 404");
            assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
            assert_eq!(err.code, "NOT_FOUND");
        }

        let rule = CompiledRule::new("temp-rule-to-delete");
        let rule_id = rule.id.to_string();
        state.automation.rule_engine.add_rule(rule).await.unwrap();

        let _ = delete_rule_handler(State(state.clone()), Path(rule_id.clone()))
            .await
            .expect("delete rule should succeed");

        let err = set_rule_status_handler(
            State(state),
            Path(rule_id),
            Json(SetRuleStatusRequest { enabled: false }),
        )
        .await
        .expect_err("deleted rule must return 404");
        assert_eq!(err.status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(err.code, "NOT_FOUND");
    }

    #[tokio::test]
    async fn test_rule_handler_cross_device_partial_input_does_not_contaminate_sibling() {
        use neomind_core::datasource::DataSourceId;
        use neomind_rules::LogicalOperator;

        let state = ServerState::new_for_testing().await;
        let s1 = DataSourceId::device("coldroom-01", "temp_cal");
        let s2 = DataSourceId::device("coldroom-02", "temp_cal");
        state
            .automation
            .value_provider
            .update_from_data_source_id(&s1, 5.0)
            .await;
        state
            .automation
            .value_provider
            .update_from_data_source_id(&s2, 5.0)
            .await;

        let mut rule = CompiledRule::new("Cross-device AND");
        rule.cooldown = Duration::from_secs(0);
        rule.condition = Some(RuleCondition::Logical {
            operator: LogicalOperator::And,
            conditions: vec![
                RuleCondition::Comparison {
                    source: s1,
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 15.0,
                    threshold_value: None,
                },
                RuleCondition::Comparison {
                    source: s2,
                    operator: ComparisonOperator::GreaterThan,
                    threshold: 15.0,
                    threshold_value: None,
                },
            ],
        });
        rule.trigger = neomind_rules::RuleTrigger::from_condition(&rule.condition);
        rule.finalize();
        let rule_id = rule.id.to_string();
        state.automation.rule_engine.add_rule(rule).await.unwrap();

        let res = test_rule_handler(
            State(state),
            Path(rule_id),
            Query(std::collections::HashMap::new()),
            Some(axum::Json(json!({ "device:coldroom-01:temp_cal": 25.0 }))),
        )
        .await
        .expect("partial cross-device override should succeed")
        .0
        .data
        .unwrap();

        assert_eq!(res["condition_met"], false);
        assert_eq!(res["value_source"], "mixed");
        let subs = res["sub_results"].as_array().unwrap();
        assert_eq!(subs[0]["value_source"], "input");
        assert_eq!(subs[0]["value_used"], json!(25.0));
        assert_eq!(subs[0]["condition_met"], true);
        assert_eq!(subs[1]["value_source"], "current");
        assert_eq!(subs[1]["value_used"], json!(5.0));
        assert_eq!(subs[1]["condition_met"], false);
    }
}

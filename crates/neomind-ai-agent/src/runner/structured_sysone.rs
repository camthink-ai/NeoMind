//! Optional System One (`/v1/systemone`) fast-path for schema-constrained
//! structured agents (`ToolPolicy::Disabled`).
//!
//! Supported fast-path output field types (validated by 320-case T4 eval):
//! - `Boolean` → `noul`
//! - `Enum(values)` → `choice`
//! - `Score(levels)` → `score` (with `0-indexed` wire-to-rubric mapping)
//! - `BoundedInt([min, max])` → `number` (`step = 1`, `max - min <= 127` discrete
//!   128-bin ceiling, non-OCR visual counting / small-range integers only)
//!
//! Plain `Number` (unbounded floats / decimals), `Text`, wide integer spans
//! (`> 128` bins), and visual meter/gauge OCR tasks ALWAYS fall back cleanly to
//! the main LLM/VLM.
//!
//! **Graceful degradation**: when NO decision model is installed, global System
//! One is off, `patrol_gate` is off, `NEOMIND_SYSTEMONE_STRUCTURED_FASTPATH=off`,
//! any field is ineligible, evidence has missing/stale items, or System One
//! returns low certainty / errors, this module returns `None` and
//! [`super::SinglePassRunner`] seamlessly falls back to the main LLM/VLM.

use std::time::Duration;

use neomind_core::decision::{
    DecisionAnswer, DecisionImage, DecisionPillarMode, DecisionQuestion, DecisionRequest,
    DecisionRequestMeta, DecisionResponse, IndexMap, clip_chars, is_d1_capable_runtime,
    sanitize_decision_model_name,
};

use super::RunOutcome;
use super::alert::alert_from_structured_result;
use super::patrol_gate::DecisionRuntimeResolver;
use crate::model::{
    AgentSpec, EvidenceDetail, EvidenceQuality, EvidenceReport, OutputField, OutputFieldType,
    ToolPolicy,
};
use crate::ports::ConversationTurn;

const INTERNAL_ALERT_KEY: &str = "__sysone_alert";
const MIN_FASTPATH_CERTAINTY: f32 = 0.50;
const MAX_FASTPATH_FIELDS: usize = 8;
const MAX_ENUM_OPTIONS: usize = 12;
const MAX_SCORE_LEVELS: usize = 10;
/// Empirical `d1-2B` hard discrete-bin ceiling (`(hi - lo) / step <= 127` for `step = 1`).
/// Ranges wider than 128 bins fall back to a coarse continuous head and must stay on LLM/VLM.
const MAX_BOUNDED_INT_SPAN: i64 = 127;

fn structured_fastpath_enabled_by_env() -> bool {
    if let Ok(raw) = std::env::var("NEOMIND_SYSTEMONE_STRUCTURED_FASTPATH") {
        let lower = raw.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "0" | "false" | "off" | "no" | "disabled") {
            return false;
        }
    }
    DecisionPillarMode::from_env("patrol_gate", "NEOMIND_SYSTEMONE_PATROL_GATE").is_enforcing()
}

fn looks_like_visual_ocr_task(text: &str) -> bool {
    let lower: String = text
        .to_ascii_lowercase()
        .chars()
        .map(|c| if matches!(c, '_' | '-') { ' ' } else { c })
        .collect();
    const EN_TOKENS: &[&str] = &[
        "ocr",
        "water meter",
        "electric meter",
        "gas meter",
        "meter reading",
        "analog dial",
        "dial reading",
        "gauge reading",
        "pressure gauge",
        "digital display",
        "lcd",
        "read the number",
        "read the value",
        "read the digit",
        "numeric reading",
        "license plate",
        "serial number",
        "barcode",
    ];
    if EN_TOKENS.iter().any(|tok| lower.contains(tok)) {
        return true;
    }
    const ZH_TOKENS: &[&str] = &[
        "读数",
        "表盘",
        "水表",
        "电表",
        "燃气表",
        "压力表",
        "仪表读",
        "屏幕数字",
        "液晶显示",
        "车牌",
        "序列号",
        "条码",
    ];
    ZH_TOKENS.iter().any(|tok| text.contains(tok))
}

fn evidence_has_vision(spec: &AgentSpec, evidence: &EvidenceReport) -> bool {
    if evidence.items.iter().any(|i| {
        matches!(i.detail, Some(EvidenceDetail::Vision { .. }))
            || matches!(i.result_type, crate::model::InputModality::Image)
    }) {
        return true;
    }
    let (_, extracted_images) =
        super::prompt_builder::build_evidence_prompt_with_media(&spec.user_prompt, evidence);
    !extracted_images.is_empty()
}

fn field_is_decision_eligible(field: &OutputField) -> bool {
    match &field.field_type {
        Some(OutputFieldType::Boolean) => true,
        Some(OutputFieldType::Enum(values)) => {
            values.len() >= 2
                && values.len() <= MAX_ENUM_OPTIONS
                && values.iter().all(|v| !v.trim().is_empty())
        }
        Some(OutputFieldType::Score(levels)) => {
            levels.len() >= 2
                && levels.len() <= MAX_SCORE_LEVELS
                && levels.iter().all(|v| !v.trim().is_empty())
        }
        Some(OutputFieldType::BoundedInt([lo, hi])) => {
            *lo < *hi
                && hi
                    .checked_sub(*lo)
                    .is_some_and(|span| span <= MAX_BOUNDED_INT_SPAN)
        }
        _ => false,
    }
}

fn has_explicit_alert_field(fields: &[OutputField]) -> bool {
    fields.iter().any(|f| {
        matches!(f.field_type, Some(OutputFieldType::Boolean))
            && matches!(
                f.name.trim().to_ascii_lowercase().as_str(),
                "alert"
                    | "is_alert"
                    | "alert_flag"
                    | "is_anomaly"
                    | "anomaly"
                    | "triggered"
                    | "alarm"
                    | "has_alert"
                    | "has_anomaly"
            )
    })
}

const MAX_FASTPATH_PROMPT_CHARS: usize = 1_200;
const MAX_FASTPATH_STRING_CHARS: usize = 400;
const MAX_FASTPATH_JSON_KEYS: usize = 24;
const MAX_FASTPATH_JSON_ITEMS: usize = 12;

fn json_fits_fastpath_caps(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::String(s) => {
            looks_like_base64_blob(s) || s.chars().count() <= MAX_FASTPATH_STRING_CHARS
        }
        serde_json::Value::Array(arr) => {
            arr.len() <= MAX_FASTPATH_JSON_ITEMS && arr.iter().all(json_fits_fastpath_caps)
        }
        serde_json::Value::Object(map) => {
            map.len() <= MAX_FASTPATH_JSON_KEYS && map.values().all(json_fits_fastpath_caps)
        }
        _ => true,
    }
}

fn evidence_fits_fastpath_caps(evidence: &EvidenceReport) -> bool {
    evidence.items.iter().all(|item| match &item.detail {
        Some(EvidenceDetail::Text { text }) => {
            looks_like_base64_blob(text) || text.chars().count() <= MAX_FASTPATH_STRING_CHARS
        }
        Some(EvidenceDetail::Structured { value }) => json_fits_fastpath_caps(value),
        Some(EvidenceDetail::TimeSeries { value, .. }) => {
            value.as_ref().is_none_or(json_fits_fastpath_caps)
        }
        Some(EvidenceDetail::Vision { .. }) | None => true,
    })
}

/// Strict eligibility predicate: zero-tool, no `controlled_actions` (which require
/// full `injection_guard` screening in the main LLM port), typed boolean/enum/score/
/// constrained-integer schema, no visual OCR numeric reading, fresh complete evidence,
/// non-interactive (no caller input follow-up).
///
/// Periodic/event/invoke runs carry prior execution journal summaries in
/// `prior_turns`; those must NOT disable the fast-path on execution #2+.
pub fn is_structured_sysone_eligible(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
) -> bool {
    is_structured_sysone_eligible_with_caller(spec, evidence, prior_turns, None)
}

/// Variant of [`is_structured_sysone_eligible`] accepting an explicit signal for
/// whether the caller supplied interactive free-text input (`caller.content`).
/// Event-triggered runs attach structured `SameReport` metadata (`content: None`)
/// and pass `Some(false)` so they remain eligible for the fast-path.
pub fn is_structured_sysone_eligible_with_caller(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
    has_interactive_caller_text: Option<bool>,
) -> bool {
    if !matches!(spec.tool_policy, ToolPolicy::Disabled) {
        return false;
    }
    if !spec.controlled_actions.is_empty() {
        return false;
    }
    if spec.output.fields.is_empty() || spec.output.fields.len() > MAX_FASTPATH_FIELDS {
        return false;
    }
    if spec
        .output
        .fields
        .iter()
        .any(|f| f.name == INTERNAL_ALERT_KEY)
    {
        return false;
    }
    if !spec.output.fields.iter().all(field_is_decision_eligible) {
        return false;
    }
    if !prior_turns.is_empty()
        && super::patrol_gate::prompt_depends_on_prior_runs(&spec.user_prompt)
    {
        return false;
    }
    let interactive_caller = has_interactive_caller_text
        .unwrap_or_else(|| super::prompt_builder::has_caller_input_marker(&spec.user_prompt));
    if interactive_caller {
        return false;
    }
    if spec.user_prompt.chars().count() > MAX_FASTPATH_PROMPT_CHARS {
        return false;
    }
    if evidence.items.is_empty() || evidence.items.len() > 12 || !evidence.missing_keys.is_empty() {
        return false;
    }
    if super::patrol_gate::evidence_contains_injection_signature(evidence) {
        return false;
    }
    if !evidence
        .items
        .iter()
        .all(|item| matches!(item.quality, EvidenceQuality::Fresh))
        || !evidence_fits_fastpath_caps(evidence)
    {
        return false;
    }
    // Anti-OCR gate: visual meter/dial/display reading must stay on VLM/OCR.
    if evidence_has_vision(spec, evidence)
        && spec.output.fields.iter().any(|f| {
            matches!(f.field_type, Some(OutputFieldType::BoundedInt(_)))
                && (looks_like_visual_ocr_task(&f.name)
                    || f.description
                        .as_deref()
                        .is_some_and(looks_like_visual_ocr_task)
                    || looks_like_visual_ocr_task(&spec.user_prompt))
        })
    {
        return false;
    }
    true
}

fn looks_like_base64_blob(s: &str) -> bool {
    let trimmed = s.trim();
    if trimmed.starts_with("data:image/") {
        return true;
    }
    trimmed.len() >= 180
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'-' | b'_'))
}

fn sanitize_evidence_json(val: &serde_json::Value) -> serde_json::Value {
    match val {
        serde_json::Value::String(s) => {
            if looks_like_base64_blob(s) {
                serde_json::Value::String("[image]".to_string())
            } else {
                serde_json::Value::String(clip_chars(s, MAX_FASTPATH_STRING_CHARS))
            }
        }
        serde_json::Value::Array(arr) => serde_json::Value::Array(
            arr.iter()
                .take(MAX_FASTPATH_JSON_ITEMS)
                .map(sanitize_evidence_json)
                .collect(),
        ),
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map.iter().take(MAX_FASTPATH_JSON_KEYS) {
                out.insert(k.clone(), sanitize_evidence_json(v));
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

fn summarize_structured_evidence_items(evidence: &EvidenceReport) -> Vec<serde_json::Value> {
    evidence
        .items
        .iter()
        .take(12)
        .map(|item| {
            let data = match &item.detail {
                Some(EvidenceDetail::Structured { value }) => sanitize_evidence_json(value),
                Some(EvidenceDetail::Text { text }) => {
                    if looks_like_base64_blob(text) {
                        serde_json::Value::String("[image]".to_string())
                    } else {
                        serde_json::Value::String(clip_chars(text, 240))
                    }
                }
                Some(EvidenceDetail::TimeSeries { points, value }) => serde_json::json!({
                    "points": points,
                    "latest": value.as_ref().map(sanitize_evidence_json),
                }),
                Some(EvidenceDetail::Vision {
                    image_source_field, ..
                }) => serde_json::Value::String(format!(
                    "attached camera snapshot ({image_source_field})"
                )),
                None => serde_json::Value::String("empty".to_string()),
            };
            serde_json::json!({
                "key": clip_chars(&item.key, 64),
                "source": clip_chars(&item.source_id, 96),
                "data": data,
            })
        })
        .collect()
}

fn collect_evidence_state_and_images(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
) -> Option<(serde_json::Value, Vec<DecisionImage>, bool)> {
    let (_sanitized_prompt, llm_images) =
        super::build_evidence_prompt_with_media(&spec.user_prompt, evidence);
    let mut images = Vec::with_capacity(llm_images.len());
    for img in llm_images {
        let raw = img.data.trim();
        if raw.is_empty() {
            continue;
        }
        // Unresolved host paths (`/api/images/...`) or remote URLs cannot be sent
        // raw to `/v1/systemone`; fall back to the main VLM pipeline which resolves them.
        if raw.starts_with("/api/")
            || raw.starts_with("http://")
            || raw.starts_with("https://")
            || img.mime_type.is_none()
        {
            return None;
        }
        let dec_img = if raw.starts_with("data:") {
            DecisionImage::from_data_url(raw)?
        } else {
            neomind_core::decision::DecisionImageInput::Object(DecisionImage {
                data: raw.to_string(),
                mime_type: img.mime_type.unwrap_or_default(),
            })
            .into_decision_image()
            .ok()?
        };
        images.push(dec_img);
    }
    let has_vision = !images.is_empty()
        || evidence.items.iter().any(|i| {
            matches!(i.detail, Some(EvidenceDetail::Vision { .. }))
                || matches!(i.result_type, crate::model::InputModality::Image)
        });
    let mut state = serde_json::json!({
        "agent_name": clip_chars(&spec.name, 80),
        "task_instruction": clip_chars(&spec.user_prompt, MAX_FASTPATH_PROMPT_CHARS),
        "evidence_items": summarize_structured_evidence_items(evidence),
    });
    if !prior_turns.is_empty() {
        let recent: Vec<String> = prior_turns
            .iter()
            .rev()
            .take(2)
            .rev()
            .filter_map(|t| {
                let s = t.assistant.trim();
                (!s.is_empty()).then(|| clip_chars(s, 160))
            })
            .collect();
        if !recent.is_empty() {
            state["recent_runs"] = serde_json::json!(recent);
        }
    }
    Some((state, images, has_vision))
}

fn build_structured_request(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
    alert_enabled: bool,
    timeout_ms: u64,
) -> Option<(DecisionRequest, bool, bool)> {
    let (state, images, has_vision) =
        collect_evidence_state_and_images(spec, evidence, prior_turns)?;
    let mut questions = IndexMap::new();
    for field in &spec.output.fields {
        let desc = field
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match &field.field_type {
            Some(OutputFieldType::Boolean) => {
                let instructions = match desc {
                    Some(d) => format!(
                        "For output field '{}': {d}. Evaluate strictly from task_instruction and evidence_items.",
                        field.name
                    ),
                    None => format!(
                        "Does output boolean field '{}' evaluate to true based on task_instruction and evidence_items?",
                        field.name
                    ),
                };
                let mut criteria = IndexMap::new();
                criteria.insert("yes".to_string(), format!("{} is true", field.name));
                criteria.insert("no".to_string(), format!("{} is false", field.name));
                questions.insert(
                    field.name.clone(),
                    DecisionQuestion::Noul {
                        instructions,
                        criteria: Some(criteria),
                    },
                );
            }
            Some(OutputFieldType::Enum(values)) => {
                let instructions = match desc {
                    Some(d) => format!(
                        "Classify {} ({d}) from task_instruction and evidence_items.",
                        field.name
                    ),
                    None => format!(
                        "Classify {} from task_instruction and evidence_items.",
                        field.name
                    ),
                };
                let mut criteria = IndexMap::new();
                for v in values {
                    let trimmed = v.trim();
                    criteria.insert(trimmed.to_string(), format!("{} = {}", field.name, trimmed));
                }
                questions.insert(
                    field.name.clone(),
                    DecisionQuestion::Choice {
                        instructions,
                        criteria,
                        multiple: false,
                    },
                );
            }
            Some(OutputFieldType::Score(levels)) => {
                let instructions = match desc {
                    Some(d) => format!(
                        "Rate {} ({d}) strictly from task_instruction and evidence_items.",
                        field.name
                    ),
                    None => format!(
                        "Rate {} on the ordered rubric strictly from task_instruction and evidence_items.",
                        field.name
                    ),
                };
                questions.insert(
                    field.name.clone(),
                    DecisionQuestion::Score {
                        instructions,
                        criteria: levels.iter().map(|l| l.trim().to_string()).collect(),
                    },
                );
            }
            Some(OutputFieldType::BoundedInt([lo, hi])) => {
                let instructions = match desc {
                    Some(d) => format!(
                        "Estimate integer {} ({d}) within [{lo}, {hi}] strictly from task_instruction and evidence_items.",
                        field.name
                    ),
                    None => format!(
                        "Estimate integer {} within [{lo}, {hi}] strictly from task_instruction and evidence_items.",
                        field.name
                    ),
                };
                questions.insert(
                    field.name.clone(),
                    DecisionQuestion::Number {
                        instructions,
                        range: [*lo as f64, *hi as f64],
                        step: Some(1.0),
                        unit: None,
                    },
                );
            }
            _ => {}
        }
    }

    let added_internal_alert = alert_enabled && !has_explicit_alert_field(&spec.output.fields);
    if added_internal_alert {
        let mut criteria = IndexMap::new();
        criteria.insert(
            "yes".to_string(),
            "An alert, breach, anomaly, or hazard condition specified in task_instruction is triggered."
                .to_string(),
        );
        criteria.insert(
            "no".to_string(),
            "Evidence is normal/nominal and no alert condition is triggered.".to_string(),
        );
        questions.insert(
            INTERNAL_ALERT_KEY.to_string(),
            DecisionQuestion::Noul {
                instructions: "Is an alert or anomaly condition triggered according to task_instruction and evidence_items?".to_string(),
                criteria: Some(criteria),
            },
        );
    }

    Some((
        DecisionRequest {
            model: None,
            state,
            questions,
            images,
            temperature: None,
            score_readout: None,
            abstain_below: None,
            set_size: None,
            timeout_ms: Some(timeout_ms),
            meta: DecisionRequestMeta::p2("patrol_gate"),
        },
        added_internal_alert,
        has_vision,
    ))
}

fn normalized_field_certainty(field: &OutputField, ans: &DecisionAnswer) -> f32 {
    if let (
        Some(OutputFieldType::BoundedInt([lo, hi])),
        DecisionAnswer::Number {
            number,
            interval,
            confidence,
            ..
        },
    ) = (&field.field_type, ans)
    {
        if let Some(c) = confidence
            && c.is_finite()
        {
            return c.clamp(0.0, 1.0);
        }
        if !number.is_finite() {
            return 0.0;
        }
        // `llama.cpp` d1-2B `number` omits `confidence` and emits `[p10, p90]` `interval`.
        // Normalize interval width against the declared discrete span `[lo, hi]`.
        if let Some([a, b]) = interval
            && a.is_finite()
            && b.is_finite()
            && b >= a
        {
            let span = ((*hi - *lo) as f64).max(1.0);
            return (1.0 - ((b - a) / span).clamp(0.0, 1.0)) as f32;
        }
        return ans.certainty();
    }
    if let DecisionAnswer::Choice {
        choices: None,
        probabilities,
        ..
    } = ans
        && probabilities.len() >= 2
    {
        if probabilities
            .values()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        {
            return 0.0;
        }
        let p_max = probabilities.values().copied().fold(0.0_f32, f32::max);
        let nf = probabilities.len() as f32;
        return ((nf * p_max - 1.0) / (nf - 1.0)).clamp(0.0, 1.0);
    }
    ans.certainty()
}

/// Map 0-indexed `/v1/systemone` `score` (`0..N-1`) to the rubric's natural scale:
/// `0..N-1` when the first rubric label starts with `"0"`, otherwise `1..N`.
fn map_wire_score_to_rubric(raw_score: f32, levels: &[String]) -> f64 {
    let max_idx = levels.len().saturating_sub(1) as f64;
    let clamped_idx = (raw_score as f64).clamp(0.0, max_idx);
    let zero_based = levels
        .first()
        .is_some_and(|s| s.trim_start().starts_with('0'));
    let base = if zero_based { 0.0 } else { 1.0 };
    ((base + clamped_idx) * 100.0).round() / 100.0
}

fn parse_structured_response(
    spec: &AgentSpec,
    resp: &DecisionResponse,
    added_internal_alert: bool,
    model: &str,
) -> Option<(RunOutcome, f32)> {
    let mut map = serde_json::Map::new();
    let mut min_certainty: f32 = 1.0;
    let mut summary_parts = Vec::new();

    for field in &spec.output.fields {
        let ans = resp.answers.get(&field.name)?;
        let cert = normalized_field_certainty(field, ans);
        if !cert.is_finite() || cert < MIN_FASTPATH_CERTAINTY {
            return None;
        }
        min_certainty = min_certainty.min(cert);
        match (&field.field_type, ans) {
            (Some(OutputFieldType::Boolean), DecisionAnswer::Noul { noul }) if noul.is_finite() => {
                let b = *noul >= 0.5;
                map.insert(field.name.clone(), serde_json::Value::Bool(b));
                summary_parts.push(format!("{}={}", field.name, b));
            }
            (Some(OutputFieldType::Enum(values)), DecisionAnswer::Choice { choice, .. }) => {
                let matched = values
                    .iter()
                    .find(|v| v.trim().eq_ignore_ascii_case(choice.trim()))
                    .map(|v| v.trim().to_string())?;
                map.insert(
                    field.name.clone(),
                    serde_json::Value::String(matched.clone()),
                );
                summary_parts.push(format!("{}={}", field.name, matched));
            }
            (Some(OutputFieldType::Score(levels)), DecisionAnswer::Score { score, .. })
                if score.is_finite() =>
            {
                let mapped = map_wire_score_to_rubric(*score, levels);
                map.insert(field.name.clone(), serde_json::json!(mapped));
                summary_parts.push(format!("{}={}", field.name, mapped));
            }
            (
                Some(OutputFieldType::BoundedInt([lo, hi])),
                DecisionAnswer::Number { number, .. },
            ) if number.is_finite() => {
                let rounded = number.clamp(*lo as f64, *hi as f64).round() as i64;
                map.insert(field.name.clone(), serde_json::json!(rounded));
                summary_parts.push(format!("{}={}", field.name, rounded));
            }
            _ => return None,
        }
    }

    let rounded_conf = ((min_certainty as f64) * 1000.0).round() / 1000.0;
    // Never overwrite a user-declared output field named `"confidence"`.
    map.entry("confidence".to_string())
        .or_insert_with(|| serde_json::json!(rounded_conf));
    let structured_val = serde_json::Value::Object(map);

    // When `added_internal_alert` is true, the schema has NO explicit boolean alert
    // field (`alert`/`is_anomaly`/etc.). Honor `__sysone_alert` BEFORE falling back
    // to enum heuristics (`status: "warning"`), which would otherwise override an
    // instruction like "Alert ONLY when critical".
    let alert = if added_internal_alert {
        let ans = resp.answers.get(INTERNAL_ALERT_KEY)?;
        let alert_cert = ans.certainty();
        if !alert_cert.is_finite() || alert_cert < MIN_FASTPATH_CERTAINTY {
            return None;
        }
        match ans {
            DecisionAnswer::Noul { noul } if noul.is_finite() => *noul >= 0.5,
            _ => return None,
        }
    } else {
        alert_from_structured_result(&structured_val).unwrap_or(false)
    };

    let brief = format!(
        "System One fast-path ({model}, {}ms): {}",
        resp.latency_ms,
        summary_parts.join(", ")
    );

    Some((
        RunOutcome {
            brief_text: Some(brief.clone()),
            conclusion: Some(brief),
            structured_result: Some(structured_val),
            alert_criteria_met: alert,
            status_hint: None,
            tool_calls: Vec::new(),
        },
        min_certainty,
    ))
}

/// Attempt to evaluate a pure enum/boolean structured agent via System One.
///
/// Returns `None` whenever System One is absent, disabled, unsupported for the
/// evidence modality, uncertain, or fails — caller falls back to main LLM.
pub async fn try_structured_sysone(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
    decision_resolver: Option<&DecisionRuntimeResolver>,
    alert_enabled: bool,
) -> Option<RunOutcome> {
    try_structured_sysone_with_caller(
        spec,
        evidence,
        prior_turns,
        decision_resolver,
        alert_enabled,
        None,
    )
    .await
}

pub async fn try_structured_sysone_with_caller(
    spec: &AgentSpec,
    evidence: &EvidenceReport,
    prior_turns: &[ConversationTurn],
    decision_resolver: Option<&DecisionRuntimeResolver>,
    alert_enabled: bool,
    has_interactive_caller_text: Option<bool>,
) -> Option<RunOutcome> {
    let schema_eligible = matches!(spec.tool_policy, ToolPolicy::Disabled)
        && spec.controlled_actions.is_empty()
        && !spec.output.fields.is_empty()
        && spec.output.fields.len() <= MAX_FASTPATH_FIELDS
        && spec.output.fields.iter().all(field_is_decision_eligible);
    if !schema_eligible {
        return None;
    }
    if !is_structured_sysone_eligible_with_caller(
        spec,
        evidence,
        prior_turns,
        has_interactive_caller_text,
    ) {
        let non_fresh: Vec<&str> = evidence
            .items
            .iter()
            .filter(|i| !matches!(i.quality, EvidenceQuality::Fresh))
            .map(|i| i.key.as_str())
            .collect();
        tracing::info!(
            agent_id = %spec.id,
            caller_input = has_interactive_caller_text.unwrap_or_else(|| super::prompt_builder::has_caller_input_marker(&spec.user_prompt)),
            items = evidence.items.len(),
            missing_keys = ?evidence.missing_keys,
            non_fresh = ?non_fresh,
            "structured_sysone: skipped eligible schema (falling back to LLM)"
        );
        return None;
    }
    if !structured_fastpath_enabled_by_env() {
        neomind_core::decision::record_decision_skip("patrol_gate", "structured_disabled");
        tracing::info!(
            agent_id = %spec.id,
            "structured_sysone: disabled by env/pillar config (falling back to LLM)"
        );
        return None;
    }
    let Some(runtime) = decision_resolver.and_then(|r| r()) else {
        neomind_core::decision::record_decision_skip("patrol_gate", "structured_no_runtime");
        tracing::debug!(
            agent_id = %spec.id,
            "structured_sysone: no decision runtime installed (falling back to LLM)"
        );
        return None;
    };
    if !is_d1_capable_runtime(runtime.as_ref()) {
        neomind_core::decision::record_decision_skip("patrol_gate", "structured_unsupported_model");
        tracing::info!(
            agent_id = %spec.id,
            model = %runtime.model_name(),
            "structured_sysone: decision runtime not D1-capable (falling back to LLM)"
        );
        return None;
    }

    let timeout_ms = neomind_core::decision::effective_pillar_timeout_ms(
        "patrol_gate",
        "NEOMIND_SYSTEMONE_PATROL_TIMEOUT_MS",
        5000,
    )
    .clamp(200, 30_000);
    let Some((mut req, added_internal_alert, has_vision)) =
        build_structured_request(spec, evidence, prior_turns, alert_enabled, timeout_ms)
    else {
        tracing::info!(
            agent_id = %spec.id,
            "structured_sysone: unresolved vision/image evidence (falling back to LLM)"
        );
        return None;
    };
    if has_vision && !runtime.capabilities().supports_vision {
        tracing::info!(
            agent_id = %spec.id,
            model = %runtime.model_name(),
            "structured_sysone: vision evidence but runtime lacks vision (falling back to LLM)"
        );
        return None;
    }
    if has_vision && req.images.is_empty() {
        tracing::info!(
            agent_id = %spec.id,
            "structured_sysone: vision evidence had no extractable image bytes (falling back to LLM)"
        );
        return None;
    }
    let effective_timeout_ms = if has_vision {
        timeout_ms.max(10_000)
    } else {
        timeout_ms
    };
    req.timeout_ms = Some(effective_timeout_ms);
    let runtime_model = runtime.model_name().to_string();
    let started = std::time::Instant::now();
    let resp = match tokio::time::timeout(
        Duration::from_millis(effective_timeout_ms),
        runtime.decide(req),
    )
    .await
    {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            neomind_core::decision::record_decision_error_unless_bypass(
                "patrol_gate",
                &e,
                "structured_fastpath_error",
                started.elapsed().as_millis() as u64,
            );
            tracing::info!(agent_id = %spec.id, error = %e, "structured_sysone: decide error (falling back to LLM)");
            return None;
        }
        Err(_) => {
            neomind_core::decision::record_decision_error(
                "patrol_gate",
                "structured_fastpath_timeout",
                started.elapsed().as_millis() as u64,
            );
            tracing::info!(agent_id = %spec.id, timeout_ms, "structured_sysone: timeout (falling back to LLM)");
            return None;
        }
    };

    let clean_model = sanitize_decision_model_name(&resp.model, Some(runtime_model.as_str()));
    let Some((outcome, min_certainty)) =
        parse_structured_response(spec, &resp, added_internal_alert, &clean_model)
    else {
        neomind_core::decision::record_decision_skip("patrol_gate", "structured_low_certainty");
        tracing::info!(
            agent_id = %spec.id,
            model = %clean_model,
            latency_ms = resp.latency_ms,
            "structured_sysone: low certainty or mismatched answer shape (falling back to LLM)"
        );
        return None;
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    neomind_core::decision::record_decision(
        "patrol_gate",
        &clean_model,
        if outcome.alert_criteria_met {
            "structured_alert"
        } else {
            "structured_nominal"
        },
        true,
        elapsed_ms,
        Some(min_certainty),
    );
    tracing::info!(
        agent_id = %spec.id,
        model = %clean_model,
        latency_ms = resp.latency_ms,
        fields = spec.output.fields.len(),
        alert = outcome.alert_criteria_met,
        "structured_sysone: completed enum/boolean structured agent without main LLM"
    );
    Some(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        EvidenceItem, InputContract, InputModality, NotifyPolicy, OutputContract, PacingPolicy,
        TriggerSpec,
    };
    use async_trait::async_trait;
    use neomind_core::decision::{
        DecisionCapabilities, DecisionError, DecisionRuntime, infer_decision_primitives_for_model,
    };
    use std::sync::Arc;

    struct MockDecision {
        answers: IndexMap<String, DecisionAnswer>,
        vision: bool,
    }

    #[async_trait]
    impl DecisionRuntime for MockDecision {
        async fn decide(
            &self,
            _req: DecisionRequest,
        ) -> std::result::Result<DecisionResponse, DecisionError> {
            Ok(DecisionResponse {
                id: Some("d1-fast".into()),
                model: "d1-2b".into(),
                answers: self.answers.clone(),
                usage: None,
                latency_ms: 42,
            })
        }

        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities {
                decision_only: true,
                supports_vision: self.vision,
                max_ctx: Some(4096),
                primitives: infer_decision_primitives_for_model("d1-2b"),
            }
        }

        fn model_name(&self) -> &str {
            "d1-2b"
        }
    }

    fn base_spec(fields: Vec<OutputField>) -> AgentSpec {
        AgentSpec {
            id: "agt-struct".into(),
            name: "Coldroom Triage".into(),
            description: None,
            user_prompt: "Classify risk_level and whether breach occurred (temp > -12C).".into(),
            llm_backend_id: None,
            preset: None,
            trigger: TriggerSpec::Interval { every_secs: 60 },
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract {
                fields,
                publish: true,
            },
            notify: NotifyPolicy {
                on_alert: true,
                ..Default::default()
            },
            controlled_actions: vec![],
            config_version: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn fresh_evidence() -> EvidenceReport {
        EvidenceReport {
            items: vec![EvidenceItem {
                key: "temp".into(),
                source_id: "device:cold-1:temp".into(),
                result_type: InputModality::Metric,
                observed_at: Some(1000),
                valid_window: None,
                fetched_at: 1000,
                quality: EvidenceQuality::Fresh,
                detail: Some(EvidenceDetail::Structured {
                    value: serde_json::json!({"value": -4.2}),
                }),
                binding_proof: "ok".into(),
            }],
            missing_keys: vec![],
            skip_reason: None,
        }
    }

    #[tokio::test]
    async fn returns_none_when_no_decision_model_installed() {
        let spec = base_spec(vec![OutputField {
            name: "is_breach".into(),
            depends_on: vec!["temp".into()],
            description: Some("true if temp > -12C".into()),
            field_type: Some(OutputFieldType::Boolean),
            write_targets: vec![],
        }]);
        let resolver: DecisionRuntimeResolver = Arc::new(|| None);
        let res = try_structured_sysone(&spec, &fresh_evidence(), &[], Some(&resolver), true).await;
        assert!(res.is_none());
    }

    #[tokio::test]
    async fn evaluates_enum_and_boolean_fields_in_single_decision_call() {
        let spec = base_spec(vec![
            OutputField {
                name: "risk_level".into(),
                depends_on: vec!["temp".into()],
                description: Some("coldchain risk".into()),
                field_type: Some(OutputFieldType::Enum(vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                ])),
                write_targets: vec![],
            },
            OutputField {
                name: "is_alert".into(),
                depends_on: vec!["temp".into()],
                description: Some("temp above -12C".into()),
                field_type: Some(OutputFieldType::Boolean),
                write_targets: vec![],
            },
        ]);
        let mut answers = IndexMap::new();
        answers.insert(
            "risk_level".into(),
            DecisionAnswer::Choice {
                choice: "high".into(),
                choices: None,
                probabilities: IndexMap::from([
                    ("low".into(), 0.02),
                    ("medium".into(), 0.08),
                    ("high".into(), 0.90),
                ]),
                confidence: Some(0.90),
            },
        );
        answers.insert("is_alert".into(), DecisionAnswer::Noul { noul: 0.94 });
        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDecision {
            answers,
            vision: false,
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let out = try_structured_sysone(&spec, &fresh_evidence(), &[], Some(&resolver), true)
            .await
            .expect("fast-path should fire");
        let sr = out.structured_result.expect("structured_result");
        assert_eq!(sr["risk_level"], "high");
        assert_eq!(sr["is_alert"], true);
        assert!(out.alert_criteria_met);
        assert!(out.brief_text.unwrap().contains("d1-2b"));
    }

    #[tokio::test]
    async fn falls_back_to_llm_when_any_field_is_text_or_untyped() {
        let spec = base_spec(vec![
            OutputField {
                name: "risk_level".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Enum(vec!["low".into(), "high".into()])),
                write_targets: vec![],
            },
            OutputField {
                name: "summary".into(),
                depends_on: vec![],
                description: Some("free-text summary".into()),
                field_type: Some(OutputFieldType::Text),
                write_targets: vec![],
            },
        ]);
        assert!(!is_structured_sysone_eligible(
            &spec,
            &fresh_evidence(),
            &[]
        ));
    }

    #[tokio::test]
    async fn falls_back_when_certainty_too_low() {
        let spec = base_spec(vec![OutputField {
            name: "is_alert".into(),
            depends_on: vec![],
            description: None,
            field_type: Some(OutputFieldType::Boolean),
            write_targets: vec![],
        }]);
        let mut answers = IndexMap::new();
        // certainty = |2*0.52 - 1| = 0.04 < 0.15
        answers.insert("is_alert".into(), DecisionAnswer::Noul { noul: 0.52 });
        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDecision {
            answers,
            vision: false,
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let res = try_structured_sysone(&spec, &fresh_evidence(), &[], Some(&resolver), true).await;
        assert!(res.is_none());
    }

    #[tokio::test]
    async fn subsequent_runs_with_prior_turns_still_use_fastpath() {
        let spec = base_spec(vec![OutputField {
            name: "is_alert".into(),
            depends_on: vec!["temp".into()],
            description: Some("breach flag".into()),
            field_type: Some(OutputFieldType::Boolean),
            write_targets: vec![],
        }]);
        let prior = vec![ConversationTurn {
            user: "run 1".into(),
            assistant: "System One fast-path (d1-2b, 55ms): is_alert=false".into(),
        }];
        assert!(is_structured_sysone_eligible(
            &spec,
            &fresh_evidence(),
            &prior
        ));
        let (req, _, _) = build_structured_request(&spec, &fresh_evidence(), &prior, true, 5000)
            .expect("eligible structured request");
        assert!(
            req.state
                .get("recent_runs")
                .and_then(|v| v.as_array())
                .is_some_and(|a| a.len() == 1),
            "prior run summaries should be forwarded in state.recent_runs"
        );
        let mut answers = IndexMap::new();
        answers.insert("is_alert".into(), DecisionAnswer::Noul { noul: 0.91 });
        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDecision {
            answers,
            vision: false,
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let out = try_structured_sysone(&spec, &fresh_evidence(), &prior, Some(&resolver), true)
            .await
            .expect("execution #2+ with prior_turns must still hit System One fast-path");
        assert!(out.alert_criteria_met);
        assert_eq!(out.structured_result.unwrap()["is_alert"], true);

        // Interactive caller follow-up still falls back to main LLM.
        let mut caller_spec = spec.clone();
        caller_spec.user_prompt = "Check temp\n\n[Caller input]\nExplain why".into();
        assert!(!is_structured_sysone_eligible(
            &caller_spec,
            &fresh_evidence(),
            &prior
        ));

        // Oversized prompt or JSON evidence must fall back to main LLM instead of truncating.
        let mut long_prompt_spec = spec.clone();
        long_prompt_spec.user_prompt = "x".repeat(MAX_FASTPATH_PROMPT_CHARS + 1);
        assert!(!is_structured_sysone_eligible(
            &long_prompt_spec,
            &fresh_evidence(),
            &[]
        ));

        let mut wide_map = serde_json::Map::new();
        for i in 0..=MAX_FASTPATH_JSON_KEYS {
            wide_map.insert(format!("k{i}"), serde_json::json!(i));
        }
        let mut wide_ev = fresh_evidence();
        wide_ev.items[0].detail = Some(EvidenceDetail::Structured {
            value: serde_json::Value::Object(wide_map),
        });
        assert!(!is_structured_sysone_eligible(&spec, &wide_ev, &[]));
    }

    #[tokio::test]
    async fn evaluates_score_0indexed_and_bounded_int_with_interval_certainty() {
        let spec = base_spec(vec![
            OutputField {
                name: "risk_score".into(),
                depends_on: vec!["temp".into()],
                description: Some("1=Nominal to 5=Critical".into()),
                field_type: Some(OutputFieldType::Score(vec![
                    "Nominal".into(),
                    "Minor".into(),
                    "Moderate".into(),
                    "High".into(),
                    "Critical".into(),
                ])),
                write_targets: vec![],
            },
            OutputField {
                name: "worker_count".into(),
                depends_on: vec!["temp".into()],
                description: Some("Visible workers".into()),
                field_type: Some(OutputFieldType::BoundedInt([0, 15])),
                write_targets: vec![],
            },
            OutputField {
                name: "is_alert".into(),
                depends_on: vec!["temp".into()],
                description: Some("Alert flag".into()),
                field_type: Some(OutputFieldType::Boolean),
                write_targets: vec![],
            },
        ]);
        let mut answers = IndexMap::new();
        // Real d1-2b returns 0-indexed score 3.0 -> maps to 4.0 on 1..5 rubric
        answers.insert(
            "risk_score".into(),
            DecisionAnswer::Score {
                score: 3.0,
                probabilities: IndexMap::from([
                    ("0".into(), 0.02),
                    ("1".into(), 0.03),
                    ("2".into(), 0.05),
                    ("3".into(), 0.85),
                    ("4".into(), 0.05),
                ]),
                legend: IndexMap::new(),
                confidence: Some(0.85),
            },
        );
        // Real d1-2b returns number with confidence=None and tight [p10, p90] interval
        answers.insert(
            "worker_count".into(),
            DecisionAnswer::Number {
                number: 3.0,
                interval: Some([3.0, 4.0]),
                unit: None,
                confidence: None,
            },
        );
        answers.insert("is_alert".into(), DecisionAnswer::Noul { noul: 0.92 });
        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDecision {
            answers,
            vision: false,
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let out = try_structured_sysone(&spec, &fresh_evidence(), &[], Some(&resolver), true)
            .await
            .expect("Score + BoundedInt fast-path should succeed");
        let sr = out.structured_result.expect("structured_result");
        assert_eq!(sr["risk_score"], 4.0);
        assert_eq!(sr["worker_count"], 3);
        assert_eq!(sr["is_alert"], true);
        assert!(out.alert_criteria_met);
    }

    #[test]
    fn score_respects_zero_based_rubric_prefix() {
        let zero_rubric = vec!["0: None".into(), "1: Mild".into(), "2: Severe".into()];
        assert_eq!(map_wire_score_to_rubric(2.0, &zero_rubric), 2.0);
        let one_rubric = vec!["1: Nominal".into(), "2: Warn".into(), "3: Critical".into()];
        assert_eq!(map_wire_score_to_rubric(2.0, &one_rubric), 3.0);
    }

    #[test]
    fn rejects_wide_bounded_int_unbounded_number_and_visual_ocr_to_llm() {
        // Plain unbounded Number stays ineligible (safe default for floats/decimals)
        let plain_num = base_spec(vec![OutputField {
            name: "temperature_c".into(),
            depends_on: vec![],
            description: Some("Exact temperature".into()),
            field_type: Some(OutputFieldType::Number),
            write_targets: vec![],
        }]);
        assert!(!is_structured_sysone_eligible(
            &plain_num,
            &fresh_evidence(),
            &[]
        ));

        // Span > 127 (> 128 discrete bins) must fall back to LLM
        let wide_int = base_spec(vec![OutputField {
            name: "rpm".into(),
            depends_on: vec![],
            description: Some("Motor RPM".into()),
            field_type: Some(OutputFieldType::BoundedInt([0, 200])),
            write_targets: vec![],
        }]);
        assert!(!is_structured_sysone_eligible(
            &wide_int,
            &fresh_evidence(),
            &[]
        ));

        // Vision evidence + OCR prompt on BoundedInt([0, 100]) must fall back to VLM
        let mut ocr_spec = base_spec(vec![OutputField {
            name: "meter_reading".into(),
            depends_on: vec!["cam".into()],
            description: Some("Read pressure gauge dial reading".into()),
            field_type: Some(OutputFieldType::BoundedInt([0, 100])),
            write_targets: vec![],
        }]);
        ocr_spec.user_prompt = "Read the analog dial reading on the pressure gauge.".into();
        let vision_ev = EvidenceReport {
            items: vec![EvidenceItem {
                key: "cam".into(),
                source_id: "device:cam-1:image".into(),
                result_type: InputModality::Image,
                observed_at: Some(1000),
                valid_window: None,
                fetched_at: 1000,
                quality: EvidenceQuality::Fresh,
                detail: Some(EvidenceDetail::Vision {
                    image_source_field: "image".into(),
                    vision_path: "data:image/png;base64,AAAA".into(),
                }),
                binding_proof: "ok".into(),
            }],
            missing_keys: vec![],
            skip_reason: None,
        };
        assert!(!is_structured_sysone_eligible(&ocr_spec, &vision_ev, &[]));

        // Vision evidence + visual counting (non-OCR) on BoundedInt([0, 15]) MUST be eligible!
        let mut count_spec = base_spec(vec![OutputField {
            name: "worker_count".into(),
            depends_on: vec!["cam".into()],
            description: Some("Number of workers visible".into()),
            field_type: Some(OutputFieldType::BoundedInt([0, 15])),
            write_targets: vec![],
        }]);
        count_spec.user_prompt = "Count total workers visible in the workshop bay.".into();
        assert!(is_structured_sysone_eligible(&count_spec, &vision_ev, &[]));

        // WholeDevice Structured payload containing an embedded base64 data URL must
        // ALSO trigger the anti-OCR guard instead of bypassing to d1-2b.
        let jpeg_data_url = format!("data:image/jpeg;base64,/9j/{}", "A".repeat(256));
        let whole_device_vision_ev = EvidenceReport {
            items: vec![EvidenceItem {
                key: "cam".into(),
                source_id: "device:cam-1".into(),
                result_type: InputModality::StructuredJson,
                observed_at: Some(1000),
                valid_window: None,
                fetched_at: 1000,
                quality: EvidenceQuality::Fresh,
                detail: Some(EvidenceDetail::Structured {
                    value: serde_json::json!({
                        "image": jpeg_data_url
                    }),
                }),
                binding_proof: "ok".into(),
            }],
            missing_keys: vec![],
            skip_reason: None,
        };
        assert!(!is_structured_sysone_eligible(
            &ocr_spec,
            &whole_device_vision_ev,
            &[]
        ));

        // Enum `status: "warning"` must NOT override `__sysone_alert = false` when
        // the schema has no explicit boolean alert field.
        let mut status_spec = base_spec(vec![OutputField {
            name: "status".into(),
            depends_on: vec!["temp".into()],
            description: Some("Operational status".into()),
            field_type: Some(OutputFieldType::Enum(vec![
                "normal".into(),
                "warning".into(),
                "critical".into(),
            ])),
            write_targets: vec![],
        }]);
        status_spec.user_prompt = "Alert ONLY when critical.".into();
        let mut answers = IndexMap::new();
        answers.insert(
            "status".into(),
            DecisionAnswer::Choice {
                choice: "warning".into(),
                choices: None,
                probabilities: IndexMap::from([
                    ("normal".into(), 0.05),
                    ("warning".into(), 0.90),
                    ("critical".into(), 0.05),
                ]),
                confidence: Some(0.90),
            },
        );
        answers.insert(
            INTERNAL_ALERT_KEY.into(),
            DecisionAnswer::Noul { noul: 0.05 },
        );
        let resp = DecisionResponse {
            id: Some("req-1".into()),
            model: "d1-2b".into(),
            answers,
            latency_ms: 15,
            usage: Default::default(),
        };
        let (outcome, _) = parse_structured_response(&status_spec, &resp, true, "d1-2b")
            .expect("should parse cleanly");
        assert!(
            !outcome.alert_criteria_met,
            "__sysone_alert=false must take precedence over enum status=warning"
        );
    }

    #[test]
    fn ocr_guard_normalizes_snake_and_kebab_case_and_event_caller_stays_eligible() {
        assert!(looks_like_visual_ocr_task("meter_reading"));
        assert!(looks_like_visual_ocr_task("pressure-gauge"));
        assert!(looks_like_visual_ocr_task("license_plate_num"));
        assert!(!looks_like_visual_ocr_task("person_count"));

        let mut event_spec = base_spec(vec![OutputField {
            name: "is_alert".into(),
            depends_on: vec!["temp".into()],
            description: Some("breach flag".into()),
            field_type: Some(OutputFieldType::Boolean),
            write_targets: vec![],
        }]);
        event_spec.user_prompt =
            "Check temp\n## Caller Input\nSource: device:cold-1\nData: {\"report_id\":\"cold-1:1\"}"
                .into();
        assert!(is_structured_sysone_eligible_with_caller(
            &event_spec,
            &fresh_evidence(),
            &[],
            Some(false),
        ));
        assert!(!is_structured_sysone_eligible_with_caller(
            &event_spec,
            &fresh_evidence(),
            &[],
            Some(true),
        ));
    }
}

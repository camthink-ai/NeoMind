//! System One (`/v1/systemone`) semantic alert triage for rule notifications.
//!
//! Runs inside the rule engine's spawned `RuleAction::Notify` delivery task so
//! it never blocks rule evaluation or EventBus draining. Produces a single
//! batched 3-in-1 decision (`severity`, `actionable`, `false_alarm`) that:
//! - records an audit payload under `msg.metadata["systemone_triage"]`,
//! - suppresses external push on high-confidence false alarms by marking the
//!   message `MessageStatus::FalsePositive` (still stored in-app for feedback),
//! - escalates genuine critical alerts so high-severity channels receive them,
//! - downgrades benign informational chatter from `Warning` to `Info`, and
//! - never downgrades or suppresses `MessageSeverity::Emergency` (safety floor).
//!
//! Environment controls:
//! - `NEOMIND_SYSTEMONE_ALERT_TRIAGE`: `off | shadow | active | auto` (default `auto`).
//! - `NEOMIND_SYSTEMONE_ALERT_FALSE_ALARM_THRESHOLD`: `0.50..=0.95` (default `0.75`).
//! - `NEOMIND_SYSTEMONE_ALERT_TIMEOUT_MS`: `200..=30_000` (default `5000`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use neomind_core::decision::{
    DecisionAnswer, DecisionPillarMode, DecisionQuestion, DecisionRequest, DecisionRequestMeta,
    DecisionResponse, DecisionRuntime, IndexMap, clip_chars, is_d1_capable_runtime,
};
use neomind_messages::{Message, MessageSeverity, MessageStatus};

/// Host-injected resolver avoiding a reverse crate dependency on `neomind-agent`.
pub type DecisionRuntimeResolver = Arc<dyn Fn() -> Option<Arc<dyn DecisionRuntime>> + Send + Sync>;

pub const DEFAULT_ALERT_FALSE_ALARM_THRESHOLD: f32 = 0.75;
pub const DEFAULT_ALERT_TRIAGE_TIMEOUT_MS: u64 = 5000;

pub type AlertTriageMode = DecisionPillarMode;

#[derive(Debug, Clone)]
pub struct AlertTriageConfig {
    pub mode: AlertTriageMode,
    pub false_alarm_threshold: f32,
    pub timeout_ms: u64,
}

impl Default for AlertTriageConfig {
    fn default() -> Self {
        Self {
            mode: AlertTriageMode::Auto,
            false_alarm_threshold: DEFAULT_ALERT_FALSE_ALARM_THRESHOLD,
            timeout_ms: DEFAULT_ALERT_TRIAGE_TIMEOUT_MS,
        }
    }
}

impl AlertTriageConfig {
    pub fn from_env() -> Self {
        let mode = DecisionPillarMode::from_env("alert_triage", "NEOMIND_SYSTEMONE_ALERT_TRIAGE");
        let false_alarm_threshold = neomind_core::decision::effective_pillar_threshold(
            "alert_triage",
            None,
            "NEOMIND_SYSTEMONE_ALERT_FALSE_ALARM_THRESHOLD",
            DEFAULT_ALERT_FALSE_ALARM_THRESHOLD,
        )
        .clamp(0.50, 0.95);
        let timeout_ms = neomind_core::decision::effective_pillar_timeout_ms(
            "alert_triage",
            "NEOMIND_SYSTEMONE_ALERT_TIMEOUT_MS",
            DEFAULT_ALERT_TRIAGE_TIMEOUT_MS,
        )
        .clamp(200, 30_000);
        Self {
            mode,
            false_alarm_threshold,
            timeout_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AlertTriageVerdict {
    pub severity: String,
    pub severity_confidence: f32,
    pub actionable_prob: f32,
    pub false_alarm_prob: f32,
    pub latency_ms: u64,
    pub model: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlertTriageAction {
    Skipped,
    ShadowRecorded,
    EmergencyFloorPreserved,
    FalseAlarmSuppressed,
    Escalated,
    Downgraded,
    Annotated,
}

impl AlertTriageAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::ShadowRecorded => "shadow_recorded",
            Self::EmergencyFloorPreserved => "emergency_floor_preserved",
            Self::FalseAlarmSuppressed => "false_alarm_suppressed",
            Self::Escalated => "escalated",
            Self::Downgraded => "downgraded",
            Self::Annotated => "annotated",
        }
    }
}

pub fn build_alert_triage_request(
    rule_name: &str,
    configured_severity: MessageSeverity,
    source: &str,
    trigger_value: Option<&str>,
    alert_message: &str,
    timeout_ms: u64,
) -> DecisionRequest {
    let mut sev_criteria = IndexMap::new();
    sev_criteria.insert(
        "critical".to_string(),
        "Immediate safety hazard, gas leak, fire, power/UPS outage, core service crash, disk ENOSPC, severe over-temp/pressure/current, or emergency requiring urgent intervention.".to_string(),
    );
    sev_criteria.insert(
        "warning".to_string(),
        "Degrading resource, approaching threshold, elevated latency/swap/error rate, low battery, expiring cert, missed standby heartbeat, or abnormal drift needing planned maintenance soon.".to_string(),
    );
    sev_criteria.insert(
        "info".to_string(),
        "Routine completion/recovery/admin/audit notices (e.g., rule manually enabled/disabled, extension reloaded cleanly, scheduled backup finished — even if the rule name mentions HighTemp/Alarm), or obvious false alarms (planned maintenance window, scheduled defrost, fire drill, demo/test alert, ADC -999 sentinel glitch, u32 counter rollover, or transient blip).".to_string(),
    );

    let mut act_criteria = IndexMap::new();
    act_criteria.insert(
        "yes".to_string(),
        "Operator or automation must investigate, dispatch, replace, renew, fix, or intervene."
            .to_string(),
    );
    act_criteria.insert(
        "no".to_string(),
        "No urgent operator dispatch needed: routine completion/admin/recovery info, planned maintenance/defrost/drill, demo/test event, or self-recovered single-sample ADC sentinel glitch (-999) / u32 counter rollover.".to_string(),
    );

    let mut fa_criteria = IndexMap::new();
    fa_criteria.insert(
        "yes".to_string(),
        "Spurious/erroneous alert trigger caused by scheduled maintenance/reboot/defrost, fire drill, demo/sandbox/test alert, ADC sentinel glitch (-999), u32 counter rollover spike, calibration test, glare, clock step, or transient single-sample roam.".to_string(),
    );
    fa_criteria.insert(
        "no".to_string(),
        "Real operational incident, genuine warning degradation, OR legitimate routine completion/admin/audit info log (such as extension reloaded cleanly, rule enabled/disabled, scheduled backup completed — these are normal info notices, NOT false alarms).".to_string(),
    );

    let mut questions = IndexMap::new();
    questions.insert(
        "severity".to_string(),
        DecisionQuestion::Choice {
            instructions: "Classify the true operational severity of this IoT rule alert."
                .to_string(),
            criteria: sev_criteria,
            multiple: false,
        },
    );
    questions.insert(
        "actionable".to_string(),
        DecisionQuestion::Noul {
            instructions:
                "Does an operator need to take real corrective or maintenance action for this alert?"
                    .to_string(),
            criteria: Some(act_criteria),
        },
    );
    questions.insert(
        "false_alarm".to_string(),
        DecisionQuestion::Noul {
            instructions: "Is this alert a false alarm caused by planned maintenance, defrost, drill, demo/test traffic, or transient sensor/network glitch?".to_string(),
            criteria: Some(fa_criteria),
        },
    );

    DecisionRequest {
        model: None,
        state: serde_json::json!({
            "rule_name": clip_chars(rule_name, 120),
            "configured_severity": configured_severity.as_str(),
            "source": clip_chars(source, 120),
            "trigger_value": clip_chars(trigger_value.unwrap_or(""), 120),
            "alert_message": clip_chars(alert_message, 600),
        }),
        questions,
        images: Vec::new(),
        temperature: None,
        score_readout: None,
        abstain_below: None,
        set_size: None,
        timeout_ms: Some(timeout_ms),
        meta: DecisionRequestMeta::p2("alert_triage"),
    }
}

pub fn parse_alert_triage_response(
    resp: &DecisionResponse,
    latency_ms: u64,
) -> Result<AlertTriageVerdict, String> {
    let sev_ans = resp
        .answers
        .get("severity")
        .ok_or_else(|| "missing 'severity' answer".to_string())?;
    let (severity, severity_confidence) = match sev_ans {
        DecisionAnswer::Choice {
            choice,
            probabilities,
            confidence,
            ..
        } => {
            let p = probabilities
                .get(choice)
                .copied()
                .filter(|v| v.is_finite())
                .or_else(|| confidence.filter(|v| v.is_finite()))
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            (choice.trim().to_ascii_lowercase(), p)
        }
        other => return Err(format!("unexpected 'severity' answer variant: {other:?}")),
    };

    let actionable_prob = match resp
        .answers
        .get("actionable")
        .ok_or_else(|| "missing 'actionable' answer".to_string())?
    {
        DecisionAnswer::Noul { noul, .. } if noul.is_finite() => (*noul).clamp(0.0, 1.0),
        DecisionAnswer::Noul { .. } => {
            return Err("non-finite 'actionable' probability".to_string());
        }
        other => return Err(format!("unexpected 'actionable' answer variant: {other:?}")),
    };

    let false_alarm_prob = match resp
        .answers
        .get("false_alarm")
        .ok_or_else(|| "missing 'false_alarm' answer".to_string())?
    {
        DecisionAnswer::Noul { noul, .. } if noul.is_finite() => (*noul).clamp(0.0, 1.0),
        DecisionAnswer::Noul { .. } => {
            return Err("non-finite 'false_alarm' probability".to_string());
        }
        other => {
            return Err(format!(
                "unexpected 'false_alarm' answer variant: {other:?}"
            ));
        }
    };

    Ok(AlertTriageVerdict {
        severity,
        severity_confidence,
        actionable_prob,
        false_alarm_prob,
        latency_ms,
        model: neomind_core::decision::sanitize_decision_model_name(&resp.model, None),
    })
}

fn push_unique_tag(msg: &mut Message, tag: &str) {
    if !msg.tags.iter().any(|t| t == tag) {
        msg.tags.push(tag.to_string());
    }
}

fn attach_audit_metadata(
    msg: &mut Message,
    verdict: &AlertTriageVerdict,
    original_severity: MessageSeverity,
    action: AlertTriageAction,
    mode: AlertTriageMode,
) {
    let audit = serde_json::json!({
        "mode": match mode {
            AlertTriageMode::Off => "off",
            AlertTriageMode::Shadow => "shadow",
            AlertTriageMode::Active => "active",
            AlertTriageMode::Auto => "auto",
        },
        "action": action.as_str(),
        "model": verdict.model,
        "original_severity": original_severity.as_str(),
        "predicted_severity": verdict.severity,
        "severity_confidence": (verdict.severity_confidence * 1000.0).round() / 1000.0,
        "actionable_prob": (verdict.actionable_prob * 1000.0).round() / 1000.0,
        "false_alarm_prob": (verdict.false_alarm_prob * 1000.0).round() / 1000.0,
        "latency_ms": verdict.latency_ms,
    });
    match msg.metadata.as_mut() {
        Some(serde_json::Value::Object(map)) => {
            map.insert("systemone_triage".to_string(), audit);
        }
        _ => {
            msg.metadata = Some(serde_json::json!({ "systemone_triage": audit }));
        }
    }
}

/// Apply a System One alert triage verdict to a rule notification `Message`.
pub fn apply_alert_triage_to_message(
    msg: &mut Message,
    verdict: &AlertTriageVerdict,
    cfg: &AlertTriageConfig,
) -> AlertTriageAction {
    let orig_sev = msg.severity;
    if cfg.mode == AlertTriageMode::Off {
        return AlertTriageAction::Skipped;
    }
    if cfg.mode == AlertTriageMode::Shadow {
        attach_audit_metadata(
            msg,
            verdict,
            orig_sev,
            AlertTriageAction::ShadowRecorded,
            cfg.mode,
        );
        return AlertTriageAction::ShadowRecorded;
    }

    // Hard safety floor: never downgrade or suppress Critical/Emergency alerts.
    let action = if orig_sev == MessageSeverity::Emergency {
        AlertTriageAction::EmergencyFloorPreserved
    } else if orig_sev < MessageSeverity::Critical
        && verdict.false_alarm_prob >= cfg.false_alarm_threshold
        && verdict.severity == "info"
        && (verdict.actionable_prob < 0.45
            || (verdict.false_alarm_prob >= 0.90 && verdict.actionable_prob < 0.65))
        && (orig_sev != MessageSeverity::Info || verdict.false_alarm_prob >= 0.90)
    {
        msg.status = MessageStatus::FalsePositive;
        msg.severity = MessageSeverity::Info;
        push_unique_tag(msg, "sysone:false_alarm_suppressed");
        AlertTriageAction::FalseAlarmSuppressed
    } else if verdict.severity == "critical"
        && orig_sev < MessageSeverity::Critical
        && ((verdict.severity_confidence >= 0.65 && verdict.actionable_prob >= 0.60)
            || (verdict.severity_confidence >= 0.55 && verdict.actionable_prob >= 0.85))
    {
        msg.severity = MessageSeverity::Critical;
        push_unique_tag(msg, "sysone:escalated");
        AlertTriageAction::Escalated
    } else if verdict.severity == "info"
        && verdict.severity_confidence >= 0.75
        && verdict.actionable_prob < 0.35
        && orig_sev == MessageSeverity::Warning
    {
        msg.severity = MessageSeverity::Info;
        push_unique_tag(msg, "sysone:downgraded");
        AlertTriageAction::Downgraded
    } else {
        push_unique_tag(msg, "sysone:triaged");
        AlertTriageAction::Annotated
    };

    attach_audit_metadata(msg, verdict, orig_sev, action, cfg.mode);
    action
}

/// Evaluate and apply System One triage to an outgoing rule notification.
/// Always fails open (leaves `msg` unchanged) on disabled mode, unsupported
/// model, missing runtime, timeout, or transport error.
pub async fn triage_rule_notification_message(
    msg: &mut Message,
    rule_name: &str,
    trigger_value: Option<&str>,
    resolver: Option<&DecisionRuntimeResolver>,
    cfg: &AlertTriageConfig,
) -> AlertTriageAction {
    if cfg.mode == AlertTriageMode::Off {
        neomind_core::decision::record_decision_skip("alert_triage", "mode_off");
        return AlertTriageAction::Skipped;
    }
    let Some(resolver) = resolver else {
        neomind_core::decision::record_decision_skip("alert_triage", "no_resolver");
        return AlertTriageAction::Skipped;
    };
    let Some(rt) = resolver() else {
        neomind_core::decision::record_decision_skip("alert_triage", "no_runtime");
        return AlertTriageAction::Skipped;
    };
    if cfg.mode == AlertTriageMode::Auto && !is_d1_capable_runtime(rt.as_ref()) {
        neomind_core::decision::record_decision_skip("alert_triage", "unsupported_model");
        return AlertTriageAction::Skipped;
    }

    // 0ms life-safety short-circuit: Emergency alerts can never be downgraded or
    // suppressed, so never block them behind a P2 network/inference call.
    if msg.severity == MessageSeverity::Emergency {
        neomind_core::decision::record_decision_skip("alert_triage", "bypass_emergency");
        if cfg.mode.is_enforcing() {
            let bypass_verdict = AlertTriageVerdict {
                severity: "emergency".to_string(),
                severity_confidence: 1.0,
                actionable_prob: 1.0,
                false_alarm_prob: 0.0,
                latency_ms: 0,
                model: "bypass_emergency".to_string(),
            };
            attach_audit_metadata(
                msg,
                &bypass_verdict,
                MessageSeverity::Emergency,
                AlertTriageAction::EmergencyFloorPreserved,
                cfg.mode,
            );
        }
        return AlertTriageAction::EmergencyFloorPreserved;
    }

    let mut req = build_alert_triage_request(
        rule_name,
        msg.severity,
        &msg.source,
        trigger_value,
        &msg.message,
        cfg.timeout_ms,
    );
    let outreach_cfg = neomind_messages::im_outreach_sysone::ImOutreachConfig::from_env();
    let has_outreach_bypass = msg.metadata.as_ref().is_some_and(|m| {
        m.get("direct_reply")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || m.get("confirm_request")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || m.get("security_alert")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            || m.get("bypass_outreach_gate")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
    });
    let fuse_outreach = outreach_cfg.mode
        != neomind_messages::im_outreach_sysone::ImOutreachMode::Off
        && !has_outreach_bypass;
    let is_quiet_hours = msg
        .metadata
        .as_ref()
        .and_then(|m| m.get("is_quiet_hours").and_then(|v| v.as_bool()))
        .unwrap_or_else(|| outreach_cfg.quiet_hours.is_some_and(|w| w.is_active_now()));
    if fuse_outreach {
        for (k, q) in neomind_messages::im_outreach_sysone::im_outreach_questions() {
            req.questions.insert(k, q);
        }
        if let Some(obj) = req.state.as_object_mut() {
            obj.insert(
                "is_quiet_hours".to_string(),
                serde_json::Value::Bool(is_quiet_hours),
            );
            obj.insert(
                "recent_similar_pushed_count".to_string(),
                serde_json::json!(0),
            );
        }
    }

    let t0 = Instant::now();
    let res = tokio::time::timeout(Duration::from_millis(cfg.timeout_ms), rt.decide(req)).await;
    let latency_ms = t0.elapsed().as_millis() as u64;
    match res {
        Ok(Ok(resp)) => match parse_alert_triage_response(&resp, latency_ms) {
            Ok(verdict) => {
                let action = apply_alert_triage_to_message(msg, &verdict, cfg);
                // Skip fused outreach when Pillar A already suppressed the message as
                // FalsePositive (MessageManager won't push it to external channels).
                if fuse_outreach
                    && msg.status != MessageStatus::FalsePositive
                    && resp.answers.contains_key("outreach_action")
                {
                    neomind_core::decision::record_fused_request();
                    let out_v = neomind_messages::im_outreach_sysone::decode_outreach_answers(
                        &resp.answers,
                        msg.severity,
                        is_quiet_hours,
                        0,
                        &outreach_cfg,
                    );
                    neomind_core::decision::record_decision(
                        "im_outreach_gate",
                        &verdict.model,
                        out_v.action.as_str(),
                        outreach_cfg.mode.is_enforcing()
                            && out_v.action
                                != neomind_messages::im_outreach_sysone::OutreachAction::PushNow,
                        0,
                        Some(out_v.confidence),
                    );
                    // Always write FusedOutreachMetadata (including Shadow mode) so
                    // MessageManager reuses this verdict instead of double-calling / double-counting.
                    neomind_messages::im_outreach_sysone::FusedOutreachMetadata::from_verdict(
                        &out_v,
                    )
                    .write_to_metadata(&mut msg.metadata);
                }
                let applied = !matches!(
                    action,
                    AlertTriageAction::Skipped | AlertTriageAction::ShadowRecorded
                );
                neomind_core::decision::record_decision(
                    "alert_triage",
                    &verdict.model,
                    action.as_str(),
                    applied,
                    latency_ms,
                    Some(verdict.false_alarm_prob.max(verdict.severity_confidence)),
                );
                tracing::info!(
                    rule_name,
                    action = action.as_str(),
                    fused_outreach = fuse_outreach,
                    predicted_severity = %verdict.severity,
                    sev_conf = verdict.severity_confidence,
                    actionable = verdict.actionable_prob,
                    false_alarm = verdict.false_alarm_prob,
                    latency_ms,
                    model = %verdict.model,
                    "System One rule alert triage verdict"
                );
                action
            }
            Err(e) => {
                neomind_core::decision::record_decision_error(
                    "alert_triage",
                    "parse_error",
                    latency_ms,
                );
                tracing::warn!(rule_name, error = %e, latency_ms, "System One alert triage parse failed — failing open");
                AlertTriageAction::Skipped
            }
        },
        Ok(Err(e)) => {
            neomind_core::decision::record_decision_error_unless_bypass(
                "alert_triage",
                &e,
                "runtime_error",
                latency_ms,
            );
            tracing::warn!(rule_name, error = %e, latency_ms, "System One alert triage failed — failing open");
            AlertTriageAction::Skipped
        }
        Err(_) => {
            neomind_core::decision::record_decision_error("alert_triage", "timeout", latency_ms);
            tracing::warn!(
                rule_name,
                timeout_ms = cfg.timeout_ms,
                latency_ms,
                "System One alert triage timed out — failing open"
            );
            AlertTriageAction::Skipped
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use neomind_core::decision::{
        DecisionCapabilities, DecisionError, infer_decision_primitives_for_model,
    };

    struct MockDecision {
        model: String,
        primitives: Vec<String>,
        reply: Option<DecisionResponse>,
        delay_ms: u64,
    }

    #[async_trait]
    impl DecisionRuntime for MockDecision {
        async fn decide(&self, _req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
            if self.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(self.delay_ms)).await;
            }
            self.reply
                .clone()
                .ok_or_else(|| DecisionError::Unavailable("mock down".into()))
        }
        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities {
                decision_only: true,
                supports_vision: false,
                max_ctx: Some(4096),
                primitives: self.primitives.clone(),
            }
        }
        fn model_name(&self) -> &str {
            &self.model
        }
    }

    fn d1_resp(sev: &str, sev_p: f32, actionable: f32, false_alarm: f32) -> DecisionResponse {
        let mut probs = IndexMap::new();
        probs.insert(sev.to_string(), sev_p);
        let mut answers = IndexMap::new();
        answers.insert(
            "severity".to_string(),
            DecisionAnswer::Choice {
                choice: sev.to_string(),
                choices: None,
                probabilities: probs,
                confidence: Some(sev_p),
            },
        );
        answers.insert(
            "actionable".to_string(),
            DecisionAnswer::Noul { noul: actionable },
        );
        answers.insert(
            "false_alarm".to_string(),
            DecisionAnswer::Noul { noul: false_alarm },
        );
        DecisionResponse {
            id: Some("t1".into()),
            model: "d1-2b".into(),
            answers,
            usage: None,
            latency_ms: 10,
        }
    }

    #[test]
    fn suppresses_high_confidence_false_alarm_and_preserves_metadata() {
        let mut msg = Message::rule(
            MessageSeverity::Warning,
            "Rule: FreezerTemp".to_string(),
            "Scheduled defrost cycle raised temp-defrost to +6°C".to_string(),
            "device:temp-defrost".to_string(),
        );
        let verdict = parse_alert_triage_response(&d1_resp("info", 0.94, 0.08, 0.93), 12).unwrap();
        let action =
            apply_alert_triage_to_message(&mut msg, &verdict, &AlertTriageConfig::default());
        assert_eq!(action, AlertTriageAction::FalseAlarmSuppressed);
        assert_eq!(msg.status, MessageStatus::FalsePositive);
        assert_eq!(msg.severity, MessageSeverity::Info);
        assert!(
            msg.tags
                .iter()
                .any(|t| t == "sysone:false_alarm_suppressed")
        );
        assert!(
            msg.metadata
                .as_ref()
                .unwrap()
                .get("systemone_triage")
                .is_some()
        );
    }

    #[test]
    fn escalates_warning_to_critical_and_protects_emergency_floor() {
        let mut warn = Message::rule(
            MessageSeverity::Warning,
            "Rule: GasCheck".to_string(),
            "氨气浓度 120ppm，声光报警已触发".to_string(),
            "device:gas-01".to_string(),
        );
        let crit_v =
            parse_alert_triage_response(&d1_resp("critical", 0.92, 0.98, 0.02), 15).unwrap();
        assert_eq!(
            apply_alert_triage_to_message(&mut warn, &crit_v, &AlertTriageConfig::default()),
            AlertTriageAction::Escalated
        );
        assert_eq!(warn.severity, MessageSeverity::Critical);
        assert!(warn.tags.iter().any(|t| t == "sysone:escalated"));

        let mut emerg = Message::rule(
            MessageSeverity::Emergency,
            "Rule: EStop".to_string(),
            "Test drill message".to_string(),
            "device:estop-01".to_string(),
        );
        let fa_v = parse_alert_triage_response(&d1_resp("info", 0.99, 0.01, 0.99), 8).unwrap();
        assert_eq!(
            apply_alert_triage_to_message(&mut emerg, &fa_v, &AlertTriageConfig::default()),
            AlertTriageAction::EmergencyFloorPreserved
        );
        assert_eq!(emerg.severity, MessageSeverity::Emergency);
        assert_eq!(emerg.status, MessageStatus::Active);
    }

    #[test]
    fn critical_rule_severity_is_never_suppressed_as_false_alarm() {
        let mut crit = Message::rule(
            MessageSeverity::Critical,
            "Rule: TankOverpressure".to_string(),
            "High pressure safety threshold tripped".to_string(),
            "device:tank-01".to_string(),
        );
        let fa_v = parse_alert_triage_response(&d1_resp("info", 0.96, 0.04, 0.95), 9).unwrap();
        let action = apply_alert_triage_to_message(&mut crit, &fa_v, &AlertTriageConfig::default());
        assert_eq!(action, AlertTriageAction::Annotated);
        assert_eq!(crit.severity, MessageSeverity::Critical);
        assert_eq!(crit.status, MessageStatus::Active);
        assert!(crit.tags.iter().any(|t| t == "sysone:triaged"));
        assert!(
            !crit
                .tags
                .iter()
                .any(|t| t == "sysone:false_alarm_suppressed")
        );
    }

    #[test]
    fn shadow_mode_does_not_mutate_severity_or_status() {
        let mut msg = Message::rule(
            MessageSeverity::Warning,
            "Rule: Defrost".to_string(),
            "Scheduled defrost spike".to_string(),
            "device:temp-1".to_string(),
        );
        let cfg = AlertTriageConfig {
            mode: AlertTriageMode::Shadow,
            ..Default::default()
        };
        let fa_v = parse_alert_triage_response(&d1_resp("info", 0.95, 0.05, 0.95), 9).unwrap();
        assert_eq!(
            apply_alert_triage_to_message(&mut msg, &fa_v, &cfg),
            AlertTriageAction::ShadowRecorded
        );
        assert_eq!(msg.severity, MessageSeverity::Warning);
        assert_eq!(msg.status, MessageStatus::Active);
    }

    #[tokio::test]
    async fn timeout_fails_open_and_cjk_clipping_never_panics() {
        let cjk = "冷库告警温度异常超标请立即核查现场制冷机组与电源线路状态".repeat(40);
        let req =
            build_alert_triage_request(&cjk, MessageSeverity::Warning, &cjk, Some(&cjk), &cjk, 200);
        let msg_field = req
            .state
            .get("alert_message")
            .and_then(|v| v.as_str())
            .unwrap();
        assert!(msg_field.chars().count() <= 600);

        let rt: Arc<dyn DecisionRuntime> = Arc::new(MockDecision {
            model: "d1-2b".into(),
            primitives: infer_decision_primitives_for_model("d1-2b"),
            reply: Some(d1_resp("info", 0.99, 0.01, 0.99)),
            delay_ms: 400,
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let mut msg = Message::rule(
            MessageSeverity::Warning,
            "Rule: Slow".to_string(),
            "Timeout test".to_string(),
            "device:s1".to_string(),
        );
        let cfg = AlertTriageConfig {
            timeout_ms: 50,
            ..Default::default()
        };
        let act =
            triage_rule_notification_message(&mut msg, "Slow", None, Some(&resolver), &cfg).await;
        assert_eq!(act, AlertTriageAction::Skipped);
        assert_eq!(msg.status, MessageStatus::Active);
        assert_eq!(msg.severity, MessageSeverity::Warning);
    }

    #[tokio::test]
    async fn fusion2_triage_and_im_outreach_runs_in_single_call() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingFusedMock {
            calls: Arc<AtomicUsize>,
            saw_outreach_q: Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait]
        impl DecisionRuntime for CountingFusedMock {
            async fn decide(
                &self,
                req: DecisionRequest,
            ) -> Result<DecisionResponse, DecisionError> {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.saw_outreach_q.store(
                    req.questions.contains_key("outreach_action"),
                    Ordering::SeqCst,
                );
                let mut resp = d1_resp("warning", 0.90, 0.70, 0.05);
                let mut out_probs = IndexMap::new();
                out_probs.insert("batch_digest".to_string(), 0.88);
                resp.answers.insert(
                    "outreach_action".to_string(),
                    DecisionAnswer::Choice {
                        choice: "batch_digest".to_string(),
                        choices: Some(vec!["batch_digest".to_string()]),
                        probabilities: out_probs,
                        confidence: Some(0.88),
                    },
                );
                resp.answers.insert(
                    "break_quiet_hours".to_string(),
                    DecisionAnswer::Noul { noul: 0.15 },
                );
                resp.answers.insert(
                    "requires_human_ack".to_string(),
                    DecisionAnswer::Noul { noul: 0.30 },
                );
                Ok(resp)
            }

            fn capabilities(&self) -> DecisionCapabilities {
                DecisionCapabilities {
                    decision_only: true,
                    supports_vision: false,
                    max_ctx: Some(4096),
                    primitives: infer_decision_primitives_for_model("d1-2b"),
                }
            }

            fn model_name(&self) -> &str {
                "d1-2b"
            }
        }

        let before_fused = neomind_core::decision::global_gateway_stats(None).fused_requests_total;
        let calls = Arc::new(AtomicUsize::new(0));
        let saw_outreach_q = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let rt: Arc<dyn DecisionRuntime> = Arc::new(CountingFusedMock {
            calls: calls.clone(),
            saw_outreach_q: saw_outreach_q.clone(),
        });
        let resolver: DecisionRuntimeResolver = Arc::new(move || Some(rt.clone()));
        let mut msg = Message::rule(
            MessageSeverity::Warning,
            "Rule: BatteryTrend".to_string(),
            "Sensor battery dropped slowly from 28% to 24%".to_string(),
            "device:door-2".to_string(),
        );
        let act = triage_rule_notification_message(
            &mut msg,
            "BatteryTrend",
            Some("24%"),
            Some(&resolver),
            &AlertTriageConfig::default(),
        )
        .await;
        assert_eq!(act, AlertTriageAction::Annotated);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(saw_outreach_q.load(Ordering::SeqCst));
        let meta = msg.metadata.as_ref().expect("fused metadata expected");
        assert_eq!(
            meta.get("sysone_outreach_action").and_then(|v| v.as_str()),
            Some("batch_digest")
        );
        let after_fused = neomind_core::decision::global_gateway_stats(None).fused_requests_total;
        assert!(after_fused > before_fused);
    }
}

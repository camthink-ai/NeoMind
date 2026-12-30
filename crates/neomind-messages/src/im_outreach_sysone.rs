//! Pillar M (`im_outreach_gate`): Smart Proactive IM Outreach & Quiet-Hours Gate.
//!
//! Decides whether an outbound alert or AI Agent report should:
//! - `push_now`: deliver immediately to IM / external channels
//! - `batch_digest`: hold in the digest queue for consolidated summary delivery
//! - `in_app_only`: persist silently in-app without interrupting the operator
//! - `suppress_redundant`: drop duplicate storm noise that adds no new information
//!
//! Deterministic Stage-1 hard floors (never delegated to the model):
//! - `MessageSeverity::Emergency` ALWAYS pushes immediately
//! - `metadata["direct_reply"] == true` or `metadata["confirm_request"] == true` ALWAYS pushes immediately
//! - `Critical` alerts never downgrade to `in_app_only`, and only suppress if a similar message
//!   was already pushed externally with high confidence (`p_suppress >= 0.85`).
//! - Pre-computed fused verdicts from Pillar A (`metadata["sysone_outreach_action"]`) are honored
//!   with zero extra HTTP calls.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Local, Timelike, Utc};
use neomind_core::decision::{
    DecisionAnswer, DecisionPillarMode, DecisionQuestion, DecisionRequest, DecisionRequestMeta,
    DecisionRuntime, IndexMap, effective_pillar_threshold, effective_pillar_timeout_ms,
    record_decision, record_decision_error, record_decision_skip, truncate_chars,
};
use serde::{Deserialize, Serialize};

use crate::{Message, MessageSeverity};

pub const DEFAULT_IM_OUTREACH_THRESHOLD: f32 = 0.60;
pub const DEFAULT_IM_QUIET_BREAK_THRESHOLD: f32 = 0.70;
pub const DEFAULT_IM_OUTREACH_TIMEOUT_MS: u64 = 3_000;
const CRITICAL_SUPPRESS_THRESHOLD: f32 = 0.85;
const CRITICAL_QUIET_HOLD_CEILING: f32 = 0.25;
const MAX_RECENT_PUSHED: usize = 64;

/// Runtime mode for Pillar M.
pub type ImOutreachMode = DecisionPillarMode;

/// Typed metadata contract shared between Pillar A (`alert_triage`) and Pillar M (`im_outreach_gate`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FusedOutreachMetadata {
    pub action: OutreachAction,
    pub requires_human_ack: bool,
    pub break_quiet_hours_prob: f32,
}

impl FusedOutreachMetadata {
    const ACTION_KEY: &'static str = "sysone_outreach_action";
    const REQUIRES_ACK_KEY: &'static str = "sysone_requires_ack";
    const BREAK_QUIET_PROB_KEY: &'static str = "sysone_break_quiet_prob";

    pub fn from_verdict(verdict: &OutreachVerdict) -> Self {
        Self {
            action: verdict.action,
            requires_human_ack: verdict.requires_human_ack,
            break_quiet_hours_prob: verdict.break_quiet_hours_prob,
        }
    }

    pub fn write_to_metadata(self, metadata: &mut Option<serde_json::Value>) {
        match metadata.as_mut() {
            Some(serde_json::Value::Object(map)) => {
                map.insert(
                    Self::ACTION_KEY.to_string(),
                    serde_json::json!(self.action.as_str()),
                );
                map.insert(
                    Self::REQUIRES_ACK_KEY.to_string(),
                    serde_json::json!(self.requires_human_ack),
                );
                map.insert(
                    Self::BREAK_QUIET_PROB_KEY.to_string(),
                    serde_json::json!(self.break_quiet_hours_prob),
                );
            }
            _ => {
                *metadata = Some(serde_json::json!({
                    Self::ACTION_KEY: self.action.as_str(),
                    Self::REQUIRES_ACK_KEY: self.requires_human_ack,
                    Self::BREAK_QUIET_PROB_KEY: self.break_quiet_hours_prob,
                }));
            }
        }
    }

    pub fn from_metadata(metadata: Option<&serde_json::Value>) -> Option<Self> {
        let meta = metadata?;
        let action = meta
            .get(Self::ACTION_KEY)
            .and_then(|v| v.as_str())
            .and_then(OutreachAction::parse)?;
        let requires_human_ack = meta
            .get(Self::REQUIRES_ACK_KEY)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let break_quiet_hours_prob = meta
            .get(Self::BREAK_QUIET_PROB_KEY)
            .and_then(|v| v.as_f64())
            .unwrap_or(0.5) as f32;
        Some(Self {
            action,
            requires_human_ack,
            break_quiet_hours_prob,
        })
    }

    pub fn present_in(metadata: Option<&serde_json::Value>) -> bool {
        metadata.and_then(|m| m.get(Self::ACTION_KEY)).is_some()
    }
}

/// Optional quiet-hours window parsed from `HH:MM-HH:MM` (supports overnight wrap like `22:00-08:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuietHoursWindow {
    pub start_minute: u16,
    pub end_minute: u16,
}

impl QuietHoursWindow {
    pub fn parse(raw: &str) -> Option<Self> {
        let (a, b) = raw.trim().split_once('-')?;
        let parse_hhmm = |s: &str| -> Option<u16> {
            let (h, m) = s.trim().split_once(':')?;
            let hh: u16 = h.trim().parse().ok()?;
            let mm: u16 = m.trim().parse().ok()?;
            if hh < 24 && mm < 60 {
                Some(hh * 60 + mm)
            } else {
                None
            }
        };
        let start_minute = parse_hhmm(a)?;
        let end_minute = parse_hhmm(b)?;
        if start_minute == end_minute {
            return None;
        }
        Some(Self {
            start_minute,
            end_minute,
        })
    }

    pub fn contains_minute(self, minute_of_day: u16) -> bool {
        if self.start_minute < self.end_minute {
            minute_of_day >= self.start_minute && minute_of_day < self.end_minute
        } else {
            minute_of_day >= self.start_minute || minute_of_day < self.end_minute
        }
    }

    pub fn is_active_now(self) -> bool {
        let now = Local::now();
        let mod_min = (now.hour() * 60 + now.minute()) as u16;
        self.contains_minute(mod_min)
    }
}

/// Configuration for Pillar M (`im_outreach_gate`).
#[derive(Debug, Clone)]
pub struct ImOutreachConfig {
    pub mode: ImOutreachMode,
    pub threshold: f32,
    pub quiet_break_threshold: f32,
    pub timeout_ms: u64,
    pub quiet_hours: Option<QuietHoursWindow>,
}

impl Default for ImOutreachConfig {
    fn default() -> Self {
        Self {
            mode: ImOutreachMode::Auto,
            threshold: DEFAULT_IM_OUTREACH_THRESHOLD,
            quiet_break_threshold: DEFAULT_IM_QUIET_BREAK_THRESHOLD,
            timeout_ms: DEFAULT_IM_OUTREACH_TIMEOUT_MS,
            quiet_hours: None,
        }
    }
}

impl ImOutreachConfig {
    pub fn from_env() -> Self {
        Self::from_env_for_model(None)
    }

    pub fn from_env_for_model(model: Option<&str>) -> Self {
        let mode =
            DecisionPillarMode::from_env("im_outreach_gate", "NEOMIND_SYSTEMONE_IM_OUTREACH");
        let threshold = effective_pillar_threshold(
            "im_outreach_gate",
            model,
            "NEOMIND_SYSTEMONE_IM_OUTREACH_THRESHOLD",
            DEFAULT_IM_OUTREACH_THRESHOLD,
        )
        .clamp(0.35, 0.95);
        let quiet_break_threshold = std::env::var("NEOMIND_SYSTEMONE_IM_QUIET_BREAK_THRESHOLD")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.35, 0.98))
            .unwrap_or(DEFAULT_IM_QUIET_BREAK_THRESHOLD);
        let timeout_ms = effective_pillar_timeout_ms(
            "im_outreach_gate",
            "NEOMIND_SYSTEMONE_IM_OUTREACH_TIMEOUT_MS",
            DEFAULT_IM_OUTREACH_TIMEOUT_MS,
        )
        .clamp(200, 30_000);
        let quiet_hours = std::env::var("NEOMIND_IM_QUIET_HOURS")
            .ok()
            .and_then(|raw| QuietHoursWindow::parse(&raw));
        Self {
            mode,
            threshold,
            quiet_break_threshold,
            timeout_ms,
            quiet_hours,
        }
    }
}

/// Final routing action for an outbound IM / external channel message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutreachAction {
    PushNow,
    BatchDigest,
    InAppOnly,
    SuppressRedundant,
}

impl OutreachAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PushNow => "push_now",
            Self::BatchDigest => "batch_digest",
            Self::InAppOnly => "in_app_only",
            Self::SuppressRedundant => "suppress_redundant",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "push_now" => Some(Self::PushNow),
            "batch_digest" => Some(Self::BatchDigest),
            "in_app_only" => Some(Self::InAppOnly),
            "suppress_redundant" => Some(Self::SuppressRedundant),
            _ => None,
        }
    }
}

/// Verdict emitted by Pillar M.
#[derive(Debug, Clone, PartialEq)]
pub struct OutreachVerdict {
    pub action: OutreachAction,
    pub break_quiet_hours_prob: f32,
    pub requires_human_ack: bool,
    pub confidence: f32,
    pub reason: String,
    pub fused_reused: bool,
}

/// Summary of a recently pushed external notification (for redundancy awareness).
#[derive(Debug, Clone)]
pub struct RecentPushedEntry {
    pub timestamp: DateTime<Utc>,
    pub source: String,
    pub severity: String,
    pub title: String,
}

/// One deferred low-priority notification waiting for consolidated digest delivery.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DigestEntry {
    pub timestamp: DateTime<Utc>,
    pub severity: String,
    pub source: String,
    pub title: String,
    pub summary: String,
    /// Specific IM channel names that deferred this message (prevents cross-channel leakage on flush).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub target_channels: Vec<String>,
    /// Optional originating message ID so successful flushes mark `sysone:digest_flushed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
}

/// Bounded ring of recently delivered external messages.
#[derive(Default)]
pub struct RecentPushedRing {
    items: VecDeque<RecentPushedEntry>,
}

impl RecentPushedRing {
    pub fn record(&mut self, msg: &Message) {
        if self.items.len() >= MAX_RECENT_PUSHED {
            self.items.pop_front();
        }
        self.items.push_back(RecentPushedEntry {
            timestamp: Utc::now(),
            source: msg.source.clone(),
            severity: msg.severity.as_str().to_string(),
            title: truncate_chars(&msg.title, 80),
        });
    }

    pub fn recent_similar_count(&self, source: &str, title: &str, window_secs: i64) -> usize {
        self.recent_similar_count_for_severity(source, title, MessageSeverity::Info, window_secs)
    }

    pub fn recent_similar_count_for_severity(
        &self,
        source: &str,
        title: &str,
        min_severity: MessageSeverity,
        window_secs: i64,
    ) -> usize {
        let now = Utc::now();
        let title_low = truncate_chars(title, 80).trim().to_ascii_lowercase();
        let require_critical = matches!(
            min_severity,
            MessageSeverity::Critical | MessageSeverity::Emergency
        );
        self.items
            .iter()
            .filter(|e| {
                let elapsed = (now - e.timestamp).num_seconds();
                let sev_ok = if require_critical {
                    matches!(e.severity.as_str(), "critical" | "emergency")
                } else {
                    true
                };
                elapsed >= 0
                    && elapsed <= window_secs
                    && sev_ok
                    && e.source == source
                    && e.title.trim().to_ascii_lowercase() == title_low
            })
            .count()
    }
}

/// Shared question schema for Pillar M (reused by Tier-1 fused `alert_triage + im_outreach_gate`).
pub fn im_outreach_questions() -> IndexMap<String, DecisionQuestion> {
    let mut qs = IndexMap::new();
    let mut action_crit = IndexMap::new();
    action_crit.insert(
        "push_now".to_string(),
        "Urgent fault, worsening condition, ammonia/smoke/safety hazard, critical offline outage, approval needed, or verified recovery from a major incident that warrants immediate IM push.".to_string(),
    );
    action_crit.insert(
        "batch_digest".to_string(),
        "Minor drift, slow battery/consumable trend, non-urgent warning, or low-priority items better grouped into a periodic digest summary.".to_string(),
    );
    action_crit.insert(
        "in_app_only".to_string(),
        "Routine healthy patrol check, normal telemetry snapshot, transient self-recovered blip, or background sync log that should stay inside the dashboard without interrupting IM.".to_string(),
    );
    action_crit.insert(
        "suppress_redundant".to_string(),
        "Repeat/storm alert from the same source with recent_similar_pushed_count >= 1 carrying no new escalation or actionable change.".to_string(),
    );
    qs.insert(
        "outreach_action".to_string(),
        DecisionQuestion::Choice {
            instructions: "Decide how to notify the customer over IM for this operational message. Never suppress first-occurrence urgent safety issues or genuine recoveries.".to_string(),
            criteria: action_crit,
            multiple: false,
        },
    );
    let mut quiet_crit = IndexMap::new();
    quiet_crit.insert(
        "yes".to_string(),
        "Severe active hazard, safety/cold-chain spoilage risk, outage, or imminent failure that must wake an on-call operator even during quiet hours.".to_string(),
    );
    quiet_crit.insert(
        "no".to_string(),
        "Non-urgent warning, routine status, minor drift, or digest item that can safely wait until morning.".to_string(),
    );
    qs.insert(
        "break_quiet_hours".to_string(),
        DecisionQuestion::Noul {
            instructions: "If it is currently quiet hours (nighttime DND), is this event urgent enough to immediately wake the on-call operator?".to_string(),
            criteria: Some(quiet_crit),
        },
    );
    let mut ack_crit = IndexMap::new();
    ack_crit.insert(
        "yes".to_string(),
        "Requires human inspection, dispatch, confirmation, or remediation.".to_string(),
    );
    ack_crit.insert(
        "no".to_string(),
        "Informational update or already-resolved status requiring no human intervention."
            .to_string(),
    );
    qs.insert(
        "requires_human_ack".to_string(),
        DecisionQuestion::Noul {
            instructions: "Does this message require explicit human action or acknowledgment?"
                .to_string(),
            criteria: Some(ack_crit),
        },
    );
    qs
}

/// Apply deterministic safety floors and quiet-hours deferral rules to decoded probabilities.
pub fn decode_outreach_answers(
    answers: &IndexMap<String, DecisionAnswer>,
    severity: MessageSeverity,
    is_quiet_hours: bool,
    recent_similar_pushed_count: usize,
    cfg: &ImOutreachConfig,
) -> OutreachVerdict {
    let (raw_action, action_conf, p_suppress) = match answers.get("outreach_action") {
        Some(DecisionAnswer::Choice {
            choice,
            probabilities,
            confidence,
            ..
        }) => {
            let p_choice = probabilities
                .get(choice)
                .copied()
                .filter(|v| v.is_finite())
                .or_else(|| confidence.filter(|v| v.is_finite()))
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            let p_supp = probabilities
                .get("suppress_redundant")
                .copied()
                .filter(|v| v.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            (
                OutreachAction::parse(choice).unwrap_or(OutreachAction::PushNow),
                p_choice,
                p_supp,
            )
        }
        _ => (OutreachAction::PushNow, 0.0, 0.0),
    };
    let p_break_quiet = match answers.get("break_quiet_hours") {
        Some(DecisionAnswer::Noul { noul }) if noul.is_finite() => (*noul).clamp(0.0, 1.0),
        _ => 0.5,
    };
    let p_ack = match answers.get("requires_human_ack") {
        Some(DecisionAnswer::Noul { noul }) if noul.is_finite() => (*noul).clamp(0.0, 1.0),
        _ => 0.5,
    };

    // Low confidence defaults conservatively to PushNow (or BatchDigest if quiet & Info).
    let mut action = if !action_conf.is_finite() || action_conf < cfg.threshold {
        if is_quiet_hours && matches!(severity, MessageSeverity::Info) {
            OutreachAction::BatchDigest
        } else {
            OutreachAction::PushNow
        }
    } else {
        raw_action
    };
    let mut reason = format!("model:{raw_action:?}({action_conf:.2})");

    // Hard safety floor for Critical alerts.
    if severity == MessageSeverity::Critical {
        match action {
            OutreachAction::SuppressRedundant
                if recent_similar_pushed_count >= 1
                    && p_suppress >= CRITICAL_SUPPRESS_THRESHOLD =>
            {
                reason = format!("critical_redundant_suppressed({p_suppress:.2})");
            }
            OutreachAction::InAppOnly
            | OutreachAction::SuppressRedundant
            | OutreachAction::BatchDigest => {
                if is_quiet_hours && p_break_quiet < CRITICAL_QUIET_HOLD_CEILING {
                    action = OutreachAction::BatchDigest;
                    reason = format!("critical_quiet_low_urgency({p_break_quiet:.2})");
                } else {
                    action = OutreachAction::PushNow;
                    reason = "floor:critical_push_now".to_string();
                }
            }
            OutreachAction::PushNow => {}
        }
    } else if action == OutreachAction::SuppressRedundant && recent_similar_pushed_count == 0 {
        // Never drop a first-occurrence message as "redundant" when nothing similar was sent recently.
        action = if matches!(severity, MessageSeverity::Info) {
            OutreachAction::InAppOnly
        } else {
            OutreachAction::BatchDigest
        };
        reason = "floor:first_occurrence_no_suppress".to_string();
    }

    // Quiet-hours deferral for non-emergency / non-critical PushNow messages.
    if is_quiet_hours
        && severity != MessageSeverity::Critical
        && severity != MessageSeverity::Emergency
        && action == OutreachAction::PushNow
        && p_break_quiet < cfg.quiet_break_threshold
    {
        action = OutreachAction::BatchDigest;
        reason = format!("quiet_hours_deferred({p_break_quiet:.2})");
    }

    OutreachVerdict {
        action,
        break_quiet_hours_prob: p_break_quiet,
        requires_human_ack: p_ack >= 0.55,
        confidence: action_conf,
        reason,
        fused_reused: false,
    }
}

/// Evaluate Pillar M against a `Message` with Stage-1 bypasses and fused-verdict reuse.
pub async fn evaluate_im_outreach(
    msg: &Message,
    recent_similar_pushed_count: usize,
    runtime: Option<Arc<dyn DecisionRuntime>>,
    cfg: &ImOutreachConfig,
) -> OutreachVerdict {
    if cfg.mode == ImOutreachMode::Off {
        record_decision_skip("im_outreach_gate", "mode_off");
        return OutreachVerdict {
            action: OutreachAction::PushNow,
            break_quiet_hours_prob: 1.0,
            requires_human_ack: false,
            confidence: 1.0,
            reason: "mode_off".to_string(),
            fused_reused: false,
        };
    }

    // Stage-1 hard bypasses (0 ms, never delegate to model).
    if msg.severity == MessageSeverity::Emergency {
        record_decision_skip("im_outreach_gate", "bypass_emergency");
        return OutreachVerdict {
            action: OutreachAction::PushNow,
            break_quiet_hours_prob: 1.0,
            requires_human_ack: true,
            confidence: 1.0,
            reason: "bypass:emergency".to_string(),
            fused_reused: false,
        };
    }
    if let Some(meta) = msg.metadata.as_ref() {
        let is_direct = meta
            .get("direct_reply")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || meta
                .get("confirm_request")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        if is_direct {
            record_decision_skip("im_outreach_gate", "bypass_direct_or_confirm");
            return OutreachVerdict {
                action: OutreachAction::PushNow,
                break_quiet_hours_prob: 1.0,
                requires_human_ack: true,
                confidence: 1.0,
                reason: "bypass:direct_or_confirm".to_string(),
                fused_reused: false,
            };
        }
        let is_security_alert = meta
            .get("security_alert")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_security_alert {
            record_decision_skip("im_outreach_gate", "bypass_security_alert");
            return OutreachVerdict {
                action: OutreachAction::PushNow,
                break_quiet_hours_prob: 1.0,
                requires_human_ack: true,
                confidence: 1.0,
                reason: "bypass:security_alert".to_string(),
                fused_reused: false,
            };
        }
        let explicit_bypass = meta
            .get("bypass_outreach_gate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if explicit_bypass {
            record_decision_skip("im_outreach_gate", "bypass_explicit");
            return OutreachVerdict {
                action: OutreachAction::PushNow,
                break_quiet_hours_prob: 1.0,
                requires_human_ack: false,
                confidence: 1.0,
                reason: "bypass:explicit_outreach_opt_out".to_string(),
                fused_reused: false,
            };
        }
        // Tier-1 fused verdict populated by Pillar A (`alert_triage + im_outreach_gate`).
        // When `recent_similar_pushed_count > 0` and a runtime is available, re-evaluate
        // with the real ring count so storm redundancy suppression works on rule alerts too.
        if (recent_similar_pushed_count == 0 || runtime.is_none())
            && let Some(fused) = FusedOutreachMetadata::from_metadata(Some(meta))
        {
            let mut action = fused.action;
            let requires_ack = fused.requires_human_ack;
            let p_break = if fused.break_quiet_hours_prob.is_finite() {
                fused.break_quiet_hours_prob.clamp(0.0, 1.0)
            } else {
                0.5
            };
            let mut reason = "fused:pillar_a".to_string();
            let is_quiet_hours = meta
                .get("is_quiet_hours")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| cfg.quiet_hours.is_some_and(|w| w.is_active_now()));
            // Re-enforce Critical safety floor on fused verdicts (never InAppOnly or first-occurrence SuppressRedundant).
            if msg.severity == MessageSeverity::Critical {
                match action {
                    OutreachAction::InAppOnly
                    | OutreachAction::SuppressRedundant
                    | OutreachAction::BatchDigest => {
                        if is_quiet_hours && p_break < CRITICAL_QUIET_HOLD_CEILING {
                            action = OutreachAction::BatchDigest;
                            reason = format!("fused:critical_quiet_low_urgency({p_break:.2})");
                        } else {
                            action = OutreachAction::PushNow;
                            reason = "fused:floor_critical_push_now".to_string();
                        }
                    }
                    OutreachAction::PushNow => {}
                }
            } else if is_quiet_hours
                && action == OutreachAction::PushNow
                && p_break < cfg.quiet_break_threshold
            {
                action = OutreachAction::BatchDigest;
                reason = "fused:quiet_hours_deferred".to_string();
            }
            record_decision(
                "im_outreach_gate",
                "fused:pillar_a",
                action.as_str(),
                cfg.mode.is_enforcing() && action != OutreachAction::PushNow,
                0,
                Some(p_break),
            );
            if !cfg.mode.is_enforcing() {
                return OutreachVerdict {
                    action: OutreachAction::PushNow,
                    break_quiet_hours_prob: p_break,
                    requires_human_ack: requires_ack,
                    confidence: 1.0,
                    reason: format!("shadow:{reason}"),
                    fused_reused: true,
                };
            }
            return OutreachVerdict {
                action,
                break_quiet_hours_prob: p_break,
                requires_human_ack: requires_ack,
                confidence: 1.0,
                reason,
                fused_reused: true,
            };
        }
    }

    let Some(rt) = runtime else {
        record_decision_skip("im_outreach_gate", "no_runtime");
        return OutreachVerdict {
            action: OutreachAction::PushNow,
            break_quiet_hours_prob: 1.0,
            requires_human_ack: false,
            confidence: 0.0,
            reason: "no_runtime".to_string(),
            fused_reused: false,
        };
    };
    if cfg.mode == ImOutreachMode::Auto
        && !neomind_core::decision::is_d1_capable_runtime(rt.as_ref())
    {
        record_decision_skip("im_outreach_gate", "unsupported_model");
        return OutreachVerdict {
            action: OutreachAction::PushNow,
            break_quiet_hours_prob: 1.0,
            requires_human_ack: false,
            confidence: 0.0,
            reason: "unsupported_model".to_string(),
            fused_reused: false,
        };
    }

    let is_quiet_hours = msg
        .metadata
        .as_ref()
        .and_then(|m| m.get("is_quiet_hours").and_then(|v| v.as_bool()))
        .unwrap_or_else(|| cfg.quiet_hours.is_some_and(|w| w.is_active_now()));

    let state = serde_json::json!({
        "title": truncate_chars(&msg.title, 180),
        "body": truncate_chars(&msg.message, 600),
        "source": msg.source,
        "source_type": msg.source_type,
        "severity": msg.severity.as_str(),
        "is_quiet_hours": is_quiet_hours,
        "recent_similar_pushed_count": recent_similar_pushed_count,
    });
    let model = rt.model_name().to_string();
    let req = DecisionRequest {
        model: Some(model.clone()),
        state,
        questions: im_outreach_questions(),
        images: Vec::new(),
        temperature: None,
        score_readout: None,
        abstain_below: None,
        set_size: None,
        timeout_ms: Some(cfg.timeout_ms),
        meta: DecisionRequestMeta::p2("im_outreach_gate"),
    };
    let t0 = Instant::now();
    match tokio::time::timeout(
        std::time::Duration::from_millis(cfg.timeout_ms),
        rt.decide(req),
    )
    .await
    {
        Ok(Ok(resp)) => {
            let latency_ms = t0.elapsed().as_millis() as u64;
            if !matches!(
                resp.answers.get("outreach_action"),
                Some(DecisionAnswer::Choice { .. })
            ) {
                record_decision_error("im_outreach_gate", "parse_error", latency_ms);
                return OutreachVerdict {
                    action: OutreachAction::PushNow,
                    break_quiet_hours_prob: 1.0,
                    requires_human_ack: false,
                    confidence: 0.0,
                    reason: "parse_error".to_string(),
                    fused_reused: false,
                };
            }
            let verdict = decode_outreach_answers(
                &resp.answers,
                msg.severity,
                is_quiet_hours,
                recent_similar_pushed_count,
                cfg,
            );
            let applied = cfg.mode.is_enforcing() && verdict.action != OutreachAction::PushNow;
            record_decision(
                "im_outreach_gate",
                &model,
                verdict.action.as_str(),
                applied,
                latency_ms,
                Some(verdict.confidence),
            );
            if !cfg.mode.is_enforcing() {
                return OutreachVerdict {
                    action: OutreachAction::PushNow,
                    reason: format!("shadow:{}", verdict.reason),
                    ..verdict
                };
            }
            verdict
        }
        Ok(Err(e)) => {
            let latency_ms = t0.elapsed().as_millis() as u64;
            tracing::debug!(error = %e, "im_outreach_gate System One call failed (fail-open)");
            neomind_core::decision::record_decision_error_unless_bypass(
                "im_outreach_gate",
                &e,
                "runtime_error",
                latency_ms,
            );
            OutreachVerdict {
                action: OutreachAction::PushNow,
                break_quiet_hours_prob: 1.0,
                requires_human_ack: false,
                confidence: 0.0,
                reason: "fail_open:error".to_string(),
                fused_reused: false,
            }
        }
        Err(_) => {
            let latency_ms = t0.elapsed().as_millis() as u64;
            record_decision_error("im_outreach_gate", "timeout", latency_ms);
            OutreachVerdict {
                action: OutreachAction::PushNow,
                break_quiet_hours_prob: 1.0,
                requires_human_ack: false,
                confidence: 0.0,
                reason: "fail_open:timeout".to_string(),
                fused_reused: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neomind_core::decision::{DecisionCapabilities, DecisionError, DecisionResponse};

    struct StaticRuntime {
        action: &'static str,
        p_action: f32,
        p_break: f32,
        p_ack: f32,
    }

    #[async_trait::async_trait]
    impl DecisionRuntime for StaticRuntime {
        async fn decide(&self, _req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
            let mut probs = IndexMap::new();
            probs.insert(self.action.to_string(), self.p_action);
            let mut answers = IndexMap::new();
            answers.insert(
                "outreach_action".to_string(),
                DecisionAnswer::Choice {
                    choice: self.action.to_string(),
                    choices: None,
                    probabilities: probs,
                    confidence: Some(self.p_action),
                },
            );
            answers.insert(
                "break_quiet_hours".to_string(),
                DecisionAnswer::Noul { noul: self.p_break },
            );
            answers.insert(
                "requires_human_ack".to_string(),
                DecisionAnswer::Noul { noul: self.p_ack },
            );
            Ok(DecisionResponse {
                id: None,
                model: "d1-2b".to_string(),
                answers,
                usage: None,
                latency_ms: 12,
            })
        }

        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities::default()
        }

        fn model_name(&self) -> &str {
            "d1-2b"
        }
    }

    #[tokio::test]
    async fn emergency_and_direct_reply_bypass_model_completely() {
        let rt: Arc<dyn DecisionRuntime> = Arc::new(StaticRuntime {
            action: "in_app_only",
            p_action: 0.99,
            p_break: 0.01,
            p_ack: 0.01,
        });
        let em = Message::rule(
            MessageSeverity::Emergency,
            "Ammonia critical".into(),
            "Evacuate bay 2".into(),
            "sensor-nh3".into(),
        );
        let v = evaluate_im_outreach(&em, 5, Some(rt.clone()), &ImOutreachConfig::default()).await;
        assert_eq!(v.action, OutreachAction::PushNow);
        assert_eq!(v.reason, "bypass:emergency");

        let mut dr = Message::rule(
            MessageSeverity::Info,
            "Digest".into(),
            "Summary".into(),
            "system".into(),
        );
        dr.metadata = Some(serde_json::json!({ "direct_reply": true }));
        let v2 = evaluate_im_outreach(&dr, 5, Some(rt), &ImOutreachConfig::default()).await;
        assert_eq!(v2.action, OutreachAction::PushNow);
        assert_eq!(v2.reason, "bypass:direct_or_confirm");
    }

    #[tokio::test]
    async fn quiet_hours_defers_non_urgent_warning_to_digest() {
        let rt: Arc<dyn DecisionRuntime> = Arc::new(StaticRuntime {
            action: "push_now",
            p_action: 0.85,
            p_break: 0.20,
            p_ack: 0.40,
        });
        let mut msg = Message::rule(
            MessageSeverity::Warning,
            "Minor temp drift".into(),
            "Storage room B is +0.6C above setpoint".into(),
            "sensor-b".into(),
        );
        msg.metadata = Some(serde_json::json!({ "is_quiet_hours": true }));
        let v = evaluate_im_outreach(&msg, 0, Some(rt), &ImOutreachConfig::default()).await;
        assert_eq!(v.action, OutreachAction::BatchDigest);
    }

    #[test]
    fn critical_never_downgrades_to_in_app_and_first_occurrence_never_suppresses() {
        let mut probs = IndexMap::new();
        probs.insert("in_app_only".to_string(), 0.99);
        let mut ans = IndexMap::new();
        ans.insert(
            "outreach_action".to_string(),
            DecisionAnswer::Choice {
                choice: "in_app_only".into(),
                choices: None,
                probabilities: probs,
                confidence: Some(0.99),
            },
        );
        ans.insert(
            "break_quiet_hours".to_string(),
            DecisionAnswer::Noul { noul: 0.92 },
        );
        let v = decode_outreach_answers(
            &ans,
            MessageSeverity::Critical,
            true,
            0,
            &ImOutreachConfig::default(),
        );
        assert_eq!(v.action, OutreachAction::PushNow);

        let mut sp = IndexMap::new();
        sp.insert("suppress_redundant".to_string(), 0.95);
        let mut ans2 = IndexMap::new();
        ans2.insert(
            "outreach_action".to_string(),
            DecisionAnswer::Choice {
                choice: "suppress_redundant".into(),
                choices: None,
                probabilities: sp,
                confidence: Some(0.95),
            },
        );
        let v2 = decode_outreach_answers(
            &ans2,
            MessageSeverity::Warning,
            false,
            0,
            &ImOutreachConfig::default(),
        );
        assert_eq!(v2.action, OutreachAction::BatchDigest);
    }

    #[test]
    fn quiet_hours_window_handles_overnight_wrap() {
        let w = QuietHoursWindow::parse("22:00-08:00").unwrap();
        assert!(w.contains_minute(23 * 60 + 30));
        assert!(w.contains_minute(3 * 60));
        assert!(!w.contains_minute(12 * 60));
    }

    #[test]
    fn fused_outreach_metadata_roundtrip_preserves_existing_keys() {
        let mut metadata = Some(serde_json::json!({ "is_quiet_hours": true, "custom": 7 }));
        assert!(!FusedOutreachMetadata::present_in(metadata.as_ref()));

        let v = OutreachVerdict {
            action: OutreachAction::BatchDigest,
            break_quiet_hours_prob: 0.22,
            requires_human_ack: true,
            confidence: 0.91,
            reason: "test".to_string(),
            fused_reused: false,
        };
        FusedOutreachMetadata::from_verdict(&v).write_to_metadata(&mut metadata);
        assert!(FusedOutreachMetadata::present_in(metadata.as_ref()));
        assert_eq!(
            metadata
                .as_ref()
                .unwrap()
                .get("custom")
                .and_then(|x| x.as_i64()),
            Some(7)
        );
        let decoded = FusedOutreachMetadata::from_metadata(metadata.as_ref()).unwrap();
        assert_eq!(decoded.action, OutreachAction::BatchDigest);
        assert!(decoded.requires_human_ack);
        assert!((decoded.break_quiet_hours_prob - 0.22).abs() < 1e-5);
    }
}

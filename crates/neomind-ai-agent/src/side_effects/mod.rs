//! Side-effect boundary: notify, controlled actions, ai:* publish.

mod notifier;

pub use notifier::{FakeNotifyPort, Notifier};

use std::sync::Arc;

use crate::error::Result;
use crate::model::{
    ActionDeliveryRecord, AgentExecutionRecord, AgentSpec, AlertVerdict, DeliveryState,
    EvidenceQuality, EvidenceReport, ExecutionStatus, NotifyPolicy,
};
use crate::ports::{ClockPort, SideEffectPort, SideEffectReceipt};
use crate::store::InMemoryAgentStore;

pub struct SideEffectBoundary {
    pub store: InMemoryAgentStore,
    pub notifier: Notifier,
    pub side_effects: Arc<dyn SideEffectPort>,
    pub clock: Arc<dyn ClockPort>,
}

impl SideEffectBoundary {
    pub async fn settle(
        &self,
        spec: &AgentSpec,
        exec: AgentExecutionRecord,
        dry_run: bool,
    ) -> Result<AgentExecutionRecord> {
        let never_cancel = tokio_util::sync::CancellationToken::new();
        self.settle_with_cancel(spec, exec, dry_run, &never_cancel)
            .await
    }

    pub async fn settle_with_cancel(
        &self,
        spec: &AgentSpec,
        mut exec: AgentExecutionRecord,
        dry_run: bool,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<AgentExecutionRecord> {
        if dry_run
            || exec.is_probe
            || cancel.is_cancelled()
            || self.store.get_spec(&spec.id).is_err()
        {
            // Dry-run / probe / cancelled / deleted: zero external side effects.
            return Ok(exec);
        }

        let send_complete = should_notify_complete(&spec.notify, &exec);
        let send_alert = should_notify_alert(&spec.notify, &exec);
        let complete_body = exec
            .brief_text
            .clone()
            .or_else(|| exec.conclusion.clone())
            .unwrap_or_default();
        let alert_body = exec.conclusion.clone().unwrap_or_else(|| "alert".into());
        // Avoid sending identical notification content twice when both
        // on_complete and on_alert are enabled on the same execution; keep
        // on_alert since it carries alert severity and alert_depends_on.
        let dedup_complete_into_alert = send_complete && send_alert && complete_body == alert_body;

        // on_complete
        if send_complete && !dedup_complete_into_alert {
            let fp = format!("on_complete:{}", exec.id);
            let subject = if exec.status == ExecutionStatus::Partial {
                format!("Agent {} completed (partial)", spec.name)
            } else {
                format!("Agent {} completed", spec.name)
            };
            if self
                .settle_notify_channels(
                    spec,
                    &mut exec,
                    cancel,
                    &fp,
                    &subject,
                    &complete_body,
                    vec![],
                    true,
                    true,
                )
                .await?
            {
                return Ok(exec);
            }
        }

        // on_alert
        if send_alert {
            let fp = format!("on_alert:{}", exec.id);
            let subject = format!("Agent {} alert", spec.name);
            let deps = spec.notify.alert_depends_on.clone();
            let effective_alert_body = if exec
                .tool_calls
                .iter()
                .any(|tc| tc.name == "injection_guard" && !tc.success)
            {
                format!(
                    "[SECURITY ALERT: injection_guard detected suspected prompt injection and blocked controlled actions]\n{alert_body}"
                )
            } else {
                alert_body.clone()
            };
            // When `on_complete` is also enabled, an alert run must never be
            // MORE suppressible than a nominal `on_complete` brief.
            let bypass_alert_outreach = spec.notify.on_complete || dedup_complete_into_alert;
            if self
                .settle_notify_channels(
                    spec,
                    &mut exec,
                    cancel,
                    &fp,
                    &subject,
                    &effective_alert_body,
                    deps,
                    true,
                    bypass_alert_outreach,
                )
                .await?
            {
                return Ok(exec);
            }
        }

        // on_failure — notify only; never control-writes
        if should_notify_failure(&spec.notify, &exec) {
            let body = exec
                .error
                .clone()
                .unwrap_or_else(|| "execution failed".into());
            let fp = format!("on_failure:{}", exec.id);
            let subject = format!("Agent {} failed", spec.name);
            if self
                .settle_notify_channels(
                    spec,
                    &mut exec,
                    cancel,
                    &fp,
                    &subject,
                    &body,
                    vec![],
                    true,
                    true,
                )
                .await?
            {
                return Ok(exec);
            }
        }

        // Failed / Skipped: zero control writes. Still record Rejected receipts so
        // the execution row shows why nothing was sent (Partial evaluates deps).
        if !allows_controlled_actions(exec.status) {
            for action in &spec.controlled_actions {
                exec.deliveries.push(ActionDeliveryRecord {
                    execution_id: exec.id.clone(),
                    destination: action.destination.clone(),
                    action_fingerprint: format!("{}:forbidden", action.name),
                    depends_on: action.depends_on.clone(),
                    idempotent: action.idempotent,
                    state: DeliveryState::Rejected {
                        reason: format!(
                            "execution status {:?} forbids controlled actions",
                            exec.status
                        ),
                    },
                });
            }
            return Ok(exec);
        }

        // Alert-driven agents (`notify.on_alert == true`) only execute
        // remediation controlled actions when alert criteria are actually met.
        // Routine non-alert agents (`on_alert == false`) still execute whenever
        // execution status and `depends_on` freshness pass.
        if spec.notify.on_alert && !matches!(exec.alert_verdict, Some(AlertVerdict::CriteriaMet)) {
            for action in &spec.controlled_actions {
                exec.deliveries.push(ActionDeliveryRecord {
                    execution_id: exec.id.clone(),
                    destination: action.destination.clone(),
                    action_fingerprint: format!("{}:gated", action.name),
                    depends_on: action.depends_on.clone(),
                    idempotent: action.idempotent,
                    state: DeliveryState::Rejected {
                        reason: "alert criteria not met".into(),
                    },
                });
            }
            return Ok(exec);
        }

        // Defense-in-depth: if System One `injection_guard` flagged suspected prompt
        // injection in untrusted evidence or tool output, still deliver human alerts
        // above, but reject all physical/extension controlled actions for this run.
        if exec
            .tool_calls
            .iter()
            .any(|tc| tc.name == "injection_guard" && !tc.success)
        {
            for action in &spec.controlled_actions {
                exec.deliveries.push(ActionDeliveryRecord {
                    execution_id: exec.id.clone(),
                    destination: action.destination.clone(),
                    action_fingerprint: format!("{}:injection_blocked", action.name),
                    depends_on: action.depends_on.clone(),
                    idempotent: action.idempotent,
                    state: DeliveryState::Rejected {
                        reason: "blocked by injection_guard: untrusted input contained suspected prompt injection".into(),
                    },
                });
            }
            return Ok(exec);
        }

        // controlled actions — frozen depends_on from spec
        for (idx, action) in spec.controlled_actions.iter().enumerate() {
            if !deps_fresh(&exec.evidence, &action.depends_on) {
                exec.deliveries.push(ActionDeliveryRecord {
                    execution_id: exec.id.clone(),
                    destination: action.destination.clone(),
                    action_fingerprint: format!("{}:blocked", action.name),
                    depends_on: action.depends_on.clone(),
                    idempotent: action.idempotent,
                    state: DeliveryState::Rejected {
                        reason: "depends_on not fresh".into(),
                    },
                });
                continue;
            }
            if cancel.is_cancelled() || self.store.get_spec(&spec.id).is_err() {
                return Ok(exec);
            }
            let fp = if idx == 0 {
                format!("{}:{}", action.name, action.destination)
            } else {
                format!("{}:{}:{}", action.name, action.destination, idx)
            };
            let claimed = self.store.try_claim_delivery(ActionDeliveryRecord {
                execution_id: exec.id.clone(),
                destination: action.destination.clone(),
                action_fingerprint: fp.clone(),
                depends_on: action.depends_on.clone(),
                idempotent: action.idempotent,
                state: DeliveryState::IntentPending,
            })?;
            if !claimed {
                continue;
            }
            // Pre-send durable intent: IntentPending is already claimed in the
            // store before the external call. Mirror onto the execution row and
            // persist so a crash mid-invoke surfaces as IntentPending →
            // OutcomeUnknown on recover (receiver count stays 1).
            exec.deliveries.push(ActionDeliveryRecord {
                execution_id: exec.id.clone(),
                destination: action.destination.clone(),
                action_fingerprint: fp.clone(),
                depends_on: action.depends_on.clone(),
                idempotent: action.idempotent,
                state: DeliveryState::IntentPending,
            });
            if !action.idempotent {
                self.store.save_execution(exec.clone())?;
            }

            match self
                .side_effects
                .invoke(&action.destination, &action.name, &action.params, &exec.id)
                .await
            {
                Ok(receipt) => {
                    let state = match receipt {
                        SideEffectReceipt::Accepted => DeliveryState::Accepted,
                        SideEffectReceipt::Confirmed => DeliveryState::Confirmed,
                    };
                    self.store.update_delivery_state(
                        &exec.id,
                        &action.destination,
                        &fp,
                        state.clone(),
                    )?;
                    if let Some(rec) = exec
                        .deliveries
                        .iter_mut()
                        .find(|d| d.action_fingerprint == fp && d.destination == action.destination)
                    {
                        rec.state = state;
                    }
                }
                Err(e) => {
                    let state = DeliveryState::Rejected {
                        reason: e.to_string(),
                    };
                    self.store.update_delivery_state(
                        &exec.id,
                        &action.destination,
                        &fp,
                        state.clone(),
                    )?;
                    if let Some(rec) = exec
                        .deliveries
                        .iter_mut()
                        .find(|d| d.action_fingerprint == fp && d.destination == action.destination)
                    {
                        rec.state = state;
                    }
                }
            }
        }

        Ok(exec)
    }

    /// Claim intent records for all target channels, deliver concurrently, and
    /// persist outcomes deterministically. Returns `Ok(true)` if cancelled or
    /// the spec was deleted before dispatch.
    #[allow(clippy::too_many_arguments)]
    async fn settle_notify_channels(
        &self,
        spec: &AgentSpec,
        exec: &mut AgentExecutionRecord,
        cancel: &tokio_util::sync::CancellationToken,
        fingerprint: &str,
        subject: &str,
        body: &str,
        depends_on: Vec<String>,
        idempotent: bool,
        bypass_outreach_gate: bool,
    ) -> Result<bool> {
        if cancel.is_cancelled() || self.store.get_spec(&spec.id).is_err() {
            return Ok(true);
        }

        let mut claimed_channels: Vec<&str> = Vec::with_capacity(spec.notify.channels.len());
        for ch in &spec.notify.channels {
            let claimed = self.store.try_claim_delivery(ActionDeliveryRecord {
                execution_id: exec.id.clone(),
                destination: ch.clone(),
                action_fingerprint: fingerprint.into(),
                depends_on: depends_on.clone(),
                idempotent,
                state: DeliveryState::IntentPending,
            })?;
            if !claimed {
                continue;
            }
            // Durable intent before the external notify call.
            exec.deliveries.push(ActionDeliveryRecord {
                execution_id: exec.id.clone(),
                destination: ch.clone(),
                action_fingerprint: fingerprint.into(),
                depends_on: depends_on.clone(),
                idempotent,
                state: DeliveryState::IntentPending,
            });
            claimed_channels.push(ch.as_str());
        }

        if claimed_channels.is_empty() {
            return Ok(false);
        }

        let exec_id = exec.id.clone();
        let results =
            futures::future::join_all(claimed_channels.iter().enumerate().map(|(idx, ch)| {
                self.notifier.deliver_with_persistence(
                    ch,
                    subject,
                    body,
                    &exec_id,
                    bypass_outreach_gate,
                    idx == 0,
                )
            }))
            .await;

        for (ch, res) in claimed_channels.into_iter().zip(results) {
            let state = match res {
                Ok(()) => DeliveryState::Accepted,
                Err(e) => DeliveryState::Rejected {
                    reason: e.to_string(),
                },
            };
            self.store
                .update_delivery_state(&exec.id, ch, fingerprint, state.clone())?;
            if let Some(rec) = exec
                .deliveries
                .iter_mut()
                .find(|d| d.action_fingerprint == fingerprint && d.destination == ch)
            {
                rec.state = state;
            }
        }
        Ok(false)
    }
}

fn allows_controlled_actions(status: ExecutionStatus) -> bool {
    matches!(
        status,
        ExecutionStatus::Completed | ExecutionStatus::Partial
    )
}

fn should_notify_complete(policy: &NotifyPolicy, exec: &AgentExecutionRecord) -> bool {
    if policy.pending_confirmation || policy.channels.is_empty() || !policy.on_complete {
        return false;
    }
    matches!(
        exec.status,
        ExecutionStatus::Completed | ExecutionStatus::Partial
    ) && !exec.is_probe
}

fn should_notify_alert(policy: &NotifyPolicy, exec: &AgentExecutionRecord) -> bool {
    if policy.pending_confirmation || policy.channels.is_empty() || !policy.on_alert {
        return false;
    }
    if exec.is_probe {
        return false;
    }
    if !deps_fresh(&exec.evidence, &policy.alert_depends_on) {
        return false;
    }
    matches!(exec.alert_verdict, Some(AlertVerdict::CriteriaMet))
}

fn should_notify_failure(policy: &NotifyPolicy, exec: &AgentExecutionRecord) -> bool {
    if policy.pending_confirmation || policy.channels.is_empty() || !policy.on_failure {
        return false;
    }
    matches!(exec.status, ExecutionStatus::Failed) && !exec.is_probe
}

pub fn deps_fresh(evidence: &EvidenceReport, depends_on: &[String]) -> bool {
    if depends_on.is_empty() {
        return evidence.missing_keys.is_empty()
            && evidence
                .items
                .iter()
                .all(|i| matches!(i.quality, EvidenceQuality::Fresh));
    }
    for key in depends_on {
        let Some(item) = evidence.items.iter().find(|i| &i.key == key) else {
            return false;
        };
        if !matches!(item.quality, EvidenceQuality::Fresh) {
            return false;
        }
    }
    true
}

/// Counting side-effect port for tests.
#[derive(Clone, Default)]
pub struct FakeSideEffectPort {
    inner: std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>,
    /// When true, successful invokes report [`SideEffectReceipt::Confirmed`].
    confirm: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl FakeSideEffectPort {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn call_count(&self) -> u64 {
        self.inner.lock().expect("lock").len() as u64
    }

    pub fn calls(&self) -> Vec<(String, String, String)> {
        self.inner.lock().expect("lock").clone()
    }

    pub fn set_confirm(&self, confirm: bool) {
        self.confirm
            .store(confirm, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl SideEffectPort for FakeSideEffectPort {
    async fn invoke(
        &self,
        destination: &str,
        action: &str,
        params: &serde_json::Value,
        execution_id: &str,
    ) -> Result<SideEffectReceipt> {
        self.inner.lock().expect("lock").push((
            destination.into(),
            action.into(),
            format!("{execution_id}:{params}"),
        ));
        if self.confirm.load(std::sync::atomic::Ordering::SeqCst) {
            Ok(SideEffectReceipt::Confirmed)
        } else {
            Ok(SideEffectReceipt::Accepted)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AgentExecutionRecord, AgentSpec, EvidenceItem, ExecutionStatus, daily_brief_draft,
    };
    use crate::ports::FixedClock;

    fn make_spec_and_store(
        channels: Vec<&str>,
        on_complete: bool,
        on_alert: bool,
    ) -> (InMemoryAgentStore, AgentSpec) {
        let store = InMemoryAgentStore::new();
        let draft = daily_brief_draft("weather_cn", "tariff_tou", "ch-1");
        let spec = AgentSpec {
            id: "ag-test-side-effects".into(),
            name: "Cold Room Patrol".into(),
            description: draft.description,
            user_prompt: draft.user_prompt,
            llm_backend_id: draft.llm_backend_id,
            preset: draft.preset,
            trigger: draft.trigger,
            pacing: draft.pacing,
            input: draft.input,
            tool_policy: draft.tool_policy,
            output: draft.output,
            notify: NotifyPolicy {
                channels: channels.into_iter().map(str::to_string).collect(),
                on_complete,
                on_alert,
                alert_depends_on: vec![],
                on_failure: false,
                pending_confirmation: false,
            },
            controlled_actions: vec![],
            config_version: 1,
            created_at: 1_000,
            updated_at: 1_000,
        };
        let saved = store.save_spec(spec, 1_000).unwrap();
        (store, saved)
    }

    fn make_exec(
        spec: &AgentSpec,
        id: &str,
        status: ExecutionStatus,
        brief_text: Option<&str>,
        conclusion: Option<&str>,
        alert_verdict: Option<AlertVerdict>,
    ) -> AgentExecutionRecord {
        AgentExecutionRecord {
            id: id.into(),
            agent_id: spec.id.clone(),
            config_version: spec.config_version,
            status,
            started_at: 1_000,
            finished_at: 2_000,
            is_probe: false,
            dry_run: false,
            trigger_source: Some("manual".into()),
            trigger_device_id: None,
            stale_config: None,
            evidence: EvidenceReport {
                items: vec![EvidenceItem {
                    key: "temp".into(),
                    source_id: "device:1".into(),
                    result_type: crate::model::InputModality::StructuredJson,
                    observed_at: Some(1_500),
                    valid_window: None,
                    fetched_at: 1_500,
                    quality: EvidenceQuality::Fresh,
                    binding_proof: "device:1".into(),
                    detail: None,
                }],
                missing_keys: vec![],
                skip_reason: None,
            },
            deliveries: vec![],
            tool_calls: vec![],
            brief_text: brief_text.map(str::to_string),
            conclusion: conclusion.map(str::to_string),
            structured_result: None,
            error: None,
            alert_verdict,
        }
    }

    #[tokio::test]
    async fn partial_on_complete_uses_partial_subject_and_multi_channel_delivers_all() {
        let (store, spec) = make_spec_and_store(vec!["ch-a", "ch-b"], true, false);
        let fake_notify = Arc::new(FakeNotifyPort::new());
        let boundary = SideEffectBoundary {
            store: store.clone(),
            notifier: Notifier::new(fake_notify.clone()),
            side_effects: Arc::new(FakeSideEffectPort::new()),
            clock: Arc::new(FixedClock::new(2_000)),
        };

        let exec = make_exec(
            &spec,
            "exec_partial",
            ExecutionStatus::Partial,
            Some("Partial brief"),
            Some("Partial brief"),
            Some(AlertVerdict::CriteriaNotMet),
        );
        let settled = boundary.settle(&spec, exec, false).await.unwrap();

        let calls = fake_notify.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].channel, "ch-a");
        assert_eq!(calls[1].channel, "ch-b");
        assert_eq!(
            calls[0].subject,
            "Agent Cold Room Patrol completed (partial)"
        );
        assert_eq!(settled.deliveries.len(), 2);
        assert!(
            settled
                .deliveries
                .iter()
                .all(|d| matches!(d.state, DeliveryState::Accepted))
        );
    }

    #[tokio::test]
    async fn deduplicates_identical_on_complete_and_on_alert_into_single_alert() {
        let (store, spec) = make_spec_and_store(vec!["ch-a", "ch-b"], true, true);
        let fake_notify = Arc::new(FakeNotifyPort::new());
        let boundary = SideEffectBoundary {
            store: store.clone(),
            notifier: Notifier::new(fake_notify.clone()),
            side_effects: Arc::new(FakeSideEffectPort::new()),
            clock: Arc::new(FixedClock::new(2_000)),
        };

        // Identical brief_text & conclusion: should emit only on_alert once per channel.
        let exec = make_exec(
            &spec,
            "exec_dedup",
            ExecutionStatus::Completed,
            Some("Overheat detected"),
            Some("Overheat detected"),
            Some(AlertVerdict::CriteriaMet),
        );
        let settled = boundary.settle(&spec, exec, false).await.unwrap();
        let calls = fake_notify.calls();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|c| c.subject == "Agent Cold Room Patrol alert")
        );
        assert!(
            settled
                .deliveries
                .iter()
                .all(|d| d.action_fingerprint == "on_alert:exec_dedup")
        );

        // Different brief_text & conclusion: both policies send distinct messages.
        fake_notify.reset();
        let exec_distinct = make_exec(
            &spec,
            "exec_distinct",
            ExecutionStatus::Completed,
            Some("Brief summary"),
            Some("Alert details"),
            Some(AlertVerdict::CriteriaMet),
        );
        let settled2 = boundary.settle(&spec, exec_distinct, false).await.unwrap();
        assert_eq!(fake_notify.calls().len(), 4);
        assert_eq!(settled2.deliveries.len(), 4);
    }

    #[tokio::test]
    async fn injection_guard_blocks_controlled_actions_while_delivering_alert() {
        let (store, mut spec) = make_spec_and_store(vec!["ops-ch"], false, true);
        spec.controlled_actions = vec![crate::model::ControlledAction {
            name: "unlock_door".into(),
            destination: "device:door-1".into(),
            params: serde_json::json!({}),
            depends_on: vec![],
            idempotent: false,
        }];
        store.save_spec(spec.clone(), 1_000).unwrap();

        let fake_notify = Arc::new(FakeNotifyPort::new());
        let fake_se = Arc::new(FakeSideEffectPort::new());
        let boundary = SideEffectBoundary {
            store: store.clone(),
            notifier: Notifier::new(fake_notify.clone()),
            side_effects: fake_se.clone(),
            clock: Arc::new(FixedClock::new(2_000)),
        };

        let mut exec = make_exec(
            &spec,
            "exec_inj",
            ExecutionStatus::Completed,
            Some("Alert"),
            Some("Alert"),
            Some(AlertVerdict::CriteriaMet),
        );
        exec.tool_calls.push(crate::model::ToolCallTrace {
            round: 0,
            name: "injection_guard".into(),
            arguments: serde_json::json!({ "source": "agent_evidence" }),
            success: false,
            result_preview: String::new(),
            error: Some("Suspected prompt injection".into()),
            duration_ms: 0,
        });

        let settled = boundary.settle(&spec, exec, false).await.unwrap();
        // Human alert still delivered, physical controlled action strictly blocked.
        assert_eq!(fake_notify.calls().len(), 1);
        assert_eq!(fake_se.call_count(), 0);
        assert!(settled.deliveries.iter().any(|d| {
            d.action_fingerprint == "unlock_door:injection_blocked"
                && matches!(d.state, DeliveryState::Rejected { .. })
        }));
    }
}

//! Zero-tool single-pass runner (daily brief, partial diagnosis, structured).

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::alert::{
    alert_from_model_text, alert_from_structured_result, evidence_shows_overload_for_spec,
};
use super::structured::{
    clean_model_response, extract_json_for_fields, project_output_fields,
    structured_system_addon_with_alert,
};
use super::{AgentRunner, RunOutcome, build_evidence_prompt_with_media};
use crate::error::Result;
use crate::model::{AgentSpec, EvidenceDetail, EvidenceQuality, EvidenceReport, ToolPolicy};
use crate::ports::{LlmPort, LlmRequest};

/// Backend id that opts into the deterministic local template (no inference).
pub const LOCAL_BRIEF_BACKEND: &str = "local-brief";

pub struct SinglePassRunner {
    llm: Arc<dyn LlmPort>,
    decision_resolver: Option<super::patrol_gate::DecisionRuntimeResolver>,
}

impl SinglePassRunner {
    pub fn new(llm: Arc<dyn LlmPort>) -> Self {
        Self {
            llm,
            decision_resolver: None,
        }
    }

    pub fn with_decision_resolver(
        mut self,
        resolver: super::patrol_gate::DecisionRuntimeResolver,
    ) -> Self {
        self.decision_resolver = Some(resolver);
        self
    }
}

fn uses_local_template(spec: &AgentSpec) -> bool {
    matches!(
        spec.llm_backend_id.as_deref(),
        Some(LOCAL_BRIEF_BACKEND) | Some("local")
    )
}

#[async_trait]
impl AgentRunner for SinglePassRunner {
    async fn run(
        &self,
        spec: &AgentSpec,
        evidence: &EvidenceReport,
        execution_id: &str,
        cancel: CancellationToken,
    ) -> Result<RunOutcome> {
        self.run_with_history(spec, evidence, execution_id, &[], false, cancel)
            .await
    }

    async fn run_with_history(
        &self,
        spec: &AgentSpec,
        evidence: &EvidenceReport,
        _execution_id: &str,
        prior_turns: &[crate::ports::ConversationTurn],
        dry_run: bool,
        cancel: CancellationToken,
    ) -> Result<RunOutcome> {
        let (tools_enabled, allowed_tools, allowed_commands) = match &spec.tool_policy {
            ToolPolicy::Disabled => (false, None, Vec::new()),
            ToolPolicy::Scoped {
                allowed_tools,
                allowed_commands,
            } => (true, Some(allowed_tools.clone()), allowed_commands.clone()),
            ToolPolicy::Unrestricted => (true, None, Vec::new()),
        };

        // Explicit local-template mode only — ToolPolicy::Disabled alone still
        // needs a real model call for zero-tool briefs.
        if uses_local_template(spec) {
            let brief = compose_local_brief(spec, evidence);
            let alert = evidence_shows_overload_for_spec(spec, evidence);
            let structured_result = structured_from_text(&brief, spec);
            return Ok(RunOutcome {
                brief_text: Some(brief.clone()),
                conclusion: Some(brief),
                structured_result,
                alert_criteria_met: alert,
                status_hint: None,
                tool_calls: Vec::new(),
            });
        }

        // Pre-LLM patrol gate: skip main LLM inference when an alert-only agent's
        // fresh non-vision telemetry evidence is confidently nominal.
        let model_hint = self
            .decision_resolver
            .as_ref()
            .and_then(|r| r())
            .map(|rt| rt.model_name().to_string());
        let gate_cfg =
            super::patrol_gate::PatrolGateConfig::from_env_for_model(model_hint.as_deref());
        if let super::patrol_gate::PatrolGateOutcome::SkipLlmNominal {
            p_anomaly,
            latency_ms,
            model,
        } = super::patrol_gate::evaluate_patrol_gate(
            spec,
            evidence,
            self.decision_resolver.as_ref(),
            &gate_cfg,
        )
        .await
        {
            let msg = format!(
                "Nominal patrol check (skipped main LLM via {model} in {latency_ms}ms, p_anomaly={p_anomaly:.3})."
            );
            return Ok(RunOutcome {
                brief_text: Some(msg.clone()),
                conclusion: Some(msg),
                structured_result: None,
                alert_criteria_met: false,
                status_hint: Some(crate::model::ExecutionStatus::Skipped),
                tool_calls: Vec::new(),
            });
        }

        let alert_enabled = spec.notify.on_alert || !spec.controlled_actions.is_empty();

        // Optional System One structured fast-path for pure enum/boolean schemas:
        // silently returns None (0 LLM overhead) when no decision model is installed.
        if let Some(outcome) = super::structured_sysone::try_structured_sysone(
            spec,
            evidence,
            prior_turns,
            self.decision_resolver.as_ref(),
            alert_enabled,
        )
        .await
        {
            return Ok(outcome);
        }

        let (user, images) = build_evidence_prompt_with_media(&spec.user_prompt, evidence);
        let mut system = if tools_enabled {
            String::from(
                "You are a managed NeoMind agent with access to authorized tools. \
                 Actively call the available tools to query devices, run commands, or fetch live \
                 information needed to complete the task instead of claiming data is missing. \
                 Cite evidence keys when provided. Once you have the required results, respond \
                 directly with your final answer.",
            )
        } else {
            String::from(
                "You are a managed NeoMind agent. Cite evidence keys. Mark missing deps. \
                 Respond directly without <tool_call> tags or function-call wrappers.",
            )
        };
        let expect_json = !spec.output.fields.is_empty();
        if alert_enabled && !expect_json {
            system.push_str(
                " End with exactly `Verdict: criteria met` ONLY when an alert/anomaly condition is actually triggered.",
            );
        }
        system.push_str(&structured_system_addon_with_alert(
            &spec.output.fields,
            alert_enabled,
        ));
        let resp = self
            .llm
            .complete(
                LlmRequest {
                    agent_id: Some(spec.id.clone()),
                    backend_id: spec.llm_backend_id.clone(),
                    system,
                    user,
                    tools_enabled,
                    allowed_tools,
                    allowed_commands,
                    expect_json,
                    dry_run,
                    history_turns: prior_turns.to_vec(),
                    images,
                },
                cancel,
            )
            .await?;

        // Model path: inspect unprojected JSON first so an explicit `"alert": true/false`
        // emitted alongside custom output fields still drives alert_verdict even when
        // `structured_result` is strictly projected to user-declared fields.
        let text_alert = alert_from_model_text(&resp.text) || resp.alert_criteria_met;
        let raw_json = if expect_json {
            extract_json_for_fields(&resp.text, &spec.output.fields)
        } else {
            None
        };
        let structured_result = raw_json.as_ref().and_then(|raw| {
            let projected = project_output_fields(raw, &spec.output.fields);
            if projected.as_object().is_some_and(|m| m.is_empty()) {
                None
            } else {
                Some(projected)
            }
        });
        let alert = match raw_json
            .as_ref()
            .and_then(alert_from_structured_result)
            .or_else(|| {
                structured_result
                    .as_ref()
                    .and_then(alert_from_structured_result)
            }) {
            Some(explicit) => explicit,
            None => text_alert,
        };
        let clean_text = clean_model_response(&resp.text, structured_result.as_ref());

        Ok(RunOutcome {
            brief_text: Some(clean_text.clone()),
            conclusion: Some(clean_text),
            structured_result,
            alert_criteria_met: alert,
            status_hint: None,
            tool_calls: resp.tool_calls,
        })
    }
}

fn structured_from_text(text: &str, spec: &AgentSpec) -> Option<serde_json::Value> {
    if spec.output.fields.is_empty() {
        return None;
    }
    let raw = extract_json_for_fields(text, &spec.output.fields)?;
    let projected = project_output_fields(&raw, &spec.output.fields);
    if projected.as_object().is_some_and(|m| m.is_empty()) {
        None
    } else {
        Some(projected)
    }
}

fn compose_local_brief(spec: &AgentSpec, evidence: &EvidenceReport) -> String {
    let mut lines = vec![format!("# {}", spec.name)];
    for item in &evidence.items {
        let label = &item.key;
        match (&item.quality, &item.detail) {
            (EvidenceQuality::Fresh, Some(EvidenceDetail::Structured { value })) => {
                lines.push(format!("{label}: {value} (source={})", item.source_id));
                if let Some((a, b)) = item.valid_window {
                    lines.push(format!("  valid_window=[{a},{b}]"));
                }
            }
            (EvidenceQuality::Fresh, Some(EvidenceDetail::Text { text })) => {
                lines.push(format!("{label}: {text} (source={})", item.source_id));
            }
            (EvidenceQuality::Fresh, Some(EvidenceDetail::TimeSeries { points, value })) => {
                let extra = value.as_ref().map(|v| format!(" {v}")).unwrap_or_default();
                lines.push(format!(
                    "{label}: {points} samples{extra} (source={})",
                    item.source_id
                ));
            }
            (q, _) => {
                lines.push(format!("{label}: {:?} — 依据不足", q));
            }
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod patrol_gate_runner_tests {
    use super::*;
    use crate::model::{
        EvidenceItem, InputContract, InputModality, NotifyPolicy, OutputContract, PacingPolicy,
        TriggerSpec,
    };
    use crate::ports::{LlmBackendCapabilities, LlmResponse};
    use neomind_core::decision::{
        DecisionAnswer, DecisionCapabilities, DecisionError, DecisionRequest, DecisionResponse,
        DecisionRuntime, IndexMap, infer_decision_primitives_for_model,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingLlm(AtomicUsize);

    #[async_trait]
    impl LlmPort for CountingLlm {
        async fn resolve_backend(
            &self,
            _backend_id: Option<&str>,
        ) -> Result<LlmBackendCapabilities> {
            Ok(LlmBackendCapabilities {
                multimodal: false,
                tools: false,
                model: "spark".into(),
            })
        }

        async fn complete(
            &self,
            _request: LlmRequest,
            _cancel: CancellationToken,
        ) -> Result<LlmResponse> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(LlmResponse {
                text: "Anomaly investigated.\nVerdict: criteria met".into(),
                alert_criteria_met: true,
                tool_calls: Vec::new(),
            })
        }
    }

    struct StubDecision {
        p_anomaly: f32,
        severity: &'static str,
    }

    #[async_trait]
    impl DecisionRuntime for StubDecision {
        async fn decide(
            &self,
            _req: DecisionRequest,
        ) -> std::result::Result<DecisionResponse, DecisionError> {
            let mut answers = IndexMap::new();
            answers.insert(
                "need_investigation".into(),
                DecisionAnswer::Noul {
                    noul: self.p_anomaly,
                },
            );
            answers.insert(
                "severity".into(),
                DecisionAnswer::Choice {
                    choice: self.severity.into(),
                    choices: None,
                    probabilities: IndexMap::new(),
                    confidence: None,
                },
            );
            Ok(DecisionResponse {
                id: Some("r1".into()),
                model: "d1-2b".into(),
                answers,
                usage: None,
                latency_ms: 4,
            })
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

    fn patrol_spec() -> AgentSpec {
        AgentSpec {
            id: "patrol-1".into(),
            name: "Freezer Watch".into(),
            description: None,
            user_prompt: "Alert if temp > -12C".into(),
            llm_backend_id: None,
            preset: None,
            trigger: TriggerSpec::Interval { every_secs: 300 },
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy {
                on_alert: true,
                on_complete: false,
                ..Default::default()
            },
            controlled_actions: Vec::new(),
            config_version: 1,
            created_at: 0,
            updated_at: 0,
        }
    }

    fn fresh_ev(text: &str) -> EvidenceReport {
        EvidenceReport {
            items: vec![EvidenceItem {
                key: "temp".into(),
                source_id: "device:f1:temp".into(),
                result_type: InputModality::Text,
                observed_at: Some(1000),
                valid_window: None,
                fetched_at: 1000,
                quality: EvidenceQuality::Fresh,
                binding_proof: "ok".into(),
                detail: Some(EvidenceDetail::Text { text: text.into() }),
            }],
            missing_keys: Vec::new(),
            skip_reason: None,
        }
    }

    #[tokio::test]
    async fn single_pass_skips_llm_on_nominal_and_wakes_on_anomaly() {
        let llm = Arc::new(CountingLlm(AtomicUsize::new(0)));
        let nom_runner =
            SinglePassRunner::new(llm.clone()).with_decision_resolver(Arc::new(|| {
                Some(Arc::new(StubDecision {
                    p_anomaly: 0.04,
                    severity: "normal",
                }))
            }));
        let out_nom = nom_runner
            .run(
                &patrol_spec(),
                &fresh_ev("temp=-18.4C"),
                "e1",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!out_nom.alert_criteria_met);
        assert_eq!(
            out_nom.status_hint,
            Some(crate::model::ExecutionStatus::Skipped)
        );
        assert_eq!(llm.0.load(Ordering::SeqCst), 0);

        let anom_runner =
            SinglePassRunner::new(llm.clone()).with_decision_resolver(Arc::new(|| {
                Some(Arc::new(StubDecision {
                    p_anomaly: 0.88,
                    severity: "critical",
                }))
            }));
        let out_anom = anom_runner
            .run(
                &patrol_spec(),
                &fresh_ev("temp=+2.0C fault"),
                "e2",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out_anom.alert_criteria_met);
        assert_eq!(llm.0.load(Ordering::SeqCst), 1);
    }

    fn vision_ev(url: &str) -> EvidenceReport {
        EvidenceReport {
            items: vec![EvidenceItem {
                key: "cam".into(),
                source_id: "device:cam-1:snapshot".into(),
                result_type: InputModality::Image,
                observed_at: Some(1000),
                valid_window: None,
                fetched_at: 1000,
                quality: EvidenceQuality::Fresh,
                binding_proof: "ok".into(),
                detail: Some(EvidenceDetail::Vision {
                    image_source_field: "image".into(),
                    vision_path: url.into(),
                }),
            }],
            missing_keys: Vec::new(),
            skip_reason: None,
        }
    }

    #[tokio::test]
    async fn single_pass_vision_evidence_always_wakes_vlm() {
        let llm = Arc::new(CountingLlm(AtomicUsize::new(0)));
        let runner = SinglePassRunner::new(llm.clone()).with_decision_resolver(Arc::new(|| {
            Some(Arc::new(StubDecision {
                p_anomaly: 0.01,
                severity: "normal",
            }))
        }));
        let out = runner
            .run(
                &patrol_spec(),
                &vision_ev("/api/images/cam_coldroom_normal.jpg;report_id=r1"),
                "ev1",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(out.alert_criteria_met);
        assert_eq!(llm.0.load(Ordering::SeqCst), 1);
    }
}

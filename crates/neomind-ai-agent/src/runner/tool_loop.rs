//! Slim multi-round tool loop skeleton (~uses neomind-core compaction).

use std::sync::Arc;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::hooks::{ToolCallHook, default_hooks};
use super::{AgentRunner, RunOutcome, build_evidence_prompt_with_media};
use crate::error::{AgentError, Result};
use crate::model::{AgentSpec, EvidenceReport, ToolPolicy};
use crate::ports::{LlmPort, LlmRequest, ToolExecContext, ToolInvocation, ToolRegistryPort};

const MAX_ROUNDS: usize = 8;

pub struct ToolLoopRunner {
    llm: Arc<dyn LlmPort>,
    tools: Arc<dyn ToolRegistryPort>,
    hooks: Vec<Box<dyn ToolCallHook>>,
}

impl ToolLoopRunner {
    pub fn new(llm: Arc<dyn LlmPort>, tools: Arc<dyn ToolRegistryPort>) -> Self {
        Self {
            llm,
            tools,
            hooks: default_hooks(),
        }
    }
}

#[async_trait]
impl AgentRunner for ToolLoopRunner {
    async fn run(
        &self,
        spec: &AgentSpec,
        evidence: &EvidenceReport,
        execution_id: &str,
        cancel: CancellationToken,
    ) -> Result<RunOutcome> {
        if matches!(spec.tool_policy, ToolPolicy::Disabled) {
            return Err(AgentError::ToolRejected(
                "ToolLoopRunner requires non-disabled ToolPolicy".into(),
            ));
        }

        let (mut transcript, images) =
            build_evidence_prompt_with_media(&spec.user_prompt, evidence);
        let mut alert = false;
        let mut last_text = String::new();

        for round in 0..MAX_ROUNDS {
            if cancel.is_cancelled() {
                return Err(AgentError::Cancelled);
            }
            // Compact if transcript grows large (reuse core helper when available).
            if transcript.len() > 48_000 {
                transcript = neomind_core::llm::compaction::truncate_text(&transcript, 32_000);
            }
            let (allowed_tools, allowed_commands) = match &spec.tool_policy {
                ToolPolicy::Scoped {
                    allowed_tools,
                    allowed_commands,
                } => (Some(allowed_tools.clone()), allowed_commands.clone()),
                ToolPolicy::Unrestricted => (None, Vec::new()),
                ToolPolicy::Disabled => (None, Vec::new()),
            };
            let resp = self
                .llm
                .complete(
                    LlmRequest {
                        agent_id: Some(spec.id.clone()),
                        backend_id: spec.llm_backend_id.clone(),
                        system: format!("Managed agent round {round}. Prefer finishing."),
                        user: transcript.clone(),
                        tools_enabled: true,
                        allowed_tools,
                        allowed_commands,
                        expect_json: !spec.output.fields.is_empty(),
                        dry_run: false,
                        history_turns: Vec::new(),
                        images: images.clone(),
                    },
                    cancel.clone(),
                )
                .await?;
            last_text = resp.text.clone();
            alert |= resp.alert_criteria_met;

            // Parse a single optional tool call from text: TOOL:name:{json}
            if let Some((name, args)) = parse_tool_directive(&resp.text) {
                let call = ToolInvocation {
                    name: name.clone(),
                    arguments: args,
                    extension_id: None,
                    operation: None,
                };
                let cap = self.tools.inspect_capability(&call);
                for hook in &self.hooks {
                    hook.before_dispatch(&call, &cap, false, &spec.tool_policy)
                        .map_err(AgentError::ToolRejected)?;
                }
                let out = self
                    .tools
                    .execute(
                        call,
                        &ToolExecContext {
                            dry_run: false,
                            execution_id: execution_id.into(),
                        },
                    )
                    .await?;
                transcript.push_str(&format!("\n\n## Tool `{name}` result\n{}", out.value));
                continue;
            }
            break;
        }

        let structured_result = if spec.output.fields.is_empty() {
            None
        } else {
            super::extract_json_object(&last_text)
                .map(|raw| super::project_output_fields(&raw, &spec.output.fields))
        };

        let clean_text =
            crate::runner::structured::clean_model_response(&last_text, structured_result.as_ref());
        Ok(RunOutcome {
            brief_text: Some(clean_text.clone()),
            conclusion: Some(clean_text),
            structured_result,
            alert_criteria_met: alert,
            status_hint: None,
            tool_calls: Vec::new(),
        })
    }
}

fn parse_tool_directive(text: &str) -> Option<(String, serde_json::Value)> {
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("TOOL:") else {
            continue;
        };
        let (name, json) = rest.split_once(':')?;
        let args = serde_json::from_str(json).unwrap_or(serde_json::json!({}));
        return Some((name.to_string(), args));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AgentSpec, InputContract, NotifyPolicy, OutputContract, OutputField, PacingPolicy,
        ToolPolicy, TriggerSpec,
    };
    use crate::ports::{DisabledTools, LlmBackendCapabilities, LlmRequest, LlmResponse};

    struct FixedLlm(&'static str);

    #[async_trait]
    impl LlmPort for FixedLlm {
        async fn resolve_backend(
            &self,
            _backend_id: Option<&str>,
        ) -> Result<LlmBackendCapabilities> {
            Ok(LlmBackendCapabilities {
                multimodal: false,
                tools: true,
                model: "test-model".into(),
            })
        }

        async fn complete(
            &self,
            _req: LlmRequest,
            _cancel: CancellationToken,
        ) -> Result<LlmResponse> {
            Ok(LlmResponse {
                text: self.0.to_string(),
                tool_calls: Vec::new(),
                alert_criteria_met: false,
            })
        }
    }

    #[tokio::test]
    async fn tool_loop_cleans_protocol_wrappers_fenced_json_and_verdict() {
        let llm = Arc::new(FixedLlm(
            "Inspection complete: sensor-1 is nominal.\n```json\n{\"status\":\"ok\"}\n```\nVerdict: criteria met",
        ));
        let runner = ToolLoopRunner::new(llm, Arc::new(DisabledTools));
        let spec = AgentSpec {
            id: "ag-1".into(),
            name: "Patrol".into(),
            description: None,
            user_prompt: "Inspect sensors.".into(),
            llm_backend_id: None,
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract {
                requirements: vec![],
            },
            tool_policy: ToolPolicy::Unrestricted,
            output: OutputContract {
                fields: vec![OutputField {
                    name: "status".into(),
                    depends_on: vec![],
                    description: None,
                    write_targets: vec![],
                }],
                publish: false,
            },
            notify: NotifyPolicy::default(),
            controlled_actions: vec![],
            config_version: 1,
            created_at: 1_000,
            updated_at: 1_000,
        };

        let outcome = runner
            .run(
                &spec,
                &EvidenceReport::default(),
                "exec-1",
                CancellationToken::new(),
            )
            .await
            .expect("tool loop run");
        let brief = outcome.brief_text.as_deref().unwrap_or("");
        assert_eq!(outcome.conclusion.as_deref(), Some(brief));
        assert!(brief.contains("Inspection complete: sensor-1 is nominal."));
        assert!(!brief.contains("```"));
        assert!(!brief.contains("Verdict: criteria met"));
        assert_eq!(
            outcome
                .structured_result
                .as_ref()
                .and_then(|v| v["status"].as_str()),
            Some("ok")
        );
    }
}

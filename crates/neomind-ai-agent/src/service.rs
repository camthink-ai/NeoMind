//! AgentApplicationService: CRUD, EffectivePlan, dry-run, formal invoke.

use std::collections::HashSet;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AgentError, Result};
use crate::input::InputPipeline;
use crate::model::{
    AgentRuntimeRecord, AgentSpec, AgentSpecDraft, AgentSpecPatch, AgentStats, AgentStatus,
    CallerInput, EffectivePlan, EvidenceDetail, EvidenceItem, EvidenceQuality, EvidenceReport,
    ExternalReadCounts, InputModality, InputSourceRef, PlanRead, ReceiverCounts, RunResponse,
    ToolPolicy, TriggerSpec,
};
use crate::ports::{CapabilityClass, ClockPort};
use crate::runner::{
    AgentRunner, MemoryContext, apply_outcome, prompt_with_caller_input,
    prompt_with_memory_context, prompt_with_operator_notes,
};
use crate::side_effects::SideEffectBoundary;
use crate::store::InMemoryAgentStore;

/// Per-run options (run-local only; never persisted onto `AgentSpec`).
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    /// Pre-allocated execution id so host events (Started/Completed) match the persisted row.
    pub execution_id: Option<String>,
    /// Optional this-turn caller input (ask text / structured payload).
    pub caller: Option<CallerInput>,
    /// Optional persisted operator notes (`user_messages`) appended to the run prompt.
    pub operator_notes: Vec<String>,
    /// Optional persisted agent memory (recent execution journal + knowledge files).
    pub memory_context: MemoryContext,
}

pub struct AgentApplicationService {
    pub store: InMemoryAgentStore,
    pub clock: Arc<dyn ClockPort>,
    pub input: InputPipeline,
    pub runner: Arc<dyn AgentRunner>,
    pub side_effects: SideEffectBoundary,
    /// Shared fake counters exposed to tests.
    pub notify_counter: Arc<dyn NotifyCounter>,
    pub write_counter: Arc<dyn WriteCounter>,
}

pub trait NotifyCounter: Send + Sync {
    fn count(&self) -> u64;
}

pub trait WriteCounter: Send + Sync {
    fn count(&self) -> u64;
}

impl AgentApplicationService {
    pub fn create(&self, draft: AgentSpecDraft) -> Result<(AgentSpec, EffectivePlan)> {
        validate_draft(&draft)?;
        let now = self.clock.now_ms();
        let id = format!("agt_{}", &Uuid::new_v4().to_string()[..8]);
        let spec = AgentSpec {
            id: id.clone(),
            name: draft.name,
            description: draft.description,
            user_prompt: draft.user_prompt,
            llm_backend_id: neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(
                draft.llm_backend_id,
            ),
            preset: draft.preset,
            trigger: draft.trigger,
            pacing: draft.pacing,
            input: draft.input,
            tool_policy: draft.tool_policy,
            output: draft.output,
            notify: draft.notify,
            controlled_actions: draft.controlled_actions,
            config_version: 1,
            created_at: now,
            updated_at: now,
        };
        let saved = self.store.save_spec(spec, now)?;
        let plan = self.effective_plan(&saved.id)?;
        Ok((saved, plan))
    }

    pub fn get(&self, id: &str) -> Result<AgentSpec> {
        self.store.get_spec(id)
    }

    pub fn list(&self) -> Vec<(AgentSpec, EffectivePlan)> {
        self.store
            .list_specs()
            .into_iter()
            .map(|spec| {
                let plan = plan_from_spec(&spec);
                (spec, plan)
            })
            .collect()
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        self.store.runtime_state().cancel(id);
        self.store.delete_spec(id)
    }

    pub fn cancel(&self, id: &str) {
        self.store.runtime_state().cancel(id);
    }

    /// Update runtime status in memory, cancelling any in-flight run when Paused/Stopped.
    pub fn set_status(&self, id: &str, status: AgentStatus) -> Result<AgentRuntimeRecord> {
        let mut rt = self.store.get_runtime(id)?;
        if matches!(status, AgentStatus::Paused | AgentStatus::Stopped) {
            self.store.runtime_state().cancel(id);
        }
        if matches!(status, AgentStatus::Active) {
            rt.stats.consecutive_failures = 0;
            rt.error_message = None;
            rt.next_probe_at = None;
        }
        rt.status = status;
        rt.updated_at = self.clock.now_ms();
        self.store.set_runtime(rt.clone())?;
        Ok(rt)
    }

    pub fn update(&self, id: &str, patch: AgentSpecPatch) -> Result<(AgentSpec, EffectivePlan)> {
        let mut spec = self.store.get_spec(id)?;
        if let Some(v) = patch.name {
            spec.name = v;
        }
        if let Some(v) = patch.description {
            spec.description = v;
        }
        if let Some(v) = patch.user_prompt {
            spec.user_prompt = v;
        }
        if let Some(v) = patch.llm_backend_id {
            spec.llm_backend_id =
                neomind_core::builtin_llm::manifest::normalize_builtin_instance_id_opt(v);
        }
        if let Some(v) = patch.preset {
            spec.preset = v;
        }
        if let Some(v) = patch.trigger {
            spec.trigger = v;
        }
        if let Some(v) = patch.pacing {
            spec.pacing = v;
        }
        if let Some(v) = patch.input {
            spec.input = v;
        }
        if let Some(v) = patch.tool_policy {
            spec.tool_policy = v;
        }
        if let Some(v) = patch.output {
            spec.output = v;
        }
        if let Some(v) = patch.notify {
            spec.notify = v;
        }
        if let Some(v) = patch.controlled_actions {
            spec.controlled_actions = v;
        }
        validate_spec(&spec)?;
        spec.config_version += 1;
        let now_ms = self.clock.now_ms();
        spec.updated_at = now_ms;
        let saved = self.store.save_spec(spec, now_ms)?;
        if let Ok(mut rt) = self.store.get_runtime(id) {
            let mut changed = false;
            // Switching a completed Manual agent to Cron/Interval/Event must re-arm it.
            if !matches!(saved.trigger, TriggerSpec::Manual)
                && matches!(rt.status, AgentStatus::Completed)
            {
                rt.status = AgentStatus::Active;
                changed = true;
            }
            // Saving an updated spec clears a previous Error halt so fixed Event/Cron agents resume.
            if matches!(rt.status, AgentStatus::Error) {
                rt.status = AgentStatus::Active;
                rt.error_message = None;
                rt.stats.consecutive_failures = 0;
                rt.next_probe_at = None;
                changed = true;
            }
            if changed {
                rt.updated_at = now_ms;
                let _ = self.store.set_runtime(rt);
            }
        }
        let plan = self.effective_plan(&saved.id)?;
        Ok((saved, plan))
    }

    /// Static EffectivePlan — zero external reads.
    pub fn effective_plan(&self, id: &str) -> Result<EffectivePlan> {
        let spec = self.store.get_spec(id)?;
        Ok(plan_from_spec(&spec))
    }

    /// Authorized read-only dry-run; does not enter formal history; notify=0.
    pub async fn dry_run(&self, id: &str) -> Result<RunResponse> {
        self.dry_run_with_options(id, RunOptions::default()).await
    }

    /// Authorized read-only dry-run with run-local options (operator notes / memory context).
    pub async fn dry_run_with_options(&self, id: &str, options: RunOptions) -> Result<RunResponse> {
        self.execute_inner(id, true, false, None, options).await
    }

    /// Ephemeral read-only dry-run directly on an `AgentSpec` without persisting
    /// anything to `InMemoryAgentStore` or `agents.redb`.
    pub async fn dry_run_spec(
        &self,
        mut spec: AgentSpec,
        options: RunOptions,
    ) -> Result<RunResponse> {
        if spec.id.trim().is_empty() {
            spec.id = format!("ephemeral_{}", &Uuid::new_v4().to_string()[..8]);
        }
        validate_spec(&spec)?;

        let requirements = prepare_requirements_with_caller(&spec, options.caller.as_ref());
        let (mut evidence, read_counts) = self.input.collect(&requirements).await?;
        let now = self.clock.now_ms();
        let trigger_device_id = extract_trigger_device_id(options.caller.as_ref());
        if let Some(ref c) = options.caller {
            merge_caller_into_evidence(&mut evidence, &spec, c, now);
        }
        apply_unfulfilled_caller_skip(&mut evidence, &spec);
        let execution_id = options
            .execution_id
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("exec_{}", &Uuid::new_v4().to_string()[..8]));
        let started = now;
        let plan = plan_from_spec(&spec);

        if let Some(skip_reason) = evidence.skip_reason.clone() {
            let exec = build_skipped_exec(
                execution_id,
                &spec,
                started,
                self.clock.now_ms(),
                false,
                true,
                None,
                trigger_device_id,
                evidence,
                skip_reason,
            );
            return Ok(RunResponse {
                dry_run: true,
                execution: Some(exec),
                effective_plan: Some(plan),
                external_read_counts: read_counts,
                receiver_counts: ReceiverCounts::default(),
            });
        }

        let run_spec = build_run_spec(&spec, &options);
        let has_interactive_caller_text = options
            .caller
            .as_ref()
            .and_then(|c| c.content.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let run_result = self
            .runner
            .run_with_context(
                &run_spec,
                &evidence,
                &execution_id,
                &options.memory_context.prior_turns,
                crate::runner::RunContext {
                    dry_run: true,
                    is_probe: false,
                    submit_source: None,
                    has_interactive_caller_text: Some(has_interactive_caller_text),
                },
                CancellationToken::new(),
            )
            .await;

        let exec = build_exec_skeleton(
            execution_id,
            &spec,
            started,
            self.clock.now_ms(),
            false,
            true,
            None,
            trigger_device_id,
            evidence,
        );
        let (mut exec, _is_permit_timeout) = apply_run_result(exec, run_result)?;
        exec.finished_at = self.clock.now_ms();
        let exec = self.side_effects.settle(&spec, exec, true).await?;

        Ok(RunResponse {
            dry_run: true,
            execution: Some(exec),
            effective_plan: Some(plan),
            external_read_counts: read_counts,
            receiver_counts: ReceiverCounts::default(),
        })
    }

    /// Formal invoke — writes history and may notify (manual submit provenance).
    pub async fn invoke(&self, id: &str) -> Result<RunResponse> {
        self.invoke_with_options(
            id,
            crate::coordinator::SubmitSource::Manual,
            RunOptions::default(),
        )
        .await
    }

    /// Formal invoke with optional this-turn caller text/data (ask path).
    pub async fn invoke_with_caller(
        &self,
        id: &str,
        caller: Option<CallerInput>,
    ) -> Result<RunResponse> {
        self.invoke_with_options(
            id,
            crate::coordinator::SubmitSource::Manual,
            RunOptions {
                caller,
                ..Default::default()
            },
        )
        .await
    }

    /// Formal invoke with explicit submit provenance (schedule/event/manual/…).
    pub async fn invoke_with_source(
        &self,
        id: &str,
        source: crate::coordinator::SubmitSource,
    ) -> Result<RunResponse> {
        self.invoke_with_options(id, source, RunOptions::default())
            .await
    }

    /// Formal invoke with both explicit submit provenance and optional caller input.
    pub async fn invoke_with_source_and_caller(
        &self,
        id: &str,
        source: crate::coordinator::SubmitSource,
        caller: Option<CallerInput>,
    ) -> Result<RunResponse> {
        self.invoke_with_options(
            id,
            source,
            RunOptions {
                caller,
                ..Default::default()
            },
        )
        .await
    }

    /// Formal invoke with explicit submit provenance and per-run options.
    pub async fn invoke_with_options(
        &self,
        id: &str,
        source: crate::coordinator::SubmitSource,
        options: RunOptions,
    ) -> Result<RunResponse> {
        self.execute_inner(id, false, false, Some(source), options)
            .await
    }

    async fn execute_inner(
        &self,
        id: &str,
        dry_run: bool,
        is_probe: bool,
        source: Option<crate::coordinator::SubmitSource>,
        options: RunOptions,
    ) -> Result<RunResponse> {
        let spec = self.store.get_spec(id)?;
        let runtime = self.store.get_runtime(id)?;
        if matches!(runtime.status, AgentStatus::Paused | AgentStatus::Stopped) && !dry_run {
            return Err(AgentError::NotRunnable(format!("{:?}", runtime.status)));
        }
        let is_periodic_trigger = matches!(
            spec.trigger,
            TriggerSpec::Interval { .. } | TriggerSpec::Cron { .. }
        );
        // Only scheduled wake-ups on periodic Error-state agents act as recovery probes:
        // bypass System One patrol/structured shortcuts, suppress external side effects,
        // and advance `next_probe_at` on skip/failure so Error agents never spin every 60s.
        // Rule / Extension / Event / Manual runs remain full executions.
        let is_probe = is_probe
            || (!dry_run
                && is_periodic_trigger
                && matches!(runtime.status, AgentStatus::Error)
                && matches!(source, Some(crate::coordinator::SubmitSource::Schedule)));
        let cancel_guard = self.store.runtime_state().track_run(id);
        let cancel = cancel_guard.token();

        let requirements = prepare_requirements_with_caller(&spec, options.caller.as_ref());
        let (mut evidence, read_counts) = tokio::select! {
            _ = cancel.cancelled() => return Err(AgentError::Cancelled),
            res = self.input.collect(&requirements) => res?,
        };
        if !dry_run && self.store.get_spec(id).is_err() {
            return Err(AgentError::NotFound(id.into()));
        }
        if cancel.is_cancelled() {
            return Err(AgentError::Cancelled);
        }
        let now = self.clock.now_ms();
        let trigger_device_id = extract_trigger_device_id(options.caller.as_ref());
        if let Some(ref c) = options.caller {
            merge_caller_into_evidence(&mut evidence, &spec, c, now);
        }
        apply_unfulfilled_caller_skip(&mut evidence, &spec);
        let execution_id = options
            .execution_id
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("exec_{}", &Uuid::new_v4().to_string()[..8]));
        let started = now;
        let plan = plan_from_spec(&spec);

        // Short-circuit `MissingPolicy::Skip` without calling the LLM.
        if let Some(skip_reason) = evidence.skip_reason.clone() {
            let exec = build_skipped_exec(
                execution_id,
                &spec,
                started,
                self.clock.now_ms(),
                is_probe,
                dry_run,
                source.map(|s| s.as_str().to_string()),
                trigger_device_id,
                evidence,
                skip_reason,
            );
            if !dry_run && !is_probe {
                self.store.save_execution(exec.clone())?;
                if let Ok(mut rt) = self.store.get_runtime(id) {
                    rt.stats.last_execution_id = Some(exec.id.clone());
                    rt.stats.last_execution_at = Some(exec.finished_at);
                    rt.updated_at = exec.finished_at;
                    let _ = self.store.set_runtime(rt);
                }
            } else if !dry_run
                && is_probe
                && is_periodic_trigger
                && let Ok(mut rt) = self.store.get_runtime(id)
                && rt.status == AgentStatus::Error
            {
                rt.next_probe_at = Some(self.clock.now_ms().saturating_add(300_000));
                rt.updated_at = self.clock.now_ms();
                let _ = self.store.set_runtime(rt);
            }
            return Ok(RunResponse {
                dry_run,
                execution: Some(exec),
                effective_plan: Some(plan),
                external_read_counts: read_counts,
                receiver_counts: ReceiverCounts {
                    notify: 0,
                    device_control: 0,
                    extension_write: 0,
                },
            });
        }

        // Run-local prompt only — never mutate the stored AgentSpec.
        let run_spec = build_run_spec(&spec, &options);
        // Only Event-triggered `SameReport` metadata (`content: None, data: Some(...)`)
        // stays non-interactive for System One fast-paths; Manual/Rule/Extension invokes
        // supplying arbitrary `caller.data` must stay on the main LLM with full injection_guard.
        let has_interactive_caller_text = options.caller.as_ref().is_some_and(|c| {
            let has_text = c.content.as_deref().is_some_and(|s| !s.trim().is_empty());
            let has_non_event_data =
                !matches!(source, Some(crate::coordinator::SubmitSource::Event))
                    && c.data.is_some();
            has_text || has_non_event_data
        });

        // Recovery probes must bypass System One patrol/structured shortcuts (and
        // refrain from mutating tools) so they genuinely verify main LLM recovery.
        let run_result = self
            .runner
            .run_with_context(
                &run_spec,
                &evidence,
                &execution_id,
                &options.memory_context.prior_turns,
                crate::runner::RunContext {
                    dry_run,
                    is_probe,
                    submit_source: source,
                    has_interactive_caller_text: Some(has_interactive_caller_text),
                },
                cancel.clone(),
            )
            .await;

        let spec_now = self.store.get_spec(id);
        if !dry_run && spec_now.is_err() {
            return Err(AgentError::NotFound(id.into()));
        }
        if cancel.is_cancelled() || matches!(run_result, Err(AgentError::Cancelled)) {
            return Err(AgentError::Cancelled);
        }

        let exec = build_exec_skeleton(
            execution_id,
            &spec,
            started,
            self.clock.now_ms(),
            is_probe,
            dry_run,
            source.map(|s| s.as_str().to_string()),
            trigger_device_id,
            evidence,
        );
        let (mut exec, is_permit_timeout) = apply_run_result(exec, run_result)?;
        exec.finished_at = self.clock.now_ms();

        // Persist the execution skeleton before settle so non-idempotent
        // IntentPending claims are restart-visible (formal history upserts by id).
        if !dry_run {
            self.store.save_execution(exec.clone())?;
        }

        let exec = self
            .side_effects
            .settle_with_cancel(&spec, exec, dry_run, &cancel)
            .await?;

        if !dry_run {
            if self.store.get_spec(id).is_err() {
                return Err(AgentError::NotFound(id.into()));
            }
            if cancel.is_cancelled() {
                // If any external deliveries already fired before cancellation landed,
                // persist their settled receipts so agents.redb never strands IntentPending.
                if !exec.deliveries.is_empty() {
                    let _ = self.store.save_execution(exec);
                }
                return Err(AgentError::Cancelled);
            }
            let rt_now = self.store.get_runtime(id)?;
            self.store.save_execution(exec.clone())?;
            let mut rt = rt_now;
            let keep_operator_halt =
                matches!(rt.status, AgentStatus::Paused | AgentStatus::Stopped);
            let tz = crate::coordinator::quota::quota_timezone(&spec.pacing, &spec.trigger);
            crate::coordinator::quota::roll_quota_day(&mut rt.stats, self.clock.now_ms(), &tz);
            let is_skipped = matches!(exec.status, crate::model::ExecutionStatus::Skipped);
            if is_permit_timeout {
                rt.stats.skipped_permit_timeout = rt.stats.skipped_permit_timeout.saturating_add(1);
            }
            if !is_skipped && !is_probe {
                rt.stats.total_runs += 1;
                rt.stats.runs_today = rt.stats.runs_today.saturating_add(1);
            }
            match exec.status {
                crate::model::ExecutionStatus::Completed => {
                    if !is_probe {
                        rt.stats.successful_runs += 1;
                    }
                    rt.stats.consecutive_failures = 0;
                }
                crate::model::ExecutionStatus::Partial => {
                    if !is_probe {
                        rt.stats.partial_runs += 1;
                    }
                    // Partial does not increment consecutive_failures
                }
                crate::model::ExecutionStatus::Failed => {
                    if !is_probe {
                        rt.stats.failed_runs += 1;
                    }
                    rt.stats.consecutive_failures += 1;
                }
                crate::model::ExecutionStatus::Skipped => {}
            }
            if !is_probe {
                rt.stats.last_execution_at = Some(exec.finished_at);
                rt.stats.last_execution_id = Some(exec.id.clone());
                let duration_ms = exec.finished_at.saturating_sub(exec.started_at).max(0) as u64;
                if !is_skipped {
                    let total = rt.stats.total_runs.max(1);
                    rt.stats.avg_duration_ms = (rt
                        .stats
                        .avg_duration_ms
                        .saturating_mul(total - 1)
                        .saturating_add(duration_ms))
                        / total;
                    rt.stats.last_duration_ms = Some(duration_ms);
                }
            }
            if matches!(exec.status, crate::model::ExecutionStatus::Failed) {
                rt.error_message = exec.error.clone();
                let threshold = spec.pacing.failure_threshold.max(1);
                if rt.stats.consecutive_failures >= threshold && !keep_operator_halt {
                    rt.status = AgentStatus::Error;
                    if matches!(
                        spec.trigger,
                        TriggerSpec::Interval { .. } | TriggerSpec::Cron { .. }
                    ) {
                        let over = rt
                            .stats
                            .consecutive_failures
                            .saturating_sub(threshold)
                            .min(4);
                        let backoff_ms = (300_000i64 << over).min(3_600_000);
                        rt.next_probe_at = Some(self.clock.now_ms().saturating_add(backoff_ms));
                    } else {
                        rt.next_probe_at = None;
                    }
                }
            } else if is_skipped {
                // Keep existing runtime status/error intact on a benign skip,
                // but push `next_probe_at` forward if a periodic Error recovery probe
                // somehow returned Skipped so the scheduler never spins every 60s.
                if is_probe && is_periodic_trigger && rt.status == AgentStatus::Error {
                    rt.next_probe_at = Some(self.clock.now_ms().saturating_add(300_000));
                }
            } else if keep_operator_halt {
                rt.error_message = None;
                rt.next_probe_at = None;
            } else if matches!(spec.trigger, TriggerSpec::Manual) {
                rt.status = AgentStatus::Completed;
                rt.error_message = None;
                rt.next_probe_at = None;
            } else {
                rt.status = AgentStatus::Active;
                rt.error_message = None;
                rt.next_probe_at = None;
            }
            rt.updated_at = self.clock.now_ms();
            self.store.set_runtime(rt)?;
        }

        Ok(RunResponse {
            dry_run,
            execution: Some(exec),
            effective_plan: Some(plan),
            external_read_counts: read_counts,
            receiver_counts: ReceiverCounts {
                notify: if dry_run {
                    0
                } else {
                    self.notify_counter.count()
                },
                device_control: if dry_run {
                    0
                } else {
                    self.write_counter.count()
                },
                extension_write: 0,
            },
        })
    }

    pub fn formal_history_len(&self, id: &str) -> usize {
        self.store.formal_history_len(id)
    }

    pub fn latest_formal(&self, id: &str) -> Option<crate::model::AgentExecutionRecord> {
        self.store
            .formal_history(id)
            .into_iter()
            .rev()
            .find(|e| !e.is_probe)
    }

    pub fn explain_last(&self, id: &str) -> Result<String> {
        let Some(exec) = self.latest_formal(id) else {
            return Ok("No formal execution yet.".into());
        };
        let status_label = match exec.status {
            crate::model::ExecutionStatus::Completed => "Completed",
            crate::model::ExecutionStatus::Partial => "Partial",
            crate::model::ExecutionStatus::Skipped => "Skipped",
            crate::model::ExecutionStatus::Failed => "Failed",
        };
        let mut lines = vec![format!("Status: {status_label} ({})", exec.id)];

        if !exec.evidence.items.is_empty() {
            let sources: Vec<String> = exec
                .evidence
                .items
                .iter()
                .map(|item| {
                    let q = match &item.quality {
                        EvidenceQuality::Fresh => "fresh",
                        EvidenceQuality::Stale => "stale",
                        EvidenceQuality::Missing => "missing",
                        EvidenceQuality::Error { .. } => "error",
                    };
                    format!("{} ({q})", item.key)
                })
                .collect();
            lines.push(format!("Inputs: {}", sources.join(", ")));
        }
        if !exec.evidence.missing_keys.is_empty() {
            lines.push(format!(
                "Missing: {}",
                exec.evidence.missing_keys.join(", ")
            ));
        }
        if !exec.tool_calls.is_empty() {
            let names: Vec<&str> = exec.tool_calls.iter().map(|t| t.name.as_str()).collect();
            lines.push(format!(
                "Tools: {} ({} call{})",
                names.join(" -> "),
                exec.tool_calls.len(),
                if exec.tool_calls.len() == 1 { "" } else { "s" }
            ));
        }
        if matches!(exec.status, crate::model::ExecutionStatus::Skipped) {
            let reason = exec
                .evidence
                .skip_reason
                .as_deref()
                .or(exec.conclusion.as_deref())
                .or(exec.error.as_deref())
                .unwrap_or("skipped");
            lines.push(format!("Skip reason: {reason}"));
        } else if let Some(err) = &exec.error {
            lines.push(format!("Error: {err}"));
        } else {
            if let Some(sr) = &exec.structured_result
                && !sr.as_object().is_some_and(|m| m.is_empty())
            {
                lines.push(format!("Output: {sr}"));
            }
            if let Some(c) = &exec.conclusion {
                let cleaned =
                    crate::runner::clean_model_response(c, exec.structured_result.as_ref());
                let preview: String = cleaned.chars().take(240).collect();
                if !preview.trim().is_empty() {
                    lines.push(format!("Summary: {preview}"));
                }
            }
        }

        let notify_n = exec
            .deliveries
            .iter()
            .filter(|d| d.action_fingerprint.starts_with("on_"))
            .count();
        let on_complete = self.store.get_spec(id)?.notify.on_complete;
        let verdict_label = match exec.alert_verdict {
            Some(crate::model::AlertVerdict::CriteriaMet) => "alert criteria met",
            Some(crate::model::AlertVerdict::CriteriaNotMet) => "no alert triggered",
            Some(crate::model::AlertVerdict::InsufficientEvidence) => "insufficient evidence",
            None => "no alert evaluation",
        };
        if notify_n > 0 {
            lines.push(format!("Notification: sent ({notify_n}, {verdict_label})"));
        } else if !on_complete {
            lines.push(format!(
                "Notification: not sent ({verdict_label}; completion notify off)"
            ));
        } else {
            lines.push(format!("Notification: not sent ({verdict_label})"));
        }
        Ok(lines.join("\n"))
    }

    pub fn runtime(&self, id: &str) -> Result<AgentRuntimeRecord> {
        self.store.get_runtime(id)
    }
}

fn validate_draft(draft: &AgentSpecDraft) -> Result<()> {
    validate_common_fields(
        &draft.name,
        draft.description.as_deref(),
        &draft.user_prompt,
        &draft.trigger,
    )?;
    validate_keys_and_deps(
        &draft
            .input
            .requirements
            .iter()
            .map(|r| r.key.clone())
            .collect::<Vec<_>>(),
        &draft
            .output
            .fields
            .iter()
            .flat_map(|f| f.depends_on.clone())
            .chain(draft.notify.alert_depends_on.clone())
            .chain(
                draft
                    .controlled_actions
                    .iter()
                    .flat_map(|a| a.depends_on.clone()),
            )
            .collect::<Vec<_>>(),
        &draft
            .input
            .requirements
            .iter()
            .map(|r| r.key.as_str())
            .collect::<Vec<_>>(),
    )?;
    validate_output_contract(&draft.output)
}

fn validate_spec(spec: &AgentSpec) -> Result<()> {
    validate_common_fields(
        &spec.name,
        spec.description.as_deref(),
        &spec.user_prompt,
        &spec.trigger,
    )?;
    validate_keys_and_deps(
        &spec
            .input
            .requirements
            .iter()
            .map(|r| r.key.clone())
            .collect::<Vec<_>>(),
        &spec
            .output
            .fields
            .iter()
            .flat_map(|f| f.depends_on.clone())
            .chain(spec.notify.alert_depends_on.clone())
            .chain(
                spec.controlled_actions
                    .iter()
                    .flat_map(|a| a.depends_on.clone()),
            )
            .collect::<Vec<_>>(),
        &spec
            .input
            .requirements
            .iter()
            .map(|r| r.key.as_str())
            .collect::<Vec<_>>(),
    )?;
    validate_output_contract(&spec.output)
}

fn validate_output_contract(output: &crate::model::OutputContract) -> Result<()> {
    for field in &output.fields {
        match &field.field_type {
            Some(crate::model::OutputFieldType::Enum(values)) => {
                let distinct: std::collections::HashSet<&str> = values
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                if distinct.len() < 2 {
                    return Err(AgentError::InvalidConfig(format!(
                        "output field '{}' with type 'enum' requires at least 2 distinct non-empty values",
                        field.name
                    )));
                }
            }
            Some(crate::model::OutputFieldType::Score(levels)) => {
                let distinct: std::collections::HashSet<&str> = levels
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                if distinct.len() < 2 {
                    return Err(AgentError::InvalidConfig(format!(
                        "output field '{}' with type 'score' requires at least 2 distinct non-empty rubric levels",
                        field.name
                    )));
                }
            }
            Some(crate::model::OutputFieldType::BoundedInt([lo, hi])) => {
                if lo >= hi {
                    return Err(AgentError::InvalidConfig(format!(
                        "output field '{}' with type 'bounded_int' requires min < max (got [{lo}, {hi}])",
                        field.name
                    )));
                }
            }
            _ => {}
        }
        for wt in &field.write_targets {
            if let crate::model::DeviceTargetRef::Device { device_id } = &wt.target
                && device_id.trim().is_empty()
            {
                return Err(AgentError::InvalidConfig(format!(
                    "output field '{}' has write_target with empty device_id",
                    field.name
                )));
            }
            let effective_metric = wt
                .metric
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| field.name.trim());
            if effective_metric.is_empty() {
                return Err(AgentError::InvalidConfig(
                    "output field write_target metric name must not be empty".into(),
                ));
            }
            if effective_metric.chars().count() > 128 {
                return Err(AgentError::InvalidConfig(format!(
                    "output field write_target metric '{}' exceeds 128 characters",
                    effective_metric
                )));
            }
            if effective_metric == "_raw" {
                return Err(AgentError::InvalidConfig(
                    "output field write_target metric cannot be '_raw'".into(),
                ));
            }
        }
    }
    Ok(())
}

fn validate_common_fields(
    name: &str,
    description: Option<&str>,
    user_prompt: &str,
    trigger: &TriggerSpec,
) -> Result<()> {
    if name.trim().is_empty() {
        return Err(AgentError::InvalidConfig(
            "agent name must not be empty".into(),
        ));
    }
    if name.chars().count() > 120 {
        return Err(AgentError::InvalidConfig(
            "agent name exceeds 120 characters".into(),
        ));
    }
    if let Some(desc) = description
        && desc.chars().count() > 2_000
    {
        return Err(AgentError::InvalidConfig(
            "agent description exceeds 2000 characters".into(),
        ));
    }
    if user_prompt.chars().count() > 32_000 {
        return Err(AgentError::InvalidConfig(
            "user_prompt exceeds 32000 characters".into(),
        ));
    }
    if let TriggerSpec::Interval { every_secs } = trigger
        && *every_secs == 0
    {
        return Err(AgentError::InvalidConfig(
            "interval every_secs must be >= 1".into(),
        ));
    }
    if let TriggerSpec::Cron { expr, .. } = trigger {
        let normalized = neomind_core::cron::normalize(expr);
        if <cron::Schedule as std::str::FromStr>::from_str(&normalized).is_err() {
            return Err(AgentError::InvalidConfig(format!(
                "invalid cron expression: '{expr}'"
            )));
        }
    }
    Ok(())
}

fn validate_keys_and_deps(keys: &[String], deps: &[String], key_refs: &[&str]) -> Result<()> {
    let mut seen = HashSet::new();
    for k in keys {
        if !seen.insert(k.as_str()) {
            return Err(AgentError::InvalidConfig(format!(
                "duplicate input key: {k}"
            )));
        }
    }
    for d in deps {
        if !key_refs.contains(&d.as_str()) {
            return Err(AgentError::InvalidConfig(format!(
                "depends_on key `{d}` not in InputContract"
            )));
        }
    }
    Ok(())
}

pub fn plan_from_spec(spec: &AgentSpec) -> EffectivePlan {
    let (trigger_summary, trigger_tz) = match &spec.trigger {
        TriggerSpec::Cron { expr, timezone } => (
            format!("cron `{expr}` ({timezone})"),
            Some(timezone.clone()),
        ),
        TriggerSpec::Interval { every_secs } => (format!("every {every_secs}s"), None),
        TriggerSpec::Event { .. } => ("event".into(), None),
        TriggerSpec::Manual => ("manual".into(), None),
    };
    // Preview timezone prefers pacing.timezone (quota window), then cron TZ.
    let timezone = spec
        .pacing
        .timezone
        .clone()
        .filter(|s| !s.is_empty())
        .or(trigger_tz);
    let authorized_reads = spec
        .input
        .requirements
        .iter()
        .map(|r| {
            let source_id = match &r.source {
                crate::model::InputSourceRef::ExtensionInstance { id } => {
                    format!("extension:{id}")
                }
                crate::model::InputSourceRef::DeviceMetric { device_id, field } => {
                    format!("device:{device_id}:{field}")
                }
                crate::model::InputSourceRef::WholeDevice { device_id } => {
                    format!("device:{device_id}")
                }
                crate::model::InputSourceRef::UpstreamAi { agent_id, field } => {
                    format!("ai:{agent_id}:{field}")
                }
                crate::model::InputSourceRef::CallerPayload => "caller".into(),
            };
            PlanRead {
                key: r.key.clone(),
                source_id,
                operation: r.operation.clone(),
                auth_scope: r.auth_scope.clone(),
                capability_class: format!("{:?}", CapabilityClass::ReadOnly).to_ascii_lowercase(),
            }
        })
        .collect();
    let mut warnings = Vec::new();
    if spec.notify.pending_confirmation {
        warnings.push("notify pending_confirmation: operator must confirm destination".into());
    }
    if matches!(spec.tool_policy, ToolPolicy::Disabled) {
        warnings.push("model tools disabled; host InputPipeline reads authorized sources".into());
    }
    EffectivePlan {
        agent_id: spec.id.clone(),
        config_version: spec.config_version,
        trigger_summary,
        timezone,
        authorized_reads,
        tool_policy: spec.tool_policy.clone(),
        notify: spec.notify.clone(),
        controlled_actions: spec.controlled_actions.clone(),
        warnings,
        external_read_counts: ExternalReadCounts::default(), // always 0 for static preview
    }
}

/// Helper so tests can seed runtime.
pub fn active_runtime(agent_id: &str, now: i64) -> AgentRuntimeRecord {
    AgentRuntimeRecord {
        agent_id: agent_id.into(),
        status: AgentStatus::Active,
        stats: AgentStats::default(),
        error_message: None,
        next_probe_at: None,
        updated_at: now,
    }
}

/// Fill `CallerPayload` requirements from this-turn invoke input.
fn merge_caller_into_evidence(
    evidence: &mut EvidenceReport,
    spec: &AgentSpec,
    caller: &CallerInput,
    now: i64,
) {
    if caller.is_empty() {
        return;
    }
    let text = caller.content.clone().unwrap_or_default();
    let detail = if let Some(ref data) = caller.data {
        if !text.is_empty() {
            EvidenceDetail::Structured {
                value: serde_json::json!({ "text": text, "data": data }),
            }
        } else {
            EvidenceDetail::Structured {
                value: data.clone(),
            }
        }
    } else {
        EvidenceDetail::Text { text }
    };

    for req in &spec.input.requirements {
        if !matches!(req.source, InputSourceRef::CallerPayload) {
            continue;
        }
        evidence.missing_keys.retain(|k| k != &req.key);
        if let Some(item) = evidence.items.iter_mut().find(|i| i.key == req.key) {
            item.quality = EvidenceQuality::Fresh;
            item.fetched_at = now;
            item.observed_at = Some(now);
            item.source_id = "caller".into();
            item.binding_proof = "caller_payload:invoke".into();
            item.result_type = InputModality::CallerInput;
            item.detail = Some(detail.clone());
        } else {
            evidence.items.push(EvidenceItem {
                key: req.key.clone(),
                source_id: "caller".into(),
                result_type: InputModality::CallerInput,
                observed_at: Some(now),
                valid_window: None,
                fetched_at: now,
                quality: EvidenceQuality::Fresh,
                binding_proof: "caller_payload:invoke".into(),
                detail: Some(detail.clone()),
            });
        }
    }
}

/// Honor `MissingPolicy::Skip` for `CallerPayload` requirements that remained
/// unfulfilled after `merge_caller_into_evidence` (e.g. `options.caller == None`
/// or empty payload).
fn apply_unfulfilled_caller_skip(evidence: &mut EvidenceReport, spec: &AgentSpec) {
    if evidence.skip_reason.is_some() {
        return;
    }
    for req in &spec.input.requirements {
        if matches!(req.source, InputSourceRef::CallerPayload)
            && matches!(req.on_missing, crate::model::MissingPolicy::Skip)
            && evidence.missing_keys.iter().any(|k| k == &req.key)
        {
            evidence.skip_reason = Some(format!("missing {}", req.key));
            return;
        }
    }
}

fn prepare_requirements_with_caller(
    spec: &AgentSpec,
    caller: Option<&CallerInput>,
) -> Vec<crate::model::InputRequirement> {
    let mut requirements = spec.input.requirements.clone();
    if let Some(c) = caller
        && let Some(ref data) = c.data
    {
        let ev_report_id = data.get("report_id").and_then(|v| v.as_str());
        let ev_ts = data.get("report_timestamp").and_then(|v| v.as_i64());
        for req in &mut requirements {
            if matches!(req.freshness, crate::model::FreshnessPolicy::SameReport) {
                if !req.params.is_object() {
                    req.params = serde_json::json!({});
                }
                if let Some(obj) = req.params.as_object_mut() {
                    if !obj.contains_key("report_id")
                        && let Some(rid) = ev_report_id
                    {
                        obj.insert(
                            "report_id".into(),
                            serde_json::Value::String(rid.to_string()),
                        );
                    }
                    if !obj.contains_key("anchor_ts")
                        && let Some(ts) = ev_ts
                    {
                        obj.insert("anchor_ts".into(), serde_json::json!(ts));
                    }
                }
            }
        }
    }
    requirements
}

fn extract_trigger_device_id(caller: Option<&CallerInput>) -> Option<String> {
    caller
        .and_then(|c| c.source.as_deref())
        .and_then(|s| s.strip_prefix("device:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn build_run_spec(spec: &AgentSpec, options: &RunOptions) -> AgentSpec {
    let mut run_spec = spec.clone();
    if !options.memory_context.is_empty() {
        run_spec.user_prompt =
            prompt_with_memory_context(&run_spec.user_prompt, &options.memory_context);
    }
    if !options.operator_notes.is_empty() {
        run_spec.user_prompt =
            prompt_with_operator_notes(&run_spec.user_prompt, &options.operator_notes);
    }
    if let Some(ref c) = options.caller
        && !c.is_empty()
    {
        run_spec.user_prompt = prompt_with_caller_input(&run_spec.user_prompt, c);
    }
    run_spec
}

#[allow(clippy::too_many_arguments)]
fn build_exec_skeleton(
    execution_id: String,
    spec: &AgentSpec,
    started_at: i64,
    finished_at: i64,
    is_probe: bool,
    dry_run: bool,
    trigger_source: Option<String>,
    trigger_device_id: Option<String>,
    evidence: EvidenceReport,
) -> crate::model::AgentExecutionRecord {
    crate::model::AgentExecutionRecord {
        id: execution_id,
        agent_id: spec.id.clone(),
        config_version: spec.config_version,
        status: crate::model::ExecutionStatus::Completed,
        started_at,
        finished_at,
        is_probe,
        dry_run,
        trigger_source,
        trigger_device_id,
        stale_config: None,
        evidence,
        deliveries: vec![],
        tool_calls: vec![],
        brief_text: None,
        conclusion: None,
        structured_result: None,
        error: None,
        alert_verdict: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_skipped_exec(
    execution_id: String,
    spec: &AgentSpec,
    started_at: i64,
    finished_at: i64,
    is_probe: bool,
    dry_run: bool,
    trigger_source: Option<String>,
    trigger_device_id: Option<String>,
    evidence: EvidenceReport,
    skip_reason: String,
) -> crate::model::AgentExecutionRecord {
    let mut exec = build_exec_skeleton(
        execution_id,
        spec,
        started_at,
        finished_at,
        is_probe,
        dry_run,
        trigger_source,
        trigger_device_id,
        evidence,
    );
    exec.status = crate::model::ExecutionStatus::Skipped;
    exec.conclusion = Some(format!("Skipped: {skip_reason}"));
    exec.error = Some(skip_reason);
    exec
}

fn apply_run_result(
    mut exec: crate::model::AgentExecutionRecord,
    run_result: Result<crate::runner::RunOutcome>,
) -> Result<(crate::model::AgentExecutionRecord, bool)> {
    match run_result {
        Ok(outcome) => Ok((apply_outcome(exec, outcome), false)),
        Err(AgentError::Cancelled) => Err(AgentError::Cancelled),
        Err(AgentError::PermitTimeout(reason)) => {
            exec.status = crate::model::ExecutionStatus::Skipped;
            exec.error = Some(reason.clone());
            exec.conclusion = Some(format!("Skipped: {reason}"));
            exec.brief_text = None;
            exec.structured_result = None;
            exec.alert_verdict = None;
            Ok((exec, true))
        }
        Err(e) => {
            // Inference / runner failure settles as Failed — never invent a
            // successful local brief when the configured backend failed.
            exec.status = crate::model::ExecutionStatus::Failed;
            exec.error = Some(e.to_string());
            exec.conclusion = None;
            exec.brief_text = None;
            exec.structured_result = None;
            exec.alert_verdict = Some(crate::model::AlertVerdict::InsufficientEvidence);
            Ok((exec, false))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::build_harness;
    use crate::model::{
        InputContract, NotifyPolicy, OutputContract, PacingPolicy, ToolPolicy, TriggerSpec,
    };
    use crate::runner::{AgentRunner, LOCAL_BRIEF_BACKEND, RunOutcome};

    struct SlowCancelableRunner {
        started: tokio::sync::Notify,
    }

    #[async_trait::async_trait]
    impl AgentRunner for SlowCancelableRunner {
        async fn run(
            &self,
            _spec: &AgentSpec,
            _evidence: &EvidenceReport,
            _execution_id: &str,
            cancel: CancellationToken,
        ) -> Result<RunOutcome> {
            self.started.notify_waiters();
            tokio::select! {
                _ = cancel.cancelled() => Err(AgentError::Cancelled),
                _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => Ok(RunOutcome {
                    brief_text: Some("done".into()),
                    conclusion: Some("done".into()),
                    structured_result: None,
                    alert_criteria_met: false,
                    status_hint: None,
                    tool_calls: vec![],
                }),
            }
        }
    }

    #[tokio::test]
    async fn dry_run_spec_leaves_zero_store_pollution() {
        let h = build_harness(1_000);
        let spec = AgentSpec {
            id: String::new(),
            name: "preview-only".into(),
            description: None,
            user_prompt: "summarize".into(),
            llm_backend_id: Some(LOCAL_BRIEF_BACKEND.into()),
            preset: None,
            trigger: TriggerSpec::Manual,
            pacing: PacingPolicy::default(),
            input: InputContract::default(),
            tool_policy: ToolPolicy::Disabled,
            output: OutputContract::default(),
            notify: NotifyPolicy {
                channels: vec!["ops".into()],
                on_complete: true,
                ..Default::default()
            },
            controlled_actions: vec![],
            config_version: 1,
            created_at: 1_000,
            updated_at: 1_000,
        };
        let resp = h
            .service
            .dry_run_spec(spec, RunOptions::default())
            .await
            .unwrap();
        assert!(resp.dry_run);
        assert!(resp.execution.is_some());
        assert!(h.store.list_specs().is_empty());
        assert_eq!(h.notify.count(), 0);
    }

    #[tokio::test]
    async fn pause_cancels_inflight_run_without_revival_or_settle() {
        let h = build_harness(2_000);
        let runner = Arc::new(SlowCancelableRunner {
            started: tokio::sync::Notify::new(),
        });
        let svc = Arc::new(AgentApplicationService {
            store: h.store.clone(),
            clock: h.clock.clone(),
            input: InputPipeline::new(h.sources.clone(), h.clock.clone()),
            runner: runner.clone(),
            side_effects: SideEffectBoundary {
                store: h.store.clone(),
                notifier: crate::side_effects::Notifier::new(h.notify.clone()),
                side_effects: h.writes.clone(),
                clock: h.clock.clone(),
            },
            notify_counter: h.notify.clone(),
            write_counter: h.writes.clone(),
        });
        let (spec, _) = svc
            .create(AgentSpecDraft {
                name: "cancel-me".into(),
                description: None,
                user_prompt: "run".into(),
                llm_backend_id: None,
                preset: None,
                trigger: TriggerSpec::Interval { every_secs: 60 },
                pacing: PacingPolicy::default(),
                input: InputContract::default(),
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy {
                    channels: vec!["ops".into()],
                    on_complete: true,
                    ..Default::default()
                },
                controlled_actions: vec![],
            })
            .unwrap();

        let waited = runner.started.notified();
        let svc_run = svc.clone();
        let id = spec.id.clone();
        let handle = tokio::spawn(async move { svc_run.invoke(&id).await });

        waited.await;
        svc.set_status(&spec.id, AgentStatus::Paused).unwrap();

        let res = handle.await.unwrap();
        assert!(matches!(res, Err(AgentError::Cancelled)));
        assert_eq!(svc.formal_history_len(&spec.id), 0);
        assert_eq!(h.notify.count(), 0);
        assert_eq!(svc.runtime(&spec.id).unwrap().status, AgentStatus::Paused);
    }

    #[tokio::test]
    async fn update_rearms_completed_and_error_states_and_skipped_runs_stay_neutral() {
        use crate::model::{
            ExecutionStatus, FreshnessPolicy, InputModality, InputRequirement, InputSourceRef,
            MissingPolicy,
        };

        let h = build_harness(5_000);
        // 1) Manual agent runs once -> Completed -> edited to Interval -> re-arms to Active
        let (manual_spec, _) = h
            .service
            .create(AgentSpecDraft {
                name: "manual-to-interval".into(),
                description: None,
                user_prompt: "brief".into(),
                llm_backend_id: Some(LOCAL_BRIEF_BACKEND.into()),
                preset: None,
                trigger: TriggerSpec::Manual,
                pacing: PacingPolicy::default(),
                input: InputContract::default(),
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy::default(),
                controlled_actions: vec![],
            })
            .unwrap();
        let _ = h.service.invoke(&manual_spec.id).await.unwrap();
        assert_eq!(
            h.service.runtime(&manual_spec.id).unwrap().status,
            AgentStatus::Completed
        );

        let (_, _) = h
            .service
            .update(
                &manual_spec.id,
                AgentSpecPatch {
                    trigger: Some(TriggerSpec::Interval { every_secs: 300 }),
                    ..Default::default()
                },
            )
            .unwrap();
        let rt_after = h.service.runtime(&manual_spec.id).unwrap();
        assert_eq!(rt_after.status, AgentStatus::Active);

        // 2) Agent with on_missing = Skip on missing required input:
        //    - Skipped run must not inflate total_runs or overwrite Error -> Active
        //    - explain_last renders "Skip reason: ..." instead of "Error: ..."
        let (skip_spec, _) = h
            .service
            .create(AgentSpecDraft {
                name: "skip-guard".into(),
                description: None,
                user_prompt: "check sensor".into(),
                llm_backend_id: Some(LOCAL_BRIEF_BACKEND.into()),
                preset: None,
                trigger: TriggerSpec::Interval { every_secs: 60 },
                pacing: PacingPolicy::default(),
                input: InputContract {
                    requirements: vec![InputRequirement {
                        key: "missing_temp".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "nonexistent-dev".into(),
                            field: "temperature".into(),
                        },
                        operation: None,
                        params: serde_json::Value::Null,
                        auth_scope: None,
                        timeout_secs: 5,
                        result_type: InputModality::Metric,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::Skip,
                    }],
                },
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy::default(),
                controlled_actions: vec![],
            })
            .unwrap();

        // Simulate prior Error runtime with consecutive failures
        let mut errored_rt = h.service.runtime(&skip_spec.id).unwrap();
        errored_rt.status = AgentStatus::Error;
        errored_rt.stats.consecutive_failures = 3;
        errored_rt.next_probe_at = Some(99_000);
        h.store.set_runtime(errored_rt).unwrap();

        let skip_res = h.service.invoke(&skip_spec.id).await.unwrap();
        assert_eq!(
            skip_res.execution.as_ref().map(|e| e.status),
            Some(ExecutionStatus::Skipped)
        );
        let rt_after_skip = h.service.runtime(&skip_spec.id).unwrap();
        assert_eq!(rt_after_skip.stats.total_runs, 0);
        assert_eq!(rt_after_skip.status, AgentStatus::Error);

        let explain = h.service.explain_last(&skip_spec.id).unwrap();
        assert!(
            explain.contains("Skip reason:"),
            "explain_last should show Skip reason, got: {explain}"
        );
        assert!(
            !explain.contains("Error:"),
            "explain_last must not label skip as Error, got: {explain}"
        );

        // Editing the errored spec resets Error -> Active and clears failure counters
        let (_, _) = h
            .service
            .update(
                &skip_spec.id,
                AgentSpecPatch {
                    user_prompt: Some("check sensor fixed".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        let rt_recovered = h.service.runtime(&skip_spec.id).unwrap();
        assert_eq!(rt_recovered.status, AgentStatus::Active);
        assert_eq!(rt_recovered.stats.consecutive_failures, 0);
        assert!(rt_recovered.next_probe_at.is_none());
    }

    #[test]
    fn output_field_write_targets_validation_and_serde() {
        // Legacy OutputField JSON without write_targets deserializes cleanly.
        let legacy: crate::model::OutputField =
            serde_json::from_str(r#"{"name":"temp","depends_on":[]}"#).unwrap();
        assert!(legacy.write_targets.is_empty());

        let mut draft = crate::model::temperature_glance_draft("dev-1", "ch-1");
        draft.output = crate::model::OutputContract {
            publish: false,
            fields: vec![crate::model::OutputField {
                name: "thermal_risk".into(),
                depends_on: vec!["temp_now".into()],
                description: None,
                field_type: None,
                write_targets: vec![crate::model::DeviceMetricTarget {
                    target: crate::model::DeviceTargetRef::Device {
                        device_id: "   ".into(),
                    },
                    metric: None,
                    unit: None,
                }],
            }],
        };
        assert!(validate_draft(&draft).is_err());

        draft.output.fields[0].write_targets[0] = crate::model::DeviceMetricTarget {
            target: crate::model::DeviceTargetRef::TriggerDevice,
            metric: Some("_raw".into()),
            unit: None,
        };
        assert!(validate_draft(&draft).is_err());

        draft.output.fields[0].write_targets[0] = crate::model::DeviceMetricTarget {
            target: crate::model::DeviceTargetRef::Device {
                device_id: "dev-2".into(),
            },
            metric: Some("zone_b_risk".into()),
            unit: Some("level".into()),
        };
        assert!(validate_draft(&draft).is_ok());
    }

    #[tokio::test]
    async fn patrol_gate_nominal_skip_does_not_burn_daily_quota_or_total_runs() {
        use crate::coordinator::{ExecutionCoordinator, SubmitSource};
        use crate::model::{AlertVerdict, ExecutionStatus, NotifyPolicy, PacingPolicy};
        use crate::runner::{AgentRunner, RunOutcome};

        struct NominalSkipRunner;
        #[async_trait::async_trait]
        impl AgentRunner for NominalSkipRunner {
            async fn run(
                &self,
                _spec: &AgentSpec,
                _evidence: &EvidenceReport,
                _execution_id: &str,
                _cancel: CancellationToken,
            ) -> Result<RunOutcome> {
                Ok(RunOutcome {
                    brief_text: Some(
                        "Nominal patrol check (skipped main LLM via d1-2b in 42ms, p_anomaly=0.020)."
                            .into(),
                    ),
                    conclusion: Some(
                        "Nominal patrol check (skipped main LLM via d1-2b in 42ms, p_anomaly=0.020)."
                            .into(),
                    ),
                    structured_result: None,
                    alert_criteria_met: false,
                    status_hint: Some(ExecutionStatus::Skipped),
                    tool_calls: Vec::new(),
                })
            }
        }

        let h = build_harness(1_700_000_000_000);
        let svc = Arc::new(AgentApplicationService {
            store: h.store.clone(),
            clock: h.clock.clone(),
            input: InputPipeline::new(h.sources.clone(), h.clock.clone()),
            runner: Arc::new(NominalSkipRunner),
            side_effects: SideEffectBoundary {
                store: h.store.clone(),
                notifier: crate::side_effects::Notifier::new(h.notify.clone()),
                side_effects: h.writes.clone(),
                clock: h.clock.clone(),
            },
            notify_counter: h.notify.clone(),
            write_counter: h.writes.clone(),
        });
        let coord = ExecutionCoordinator::new(svc.clone(), h.store.clone(), h.clock.clone());

        let (spec, _) = svc
            .create(AgentSpecDraft {
                name: "Freezer Patrol".into(),
                description: None,
                user_prompt: "Alert if temp > -12C".into(),
                llm_backend_id: None,
                preset: None,
                trigger: TriggerSpec::Interval { every_secs: 60 },
                pacing: PacingPolicy {
                    max_runs_per_day: Some(2),
                    ..Default::default()
                },
                input: InputContract::default(),
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy {
                    on_alert: true,
                    on_complete: false,
                    ..Default::default()
                },
                controlled_actions: Vec::new(),
            })
            .unwrap();

        // 5 consecutive nominal skips must all succeed without tripping the 2/day quota.
        for _ in 0..5 {
            let resp = coord
                .submit(&spec.id, SubmitSource::Schedule)
                .await
                .unwrap();
            let exec = resp.execution.expect("exec");
            assert_eq!(exec.status, ExecutionStatus::Skipped);
            assert_eq!(exec.alert_verdict, Some(AlertVerdict::CriteriaNotMet));
        }

        let rt = svc.runtime(&spec.id).unwrap();
        assert_eq!(rt.status, AgentStatus::Active);
        assert_eq!(rt.stats.runs_today, 0);
        assert_eq!(rt.stats.total_runs, 0);
        assert_eq!(rt.stats.skipped_daily_limit, 0);
    }

    #[tokio::test]
    async fn permit_timeout_settles_as_skipped_and_increments_skipped_permit_timeout() {
        use crate::model::{ExecutionStatus, PacingPolicy};
        use crate::runner::{AgentRunner, RunOutcome};

        struct BusyPermitRunner;
        #[async_trait::async_trait]
        impl AgentRunner for BusyPermitRunner {
            async fn run(
                &self,
                _spec: &AgentSpec,
                _evidence: &EvidenceReport,
                _execution_id: &str,
                _cancel: CancellationToken,
            ) -> Result<RunOutcome> {
                Err(AgentError::PermitTimeout(
                    "LLM backend 'default' busy: permit wait timed out after 120s".into(),
                ))
            }
        }

        let h = build_harness(1_700_000_000_000);
        let svc = AgentApplicationService {
            store: h.store.clone(),
            clock: h.clock.clone(),
            input: InputPipeline::new(h.sources.clone(), h.clock.clone()),
            runner: Arc::new(BusyPermitRunner),
            side_effects: SideEffectBoundary {
                store: h.store.clone(),
                notifier: crate::side_effects::Notifier::new(h.notify.clone()),
                side_effects: h.writes.clone(),
                clock: h.clock.clone(),
            },
            notify_counter: h.notify.clone(),
            write_counter: h.writes.clone(),
        };

        let (spec, _) = svc
            .create(AgentSpecDraft {
                name: "Busy Patrol".into(),
                description: None,
                user_prompt: "Check".into(),
                llm_backend_id: None,
                preset: None,
                trigger: TriggerSpec::Interval { every_secs: 60 },
                pacing: PacingPolicy {
                    failure_threshold: 1,
                    ..Default::default()
                },
                input: InputContract::default(),
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy::default(),
                controlled_actions: Vec::new(),
            })
            .unwrap();

        let resp = svc.invoke(&spec.id).await.unwrap();
        let exec = resp.execution.expect("exec");
        assert_eq!(exec.status, ExecutionStatus::Skipped);
        let rt = svc.runtime(&spec.id).unwrap();
        assert_eq!(rt.status, AgentStatus::Active);
        assert_eq!(rt.stats.skipped_permit_timeout, 1);
        assert_eq!(rt.stats.failed_runs, 0);
        assert_eq!(rt.stats.consecutive_failures, 0);
        assert_eq!(rt.stats.runs_today, 0);
    }

    #[test]
    fn validate_output_contract_rejects_invalid_score_enum_and_bounded_int() {
        use crate::model::{OutputContract, OutputField, OutputFieldType};

        let ok_contract = OutputContract {
            publish: true,
            fields: vec![
                OutputField {
                    name: "risk".into(),
                    depends_on: vec![],
                    description: None,
                    field_type: Some(OutputFieldType::Score(vec![
                        "1: normal".into(),
                        "2: minor".into(),
                        "3: severe".into(),
                    ])),
                    write_targets: vec![],
                },
                OutputField {
                    name: "count".into(),
                    depends_on: vec![],
                    description: None,
                    field_type: Some(OutputFieldType::BoundedInt([0, 20])),
                    write_targets: vec![],
                },
            ],
        };
        validate_output_contract(&ok_contract).expect("valid score and bounded_int must pass");

        let bad_score = OutputContract {
            publish: true,
            fields: vec![OutputField {
                name: "risk".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::Score(vec!["only_one".into()])),
                write_targets: vec![],
            }],
        };
        assert!(validate_output_contract(&bad_score).is_err());

        let bad_bounds = OutputContract {
            publish: true,
            fields: vec![OutputField {
                name: "count".into(),
                depends_on: vec![],
                description: None,
                field_type: Some(OutputFieldType::BoundedInt([10, 10])),
                write_targets: vec![],
            }],
        };
        assert!(validate_output_contract(&bad_bounds).is_err());
    }

    #[tokio::test]
    async fn error_state_scheduled_probe_bypasses_patrol_gate_suppresses_notify_and_recovers() {
        use crate::coordinator::SubmitSource;
        use crate::model::{
            ExecutionStatus, FreshnessPolicy, InputContract, InputModality, InputRequirement,
            InputSourceRef, MissingPolicy, NotifyPolicy, OutputContract, PacingPolicy, TriggerSpec,
        };
        use crate::ports::{
            LlmBackendCapabilities, LlmPort, LlmRequest, LlmResponse, SourceReadResult,
        };
        use crate::runner::SinglePassRunner;
        use neomind_core::decision::{
            DecisionAnswer, DecisionCapabilities, DecisionError, DecisionRequest, DecisionResponse,
            DecisionRuntime, IndexMap, infer_decision_primitives_for_model,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingLlm(AtomicUsize);

        #[async_trait::async_trait]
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
                _cancel: tokio_util::sync::CancellationToken,
            ) -> Result<LlmResponse> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(LlmResponse {
                    text: "Recovered check.\nVerdict: criteria met".into(),
                    alert_criteria_met: true,
                    tool_calls: Vec::new(),
                })
            }
        }

        struct AlwaysNominalDecision;

        #[async_trait::async_trait]
        impl DecisionRuntime for AlwaysNominalDecision {
            async fn decide(
                &self,
                _req: DecisionRequest,
            ) -> std::result::Result<DecisionResponse, DecisionError> {
                let mut answers = IndexMap::new();
                answers.insert(
                    "need_investigation".into(),
                    DecisionAnswer::Noul { noul: 0.01 },
                );
                answers.insert(
                    "severity".into(),
                    DecisionAnswer::Choice {
                        choice: "normal".into(),
                        choices: None,
                        probabilities: IndexMap::new(),
                        confidence: Some(0.99),
                    },
                );
                Ok(DecisionResponse {
                    id: Some("d1".into()),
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

        let now = 1_700_000_000_000_i64;
        let h = build_harness(now);
        h.sources.set_device(
            "cold-1",
            "temp",
            SourceReadResult {
                source_id: "device:cold-1:temp".into(),
                observed_at: Some(now),
                valid_window: None,
                value: serde_json::json!("temp=-18.4C"),
                binding_proof: "ok".into(),
            },
        );
        let llm = Arc::new(CountingLlm(AtomicUsize::new(0)));
        let runner = Arc::new(
            SinglePassRunner::new(llm.clone())
                .with_decision_resolver(Arc::new(|| Some(Arc::new(AlwaysNominalDecision)))),
        );
        let svc = AgentApplicationService {
            store: h.store.clone(),
            input: crate::input::InputPipeline::new(h.sources.clone(), h.clock.clone()),
            runner,
            clock: h.clock.clone(),
            side_effects: crate::side_effects::SideEffectBoundary {
                store: h.store.clone(),
                notifier: crate::side_effects::Notifier::new(h.notify.clone()),
                side_effects: h.writes.clone(),
                clock: h.clock.clone(),
            },
            notify_counter: h.notify.clone(),
            write_counter: h.writes.clone(),
        };

        let (spec, _) = svc
            .create(AgentSpecDraft {
                name: "Coldroom Patrol".into(),
                description: None,
                user_prompt: "Alert when temperature > -12C".into(),
                llm_backend_id: None,
                preset: None,
                trigger: TriggerSpec::Interval { every_secs: 60 },
                pacing: PacingPolicy::default(),
                input: InputContract {
                    requirements: vec![InputRequirement {
                        key: "temp".into(),
                        source: InputSourceRef::DeviceMetric {
                            device_id: "cold-1".into(),
                            field: "temp".into(),
                        },
                        operation: None,
                        params: serde_json::json!({}),
                        auth_scope: None,
                        timeout_secs: 5,
                        result_type: InputModality::Text,
                        freshness: FreshnessPolicy::Any,
                        on_missing: MissingPolicy::Skip,
                    }],
                },
                tool_policy: ToolPolicy::Disabled,
                output: OutputContract::default(),
                notify: NotifyPolicy {
                    on_alert: true,
                    on_complete: false,
                    channels: vec!["ops".into()],
                    ..Default::default()
                },
                controlled_actions: Vec::new(),
            })
            .unwrap();

        // 1. Manual invoke on an Active periodic agent must bypass patrol_gate and hit main LLM.
        let manual_resp = svc.invoke(&spec.id).await.unwrap();
        assert_eq!(
            manual_resp.execution.as_ref().unwrap().status,
            ExecutionStatus::Completed
        );
        assert_eq!(llm.0.load(Ordering::SeqCst), 1);

        // 2. Force agent into Error with an overdue `next_probe_at`.
        let mut rt = svc.runtime(&spec.id).unwrap();
        rt.status = AgentStatus::Error;
        rt.stats.consecutive_failures = 3;
        rt.next_probe_at = Some(now - 1_000);
        h.store.set_runtime(rt).unwrap();

        let notify_before = h.notify.count();
        let probe_resp = svc
            .invoke_with_source(&spec.id, SubmitSource::Schedule)
            .await
            .unwrap();
        let probe_exec = probe_resp.execution.expect("probe execution");
        assert!(probe_exec.is_probe, "Error scheduled run must set is_probe");
        assert_eq!(
            probe_exec.status,
            ExecutionStatus::Completed,
            "probe must bypass patrol_gate and exercise main LLM"
        );
        assert_eq!(llm.0.load(Ordering::SeqCst), 2);
        assert_eq!(
            h.notify.count(),
            notify_before,
            "recovery probe must suppress external notify side effects"
        );
        let recovered_rt = svc.runtime(&spec.id).unwrap();
        assert_eq!(recovered_rt.status, AgentStatus::Active);
        assert!(recovered_rt.next_probe_at.is_none());

        // 3. Rule / Extension / Event triggers on an Error-state agent must NOT be downgraded
        //    to `is_probe` (must preserve alerts/side effects) and must never set `next_probe_at`
        //    on non-periodic triggers.
        let mut rt_err = svc.runtime(&spec.id).unwrap();
        rt_err.status = AgentStatus::Error;
        rt_err.stats.consecutive_failures = 3;
        rt_err.next_probe_at = None;
        h.store.set_runtime(rt_err).unwrap();

        let notify_before_rule = h.notify.count();
        let rule_resp = svc
            .invoke_with_source(&spec.id, SubmitSource::Rule)
            .await
            .unwrap();
        let rule_exec = rule_resp.execution.expect("rule execution");
        assert!(
            !rule_exec.is_probe,
            "Rule trigger must not be downgraded to recovery probe"
        );
        assert_eq!(
            h.notify.count(),
            notify_before_rule + 1,
            "Rule trigger on Error agent must deliver notifications"
        );
    }
}

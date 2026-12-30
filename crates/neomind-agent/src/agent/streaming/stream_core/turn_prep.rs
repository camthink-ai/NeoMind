use crate::agent::types::{AgentEvent, AgentInternalState};
use crate::llm::LlmInterface;
use std::sync::Arc;

use super::{AgentEventStream, PreparedTurn};

/// Exclude trailing unanswered `bg_*` background-result pairs (`assistant(bg_*)` and
/// contiguous `role == "tool"` messages) from `fold_prior_before_mem_idx` so a freshly
/// drained/auto-woken failure (`exit_code != 0`, `timed_out`) reaches Round 1 verbatim
/// instead of being pre-folded by `fold_prior_turn_tool_observations`.
pub(super) fn prior_len_excluding_unanswered_bg_results(
    memory: &[crate::agent::types::AgentMessage],
    prior_len: usize,
) -> usize {
    let mut end = prior_len.min(memory.len());
    while end > 0 {
        let mut tool_start = end;
        while tool_start > 0 && memory[tool_start - 1].role == "tool" {
            tool_start -= 1;
        }
        if tool_start == end || tool_start == 0 {
            break;
        }
        let assistant_msg = &memory[tool_start - 1];
        let is_bg_assistant = assistant_msg.role == "assistant"
            && assistant_msg.content.trim().is_empty()
            && assistant_msg.tool_calls.as_ref().is_some_and(|calls| {
                !calls.is_empty()
                    && calls.iter().all(|tc| {
                        tc.id.starts_with("bg_")
                            || tc.arguments.get("task_action").and_then(|v| v.as_str())
                                == Some("result")
                    })
            });
        if is_bg_assistant {
            end = tool_start - 1;
        } else {
            break;
        }
    }
    end
}

pub(in crate::agent::streaming) async fn build_turn_context_and_sync_task_state(
    llm_interface: &Arc<LlmInterface>,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    user_message: &str,
    conversation_summary: Option<String>,
    summary_up_to_index: Option<u64>,
    call_site_turn: u64,
    synthetic_continuation: bool,
) -> (super::super::context::TurnContext, Option<String>) {
    let max_ctx_for_turn = llm_interface.max_context_length().await;
    let token_opts = crate::agent::tokenizer::MessageTokenOptions {
        replay_reasoning: llm_interface.replays_reasoning().await,
        native_tool_calls: llm_interface.is_rknn3_append_only().await,
    };
    let obs_mask_abs_cap = llm_interface.obs_mask_abs_cap().await;
    let mut is_continue_phrase =
        crate::agent::task_continuity::is_continuation_phrase(user_message);

    // Pillar J: Stage-2 semantic confirmation/cancel/rerun/continuation state machine.
    // Never hold the state lock across HTTP `.await`.
    let confirm_verdict = {
        let pending = {
            let state = internal_state.read().await;
            let direct =
                crate::agent::task_continuity::confirm_sysone::detect_pending_confirm_for_sysone(
                    &state.task_state,
                    user_message,
                    call_site_turn,
                    synthetic_continuation,
                );
            if direct.is_some() || synthetic_continuation || user_message.trim().is_empty() {
                direct
            } else {
                let trimmed = user_message.trim();
                let has_trailing_user = state
                    .memory
                    .last()
                    .is_some_and(|m| m.role == "user" && m.content.as_ref() == user_message);
                let prior_len = state
                    .memory
                    .len()
                    .saturating_sub(usize::from(has_trailing_user));
                let prev_user_entry = state.memory[..prior_len]
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, m)| m.role == "user");
                if let Some((prev_idx, prev_msg)) = prev_user_entry {
                    let prev_text = prev_msg.content.as_ref();
                    let prev_was_confirmed = state
                        .task_state
                        .semantic_bulk_confirm_turn
                        .as_ref()
                        .is_some_and(|(t, _, _)| *t == call_site_turn.saturating_sub(1));
                    let prev_ok = !prev_was_confirmed
                        && !super::super::tool_exec::user_input_has_injection_override(prev_text)
                        && !crate::agent::task_continuity::PendingBulkDelete::is_ack_confirmation(
                            prev_text,
                        )
                        && !crate::agent::task_continuity::PendingBulkDelete::is_cancel_message(
                            prev_text,
                        )
                        && super::super::tool_exec::user_requests_bulk_delete(prev_text);
                    let cur_ok =
                        !crate::agent::task_continuity::PendingBulkDelete::is_confirm_message(
                            trimmed,
                        ) && !crate::agent::task_continuity::PendingBulkDelete::is_cancel_message(
                            trimmed,
                        );
                    if prev_ok
                        && cur_ok
                        && let Some(domain) =
                            crate::agent::task_continuity::infer_unique_bulk_delete_domain(
                                prev_text,
                            )
                    {
                        let already_attempted = state.memory[prev_idx + 1..prior_len]
                            .iter()
                            .filter(|m| m.role == "assistant")
                            .filter_map(|m| m.tool_calls.as_ref())
                            .flatten()
                            .filter(|tc| crate::tools::resolve_tool_name(&tc.name) == "shell")
                            .any(|tc| {
                                let canonical =
                                    crate::agent::task_continuity::canonicalize_tool_arguments(
                                        &tc.name,
                                        &tc.arguments,
                                    );
                                canonical
                                    .get("command")
                                    .and_then(|v| v.as_str())
                                    .is_some_and(|cmd| {
                                        super::super::tool_exec::extract_all_neomind_delete_targets(
                                            cmd,
                                        )
                                        .iter()
                                        .any(|(d, _)| d == &domain)
                                    })
                            });
                        if !already_attempted {
                            Some(
                                crate::agent::task_continuity::confirm_sysone::PendingConfirmKind::BulkDelete {
                                    domain,
                                    targets: Vec::new(),
                                },
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };
        if let Some(pending) = pending {
            let runtime = llm_interface
                .resolve_decision_runtime()
                .or_else(crate::llm_backends::resolve_shared_decision_runtime);
            let cfg =
                crate::agent::task_continuity::confirm_sysone::ConfirmIntentConfig::from_env_for_model(
                    runtime.as_ref().map(|r| r.model_name()),
                );
            if cfg.mode == crate::agent::task_continuity::confirm_sysone::ConfirmIntentMode::Off {
                neomind_core::decision::record_decision_skip("confirm_intent", "mode_off");
                None
            } else if let Some(runtime) = runtime {
                let verdict_opt =
                    crate::agent::task_continuity::confirm_sysone::evaluate_confirm_intent_with_runtime(
                        runtime,
                        pending,
                        user_message,
                        &cfg,
                    )
                    .await;
                if let Some(mut verdict) = verdict_opt {
                    if cfg.mode.is_enforcing() {
                        let mut state = internal_state.write().await;
                        crate::agent::task_continuity::confirm_sysone::apply_semantic_confirm_verdict(
                            &mut state.task_state,
                            &mut verdict,
                            call_site_turn,
                        );
                    }
                    Some(verdict)
                } else {
                    None
                }
            } else {
                neomind_core::decision::record_decision_skip("confirm_intent", "no_runtime");
                None
            }
        } else {
            None
        }
    };
    if confirm_verdict
        .as_ref()
        .is_some_and(|v| v.treated_as_continuation)
    {
        is_continue_phrase = true;
    }

    let (section, prior_mem_len, continuation_note) = {
        let state = internal_state.read().await;
        let has_trailing_user = state
            .memory
            .last()
            .is_some_and(|m| m.role == "user" && m.content.as_ref() == user_message);
        let prior_len = state
            .memory
            .len()
            .saturating_sub(usize::from(has_trailing_user));
        let fold_prior_len = prior_len_excluding_unanswered_bg_results(&state.memory, prior_len);
        let has_prior_work = prior_len > 0 || !state.task_state.operations.is_empty();
        let is_continuation = is_continue_phrase && has_prior_work;

        let mut section = state.task_state.to_prompt_section();
        let mut cont_note = None;
        if is_continuation {
            let working = section.clone().unwrap_or_else(|| {
                "## Continuation Context\nThe user asked to continue the unfinished request from the immediately preceding turn. Inspect the recent steps above and execute the remaining pending action or deliver the final answer without repeating completed writes.".to_string()
            });
            cont_note = Some(working.clone());
            if section.is_none() {
                section = Some(working);
            }
        }
        (
            section,
            if is_continuation || fold_prior_len == 0 {
                None
            } else {
                Some(fold_prior_len)
            },
            cont_note,
        )
    };
    llm_interface.set_task_state_prompt(section).await;

    let turn_context = super::super::context::TurnContext::new_with_budget_opts(
        conversation_summary,
        summary_up_to_index,
        Some((max_ctx_for_turn * 2) / 3),
        token_opts,
    )
    .with_small_model_context_opts(obs_mask_abs_cap, prior_mem_len);
    (turn_context, continuation_note)
}

/// Shared turn-history preparation and dynamic context-window budget calculation
/// used by both text and multimodal streaming entry points.
#[allow(clippy::too_many_arguments)]
pub(in crate::agent::streaming) async fn prepare_turn_history_and_budget(
    llm_interface: &Arc<LlmInterface>,
    internal_state: &Arc<tokio::sync::RwLock<AgentInternalState>>,
    user_message: &str,
    conversation_summary: Option<&str>,
    summary_up_to_index: Option<u64>,
    turn_context: &mut super::super::context::TurnContext,
    continuation_note: Option<&str>,
    _synthetic_continuation: bool,
) -> std::result::Result<PreparedTurn, AgentEventStream> {
    let state_guard = internal_state.read().await;
    let mut history_messages = state_guard.memory.clone();
    // Album from full memory (incl. current turn) before depth drain / strip.
    let album = crate::agent::session_album::build_session_album(&history_messages);
    // Distill verified optimal trajectory from full uncompacted history on
    // explicit skill-authoring requests.
    let distill_prompt = if !crate::skills::disabled_by_env()
        && crate::skills::distill::is_skill_authoring_request(user_message)
    {
        let trajectory = crate::skills::distill::distill_session_trajectory(
            &state_guard.memory,
            &state_guard.task_state.operations,
        );
        Some(crate::skills::distill::format_skill_distill_prompt(
            &trajectory,
        ))
    } else {
        None
    };
    drop(state_guard);

    if !album.is_empty() {
        let mut st = internal_state.write().await;
        let last_edited_idx = album.iter().rposition(|e| e.is_edited);
        let last_upload_idx = album.iter().rposition(|e| !e.is_edited);
        // Only re-hydrate `edited_image` when the newest album entry is an
        // edited/annotated image (newer than the latest user upload). Otherwise
        // a newly uploaded Turn-2 photo would be shadowed by Turn 1's stale edit.
        if let Some(edit_idx) = last_edited_idx
            && last_upload_idx.is_none_or(|upload_idx| edit_idx > upload_idx)
        {
            st.large_data_cache
                .store_latest_image_ref(&album[edit_idx].path);
        }
        if st.large_data_cache.original_source_image_ref().is_none()
            && let Some(orig) = album.iter().rfind(|e| !e.is_edited)
        {
            st.large_data_cache.store_source_image_ref(&orig.path);
        }
    }

    // [dup-fix] The caller pushes the current user message into memory BEFORE
    // creating this stream, and the LLM layer appends the user message itself
    // when building the request (`msgs.push(user_msg)` in llm.rs) — drop the
    // trailing copy so prompts never carry duplicate current user messages.
    if history_messages
        .last()
        .map(|m| m.role == "user" && m.content.as_ref() == user_message)
        .unwrap_or(false)
    {
        history_messages.pop();
    }

    // === CHAT HISTORY DEPTH (configurable, /api/settings/agent) ===
    let drained = crate::agent::apply_chat_history_depth(&mut history_messages);

    // [summary alignment] shift the full-history summary index into the
    // drained window's index space.
    let summary_up_to_index =
        crate::agent::adjust_summary_index_after_drain(summary_up_to_index, drained);

    // === DYNAMIC CONTEXT WINDOW: Get model's actual capacity ===
    let max_context = llm_interface.max_context_length().await;
    let supports_multimodal = llm_interface.supports_multimodal().await;

    llm_interface
        .set_session_album_prompt(
            crate::agent::session_album::format_album_prompt_block_for_model(
                &album,
                Some(max_context),
                supports_multimodal,
            ),
        )
        .await;
    llm_interface.set_skill_distill_prompt(distill_prompt).await;

    // [image budget] history images are re-sent every turn; keep only recent ones
    // (≤16K windows keep 1; larger keep 2). Annotates durable handles before hydrate.
    crate::agent::strip_stale_images(&mut history_messages, Some(max_context));
    let prompt_overhead = llm_interface.estimate_prompt_overhead_tokens().await;
    let hard_effective_max = effective_history_budget(max_context, prompt_overhead);
    let inner_prompt_budget = llm_interface.prompt_budget_for_window(max_context).await;
    let calibration_factor = llm_interface.prompt_calibration_factor().await;
    let effective_max = calibrated_outer_history_budget(
        hard_effective_max,
        inner_prompt_budget,
        prompt_overhead,
        calibration_factor,
    );

    tracing::debug!(
        "Context window: model_capacity={}, prompt_overhead={}, reserve={}, hard_max={}, inner_budget={}, calibration_factor={:.3}, effective_max={} for history",
        max_context,
        prompt_overhead,
        RESERVE_FOR_RESPONSE,
        hard_effective_max,
        inner_prompt_budget,
        calibration_factor,
        effective_max
    );

    if prompt_overhead >= max_context {
        let message = format!(
            "上下文窗口不足：系统提示与工具定义约 {prompt_overhead} tokens，而模型窗口只有 {max_context} tokens。请提高上下文设置（例如 NEOMIND_BUILTIN_LLM_CTX=32768）或减少工具/技能。"
        );
        tracing::error!(max_context, prompt_overhead, "{}", message);
        {
            let mut state = internal_state.write().await;
            state.stamp_final_goal_on_last_assistant(
                crate::agent::task_continuity::SystemGoalStatus::NotApplicable,
                crate::agent::task_continuity::StreamEndReason::Error,
            );
        }
        return Err(Box::pin(async_stream::stream! {
            yield AgentEvent::Error { message };
            yield AgentEvent::end()
                .with_goal_status(
                    crate::agent::task_continuity::SystemGoalStatus::NotApplicable,
                )
                .with_end_reason(crate::agent::task_continuity::StreamEndReason::Error);
        }));
    }

    let token_opts = turn_context.token_opts;
    {
        let mut state_guard = internal_state.write().await;
        super::super::context::apply_turn_observation_masking_with_opts(
            &mut history_messages,
            drained,
            conversation_summary,
            summary_up_to_index,
            effective_max,
            &mut state_guard,
            token_opts,
            turn_context.obs_mask_abs_cap,
            turn_context.fold_prior_before_mem_idx,
        );
    }

    let built = super::super::context::build_context_window_with_summary_marked_with_opts(
        &history_messages,
        effective_max,
        conversation_summary,
        summary_up_to_index,
        Some((max_context * 2) / 3),
        token_opts,
    );
    llm_interface.record_outer_truncation(built.outer_dropped, built.estimated_before);
    if built.auto_recover_attempted && built.latest_tool_feedback_dropped {
        llm_interface.mark_hard_budget_auto_recover_exhausted();
    }
    if built.latest_tool_feedback_dropped {
        llm_interface.mark_history_window_dropped_latest_feedback();
    }
    let mut history_for_llm: Vec<neomind_core::Message> =
        crate::agent::types::agent_messages_to_core(&built.messages);
    if let Some(note) = continuation_note {
        history_for_llm.push(neomind_core::Message::system(note));
    }

    Ok(PreparedTurn {
        history_for_llm,
        effective_max,
        // Tools are refused for this first request. Say so once the stream
        // starts instead of degrading silently.
        first_call_without_feedback: built.latest_tool_feedback_dropped,
    })
}

/// What the user is told, once per turn, when a request had to go out
/// without its newest tool feedback: tools are then withheld so the model
/// cannot act on results it cannot see.
pub(in crate::agent::streaming) fn hard_budget_degrade_note() -> &'static str {
    "Context hard-budget could not keep the latest tool feedback after one automatic compress/recover. Tools are paused for this turn so the model cannot act without feedback. Write/send status is unconfirmed unless a prior receipt exists — do not claim displayed/sent. Literal <tool_call> text is not a real call. Compact the session or continue after compression."
}

/// Reserve tokens for model response generation (minimum 1024).
pub(super) const RESERVE_FOR_RESPONSE: usize = 1024;

/// History budget given the model's context capacity and the measured
/// prompt overhead (system prompt + tool definitions).
///
/// Invariant: the returned budget NEVER exceeds what actually fits —
/// `overhead + RESERVE_FOR_RESPONSE + budget <= max_context`. The old code
/// raised the budget to a hard 20%-of-context floor AFTER subtracting the
/// overhead, so on 8K-class models (where the platform prompt + tools alone
/// run 4-6K tokens) the floor re-inflated the budget past the window and
/// CONSTRUCTED an overflowing prompt every turn: llama-server 400 →
/// compact-retry ladder → tools stripped / hard "context exceeds" error.
/// The floor is now capped at the real remaining budget; a starved budget
/// (<20% of the window) is logged instead of silently exceeded.
pub(crate) fn effective_history_budget(max_context: usize, prompt_overhead: usize) -> usize {
    let raw_budget = max_context
        .saturating_sub(prompt_overhead)
        .saturating_sub(RESERVE_FOR_RESPONSE);

    let floor = ((max_context * 20) / 100).min(raw_budget);
    let effective = raw_budget.max(floor);

    if effective < (max_context * 20) / 100 {
        tracing::warn!(
            max_context,
            prompt_overhead,
            effective,
            "Context starvation: prompt overhead leaves under 20% of the window for \
             history — consider a larger context preset or a lighter prompt"
        );
    }
    effective
}

/// Align the outer streaming context builder's raw-token history cap with the
/// inner prompt budget and the active EWMA calibration factor so outer tool-result
/// slimming fires BEFORE inner group eviction kicks in.
pub(crate) fn calibrated_outer_history_budget(
    hard_effective_max: usize,
    inner_prompt_budget: usize,
    prompt_overhead: usize,
    calibration_factor: f64,
) -> usize {
    let inner_history_cap = inner_prompt_budget
        .saturating_sub(prompt_overhead)
        .saturating_sub(200);
    let calibrated_cap = if inner_history_cap > 0 {
        hard_effective_max.min(inner_history_cap)
    } else {
        hard_effective_max
    };
    let factor = calibration_factor.clamp(
        crate::agent::token_calibration::FACTOR_MIN,
        crate::agent::token_calibration::FACTOR_MAX,
    );
    ((calibrated_cap as f64) / factor).floor() as usize
}

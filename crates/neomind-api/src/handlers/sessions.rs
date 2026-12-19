//! Session management handlers.

use super::ws::create_connection_metadata;

use axum::extract::ws::{Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::{
    extract::{Extension, Path, Query, State},
    response::Json,
};
use futures::stream::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tracing::info;

use neomind_agent::{AgentEvent, AgentMessage};
use neomind_storage::{PendingStreamState, StreamStage};

/// Send an event over `tx`, failing over onto `session_push_tx` if the
/// WebSocket consumer has detached so reconnected clients do not miss frames.
async fn send_stream_or_push(
    tx: &mpsc::Sender<StreamEvent>,
    state: &super::ServerState,
    session_id: &str,
    client_detached: &mut bool,
    json_payload: String,
) {
    if !*client_detached
        && tx
            .send(StreamEvent {
                json: json_payload.clone(),
            })
            .await
            .is_err()
    {
        *client_detached = true;
    }
    if *client_detached {
        let _ = state
            .agents
            .session_push_tx
            .send(crate::server::state::SessionPushEvent {
                session_id: session_id.to_string(),
                json: json_payload,
            });
    }
}

/// Send an event from a spawned helper task; falls back to `session_push_tx`
/// whenever the socket-facing channel `tx` is closed.
async fn send_spawned_stream_or_push(
    tx: &mpsc::Sender<StreamEvent>,
    state: &super::ServerState,
    session_id: &str,
    json_payload: String,
) {
    if tx
        .send(StreamEvent {
            json: json_payload.clone(),
        })
        .await
        .is_err()
    {
        let _ = state
            .agents
            .session_push_tx
            .send(crate::server::state::SessionPushEvent {
                session_id: session_id.to_string(),
                json: json_payload,
            });
    }
}

/// Stream event sent from the LLM processing task to the WebSocket handler.
#[derive(Debug, Clone)]
struct StreamEvent {
    json: String,
}

/// Maximum number of inline auto-compact + ReAct resumes per user turn.
const MAX_AUTO_RESUMES_PER_TURN: u8 = 1;

/// Decide whether a turn that just emitted `End` should run inline compaction
/// and seamlessly resume ReAct without dropping back to idle.
///
/// Strictly limited to context-exhausted incomplete turns (`force_budget_recover`,
/// or `history_truncated && had_tool_activity` ending with `CannotContinue` /
/// `Incomplete`). Normal 60%-threshold completions, completed goals, user
/// cancellations, timeouts/errors, and pending confirmations must NEVER auto-resume.
pub(crate) fn should_auto_resume_after_compaction(
    auto_resume_count: u8,
    force_budget_recover: bool,
    history_truncated: bool,
    had_tool_activity: bool,
    saw_pending_confirmation: bool,
    end_reason: Option<neomind_agent::agent::task_continuity::StreamEndReason>,
    goal_status: Option<&neomind_agent::agent::task_continuity::SystemGoalStatus>,
) -> bool {
    use neomind_agent::agent::task_continuity::{StreamEndReason, SystemGoalStatus};

    if auto_resume_count >= MAX_AUTO_RESUMES_PER_TURN || saw_pending_confirmation {
        return false;
    }
    if matches!(
        end_reason,
        Some(
            StreamEndReason::Cancelled
                | StreamEndReason::Interrupted
                | StreamEndReason::Timeout
                | StreamEndReason::Error
        )
    ) {
        return false;
    }
    if matches!(goal_status, Some(SystemGoalStatus::Cancelled)) {
        return false;
    }
    force_budget_recover
        || (history_truncated
            && had_tool_activity
            && (matches!(end_reason, Some(StreamEndReason::CannotContinue))
                || matches!(goal_status, Some(SystemGoalStatus::Incomplete { .. }))))
}

/// Shift tool-call round numbers across an inline-compaction auto-resume
/// boundary so Stream 2's 1-based rounds never collide with Stream 1's rounds.
pub(crate) fn offset_tool_round(round: Option<usize>, round_offset: usize) -> Option<usize> {
    round.map(|r| r.saturating_add(round_offset))
}

/// Process the LLM stream in a spawned task and send events through a channel.
///
/// This function runs asynchronously and doesn't block the WebSocket event loop,
/// allowing ping/pong frames to be handled properly.
async fn process_stream_to_channel(
    mut stream: Pin<Box<dyn Stream<Item = AgentEvent> + Send>>,
    session_id: String,
    user_message: String,
    is_auto_continue: bool,
    tx: mpsc::Sender<StreamEvent>,
    state: super::ServerState,
) {
    let mut end_event_sent = false;
    let mut event_count = 0u32;

    // Debounce pending-stream DB writes: only persist every N events or after T elapsed.
    // Avoids a blocking redb write transaction per Thinking/Content chunk (thinking models
    // can emit 100+ chunks per request).
    let mut pending_save_counter: u32 = 0;
    let mut last_pending_save = std::time::Instant::now();
    const PENDING_SAVE_EVENT_INTERVAL: u32 = 20;
    const PENDING_SAVE_TIME_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);

    // P0.3: Create pending stream state for recovery with per-turn ownership nonce.
    let session_store = state.agents.session_manager.session_store();
    let stream_turn_id = uuid::Uuid::new_v4().to_string();
    let mut pending_state = PendingStreamState::new(session_id.clone(), user_message)
        .with_auto_continue(is_auto_continue);
    pending_state.turn_id = Some(stream_turn_id.clone());
    if let Err(e) = session_store.save_pending_stream(&pending_state) {
        tracing::warn!(error = %e, "Failed to save initial pending stream state");
    }

    // Track stream start time for progress reporting
    let stream_start = std::time::Instant::now();

    // Round counter for the pending snapshot's round_contents — mirrors
    // the client's IntermediateEnd counting.
    let mut pending_round: u32 = 1;

    // Server-side structured attachment collector for this turn (image fallback
    // media, write/execute result cards, read-only entity chips).
    let mut attachment_collector = super::chat_attachments::TurnAttachmentCollector::new();
    let mut history_persisted_with_attachments = false;

    // Immediate pending-state save. Tool events and round boundaries must
    // persist AT ONCE, not on the Thinking/Content debounce: a tool can run
    // for minutes (shell, extension inference), and the last debounce-saved
    // snapshot then predates the call — restoring mid-execution showed a
    // bubble with no tool process (live-test: first-round tools vanished
    // on switch-back, later rounds did not).
    let save_pending_now = {
        let store = session_store.clone();
        move |st: &PendingStreamState| {
            if let Err(e) = store.save_pending_stream(st) {
                tracing::warn!(error = %e, "Failed to update pending stream (event)");
            }
        }
    };

    // [detached-delivery] A failed channel send means the WS forwarding
    // loop is gone — the client navigated away or the connection dropped.
    // The turn must STILL run to completion: the stream itself appends the
    // final assistant reply to the session, persist_history (below) makes
    // it durable, and the user expects the conclusion when they switch
    // back to the session. So a send failure stops DELIVERY, never
    // CONSUMPTION. The old `break` here cancelled the agent's turn
    // mid-flight on any page switch, losing the reply forever. The only
    // legitimate cancellation path is the explicit __CANCEL__ frame,
    // which reaches the stream through an independent watch channel.
    let mut client_detached = false;
    let mut auto_resume_count: u8 = 0;
    let mut had_tool_activity = false;
    let mut saw_pending_confirmation = false;
    let mut round_offset: usize = 0;
    let mut max_seen_round: usize = 0;

    // Stream timeout: 1200 seconds (20 minutes) to support thinking models
    // This is synchronized with StreamConfig::max_stream_duration_secs
    // qwen3-vl:2b with extended thinking can take significant time for complex queries
    // with image analysis or multi-step reasoning.
    let stream_timeout = Duration::from_secs(1200);
    let max_duration_secs = 1200u64;

    loop {
        let next_event = tokio::time::timeout(stream_timeout, StreamExt::next(&mut stream)).await;

        match next_event {
            Ok(Some(event)) => {
                event_count += 1;
                let event_json = match &event {
                    AgentEvent::Thinking { content } => {
                        // P0.3: Update pending state with thinking content
                        pending_state.update_thinking(content);
                        pending_save_counter += 1;
                        if pending_save_counter >= PENDING_SAVE_EVENT_INTERVAL
                            || last_pending_save.elapsed() >= PENDING_SAVE_TIME_INTERVAL
                        {
                            if let Err(e) = session_store.save_pending_stream(&pending_state) {
                                tracing::warn!(error = %e, "Failed to update pending stream (thinking)");
                            }
                            pending_save_counter = 0;
                            last_pending_save = std::time::Instant::now();
                        }

                        tracing::debug!(
                            "Sending Thinking event: {} chars",
                            content.chars().count()
                        );
                        json!({
                            "type": "Thinking",
                            "content": content,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Content { content } => {
                        // P0.3: Update pending state with content
                        pending_state.update_content(content);
                        pending_state.set_stage(StreamStage::Generating);
                        pending_save_counter += 1;
                        if pending_save_counter >= PENDING_SAVE_EVENT_INTERVAL
                            || last_pending_save.elapsed() >= PENDING_SAVE_TIME_INTERVAL
                        {
                            if let Err(e) = session_store.save_pending_stream(&pending_state) {
                                tracing::warn!(error = %e, "Failed to update pending stream (content)");
                            }
                            pending_save_counter = 0;
                            last_pending_save = std::time::Instant::now();
                        }

                        json!({
                            "type": "Content",
                            "content": content,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::ToolCallStart {
                        tool,
                        arguments,
                        round,
                        call_id,
                        started_at_ms,
                    } => {
                        had_tool_activity = true;
                        let adjusted_round = offset_tool_round(*round, round_offset);
                        if let Some(r) = adjusted_round {
                            max_seen_round = max_seen_round.max(r);
                            let r_u32 = u32::try_from(r).unwrap_or(u32::MAX);
                            if r_u32 > pending_round {
                                pending_round = r_u32;
                            }
                            pending_state.current_round = pending_state.current_round.max(r_u32);
                        }
                        attachment_collector.record_tool_start_with_id(
                            tool,
                            call_id.as_deref(),
                            arguments,
                        );
                        // Pending snapshot: register the call so a restored
                        // bubble shows the tool process (result arrives on End).
                        pending_state.push_tool_call(json!({
                            "name": tool,
                            "id": call_id.clone().unwrap_or_default(),
                            "arguments": arguments,
                            "result": serde_json::Value::Null,
                            "round": adjusted_round.unwrap_or(pending_round as usize),
                            "startedAt": started_at_ms,
                        }));
                        save_pending_now(&pending_state);
                        let mut json = json!({
                            "type": "ToolCallStart",
                            "tool": tool,
                            "arguments": arguments,
                            "sessionId": session_id,
                        });
                        if let Some(r) = adjusted_round {
                            json["round"] = json!(r);
                        }
                        if let Some(cid) = call_id {
                            json["callId"] = json!(cid);
                        }
                        if let Some(ts) = started_at_ms {
                            json["startedAtMs"] = json!(ts);
                        }
                        json
                    }
                    AgentEvent::ToolOutputDelta {
                        call_id,
                        tool,
                        stream,
                        chunk,
                        round,
                    } => {
                        let adjusted_round = offset_tool_round(*round, round_offset);
                        let mut json = json!({
                            "type": "ToolOutputDelta",
                            "callId": call_id,
                            "tool": tool,
                            "stream": stream,
                            "chunk": chunk,
                            "sessionId": session_id,
                        });
                        if let Some(r) = adjusted_round {
                            json["round"] = json!(r);
                        }
                        json
                    }
                    AgentEvent::ToolCallEnd {
                        tool,
                        result,
                        success,
                        round,
                        call_id,
                        duration_ms,
                    } => {
                        let adjusted_round = offset_tool_round(*round, round_offset);
                        if let Some(r) = adjusted_round {
                            max_seen_round = max_seen_round.max(r);
                        }
                        attachment_collector.record_tool_end_with_id(
                            tool,
                            call_id.as_deref(),
                            result,
                            *success,
                        );
                        pending_state.complete_tool_call_with_meta(
                            tool,
                            adjusted_round.map(|r| r as u32),
                            call_id.as_deref(),
                            *duration_ms,
                            &json!(result),
                            *success,
                        );
                        save_pending_now(&pending_state);
                        let mut json = json!({
                            "type": "ToolCallEnd",
                            "tool": tool,
                            "result": result,
                            "success": success,
                            "sessionId": session_id,
                        });
                        if let Some(r) = adjusted_round {
                            json["round"] = json!(r);
                        }
                        if let Some(cid) = call_id {
                            json["callId"] = json!(cid);
                        }
                        if let Some(ms) = duration_ms {
                            json["durationMs"] = json!(ms);
                        }
                        json
                    }
                    AgentEvent::Error { message } => {
                        json!({
                            "type": "Error",
                            "message": message,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Intent {
                        category,
                        display_name,
                        confidence,
                        keywords,
                    } => {
                        json!({
                            "type": "Intent",
                            "category": category,
                            "displayName": display_name,
                            "confidence": confidence,
                            "keywords": keywords,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Plan { step, stage } => {
                        json!({
                            "type": "Plan",
                            "step": step,
                            "stage": stage,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::IntermediateEnd => {
                        // Intermediate end - for multi-round tool calling
                        // This indicates the current round is complete but more processing is coming
                        // Send this to frontend but don't exit the loop
                        pending_state.rotate_round(pending_round);
                        pending_round += 1;
                        save_pending_now(&pending_state);
                        tracing::debug!(
                            "*** Sending IntermediateEnd event (round {}) ***",
                            event_count
                        );
                        json!({
                            "type": "intermediate_end",
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::TransientIntermediateEnd => {
                        pending_state.discard_transient_content();
                        save_pending_now(&pending_state);
                        tracing::debug!(
                            "*** Sending transient intermediate_end event (event {}) ***",
                            event_count
                        );
                        json!({
                            "type": "intermediate_end",
                            "transient": true,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::End {
                        prompt_tokens,
                        system_prompt_tokens,
                        tool_tokens,
                        goal_status,
                        end_reason,
                    } => {
                        // === Context Summarization & Bounded Mid-Turn Auto-Resume ===
                        // Trigger on the normal 60% threshold OR on actual
                        // history truncation — the latter is the only signal
                        // that works when prompt/tool overhead makes the 60%
                        // of-window mark unreachable (2026-10-30).
                        let (truncation_snapshot, force_budget_recover) = match state
                            .agents
                            .session_manager
                            .get_agent_llm(&session_id)
                            .await
                        {
                            Some(llm) => (
                                llm.take_truncation_snapshot(),
                                // One auto-recover already failed in-turn: force
                                // digest even when usage_known=false / meter is 0
                                // (T4 hard_budget → no_tools follow-ups).
                                llm.take_hard_budget_auto_recover_exhausted(),
                            ),
                            None => (None, false),
                        };
                        let history_truncated = truncation_snapshot
                            .as_ref()
                            .is_some_and(|s| s.has_truncation());
                        // Meter kinds:
                        // - Some(plausible) → bill-first gate
                        // - None (usage omitted) + truncated → still compact
                        // - Some(0/MAX) → never compact (corrupt ≠ missing),
                        //   EXCEPT force_budget_recover after exhausted auto-recover
                        let pt_for_summary: Option<Option<u32>> = match prompt_tokens {
                            Some(pt) if neomind_core::plausible_prompt_token_meter(*pt) => {
                                Some(Some(*pt))
                            }
                            Some(pt) if force_budget_recover => {
                                tracing::info!(
                                    session_id = %session_id,
                                    prompt_tokens = pt,
                                    truncated = history_truncated,
                                    "Summarization spawn with unavailable meter after hard-budget recover"
                                );
                                Some(None)
                            }
                            Some(pt) => {
                                tracing::info!(
                                    session_id = %session_id,
                                    prompt_tokens = pt,
                                    truncated = history_truncated,
                                    "Skipping summarization spawn: corrupt prompt_tokens meter"
                                );
                                None
                            }
                            None if history_truncated || force_budget_recover => Some(None),
                            None => None,
                        };

                        let mut inline_compaction_attempted = false;
                        let mut end_reason_override: Option<
                            neomind_agent::agent::task_continuity::StreamEndReason,
                        > = None;

                        if should_auto_resume_after_compaction(
                            auto_resume_count,
                            force_budget_recover,
                            history_truncated,
                            had_tool_activity,
                            saw_pending_confirmation,
                            *end_reason,
                            goal_status.as_ref(),
                        ) {
                            // Drain any remaining wrapper items so the prior stream's
                            // inline cancel-sender removal finishes before re-arming.
                            while StreamExt::next(&mut stream).await.is_some() {}

                            if let Err(e) = state
                                .agents
                                .session_manager
                                .persist_history(&session_id)
                                .await
                            {
                                tracing::warn!(
                                    session_id = %session_id,
                                    error = %e,
                                    "Failed to persist history prior to inline auto-compaction"
                                );
                            }

                            if let Some((cancel_guard, mut cancel_rx)) = state
                                .agents
                                .session_manager
                                .arm_stream_cancel_with_kind(&session_id, is_auto_continue)
                                .await
                            {
                                inline_compaction_attempted = true;

                                // Preserve any partial round content cleanly on the UI
                                // while keeping isStreaming active across compaction.
                                pending_state.rotate_round(pending_round);
                                pending_round += 1;
                                save_pending_now(&pending_state);
                                send_stream_or_push(
                                    &tx,
                                    &state,
                                    &session_id,
                                    &mut client_detached,
                                    json!({
                                        "type": "intermediate_end",
                                        "sessionId": session_id,
                                    })
                                    .to_string(),
                                )
                                .await;

                                let (started_tx, started_rx) =
                                    tokio::sync::oneshot::channel::<()>();
                                let notify_session_id = session_id.clone();
                                let notify_tx = tx.clone();
                                let notify_state = state.clone();
                                let notify_detached = client_detached;
                                let notify_task = tokio::spawn(async move {
                                    if started_rx.await.is_ok() {
                                        let event = json!({
                                            "type": "ContextCompacting",
                                            "sessionId": notify_session_id,
                                        })
                                        .to_string();
                                        if notify_detached {
                                            let _ = notify_state.agents.session_push_tx.send(
                                                crate::server::state::SessionPushEvent {
                                                    session_id: notify_session_id,
                                                    json: event,
                                                },
                                            );
                                        } else {
                                            send_spawned_stream_or_push(
                                                &notify_tx,
                                                &notify_state,
                                                &notify_session_id,
                                                event,
                                            )
                                            .await;
                                        }
                                        true
                                    } else {
                                        false
                                    }
                                });

                                let meter = pt_for_summary.flatten();
                                let mut cancelled_during_compact = *cancel_rx.borrow();
                                let sum_result = if cancelled_during_compact {
                                    drop(started_tx);
                                    None
                                } else {
                                    tokio::select! {
                                        res = crate::handlers::summarization::trigger_summarization_with_start_notify(
                                            &session_id,
                                            &state,
                                            meter,
                                            true,
                                            true,
                                            Some(started_tx),
                                        ) => Some(res),
                                        _ = async {
                                            while cancel_rx.changed().await.is_ok() {
                                                if *cancel_rx.borrow() {
                                                    break;
                                                }
                                            }
                                        } => {
                                            cancelled_during_compact = true;
                                            None
                                        }
                                    }
                                };
                                let started_sent = notify_task.await.unwrap_or(false);

                                if cancelled_during_compact {
                                    drop(cancel_guard);
                                    end_reason_override = Some(
                                        neomind_agent::agent::task_continuity::StreamEndReason::Cancelled,
                                    );
                                    if started_sent {
                                        send_stream_or_push(
                                            &tx,
                                            &state,
                                            &session_id,
                                            &mut client_detached,
                                            json!({
                                                "type": "ContextCompacted",
                                                "sessionId": session_id,
                                                "summarizedMessages": 0,
                                            })
                                            .to_string(),
                                        )
                                        .await;
                                    }
                                } else if let Some(res) = sum_result {
                                    match res {
                                        Ok(outcome) => {
                                            if outcome.summarized_messages > 0 || started_sent {
                                                let mut event = json!({
                                                    "type": "ContextCompacted",
                                                    "sessionId": session_id,
                                                    "summarizedMessages": outcome.summarized_messages,
                                                    "fallbackUsed": outcome.fallback_used,
                                                });
                                                if let Some(usage) = outcome.token_usage {
                                                    event["tokenUsage"] = json!(usage);
                                                }
                                                send_stream_or_push(
                                                    &tx,
                                                    &state,
                                                    &session_id,
                                                    &mut client_detached,
                                                    event.to_string(),
                                                )
                                                .await;
                                            }
                                            if outcome.summarized_messages > 0 {
                                                // Clear any leftover truncation-feedback flag from
                                                // Stream 1 before launching Stream 2.
                                                if let Some(llm) = state
                                                    .agents
                                                    .session_manager
                                                    .get_agent_llm(&session_id)
                                                    .await
                                                {
                                                    let _ = llm.take_history_window_dropped_latest_feedback();
                                                }
                                                match state
                                                    .agents
                                                    .session_manager
                                                    .resume_message_events_after_compaction(
                                                        &session_id,
                                                        cancel_guard,
                                                        cancel_rx,
                                                    )
                                                    .await
                                                {
                                                    Ok(resumed_stream) => {
                                                        auto_resume_count =
                                                            auto_resume_count.saturating_add(1);
                                                        round_offset = max_seen_round
                                                            .max(pending_round.saturating_sub(1)
                                                                as usize);
                                                        stream = resumed_stream;
                                                        tracing::info!(
                                                            session_id = %session_id,
                                                            summarized = outcome.summarized_messages,
                                                            auto_resume_count,
                                                            round_offset,
                                                            "Auto-resuming ReAct turn after inline compaction"
                                                        );
                                                        continue;
                                                    }
                                                    Err(e) => {
                                                        tracing::warn!(
                                                            session_id = %session_id,
                                                            error = %e,
                                                            "Failed to resume ReAct turn after inline compaction"
                                                        );
                                                    }
                                                }
                                            } else {
                                                drop(cancel_guard);
                                            }
                                        }
                                        Err(e) => {
                                            drop(cancel_guard);
                                            tracing::warn!(
                                                session_id = %session_id,
                                                error = %e,
                                                "Inline auto-compaction failed before ReAct resume"
                                            );
                                            if started_sent {
                                                send_stream_or_push(
                                                    &tx,
                                                    &state,
                                                    &session_id,
                                                    &mut client_detached,
                                                    json!({
                                                        "type": "ContextCompacted",
                                                        "sessionId": session_id,
                                                        "summarizedMessages": 0,
                                                        "failed": true,
                                                    })
                                                    .to_string(),
                                                )
                                                .await;
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // P0.3: Delete pending state on successful completion
                        let _ = session_store
                            .delete_pending_stream_if_turn(&session_id, &stream_turn_id);

                        // Background chat memory extraction — the main web UI
                        // streams over THIS path, not the HTTP handler; without
                        // this spawn the feature only served API callers.
                        {
                            let ext_state = state.clone();
                            let ext_session = session_id.clone();
                            let ext_user = pending_state.user_message.clone();
                            let ext_reply = pending_state.content.clone();
                            tokio::spawn(async move {
                                ext_state
                                    .agents
                                    .session_manager
                                    .maybe_extract_memory(&ext_session, &ext_user, &ext_reply)
                                    .await;
                            });
                        }

                        if !inline_compaction_attempted && let Some(meter) = pt_for_summary {
                            let sum_session_id = session_id.clone();
                            let sum_state = state.clone();
                            let summary_tx = tx.clone();
                            let force_summarize = force_budget_recover;
                            tokio::spawn(async move {
                                let (started_tx, started_rx) =
                                    tokio::sync::oneshot::channel::<()>();
                                let notify_session_id = sum_session_id.clone();
                                let notify_tx = summary_tx.clone();
                                let notify_state = sum_state.clone();
                                let notify_task = tokio::spawn(async move {
                                    if started_rx.await.is_ok() {
                                        let event = json!({
                                            "type": "ContextCompacting",
                                            "sessionId": notify_session_id,
                                        })
                                        .to_string();
                                        send_spawned_stream_or_push(
                                            &notify_tx,
                                            &notify_state,
                                            &notify_session_id,
                                            event,
                                        )
                                        .await;
                                        true
                                    } else {
                                        false
                                    }
                                });
                                let result = crate::handlers::summarization::trigger_summarization_with_start_notify(
                                        &sum_session_id,
                                        &sum_state,
                                        meter,
                                        force_summarize,
                                        history_truncated || force_summarize,
                                        Some(started_tx),
                                    )
                                    .await;
                                let started_sent = notify_task.await.unwrap_or(false);
                                match result {
                                    Ok(outcome)
                                        if outcome.summarized_messages > 0 || started_sent =>
                                    {
                                        let mut event = json!({
                                            "type": "ContextCompacted",
                                            "sessionId": sum_session_id,
                                            "summarizedMessages": outcome.summarized_messages,
                                            "fallbackUsed": outcome.fallback_used,
                                        });
                                        if let Some(usage) = outcome.token_usage {
                                            event["tokenUsage"] = json!(usage);
                                        }
                                        send_spawned_stream_or_push(
                                            &summary_tx,
                                            &sum_state,
                                            &sum_session_id,
                                            event.to_string(),
                                        )
                                        .await;
                                    }
                                    Ok(_) => {}
                                    Err(e) => {
                                        tracing::warn!("Background summarization failed: {}", e);
                                        if started_sent {
                                            let event = json!({
                                                "type": "ContextCompacted",
                                                "sessionId": sum_session_id,
                                                "summarizedMessages": 0,
                                                "failed": true,
                                            })
                                            .to_string();
                                            send_spawned_stream_or_push(
                                                &summary_tx,
                                                &sum_state,
                                                &sum_session_id,
                                                event,
                                            )
                                            .await;
                                        }
                                    }
                                }
                            });
                        }

                        tracing::info!("*** Sending End event (total events: {}) ***", event_count);
                        end_event_sent = true;
                        let mut end_json = json!({
                            "type": "end",
                            "sessionId": session_id,
                            // True when any request attempt in this turn dropped
                            // history (sticky last-omit; later zero-drop requests
                            // must not clear the tip — S1).
                            "historyTruncated": history_truncated,
                        });
                        // Context meter denominator: the session model's real
                        // window. Shared by the tip (same-attempt omit usage)
                        // and the ring (last-request usage).
                        let max_ctx = match state
                            .agents
                            .session_manager
                            .get_agent_llm(&session_id)
                            .await
                        {
                            Some(llm) => llm.max_context_length().await,
                            None => 0,
                        };
                        if let Some(snap) =
                            truncation_snapshot.as_ref().filter(|s| s.has_truncation())
                        {
                            let mut trunc = json!({
                                "outerDropped": snap.outer_dropped,
                                "innerDropped": snap.inner_dropped,
                                "droppedMessages": snap.total_dropped(),
                                "estimatedBefore": snap.estimated_before,
                                "measuredPromptTokens": snap.measured_prompt_tokens,
                            });
                            // Same-attempt tip ratio: only from the omit
                            // snapshot's measured tokens — never the later
                            // untruncated request's endUsage (would mix 50%+7
                            // with 70%+0 into "70% + 7 msgs").
                            if let Some(measured) = snap
                                .measured_prompt_tokens
                                .filter(|pt| neomind_core::plausible_prompt_token_meter(*pt))
                                && max_ctx > 0
                            {
                                let tip_ratio =
                                    (measured as f64 / max_ctx as f64 * 1000.0).round() / 1000.0;
                                trunc["usageRatio"] = json!(tip_ratio);
                            }
                            end_json["truncation"] = trunc;
                        }
                        // Compact gate above keeps invalid meters as Some(0/MAX);
                        // the UI ring must not — omit tokenUsage for implausible.
                        if let Some(pt) = prompt_tokens
                            .as_ref()
                            .copied()
                            .filter(|pt| neomind_core::plausible_prompt_token_meter(*pt))
                        {
                            let ratio = if max_ctx > 0 {
                                (pt as f64 / max_ctx as f64 * 1000.0).round() / 1000.0
                            } else {
                                0.0
                            };
                            end_json["tokenUsage"] = json!({
                                "promptTokens": pt,
                                "systemPromptTokens": system_prompt_tokens,
                                "toolTokens": tool_tokens,
                                "maxContextTokens": max_ctx,
                                "usageRatio": ratio,
                            });
                        }
                        // System-judged goal status (evidence only — not model NL).
                        if let Some(gs) = goal_status {
                            end_json["goalStatus"] = serde_json::to_value(gs)
                                .unwrap_or_else(|_| json!({"status": "incomplete"}));
                        }
                        if let Some(reason) = end_reason_override.or(*end_reason) {
                            end_json["endReason"] = json!(reason.as_str());
                        }
                        if is_auto_continue {
                            end_json["isAutoContinue"] = json!(true);
                        }
                        // Finalize verified reply attachments (media / cards / chips),
                        // persist on the last assistant message, and attach to End frame.
                        // Dedupe images only against final markdown `pending_state.content`:
                        // intermediate `round_contents` render as plain text inside the
                        // collapsible TurnTimeline, never as <img> elements.
                        let collector = std::mem::take(&mut attachment_collector);
                        if !collector.is_empty() {
                            let finalized = super::chat_attachments::finalize_turn_attachments(
                                &state,
                                collector,
                                &pending_state.content,
                            )
                            .await;
                            if !finalized.is_empty() {
                                let att_values: Vec<serde_json::Value> = finalized
                                    .iter()
                                    .filter_map(|a| serde_json::to_value(a).ok())
                                    .collect();
                                if !att_values.is_empty() {
                                    match state
                                        .agents
                                        .session_manager
                                        .attach_attachments_to_last_assistant(
                                            &session_id,
                                            att_values.clone(),
                                        )
                                        .await
                                    {
                                        Ok(true) => history_persisted_with_attachments = true,
                                        Ok(false) => {}
                                        Err(e) => {
                                            tracing::warn!(
                                                session_id = %session_id,
                                                error = %e,
                                                "Failed to persist reply attachments"
                                            );
                                        }
                                    }
                                    end_json["attachments"] = json!(att_values);
                                }
                            }
                        }
                        end_json
                    }
                    AgentEvent::ContextUsage {
                        prompt_tokens,
                        system_prompt_tokens,
                        tool_tokens,
                        max_context_tokens,
                    } => json!({
                        "type": "ContextUsage", "sessionId": session_id,
                        "tokenUsage": {"promptTokens":prompt_tokens, "systemPromptTokens":system_prompt_tokens,
                            "toolTokens":tool_tokens, "maxContextTokens":max_context_tokens},
                    }),
                    AgentEvent::SystemNote { note } => {
                        json!({
                            "type": "SystemNote",
                            "note": note,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::AuthorizeConfirmRequest {
                        request_id,
                        prior_operation_id,
                        write_fingerprint,
                        tool_name,
                        target,
                        valid_until_ms,
                    } => {
                        saw_pending_confirmation = true;
                        let mut json = json!({
                            "type": "AuthorizeConfirmRequest",
                            "requestId": request_id,
                            "priorOperationId": prior_operation_id,
                            "writeFingerprint": write_fingerprint,
                            "toolName": tool_name,
                            "validUntilMs": valid_until_ms,
                            "sessionId": session_id,
                        });
                        if let Some(t) = target {
                            json["target"] = json!(t);
                        }
                        json
                    }
                    AgentEvent::AuthorizeConfirmRemoved { request_id, reason } => {
                        json!({
                            "type": "AuthorizeConfirmRemoved",
                            "requestId": request_id,
                            "reason": reason,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::BulkDeleteConfirmRequest {
                        action_id,
                        domain,
                        targets,
                        message,
                    } => {
                        saw_pending_confirmation = true;
                        json!({
                            "type": "BulkDeleteConfirmRequest",
                            "actionId": action_id,
                            "domain": domain,
                            "targets": targets,
                            "message": message,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::BulkDeleteConfirmCleared { action_id, reason } => {
                        json!({
                            "type": "BulkDeleteConfirmCleared",
                            "actionId": action_id,
                            "reason": reason,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Progress {
                        message,
                        stage,
                        elapsed_ms,
                        ..
                    } => {
                        if last_pending_save.elapsed() >= std::time::Duration::from_secs(15) {
                            pending_state.touch();
                            save_pending_now(&pending_state);
                            last_pending_save = std::time::Instant::now();
                        }
                        let elapsed = elapsed_ms
                            .unwrap_or_else(|| stream_start.elapsed().as_millis() as u64)
                            / 1000;
                        let remaining = max_duration_secs.saturating_sub(elapsed);
                        tracing::debug!(
                            "Sending Progress event: {} ({})",
                            message,
                            stage.as_deref().unwrap_or("unknown")
                        );
                        json!({
                            "type": "Progress",
                            "message": message,
                            "stage": stage,
                            "elapsed": elapsed,
                            "remainingTime": remaining,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Heartbeat { timestamp } => {
                        if last_pending_save.elapsed() >= std::time::Duration::from_secs(15) {
                            pending_state.touch();
                            save_pending_now(&pending_state);
                            last_pending_save = std::time::Instant::now();
                        }
                        json!({
                            "type": "Heartbeat",
                            "timestamp": timestamp,
                            "sessionId": session_id,
                        })
                    }
                    AgentEvent::Warning { message } => {
                        let elapsed = stream_start.elapsed().as_secs();
                        let remaining = max_duration_secs.saturating_sub(elapsed);
                        tracing::debug!("Sending Warning event: {}", message);
                        json!({
                            "type": "Warning",
                            "message": message,
                            "elapsed": elapsed,
                            "remainingTime": remaining,
                            "sessionId": session_id,
                        })
                    }
                };

                let stream_event = StreamEvent {
                    json: event_json.to_string(),
                };

                // Forward detached stream events onto session_push_tx so a reconnected
                // WebSocket client receives live progress without waiting for /pending polling.
                if !client_detached && tx.send(stream_event.clone()).await.is_err() {
                    tracing::info!(
                        session_id,
                        "Stream client detached — forwarding live stream events to reconnected clients and continuing to completion"
                    );
                    client_detached = true;
                }
                if client_detached {
                    let _ =
                        state
                            .agents
                            .session_push_tx
                            .send(crate::server::state::SessionPushEvent {
                                session_id: session_id.clone(),
                                json: stream_event.json,
                            });
                }

                // If this was the End event, exit the loop
                // (IntermediateEnd does NOT exit the loop - more events are coming)
                if matches!(event, AgentEvent::End { .. }) {
                    break;
                }
            }
            Ok(None) => {
                // Stream ended naturally
                tracing::debug!("Stream ended naturally (total events: {})", event_count);
                let _ = session_store.delete_pending_stream_if_turn(&session_id, &stream_turn_id);
                // Send End event if not already sent
                if !end_event_sent {
                    let mut end_json = json!({
                        "type": "end",
                        "sessionId": session_id,
                    });
                    if is_auto_continue {
                        end_json["isAutoContinue"] = json!(true);
                    }
                    let end_json = end_json.to_string();
                    if !client_detached
                        && tx
                            .send(StreamEvent {
                                json: end_json.clone(),
                            })
                            .await
                            .is_err()
                    {
                        client_detached = true;
                    }
                    if client_detached {
                        let _ = state.agents.session_push_tx.send(
                            crate::server::state::SessionPushEvent {
                                session_id: session_id.clone(),
                                json: end_json,
                            },
                        );
                    }
                }
                break;
            }
            Err(_) => {
                // Timeout occurred - CRITICAL: clean up pending state to prevent memory leak
                tracing::warn!(
                    "Stream timeout after {:?} - cleaning up pending state",
                    stream_timeout
                );
                let _ = session_store.delete_pending_stream_if_turn(&session_id, &stream_turn_id);

                // Do NOT session-wide abandon here: that would clear sibling
                // streams' Running leases. Owner-scoped StreamLeaseGuard fires
                // when this function returns and drops `stream`.

                let timeout_json = json!({
                    "type": "Error",
                    "message": "Stream timeout: response took too long",
                    "sessionId": session_id,
                })
                .to_string();
                if !client_detached
                    && tx
                        .send(StreamEvent {
                            json: timeout_json.clone(),
                        })
                        .await
                        .is_err()
                {
                    client_detached = true;
                }
                if client_detached {
                    let _ =
                        state
                            .agents
                            .session_push_tx
                            .send(crate::server::state::SessionPushEvent {
                                session_id: session_id.clone(),
                                json: timeout_json,
                            });
                }
                // Send end event after timeout
                if !end_event_sent {
                    let mut end_json = json!({
                        "type": "end",
                        "sessionId": session_id,
                    });
                    if is_auto_continue {
                        end_json["isAutoContinue"] = json!(true);
                    }
                    let end_json = end_json.to_string();
                    if !client_detached
                        && tx
                            .send(StreamEvent {
                                json: end_json.clone(),
                            })
                            .await
                            .is_err()
                    {
                        client_detached = true;
                    }
                    if client_detached {
                        let _ = state.agents.session_push_tx.send(
                            crate::server::state::SessionPushEvent {
                                session_id: session_id.clone(),
                                json: end_json,
                            },
                        );
                    }
                }
                break;
            }
        }
    }

    // Persist history after stream completes (skip duplicate write if
    // attach_attachments_to_last_assistant already persisted on End).
    if !history_persisted_with_attachments
        && let Err(e) = state
            .agents
            .session_manager
            .persist_history(&session_id)
            .await
    {
        tracing::warn!(category = "session", error = %e, "Failed to persist history");
    }

    // Release the stream & its CancelSenderGuard before checking for background
    // tasks that completed while this turn was finishing.
    drop(stream);
    if !state.shutdown_token.is_cancelled()
        && !state
            .agents
            .session_manager
            .task_manager()
            .is_auto_wake_suppressed(&session_id)
        && state
            .agents
            .session_manager
            .task_manager()
            .has_unconsumed_completions(&session_id)
    {
        schedule_idle_auto_wake(state, session_id);
    }
}

#[inline]
fn should_forward_auto_continue_event(preempted: &std::sync::atomic::AtomicBool) -> bool {
    !preempted.load(std::sync::atomic::Ordering::Acquire)
}

/// Coalesce per-session idle auto-wake triggers over a short settle window
/// (250ms normally, or up to 1500ms in 250ms slices while sibling background
/// tasks remain running) and headlessly resume the session when it is idle.
fn schedule_idle_auto_wake(state: super::ServerState, session_id: String) {
    {
        let mut pending = state
            .agents
            .bg_wake_pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !pending.insert(session_id.clone()) {
            return;
        }
    }

    tokio::spawn(async move {
        let task_manager = state.agents.session_manager.task_manager();
        let has_sibling_running = !task_manager.list_running(&session_id).is_empty();
        if has_sibling_running {
            for _tick in 0..6 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if state.shutdown_token.is_cancelled()
                    || task_manager.list_running(&session_id).is_empty()
                {
                    break;
                }
            }
        } else {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        {
            let mut pending = state
                .agents
                .bg_wake_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            pending.remove(&session_id);
        }

        if state.shutdown_token.is_cancelled() {
            return;
        }
        let manager = state.agents.session_manager.clone();
        if manager.is_session_streaming(&session_id).await
            || manager.task_manager().is_auto_wake_suppressed(&session_id)
            || !manager
                .task_manager()
                .has_unconsumed_completions(&session_id)
        {
            return;
        }

        match manager
            .continue_after_background_tasks_tracked(&session_id)
            .await
        {
            Ok(Some((task_ids, stream, preempted))) => {
                let start_frame = json!({
                    "type": "auto_continue_start",
                    "sessionId": session_id,
                    "taskIds": task_ids,
                })
                .to_string();
                let _ = state
                    .agents
                    .session_push_tx
                    .send(crate::server::state::SessionPushEvent {
                        session_id: session_id.clone(),
                        json: start_frame,
                    });

                let (fwd_tx, mut fwd_rx) = mpsc::channel::<StreamEvent>(100);
                let push_tx = state.agents.session_push_tx.clone();
                let push_sid = session_id.clone();
                let fwd_preempted = preempted.clone();
                tokio::spawn(async move {
                    while let Some(ev) = fwd_rx.recv().await {
                        if !should_forward_auto_continue_event(&fwd_preempted) {
                            continue;
                        }
                        let _ = push_tx.send(crate::server::state::SessionPushEvent {
                            session_id: push_sid.clone(),
                            json: ev.json,
                        });
                    }
                });

                process_stream_to_channel(stream, session_id, String::new(), true, fwd_tx, state)
                    .await;
            }
            Ok(None) => {}
            Err(e) => {
                tracing::debug!(
                    session_id = %session_id,
                    error = %e,
                    "Idle auto-wake could not start turn (budget refunded & completions requeued)"
                );
            }
        }
    });
}

/// Spawn the server-wide coordinator forwarding background shell task updates
/// to `AgentState::session_push_tx` and triggering idle auto-continuations.
pub fn spawn_background_task_coordinator(state: ServerState) {
    use neomind_agent::toolkit::shell::BackgroundTaskEvent;
    let tm = state.agents.session_manager.task_manager();
    tm.cleanup_orphaned_tasks_on_startup();
    let mut rx = tm.subscribe();
    let shutdown_token = state.shutdown_token.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = shutdown_token.cancelled() => {
                    state.agents.session_manager.task_manager().stop_all().await;
                    break;
                }
                res = rx.recv() => {
                    match res {
                        Ok(BackgroundTaskEvent::Updated(snapshot)) => {
                            let frame = json!({
                                "type": "bg_task_update",
                                "sessionId": snapshot.session_id,
                                "task": snapshot,
                            })
                            .to_string();
                            let _ = state.agents.session_push_tx.send(
                                crate::server::state::SessionPushEvent {
                                    session_id: snapshot.session_id,
                                    json: frame,
                                },
                            );
                        }
                        Ok(BackgroundTaskEvent::ReadyForAutoWake { session_id, .. }) => {
                            if !state
                                .agents
                                .session_manager
                                .task_manager()
                                .is_auto_wake_suppressed(&session_id)
                            {
                                schedule_idle_auto_wake(state.clone(), session_id);
                            }
                        }
                        Ok(BackgroundTaskEvent::AutoWakeDeferred { session_id, task_ids }) => {
                            let frame = json!({
                                "type": "auto_continue_deferred",
                                "sessionId": session_id,
                                "taskIds": task_ids,
                            })
                            .to_string();
                            let _ = state.agents.session_push_tx.send(
                                crate::server::state::SessionPushEvent {
                                    session_id,
                                    json: frame,
                                },
                            );
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                            tracing::warn!(
                                skipped,
                                "Background task coordinator lagged; scanning sessions with unconsumed completions"
                            );
                            let pending_sids = state
                                .agents
                                .session_manager
                                .task_manager()
                                .sessions_with_unconsumed_completions();
                            for sid in pending_sids {
                                schedule_idle_auto_wake(state.clone(), sid);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });
}

async fn send_running_bg_tasks_snapshot(
    socket: &mut WebSocket,
    session_id: &str,
    state: &ServerState,
) {
    let tasks = state
        .agents
        .session_manager
        .task_manager()
        .list_running(session_id);
    let msg = json!({
        "type": "bg_tasks_snapshot",
        "sessionId": session_id,
        "tasks": tasks,
    })
    .to_string();
    let _ = socket.send(AxumMessage::Text(msg)).await;
}
use crate::models::{
    ChatRequest, ChatResponse, CreateSessionRequest, ErrorResponse, common::ApiResponse,
    pagination::Pagination,
};

use super::ServerState;

/// Heartbeat interval for WebSocket connections (seconds)
const HEARTBEAT_INTERVAL_SECS: u64 = 30;

/// Create the session's pending-stream snapshot at FRAME RECEIPT — before
/// the awaited stream-creation chain (backend reconfig, memory snapshot
/// load, decision pipeline, first LLM request) that precedes
/// `process_stream_to_channel`. That function's own snapshot comes too late
/// for a client that remounts right after sending (the welcome-page send
/// navigates /chat → /chat/:id and polls /sessions/:id/pending within
/// ~300ms): `hasPending: false` read as "turn already finished" killed the
/// client's optimistic spinner, leaving an empty reply area for the whole
/// model-load window (2026-10-19: "ai回复UI为空需要刷新页面才看得到正在回复中").
///
/// Create-if-absent: an existing snapshot belongs to a live turn on this
/// session — overwriting it would reset the recovery view mid-turn. Callers
/// whose stream creation FAILS must delete the snapshot themselves (the
/// non-streaming fallback never runs `process_stream_to_channel`'s
/// end-of-turn cleanup); the "already being generated" rejection keeps the
/// live turn's snapshot as-is.
fn create_initial_pending_snapshot(
    state: &super::ServerState,
    session_id: &str,
    user_message: &str,
) -> Option<String> {
    let session_store = state.agents.session_manager.session_store();
    if matches!(
        session_store.get_pending_stream(session_id),
        Ok(Some(ref existing)) if !existing.is_stale()
    ) {
        return None;
    }
    let provisional_turn_id = format!("pending-{}", uuid::Uuid::new_v4());
    let mut pending_state =
        PendingStreamState::new(session_id.to_string(), user_message.to_string());
    pending_state.turn_id = Some(provisional_turn_id.clone());
    if let Err(e) = session_store.save_pending_stream(&pending_state) {
        tracing::warn!(error = %e, session_id, "Failed to save frame-receipt pending stream state");
        return None;
    }
    Some(provisional_turn_id)
}

/// Session list item.
#[derive(Debug, Clone, Serialize)]
pub struct SessionListItem {
    pub id: String,
    pub message_count: usize,
    pub created_at: String,
}

/// Create a new session.
///
/// Body is optional for backward compatibility — older callers POST with no
/// body and get the default-config session. Newer callers may send
/// `{"config": { ...AgentConfig }}` (legacy field, kept for compat) or the
/// more granular patch form understood by `CreateSessionRequest`/`ChatRequest`
/// to override per-session fields like `system_prompt`.
#[utoipa::path(
    post,
    path = "/api/sessions",
    tag = "sessions",
    request_body = CreateSessionRequest,
    responses(
        (status = 200, description = "Chat session created"),
    )
)]
pub async fn create_session_handler(
    State(state): State<ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    body: Option<Json<Option<CreateSessionRequest>>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    // Unwrap the doubly-optional body: outer Option = "was there a body at
    // all", inner Option = "did the body parse to a real struct". Either
    // layer being None means "no override requested" → fall back to default.
    let req = body.and_then(|Json(b)| b);

    let (session_patch, legacy_cfg) = match req {
        Some(r) => (r.session_config, r.config),
        None => (None, None),
    };

    let session_id = match session_patch {
        Some(patch) => {
            // Preferred path: `sessionConfig` patch (systemPromptSuffix /
            // allowedTools / …) merged on top of the platform default.
            state
                .agents
                .session_manager
                .create_session_with_options(patch.into())
                .await
                .map_err(|e| ErrorResponse::with_message(e.to_string()))?
        }
        None => match legacy_cfg {
            Some(cfg) => {
                // Legacy `config: AgentConfig` path — full struct. Translate to
                // options patch (only the four commonly-overridden fields flow
                // through; the rest of AgentConfig stays at platform default).
                let opts = neomind_agent::CreateSessionOptions {
                    system_prompt: Some(cfg.system_prompt),
                    temperature: Some(cfg.temperature),
                    model: Some(cfg.model),
                    enable_tools: Some(cfg.enable_tools),
                    ..Default::default()
                };
                state
                    .agents
                    .session_manager
                    .create_session_with_options(opts)
                    .await
                    .map_err(|e| ErrorResponse::with_message(e.to_string()))?
            }
            None => state
                .agents
                .session_manager
                .create_session()
                .await
                .map_err(|e| ErrorResponse::with_message(e.to_string()))?,
        },
    };

    state
        .agents
        .session_manager
        .set_session_owner(&session_id, &rest_principal(user.as_deref()));

    Ok(Json(ApiResponse::success(json!({
        "sessionId": session_id,
    }))))
}

/// Query parameters for listing sessions with pagination.
#[derive(Debug, Deserialize)]
pub struct ListSessionsQuery {
    /// Page number (1-indexed)
    #[serde(default = "default_page")]
    pub page: u32,
    /// Page size
    #[serde(default = "default_page_size")]
    pub page_size: u32,
}

fn default_page() -> u32 {
    1
}
fn default_page_size() -> u32 {
    20
}

/// List all sessions with pagination.
///
/// Performance optimization: Uses lightweight session info (without message count/preview)
/// to avoid N+1 database queries. For detailed session info, use individual session endpoints.
#[utoipa::path(
    get,
    path = "/api/sessions",
    tag = "sessions",
    params(
        ("page" = Option<u32>, Query, description = "1-indexed page"),
        ("page_size" = Option<u32>, Query, description = "Items per page"),
    ),
    responses(
        (status = 200, description = "Chat sessions"),
    )
)]
pub async fn list_sessions_handler(
    State(state): State<ServerState>,
    Query(query): Query<ListSessionsQuery>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<Vec<serde_json::Value>>>, ErrorResponse> {
    let pagination = Pagination {
        page: query.page.max(1),
        page_size: query.page_size.clamp(1, 100),
    };

    // Use lightweight version to avoid loading message count/preview for every session
    let principal = rest_principal(user.as_deref());
    let all_sessions: Vec<_> = state
        .agents
        .session_manager
        .list_sessions_with_info_light()
        .await
        .into_iter()
        .filter(|s| {
            session_visible_to_principal(&state.agents.session_manager, &s.session_id, &principal)
        })
        .collect();
    let total_count = all_sessions.len() as u32;

    // Calculate pagination
    let offset = pagination.offset();
    let limit = pagination.limit();
    let paginated_sessions: Vec<serde_json::Value> = all_sessions
        .into_iter()
        .skip(offset as usize)
        .take(limit as usize)
        .map(|s| json!(s))
        .collect();

    let meta = pagination.meta(total_count);

    Ok(Json(ApiResponse::paginated(paginated_sessions, meta)))
}

/// Get session info.
#[utoipa::path(
    get,
    path = "/api/sessions/{id}",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    responses(
        (status = 200, description = "One chat session"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_session_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    let agent = state
        .agents
        .session_manager
        .get_session(&id)
        .await
        .map_err(|_| ErrorResponse::not_found("Session"))?;

    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }

    Ok(Json(ApiResponse::success(json!({
        "sessionId": id,
        "state": agent.state().await,
        "isCompacting": state.agents.session_manager.is_compacting(&id),
    }))))
}

/// Query parameters for paging session history (backward-compatible:
/// absent params return the full history).
#[derive(Debug, Deserialize)]
pub struct HistoryQuery {
    /// Page size — returns the most recent `limit` messages ending at `before`.
    pub limit: Option<u32>,
    /// Exclusive end index (0-based, chronological) into the full history.
    pub before: Option<u32>,
}

/// Slice a full history for pagination: with `limit`, the most recent
/// `limit` messages ending at exclusive index `before` (default: end).
/// Returns the slice (chronological) and whether older messages remain.
///
/// Fragment guard: an assistant turn is stored as several adjacent records
/// (thinking+tools, tool results, content-only). A page boundary inside such
/// a group would render a broken partial turn until the next full reload —
/// the start walks back to the last user message (bounded so a pathological
/// all-assistant history cannot degenerate into a full scan).
/// Same pagination contract as [`slice_history`], over the persisted
/// client form (image references instead of base64).
fn slice_session_history(
    history: &[neomind_storage::SessionMessage],
    limit: Option<u32>,
    before: Option<u32>,
) -> (Vec<neomind_storage::SessionMessage>, bool) {
    let total = history.len();
    let Some(limit) = limit.filter(|l| *l > 0) else {
        return (history.to_vec(), false);
    };
    let end = before.map_or(total, |b| (b as usize).min(total));
    let mut start = end.saturating_sub(limit as usize);
    let floor = start.saturating_sub(50);
    while start > floor && !history[start].role.eq_ignore_ascii_case("user") {
        start -= 1;
    }
    (history[start..end].to_vec(), start > 0)
}

/// In-memory-form pagination (kept for the unit tests below; the endpoint
/// now serves the persisted client form).
#[cfg_attr(not(test), allow(dead_code))]
fn slice_history(
    history: &[AgentMessage],
    limit: Option<u32>,
    before: Option<u32>,
) -> (Vec<AgentMessage>, bool) {
    let total = history.len();
    let Some(limit) = limit.filter(|l| *l > 0) else {
        return (history.to_vec(), false);
    };
    let end = before.map_or(total, |b| (b as usize).min(total));
    let mut start = end.saturating_sub(limit as usize);
    let floor = start.saturating_sub(50);
    while start > floor && !history[start].role.eq_ignore_ascii_case("user") {
        start -= 1;
    }
    (history[start..end].to_vec(), start > 0)
}

/// Get session history.
///
/// Pagination is opt-in and backward-compatible: with no query params the
/// full history is returned (count == total). With `limit`, the MOST RECENT
/// `limit` messages ending at the exclusive index `before` (default: end of
/// history) are returned, plus `total` and `has_more` so the client can page
/// backwards (`before = total - loaded_so_far`).
#[utoipa::path(
    get,
    path = "/api/sessions/{id}/history",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
        ("limit" = Option<u32>, Query, description = "Page size — most recent N messages ending at `before`"),
        ("before" = Option<u32>, Query, description = "Exclusive end index (0-based, chronological) into the full history; default = end"),
    ),
    responses(
        (status = 200, description = "Message history of a session (paginated slice when `limit` is given)"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_session_history_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    // First check if session exists (get_history returns empty for NotFound)
    let _agent = state
        .agents
        .session_manager
        .get_session(&id)
        .await
        .map_err(|_| ErrorResponse::not_found("Session"))?;

    // Ownership: same first-claim rule as the WS attach path (this read is
    // how a page replays history — it must not outrank the attach guard).
    // NOTE on GET purity: the client-form conversion below persists image
    // payloads to the served /api/images directory (content-hash file
    // names, idempotent re-runs) — a GET that can materialize files it
    // already decided to serve. Accepted: without it, every replay would
    // re-ship megabytes of base64 that the images endpoint exists to avoid.
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }

    // Client form: image payloads become served `/api/images/<file>`
    // references (content-hash persisted, idempotent). The old endpoint
    // returned in-memory base64 data URLs — a photo-heavy session was a
    // multi-megabyte payload per pull.
    let history = state
        .agents
        .session_manager
        .get_history_for_client(&id)
        .await
        .map_err(|e| ErrorResponse::internal(format!("Failed to get history: {}", e)))?;

    let (slice, has_more) = slice_session_history(&history, query.limit, query.before);

    Ok(Json(ApiResponse::success(json!({
        "messages": slice,
        "count": slice.len(),
        "total": history.len(),
        "has_more": has_more,
    }))))
}

/// Delete a session.
#[utoipa::path(
    delete,
    path = "/api/sessions/{id}",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    responses(
        (status = 200, description = "Session and its history deleted"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn delete_session_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    // A deleted session may still be GENERATING server-side (detached
    // delivery) — cancel the turn and drop its pending snapshot, or the
    // sidebar keeps listing a ghost "generating" session and the poll
    // chases a snapshot whose owner no longer exists.
    state.agents.session_manager.cancel_session(&id).await;
    let _ = state
        .agents
        .session_manager
        .session_store()
        .delete_pending_stream(&id);

    state
        .agents
        .session_manager
        .remove_session(&id)
        .await
        .map_err(|e| {
            // Check if it's a NotFound error
            if format!("{}", e).contains("Session:") || format!("{}", e).contains("not found") {
                ErrorResponse::not_found("Session")
            } else {
                // Other error - return the actual message
                ErrorResponse::with_message(e.to_string())
            }
        })?;

    Ok(Json(ApiResponse::success(json!({
        "deleted": true,
        "sessionId": id,
    }))))
}

/// Manually compact a session's context: force a conversation summary now,
/// regardless of the 60% auto threshold. The user-facing counterpart of
/// Claude Code's `/compact` — when the model starts forgetting, the user can
/// do something about it instead of recreating the session.
#[utoipa::path(
    post,
    path = "/api/sessions/{id}/compact",
    responses(
        (status = 200, description = "Compaction result"),
        (status = 500, description = "Compaction failed"),
    )
)]
pub async fn compact_session_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    if state.agents.session_manager.is_streaming(&id).await {
        return Err(ErrorResponse::new(
            "SESSION_STREAMING",
            "Session is currently streaming — wait for the response to finish before compacting",
            axum::http::StatusCode::CONFLICT,
        ));
    }
    // Force mode: threshold and min-message gates bypassed. Do NOT pass
    // u32::MAX as a fake meter — that value poisoned auto-compact logs and
    // was treated as a real occupancy on T4 (2026-11-13).
    let outcome =
        crate::handlers::summarization::trigger_summarization(&id, &state, None, true, false)
            .await
            .map_err(|e| {
                if e == "SESSION_COMPACTING" {
                    ErrorResponse::new(
                        "SESSION_COMPACTING",
                        "Session compaction is already in progress",
                        axum::http::StatusCode::CONFLICT,
                    )
                } else {
                    ErrorResponse::with_message(e)
                }
            })?;

    let mut data = json!({
        "sessionId": id,
        "summarizedMessages": outcome.summarized_messages,
        "newUpToIndex": outcome.new_up_to_index,
        "fallbackUsed": outcome.fallback_used,
    });
    if let Some(usage) = outcome.token_usage {
        data["tokenUsage"] = json!(usage);
    }
    Ok(Json(ApiResponse::success(data)))
}

/// Clear a session's conversation history and reset any stored summary —
/// fresh context, same session id (Claude Code's `/clear`). Distinct from
/// DELETE /api/sessions/:id, which removes the session entirely.
#[utoipa::path(
    post,
    path = "/api/sessions/{id}/clear",
    responses(
        (status = 200, description = "History cleared"),
        (status = 500, description = "Clear failed"),
    )
)]
pub async fn clear_session_history_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    state
        .agents
        .session_manager
        .clear_history(&id)
        .await
        .map_err(|e| ErrorResponse::with_message(e.to_string()))?;

    Ok(Json(ApiResponse::success(json!({
        "sessionId": id,
        "cleared": true,
    }))))
}

/// P0.3: Get pending stream state for a session (for recovery after disconnection).
#[utoipa::path(
    get,
    path = "/api/sessions/{id}/pending",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    responses(
        (status = 200, description = "Pending streamed reply for reconnect recovery"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn get_pending_stream_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    let session_store = state.agents.session_manager.session_store();
    let tm = state.agents.session_manager.task_manager();
    let running_bg_tasks = tm.list_running(&id);
    let auto_wake_suppressed = tm.is_auto_wake_suppressed(&id);
    let is_active = state.agents.session_manager.is_session_streaming(&id).await;

    match session_store
        .get_pending_stream(&id)
        // Same staleness rule as the list endpoint: a >10-minute-old
        // snapshot is hidden from the sidebar's generating indicator, and
        // entering the session must agree — recovering a snapshot the list
        // says doesn't exist left the enter-path spinning on a dead turn.
        .map(|p| p.filter(|p| !p.is_stale()))
    {
        Ok(Some(pending)) => Ok(Json(ApiResponse::success(json!({
            "hasPending": true,
            "isActive": is_active,
            "sessionId": id,
            "userMessage": pending.user_message,
            "isAutoContinue": pending.is_auto_continue,
            "autoWakeSuppressed": auto_wake_suppressed,
            "content": pending.content,
            "thinking": pending.thinking,
            "toolCalls": pending.tool_calls.clone().unwrap_or_default(),
            "roundContents": pending.round_contents.clone().unwrap_or_default(),
            "currentRound": pending.current_round,
            "stage": pending.stage,
            "elapsed": pending.elapsed_secs(),
            "startedAt": pending.started_at,
            "runningBackgroundTasks": running_bg_tasks,
        })))),
        Ok(None) => Ok(Json(ApiResponse::success(json!({
            "hasPending": false,
            "isActive": is_active,
            "sessionId": id,
            "autoWakeSuppressed": auto_wake_suppressed,
            "runningBackgroundTasks": running_bg_tasks,
        })))),
        Err(e) => Err(ErrorResponse::with_message(format!(
            "Failed to check pending stream: {}",
            e
        ))),
    }
}

/// List sessions with an in-flight (pending) generation — for the session
/// list's live "generating" indicator. Stale entries (>10 min without an
/// update — a hard-killed server leaves them behind) are excluded: a
/// spinner that never resolves is worse than no spinner.
#[utoipa::path(
    get,
    path = "/api/sessions/pending",
    tag = "sessions",
    responses(
        (status = 200, description = "Session ids with an in-flight generation"),
    ),
)]
pub async fn list_pending_sessions_handler(
    State(state): State<ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    let store = state.agents.session_manager.session_store();
    let principal = rest_principal(user.as_deref());
    let ids = store
        .get_all_pending_streams()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !p.is_stale())
        .filter(|p| {
            session_visible_to_principal(&state.agents.session_manager, &p.session_id, &principal)
        })
        .map(|p| p.session_id)
        .collect::<Vec<_>>();
    Ok(Json(ApiResponse::success(serde_json::json!({
        "sessionIds": ids,
        "count": ids.len(),
    }))))
}

/// P0.3: Clear pending stream state for a session (user chose to discard).
#[utoipa::path(
    delete,
    path = "/api/sessions/{id}/pending",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    responses(
        (status = 200, description = "Pending stream state cleared"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn clear_pending_stream_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    let session_store = state.agents.session_manager.session_store();

    session_store.delete_pending_stream(&id).map_err(|e| {
        ErrorResponse::with_message(format!("Failed to clear pending stream: {}", e))
    })?;

    Ok(Json(ApiResponse::success(json!({
        "cleared": true,
        "sessionId": id,
    }))))
}

/// Request body for updating session.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct UpdateSessionRequest {
    /// Session title (optional)
    pub title: Option<String>,
}

/// Update a session (e.g., rename).
#[utoipa::path(
    put,
    path = "/api/sessions/{id}",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    request_body = UpdateSessionRequest,
    responses(
        (status = 200, description = "Session (title etc.) updated"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn update_session_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Json(req): Json<UpdateSessionRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    state
        .agents
        .session_manager
        .update_session_title(&id, req.title)
        .await
        .map_err(|e| match e {
            // Missing session is a 404 per the endpoint contract above.
            neomind_core::error::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            other => ErrorResponse::with_message(other.to_string()),
        })?;

    Ok(Json(ApiResponse::success(json!({
        "sessionId": id,
        "updated": true,
    }))))
}

/// Request body for toggling memory.
#[derive(utoipa::ToSchema, Debug, Deserialize)]
pub struct ToggleMemoryRequest {
    /// Whether memory should be enabled
    pub enabled: bool,
}

/// Toggle memory enabled state for a session.
#[utoipa::path(
    put,
    path = "/api/sessions/{id}/memory-toggle",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    request_body = ToggleMemoryRequest,
    responses(
        (status = 200, description = "Memory recording toggled"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn toggle_memory_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Json(req): Json<ToggleMemoryRequest>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    state
        .agents
        .session_manager
        .toggle_memory(&id, req.enabled)
        .await
        .map_err(|e| match e {
            neomind_core::error::Error::NotFound(msg) => ErrorResponse::not_found(msg),
            other => ErrorResponse::with_message(other.to_string()),
        })?;

    Ok(Json(ApiResponse::success(json!({
        "sessionId": id,
        "memoryEnabled": req.enabled,
    }))))
}

/// Clean up invalid sessions (dirty data).
/// Removes sessions that appear in the list but don't have valid data.
#[utoipa::path(
    post,
    path = "/api/sessions/cleanup",
    tag = "sessions",
    responses(
        (status = 200, description = "Expired sessions removed"),
    )
)]
pub async fn cleanup_sessions_handler(
    State(state): State<ServerState>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
) -> Result<Json<ApiResponse<serde_json::Value>>, ErrorResponse> {
    if !user
        .as_deref()
        .is_some_and(|u| u.role == crate::auth_users::UserRole::Admin)
    {
        return Err(ErrorResponse::forbidden(
            "Admin access required to clean up sessions",
        ));
    }
    let cleaned_count = state
        .agents
        .session_manager
        .cleanup_invalid_sessions()
        .await;

    Ok(Json(ApiResponse::success(json!({
        "cleaned": cleaned_count,
        "message": format!("Cleaned up {} invalid session(s)", cleaned_count),
    }))))
}

/// Chat handler (REST).
#[utoipa::path(
    post,
    path = "/api/sessions/{id}/chat",
    tag = "sessions",
    params(
        ("id" = String, Path, description = "Session id"),
    ),
    request_body = ChatRequest,
    responses(
        (status = 200, description = "One-shot (non-streaming) chat turn"),
        (status = 404, description = "Not found"),
    )
)]
pub async fn chat_handler(
    State(state): State<ServerState>,
    Path(id): Path<String>,
    user: Option<Extension<crate::auth_users::SessionInfo>>,
    Json(req): Json<ChatRequest>,
) -> Result<Json<ChatResponse>, ErrorResponse> {
    if user
        .as_deref()
        .is_some_and(|u| u.role == crate::auth_users::UserRole::Viewer)
    {
        return Err(ErrorResponse::forbidden(
            "Viewers cannot send chat messages",
        ));
    }
    if session_read_forbidden(
        &state.agents.session_manager,
        &id,
        &rest_principal(user.as_deref()),
    ) {
        return Err(ErrorResponse::new(
            "SESSION_FORBIDDEN",
            "Session owned by another principal",
            axum::http::StatusCode::FORBIDDEN,
        ));
    }
    let is_admin = user
        .as_deref()
        .is_none_or(|u| u.role == crate::auth_users::UserRole::Admin);
    state
        .agents
        .session_manager
        .set_session_host_tools_enabled(&id, is_admin)
        .await;
    use futures::StreamExt;
    use tokio::time::{Duration, timeout};

    tracing::info!(
        session_id = %id,
        message_len = req.message.chars().count(),
        backend_id = ?req.backend_id,
        pinned_skills = req.selected_skills.as_ref().map_or(0, |s| s.len()),
        "chat_handler: HTTP chat via multi-round event stream"
    );

    // Multi-round ReAct over HTTP — same event stream the WS path uses
    // (process_stream_events_with_safeguards, MAX_TOOL_ITERATIONS=30). Previously
    // chat_handler called process_message (single LLM call, tool results never
    // fed back), so any HTTP client silently degraded to a single-round agent.
    // Using the _with_backend_and_skills variant also honors ChatRequest.backend_id
    // + selected_skills, which the old handler dropped on the floor.
    // Prepend page context if provided (mirrors the WS path; the old single-round
    // HTTP handler dropped this).
    // Structured references: contentNodes (v1 in-place) preferred; legacy
    // `references` preamble otherwise. Caps on the nodes path are hard 400s.
    let prepared = match super::chat_refs::prepare_chat_input(
        &state,
        &req.message,
        req.page_context.as_deref(),
        req.references.as_deref(),
        req.content_version,
        req.content_nodes.as_deref(),
    )
    .await
    {
        Ok(p) => p,
        Err(err) => {
            return Err(crate::models::error::ErrorResponse::new(
                err.code.clone(),
                err.message.clone(),
                axum::http::StatusCode::BAD_REQUEST,
            )
            .with_hint(format!(
                "contentNodes caps: nodes≤{}, refs≤{}, textChars≤{}; legacy references path still truncates with a note",
                super::chat_refs::MAX_CONTENT_NODES,
                super::chat_refs::MAX_REFERENCES,
                super::chat_refs::MAX_CONTENT_TEXT_CHARS
            )));
        }
    };
    let final_message = prepared.model_message;

    // Content nodes travel with the message into atomic accept (like auth) —
    // prepare only shapes the model text.
    let content_nodes_arg = super::chat_refs::content_nodes_for_accept(
        &req.message,
        req.content_nodes.as_deref(),
        req.content_version,
        req.references.as_deref(),
    );
    let authorize_submit =
        super::chat_refs::authorize_new_op_submit(req.authorize_new_operation.as_ref());

    // Branch on multimodal input for REST parity with WS. The old HTTP handler
    // dropped req.images entirely, so a REST vision client silently degraded to
    // text-only analysis.
    let has_images = req.images.as_ref().is_some_and(|i| !i.is_empty());
    let stream_result = if has_images {
        // The multimodal stream variant has no selected_skills param; set pinned
        // skills on the agent directly first (same as the WS multimodal path).
        let images: Vec<String> = req
            .images
            .as_ref()
            .unwrap()
            .iter()
            .map(|img| img.data.clone())
            .collect();
        state
            .agents
            .session_manager
            .process_message_multimodal_with_backend_and_skills_stream_authorize(
                &id,
                &final_message,
                images,
                req.backend_id.as_deref(),
                req.selected_skills.as_deref(),
                authorize_submit,
                content_nodes_arg,
            )
            .await
    } else {
        state
            .agents
            .session_manager
            .process_message_events_with_backend_and_skills(
                &id,
                &final_message,
                req.backend_id.as_deref(),
                req.selected_skills.as_deref(),
                authorize_submit,
                content_nodes_arg,
            )
            .await
    };

    let mut stream = match stream_result {
        Ok(s) => s,
        Err(e) => {
            let err_msg = e.to_string();
            if err_msg.contains("Not found") || err_msg.contains("Session:") {
                return Err(ErrorResponse::not_found("Session"));
            }
            return Err(ErrorResponse::with_message(err_msg));
        }
    };

    // Multi-round ReAct with a thinking model can exceed the old 120s cap (eval
    // observed 130s+). Default 300s matches the global agent execution budget;
    // override via HTTP_CHAT_TIMEOUT_SECS.
    let timeout_secs = std::env::var("HTTP_CHAT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300u64);

    let started = std::time::Instant::now();
    let mut response = String::new();
    let mut response_committed_len: usize = 0;
    let mut thinking: Option<String> = None;
    let mut thinking_committed_len: usize = 0;
    let mut tools_used: Vec<String> = Vec::new();
    let mut tools_seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut error_msg: Option<String> = None;

    let mut attachment_collector = super::chat_attachments::TurnAttachmentCollector::new();
    let timed_out = timeout(Duration::from_secs(timeout_secs), async {
        while let Some(event) = stream.next().await {
            match event {
                AgentEvent::Content { content } => response.push_str(&content),
                AgentEvent::IntermediateEnd => {
                    response_committed_len = response.len();
                    thinking_committed_len = thinking.as_ref().map_or(0, String::len);
                }
                AgentEvent::TransientIntermediateEnd => {
                    let mut keep_resp = response_committed_len.min(response.len());
                    while keep_resp > 0 && !response.is_char_boundary(keep_resp) {
                        keep_resp -= 1;
                    }
                    response.truncate(keep_resp);
                    if let Some(ref mut t) = thinking {
                        let mut keep = thinking_committed_len.min(t.len());
                        while keep > 0 && !t.is_char_boundary(keep) {
                            keep -= 1;
                        }
                        t.truncate(keep);
                        if t.is_empty() {
                            thinking = None;
                        }
                    }
                }
                AgentEvent::Thinking { content } => {
                    thinking.get_or_insert_with(String::new).push_str(&content);
                }
                AgentEvent::ToolCallStart {
                    tool,
                    arguments,
                    call_id,
                    ..
                } => {
                    thinking_committed_len = thinking.as_ref().map_or(0, String::len);
                    attachment_collector.record_tool_start_with_id(
                        &tool,
                        call_id.as_deref(),
                        &arguments,
                    );
                    // Dedup by tool name, preserve first-seen order.
                    if tools_seen.insert(tool.clone()) {
                        tools_used.push(tool);
                    }
                }
                AgentEvent::ToolCallEnd {
                    tool,
                    result,
                    success,
                    call_id,
                    ..
                } => {
                    thinking_committed_len = thinking.as_ref().map_or(0, String::len);
                    attachment_collector.record_tool_end_with_id(
                        &tool,
                        call_id.as_deref(),
                        &result,
                        success,
                    );
                }
                AgentEvent::Error { message } => {
                    // Do NOT swallow — surface to the caller (see WS-B#1: the
                    // stream must emit real errors, not silently keyword-fallback).
                    error_msg = Some(message);
                }
                AgentEvent::End { .. } => break,
                _ => {}
            }
        }
    })
    .await
    .is_err();

    let processing_time_ms = started.elapsed().as_millis() as u64;

    // Surface error / timeout inline rather than returning an empty/blank response,
    // so the caller can distinguish a model limitation from a system failure.
    if let Some(msg) = &error_msg {
        if !response.is_empty() {
            response.push_str("\n\n");
        }
        response.push_str("[error: ");
        response.push_str(msg);
        response.push(']');
    }
    if timed_out {
        if !response.is_empty() {
            response.push_str("\n\n");
        }
        response.push_str(&format!(
            "[timed out after {}s — showing partial result]",
            timeout_secs
        ));
    }

    tracing::info!(
        session_id = %id,
        tools = ?tools_used,
        elapsed_ms = processing_time_ms,
        timed_out,
        errored = error_msg.is_some(),
        "chat_handler: completed"
    );

    // Persist the conversation turn (and any verified reply attachments) to disk.
    let mut persisted_via_attachments = false;
    if !attachment_collector.is_empty() {
        let finalized = super::chat_attachments::finalize_turn_attachments(
            &state,
            attachment_collector,
            &response,
        )
        .await;
        if !finalized.is_empty() {
            let att_values: Vec<serde_json::Value> = finalized
                .iter()
                .filter_map(|a| serde_json::to_value(a).ok())
                .collect();
            if !att_values.is_empty() {
                match state
                    .agents
                    .session_manager
                    .attach_attachments_to_last_assistant(&id, att_values)
                    .await
                {
                    Ok(true) => persisted_via_attachments = true,
                    Ok(false) => {}
                    Err(e) => {
                        tracing::warn!(session_id = %id, error = %e, "chat_handler: failed to persist reply attachments");
                    }
                }
            }
        }
    }
    if !persisted_via_attachments
        && let Err(e) = state.agents.session_manager.persist_history(&id).await
    {
        tracing::warn!(session_id = %id, error = %e, "chat_handler: failed to persist history");
    }

    // Background chat memory extraction — durable facts from this exchange get
    // merged into USER.md/KNOWLEDGE.md so the next conversation starts knowing
    // the user (small models never call the memory tool themselves). Skipped
    // on errors/timeouts/empty replies.
    if error_msg.is_none() && !timed_out && !response.trim().is_empty() {
        state
            .agents
            .session_manager
            .maybe_extract_memory(&id, &req.message, &response)
            .await;
    }

    Ok(Json(ChatResponse {
        response,
        session_id: id,
        tools_used,
        processing_time_ms,
        thinking,
    }))
}

/// Build a `MessageReceived` receive-ack frame for a client-supplied
/// `clientRequestId`. Local `ws.send` / queue success is NOT a server accept —
/// the composer draft lifecycle waits for this frame (or a reject/timeout).
/// `accepted` must only be sent AFTER busy/clearing checks and the user
/// message is successfully saved; rejects always echo the same `requestId`.
fn message_received_frame(
    request_id: &str,
    status: &str,
    session_id: Option<&str>,
    reason: Option<&str>,
) -> String {
    message_received_frame_with_resolutions(request_id, status, session_id, reason, None)
}

/// Same as [`message_received_frame`], optionally attaching per-reference
/// resolutions from prepare so the client can mark stale @ chips without a
/// separate preflight race.
fn message_received_frame_with_resolutions(
    request_id: &str,
    status: &str,
    session_id: Option<&str>,
    reason: Option<&str>,
    resolutions: Option<&[super::chat_refs::RefResolution]>,
) -> String {
    let mut body = json!({
        "type": "MessageReceived",
        "requestId": request_id,
        "status": status,
    });
    if let Some(sid) = session_id {
        body["sessionId"] = json!(sid);
    }
    if let Some(r) = reason {
        body["reason"] = json!(r);
    }
    if let Some(res) = resolutions
        && !res.is_empty()
    {
        body["refResolutions"] = json!(res);
    }
    body.to_string()
}

/// Stable reject reason for composer draft restore (matched by tests).
fn receive_ack_reject_reason(err: &dyn std::fmt::Display) -> &'static str {
    let s = err.to_string().to_lowercase();
    if s.contains("already being generated") {
        "session_busy"
    } else if s.contains("being cleared") || s.contains("cleared during turn") {
        "session_clearing"
    } else if s.contains("compacting") {
        "session_compacting"
    } else if s.contains("failed to save user message") || s.contains("storage error") {
        "save_failed"
    } else {
        "rejected"
    }
}

/// After `MessageReceived:rejected`, the client stream machine only resets on
/// a terminal `Error` + `end` (Error alone still spins). Callers must emit both
/// and must NOT continue into a tool-capable non-stream fallback — that path
/// used raw `task_user_message` and bypassed structured refs / authorize.
fn ws_reject_terminal_frames(session_id: &str, message: &str) -> (String, String) {
    let err = json!({
        "type": "Error",
        "message": message,
        "sessionId": session_id,
    })
    .to_string();
    let end = json!({
        "type": "end",
        "sessionId": session_id,
    })
    .to_string();
    (err, end)
}

/// Policy pin: a receive-ack `rejected` never continues into non-stream tools.
fn ws_rejected_blocks_nonstream_fallback() -> bool {
    true
}

#[cfg(test)]
mod receive_ack_reason_tests {
    use super::{
        message_received_frame, message_received_frame_with_resolutions, receive_ack_reject_reason,
        ws_reject_terminal_frames, ws_rejected_blocks_nonstream_fallback,
    };
    use crate::handlers::chat_refs::RefResolution;
    use serde_json::Value;

    #[test]
    fn maps_busy_clearing_save_and_protocol() {
        assert_eq!(
            receive_ack_reject_reason(
                &"A response is already being generated for this session — wait"
            ),
            "session_busy"
        );
        assert_eq!(
            receive_ack_reject_reason(
                &"Session history is being cleared — wait for clear to finish"
            ),
            "session_clearing"
        );
        assert_eq!(
            receive_ack_reject_reason(
                &"Session context is currently compacting — wait for compaction to finish"
            ),
            "session_compacting"
        );
        assert_eq!(
            receive_ack_reject_reason(&"Storage error: Failed to save user message: disk full"),
            "save_failed"
        );
        // prepare_chat_input / protocol codes fall through as generic rejected
        // at the WS layer (those paths pass err.code directly, not this helper).
        assert_eq!(
            receive_ack_reject_reason(&"Validation error: contentNodes exceed cap"),
            "rejected"
        );
    }

    #[test]
    fn rejected_ack_requires_terminal_error_and_end_no_nonstream() {
        assert!(
            ws_rejected_blocks_nonstream_fallback(),
            "after MessageReceived:rejected must not fall into non-stream tool execution"
        );
        let (err, end) = ws_reject_terminal_frames("sess-1", "stream setup failed");
        let err_v: Value = serde_json::from_str(&err).expect("Error frame JSON");
        let end_v: Value = serde_json::from_str(&end).expect("end frame JSON");
        assert_eq!(err_v["type"], "Error");
        assert_eq!(err_v["sessionId"], "sess-1");
        assert_eq!(err_v["message"], "stream setup failed");
        assert_eq!(end_v["type"], "end");
        assert_eq!(end_v["sessionId"], "sess-1");

        // Rejected ack + terminal pair is the only allowed closeout after reject
        // (busy/save already used Error+end; empty/prepare/generic reject must too).
        let ack: Value = serde_json::from_str(&message_received_frame(
            "req-1",
            "rejected",
            Some("sess-1"),
            Some("rejected"),
        ))
        .expect("ack JSON");
        assert_eq!(ack["status"], "rejected");
        assert_eq!(ack["requestId"], "req-1");

        let resolutions = vec![RefResolution {
            index: 0,
            r#type: "device".into(),
            id: "sensor-001".into(),
            ok: false,
            detail: "not_found".into(),
        }];
        let accepted: Value = serde_json::from_str(&message_received_frame_with_resolutions(
            "req-2",
            "accepted",
            Some("sess-1"),
            None,
            Some(resolutions.as_slice()),
        ))
        .expect("accepted ack JSON");
        assert_eq!(accepted["status"], "accepted");
        assert_eq!(accepted["refResolutions"][0]["id"], "sensor-001");
        assert_eq!(accepted["refResolutions"][0]["ok"], false);
    }
}

/// WebSocket chat handler.
///
/// Supports two authentication methods:
/// - JWT token via `?token=xxx` parameter (local instance)
/// - API key via `?api_key=xxx` parameter (remote instance)
#[utoipa::path(
    get,
    path = "/api/chat",
    tag = "sessions",
    responses(
        (status = 101, description = "WebSocket upgrade; JWT via ?token= query param"),
    )
)]
pub async fn ws_chat_handler(
    ws: WebSocketUpgrade,
    State(state): State<ServerState>,
    Query(params): Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    // Try JWT token authentication first
    let session_info = match params.get("token") {
        Some(token) => match state.auth.user_state.validate_token(token) {
            Ok(info) => {
                info!(
                    username = %info.username,
                    role = info.role.as_str(),
                    "WebSocket authenticated via JWT"
                );
                Some(info)
            }
            Err(e) => {
                tracing::warn!(error = %e, "JWT validation failed, rejecting WebSocket connection");
                return ws.on_upgrade(|mut socket| async move {
                    let _ = socket
                        .send(AxumMessage::Text(
                            json!({"type": "Error", "message": "Invalid or expired token"})
                                .to_string(),
                        ))
                        .await;
                    let _ = socket.close().await;
                });
            }
        },
        None => None,
    };

    // If no valid JWT, try API key authentication (derive Admin vs User role
    // consistently with `hybrid_auth_middleware`: wildcard `*` → Admin).
    let mut api_key_is_admin = false;
    if session_info.is_none() {
        if let Some(api_key) = params.get("api_key") {
            if let Some(key_info) = state.auth.api_key_state.validate_key_info(api_key) {
                api_key_is_admin = key_info.permissions.iter().any(|p| p == "*");
                info!(
                    is_admin = api_key_is_admin,
                    "WebSocket authenticated via API key"
                );
            } else {
                tracing::warn!("Invalid API key, rejecting WebSocket connection");
                return ws.on_upgrade(|mut socket| async move {
                    let _ = socket
                        .send(AxumMessage::Text(
                            json!({"type": "Error", "message": "Invalid API key"}).to_string(),
                        ))
                        .await;
                    let _ = socket
                        .send(AxumMessage::Close(Some(axum::extract::ws::CloseFrame {
                            code: axum::extract::ws::CloseCode::from(4001u16),
                            reason: "Invalid API key".into(),
                        })))
                        .await;
                });
            }
        } else {
            tracing::warn!("No authentication provided, rejecting WebSocket connection");
            return ws.on_upgrade(|mut socket| {
                async move {
                    let _ = socket.send(AxumMessage::Text(
                        json!({"type": "Error", "message": "Authentication required. Provide ?token=xxx or ?api_key=xxx."}).to_string()
                    )).await;
                    let _ = socket
                        .send(AxumMessage::Close(Some(axum::extract::ws::CloseFrame {
                            code: axum::extract::ws::CloseCode::from(4001u16),
                            reason: "Authentication required".into(),
                        })))
                        .await;
                }
            });
        }
    }

    // Reject Viewer role after authentication: viewers are read-only and may
    // not drive the chat agent or invoke tools over WebSocket.
    if let Some(ref info) = session_info
        && info.role == crate::auth_users::UserRole::Viewer
    {
        tracing::warn!(
            username = %info.username,
            "Viewer role rejected on WebSocket chat"
        );
        return ws.on_upgrade(|mut socket| async move {
            let _ = socket
                .send(AxumMessage::Text(
                    json!({"type": "Error", "message": "Viewers cannot use chat"}).to_string(),
                ))
                .await;
            let _ = socket
                .send(AxumMessage::Close(Some(axum::extract::ws::CloseFrame {
                    code: axum::extract::ws::CloseCode::from(4003u16),
                    reason: "Viewers cannot use chat".into(),
                })))
                .await;
        });
    }

    // Principal for session ownership: which authenticated identity does
    // this connection speak for? JWT → the user; API key → the shared
    // "apikey" bucket (single-tenant admin credential). Without a principal
    // we never get here — unauthenticated upgrades are closed above.
    let principal = session_info
        .as_ref()
        .map(|info| format!("user:{}", info.username))
        .unwrap_or_else(|| "apikey".to_string());

    let is_admin = session_info
        .as_ref()
        .map(|info| info.role == crate::auth_users::UserRole::Admin)
        .unwrap_or(api_key_is_admin);

    let session_id = params.get("sessionId").cloned();
    ws.on_upgrade(move |socket| handle_ws_socket(socket, state, session_id, principal, is_admin))
}

/// Send session history to the client.
///
/// This is called when a session is restored or switched to send the conversation
/// history to the frontend for display.
async fn send_session_history(
    socket: &mut WebSocket,
    session_id: &str,
    state: &ServerState,
) -> Result<(), Box<dyn std::error::Error>> {
    match state.agents.session_manager.get_history(session_id).await {
        Ok(messages) => {
            if !messages.is_empty() {
                tracing::info!(
                    session_id = %session_id,
                    count = messages.len(),
                    "Sending session history to client"
                );

                // Send each message as a separate event
                for msg in &messages {
                    let mut history_json = json!({
                        "type": "history",
                        "sessionId": session_id,
                        "role": msg.role,
                        "content": msg.content,
                        "thinking": msg.thinking,
                        "toolCalls": msg.tool_calls,
                        "timestamp": msg.timestamp,
                    });
                    // Include round_contents if present (for multi-step tool call display)
                    if let Some(ref rc) = msg.round_contents
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("round_contents".to_string(), rc.clone());
                    }
                    // Include round_thinking if present (for per-round thinking display)
                    if let Some(ref rt) = msg.round_thinking
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("round_thinking".to_string(), rt.clone());
                    }
                    // Include system_notes if present (guard callouts)
                    if let Some(ref sn) = msg.system_notes
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("system_notes".to_string(), serde_json::json!(sn));
                    }
                    // Stored End snapshot — return as-is (do not recompute TaskState)
                    if let Some(ref gs) = msg.goal_status
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert(
                            "goalStatus".to_string(),
                            serde_json::to_value(gs).unwrap_or(serde_json::Value::Null),
                        );
                    }
                    if let Some(ref er) = msg.end_reason
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert(
                            "endReason".to_string(),
                            serde_json::to_value(er).unwrap_or(serde_json::Value::Null),
                        );
                    }
                    // Match HTTP history: contentNodes + contentVersion
                    if let Some(ref nodes) = msg.content_nodes
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("contentNodes".to_string(), json!(nodes));
                    }
                    if let Some(ver) = msg.content_version
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("contentVersion".to_string(), json!(ver));
                    }
                    if let Some(ref atts) = msg.attachments
                        && !atts.is_empty()
                        && let Some(obj) = history_json.as_object_mut()
                    {
                        obj.insert("attachments".to_string(), json!(atts));
                    }
                    let history_msg = history_json.to_string();

                    if socket.send(AxumMessage::Text(history_msg)).await.is_err() {
                        return Err("Failed to send history message".into());
                    }
                }

                // Send history complete marker
                let complete_msg = json!({
                    "type": "history_complete",
                    "sessionId": session_id,
                    "count": messages.len(),
                })
                .to_string();

                socket.send(AxumMessage::Text(complete_msg)).await?;
            }
            Ok(())
        }
        Err(e) => {
            tracing::warn!(
                session_id = %session_id,
                error = %e,
                "Failed to get session history"
            );
            Err(e.into())
        }
    }
}

/// May `principal` attach to `session_id`? The FIRST attachment claims the
/// session (stamps the owner); a different principal is refused. Unclaimed
/// sessions (created before ownership tracking, or outside WS) are
/// claimable exactly once. Extracted so the ownership decision itself is
/// unit-testable without a live WebSocket.
fn session_attach_allowed(
    manager: &neomind_agent::SessionManager,
    sid: &str,
    principal: &str,
) -> bool {
    // Atomic first-claim: the unlocked read-check-write raced concurrent
    // first attachments (WS + REST) into double-stamping.
    manager.claim_session_owner(sid, principal)
}

/// Principal for a REST caller — same grammar as the WS path: JWT →
/// `user:<name>`, API-key auth → the shared "apikey" bucket.
fn rest_principal(user: Option<&crate::auth_users::SessionInfo>) -> String {
    match user {
        // The auth middleware inserts a service-account SessionInfo
        // (user_id "apikey:<id>", username = key name) for API-key callers;
        // without this arm they'd land in `user:<key-name>` while the WS
        // path stamps the same caller "apikey" — a REST history read would
        // claim the session for a principal the socket can never match.
        Some(u) if u.user_id.starts_with("apikey:") => "apikey".to_string(),
        Some(u) => format!("user:{}", u.username),
        None => "apikey".to_string(),
    }
}

/// Ownership guard for session-scoped REST endpoints (history / pending /
/// delete). The WS attach path enforces first-claim ownership; these HTTP
/// reads used to bypass it entirely — any authenticated principal could
/// replay another user's history or delete their sessions. Same decision
/// function, same semantics: unstamped sessions are claimed by first touch.
fn session_read_forbidden(
    manager: &neomind_agent::SessionManager,
    sid: &str,
    principal: &str,
) -> bool {
    !session_attach_allowed(manager, sid, principal)
}

/// Read-only ownership visibility check for list endpoints (`GET /api/sessions`
/// and `GET /api/sessions/pending`). Every caller (including Admin) sees only
/// sessions owned by their principal (plus unclaimed sessions, matching
/// `session_read_forbidden` and `session_attach_allowed` without mutating
/// ownership on a list read).
fn session_visible_to_principal(
    manager: &neomind_agent::SessionManager,
    sid: &str,
    principal: &str,
) -> bool {
    match manager.session_owner(sid) {
        Some(owner) => owner == principal,
        None => true,
    }
}

#[allow(dead_code)]
fn session_visible_to_caller(
    manager: &neomind_agent::SessionManager,
    sid: &str,
    user: Option<&crate::auth_users::SessionInfo>,
) -> bool {
    session_visible_to_principal(manager, sid, &rest_principal(user))
}

/// Handle WebSocket connection.
async fn handle_ws_socket(
    mut socket: WebSocket,
    state: ServerState,
    session_id: Option<String>,
    principal: String,
    is_admin: bool,
) {
    // Session ownership: a session stamped to a DIFFERENT principal must not
    // be attachable — pre-fix, any valid token could pass ?sessionId=<other
    // user's session> and the socket would replay its entire history. An
    // unstamped session is claimable exactly once (first attachment stamps).
    let session_allowed = |sid: &str, principal: &str| -> bool {
        session_attach_allowed(&state.agents.session_manager, sid, principal)
    };
    // Create connection metadata for tracking state and heartbeat
    let conn_meta = create_connection_metadata();
    conn_meta
        .set_state(super::ws::ConnectionState::Authenticated)
        .await;

    // Track the current session for this connection
    let current_session_id = Arc::new(tokio::sync::RwLock::new(session_id.clone()));

    // Subscribe to device status updates
    let mut device_update_rx = state.devices.update_tx.subscribe();

    // Heartbeat interval
    let mut heartbeat_interval =
        tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));

    // Heartbeat timeout - 60 seconds without pong = disconnect
    let heartbeat_timeout = Duration::from_secs(60);

    // Channel for receiving LLM stream events from spawned tasks
    // This keeps the main event loop responsive to WebSocket pings
    let (stream_tx, mut stream_rx) = mpsc::channel::<StreamEvent>(100);
    // Subscribe to server-pushed background task updates and idle auto-continuations
    let mut session_push_rx = state.agents.session_push_tx.subscribe();

    // Send welcome message
    let welcome = json!({
        "type": "system",
        "content": "Connected to Edge AI Agent",
        "sessionId": session_id,
    })
    .to_string();

    if socket.send(AxumMessage::Text(welcome)).await.is_err() {
        conn_meta.mark_closed().await;
        return;
    }

    // Send session history if reconnecting with an existing session —
    // but only if this connection's principal owns (or may claim) it.
    if let Some(ref sid) = session_id
        && !sid.is_empty()
    {
        if !session_allowed(sid, &principal) {
            tracing::warn!(
                session_id = %sid,
                principal = %principal,
                "WS attach rejected — session belongs to another principal"
            );
            let _ = socket
                .send(AxumMessage::Text(
                    json!({"type": "Error", "message": "Session belongs to another user."})
                        .to_string(),
                ))
                .await;
            let _ = socket.close().await;
            conn_meta.mark_closed().await;
            return;
        }
        state
            .agents
            .session_manager
            .task_manager()
            .enable_session_handoff(sid);
        let _ = send_session_history(&mut socket, sid, &state).await;
        send_running_bg_tasks_snapshot(&mut socket, sid, &state).await;
    }

    let shutdown_token = state.shutdown_token.clone();

    // Main event loop - handle client messages, device updates, heartbeat, and shutdown
    loop {
        tokio::select! {
            _ = shutdown_token.cancelled() => {
                tracing::info!("Server shutting down, closing chat WebSocket");
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    socket.close(),
                )
                .await;
                break;
            }
            // Handle incoming client messages
            msg_result = socket.next() => {
                match msg_result {
                    Some(Ok(msg)) => {
                        match msg {
                            AxumMessage::Text(text) => {
                                // Track message received
                                conn_meta.increment_received();
                                // ANY inbound frame proves the client is
                                // alive — liveness used to be pong-only, so
                                // a third-party client that chats steadily
                                // but never implements the pong frame was
                                // cut off ~60-90s into the connection.
                                conn_meta.record_pong().await;

                                // Check for pong response to our heartbeat ping
                                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                                    if value.get("type") == Some(&json!("pong")) {
                                        conn_meta.record_pong().await;
                                        tracing::debug!("Received pong from client");
                                        continue;
                                    }
                                    if value.get("type") == Some(&json!("stop_task"))
                                        && let Some(task_id) = value
                                            .get("taskId")
                                            .and_then(|v| v.as_str())
                                            .filter(|s| !s.is_empty())
                                    {
                                        let target_sid = match value
                                            .get("sessionId")
                                            .and_then(|v| v.as_str())
                                        {
                                            Some(sid) if !sid.is_empty() => sid.to_string(),
                                            _ => current_session_id
                                                .read()
                                                .await
                                                .clone()
                                                .unwrap_or_default(),
                                        };
                                        if !target_sid.is_empty()
                                            && session_allowed(&target_sid, &principal)
                                        {
                                            let stop_state = state.clone();
                                            let stop_sid = target_sid;
                                            let stop_tid = task_id.to_string();
                                            tokio::spawn(async move {
                                                let _ = stop_state
                                                    .agents
                                                    .session_manager
                                                    .task_manager()
                                                    .stop_from_user(&stop_sid, &stop_tid)
                                                    .await;
                                            });
                                        }
                                        continue;
                                    }
                                }

                                if let Ok(mut chat_req) = serde_json::from_str::<ChatRequest>(&text) {
                                    // Check for cancel request
                                    if chat_req.message == "__CANCEL__" {
                                        tracing::info!("Received cancel request from client");

                                        // Determine which session to cancel
                                        let cancel_session_id = if let Some(ref sid) = chat_req.session_id {
                                            sid.clone()
                                        } else {
                                            let guard = current_session_id.read().await;
                                            guard.clone().unwrap_or_default()
                                        };

                                        if !cancel_session_id.is_empty()
                                            && session_allowed(&cancel_session_id, &principal)
                                        {
                                            state.agents.session_manager.cancel_session(&cancel_session_id).await;
                                            let _ = state.agents.session_manager.session_store()
                                                .delete_pending_stream(&cancel_session_id);

                                            let cancel_msg = json!({
                                                "type": "cancelled",
                                                "sessionId": cancel_session_id,
                                                "autoWakeSuppressed": true,
                                                "message": "Request cancelled by user"
                                            }).to_string();
                                            if socket.send(AxumMessage::Text(cancel_msg)).await.is_err() {
                                                break;
                                            }
                                        } else {
                                            let err_msg = json!({
                                                "type": "error",
                                                "sessionId": cancel_session_id,
                                                "error": "Unauthorized or missing session"
                                            }).to_string();
                                            if socket.send(AxumMessage::Text(err_msg)).await.is_err() {
                                                break;
                                            }
                                        }
                                        continue;
                                    }

                                    // Use the sessionId from the request if provided, otherwise use current
                                    let requested_session_id = chat_req.session_id;

                                    // Session resolution helper - minimizes lock time
                                    let session_id = {
                                        // Clone current ID and drop read lock immediately
                                        let current_guard = current_session_id.read().await;
                                        let empty = String::new();
                                        let current_id = current_guard.as_ref().unwrap_or(&empty).clone();
                                        let has_valid_session = !current_id.is_empty();
                                        drop(current_guard);

                                        // Check if we need to switch sessions (async ops outside lock)
                                        let needs_switch = if let Some(ref req_id) = requested_session_id {
                                            req_id != &current_id && state.agents.session_manager.get_session(req_id).await.is_ok()
                                        } else {
                                            false
                                        };

                                        if needs_switch {
                                            // Switch to requested session
                                            let req_id = requested_session_id.as_ref().expect("requested_session_id validated in needs_switch check");
                                            if !session_allowed(req_id, &principal) {
                                                tracing::warn!(
                                                    session_id = %req_id,
                                                    principal = %principal,
                                                    "WS switch rejected — session belongs to another principal"
                                                );
                                                if let Some(ref rid) = chat_req.client_request_id {
                                                    let ack = message_received_frame(
                                                        rid,
                                                        "rejected",
                                                        Some(req_id),
                                                        Some("session_forbidden"),
                                                    );
                                                    if socket.send(AxumMessage::Text(ack)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                let msg = json!({
                                                    "type": "Error",
                                                    "message": "Session belongs to another user.",
                                                    "sessionId": req_id,
                                                }).to_string();
                                                if socket.send(AxumMessage::Text(msg)).await.is_err() {
                                                    break;
                                                }
                                                continue;
                                            }
                                            {
                                                let mut write_guard = current_session_id.write().await;
                                                *write_guard = Some(req_id.clone());
                                            }

                                            // Notify client of session switch (outside lock)
                                            let msg = json!({
                                                "type": "session_switched",
                                                "sessionId": req_id,
                                            }).to_string();
                                            if socket.send(AxumMessage::Text(msg)).await.is_err() {
                                                break;
                                            }

                                            // Send session history after switching
                                            state
                                                .agents
                                                .session_manager
                                                .task_manager()
                                                .enable_session_handoff(req_id);
                                            let _ = send_session_history(&mut socket, req_id, &state).await;
                                            send_running_bg_tasks_snapshot(&mut socket, req_id, &state).await;

                                            req_id.clone()
                                        } else if !has_valid_session {
                                            // Create new session. Honor `sessionConfig`
                                            // from the request only at this creation
                                            // moment — subsequent frames targeting an
                                            // existing session ignore the field (an
                                            // explicit safety property, see
                                            // `get_or_create_session_with_options`).
                                            let new_id = if let Some(patch) = chat_req.session_config.clone() {
                                                state.agents.session_manager
                                                    .create_session_with_options(patch.into())
                                                    .await
                                                    .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string())
                                            } else {
                                                state.agents.session_manager.create_session().await
                                                    .unwrap_or_else(|_| uuid::Uuid::new_v4().to_string())
                                            };

                                            {
                                                state.agents.session_manager.set_session_owner(&new_id, &principal);
                                                let mut write_guard = current_session_id.write().await;
                                                *write_guard = Some(new_id.clone());
                                            }

                                            // Notify client of the new session (outside lock)
                                            let msg = json!({
                                                "type": "session_created",
                                                "sessionId": new_id,
                                            }).to_string();
                                            if socket.send(AxumMessage::Text(msg)).await.is_err() {
                                                break;
                                            }
                                            state
                                                .agents
                                                .session_manager
                                                .task_manager()
                                                .enable_session_handoff(&new_id);
                                            new_id
                                        } else {
                                            // Use current session - no need to resend history
                                            current_id
                                        }
                                    };

                                    // [slash-filter removed] A legacy filter here dropped ANY
                                    // message starting with '/' as a "control command" — but control
                                    // traffic is structured (the sessionId field above), the frontend
                                    // never sends slash commands over this socket, and a user message
                                    // that begins with a file path ("/Users/…/x.png, 加上水印") is
                                    // ordinary input in this product. It silently swallowed such turns
                                    // (observed: chat stuck on loading…, log: "Ignoring control
                                    // message"). Route everything to the LLM.
                                    let message = chat_req.message.trim();
                                    let has_content_nodes = chat_req
                                        .content_nodes
                                        .as_ref()
                                        .is_some_and(|n| !n.is_empty());
                                    if message.is_empty()
                                        && chat_req.images.as_ref().is_none_or(|i| i.is_empty())
                                        && !has_content_nodes
                                    {
                                        // Nothing to send (no text, images, or contentNodes)
                                        // — reject with terminal Error+end so the client
                                        // stream machine / draft ACK wait does not stick.
                                        if let Some(ref rid) = chat_req.client_request_id {
                                            let ack = message_received_frame(
                                                rid,
                                                "rejected",
                                                Some(&session_id),
                                                Some("empty_message"),
                                            );
                                            if socket.send(AxumMessage::Text(ack)).await.is_err() {
                                                break;
                                            }
                                        }
                                        let (err_frame, end_frame) = ws_reject_terminal_frames(
                                            &session_id,
                                            "empty_message",
                                        );
                                        if socket.send(AxumMessage::Text(err_frame)).await.is_err() {
                                            break;
                                        }
                                        if socket.send(AxumMessage::Text(end_frame)).await.is_err() {
                                            break;
                                        }
                                        continue;
                                    }

                                    // Enforce per-session host tool RBAC (`shell`, `file_*` restricted to Admin)
                                    // and mark WS sessions as eligible for background handoff.
                                    state
                                        .agents
                                        .session_manager
                                        .set_session_host_tools_enabled(&session_id, is_admin)
                                        .await;
                                    state
                                        .agents
                                        .session_manager
                                        .task_manager()
                                        .enable_session_handoff(&session_id);

                                    // Try event streaming first (rich response with tool calls)
                                    // Spawn a task to process the stream asynchronously, keeping the main loop responsive
                                    let backend_id = chat_req.backend_id.as_deref();
                                    let client_request_id = chat_req.client_request_id.clone();

                                    // Check if request contains images (multimodal input)
                                    let has_images = chat_req.images.as_ref().is_some_and(|i| !i.is_empty());

                                    if has_images {
                                        // Process multimodal message with images - now with streaming support!
                                        // [copy-avoidance] take() the images out of
                                        // the request instead of cloning every base64
                                        // payload — a single 5MB photo used to be
                                        // duplicated here before the pipeline's own
                                        // copies even started.
                                        let images: Vec<String> = chat_req
                                            .images
                                            .take()
                                            .unwrap_or_default()
                                            .into_iter()
                                            .map(|img| img.data)
                                            .collect();

                                        let backend_id_str = backend_id.map(|s| s.to_string());
                                        let task_session_id = session_id.clone();
                                        let task_state = state.clone();

                                        // Validate+prepare BEFORE receive-ack / pending
                                        // snapshot — an early accepted ack would clear the
                                        // composer draft while prepare still fails.
                                        let prepared = match super::chat_refs::prepare_chat_input(
                                            &task_state,
                                            &chat_req.message,
                                            chat_req.page_context.as_deref(),
                                            chat_req.references.as_deref(),
                                            chat_req.content_version,
                                            chat_req.content_nodes.as_deref(),
                                        )
                                        .await
                                        {
                                            Ok(p) => p,
                                            Err(err) => {
                                                if let Some(ref rid) = client_request_id {
                                                    let ack = message_received_frame(
                                                        rid,
                                                        "rejected",
                                                        Some(&session_id),
                                                        Some(&err.code),
                                                    );
                                                    if socket.send(AxumMessage::Text(ack)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                let err_frame = json!({
                                                    "type": "Error",
                                                    "code": err.code,
                                                    "message": err.message,
                                                    "limit": err.limit,
                                                    "actual": err.actual,
                                                    "sessionId": session_id,
                                                })
                                                .to_string();
                                                if socket.send(AxumMessage::Text(err_frame)).await.is_err() {
                                                    break;
                                                }
                                                // Terminal end: Error alone left the client spinning.
                                                let end = json!({
                                                    "type": "end",
                                                    "sessionId": session_id,
                                                })
                                                .to_string();
                                                if socket.send(AxumMessage::Text(end)).await.is_err() {
                                                    break;
                                                }
                                                continue;
                                            }
                                        };

                                        // [non-blocking stream creation] Mirror text WS arm: run
                                        // pending snapshot + multimodal stream creation in a
                                        // spawned task so the WS select loop keeps serving
                                        // ping/pong and `__CANCEL__` frames while companion
                                        // delegation or initial LLM inference waits.
                                        {
                                            let task_tx = stream_tx.clone();
                                            let task_user_message = chat_req.message.clone();
                                            let task_skills = chat_req.selected_skills.clone();
                                            let task_final_message = prepared.model_message;
                                            let task_resolutions = prepared.resolutions.clone();
                                            let task_content_nodes = chat_req.content_nodes.clone();
                                            let task_content_version = chat_req.content_version;
                                            let task_references = chat_req.references.clone();
                                            let task_authorize_new_op =
                                                chat_req.authorize_new_operation.clone();
                                            let task_client_request_id = client_request_id.clone();

                                            tracing::info!(
                                                session_id = %task_session_id,
                                                message_len = task_user_message.chars().count(),
                                                backend_id = ?backend_id_str,
                                                pinned_skills = task_skills.as_ref().map_or(0, |s| s.len()),
                                                selected_skills = ?task_skills,
                                                "ws chat: dispatch multimodal message"
                                            );

                                            tokio::spawn(async move {
                                                // [frame-receipt pending snapshot] Born BEFORE the
                                                // awaited stream creation below — see
                                                // create_initial_pending_snapshot.
                                                // MessageReceived:accepted waits until process_* returns
                                                // Ok (busy/clearing/save already succeeded).
                                                let provisional_turn_id = create_initial_pending_snapshot(&task_state, &task_session_id, &task_user_message);

                                                let content_nodes_arg = super::chat_refs::content_nodes_for_accept(
                                                    &task_user_message,
                                                    task_content_nodes.as_deref(),
                                                    task_content_version,
                                                    task_references.as_deref(),
                                                );
                                                let authorize_submit = super::chat_refs::authorize_new_op_submit(
                                                    task_authorize_new_op.as_ref(),
                                                );

                                                // Use streaming for multimodal messages.
                                                // On stream-setup failure we reject + Error+end —
                                                // no non-stream fallback (that bypassed refs/auth).
                                                match task_state.agents.session_manager.process_message_multimodal_with_backend_and_skills_stream_authorize(
                                                    &task_session_id,
                                                    &task_final_message,
                                                    images,
                                                    backend_id_str.as_deref(),
                                                    task_skills.as_deref(),
                                                    authorize_submit,
                                                    content_nodes_arg,
                                                ).await {
                                                    Ok(stream) => {
                                                        // User message saved + busy/clearing passed.
                                                        if let Some(ref rid) = task_client_request_id {
                                                            let _ = task_tx
                                                                .send(StreamEvent {
                                                                    json: message_received_frame_with_resolutions(
                                                                        rid,
                                                                        "accepted",
                                                                        Some(&task_session_id),
                                                                        None,
                                                                        Some(task_resolutions.as_slice()),
                                                                    ),
                                                                })
                                                                .await;
                                                        }
                                                        process_stream_to_channel(
                                                            stream,
                                                            task_session_id,
                                                            task_user_message,
                                                            false,
                                                            task_tx,
                                                            task_state,
                                                        )
                                                        .await;
                                                    }
                                                    Err(e) => {
                                                        // Reject ack already implies no tool execution —
                                                        // never fall into non-stream (that path used raw
                                                        // chat_req.message and bypassed refs/authorize).
                                                        debug_assert!(ws_rejected_blocks_nonstream_fallback());
                                                        let reject_reason = receive_ack_reject_reason(&e);
                                                        if let Some(ref rid) = task_client_request_id {
                                                            let _ = task_tx
                                                                .send(StreamEvent {
                                                                    json: message_received_frame(
                                                                        rid,
                                                                        "rejected",
                                                                        Some(&task_session_id),
                                                                        Some(reject_reason),
                                                                    ),
                                                                })
                                                                .await;
                                                        }
                                                        let err_str = e.to_string();
                                                        tracing::error!(
                                                            error = %e,
                                                            session_id = %task_session_id,
                                                            backend_id = ?backend_id_str,
                                                            "Streaming multimodal failed — rejecting without non-stream fallback"
                                                        );
                                                        let (err_frame, end_frame) =
                                                            ws_reject_terminal_frames(&task_session_id, &err_str);
                                                        let _ = task_tx
                                                            .send(StreamEvent { json: err_frame })
                                                            .await;
                                                        if let Some(ref prov_id) = provisional_turn_id {
                                                            let _ = task_state
                                                                .agents
                                                                .session_manager
                                                                .session_store()
                                                                .delete_pending_stream_if_turn(
                                                                    &task_session_id,
                                                                    prov_id,
                                                                );
                                                        }
                                                        // Never wipe a sibling live turn's UI stream or snapshot
                                                        // when rejecting a second concurrent message.
                                                        if reject_reason != "session_busy"
                                                            && provisional_turn_id.is_some()
                                                        {
                                                            let _ = task_tx
                                                                .send(StreamEvent { json: end_frame })
                                                                .await;
                                                        }
                                                    }
                                                }
                                            });
                                        }
                                    } else {
                                        // Regular text-only message - use streaming
                                        let selected_skills = chat_req.selected_skills.clone();
                                        tracing::info!(
                                            session_id = %session_id,
                                            message_len = chat_req.message.chars().count(),
                                            backend_id = ?backend_id,
                                            pinned_skills = selected_skills.as_ref().map_or(0, |s| s.len()),
                                            selected_skills = ?selected_skills,
                                            "ws chat: dispatch message"
                                        );
                                        let prepared = match super::chat_refs::prepare_chat_input(
                                            &state,
                                            &chat_req.message,
                                            chat_req.page_context.as_deref(),
                                            chat_req.references.as_deref(),
                                            chat_req.content_version,
                                            chat_req.content_nodes.as_deref(),
                                        )
                                        .await
                                        {
                                            Ok(p) => p,
                                            Err(err) => {
                                                if let Some(ref rid) = client_request_id {
                                                    let ack = message_received_frame(
                                                        rid,
                                                        "rejected",
                                                        Some(&session_id),
                                                        Some(&err.code),
                                                    );
                                                    if socket.send(AxumMessage::Text(ack)).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                let err_frame = json!({
                                                    "type": "Error",
                                                    "code": err.code,
                                                    "message": err.message,
                                                    "limit": err.limit,
                                                    "actual": err.actual,
                                                    "sessionId": session_id,
                                                })
                                                .to_string();
                                                if socket.send(AxumMessage::Text(err_frame)).await.is_err() {
                                                    break;
                                                }
                                                let end = json!({
                                                    "type": "end",
                                                    "sessionId": session_id,
                                                })
                                                .to_string();
                                                if socket.send(AxumMessage::Text(end)).await.is_err() {
                                                    break;
                                                }
                                                continue;
                                            }
                                        };

                                        let final_message = prepared.model_message;
                                        // Set session ID on memory tool for session-scoped operations
                                        // (now handled inside Agent::process to avoid cross-session races)
                                        // [non-blocking stream creation] Stream creation used to
                                        // be awaited INLINE in this select arm: during the initial LLM
                                        // request (tens of seconds on local models before the first
                                        // chunk) no pings were sent and `__CANCEL__` frames could not
                                        // be processed — the whole socket looked stalled. Creation
                                        // now runs in a spawned task so this loop keeps serving
                                        // ping/pong and cancel frames immediately.
                                        // MessageReceived:accepted is emitted from the task only
                                        // after process_* returns Ok (user message saved). On Err
                                        // the task emits rejected + Error+end and never falls into
                                        // a tool-capable non-stream path.
                                        {
                                            let task_tx = stream_tx.clone();
                                            let task_session_id = session_id.clone();
                                            let task_state = state.clone();
                                            let task_user_message = chat_req.message.clone();
                                            let task_backend_id = backend_id.map(|s| s.to_string());
                                            let task_skills = selected_skills.clone();
                                            let task_final_message = final_message;
                                            let task_resolutions = prepared.resolutions.clone();
                                            let task_req_backend = chat_req.backend_id.clone();
                                            let task_content_nodes = chat_req.content_nodes.clone();
                                            let task_content_version = chat_req.content_version;
                                            let task_references = chat_req.references.clone();
                                            let task_authorize_new_op =
                                                chat_req.authorize_new_operation.clone();
                                            let task_client_request_id = client_request_id.clone();
                                            // Decision-layer cascade (shadow → short-circuit →
                                            // guidance → prefill) now lives INSIDE
                                            // SessionManager's message chokepoint
                                            // (ChatDecisionPipeline), so every entry point —
                                            // this WS branch, the multimodal branch, REST chat,
                                            // IM bridges, extension chat capability — gets
                                            // identical coverage. Nothing to do here.
                                            tokio::spawn(async move {
                                                // [frame-receipt pending snapshot] Born BEFORE the
                                                // awaited stream creation below — see
                                                // create_initial_pending_snapshot.
                                                let provisional_turn_id = create_initial_pending_snapshot(&task_state, &task_session_id, &task_user_message);
                                                let content_nodes_arg = super::chat_refs::content_nodes_for_accept(
                                                    &task_user_message,
                                                    task_content_nodes.as_deref(),
                                                    task_content_version,
                                                    task_references.as_deref(),
                                                );
                                                let authorize_submit = super::chat_refs::authorize_new_op_submit(
                                                    task_authorize_new_op.as_ref(),
                                                );
                                                match task_state
                                                    .agents
                                                    .session_manager
                                                    .process_message_events_with_backend_and_skills(
                                                        &task_session_id,
                                                        &task_final_message,
                                                        task_backend_id.as_deref(),
                                                        task_skills.as_deref(),
                                                        authorize_submit,
                                                        content_nodes_arg,
                                                    )
                                                    .await
                                                {
                                                    Ok(stream) => {
                                                        if let Some(ref rid) = task_client_request_id {
                                                            let _ = task_tx
                                                                .send(StreamEvent {
                                                                    json: message_received_frame_with_resolutions(
                                                                        rid,
                                                                        "accepted",
                                                                        Some(&task_session_id),
                                                                        None,
                                                                        Some(task_resolutions.as_slice()),
                                                                    ),
                                                                })
                                                                .await;
                                                        }
                                                        process_stream_to_channel(
                                                            stream,
                                                            task_session_id,
                                                            task_user_message,
                                                            false,
                                                            task_tx,
                                                            task_state,
                                                        )
                                                        .await;
                                                    }
                                                    Err(e) => {
                                                        // Any stream-setup failure: reject + Error+end.
                                                        // Never fall into non-stream tool execution —
                                                        // that used raw task_user_message and bypassed
                                                        // structured refs / authorize (and the busy
                                                        // mutex). busy/save already terminated; other
                                                        // rejects must too.
                                                        debug_assert!(
                                                            ws_rejected_blocks_nonstream_fallback()
                                                        );
                                                        let reject_reason = receive_ack_reject_reason(&e);
                                                        if let Some(ref rid) = task_client_request_id {
                                                            let _ = task_tx
                                                                .send(StreamEvent {
                                                                    json: message_received_frame(
                                                                        rid,
                                                                        "rejected",
                                                                        Some(&task_session_id),
                                                                        Some(reject_reason),
                                                                    ),
                                                                })
                                                                .await;
                                                        }
                                                        let err_str = e.to_string();
                                                        tracing::error!(
                                                            error = %e,
                                                            session_id = %task_session_id,
                                                            backend_id = ?task_req_backend,
                                                            "Streaming text failed — rejecting without non-stream fallback"
                                                        );
                                                        let snapshot_cleanup_id = task_session_id.clone();
                                                        let (err_frame, end_frame) =
                                                            ws_reject_terminal_frames(
                                                                &task_session_id,
                                                                &err_str,
                                                            );
                                                        let _ = task_tx
                                                            .send(StreamEvent { json: err_frame })
                                                            .await;
                                                        if let Some(ref prov_id) = provisional_turn_id {
                                                            let _ = task_state
                                                                .agents
                                                                .session_manager
                                                                .session_store()
                                                                .delete_pending_stream_if_turn(
                                                                    &snapshot_cleanup_id,
                                                                    prov_id,
                                                                );
                                                        }
                                                        // Never wipe a sibling live turn's UI stream or snapshot
                                                        // when rejecting a second concurrent message.
                                                        if reject_reason != "session_busy"
                                                            && provisional_turn_id.is_some()
                                                        {
                                                            let _ = task_tx
                                                                .send(StreamEvent { json: end_frame })
                                                                .await;
                                                        }
                                                    }
                                                }
                                            });
                                        }
                                    }
                                } else {
                                    // [visible-failure fix] An unparseable frame used to fall through
                                    // here SILENTLY — the client sat on loading… with no feedback, the
                                    // same failure shape as the removed slash-command filter. Reply with
                                    // an error frame and log at warn so both ends see it.
                                    tracing::warn!(
                                        length = text.chars().count(),
                                        "Unparseable chat frame — replying with an error frame"
                                    );
                                    let err = json!({
                                        "type": "Error",
                                        "message": "Unparseable chat frame (expected a ChatRequest JSON object)",
                                    })
                                    .to_string();
                                    if socket.send(AxumMessage::Text(err)).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            AxumMessage::Close(_) => {
                                break;
                            }
                            _ => {}
                        }
                    }
                    Some(Err(_)) => {
                        break;
                    }
                    None => {
                        break;
                    }
                }
            }
            // Handle device status updates
            update_result = device_update_rx.recv() => {
                match update_result {
                    Ok(device_update) => {
                        let msg = json!({
                            "type": "device_update",
                            "updateType": device_update.update_type,
                            "deviceId": device_update.device_id,
                            "status": device_update.status,
                            "lastSeen": device_update.last_seen,
                        }).to_string();

                        if socket.send(AxumMessage::Text(msg)).await.is_err() {
                            // Client disconnected, stop listening to device updates
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::debug!(
                            skipped,
                            "Chat WebSocket lagged behind device update broadcast; continuing"
                        );
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        // Channel closed, stop listening
                        break;
                    }
                }
            }
            // Handle LLM stream events from spawned tasks
            stream_event = stream_rx.recv() => {
                match stream_event {
                    Some(event) => {
                        // Normal operation - no need to log every message
                        if socket.send(AxumMessage::Text(event.json)).await.is_err() {
                            // Client disconnected, stop processing stream events
                            break;
                        }
                    }
                    None => {
                        // Channel closed (all tasks dropped their senders)
                        // This is normal - continue waiting for new messages
                    }
                }
            }
            // Forward background task updates and idle auto-continuation streams
            // for ANY principal-visible session on this shared socket (both main
            // chat and side panel subscribe and filter by sessionId client-side).
            push_res = session_push_rx.recv() => {
                match push_res {
                    Ok(ev) => {
                        let visible = state
                            .agents
                            .session_manager
                            .session_owner(&ev.session_id)
                            .is_none_or(|owner| owner == principal);
                        if visible
                            && socket.send(AxumMessage::Text(ev.json)).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            "Chat WebSocket lagged behind session push broadcast; sending stream_resync"
                        );
                        let resync_frame = json!({
                            "type": "stream_resync",
                            "skipped": skipped,
                        })
                        .to_string();
                        if socket.send(AxumMessage::Text(resync_frame)).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {}
                }
            }
            // Handle heartbeat - send periodic ping to detect dead connections
            _ = heartbeat_interval.tick() => {
                // Check for heartbeat timeout before sending ping
                if conn_meta.check_heartbeat_timeout(heartbeat_timeout).await {
                    tracing::warn!(
                        "Heartbeat timeout - no pong received for {:?}",
                        heartbeat_timeout
                    );
                    break;
                }

                conn_meta.record_ping().await;

                let ping = json!({
                    "type": "ping",
                    "timestamp": chrono::Utc::now().timestamp(),
                })
                .to_string();

                if socket.send(AxumMessage::Text(ping)).await.is_err() {
                    // Client disconnected
                    break;
                }

                conn_meta.increment_sent();
            }
        }
    }

    // Mark connection as closed
    conn_meta.mark_closed().await;
    tracing::info!(
        "WebSocket connection closed. Sent: {}, Received: {}, Duration: {:?}",
        conn_meta.get_sent_count(),
        conn_meta.get_received_count(),
        conn_meta.connection_duration()
    );

    // Cleanup: persist session history AFTER loop ends (when connection closes)
    let session_id_opt = current_session_id.read().await.clone();
    if let Some(session_id) = session_id_opt.as_ref() {
        // [detached delivery] Do NOT cancel the in-flight stream on
        // disconnect: the turn must complete in the background and land in
        // history (the product contract the frontend's "回复将在后台完成"
        // notice promises). The old cancel existed because the consumer
        // task used to die on the first failed channel send, leaking the
        // cancel-sender registration — the consumer now runs to End (or its
        // 1200s timeout), and the stream's own end-of-loop cleanup removes
        // the registration. Explicit __CANCEL__ from the user is the only
        // legitimate interruption path.
        if let Err(e) = state
            .agents
            .session_manager
            .persist_history(session_id)
            .await
        {
            tracing::warn!(category = "session", error = %e, "Failed to persist history on disconnect");
        }
    }
}

#[cfg(test)]
mod detached_delivery_tests {
    use super::*;

    /// [detached-delivery regression] The consumer must run the stream to its
    /// End event even when the WS client is ALREADY gone: the turn's final
    /// reply only lands in session history (and pending-stream state is only
    /// cleaned up) if consumption reaches completion. The pre-fix code broke
    /// out of the loop on the first failed channel send, cancelling the
    /// agent mid-flight on every page switch.
    #[tokio::test]
    async fn stream_runs_to_completion_after_client_detaches() {
        let consumed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = consumed.clone();

        let events = vec![
            AgentEvent::Thinking {
                content: "thinking…".to_string(),
            },
            AgentEvent::Content {
                content: "partial".to_string(),
            },
            AgentEvent::Content {
                content: "final answer".to_string(),
            },
            AgentEvent::End {
                prompt_tokens: Some(42),
                system_prompt_tokens: None,
                tool_tokens: None,
                goal_status: None,
                end_reason: None,
            },
        ];
        let total = events.len();

        let stream: Pin<Box<dyn Stream<Item = AgentEvent> + Send>> =
            Box::pin(async_stream::stream! {
                for event in events {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    yield event;
                }
            });

        // Client detaches BEFORE the first event: drop the receiver.
        let (tx, rx) = mpsc::channel(1);
        drop(rx);

        let state = super::super::ServerState::new_for_testing().await;
        process_stream_to_channel(
            stream,
            "detached-delivery-test".to_string(),
            "hi".to_string(),
            false,
            tx,
            state,
        )
        .await;

        assert_eq!(
            consumed.load(std::sync::atomic::Ordering::SeqCst),
            total,
            "stream must be fully consumed after client detach — the final reply \
             only reaches history if consumption reaches End"
        );
    }

    #[tokio::test]
    async fn detached_stream_forwards_live_and_eof_events_onto_session_push_tx() {
        let state = super::super::ServerState::new_for_testing().await;
        let mut push_rx = state.agents.session_push_tx.subscribe();

        // 1. Detached stream without End event emits live events AND fallback `end` on push_tx.
        let stream: Pin<Box<dyn Stream<Item = AgentEvent> + Send>> =
            Box::pin(async_stream::stream! {
                yield AgentEvent::tool_call_start_with_id(
                    "shell",
                    json!({"command": "echo hi"}),
                    1,
                    "tc-1-0".to_string(),
                    1000,
                );
                yield AgentEvent::Content {
                    content: "detached delta".to_string(),
                };
            });
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        process_stream_to_channel(
            stream,
            "detached-forward-test".to_string(),
            "hi".to_string(),
            false,
            tx,
            state.clone(),
        )
        .await;

        let mut forwarded_types = Vec::new();
        while let Ok(ev) = push_rx.try_recv() {
            if ev.session_id == "detached-forward-test"
                && let Ok(val) = serde_json::from_str::<serde_json::Value>(&ev.json)
            {
                forwarded_types.push(val["type"].as_str().unwrap_or("").to_string());
            }
        }
        assert!(
            forwarded_types.contains(&"ToolCallStart".to_string()),
            "expected ToolCallStart on push_tx, got {forwarded_types:?}"
        );
        assert!(
            forwarded_types.contains(&"Content".to_string()),
            "expected Content on push_tx, got {forwarded_types:?}"
        );
        assert_eq!(
            forwarded_types.last().map(String::as_str),
            Some("end"),
            "expected EOF fallback end frame on push_tx, got {forwarded_types:?}"
        );

        // 2. Attached stream does NOT duplicate events onto session_push_tx.
        let attached_stream: Pin<Box<dyn Stream<Item = AgentEvent> + Send>> =
            Box::pin(async_stream::stream! {
                yield AgentEvent::Content {
                    content: "attached delta".to_string(),
                };
                yield AgentEvent::end();
            });
        let (att_tx, mut att_rx) = mpsc::channel(16);
        process_stream_to_channel(
            attached_stream,
            "attached-no-dup-test".to_string(),
            "hi".to_string(),
            false,
            att_tx,
            state,
        )
        .await;
        while att_rx.try_recv().is_ok() {}
        let mut dup_found = false;
        while let Ok(ev) = push_rx.try_recv() {
            if ev.session_id == "attached-no-dup-test" {
                dup_found = true;
            }
        }
        assert!(
            !dup_found,
            "attached stream must never double-emit to session_push_tx"
        );
    }
}

#[cfg(test)]
mod history_pagination_tests {
    use super::*;

    /// The WS ownership decision: first attachment claims, same principal
    /// re-attaches, a different principal is refused. Pre-ownership, any
    /// valid token could attach any sessionId and replay its history.
    #[tokio::test]
    async fn session_ownership_claims_once_and_refuses_others() {
        let manager = neomind_agent::SessionManager::memory();
        let sid = manager.create_session().await.unwrap();

        // Unclaimed → first principal claims and attaches.
        assert!(
            session_attach_allowed(&manager, &sid, "user:alice"),
            "first attachment must claim the session"
        );
        // Same principal keeps attaching.
        assert!(
            session_attach_allowed(&manager, &sid, "user:alice"),
            "the owner re-attaches freely"
        );
        // Different principal is refused — no history replay.
        assert!(
            !session_attach_allowed(&manager, &sid, "user:bob"),
            "another principal must not attach"
        );
        // Refusal must not RE-STAMP the owner to the attacker.
        assert_eq!(
            manager.session_owner(&sid).as_deref(),
            Some("user:alice"),
            "a refused attach must not steal ownership"
        );
        // API-key connections share the "apikey" bucket (single-tenant
        // admin credential): they attach as one principal.
        assert!(!session_attach_allowed(&manager, &sid, "apikey"));
    }

    /// The REST ownership guard (history/pending/delete/clear*) must give a
    /// foreign principal the same refusal the WS attach path does — the
    /// endpoints used to bypass ownership entirely. Positive test: claimed
    /// by alice → bob's request maps to FORBIDDEN.
    #[tokio::test]
    async fn rest_guard_refuses_foreign_principal() {
        let manager = neomind_agent::SessionManager::memory();
        let sid = manager.create_session().await.unwrap();
        assert!(session_attach_allowed(&manager, &sid, "user:alice"));

        // The handlers take Option<Extension<SessionInfo>>; the guard logic
        // itself is what decides FORBIDDEN — exercise it through the same
        // principal derivation the handlers use.
        assert!(
            !session_read_forbidden(&manager, &sid, "user:alice"),
            "the owner's own requests must pass"
        );
        assert!(
            session_read_forbidden(&manager, &sid, "user:bob"),
            "a foreign principal must be refused (403 path)"
        );
        // Unclaimed session: first REST touch claims it (same once-only
        // semantics as attach).
        let sid2 = manager.create_session().await.unwrap();
        assert!(
            !session_read_forbidden(&manager, &sid2, "user:bob"),
            "an unclaimed session is claimable by first touch"
        );

        // Internal IM/extension-created sessions are stamped with a non-user
        // owner so they remain invisible to REST callers and cannot be
        // hijacked via claim_session_owner, while claiming with an internal
        // owner never overwrites an existing user owner.
        let im_sid = manager.create_session().await.unwrap();
        manager.set_session_owner(&im_sid, "system:im");
        assert!(session_read_forbidden(&manager, &im_sid, "user:alice"));
        assert!(session_read_forbidden(&manager, &im_sid, "apikey"));
        assert!(!session_attach_allowed(&manager, &im_sid, "user:alice"));

        let ext_sid = manager.create_session().await.unwrap();
        assert!(manager.claim_session_owner(&ext_sid, "system:extension"));
        assert!(session_read_forbidden(&manager, &ext_sid, "user:alice"));
        assert!(session_read_forbidden(&manager, &ext_sid, "apikey"));
        assert!(!manager.claim_session_owner(&sid, "system:extension"));
        assert_eq!(manager.session_owner(&sid).as_deref(), Some("user:alice"));
    }

    #[tokio::test]
    async fn session_handlers_enforce_idor_viewer_and_admin_guards() {
        let state = crate::server::ServerState::new_for_testing().await;
        let manager = state.agents.session_manager.clone();
        let alice_sid = manager.create_session().await.unwrap();
        manager.set_session_owner(&alice_sid, "user:alice");
        let bob_sid = manager.create_session().await.unwrap();
        manager.set_session_owner(&bob_sid, "user:bob");

        let mk_user =
            |name: &str, role: crate::auth_users::UserRole| crate::auth_users::SessionInfo {
                user_id: format!("uid-{name}"),
                username: name.to_string(),
                role,
                created_at: 0,
                expires_at: i64::MAX,
            };
        let alice = mk_user("alice", crate::auth_users::UserRole::User);
        let bob = mk_user("bob", crate::auth_users::UserRole::User);
        let viewer = mk_user("view", crate::auth_users::UserRole::Viewer);
        let admin = mk_user("admin", crate::auth_users::UserRole::Admin);

        let admin_sid =
            create_session_handler(State(state.clone()), Some(Extension(admin.clone())), None)
                .await
                .unwrap()
                .0
                .data
                .unwrap()["sessionId"]
                .as_str()
                .unwrap()
                .to_string();
        assert_eq!(
            manager.session_owner(&admin_sid).as_deref(),
            Some("user:admin")
        );

        let apikey_sid = create_session_handler(State(state.clone()), None, None)
            .await
            .unwrap()
            .0
            .data
            .unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(
            manager.session_owner(&apikey_sid).as_deref(),
            Some("apikey")
        );

        let unclaimed_sid = manager.create_session().await.unwrap();

        // List filtering: strict per-principal isolation (including Admin).
        let bob_list = list_sessions_handler(
            State(state.clone()),
            Query(ListSessionsQuery {
                page: 1,
                page_size: 50,
            }),
            Some(Extension(bob.clone())),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        let bob_ids: Vec<&str> = bob_list
            .iter()
            .filter_map(|v| v.get("sessionId").and_then(|s| s.as_str()))
            .collect();
        assert!(bob_ids.contains(&bob_sid.as_str()));
        assert!(bob_ids.contains(&unclaimed_sid.as_str()));
        assert!(!bob_ids.contains(&alice_sid.as_str()));
        assert!(!bob_ids.contains(&admin_sid.as_str()));
        assert!(!bob_ids.contains(&apikey_sid.as_str()));

        let admin_list = list_sessions_handler(
            State(state.clone()),
            Query(ListSessionsQuery {
                page: 1,
                page_size: 50,
            }),
            Some(Extension(admin.clone())),
        )
        .await
        .unwrap()
        .0
        .data
        .unwrap();
        let admin_ids: Vec<&str> = admin_list
            .iter()
            .filter_map(|v| v.get("sessionId").and_then(|s| s.as_str()))
            .collect();
        assert!(admin_ids.contains(&admin_sid.as_str()));
        assert!(admin_ids.contains(&unclaimed_sid.as_str()));
        assert!(!admin_ids.contains(&alice_sid.as_str()));
        assert!(!admin_ids.contains(&bob_sid.as_str()));
        assert!(!admin_ids.contains(&apikey_sid.as_str()));

        // IDOR checks on get / update / toggle_memory / compact / chat: Bob -> Alice's session = 403.
        assert_eq!(
            get_session_handler(
                State(state.clone()),
                Path(alice_sid.clone()),
                Some(Extension(bob.clone())),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );
        assert_eq!(
            update_session_handler(
                State(state.clone()),
                Path(alice_sid.clone()),
                Some(Extension(bob.clone())),
                Json(UpdateSessionRequest {
                    title: Some("hijack".into()),
                }),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );
        assert_eq!(
            toggle_memory_handler(
                State(state.clone()),
                Path(alice_sid.clone()),
                Some(Extension(bob.clone())),
                Json(ToggleMemoryRequest { enabled: false }),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );
        assert_eq!(
            compact_session_handler(
                State(state.clone()),
                Path(alice_sid.clone()),
                Some(Extension(bob.clone())),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );

        let chat_req = ChatRequest {
            message: "hi".into(),
            session_id: None,
            images: None,
            backend_id: None,
            selected_skills: None,
            page_context: None,
            references: None,
            content_version: None,
            content_nodes: None,
            session_config: None,
            authorize_new_operation: None,
            client_request_id: None,
        };
        assert_eq!(
            chat_handler(
                State(state.clone()),
                Path(alice_sid.clone()),
                Some(Extension(bob.clone())),
                Json(chat_req.clone()),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );

        // Viewer cannot chat even on an unclaimed session.
        let viewer_sid = manager.create_session().await.unwrap();
        assert_eq!(
            chat_handler(
                State(state.clone()),
                Path(viewer_sid),
                Some(Extension(viewer)),
                Json(chat_req),
            )
            .await
            .unwrap_err()
            .status,
            axum::http::StatusCode::FORBIDDEN
        );

        // Cleanup requires Admin.
        assert_eq!(
            cleanup_sessions_handler(State(state.clone()), Some(Extension(alice)))
                .await
                .unwrap_err()
                .status,
            axum::http::StatusCode::FORBIDDEN
        );
        assert!(
            cleanup_sessions_handler(State(state), Some(Extension(admin)))
                .await
                .is_ok()
        );
    }

    fn msg(role: &str, content: &str) -> AgentMessage {
        match role {
            "user" => AgentMessage::user(content),
            _ => AgentMessage::assistant(content),
        }
    }

    /// A realistic alternating history: user turn followed by an assistant
    /// turn stored as THREE adjacent records (thinking+tools / tool result /
    /// content-only) — the fragmentation `mergeMessagesForDisplay` heals on
    /// the frontend and the fragment guard must not split here.
    fn history(turns: usize) -> Vec<AgentMessage> {
        let mut h = Vec::new();
        for i in 0..turns {
            h.push(msg("user", &format!("q{}", i)));
            h.push(msg("assistant", &format!("a{}-tools", i)));
            h.push(msg("assistant", &format!("a{}-result", i)));
            h.push(msg("assistant", &format!("a{}-content", i)));
        }
        h
    }

    #[test]
    fn no_params_returns_full_history() {
        let h = history(3); // 12 records
        let (slice, has_more) = slice_history(&h, None, None);
        assert_eq!(slice.len(), 12);
        assert!(!has_more);
    }

    #[test]
    fn limit_returns_most_recent_tail() {
        let h = history(3); // 12 records
        let (slice, has_more) = slice_history(&h, Some(4), None);
        // Last turn exactly (its user message sits 4 from the end)
        assert_eq!(slice.len(), 4);
        assert_eq!(slice[0].content.to_string(), "q2");
        assert!(has_more);
    }

    #[test]
    fn fragment_guard_never_splits_an_assistant_turn() {
        let h = history(3);
        // Raw boundary 6-from-the-end lands on the tool-result record of
        // turn 1 — the guard walks back to that turn's user message.
        let (slice, has_more) = slice_history(&h, Some(6), None);
        assert_eq!(slice[0].role, "user");
        assert_eq!(slice[0].content.to_string(), "q1");
        // Walked-back boundary: turn 1 complete (4 records) + turn 2 complete (4)
        assert_eq!(slice.len(), 8);
        assert!(has_more);
    }

    #[test]
    fn before_pages_backwards_without_overlap() {
        let h = history(10); // 40 records
        // Page 1: newest 8 (two whole turns)
        let (p1, more1) = slice_history(&h, Some(8), None);
        assert_eq!(p1.len(), 8);
        assert!(more1);
        // Page 2: before = total - loaded = 32 → records [24, 32)
        let (p2, more2) = slice_history(&h, Some(8), Some(32));
        assert_eq!(p2.len(), 8);
        assert!(more2);
        // No overlap between pages
        assert_ne!(p1[0].content.to_string(), p2[0].content.to_string());
        assert_eq!(p2[7].content.to_string(), "a7-content");
        // Final page walks to the very start
        let (p5, more5) = slice_history(&h, Some(8), Some(8));
        assert_eq!(p5[0].content.to_string(), "q0");
        assert!(!more5);
    }

    #[test]
    fn before_clamps_past_end_and_zero_limit_means_full() {
        let h = history(2);
        let (slice, _) = slice_history(&h, Some(10), Some(9999)); // before > total
        assert_eq!(slice.len(), 8); // everything (limit 10 > 8)
        let (full, has_more) = slice_history(&h, Some(0), None); // 0 = no paging
        assert_eq!(full.len(), 8);
        assert!(!has_more);
    }
}

#[cfg(test)]
mod end_token_usage_ui_tests {
    /// Mirror of the End JSON gate: only plausible meters become tokenUsage.
    fn end_ui_prompt_tokens(prompt_tokens: Option<u32>) -> Option<u32> {
        prompt_tokens.filter(|pt| neomind_core::plausible_prompt_token_meter(*pt))
    }

    #[test]
    fn invalid_end_meters_omit_ui_token_usage() {
        assert_eq!(end_ui_prompt_tokens(Some(0)), None);
        assert_eq!(end_ui_prompt_tokens(Some(u32::MAX)), None);
        assert_eq!(end_ui_prompt_tokens(None), None);
        assert_eq!(end_ui_prompt_tokens(Some(4200)), Some(4200));
    }
}

#[cfg(test)]
mod compact_clear_tests {
    use super::*;
    use axum::Router;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::post;
    use tower::ServiceExt;

    /// Six alternating user/assistant turns. Users sit at even indices;
    /// with the last-3 protection the 3rd-from-last user is at index 6.
    async fn seeded_state() -> (crate::server::ServerState, String) {
        let state = crate::server::ServerState::new_for_testing().await;
        let manager = state.agents.session_manager.clone();
        let sid = manager.create_session().await.expect("session");
        let agent = manager.get_session(&sid).await.expect("agent");
        let mut history = Vec::new();
        for i in 0..6 {
            history.push(AgentMessage::user(format!("user turn {i} wording")));
            history.push(AgentMessage::assistant(format!("assistant reply {i}")));
        }
        agent.restore_history(history).await;
        (state, sid)
    }

    async fn post_json(
        state: crate::server::ServerState,
        uri: String,
    ) -> (StatusCode, serde_json::Value) {
        let app = Router::new()
            .route("/api/sessions/:id/compact", post(compact_session_handler))
            .route(
                "/api/sessions/:id/clear",
                post(clear_session_history_handler),
            )
            .with_state(state);
        let resp = app
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .method("POST")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    #[tokio::test]
    async fn first_turn_pressure_writes_automatic_summary_below_usage_threshold() {
        let state = crate::server::ServerState::new_for_testing().await;
        let manager = state.agents.session_manager.clone();
        let sid = manager.create_session().await.unwrap();
        let agent = manager.get_session(&sid).await.unwrap();
        let exact = "请在图上保留原文 厦门市集美区";
        let mut history = vec![AgentMessage::user(exact)];
        for _ in 0..12 {
            history.push(AgentMessage::assistant("tool evidence ".repeat(100)));
        }
        agent.restore_history(history).await;
        // Truncation bypass requires a plausible meter at the context-scaled
        // truncation floor (bill-first; not a 1-token stand-in that looks like T4 0.5% spam).
        let max_ctx = state
            .agents
            .session_manager
            .get_agent_llm(&sid)
            .await
            .expect("session llm")
            .max_context_length()
            .await
            .max(1);
        let floor = crate::handlers::summarization::auto_summarize_truncation_floor(max_ctx);
        let pt = ((max_ctx as f64) * floor).ceil() as u32;
        let out = crate::handlers::summarization::trigger_summarization(
            &sid,
            &state,
            Some(pt),
            false,
            true,
        )
        .await
        .unwrap();
        assert!(out.summarized_messages > 0);
        let metadata = manager.session_store().get_session_metadata(&sid).unwrap();
        assert!(metadata.conversation_summary.is_some());
        assert!(metadata.summary_up_to_index.unwrap() > 0);
        let after = manager.get_history(&sid).await.unwrap();
        assert_eq!(after[0].content.as_ref(), exact);
        assert_eq!(
            after.len(),
            13,
            "compaction changes context selection, not stored chat history"
        );
    }

    /// Force-compact on a session with no LLM backend must still write a
    /// (deterministic-fallback) summary, advance past protected users while
    /// preserving them in the deterministic verbatim block, and report fallback.
    #[tokio::test]
    async fn compact_writes_fallback_and_advances_with_verbatim_block() {
        let (state, sid) = seeded_state().await;
        let manager = state.agents.session_manager.clone();
        let (status, body) = post_json(state, format!("/api/sessions/{}/compact", sid)).await;
        assert_eq!(status, StatusCode::OK);
        let data = &body["data"];
        assert!(
            data["summarizedMessages"].as_u64().unwrap_or(0) > 0,
            "force mode must summarize something: {data}"
        );
        assert_eq!(
            data["fallbackUsed"],
            serde_json::json!(true),
            "no LLM backend in the test state → deterministic fallback"
        );
        let usage = data["tokenUsage"]
            .as_object()
            .expect("compact must return post-summary tokenUsage for the meter");
        assert!(
            usage["promptTokens"].as_u64().unwrap_or(0) > 0,
            "post-compact usage must be a positive estimate: {usage:?}"
        );
        assert!(
            usage["maxContextTokens"].as_u64().unwrap_or(0) > 0,
            "maxContextTokens required for the ring denominator: {usage:?}"
        );

        // 12 messages (6 alternating turns, no tool groups): half = 6 → covers 0..=5.
        let store = manager.session_store();
        let meta = store.get_session_metadata(&sid).expect("metadata");
        assert_eq!(
            meta.summary_up_to_index,
            Some(5),
            "first half of 12 alternating messages covers 0..=5"
        );
        let summary = meta.conversation_summary.expect("summary written");
        assert!(
            summary.contains("user turn 0 wording"),
            "verbatim user block carries covered user wording: {summary}"
        );
        assert!(
            summary.contains("<!-- neomind:verbatim-user-messages:start -->"),
            "deterministic verbatim user block must be attached: {summary}"
        );

        manager.remove_session(&sid).await.unwrap();
    }

    /// `/clear` keeps the session but empties history and resets any stored
    /// summary — the ghost-summary invariant.
    #[tokio::test]
    async fn clear_resets_history_and_summary() {
        let (state, sid) = seeded_state().await;
        let manager = state.agents.session_manager.clone();

        // Compact first so a summary exists to reset.
        let (status, _) = post_json(state.clone(), format!("/api/sessions/{}/compact", sid)).await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            manager
                .session_store()
                .get_session_metadata(&sid)
                .unwrap()
                .conversation_summary
                .is_some()
        );

        let (status, body) = post_json(state, format!("/api/sessions/{}/clear", sid)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["data"]["cleared"], serde_json::json!(true));

        let history = manager.get_history(&sid).await.expect("history");
        assert!(history.is_empty(), "history must be empty after clear");
        let meta = manager.session_store().get_session_metadata(&sid).unwrap();
        assert!(
            meta.conversation_summary.is_none() && meta.summary_up_to_index.is_none(),
            "stored summary must be reset with the history"
        );

        manager.remove_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn compact_returns_409_conflict_when_session_compacting() {
        let (state, sid) = seeded_state().await;
        let manager = state.agents.session_manager.clone();
        let _guard = manager
            .try_begin_compacting(&sid)
            .expect("must acquire compacting lock");

        let (status, body) =
            post_json(state.clone(), format!("/api/sessions/{}/compact", sid)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body["error"]["code"],
            serde_json::json!("SESSION_COMPACTING")
        );

        drop(_guard);
        let (status_after, _) = post_json(state, format!("/api/sessions/{}/compact", sid)).await;
        assert_eq!(status_after, StatusCode::OK);
        manager.remove_session(&sid).await.unwrap();
    }

    #[tokio::test]
    async fn compact_returns_409_conflict_when_session_streaming_and_get_exposes_is_compacting() {
        let (state, sid) = seeded_state().await;
        let manager = state.agents.session_manager.clone();

        let (tx, _rx) = tokio::sync::watch::channel(false);
        let token = manager
            .register_cancel_sender(&sid, tx)
            .await
            .expect("must register cancel sender");

        let (status, body) =
            post_json(state.clone(), format!("/api/sessions/{}/compact", sid)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            body["error"]["code"],
            serde_json::json!("SESSION_STREAMING")
        );

        manager.remove_cancel_sender(&sid, token).await;

        let _compact_guard = manager
            .try_begin_compacting(&sid)
            .expect("must acquire compacting lock");
        let app = axum::Router::new()
            .route(
                "/api/sessions/:id",
                axum::routing::get(super::get_session_handler),
            )
            .with_state(state);
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(format!("/api/sessions/{}", sid))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let get_body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(get_body["data"]["isCompacting"], serde_json::json!(true));

        drop(_compact_guard);
        manager.remove_session(&sid).await.unwrap();
    }

    #[test]
    fn should_auto_resume_after_compaction_gates_strictly_to_incomplete_budget_exhaustion() {
        use neomind_agent::agent::task_continuity::{StreamEndReason, SystemGoalStatus};

        let incomplete = SystemGoalStatus::Incomplete {
            reason: "missing".into(),
            operation_id: None,
        };

        // 1. Routine 60% completion (not forced, not truncated): NEVER auto-resume.
        assert!(!super::should_auto_resume_after_compaction(
            0,
            false,
            false,
            true,
            false,
            Some(StreamEndReason::Normal),
            Some(&SystemGoalStatus::NotApplicable),
        ));

        // 2. force_budget_recover on NotApplicable / Incomplete: MUST auto-resume.
        assert!(super::should_auto_resume_after_compaction(
            0,
            true,
            true,
            true,
            false,
            Some(StreamEndReason::Normal),
            Some(&SystemGoalStatus::NotApplicable),
        ));
        assert!(super::should_auto_resume_after_compaction(
            0,
            true,
            false,
            false,
            false,
            None,
            Some(&incomplete),
        ));

        // 3. history_truncated + tool activity + CannotContinue or Incomplete: MUST auto-resume.
        assert!(super::should_auto_resume_after_compaction(
            0,
            false,
            true,
            true,
            false,
            Some(StreamEndReason::CannotContinue),
            Some(&SystemGoalStatus::NotApplicable),
        ));
        assert!(super::should_auto_resume_after_compaction(
            0,
            false,
            true,
            true,
            false,
            Some(StreamEndReason::Normal),
            Some(&incomplete),
        ));

        // 4. Hard cap (at most 1 auto-resume per user turn).
        assert!(!super::should_auto_resume_after_compaction(
            1,
            true,
            true,
            true,
            false,
            Some(StreamEndReason::CannotContinue),
            Some(&incomplete),
        ));

        // 5. Pending confirmation must stop and wait for user.
        assert!(!super::should_auto_resume_after_compaction(
            0,
            true,
            true,
            true,
            true,
            Some(StreamEndReason::Normal),
            Some(&incomplete),
        ));

        // 6. Cancelled / Interrupted / Timeout / Error must NEVER auto-resume.
        for reason in [
            StreamEndReason::Cancelled,
            StreamEndReason::Interrupted,
            StreamEndReason::Timeout,
            StreamEndReason::Error,
        ] {
            assert!(!super::should_auto_resume_after_compaction(
                0,
                true,
                true,
                true,
                false,
                Some(reason),
                Some(&incomplete),
            ));
        }

        // 7. Cancelled goals must NEVER auto-resume.
        assert!(!super::should_auto_resume_after_compaction(
            0,
            true,
            true,
            true,
            false,
            Some(StreamEndReason::Normal),
            Some(&SystemGoalStatus::Cancelled),
        ));
    }

    #[test]
    fn offset_tool_round_keeps_resumed_rounds_monotonic() {
        assert_eq!(super::offset_tool_round(None, 0), None);
        assert_eq!(super::offset_tool_round(None, 3), None);
        assert_eq!(super::offset_tool_round(Some(1), 0), Some(1));
        assert_eq!(super::offset_tool_round(Some(1), 2), Some(3));
        assert_eq!(super::offset_tool_round(Some(2), 2), Some(4));
        assert_eq!(
            super::offset_tool_round(Some(1), usize::MAX),
            Some(usize::MAX)
        );
    }

    #[tokio::test]
    async fn pending_stream_handler_reports_running_bg_tasks_and_auto_continue_flag() {
        let state = ServerState::new_for_testing().await;
        let sid = state
            .agents
            .session_manager
            .create_session()
            .await
            .expect("create session");
        let pending = PendingStreamState::new(sid.clone(), String::new()).with_auto_continue(true);
        state
            .agents
            .session_manager
            .session_store()
            .save_pending_stream(&pending)
            .expect("save pending");

        let Json(ApiResponse { data, .. }) =
            super::get_pending_stream_handler(State(state.clone()), Path(sid.clone()), None)
                .await
                .expect("handler succeeds");
        let payload = data.expect("payload present");
        assert_eq!(payload["hasPending"], true);
        assert_eq!(payload["isAutoContinue"], true);
        assert_eq!(payload["autoWakeSuppressed"], false);
        assert_eq!(payload["isActive"], false);
        assert!(payload["runningBackgroundTasks"].is_array());

        // Image-only user turn (empty user_message, is_auto_continue = false) must NOT be misclassified.
        let image_pending = PendingStreamState::new(sid.clone(), String::new());
        state
            .agents
            .session_manager
            .session_store()
            .save_pending_stream(&image_pending)
            .expect("save image pending");
        let Json(ApiResponse { data, .. }) =
            super::get_pending_stream_handler(State(state), Path(sid), None)
                .await
                .expect("handler succeeds");
        let image_payload = data.expect("image payload present");
        assert_eq!(image_payload["hasPending"], true);
        assert_eq!(image_payload["isAutoContinue"], false);
    }

    #[tokio::test]
    async fn create_initial_pending_snapshot_uses_provisional_turn_id_and_overwrites_stale() {
        let state = ServerState::new_for_testing().await;
        let sid = state
            .agents
            .session_manager
            .create_session()
            .await
            .expect("create session");
        let store = state.agents.session_manager.session_store();

        // 1. Live non-stale snapshot belongs to Turn 1 -> concurrent Turn 2 gets None and cannot clobber it.
        let mut live = PendingStreamState::new(sid.clone(), "turn1".into());
        live.turn_id = Some("turn-live-1".into());
        store.save_pending_stream(&live).expect("save live");
        assert!(super::create_initial_pending_snapshot(&state, &sid, "turn2").is_none());
        assert_eq!(
            store
                .get_pending_stream(&sid)
                .unwrap()
                .unwrap()
                .turn_id
                .as_deref(),
            Some("turn-live-1")
        );

        // 2. Stale (>10m) snapshot -> replaced with provisional turn_id and removable via delete_if_turn.
        let mut stale = PendingStreamState::new(sid.clone(), "old".into());
        stale.updated_at = chrono::Utc::now().timestamp() - 700;
        stale.turn_id = Some("turn-stale".into());
        store.save_pending_stream(&stale).expect("save stale");
        let prov = super::create_initial_pending_snapshot(&state, &sid, "fresh")
            .expect("stale snapshot must be replaced with provisional turn_id");
        assert!(prov.starts_with("pending-"));
        assert_eq!(
            store
                .get_pending_stream(&sid)
                .unwrap()
                .unwrap()
                .turn_id
                .as_deref(),
            Some(prov.as_str())
        );
        // Live turn mismatch cannot delete provisional snapshot, matching provisional id cleans it up.
        store
            .delete_pending_stream_if_turn(&sid, "turn-live-1")
            .unwrap();
        assert!(store.get_pending_stream(&sid).unwrap().is_some());
        store.delete_pending_stream_if_turn(&sid, &prov).unwrap();
        assert!(store.get_pending_stream(&sid).unwrap().is_none());
    }

    #[tokio::test]
    async fn preempted_auto_continue_drops_forwarded_push_events() {
        let state = ServerState::new_for_testing().await;
        let mut push_rx = state.agents.session_push_tx.subscribe();
        let preempted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (fwd_tx, mut fwd_rx) = tokio::sync::mpsc::channel::<super::StreamEvent>(8);
        let push_tx = state.agents.session_push_tx.clone();
        let fwd_preempted = preempted.clone();
        let fwd_task = tokio::spawn(async move {
            while let Some(ev) = fwd_rx.recv().await {
                if !super::should_forward_auto_continue_event(&fwd_preempted) {
                    continue;
                }
                let _ = push_tx.send(crate::server::state::SessionPushEvent {
                    session_id: "s-preempt".to_string(),
                    json: ev.json,
                });
            }
        });

        fwd_tx
            .send(super::StreamEvent {
                json: r#"{"type":"Content","content":"before"}"#.to_string(),
            })
            .await
            .unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(1), push_rx.recv())
            .await
            .expect("first push")
            .expect("open");
        assert!(first.json.contains("before"));

        preempted.store(true, std::sync::atomic::Ordering::Release);
        fwd_tx
            .send(super::StreamEvent {
                json: r#"{"type":"Content","content":"\n\n[Interrupted]"}"#.to_string(),
            })
            .await
            .unwrap();
        fwd_tx
            .send(super::StreamEvent {
                json: r#"{"type":"end","sessionId":"s-preempt","isAutoContinue":true}"#.to_string(),
            })
            .await
            .unwrap();
        drop(fwd_tx);
        fwd_task.await.unwrap();

        assert!(
            push_rx.try_recv().is_err(),
            "preempted auto_continue must not forward [Interrupted] or end frames onto session_push_tx"
        );
    }
}

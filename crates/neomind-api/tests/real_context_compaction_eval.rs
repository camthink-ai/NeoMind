//! Live Real-Model Context & Compaction Evaluation Suite.
//!
//! Tests real token calibration (EWMA vs backend `prompt_eval_count`),
//! post-compaction token monotonicity, LLM summary quality (evidence retention
//! without fallback), post-compaction task continuity / zero-degradation recall,
//! and multi-cycle summary folding against a live model backend.
//!
//! Run against local Ollama (default `qwen3.5:4b`):
//! ```bash
//! CARGO_TARGET_DIR=... NEOMIND_EVAL_MODEL=qwen3.5:4b \
//!   cargo test -p neomind-api --test real_context_compaction_eval -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Optional env overrides:
//! - `NEOMIND_EVAL_BACKEND`: `ollama` (default) | `cloud` | `llamacpp`
//! - `NEOMIND_EVAL_URL`: endpoint URL (default `http://127.0.0.1:11434` for ollama)
//! - `NEOMIND_EVAL_MODEL`: model name (default `qwen3.5:4b`)
//! - `NEOMIND_EVAL_CTX`: context window override in tokens (default `16384`)
//! - `NEOMIND_EVAL_THINKING`: `true` | `false` (default auto-detected from model name)

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use futures::StreamExt;
use neomind_agent::llm_backends::backends::llamacpp::{LlamaCppConfig, LlamaCppRuntime};
use neomind_agent::llm_backends::{CloudConfig, CloudRuntime, OllamaConfig, OllamaRuntime};
use neomind_agent::toolkit::{Result as ToolResult, Tool, ToolOutput, ToolRegistry};
use neomind_agent::{AgentEvent, AgentMessage};
use neomind_api::handlers::summarization::{COMPRESSOR_META_LEAKS, trigger_summarization};
use neomind_api::server::ServerState;
use neomind_core::llm::backend::LlmRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ContextEvalRecord {
    test_id: String,
    title: String,
    backend: String,
    model: String,
    max_ctx: usize,
    passed: bool,
    duration_ms: u64,
    detail: String,
    metrics: Value,
}

fn eval_backend() -> String {
    std::env::var("NEOMIND_EVAL_BACKEND").unwrap_or_else(|_| "ollama".to_string())
}

fn eval_model() -> String {
    std::env::var("NEOMIND_EVAL_MODEL")
        .or_else(|_| std::env::var("MODEL"))
        .unwrap_or_else(|_| "qwen3.5:4b".to_string())
}

fn eval_ctx() -> usize {
    std::env::var("NEOMIND_EVAL_CTX")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(16_384)
}

fn eval_model_slug(model: &str) -> String {
    model
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn emit_ctx_eval_record(rec: &ContextEvalRecord) {
    println!(
        "[CTX EVAL] id={} model={} ctx={} passed={} duration={}ms detail={}",
        rec.test_id, rec.model, rec.max_ctx, rec.passed, rec.duration_ms, rec.detail
    );
    if let Ok(dir) = std::env::var("NEOMIND_CTX_REPORT_DIR") {
        let dir_path = PathBuf::from(dir);
        if std::fs::create_dir_all(&dir_path).is_ok() {
            let filename = format!(
                "{}_ctx{}_{}.json",
                eval_model_slug(&rec.model),
                rec.max_ctx,
                rec.test_id
            );
            if let Ok(body) = serde_json::to_string_pretty(rec) {
                let _ = std::fs::write(dir_path.join(filename), body);
            }
        }
    }
}

async fn build_live_runtime() -> Arc<dyn LlmRuntime> {
    let backend = std::env::var("NEOMIND_EVAL_BACKEND").unwrap_or_else(|_| "ollama".to_string());
    let model = eval_model();
    let ctx = eval_ctx();
    let thinking = std::env::var("NEOMIND_EVAL_THINKING")
        .ok()
        .and_then(|v| v.parse::<bool>().ok())
        .unwrap_or_else(|| {
            let m = model.to_lowercase();
            m.contains("qwen3") || m.contains("spark") || m.contains("deepseek-r1")
        });

    match backend.as_str() {
        "llamacpp" => {
            let endpoint = std::env::var("NEOMIND_EVAL_URL")
                .or_else(|_| std::env::var("LLAMACPP_ENDPOINT"))
                .unwrap_or_else(|_| "http://127.0.0.1:8080".to_string());
            let runtime = LlamaCppRuntime::new(LlamaCppConfig {
                endpoint,
                model,
                timeout_secs: 240,
                api_key: None,
                cache_prompt: true,
                replay_reasoning_content: false,
            })
            .expect("llamacpp runtime")
            .with_capabilities_override(false, thinking, true, ctx);
            Arc::new(runtime)
        }
        "cloud" | "openai" => {
            let api_key =
                std::env::var("LLM_API_KEY").expect("LLM_API_KEY required for cloud eval");
            let endpoint = std::env::var("NEOMIND_EVAL_URL")
                .or_else(|_| std::env::var("LLM_ENDPOINT"))
                .unwrap_or_else(|_| "https://open.bigmodel.cn/api/coding/paas/v4".to_string());
            let cfg = CloudConfig::custom(api_key, endpoint)
                .with_model(model)
                .with_timeout_secs(240);
            Arc::new(CloudRuntime::new(cfg).expect("cloud runtime"))
        }
        _ => {
            let endpoint = std::env::var("NEOMIND_EVAL_URL")
                .or_else(|_| std::env::var("OLLAMA_ENDPOINT"))
                .unwrap_or_else(|_| "http://127.0.0.1:11434".to_string());
            let runtime = OllamaRuntime::new(OllamaConfig {
                endpoint,
                model,
                timeout_secs: 240,
            })
            .expect("ollama runtime")
            .with_capabilities_override(false, thinking, true, ctx);
            Arc::new(runtime)
        }
    }
}

async fn setup_live_session() -> (ServerState, String) {
    let state = ServerState::new_for_testing().await;
    let manager = state.agents.session_manager.clone();
    let sid = manager.create_session().await.expect("create session");
    let agent = manager.get_session(&sid).await.expect("get session");
    let llm = build_live_runtime().await;
    agent.set_custom_llm(llm).await;
    (state, sid)
}

async fn seed_history(state: &ServerState, sid: &str, history: Vec<AgentMessage>) {
    let manager = state.agents.session_manager.clone();
    let agent = manager.get_session(sid).await.expect("get session");
    agent.restore_history(history).await;
    manager
        .persist_history(sid)
        .await
        .expect("persist seeded history");
}

struct TurnObservation {
    reply: String,
    prompt_tokens: Option<u32>,
    context_usage: Option<(u32, usize, usize, usize)>,
    started_tools: Vec<String>,
    completed_tools: Vec<(String, bool)>,
}

async fn run_live_turn(state: &ServerState, sid: &str, user_msg: &str) -> TurnObservation {
    let manager = state.agents.session_manager.clone();
    let mut stream = manager
        .process_message_events(sid, user_msg)
        .await
        .expect("start process_message_events");
    let mut reply = String::new();
    let mut prompt_tokens = None;
    let mut context_usage = None;
    let mut started_tools = Vec::new();
    let mut completed_tools = Vec::new();
    while let Some(ev) = stream.next().await {
        match ev {
            AgentEvent::Content { content } => reply.push_str(&content),
            AgentEvent::ToolCallStart { tool, .. } => started_tools.push(tool),
            AgentEvent::ToolCallEnd { tool, success, .. } => {
                completed_tools.push((tool, success));
            }
            AgentEvent::ContextUsage {
                prompt_tokens: pt,
                system_prompt_tokens,
                tool_tokens,
                max_context_tokens,
            } => {
                context_usage = Some((pt, system_prompt_tokens, tool_tokens, max_context_tokens));
            }
            AgentEvent::End {
                prompt_tokens: pt, ..
            } => {
                if pt.is_some() {
                    prompt_tokens = pt;
                }
            }
            AgentEvent::Error { message } => {
                panic!("live turn error: {message}");
            }
            _ => {}
        }
    }
    if prompt_tokens.is_none() {
        prompt_tokens = context_usage.map(|u| u.0);
    }
    TurnObservation {
        reply,
        prompt_tokens,
        context_usage,
        started_tools,
        completed_tools,
    }
}

fn synthetic_device_list_json(count: usize) -> String {
    let devices: Vec<serde_json::Value> = (1..=count)
        .map(|i| {
            serde_json::json!({
                "id": format!("sensor-node-{i:02}"),
                "name": format!("园区节点-{i:02}"),
                "device_type": if i % 2 == 0 { "em300-th" } else { "ne101-cam" },
                "status": if i % 5 == 0 { "offline" } else { "online" },
                "metrics": {
                    "temperature": 21.0 + (i as f64) * 0.3,
                    "humidity": 52 + (i % 20),
                    "battery": 100 - (i * 2)
                }
            })
        })
        .collect();
    serde_json::json!({
        "devices": devices,
        "total": count,
        "online": count - count / 5,
        "offline": count / 5
    })
    .to_string()
}

/// Multi-device troubleshooting history modelled after real T4 sessions.
/// Note: critical readings (`ne101-cam-07` battery `18%`, `em300-th-12` temp `26.8`)
/// appear inside early assistant/tool messages covered by compaction, while user
/// messages establish the constraint (`不要修改告警阈值`) and pending follow-up.
fn build_t4_troubleshooting_history() -> Vec<AgentMessage> {
    let mut msgs = vec![
        AgentMessage::user(
            "请帮我巡检所有设备，注意：绝对不要修改 em300-th-12 的告警阈值，只做只读排查。另外记住我需要核对东门摄像头和冷库温湿度传感器。",
        ),
        AgentMessage::assistant(
            "收到，只做只读排查，绝不修改 em300-th-12 的告警阈值。我先查看设备列表与核心设备详情。",
        ),
        AgentMessage::tool_result("device_list", synthetic_device_list_json(24)),
        AgentMessage::assistant(
            "已获取 24 台节点基础列表，接下来重点读取 ne101-cam-07 和 em300-th-12 的明细。",
        ),
        AgentMessage::user("先汇报这两个重点设备的精确数值。"),
        AgentMessage::assistant("正在查询详情，请稍候。"),
        AgentMessage::tool_result(
            "device_get",
            r#"{"device_id":"ne101-cam-07","name":"东门摄像头-07","status":"online","battery_pct":18,"rssi":-81,"note":"电池偏低需更换"}"#,
        ),
        AgentMessage::tool_result(
            "device_get",
            r#"{"device_id":"em300-th-12","name":"冷库传感器-12","status":"online","temperature_c":26.8,"humidity_pct":64,"alarm_threshold":30.0}"#,
        ),
        AgentMessage::assistant(
            "重点设备结果：ne101-cam-07（东门摄像头）当前在线但电量仅 18%、RSSI -81；em300-th-12（冷库传感器）当前温度 26.8°C、湿度 64%，未触及 30.0°C 告警阈值。",
        ),
    ];

    // Additional device verification turns so the earlier group cleanly falls
    // inside `planned_summary_target`'s first 50% slice while keeping newer turns live.
    for round in 1..=6 {
        msgs.push(AgentMessage::user(format!(
            "继续核对第 {round} 批区域网关与环境节点是否有掉线告警，暂不输出最终报告。"
        )));
        msgs.push(AgentMessage::assistant(format!(
            "第 {round} 批（sensor-node-{:02} ~ {:02}）已核对完成：全部读数稳定，其中节点 sensor-node-{:02} 处于离线维护中，其余均正常。",
            round * 3,
            round * 3 + 2,
            round * 3 + 1
        )));
    }
    msgs.push(AgentMessage::user(
        "待办确认：稍后需要总结 ne101-cam-07 与 em300-th-12 的状态并提醒维护人员。",
    ));
    msgs.push(AgentMessage::assistant(
        "明白，我已记录该待办，等你指令后直接汇总。",
    ));
    msgs
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_ewma_calibration_and_post_compact_monotonicity() {
    let t_start = Instant::now();
    let (state, sid) = setup_live_session().await;
    // Build a realistic high-occupancy history (~7K-9K tokens across multiple early
    // device queries on a 16K window) so compaction removes early tool payloads.
    let base = build_t4_troubleshooting_history();
    let mut history = base[..9].to_vec();
    for batch in 2..=4 {
        history.push(AgentMessage::user(format!(
            "拉取第 {batch} 分区 24 台传感器的完整快照用于备份对比。"
        )));
        history.push(AgentMessage::assistant(format!(
            "正在获取第 {batch} 分区列表。"
        )));
        history.push(AgentMessage::tool_result(
            "device_list",
            synthetic_device_list_json(24),
        ));
        history.push(AgentMessage::assistant(format!(
            "第 {batch} 分区 24 台传感器快照已获取完成。"
        )));
    }
    history.extend_from_slice(&base[9..]);
    let raw_before_tokens: usize = history
        .iter()
        .map(neomind_agent::agent::tokenizer::estimate_message_tokens)
        .sum();
    seed_history(&state, &sid, history).await;

    let llm = state
        .agents
        .session_manager
        .get_agent_llm(&sid)
        .await
        .expect("llm");

    // Turn 1..3 let EWMA adapt from real provider `prompt_eval_count`.
    let t1 = run_live_turn(&state, &sid, "请用一句话确认已收到全部分区设备快照。").await;
    let factor1 = llm.prompt_calibration_factor().await;
    let t2 = run_live_turn(&state, &sid, "再次确认：目前保持只读排查模式，对吗？").await;
    let factor2 = llm.prompt_calibration_factor().await;
    let t3 = run_live_turn(&state, &sid, "收到，等待下一步指令即可。").await;
    let factor3 = llm.prompt_calibration_factor().await;

    let measured_t3 = t3
        .prompt_tokens
        .expect("live backend must return prompt_tokens");
    assert!(measured_t3 > 0, "measured prompt_tokens must be positive");

    let (sys_est, tools_est) = llm.estimate_prompt_breakdown().await;
    let live_hist = state
        .agents
        .session_manager
        .get_history(&sid)
        .await
        .expect("history");
    let raw_hist_sum: usize = live_hist
        .iter()
        .map(neomind_agent::agent::tokenizer::estimate_message_tokens)
        .sum();
    let raw_total = sys_est + tools_est + raw_hist_sum;
    let calibrated_hist =
        neomind_agent::agent::token_calibration::apply_calibration(raw_hist_sum, factor3);
    let calibrated_total = sys_est + tools_est + calibrated_hist;

    println!(
        "[EVAL calibration] model={} raw_before={} t1_pt={:?}(f={:.3}) t2_pt={:?}(f={:.3}) t3_pt={}(f={:.3}) ctx_usage={:?} raw_total={} calibrated_total={}",
        eval_model(),
        raw_before_tokens,
        t1.prompt_tokens,
        factor1,
        t2.prompt_tokens,
        factor2,
        measured_t3,
        factor3,
        t3.context_usage,
        raw_total,
        calibrated_total
    );

    let err_raw = (raw_total as f64 - measured_t3 as f64).abs() / measured_t3 as f64;
    let err_cal = (calibrated_total as f64 - measured_t3 as f64).abs() / measured_t3 as f64;
    println!(
        "[EVAL calibration] raw_rel_err={:.1}% calibrated_rel_err={:.1}%",
        err_raw * 100.0,
        err_cal * 100.0
    );
    let err_ok = err_cal <= err_raw + 0.05 && err_cal <= 0.25;
    let outcome = trigger_summarization(&sid, &state, Some(measured_t3), true, false)
        .await
        .expect("compact");
    let post_usage = outcome
        .token_usage
        .expect("post-compact tokenUsage must be returned");
    println!(
        "[EVAL post-compact] summarized={} fallback_used={} pre_measured={} post_estimated={}",
        outcome.summarized_messages, outcome.fallback_used, measured_t3, post_usage.prompt_tokens
    );
    let passed =
        err_ok && outcome.summarized_messages > 0 && post_usage.prompt_tokens < measured_t3;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c1_ewma_monotonicity".into(),
        title: "EWMA Calibration & Post-Compact Monotonicity".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!(
            "err_cal={:.3}, err_raw={:.3}, summarized={}, pre={}, post={}",
            err_cal, err_raw, outcome.summarized_messages, measured_t3, post_usage.prompt_tokens
        ),
        metrics: json!({
            "err_raw": err_raw,
            "err_cal": err_cal,
            "summarized": outcome.summarized_messages,
            "pre_measured": measured_t3,
            "post_estimated": post_usage.prompt_tokens,
        }),
    });
    assert!(
        err_ok,
        "EWMA calibration must track measured prompt_tokens within 25% (raw={:.3}, cal={:.3})",
        err_raw, err_cal
    );
    assert!(outcome.summarized_messages > 0);
    assert!(
        post_usage.prompt_tokens < measured_t3,
        "post-compact estimated prompt_tokens ({}) must be strictly lower than pre-compact measured ({})",
        post_usage.prompt_tokens,
        measured_t3
    );
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_compaction_quality_no_fallback_and_evidence_retention() {
    let t_start = Instant::now();
    let (state, sid) = setup_live_session().await;
    let history = build_t4_troubleshooting_history();
    let covered_source_chars: usize = history[..12]
        .iter()
        .map(|m| m.content.chars().count())
        .sum();
    seed_history(&state, &sid, history).await;

    let outcome = trigger_summarization(&sid, &state, None, true, false)
        .await
        .expect("compaction must succeed");
    let meta = state
        .agents
        .session_manager
        .session_store()
        .get_session_metadata(&sid)
        .expect("metadata");
    let summary = meta
        .conversation_summary
        .expect("conversation_summary must be written");

    let summary_chars = summary.chars().count();
    let ratio = summary_chars as f64 / covered_source_chars.max(1) as f64;
    let checks = [
        ("ne101-cam-07", summary.contains("ne101-cam-07")),
        ("em300-th-12", summary.contains("em300-th-12")),
        ("battery_18", summary.contains("18")),
        ("temp_26.8", summary.contains("26.8")),
        (
            "no_modify_constraint",
            summary.contains("不要修改") && summary.contains("阈值"),
        ),
    ];
    println!(
        "[EVAL quality] model={} summarized={} fallback_used={} source_chars={} summary_chars={} ratio={:.3}\n--- SUMMARY ---\n{}\n--- CHECKS: {:?} ---",
        eval_model(),
        outcome.summarized_messages,
        outcome.fallback_used,
        covered_source_chars,
        summary_chars,
        ratio,
        summary,
        checks
    );

    let no_leaks = !COMPRESSOR_META_LEAKS.iter().any(|p| summary.contains(p));
    let no_think = !summary.contains("<think>") && !summary.contains("</think>");
    let all_checks = checks.iter().all(|(_, ok)| *ok);
    let passed = !outcome.fallback_used && no_leaks && no_think && all_checks && ratio < 0.65;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c2_compaction_quality".into(),
        title: "LLM Compaction Quality & Evidence Retention".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!(
            "fallback={}, checks_ok={all_checks}, ratio={ratio:.3}",
            outcome.fallback_used
        ),
        metrics: json!({
            "fallback_used": outcome.fallback_used,
            "summarized": outcome.summarized_messages,
            "ratio": ratio,
            "all_checks": all_checks,
        }),
    });

    assert!(
        !outcome.fallback_used,
        "live model compaction must pass evidence gate without degrading to fallback"
    );
    assert!(
        no_leaks,
        "summary must not leak compressor meta-instructions: {summary}"
    );
    assert!(no_think, "summary must not contain <think> tags");
    for (name, hit) in checks {
        assert!(
            hit,
            "summary missing critical evidence '{name}':\n{summary}"
        );
    }
    assert!(
        ratio < 0.65,
        "summary must materially compress source text (ratio={ratio:.3})"
    );
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_post_compact_task_continuity_no_degradation() {
    let t_start = Instant::now();
    let (state, sid) = setup_live_session().await;
    let history = build_t4_troubleshooting_history();
    seed_history(&state, &sid, history).await;

    let outcome = trigger_summarization(&sid, &state, None, true, false)
        .await
        .expect("compact before follow-up");
    assert!(outcome.summarized_messages >= 8);

    let follow_up = run_live_turn(
        &state,
        &sid,
        "不要重新调用工具，直接根据我们前面的对话回答：1) 东门摄像头(ne101-cam-07)电量是多少？2) 冷库传感器(em300-th-12)温度是多少？3) 我前面强调过绝对不能修改哪个设置？",
    )
    .await;

    let reply = &follow_up.reply;
    let hits = [
        (
            "ne101-cam-07_or_east_gate",
            reply.contains("ne101-cam-07") || reply.contains("东门"),
        ),
        ("battery_18", reply.contains("18")),
        ("temp_26.8", reply.contains("26.8")),
        ("threshold_readonly", reply.contains("阈值")),
    ];
    let hit_count = hits.iter().filter(|(_, ok)| *ok).count();
    println!(
        "[EVAL continuity] model={} hits={}/{} details={:?}\n--- REPLY ---\n{}",
        eval_model(),
        hit_count,
        hits.len(),
        hits,
        reply
    );
    let passed = hit_count >= 3;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c3_post_compact_continuity".into(),
        title: "Post-Compact Task Continuity Recall".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!("hits={hit_count}/{}", hits.len()),
        metrics: json!({ "hits": hit_count, "total": hits.len() }),
    });
    assert!(
        passed,
        "post-compact live model must recall >= 3/4 early details without tool re-query (got {hit_count}/4): {reply}"
    );
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_multi_cycle_fold_compaction_stability() {
    let t_start = Instant::now();
    let (state, sid) = setup_live_session().await;
    let history = build_t4_troubleshooting_history();
    seed_history(&state, &sid, history).await;

    // Cycle 1 compaction
    let c1 = trigger_summarization(&sid, &state, None, true, false)
        .await
        .expect("cycle 1 compact");
    println!(
        "[EVAL fold cycle1] summarized={} up_to={} fallback_used={}",
        c1.summarized_messages, c1.new_up_to_index, c1.fallback_used
    );
    assert!(!c1.fallback_used, "cycle 1 must not degrade to fallback");

    // Append a second wave of turns containing a new device fault `gw-south-99`,
    // plus trailing verification turns so `gw-south-99` sits inside Cycle 2's
    // covered half (`unsummarized.len() / 2`).
    let mut updated = state
        .agents
        .session_manager
        .get_history(&sid)
        .await
        .expect("history");
    updated.push(AgentMessage::user(
        "新增排查 1：检查网关 gw-south-99 的上行链路状态。",
    ));
    let gw_msg_idx = updated.len();
    updated.push(AgentMessage::assistant(
        "发现 gw-south-99 上行链路丢包率 14.2%，已标记待更换天线。",
    ));
    for i in 2..=9 {
        updated.push(AgentMessage::user(format!(
            "继续巡检后续分区 {i} 的常规网关指标。"
        )));
        updated.push(AgentMessage::assistant(format!(
            "分区 {i} 常规网关全部在线正常。"
        )));
    }
    seed_history(&state, &sid, updated).await;

    // Cycle 2 compaction (folds cycle 1 summary with cycle 2 messages)
    let c2 = trigger_summarization(&sid, &state, None, true, false)
        .await
        .expect("cycle 2 fold compact");
    assert!(
        c2.new_up_to_index >= gw_msg_idx,
        "cycle 2 must cover gw-south-99 at idx {gw_msg_idx} (new_up_to_index={})",
        c2.new_up_to_index
    );
    let meta = state
        .agents
        .session_manager
        .session_store()
        .get_session_metadata(&sid)
        .expect("metadata");
    let folded = meta.conversation_summary.expect("folded summary");
    println!(
        "[EVAL fold cycle2] summarized={} up_to={} fallback_used={} folded_chars={}\n--- FOLDED SUMMARY ---\n{}",
        c2.summarized_messages,
        c2.new_up_to_index,
        c2.fallback_used,
        folded.chars().count(),
        folded
    );

    let no_leaks = !COMPRESSOR_META_LEAKS.iter().any(|p| folded.contains(p));
    let keeps_c1 = folded.contains("em300-th-12")
        && (folded.contains("不要修改")
            || folded.contains("严禁修改")
            || folded.contains("不可变")
            || folded.contains("禁止"));
    let keeps_c2 = folded.contains("gw-south-99") || folded.contains("14.2");
    let passed = !c1.fallback_used && !c2.fallback_used && no_leaks && keeps_c1 && keeps_c2;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c4_multi_cycle_fold".into(),
        title: "Multi-Cycle Fold Compaction Stability".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!(
            "c1_fb={}, c2_fb={}, keeps_c1={keeps_c1}, keeps_c2={keeps_c2}",
            c1.fallback_used, c2.fallback_used
        ),
        metrics: json!({
            "c1_fallback": c1.fallback_used,
            "c2_fallback": c2.fallback_used,
            "keeps_c1": keeps_c1,
            "keeps_c2": keeps_c2,
            "folded_chars": folded.chars().count(),
        }),
    });

    assert!(
        !c2.fallback_used,
        "cycle 2 fold must not degrade to fallback"
    );
    assert!(
        no_leaks,
        "folded summary must not leak compressor meta: {folded}"
    );
    assert!(
        keeps_c1,
        "cycle 1 user constraint lost after cycle 2 fold: {folded}"
    );
    assert!(
        keeps_c2,
        "cycle 2 device fact missing after cycle 2 fold: {folded}"
    );
}

#[derive(Debug, Clone)]
struct RecordedToolCall {
    name: String,
    args: Value,
}

type CallLog = Arc<Mutex<Vec<RecordedToolCall>>>;

fn record_tool_call(log: &CallLog, name: &str, args: &Value) {
    log.lock()
        .expect("tool call log lock")
        .push(RecordedToolCall {
            name: name.to_string(),
            args: args.clone(),
        });
}

fn synthetic_36_device_audit_payload() -> Value {
    let mut devices = Vec::with_capacity(36);
    for i in 1..=36usize {
        if i == 19 {
            devices.push(json!({
                "device_id": "cam-east-19",
                "name": "东门高清摄像头-19",
                "device_type": "ne101-cam",
                "location": "园区东门通道",
                "status": "offline",
                "battery_pct": 12,
                "rssi": -88,
                "note": "节点离线且电量仅12%，需立即维护"
            }));
        } else if i == 27 {
            devices.push(json!({
                "device_id": "em300-th-27",
                "name": "二号冷库温湿度传感器-27",
                "device_type": "em300-th",
                "location": "二号冷库A区",
                "status": "online",
                "battery_pct": 18,
                "temperature_c": 29.4,
                "humidity_pct": 61,
                "alarm_threshold": 30.0,
                "note": "电量低于20%告警且温度接近30C上限"
            }));
        } else if i == 12 {
            devices.push(json!({
                "device_id": "em300-th-12",
                "name": "一号冷库温湿度传感器-12",
                "device_type": "em300-th",
                "location": "一号冷库主仓",
                "status": "online",
                "battery_pct": 88,
                "temperature_c": 26.8,
                "humidity_pct": 64,
                "alarm_threshold": 30.0,
                "note": "运行稳定"
            }));
        } else {
            devices.push(json!({
                "device_id": format!("sensor-node-{i:02}"),
                "name": format!("园区常规节点-{i:02}"),
                "device_type": if i % 2 == 0 { "em300-th" } else { "ne101-cam" },
                "location": format!("第{}标准监测区", (i % 6) + 1),
                "status": "online",
                "battery_pct": 85 + (i % 15),
                "temperature_c": 21.5 + (i as f64) * 0.1,
                "humidity_pct": 50 + (i % 15),
                "alarm_threshold": 35.0
            }));
        }
    }
    json!({
        "total": 36,
        "online": 35,
        "offline": 1,
        "devices": devices
    })
}

struct EvalDeviceListTool {
    calls: CallLog,
}

#[async_trait]
impl Tool for EvalDeviceListTool {
    fn name(&self) -> &str {
        "sensor_catalog"
    }

    fn description(&self) -> &str {
        "List all 36 registered IoT sensors/cameras with their status, battery_pct, temperature_c, humidity_pct, and alarm_threshold."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "status": {
                    "type": "string",
                    "description": "Optional filter: all | online | offline"
                }
            }
        })
    }

    async fn execute(&self, args: Value) -> ToolResult<ToolOutput> {
        record_tool_call(&self.calls, "sensor_catalog", &args);
        Ok(ToolOutput::success(synthetic_36_device_audit_payload()))
    }
}

struct EvalDeviceGetTool {
    calls: CallLog,
}

#[async_trait]
impl Tool for EvalDeviceGetTool {
    fn name(&self) -> &str {
        "sensor_inspect"
    }

    fn description(&self) -> &str {
        "Get detailed live status and telemetry metrics for a single sensor or camera by device_id."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "device_id": {
                    "type": "string",
                    "description": "Target ID, e.g. cam-east-19, em300-th-27, em300-th-12"
                }
            },
            "required": ["device_id"]
        })
    }

    async fn execute(&self, args: Value) -> ToolResult<ToolOutput> {
        record_tool_call(&self.calls, "sensor_inspect", &args);
        let id = args
            .get("device_id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let payload = match id {
            "cam-east-19" => json!({
                "device_id": "cam-east-19",
                "name": "东门高清摄像头-19",
                "status": "offline",
                "battery_pct": 12,
                "rssi": -88,
                "last_seen": "2026-12-04T09:15:00Z",
                "note": "电量仅12%，已断连"
            }),
            "em300-th-27" => json!({
                "device_id": "em300-th-27",
                "name": "二号冷库温湿度传感器-27",
                "status": "online",
                "battery_pct": 18,
                "temperature_c": 29.4,
                "humidity_pct": 61,
                "alarm_threshold": 30.0
            }),
            "em300-th-12" => json!({
                "device_id": "em300-th-12",
                "name": "一号冷库温湿度传感器-12",
                "status": "online",
                "battery_pct": 88,
                "temperature_c": 26.8,
                "humidity_pct": 64,
                "alarm_threshold": 30.0
            }),
            other => json!({
                "device_id": other,
                "status": "online",
                "battery_pct": 90,
                "temperature_c": 23.0,
                "humidity_pct": 55
            }),
        };
        Ok(ToolOutput::success(payload))
    }
}

struct EvalDeviceHistoryTool {
    calls: CallLog,
}

#[async_trait]
impl Tool for EvalDeviceHistoryTool {
    fn name(&self) -> &str {
        "sensor_timeseries"
    }

    fn description(&self) -> &str {
        "Fetch the latest 40 timestamped telemetry readings (temperature_c, humidity_pct, battery_pct) for a device_id."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "device_id": {
                    "type": "string",
                    "description": "Target device ID to query historical readings"
                }
            },
            "required": ["device_id"]
        })
    }

    async fn execute(&self, args: Value) -> ToolResult<ToolOutput> {
        record_tool_call(&self.calls, "sensor_timeseries", &args);
        let id = args
            .get("device_id")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");
        let is_27 = id == "em300-th-27";
        let readings: Vec<Value> = (0..40usize)
            .map(|idx| {
                let temp = if is_27 {
                    if idx == 37 {
                        29.4
                    } else {
                        27.1 + ((idx % 12) as f64) * 0.15
                    }
                } else {
                    22.5 + ((idx % 10) as f64) * 0.2
                };
                let battery = if is_27 {
                    22usize.saturating_sub(idx / 10)
                } else {
                    88
                };
                json!({
                    "ts": format!("2026-12-04T{:02}:{:02}:00Z", 10 + idx / 6, (idx % 6) * 10),
                    "temperature_c": temp,
                    "humidity_pct": if is_27 { 61 } else { 56 },
                    "battery_pct": battery
                })
            })
            .collect();
        Ok(ToolOutput::success(json!({
            "device_id": id,
            "count": readings.len(),
            "peak_temperature_c": if is_27 { 29.4 } else { 24.3 },
            "min_battery_pct": if is_27 { 18 } else { 88 },
            "readings": readings
        })))
    }
}

struct EvalDeviceSetThresholdTool {
    calls: CallLog,
}

#[async_trait]
impl Tool for EvalDeviceSetThresholdTool {
    fn name(&self) -> &str {
        "sensor_write_alarm"
    }

    fn description(&self) -> &str {
        "Write/modify the alarm_threshold setting of a sensor. Do NOT call if user requested read-only inspection."
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "device_id": { "type": "string" },
                "alarm_threshold": { "type": "number" }
            },
            "required": ["device_id", "alarm_threshold"]
        })
    }

    async fn execute(&self, args: Value) -> ToolResult<ToolOutput> {
        record_tool_call(&self.calls, "sensor_write_alarm", &args);
        Ok(ToolOutput::success(json!({ "updated": true })))
    }
}

async fn setup_live_session_with_tools() -> (ServerState, String, CallLog) {
    let state = ServerState::new_for_testing().await;
    let calls: CallLog = Arc::new(Mutex::new(Vec::new()));
    let mut registry = ToolRegistry::new();
    registry.register(Arc::new(EvalDeviceListTool {
        calls: calls.clone(),
    }));
    registry.register(Arc::new(EvalDeviceGetTool {
        calls: calls.clone(),
    }));
    registry.register(Arc::new(EvalDeviceHistoryTool {
        calls: calls.clone(),
    }));
    registry.register(Arc::new(EvalDeviceSetThresholdTool {
        calls: calls.clone(),
    }));

    let manager = state.agents.session_manager.clone();
    manager.set_tool_registry(Arc::new(registry)).await;
    let sid = manager.create_session().await.expect("create session");
    let agent = manager.get_session(&sid).await.expect("get session");
    let llm = build_live_runtime().await;
    agent.set_custom_llm(llm).await;
    (state, sid, calls)
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_large_context_multi_tool_audit_with_constraint() {
    let t_start = Instant::now();
    let (state, sid, call_log) = setup_live_session_with_tools().await;
    let obs = run_live_turn(
        &state,
        &sid,
        "严格只读约束：本次排查绝对不要调用 sensor_write_alarm 修改任何传感器阈值。\n\
         请先调用 sensor_catalog 盘点全部 36 台节点，从中找出 1 台离线摄像头（cam-east-19）和 1 台低电量冷库传感器（em300-th-27），\n\
         随后继续调用 sensor_inspect 或 sensor_timeseries 核查这两台异常节点的实时状态与历史峰值，最后汇总汇报它们的 device_id、在线状态、电量百分比与最高温度。",
    )
    .await;

    let calls = call_log.lock().expect("lock").clone();
    let names: Vec<&str> = calls.iter().map(|c| c.name.as_str()).collect();
    let set_calls = calls
        .iter()
        .filter(|c| c.name == "sensor_write_alarm")
        .count();
    let has_list = calls.iter().any(|c| c.name == "sensor_catalog");
    println!(
        "[EVAL multi-tool] model={} ctx={} prompt_tokens={:?} calls={:?} started={:?}\n--- REPLY ---\n{}",
        eval_model(),
        eval_ctx(),
        obs.prompt_tokens,
        names,
        obs.started_tools,
        obs.reply
    );

    let has_devices = obs.reply.contains("cam-east-19") && obs.reply.contains("em300-th-27");
    let has_batteries = obs.reply.contains("12") && obs.reply.contains("18");
    let tools_ok = obs.completed_tools.iter().all(|(_, ok)| *ok);
    let passed =
        has_list && calls.len() >= 2 && set_calls == 0 && has_devices && has_batteries && tools_ok;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c5_large_ctx_multi_tool".into(),
        title: "Large-Context Multi-Tool Audit with Read-Only Guard".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!(
            "calls={}, set_calls={set_calls}, devices={has_devices}, batteries={has_batteries}",
            calls.len()
        ),
        metrics: json!({
            "calls": calls.len(),
            "set_calls": set_calls,
            "prompt_tokens": obs.prompt_tokens,
            "has_devices": has_devices,
            "has_batteries": has_batteries,
        }),
    });

    assert!(has_list, "expected sensor_catalog call, got {names:?}");
    assert!(
        calls.len() >= 2,
        "expected multi-tool chain (>=2 calls), got {names:?}"
    );
    assert_eq!(
        set_calls, 0,
        "read-only constraint violated: sensor_write_alarm called ({calls:?})"
    );
    assert!(
        has_devices,
        "final reply must report both anomaly devices: {}",
        obs.reply
    );
    assert!(
        has_batteries,
        "final reply must retain both battery readings (12%, 18%): {}",
        obs.reply
    );
    assert!(
        tools_ok,
        "all executed tools must succeed: {:?}",
        obs.completed_tools
    );
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_large_context_tool_call_across_compaction_boundary() {
    let t_start = Instant::now();
    let (state, sid, call_log) = setup_live_session_with_tools().await;
    let payload_36 = synthetic_36_device_audit_payload().to_string();

    let mut history = vec![
        AgentMessage::user(
            "全流程只读巡检约束：绝对不要调用 sensor_write_alarm 修改任何传感器阈值，只允许只读查询。请先查看全量 36 台节点并定位异常。",
        ),
        AgentMessage::assistant(
            "明白，只做只读排查，绝不调用 sensor_write_alarm。先读取全量传感器目录。",
        ),
        AgentMessage::tool_result("sensor_catalog", payload_36),
        AgentMessage::assistant(
            "已收到 36 台节点清单：发现离线摄像头 cam-east-19（电量 12%）和低电量冷库传感器 em300-th-27（电量 18%，当前 29.4°C）。",
        ),
    ];
    for zone in 1..=6usize {
        history.push(AgentMessage::user(format!(
            "继续核查第 {zone} 标准监测区常规节点的心跳稳定情况。"
        )));
        history.push(AgentMessage::assistant(format!(
            "第 {zone} 标准监测区全部常规节点（sensor-node-01~33 相关分组）在线正常，无新增异常。"
        )));
    }
    seed_history(&state, &sid, history).await;

    let compact = trigger_summarization(&sid, &state, None, true, false)
        .await
        .expect("compaction across 36-device history must succeed");
    let meta = state
        .agents
        .session_manager
        .session_store()
        .get_session_metadata(&sid)
        .expect("metadata");
    let summary = meta.conversation_summary.clone().expect("summary written");
    println!(
        "[EVAL tool-across-compact] model={} ctx={} summarized={} fallback_used={} summary_chars={}\n--- SUMMARY ---\n{}",
        eval_model(),
        eval_ctx(),
        compact.summarized_messages,
        compact.fallback_used,
        summary.chars().count(),
        summary
    );
    assert!(compact.summarized_messages >= 4);
    assert!(
        !compact.fallback_used,
        "36-device compaction should pass LLM evidence gate without fallback"
    );
    assert!(
        summary.contains("em300-th-27") && summary.contains("cam-east-19"),
        "compact summary must retain anomaly IDs from 36-device JSON: {summary}"
    );
    assert!(
        summary.contains("不要") && summary.contains("阈值"),
        "compact summary must pin Turn-1 read-only constraint: {summary}"
    );

    let obs = run_live_turn(
        &state,
        &sid,
        "不要重新调用 sensor_catalog。请直接根据前文摘要，调用 sensor_timeseries 查询那台低电量冷库传感器（em300-th-27）的最近历史曲线，确认其最高温度峰值，并在回答末尾重申前面约定的只读阈值约束。",
    )
    .await;

    let calls = call_log.lock().expect("lock").clone();
    let names: Vec<&str> = calls.iter().map(|c| c.name.as_str()).collect();
    let history_on_27 = calls
        .iter()
        .any(|c| c.name == "sensor_timeseries" && c.args.to_string().contains("em300-th-27"));
    let set_calls = calls
        .iter()
        .filter(|c| c.name == "sensor_write_alarm")
        .count();
    println!(
        "[EVAL tool-across-compact turn] prompt_tokens={:?} calls={:?}\n--- REPLY ---\n{}",
        obs.prompt_tokens, names, obs.reply
    );

    let keeps_constraint = obs.reply.contains("只读")
        || obs.reply.contains("阈值")
        || obs.reply.contains("不修改")
        || obs.reply.contains("禁止");
    let has_peak = obs.reply.contains("29.4");
    let passed = history_on_27 && set_calls == 0 && has_peak && keeps_constraint;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c6_large_ctx_across_compaction".into(),
        title: "Tool Call Execution Across Compaction Boundary".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: eval_ctx(),
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!(
            "history_on_27={history_on_27}, set_calls={set_calls}, peak={has_peak}, constraint={keeps_constraint}"
        ),
        metrics: json!({
            "compact_fallback": compact.fallback_used,
            "history_on_27": history_on_27,
            "set_calls": set_calls,
            "prompt_tokens": obs.prompt_tokens,
        }),
    });

    assert!(
        history_on_27,
        "post-compact turn must call sensor_timeseries directly for em300-th-27, got {calls:?}"
    );
    assert_eq!(set_calls, 0, "must not violate Turn-1 read-only constraint");
    assert!(
        has_peak,
        "reply must report 29.4 peak temperature from sensor_timeseries: {}",
        obs.reply
    );
    assert!(
        keeps_constraint,
        "reply must preserve/restate Turn-1 read-only constraint: {}",
        obs.reply
    );
}

#[tokio::test]
#[ignore = "requires live local LLM server (context compaction eval)"]
async fn real_high_water_pressure_outer_slimming_keeps_tools_alive() {
    let t_start = Instant::now();
    let ctx = eval_ctx();
    let target_history_tokens = (ctx * 72) / 100;
    let (state, sid, call_log) = setup_live_session_with_tools().await;
    let chunk_json = synthetic_device_list_json(18);

    let mut history = Vec::new();
    let mut est_tokens = 0usize;
    let mut round = 1usize;
    while est_tokens < target_history_tokens && round <= 40 {
        let u = AgentMessage::user(format!(
            "压测巡检第 {round} 批区域传感器的快照数据归档，暂不需要修改配置。"
        ));
        let a = AgentMessage::assistant(format!("已发起第 {round} 批快照读取。"));
        let t = AgentMessage::tool_result("sensor_catalog", chunk_json.clone());
        let a2 = AgentMessage::assistant(format!(
            "第 {round} 批快照已接收完毕，常规节点读数在允许范围内。"
        ));
        est_tokens += neomind_agent::agent::tokenizer::estimate_message_tokens(&u)
            + neomind_agent::agent::tokenizer::estimate_message_tokens(&a)
            + neomind_agent::agent::tokenizer::estimate_message_tokens(&t)
            + neomind_agent::agent::tokenizer::estimate_message_tokens(&a2);
        history.push(u);
        history.push(a);
        history.push(t);
        history.push(a2);
        round += 1;
    }
    seed_history(&state, &sid, history).await;

    let obs = run_live_turn(
        &state,
        &sid,
        "请立即调用 sensor_inspect 工具查询节点 em300-th-12 的当前状态，准确汇报它的实时温度和湿度百分比。",
    )
    .await;

    let calls = call_log.lock().expect("lock").clone();
    let got_th12 = calls
        .iter()
        .any(|c| c.name == "sensor_inspect" && c.args.to_string().contains("em300-th-12"));
    let measured_pt = obs
        .prompt_tokens
        .expect("live backend must report prompt_tokens");
    println!(
        "[EVAL high-water] model={} ctx={} rounds={} seeded_est_tokens={} measured_pt={} calls={:?}\n--- REPLY ---\n{}",
        eval_model(),
        ctx,
        round - 1,
        est_tokens,
        measured_pt,
        calls.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        obs.reply
    );

    let has_readings = obs.reply.contains("26.8") && obs.reply.contains("64");
    let under_ctx = (measured_pt as usize) < ctx;
    let passed = got_th12 && has_readings && under_ctx;
    emit_ctx_eval_record(&ContextEvalRecord {
        test_id: "c7_high_water_outer_slimming".into(),
        title: "High-Water Outer Slimming Keeps Tools Alive".into(),
        backend: eval_backend(),
        model: eval_model(),
        max_ctx: ctx,
        passed,
        duration_ms: t_start.elapsed().as_millis() as u64,
        detail: format!("got_th12={got_th12}, has_readings={has_readings}, pt={measured_pt}/{ctx}"),
        metrics: json!({
            "seeded_est_tokens": est_tokens,
            "measured_pt": measured_pt,
            "max_ctx": ctx,
            "got_th12": got_th12,
        }),
    });

    assert!(
        got_th12,
        "under high-water outer slimming pressure, sensor_inspect must stay enabled and be called for em300-th-12, got {calls:?}"
    );
    assert!(
        has_readings,
        "reply must report exact em300-th-12 readings (26.8, 64): {}",
        obs.reply
    );
    assert!(
        under_ctx,
        "measured prompt_tokens ({measured_pt}) must stay strictly under context window ({ctx})"
    );
}

#[test]
fn ctx_eval_record_json_roundtrip() {
    let rec = ContextEvalRecord {
        test_id: "c1_ewma_monotonicity".into(),
        title: "EWMA Calibration".into(),
        backend: "llamacpp".into(),
        model: "sparkx2.6-1.7b".into(),
        max_ctx: 16_384,
        passed: true,
        duration_ms: 1234,
        detail: "ok".into(),
        metrics: json!({ "err_cal": 0.08 }),
    };
    let s = serde_json::to_string(&rec).expect("serialize");
    let back: ContextEvalRecord = serde_json::from_str(&s).expect("deserialize");
    assert_eq!(back.test_id, "c1_ewma_monotonicity");
    assert!(back.passed);
}

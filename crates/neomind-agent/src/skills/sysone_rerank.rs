//! Two-stage System One (`/v1/systemone`) semantic skill reranker & zero-hit rescuer.
//!
//! Keeps static system prompts and `tool_definitions` byte-identical (zero
//! prefix KV-cache impact) while augmenting on-demand skill discovery
//! (`SkillTool::search` and `POST /api/skills/match`):
//! - **Fast-path (`0 ms`)**: decisive lexical/BM25 winners (exact ID/alias hit
//!   or strong score with a clear margin) bypass System One completely.
//! - **Stage 2 (System One)**: triggers ONLY on **zero-hit** (colloquial /
//!   paraphrased / cross-lingual) or **weak/ambiguous** queries, never
//!   overriding explicit `not_for` anti-triggers, and rejects pure-general
//!   queries via an explicit `"none"` option.
//! - **Fail-open**: errors/timeouts fall back silently to Stage-1 lexical order.
//!
//! Environment controls:
//! - `NEOMIND_SYSTEMONE_SKILL_RERANK`: `off | shadow | active | auto` (default `auto`).
//! - `NEOMIND_SYSTEMONE_SKILL_THRESHOLD`: `0.35..=0.95` (default `0.50`).
//! - `NEOMIND_SYSTEMONE_SKILL_TIMEOUT_MS`: `200..=30_000` (default `3000`).
//! - `NEOMIND_SYSTEMONE_ENDPOINT` / `NEOMIND_SYSTEMONE_MODEL`: standalone fallback
//!   when no decision backend is registered in the instance manager.

use std::sync::Arc;
use std::time::{Duration, Instant};

use neomind_core::decision::{
    DecisionAnswer, DecisionPillarMode, DecisionQuestion, DecisionRequest, DecisionRequestMeta,
    DecisionResponse, DecisionRuntime, IndexMap, is_d1_capable_runtime,
};

use crate::llm_backends::try_get_instance_manager;

pub const DEFAULT_SKILL_RERANK_THRESHOLD: f32 = 0.50;
pub const DEFAULT_SKILL_RERANK_TIMEOUT_MS: u64 = 3000;
const MAX_D1_CANDIDATES: usize = 24;
const MAX_NOUL_CANDIDATES: usize = 8;
const NONE_OPTION_KEY: &str = "none";

pub type SkillRerankMode = DecisionPillarMode;

#[derive(Debug, Clone)]
pub struct SkillRerankConfig {
    pub mode: SkillRerankMode,
    pub threshold: f32,
    pub timeout_ms: u64,
    pub endpoint_override: Option<String>,
    pub model_override: String,
}

impl Default for SkillRerankConfig {
    fn default() -> Self {
        Self {
            mode: SkillRerankMode::Auto,
            threshold: DEFAULT_SKILL_RERANK_THRESHOLD,
            timeout_ms: DEFAULT_SKILL_RERANK_TIMEOUT_MS,
            endpoint_override: None,
            model_override: "d1-2b".to_string(),
        }
    }
}

impl SkillRerankConfig {
    pub fn from_env() -> Self {
        Self::from_env_for_model(None)
    }

    pub fn from_env_for_model(model: Option<&str>) -> Self {
        let mode = DecisionPillarMode::from_env("skill_routing", "NEOMIND_SYSTEMONE_SKILL_RERANK");
        let threshold = neomind_core::decision::effective_pillar_threshold(
            "skill_routing",
            model,
            "NEOMIND_SYSTEMONE_SKILL_THRESHOLD",
            DEFAULT_SKILL_RERANK_THRESHOLD,
        )
        .clamp(0.35, 0.95);
        let timeout_ms = neomind_core::decision::effective_pillar_timeout_ms(
            "skill_routing",
            "NEOMIND_SYSTEMONE_SKILL_TIMEOUT_MS",
            DEFAULT_SKILL_RERANK_TIMEOUT_MS,
        )
        .clamp(200, 30_000);
        let endpoint_override = std::env::var("NEOMIND_SYSTEMONE_ENDPOINT")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| v.starts_with("http://") || v.starts_with("https://"));
        let model_override = std::env::var("NEOMIND_SYSTEMONE_MODEL")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "d1-2b".to_string());
        Self {
            mode,
            threshold,
            timeout_ms,
            endpoint_override,
            model_override,
        }
    }
}

/// Compact snapshot of a candidate skill (built before dropping the registry lock).
#[derive(Debug, Clone)]
pub struct SkillCandidate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub stage1_score: f32,
}

impl SkillCandidate {
    /// Build a compact single-line semantic description (UTF-8 safe, <= 105 chars).
    /// Prefers `description` (stripping boilerplate prefixes) over ultra-short
    /// `summary` so colloquial and cross-lingual queries keep semantic signal.
    pub fn from_skill(skill: &super::types::Skill, stage1_score: f32) -> Self {
        let raw_desc = if !skill.metadata.description.trim().is_empty() {
            skill.metadata.description.trim()
        } else {
            skill.metadata.summary.trim()
        };
        let stripped = strip_ascii_prefix_ci(
            strip_ascii_prefix_ci(raw_desc, "use when the user wants to "),
            "use proactively whenever ",
        );
        let base = if !stripped.trim().is_empty() {
            stripped.trim()
        } else {
            skill.metadata.summary.trim()
        };
        let compact: String = base
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(105)
            .collect();
        Self {
            id: skill.metadata.id.clone(),
            name: skill.metadata.name.clone(),
            description: compact,
            stage1_score,
        }
    }
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> &'a str {
    let p_len = prefix.len();
    if s.len() >= p_len && s.is_char_boundary(p_len) && s[..p_len].eq_ignore_ascii_case(prefix) {
        &s[p_len..]
    } else {
        s
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RerankedSkill {
    pub id: String,
    pub probability: f32,
}

#[derive(Debug, Clone, Default)]
pub struct SkillRerankOutcome {
    /// Whether callers should replace Stage-1 ordering with `hits`.
    pub applied: bool,
    /// Whether System One was actually called.
    pub invoked: bool,
    /// Selected & ranked skills (empty means System One confidently chose `"none"`).
    pub hits: Vec<RerankedSkill>,
    pub latency_ms: u64,
    pub model: Option<String>,
}

/// Stage-1 -> Stage-2 gate.
///
/// Returns `false` (`0 ms` fast-path) when lexical/BM25 already found a
/// decisive winner; returns `true` for zero-hit rescue or ambiguous/weak ties.
pub fn should_invoke_skill_rerank(
    top1_exact_id_or_alias: bool,
    top1_score: f32,
    top2_score: Option<f32>,
    num_hits: usize,
) -> bool {
    if num_hits == 0 {
        return true;
    }
    if top1_exact_id_or_alias {
        return false;
    }
    let has_clear_margin = top2_score.is_none_or(|t2| top1_score - t2 >= 1.5);
    !(top1_score >= 4.0 && has_clear_margin)
}

pub fn resolve_skill_rerank_runtime(cfg: &SkillRerankConfig) -> Option<Arc<dyn DecisionRuntime>> {
    if !neomind_core::decision::is_systemone_globally_enabled()
        || neomind_core::decision::is_decision_runtime_detached()
    {
        return None;
    }
    if let Some(manager) = try_get_instance_manager()
        && let Some(rt) = manager.resolve_decision_runtime(None)
    {
        return Some(rt);
    }
    if let Some(endpoint) = cfg.endpoint_override.as_deref() {
        return crate::llm_backends::resolve_override_decision_runtime(
            endpoint,
            &cfg.model_override,
            false,
        );
    }
    crate::llm_backends::resolve_shared_decision_runtime()
}

fn shortlist_candidates(candidates: &[SkillCandidate], max_len: usize) -> Vec<&SkillCandidate> {
    let mut ordered: Vec<&SkillCandidate> = candidates.iter().collect();
    ordered.sort_by(|a, b| {
        b.stage1_score
            .partial_cmp(&a.stage1_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.id.cmp(&b.id))
    });
    ordered.truncate(max_len);
    ordered
}

pub fn build_skill_rerank_request(
    query: &str,
    candidates: &[SkillCandidate],
    multi_choice: bool,
    timeout_ms: u64,
) -> Option<DecisionRequest> {
    let query_trimmed = query.trim();
    if query_trimmed.is_empty() || candidates.is_empty() {
        return None;
    }
    let max_len = if multi_choice {
        MAX_D1_CANDIDATES
    } else {
        MAX_NOUL_CANDIDATES
    };
    let shortlisted = shortlist_candidates(candidates, max_len);
    let mut questions = IndexMap::new();

    if multi_choice {
        let mut criteria = IndexMap::new();
        for c in &shortlisted {
            let label = format!("{}: {}", c.name.trim(), c.description.trim());
            criteria.insert(c.id.clone(), label);
        }
        criteria.insert(
            NONE_OPTION_KEY.to_string(),
            "Pure non-IoT general conversation, greeting, translation, math, or trivia needing NO NeoMind guide."
                .to_string(),
        );
        questions.insert(
            "skills".to_string(),
            DecisionQuestion::Choice {
                instructions: "Select ALL NeoMind workflow guides needed to fulfill this user query (including colloquial or multi-part IoT requests). Select ONLY 'none' if the query is general non-IoT chat, math, translation, or trivia.".to_string(),
                criteria,
                multiple: true,
            },
        );
    } else {
        for c in &shortlisted {
            let mut criteria = IndexMap::new();
            criteria.insert(
                "yes".to_string(),
                format!(
                    "User query specifically asks to use workflow '{}': {}",
                    c.name.trim(),
                    c.description.trim()
                ),
            );
            criteria.insert(
                "no".to_string(),
                "Query is unrelated, pure general chat/math/translation/trivia, or belongs to a different workflow."
                    .to_string(),
            );
            questions.insert(
                c.id.clone(),
                DecisionQuestion::Noul {
                    instructions: format!(
                        "Is NeoMind workflow guide '{}' needed for this user query?",
                        c.id
                    ),
                    criteria: Some(criteria),
                },
            );
        }
    }

    let query_clipped: String = query_trimmed.chars().take(600).collect();
    Some(DecisionRequest {
        model: None,
        state: serde_json::json!({ "user_query": query_clipped }),
        questions,
        images: Vec::new(),
        temperature: None,
        score_readout: None,
        abstain_below: None,
        set_size: None,
        timeout_ms: Some(timeout_ms),
        meta: DecisionRequestMeta::p1("skill_routing"),
    })
}

pub fn extract_reranked_skills(
    resp: &DecisionResponse,
    candidates: &[SkillCandidate],
    multi_choice: bool,
    threshold: f32,
) -> Result<Vec<RerankedSkill>, String> {
    let stage1_by_id: std::collections::HashMap<&str, f32> = candidates
        .iter()
        .map(|c| (c.id.as_str(), c.stage1_score))
        .collect();

    let mut ranked: Vec<RerankedSkill> = Vec::new();
    if multi_choice {
        let ans = resp.answers.get("skills").ok_or_else(|| {
            "System One skill rerank response missing 'skills' answer".to_string()
        })?;
        let DecisionAnswer::Choice {
            probabilities,
            choices,
            choice,
            ..
        } = ans
        else {
            return Err(format!("Unexpected skill rerank answer variant: {ans:?}"));
        };
        if probabilities
            .values()
            .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
        {
            return Err("non-finite or out-of-range skill rerank probability".to_string());
        }
        let mut skill_probs: Vec<(&String, f32)> = probabilities
            .iter()
            .filter(|(k, _)| k.as_str() != NONE_OPTION_KEY && stage1_by_id.contains_key(k.as_str()))
            .map(|(k, v)| (k, *v))
            .collect();
        skill_probs.sort_by(|(ka, va), (kb, vb)| {
            vb.partial_cmp(va)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    let sa = stage1_by_id.get(ka.as_str()).copied().unwrap_or(0.0);
                    let sb = stage1_by_id.get(kb.as_str()).copied().unwrap_or(0.0);
                    sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| ka.cmp(kb))
        });

        let has_none_prob = probabilities
            .get(NONE_OPTION_KEY)
            .is_some_and(|v| v.is_finite());
        let p_none = probabilities
            .get(NONE_OPTION_KEY)
            .copied()
            .filter(|v| v.is_finite())
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        let max_skill_p = skill_probs.first().map(|(_, p)| *p).unwrap_or(0.0);

        if !probabilities.is_empty() {
            // Multi-way Choice(multiple=true) emits sub-probability mass summing <= 1.0,
            // so judge skill plausibility relative to `p_none` (Bayes factor) rather
            // than an absolute 0.50 cutoff. When Stage-1 already matched lexical keywords,
            // protect multi-skill queries from softmax splitting by requiring stronger
            // `p_none` dominance before clearing valid Stage-1 hits.
            let has_stage1_hits = candidates.iter().any(|c| c.stage1_score > 0.0);
            let top_skills_sum: f32 = skill_probs.iter().take(3).map(|(_, p)| *p).sum();
            let reject_none = if has_stage1_hits {
                max_skill_p < 0.10 || (has_none_prob && p_none >= 0.65 && p_none >= top_skills_sum)
            } else {
                max_skill_p < 0.10
                    || (has_none_prob && p_none >= 0.50 && p_none >= max_skill_p)
                    || (has_none_prob && p_none > max_skill_p * 1.15 && max_skill_p < threshold)
            };
            if reject_none {
                return Ok(Vec::new());
            }

            let mut seen = std::collections::HashSet::new();
            let mut primary_count = 0usize;
            for (id, prob) in &skill_probs {
                if *prob >= threshold && seen.insert(id.as_str()) {
                    ranked.push(RerankedSkill {
                        id: (*id).clone(),
                        probability: *prob,
                    });
                    primary_count += 1;
                }
            }
            if has_none_prob {
                let relative_floor = (threshold * 0.25).clamp(0.12, threshold);
                for (id, prob) in &skill_probs {
                    if *prob >= relative_floor && *prob >= p_none && seen.insert(id.as_str()) {
                        ranked.push(RerankedSkill {
                            id: (*id).clone(),
                            probability: *prob,
                        });
                    }
                }
            }
            if ranked.is_empty()
                && let Some((top_id, top_p)) = skill_probs.first()
                && *top_p >= (threshold * 0.25).clamp(0.12, threshold)
                && seen.insert(top_id.as_str())
            {
                ranked.push(RerankedSkill {
                    id: (*top_id).clone(),
                    probability: *top_p,
                });
            }
            // High-confidence IoT query (explicitly low p_none): keep co-occurring secondary
            // skills above noise floor up to top 3 total to recover multi-skill intent.
            if has_none_prob && p_none < 0.10 && ranked.len() < 3 {
                let secondary_floor = (p_none * 1.15).max(0.025);
                for (id, prob) in &skill_probs {
                    if ranked.len() >= 3 {
                        break;
                    }
                    if *prob >= secondary_floor && seen.insert(id.as_str()) {
                        ranked.push(RerankedSkill {
                            id: (*id).clone(),
                            probability: *prob,
                        });
                    }
                }
            }
            if primary_count <= 3 && ranked.len() > 3 {
                ranked.truncate(3);
            }
        } else if let Some(selected) = choices {
            let mut seen = std::collections::HashSet::new();
            for id in selected {
                if id != NONE_OPTION_KEY
                    && stage1_by_id.contains_key(id.as_str())
                    && seen.insert(id.as_str())
                {
                    ranked.push(RerankedSkill {
                        id: id.clone(),
                        probability: 1.0,
                    });
                }
            }
        } else if choice != NONE_OPTION_KEY && stage1_by_id.contains_key(choice.as_str()) {
            ranked.push(RerankedSkill {
                id: choice.clone(),
                probability: 1.0,
            });
        }
    } else {
        let mut saw_noul = false;
        for (id, ans) in &resp.answers {
            if !stage1_by_id.contains_key(id.as_str()) {
                continue;
            }
            if let DecisionAnswer::Noul { noul } = ans
                && noul.is_finite()
            {
                saw_noul = true;
                if *noul >= threshold {
                    ranked.push(RerankedSkill {
                        id: id.clone(),
                        probability: (*noul).clamp(0.0, 1.0),
                    });
                }
            }
        }
        if !saw_noul {
            return Err(
                "System One skill rerank response contained no valid Noul answers".to_string(),
            );
        }
    }

    ranked.sort_by(|a, b| {
        b.probability
            .partial_cmp(&a.probability)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                let sa = stage1_by_id.get(a.id.as_str()).copied().unwrap_or(0.0);
                let sb = stage1_by_id.get(b.id.as_str()).copied().unwrap_or(0.0);
                sb.partial_cmp(&sa).unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(ranked)
}

/// Evaluate Stage-2 System One skill reranking using env-driven config.
pub async fn rerank_skills_if_needed(
    query: &str,
    candidates: &[SkillCandidate],
    top1_exact_id_or_alias: bool,
    top1_score: f32,
    top2_score: Option<f32>,
    num_hits: usize,
) -> SkillRerankOutcome {
    let base_cfg = SkillRerankConfig::from_env();
    let rt = resolve_skill_rerank_runtime(&base_cfg);
    let cfg = SkillRerankConfig::from_env_for_model(rt.as_ref().map(|r| r.model_name()));
    rerank_skills_with_runtime(
        query,
        candidates,
        top1_exact_id_or_alias,
        top1_score,
        top2_score,
        num_hits,
        rt,
        &cfg,
    )
    .await
}

pub async fn rerank_skills_with_config(
    query: &str,
    candidates: &[SkillCandidate],
    top1_exact_id_or_alias: bool,
    top1_score: f32,
    top2_score: Option<f32>,
    num_hits: usize,
    cfg: &SkillRerankConfig,
) -> SkillRerankOutcome {
    let rt = resolve_skill_rerank_runtime(cfg);
    rerank_skills_with_runtime(
        query,
        candidates,
        top1_exact_id_or_alias,
        top1_score,
        top2_score,
        num_hits,
        rt,
        cfg,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn rerank_skills_with_runtime(
    query: &str,
    candidates: &[SkillCandidate],
    top1_exact_id_or_alias: bool,
    top1_score: f32,
    top2_score: Option<f32>,
    num_hits: usize,
    runtime: Option<Arc<dyn DecisionRuntime>>,
    cfg: &SkillRerankConfig,
) -> SkillRerankOutcome {
    if matches!(cfg.mode, SkillRerankMode::Off) {
        neomind_core::decision::record_decision_skip("skill_routing", "mode_off");
        return SkillRerankOutcome::default();
    }
    if !should_invoke_skill_rerank(top1_exact_id_or_alias, top1_score, top2_score, num_hits) {
        neomind_core::decision::record_decision_skip("skill_routing", "stage1_decisive");
        return SkillRerankOutcome::default();
    }
    let Some(rt) = runtime else {
        neomind_core::decision::record_decision_skip("skill_routing", "no_runtime");
        return SkillRerankOutcome::default();
    };
    let multi_choice = is_d1_capable_runtime(rt.as_ref());
    if !multi_choice && matches!(cfg.mode, SkillRerankMode::Auto) {
        neomind_core::decision::record_decision_skip("skill_routing", "unsupported_model_auto");
        return SkillRerankOutcome::default();
    }
    let Some(req) = build_skill_rerank_request(query, candidates, multi_choice, cfg.timeout_ms)
    else {
        neomind_core::decision::record_decision_skip("skill_routing", "no_candidates");
        return SkillRerankOutcome::default();
    };

    let started = Instant::now();
    let res = tokio::time::timeout(Duration::from_millis(cfg.timeout_ms), rt.decide(req)).await;
    let latency_ms = started.elapsed().as_millis() as u64;

    let resp = match res {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            neomind_core::decision::record_decision_error_unless_bypass(
                "skill_routing",
                &e,
                "runtime_error",
                latency_ms,
            );
            if e.is_gateway_bypass() {
                tracing::debug!(
                    target: "neomind::skills",
                    error = %e,
                    latency_ms,
                    "System One skill rerank bypassed by gateway — keeping Stage-1 ranking"
                );
            } else {
                tracing::warn!(
                    target: "neomind::skills",
                    error = %e,
                    latency_ms,
                    "System One skill rerank failed — keeping Stage-1 ranking"
                );
            }
            return SkillRerankOutcome {
                invoked: true,
                latency_ms,
                ..SkillRerankOutcome::default()
            };
        }
        Err(_) => {
            neomind_core::decision::record_decision_error("skill_routing", "timeout", latency_ms);
            tracing::warn!(
                target: "neomind::skills",
                timeout_ms = cfg.timeout_ms,
                latency_ms,
                "System One skill rerank timed out — keeping Stage-1 ranking"
            );
            return SkillRerankOutcome {
                invoked: true,
                latency_ms,
                ..SkillRerankOutcome::default()
            };
        }
    };

    let hits = match extract_reranked_skills(&resp, candidates, multi_choice, cfg.threshold) {
        Ok(h) => h,
        Err(err) => {
            neomind_core::decision::record_decision_error(
                "skill_routing",
                "parse_error",
                latency_ms,
            );
            tracing::warn!(
                target: "neomind::skills",
                error = %err,
                latency_ms,
                "System One skill rerank parse failed — keeping Stage-1 ranking"
            );
            return SkillRerankOutcome {
                invoked: true,
                latency_ms,
                model: Some(resp.model),
                ..SkillRerankOutcome::default()
            };
        }
    };

    // On non-d1 (Noul-only) runtimes in Active mode, never let an all-below-threshold
    // response wipe out non-empty Stage-1 lexical/BM25 hits.
    let apply = !matches!(cfg.mode, SkillRerankMode::Shadow)
        && (multi_choice || !hits.is_empty() || num_hits == 0);
    let action = if !apply {
        "shadow"
    } else if hits.is_empty() {
        "reject_none"
    } else {
        "reranked"
    };
    neomind_core::decision::record_decision(
        "skill_routing",
        &resp.model,
        action,
        apply,
        latency_ms,
        hits.first().map(|h| h.probability),
    );
    let summary_ids: Vec<String> = hits
        .iter()
        .take(5)
        .map(|h| format!("{}({:.2})", h.id, h.probability))
        .collect();
    tracing::info!(
        target: "neomind::skills",
        mode = ?cfg.mode,
        model = %resp.model,
        multi_choice,
        stage1_hits = num_hits,
        reranked = ?summary_ids,
        threshold = cfg.threshold,
        latency_ms,
        applied = apply,
        "System One skill rerank verdict"
    );
    SkillRerankOutcome {
        applied: apply,
        invoked: true,
        hits,
        latency_ms,
        model: Some(resp.model),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_candidates() -> Vec<SkillCandidate> {
        vec![
            SkillCandidate {
                id: "rule-management".to_string(),
                name: "Rule Management".to_string(),
                description: "Create and diagnose threshold automation rules.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "message-management".to_string(),
                name: "Message Management".to_string(),
                description: "Configure Feishu, DingTalk, Email, Webhook channels.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "host-ops".to_string(),
                name: "Edge Host Operations".to_string(),
                description: "Linux network, DNS, IP, USB, systemd troubleshooting.".to_string(),
                stage1_score: 0.0,
            },
        ]
    }

    async fn spawn_mock_server(status: u16, body: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let body = body.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let _ = sock.read(&mut buf).await;
                    let reason = if status == 200 {
                        "OK"
                    } else {
                        "Internal Server Error"
                    };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn gating_fast_path_vs_ambiguous_and_zero_hit() {
        assert!(should_invoke_skill_rerank(false, 0.0, None, 0));
        assert!(!should_invoke_skill_rerank(true, 2.0, Some(1.8), 2));
        assert!(!should_invoke_skill_rerank(false, 4.0, None, 1));
        assert!(!should_invoke_skill_rerank(false, 4.2, Some(2.0), 2));
        assert!(should_invoke_skill_rerank(false, 3.2, Some(2.4), 2));
        assert!(should_invoke_skill_rerank(false, 1.5, None, 1));
    }

    #[test]
    fn extracts_multilabel_and_rejects_general_none_queries() {
        let cands = sample_candidates();
        let mut probs = IndexMap::new();
        probs.insert("rule-management".to_string(), 0.74);
        probs.insert("message-management".to_string(), 0.88);
        probs.insert("host-ops".to_string(), 0.01);
        probs.insert("none".to_string(), 0.07);
        let mut answers = IndexMap::new();
        answers.insert(
            "skills".to_string(),
            DecisionAnswer::Choice {
                choice: "message-management".to_string(),
                choices: Some(vec![
                    "rule-management".to_string(),
                    "message-management".to_string(),
                ]),
                probabilities: probs,
                confidence: Some(0.88),
            },
        );
        let resp = DecisionResponse {
            id: None,
            model: "d1-2b".to_string(),
            answers,
            usage: None,
            latency_ms: 0,
        };
        let hits = extract_reranked_skills(&resp, &cands, true, 0.50).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, "message-management");
        assert_eq!(hits[1].id, "rule-management");

        // General query where none (0.40) > max skill (0.26)
        let mut gen_probs = IndexMap::new();
        gen_probs.insert("rule-management".to_string(), 0.0);
        gen_probs.insert("message-management".to_string(), 0.01);
        gen_probs.insert("host-ops".to_string(), 0.26);
        gen_probs.insert("none".to_string(), 0.40);
        let mut gen_answers = IndexMap::new();
        gen_answers.insert(
            "skills".to_string(),
            DecisionAnswer::Choice {
                choice: "none".to_string(),
                choices: Some(vec![]),
                probabilities: gen_probs,
                confidence: Some(0.40),
            },
        );
        let gen_resp = DecisionResponse {
            id: None,
            model: "d1-2b".to_string(),
            answers: gen_answers,
            usage: None,
            latency_ms: 0,
        };
        assert!(
            extract_reranked_skills(&gen_resp, &cands, true, 0.50)
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    #[serial_test::serial]
    async fn zero_hit_rescue_shadow_and_fail_open() {
        let ep = spawn_mock_server(
            200,
            serde_json::json!({
                "model": "d1-2b",
                "answers": {
                    "skills": {
                        "type": "choice",
                        "choices": ["host-ops"],
                        "probabilities": {
                            "rule-management": 0.02,
                            "message-management": 0.01,
                            "host-ops": 0.93,
                            "none": 0.04
                        },
                        "confidence": 0.93
                    }
                }
            })
            .to_string(),
        )
        .await;
        let cands = sample_candidates();
        let cfg = SkillRerankConfig {
            mode: SkillRerankMode::Auto,
            threshold: 0.50,
            timeout_ms: 2000,
            endpoint_override: Some(ep.clone()),
            model_override: "d1-2b".to_string(),
        };
        let out =
            rerank_skills_with_config("盒子连不上网了", &cands, false, 0.0, None, 0, &cfg).await;
        assert!(out.invoked && out.applied);
        assert_eq!(out.hits.len(), 1);
        assert_eq!(out.hits[0].id, "host-ops");

        // Shadow mode invokes but does not apply
        let shadow_cfg = SkillRerankConfig {
            mode: SkillRerankMode::Shadow,
            ..cfg.clone()
        };
        let shadow =
            rerank_skills_with_config("盒子连不上网了", &cands, false, 0.0, None, 0, &shadow_cfg)
                .await;
        assert!(shadow.invoked && !shadow.applied);

        // HTTP error fails open cleanly
        let err_ep = spawn_mock_server(500, r#"{"error":"boom"}"#.to_string()).await;
        let err_cfg = SkillRerankConfig {
            endpoint_override: Some(err_ep),
            ..cfg
        };
        let err_out =
            rerank_skills_with_config("盒子连不上网了", &cands, false, 0.0, None, 0, &err_cfg)
                .await;
        assert!(err_out.invoked && !err_out.applied);
    }

    fn make_choice_resp(entries: &[(&str, f32)]) -> DecisionResponse {
        let mut probs = IndexMap::new();
        for (k, v) in entries {
            probs.insert((*k).to_string(), *v);
        }
        let mut answers = IndexMap::new();
        answers.insert(
            "skills".to_string(),
            DecisionAnswer::Choice {
                choice: String::new(),
                choices: Some(Vec::new()),
                probabilities: probs,
                confidence: None,
            },
        );
        DecisionResponse {
            id: None,
            model: "d1-2b".to_string(),
            answers,
            usage: None,
            latency_ms: 0,
        }
    }

    #[test]
    fn bayes_factor_rescue_secondary_retention_and_general_rejection() {
        let cands = vec![
            SkillCandidate {
                id: "agent-management".to_string(),
                name: "AI Agent Management".to_string(),
                description: "Create and operate scheduled AI agents.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "rule-management".to_string(),
                name: "Rule Management".to_string(),
                description: "Condition-triggered rules.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "dashboard-management".to_string(),
                name: "Dashboard Management".to_string(),
                description: "Dashboards.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "widget-development".to_string(),
                name: "Widget Development".to_string(),
                description: "Custom widget code.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "widget-management".to_string(),
                name: "Widget Management".to_string(),
                description: "Install widgets.".to_string(),
                stage1_score: 0.0,
            },
            SkillCandidate {
                id: "transform-management".to_string(),
                name: "Transform Management".to_string(),
                description: "Derived metrics.".to_string(),
                stage1_score: 0.0,
            },
        ];

        // Colloquial win above p_none
        let r1 = extract_reranked_skills(
            &make_choice_resp(&[
                ("agent-management", 0.235),
                ("rule-management", 0.080),
                ("none", 0.123),
            ]),
            &cands,
            true,
            0.50,
        )
        .unwrap();
        assert_eq!(
            r1.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["agent-management"]
        );

        // Tight colloquial match within 1.15x of p_none rescues single top-1
        let r2 = extract_reranked_skills(
            &make_choice_resp(&[
                ("agent-management", 0.135),
                ("rule-management", 0.060),
                ("none", 0.147),
            ]),
            &cands,
            true,
            0.50,
        )
        .unwrap();
        assert_eq!(
            r2.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["agent-management"]
        );

        // High-confidence multi-skill query retains secondary skills up to 3
        let r3 = extract_reranked_skills(
            &make_choice_resp(&[
                ("dashboard-management", 0.801),
                ("widget-development", 0.039),
                ("widget-management", 0.025),
                ("transform-management", 0.001),
                ("none", 0.018),
            ]),
            &cands,
            true,
            0.50,
        )
        .unwrap();
        assert_eq!(
            r3.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec![
                "dashboard-management",
                "widget-development",
                "widget-management"
            ]
        );

        // General non-IoT queries rejected strictly
        assert!(
            extract_reranked_skills(
                &make_choice_resp(&[("transform-management", 0.071), ("none", 0.186)]),
                &cands,
                true,
                0.50,
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            extract_reranked_skills(
                &make_choice_resp(&[("transform-management", 0.016), ("none", 0.449)]),
                &cands,
                true,
                0.50,
            )
            .unwrap()
            .is_empty()
        );
    }

    #[test]
    fn candidate_strips_boilerplate_and_clips_cjk_safely() {
        let content = format!(
            "---\nid: agent-management\nname: AI Agent Management\nsummary: short summary\ndescription: \"Use when the user wants to 创建与运维定时巡检智能体{}\"\n---\nbody\n",
            "巡检说明文字".repeat(30)
        );
        let skill = super::super::parser::parse_skill(&content).unwrap();
        let cand = SkillCandidate::from_skill(&skill, 0.0);
        assert!(cand.description.starts_with("创建与运维定时巡检智能体"));
        assert_eq!(cand.description.chars().count(), 105);
    }

    #[test]
    fn stage1_lexical_hits_survive_multi_skill_softmax_split() {
        let cands = vec![
            SkillCandidate {
                id: "rule-management".into(),
                name: "Rule Management".into(),
                description: "Create rules".into(),
                stage1_score: 2.5,
            },
            SkillCandidate {
                id: "device-management".into(),
                name: "Device Management".into(),
                description: "Manage devices".into(),
                stage1_score: 2.0,
            },
        ];
        let resp = make_choice_resp(&[
            ("rule-management", 0.28),
            ("device-management", 0.25),
            ("none", 0.35),
        ]);
        let kept = extract_reranked_skills(&resp, &cands, true, 0.50).unwrap();
        assert!(
            !kept.is_empty(),
            "Stage-1 lexical hits must not be wiped by mild softmax split (p_none=0.35)"
        );
    }
}

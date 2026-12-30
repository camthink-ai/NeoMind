//! Pillar K (`im_agent_routing`): System One (`/v1/systemone`) Multi-Specialist AI Agent
//! Semantic Router for inbound Feishu / Telegram IM messages.
//!
//! Keeps `neomind-messages` decoupled from `neomind-agent` by depending solely on
//! `neomind-core::decision::DecisionRuntime` trait injection wired at `neomind-api`.
//!
//! Environment controls:
//! - `NEOMIND_SYSTEMONE_IM_ROUTING`: `off | shadow | active | auto` (default `auto`).
//! - `NEOMIND_SYSTEMONE_IM_ROUTING_THRESHOLD`: `0.30..=0.95` (default `0.55`).
//! - `NEOMIND_SYSTEMONE_IM_ROUTING_TIMEOUT_MS`: `200..=30_000` (default `3000`).

use std::sync::Arc;
use std::time::Instant;

use neomind_core::decision::{
    DecisionAnswer, DecisionPillarMode, DecisionQuestion, DecisionRequest, DecisionRequestMeta,
    DecisionRuntime, IndexMap, truncate_chars,
};

pub const DEFAULT_IM_ROUTING_THRESHOLD: f32 = 0.55;
pub const DEFAULT_IM_ROUTING_REBIND_THRESHOLD: f32 = 0.75;
pub const DEFAULT_IM_ROUTING_TIMEOUT_MS: u64 = 3000;
const MAX_SPECIALIST_AGENTS: usize = 24;
const GENERAL_DEFAULT_KEY: &str = "general_default";

pub type ImAgentRoutingMode = DecisionPillarMode;

#[derive(Debug, Clone)]
pub struct ImAgentRoutingConfig {
    pub mode: ImAgentRoutingMode,
    pub threshold: f32,
    pub rebind_threshold: f32,
    pub timeout_ms: u64,
}

impl Default for ImAgentRoutingConfig {
    fn default() -> Self {
        Self {
            mode: ImAgentRoutingMode::Auto,
            threshold: DEFAULT_IM_ROUTING_THRESHOLD,
            rebind_threshold: DEFAULT_IM_ROUTING_REBIND_THRESHOLD,
            timeout_ms: DEFAULT_IM_ROUTING_TIMEOUT_MS,
        }
    }
}

impl ImAgentRoutingConfig {
    pub fn from_env() -> Self {
        Self::from_env_for_model(None)
    }

    pub fn from_env_for_model(model: Option<&str>) -> Self {
        let mode = DecisionPillarMode::from_env("im_agent_routing", "NEOMIND_SYSTEMONE_IM_ROUTING");
        let threshold = neomind_core::decision::effective_pillar_threshold(
            "im_agent_routing",
            model,
            "NEOMIND_SYSTEMONE_IM_ROUTING_THRESHOLD",
            DEFAULT_IM_ROUTING_THRESHOLD,
        )
        .clamp(0.30, 0.95);
        let timeout_ms = neomind_core::decision::effective_pillar_timeout_ms(
            "im_agent_routing",
            "NEOMIND_SYSTEMONE_IM_ROUTING_TIMEOUT_MS",
            DEFAULT_IM_ROUTING_TIMEOUT_MS,
        )
        .clamp(200, 30_000);
        Self {
            mode,
            threshold,
            rebind_threshold: DEFAULT_IM_ROUTING_REBIND_THRESHOLD.max(threshold),
            timeout_ms,
        }
    }
}

/// Specialist AI Agent descriptor exposed to the IM router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecialistAgentCandidate {
    pub id: String,
    pub name: String,
    pub description: String,
    pub role_prompt: String,
}

impl SpecialistAgentCandidate {
    pub fn formatted_suffix(&self) -> String {
        let desc = truncate_chars(&self.role_prompt, 800);
        format!(
            "## Active Specialist Role: {}\nYou are handling this IM conversation as the specialist agent `{}` ({}). Stay focused on this domain while remaining helpful and concise.\n{}",
            self.name, self.id, self.name, desc
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ImRoutingDecision {
    pub selected: Option<SpecialistAgentCandidate>,
    pub confidence: f32,
    pub p_general: f32,
    pub latency_ms: u64,
}

/// Build the single `/v1/systemone` request for routing an IM message to a specialist agent.
pub fn build_im_routing_request(
    message: &str,
    candidates: &[SpecialistAgentCandidate],
    model: &str,
    timeout_ms: u64,
) -> DecisionRequest {
    let mut sorted: Vec<&SpecialistAgentCandidate> = candidates.iter().collect();
    sorted.sort_by(|a, b| a.id.cmp(&b.id));
    let mut criteria = IndexMap::new();
    for c in sorted.into_iter().take(MAX_SPECIALIST_AGENTS) {
        let summary = truncate_chars(&c.description, 140);
        criteria.insert(c.id.clone(), format!("{}: {}", c.name, summary));
    }
    criteria.insert(
        GENERAL_DEFAULT_KEY.to_string(),
        "General conversation, greeting, or request that does not clearly match any specialist agent domain".to_string(),
    );

    let mut questions = IndexMap::new();
    questions.insert(
        "target_agent".to_string(),
        DecisionQuestion::Choice {
            instructions: "Select the single best specialist AI agent to handle this inbound IM message, or 'general_default' if it is general chat or ambiguous.".to_string(),
            criteria,
            multiple: false,
        },
    );

    // Candidate specialist names and scopes are already provided verbatim in
    // `questions["target_agent"].criteria`; repeating them inside `state`
    // nearly doubles input tokens (~780 -> ~450 tok) with no added signal.
    let state = serde_json::json!({
        "inbound_message": truncate_chars(message, 1000),
    });

    DecisionRequest {
        model: Some(model.to_string()),
        state,
        questions,
        images: Vec::new(),
        temperature: None,
        score_readout: None,
        abstain_below: None,
        set_size: None,
        timeout_ms: Some(timeout_ms),
        meta: DecisionRequestMeta::p1("im_agent_routing"),
    }
}

/// Pure decoder selecting the top specialist only when it clears `min_threshold`
/// and strictly outperforms `general_default`.
pub fn decode_im_routing_response(
    answers: &IndexMap<String, DecisionAnswer>,
    candidates: &[SpecialistAgentCandidate],
    min_threshold: f32,
) -> (Option<SpecialistAgentCandidate>, f32, f32) {
    let Some(DecisionAnswer::Choice {
        choice,
        probabilities,
        confidence,
        ..
    }) = answers.get("target_agent")
    else {
        return (None, 0.0, 0.0);
    };
    let p_general = probabilities
        .get(GENERAL_DEFAULT_KEY)
        .copied()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let p_choice = probabilities
        .get(choice)
        .copied()
        .filter(|v| v.is_finite())
        .or_else(|| confidence.filter(|v| v.is_finite()))
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);

    if choice == GENERAL_DEFAULT_KEY
        || !p_choice.is_finite()
        || p_choice < min_threshold
        || p_choice <= p_general
    {
        return (None, p_choice, p_general);
    }
    let matched = candidates.iter().find(|c| c.id == *choice).cloned();
    (matched, p_choice, p_general)
}

/// Route an inbound IM message across active specialist agents via System One.
pub async fn route_im_specialist_agent(
    runtime: Arc<dyn DecisionRuntime>,
    message: &str,
    candidates: &[SpecialistAgentCandidate],
    min_threshold: f32,
    cfg: &ImAgentRoutingConfig,
) -> Option<ImRoutingDecision> {
    if cfg.mode == ImAgentRoutingMode::Off {
        neomind_core::decision::record_decision_skip("im_agent_routing", "mode_off");
        return None;
    }
    if candidates.len() < 2 {
        neomind_core::decision::record_decision_skip("im_agent_routing", "insufficient_agents");
        return None;
    }
    let trimmed = message.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        neomind_core::decision::record_decision_skip("im_agent_routing", "command_or_empty");
        return None;
    }
    if cfg.mode == ImAgentRoutingMode::Auto
        && !neomind_core::decision::is_d1_capable_runtime(runtime.as_ref())
    {
        neomind_core::decision::record_decision_skip("im_agent_routing", "unsupported_model");
        return None;
    }

    let model = runtime.model_name().to_string();
    let req = build_im_routing_request(trimmed, candidates, &model, cfg.timeout_ms);
    let started = Instant::now();
    match tokio::time::timeout(
        std::time::Duration::from_millis(cfg.timeout_ms),
        runtime.decide(req),
    )
    .await
    {
        Ok(Ok(resp)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            if !matches!(
                resp.answers.get("target_agent"),
                Some(DecisionAnswer::Choice { .. })
            ) {
                neomind_core::decision::record_decision_error(
                    "im_agent_routing",
                    "parse_error",
                    latency_ms,
                );
                return None;
            }
            let (selected, confidence, p_general) =
                decode_im_routing_response(&resp.answers, candidates, min_threshold);
            let applied = cfg.mode.is_enforcing() && selected.is_some();
            let action = selected
                .as_ref()
                .map(|s| s.id.as_str())
                .unwrap_or(GENERAL_DEFAULT_KEY);
            neomind_core::decision::record_decision(
                "im_agent_routing",
                &model,
                action,
                applied,
                latency_ms,
                Some(confidence),
            );
            let selected = if cfg.mode.is_enforcing() {
                selected
            } else {
                None
            };
            Some(ImRoutingDecision {
                selected,
                confidence,
                p_general,
                latency_ms,
            })
        }
        Ok(Err(e)) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            tracing::debug!(error = %e, "im_agent_routing System One call failed (fail-open)");
            neomind_core::decision::record_decision_error_unless_bypass(
                "im_agent_routing",
                &e,
                "runtime_error",
                latency_ms,
            );
            None
        }
        Err(_) => {
            let latency_ms = started.elapsed().as_millis() as u64;
            tracing::debug!(
                timeout_ms = cfg.timeout_ms,
                "im_agent_routing System One call timed out (fail-open)"
            );
            neomind_core::decision::record_decision_error(
                "im_agent_routing",
                "timeout",
                latency_ms,
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neomind_core::decision::{DecisionCapabilities, DecisionError, DecisionResponse};

    struct MockRuntime {
        choice: String,
        probs: IndexMap<String, f32>,
    }

    #[async_trait::async_trait]
    impl DecisionRuntime for MockRuntime {
        fn model_name(&self) -> &str {
            "d1-2b-mock"
        }

        fn capabilities(&self) -> DecisionCapabilities {
            DecisionCapabilities::default()
        }

        async fn decide(&self, _req: DecisionRequest) -> Result<DecisionResponse, DecisionError> {
            let mut answers = IndexMap::new();
            answers.insert(
                "target_agent".to_string(),
                DecisionAnswer::Choice {
                    choice: self.choice.clone(),
                    choices: None,
                    probabilities: self.probs.clone(),
                    confidence: self.probs.get(&self.choice).copied(),
                },
            );
            Ok(DecisionResponse {
                id: None,
                model: "d1-2b-mock".to_string(),
                answers,
                usage: None,
                latency_ms: 8,
            })
        }
    }

    fn specialists() -> Vec<SpecialistAgentCandidate> {
        vec![
            SpecialistAgentCandidate {
                id: "coldchain-guard".into(),
                name: "冷链告警值班员".into(),
                description: "冷库温度、氨气泄漏、化霜周期与冷链告警处理".into(),
                role_prompt: "Focus on cold-chain safety and HACCP compliance.".into(),
            },
            SpecialistAgentCandidate {
                id: "energy-analyst".into(),
                name: "能耗报表分析师".into(),
                description: "电费峰值、HVAC能效、用电趋势与节能优化建议".into(),
                role_prompt: "Focus on power tariffs and HVAC efficiency.".into(),
            },
        ]
    }

    #[tokio::test]
    async fn routes_to_matching_specialist_and_falls_back_on_general() {
        let mut probs = IndexMap::new();
        probs.insert("coldchain-guard".into(), 0.89);
        probs.insert("energy-analyst".into(), 0.06);
        probs.insert(GENERAL_DEFAULT_KEY.into(), 0.05);
        let rt = Arc::new(MockRuntime {
            choice: "coldchain-guard".into(),
            probs,
        });
        let dec = route_im_specialist_agent(
            rt,
            "二号冻肉库氨气突然升高到 90 ppm 怎么办",
            &specialists(),
            0.55,
            &ImAgentRoutingConfig::default(),
        )
        .await
        .unwrap();
        assert_eq!(
            dec.selected.as_ref().map(|s| s.id.as_str()),
            Some("coldchain-guard")
        );

        let mut gen_probs = IndexMap::new();
        gen_probs.insert("coldchain-guard".into(), 0.30);
        gen_probs.insert(GENERAL_DEFAULT_KEY.into(), 0.60);
        let rt_gen = Arc::new(MockRuntime {
            choice: GENERAL_DEFAULT_KEY.into(),
            probs: gen_probs,
        });
        let dec_gen = route_im_specialist_agent(
            rt_gen,
            "早上好，今天星期几",
            &specialists(),
            0.55,
            &ImAgentRoutingConfig::default(),
        )
        .await
        .unwrap();
        assert!(dec_gen.selected.is_none());
    }

    #[test]
    fn build_request_omits_duplicate_specialists_in_state() {
        let req = build_im_routing_request("二号冷库温度异常", &specialists(), "d1-2b", 3000);
        assert!(req.state.get("specialists").is_none());
        assert_eq!(
            req.state.get("inbound_message").and_then(|v| v.as_str()),
            Some("二号冷库温度异常")
        );
        let Some(DecisionQuestion::Choice { criteria, .. }) = req.questions.get("target_agent")
        else {
            panic!("expected Choice question");
        };
        let keys: Vec<&str> = criteria.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            vec!["coldchain-guard", "energy-analyst", "general_default"]
        );
    }
}

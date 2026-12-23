//! Skill matcher: scores and selects relevant skills for a user message.

use serde::Serialize;

use super::registry::SkillRegistry;
use super::types::*;

/// Breakdown of how a skill scored against a query for diagnostics / UI testing.
#[derive(Debug, Clone, Serialize)]
pub struct SkillMatchExplanation {
    pub skill_id: String,
    pub skill_name: String,
    pub origin: String,
    pub score: f32,
    pub bm25_score: f32,
    pub matched_keywords: Vec<String>,
    pub matched_phrases: Vec<String>,
    pub matched_tools: Vec<String>,
    pub anti_triggered_keywords: Vec<String>,
    pub included_in_budget: bool,
    pub body_preview: String,
}

/// Full detailed output from [`match_skills_detailed`].
#[derive(Debug, Clone, Serialize)]
pub struct SkillMatchReport {
    pub matches: Vec<SkillMatchExplanation>,
    pub excluded_by_anti_trigger: Vec<SkillMatchExplanation>,
}

struct EvaluatedSkill {
    score: f32,
    matched_keywords: Vec<String>,
    matched_phrases: Vec<String>,
    matched_tools: Vec<String>,
    anti_triggered_keywords: Vec<String>,
}

fn requests_custom_skill(input_lower: &str, user_input: &str) -> bool {
    [
        "custom skill",
        "user skill",
        "saved skill",
        "skill we just saved",
        "distilled skill",
        "自定义",
        "刚才保存",
        "刚保存",
        "保存的 skill",
        "保存的技能",
    ]
    .iter()
    .any(|p| input_lower.contains(p) || user_input.contains(p))
}

/// Evaluate base intent/keyword/tool-target/anti-trigger signals for one skill.
fn evaluate_skill_signals(skill: &Skill, user_input: &str) -> EvaluatedSkill {
    let input_lower = user_input.to_lowercase();
    let mut score: f32 = 0.0;
    let mut matched_phrases = Vec::new();
    let mut matched_keywords = Vec::new();
    let mut matched_tools = Vec::new();
    let mut anti_triggered_keywords = Vec::new();

    // Description intent matching (+0.3 per hit, capped at +0.9).
    let retrieval = retrieval_text(skill);
    if !retrieval.is_empty() {
        let phrases = description_intent_phrases(&retrieval);
        let mut desc_hits: f32 = 0.0;
        for p in phrases {
            let p_lower = p.to_lowercase();
            if p_lower.chars().count() >= 2 && input_lower.contains(&p_lower) {
                matched_phrases.push(p);
                desc_hits += 0.3;
                if desc_hits >= 0.9 {
                    break;
                }
            }
        }
        score += desc_hits;
    }

    // Keyword matching (+0.4 per exact match)
    for keyword in &skill.metadata.triggers.keywords {
        let kw_trimmed = keyword.trim();
        let kw_lower = kw_trimmed.to_lowercase();
        if !kw_lower.is_empty() && input_lower.contains(&kw_lower) {
            matched_keywords.push(kw_trimmed.to_string());
            score += 0.4;
        }
    }

    // Tool-action matching (+0.5 for tool+action match)
    for target in &skill.metadata.triggers.tool_target {
        let tool_trimmed = target.tool.trim();
        let tool_lower = tool_trimmed.to_lowercase();
        if !tool_lower.is_empty() && input_lower.contains(&tool_lower) {
            let action_match = target.actions.iter().any(|action| {
                let action_lower = action.trim().to_lowercase();
                !action_lower.is_empty() && input_lower.contains(&action_lower)
            });
            if action_match {
                matched_tools.push(tool_trimmed.to_string());
                score += 0.5;
            } else {
                matched_tools.push(tool_trimmed.to_string());
                score += 0.2;
            }
        }
    }

    // Anti-trigger exclusion (-1.0 if any anti-trigger keyword matches)
    for anti_kw in &skill.metadata.anti_triggers.keywords {
        let anti_trimmed = anti_kw.trim();
        let anti_lower = anti_trimmed.to_lowercase();
        if !anti_lower.is_empty() && input_lower.contains(&anti_lower) {
            anti_triggered_keywords.push(anti_trimmed.to_string());
            score -= 1.0;
        }
    }

    EvaluatedSkill {
        score,
        matched_keywords,
        matched_phrases,
        matched_tools,
        anti_triggered_keywords,
    }
}

/// Score a skill for **automatic system-prompt injection** (`match_skills`).
///
/// Used directly by unit tests; full matching also layers BM25 and User-origin preference.
#[cfg(test)]
fn score_skill(skill: &Skill, user_input: &str) -> f32 {
    evaluate_skill_signals(skill, user_input).score
}

/// Match skills and return detailed scoring & anti-trigger diagnostics within budget.
pub fn match_skills_detailed(
    registry: &SkillRegistry,
    user_input: &str,
    budget: TokenBudgetConfig,
) -> SkillMatchReport {
    let skills = registry.list();
    let corpus: Vec<String> = skills.iter().map(|s| searchable_text(s)).collect();
    let index = super::bm25::Bm25Index::build(corpus);
    let query_tokens = super::bm25::tokenize(user_input);
    let input_lower = user_input.to_lowercase();
    let user_boost = if requests_custom_skill(&input_lower, user_input) {
        0.35
    } else {
        0.15
    };

    struct ScoredRow<'a> {
        skill: &'a Skill,
        eval: EvaluatedSkill,
        bm25_raw: f32,
        total_score: f32,
    }

    let mut positive_rows: Vec<ScoredRow<'_>> = Vec::new();
    let mut anti_excluded: Vec<SkillMatchExplanation> = Vec::new();

    for (i, skill) in skills.iter().enumerate() {
        let eval = evaluate_skill_signals(skill, user_input);
        let bm25_raw = index.score(i, &query_tokens);
        let mut total_score = eval.score;
        if bm25_raw > 1.0 {
            total_score += (bm25_raw - 1.0) * 0.3;
        }
        // Only boost User skills and apply priority when real relevance matched.
        if total_score > 0.0 {
            match skill.metadata.origin {
                SkillOrigin::User => total_score += user_boost,
                SkillOrigin::Builtin | SkillOrigin::Extension => {}
            }
            total_score += (skill.metadata.priority as f32 / 100.0) * 0.1;
            positive_rows.push(ScoredRow {
                skill,
                eval,
                bm25_raw,
                total_score,
            });
        } else if !eval.anti_triggered_keywords.is_empty() {
            anti_excluded.push(SkillMatchExplanation {
                skill_id: skill.metadata.id.clone(),
                skill_name: skill.metadata.name.clone(),
                origin: skill.metadata.origin.as_str().to_string(),
                score: total_score,
                bm25_score: bm25_raw,
                matched_keywords: eval.matched_keywords,
                matched_phrases: eval.matched_phrases,
                matched_tools: eval.matched_tools,
                anti_triggered_keywords: eval.anti_triggered_keywords,
                included_in_budget: false,
                body_preview: skill.body.chars().take(200).collect(),
            });
        }
    }

    positive_rows.sort_by(|a, b| {
        b.total_score
            .partial_cmp(&a.total_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.skill.metadata.id.cmp(&b.skill.metadata.id))
    });
    anti_excluded.sort_by(|a, b| a.skill_id.cmp(&b.skill_id));

    let mut used_tokens = 0usize;
    let mut matches = Vec::with_capacity(positive_rows.len());
    for row in positive_rows {
        let remaining = budget.max_tokens.saturating_sub(used_tokens);
        let raw_tokens = row.skill.body_within_budget().len() / 4;
        let included = remaining > 0;
        if included {
            used_tokens += raw_tokens.min(remaining);
        }
        matches.push(SkillMatchExplanation {
            skill_id: row.skill.metadata.id.clone(),
            skill_name: row.skill.metadata.name.clone(),
            origin: row.skill.metadata.origin.as_str().to_string(),
            score: row.total_score,
            bm25_score: row.bm25_raw,
            matched_keywords: row.eval.matched_keywords,
            matched_phrases: row.eval.matched_phrases,
            matched_tools: row.eval.matched_tools,
            anti_triggered_keywords: row.eval.anti_triggered_keywords,
            included_in_budget: included,
            body_preview: row.skill.body.chars().take(200).collect(),
        });
    }

    SkillMatchReport {
        matches,
        excluded_by_anti_trigger: anti_excluded,
    }
}

/// Match skills against user input and return scored results within token budget.
pub fn match_skills(
    registry: &SkillRegistry,
    user_input: &str,
    budget: TokenBudgetConfig,
) -> Vec<SkillMatch> {
    let report = match_skills_detailed(registry, user_input, budget);
    let mut result = Vec::new();
    let mut used_tokens = 0usize;

    for exp in report.matches {
        if !exp.included_in_budget {
            continue;
        }
        let Some(skill) = registry.get(&exp.skill_id) else {
            continue;
        };
        let remaining = budget.max_tokens.saturating_sub(used_tokens);
        if remaining == 0 {
            break;
        }
        let raw_body = skill.body_within_budget();
        let token_count = raw_body.len() / 4;
        let (body, actual_tokens) = if token_count <= remaining {
            (raw_body, token_count)
        } else {
            let truncated = truncate_at_boundary(&raw_body, remaining * 4);
            let len_tokens = truncated.len() / 4;
            (truncated, len_tokens)
        };
        used_tokens += actual_tokens;
        result.push(SkillMatch {
            skill_id: exp.skill_id,
            skill_name: exp.skill_name,
            score: exp.score,
            body,
            token_count: actual_tokens,
        });
    }

    result
}

/// The BM25-indexable text of a skill: the fields users actually phrase
/// queries against (name + description intent text + keywords + tool
/// targets). The body is excluded — it is instructions, not trigger
/// vocabulary, and would drown the short fields' IDF signal.
pub(crate) fn searchable_text(skill: &Skill) -> String {
    let mut parts: Vec<String> = vec![skill.metadata.name.clone()];
    // `summary` is the primary signal, but the legacy `description` STAYS in
    // the corpus — it carries the quoted colloquial intent vocabulary
    // ("把泵停掉", "shut down the pump") that terse summaries lack; dropping
    // it lost two pinned routings the day this shipped. `not_for` is NEVER
    // included: boundary wording in the corpus distorts ranking.
    if !skill.metadata.summary.is_empty() {
        parts.push(skill.metadata.summary.clone());
    }
    parts.push(skill.metadata.description.clone());
    parts.extend(skill.metadata.aliases.iter().cloned());
    parts.extend(skill.metadata.triggers.keywords.iter().cloned());
    for t in &skill.metadata.triggers.tool_target {
        parts.push(t.tool.clone());
        parts.extend(t.actions.iter().cloned());
    }
    parts.join(" ")
}

/// The retrieval-facing intent text: `summary` plus the legacy
/// `description` (the latter carries the quoted colloquial intent
/// vocabulary). Shared by the matcher and the skill tool so the auto-inject
/// path and the search path see the same vocabulary.
pub(crate) fn retrieval_text(skill: &Skill) -> String {
    if skill.metadata.summary.is_empty() {
        skill.metadata.description.clone()
    } else {
        format!("{} {}", skill.metadata.summary, skill.metadata.description)
    }
}

/// Extract intent phrases from a skill description for matching.
///
/// Two sources:
/// 1. Quoted synonyms in prose — `"shut down the pump"`, `"把泵停掉"`.
/// 2. The trailing `Includes <词1>/<词2>/...` segment (the author's explicit
///    intent vocabulary, typically zh keywords or domain phrases).
/// 3. En-dash `—` separated "e.g. ..." examples are split too (e.g. "set the
///    fan speed").
///
/// `pub(crate)`: shared by the auto-inject matcher AND the on-demand
/// `skill` tool's search (both must see the same intent vocabulary).
pub(crate) fn description_intent_phrases(description: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();

    // Dedup helper — a phrase may appear in both a quoted synonym and the
    // Includes/e.g. clauses; each distinct phrase should count once (else it
    // double-counts in score_skill/score_skill_query).
    let push_unique = |out: &mut Vec<String>, p: String| {
        if !p.is_empty() && !out.iter().any(|e| e == &p) {
            out.push(p);
        }
    };

    // 1. Quoted phrases "..." (both quote styles).
    let quoted = quoted_re();
    for m in quoted.find_iter(description) {
        let s = &description[m.start()..m.end()];
        let inner = s
            .trim_start_matches(['"', '“', '「', '\''])
            .trim_end_matches(['"', '”', '」', '\'']);
        push_unique(&mut out, inner.to_string());
    }

    // 2. The "Includes A/B/C" intent vocabulary.
    if let Some(idx) = description.find("Includes ") {
        let seg = &description[idx + "Includes ".len()..];
        for piece in seg.split(['/', '，', ',']) {
            let p = piece.trim().trim_end_matches('。');
            if p.len() >= 2 {
                push_unique(&mut out, p.to_string());
            }
        }
    }

    // 3. "e.g. X" examples — split on ',' / '；' inside the e.g. clause.
    if let Some(idx) = description.find("e.g. ") {
        let seg = &description[idx + "e.g. ".len()..];
        let end = seg.find([')', '.', '\n']).unwrap_or(seg.len());
        for piece in seg[..end].split([';', '；', ',']) {
            let p = piece.trim().trim_end_matches(')').trim();
            if p.len() >= 3 {
                push_unique(&mut out, p.to_string());
            }
        }
    }

    out
}

/// Regex for quoted phrases in a description.
fn quoted_re() -> &'static regex::Regex {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r#""[^"]*"|“[^”]*”|「[^」]*」|'[^']*'"#).unwrap())
}

/// Truncate a string at a natural boundary (double newline) to stay within max_chars.
fn truncate_at_boundary(text: &str, max_chars: usize) -> String {
    if text.len() <= max_chars {
        return text.to_string();
    }
    // Use char_indices to find the correct byte boundary for max_chars characters
    let byte_cutoff = text
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    let truncated = &text[..byte_cutoff];
    if let Some(pos) = truncated.rfind("\n\n") {
        text[..pos].to_string()
    } else if let Some(pos) = truncated.rfind('\n') {
        text[..pos].to_string()
    } else {
        truncated.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_registry() -> SkillRegistry {
        let mut registry = SkillRegistry::new();
        // Add test skills inline
        let rule_mgmt = r#"---
id: rule-management
name: Rule Management
category: rule
priority: 85
token_budget: 800
triggers:
  keywords: [delete rule, remove rule, 删除规则, 修改规则, 更新规则]
  tool_target:
    tool: rule
    actions: [delete, update, enable]
anti_triggers:
  keywords: [create rule, 创建规则, 新建规则]
---

# Rule Management

Step 1: list to get rule_id
Step 2: ONE action (delete/update/enable)"#;
        registry.add_user_skill(rule_mgmt).unwrap();
        registry
    }

    #[test]
    fn test_keyword_match_scores_high() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig::for_context(8000);
        let matches = match_skills(&registry, "删除规则 rule-001", budget);
        assert!(!matches.is_empty());
        assert_eq!(matches[0].skill_id, "rule-management");
    }

    #[test]
    fn test_anti_trigger_excludes() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig::for_context(8000);
        let matches = match_skills(&registry, "创建规则 temperature-rule", budget);
        let has_mgmt = matches.iter().any(|m| m.skill_id == "rule-management");
        assert!(!has_mgmt, "Anti-trigger should exclude rule-management");
    }

    #[test]
    fn test_no_keyword_match_returns_low_score() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig::for_context(8000);
        let matches = match_skills(&registry, "天气怎么样", budget);
        // Priority weight alone produces a low score; no strong match
        for m in &matches {
            assert!(
                m.score < 0.2,
                "Unrelated query should have low score, got {}",
                m.score
            );
        }
    }

    #[test]
    fn test_token_budget_respected() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig { max_tokens: 100 };
        let matches = match_skills(&registry, "删除规则", budget);
        let total_tokens: usize = matches.iter().map(|m| m.token_count).sum();
        assert!(total_tokens <= 100, "Total tokens should respect budget");
    }

    #[test]
    fn test_context_size_budgets() {
        assert_eq!(TokenBudgetConfig::for_context(3000).max_tokens, 400);
        assert_eq!(TokenBudgetConfig::for_context(4000).max_tokens, 400);
        assert_eq!(TokenBudgetConfig::for_context(5000).max_tokens, 800);
        assert_eq!(TokenBudgetConfig::for_context(8000).max_tokens, 800);
        assert_eq!(TokenBudgetConfig::for_context(16000).max_tokens, 4000);
        assert_eq!(TokenBudgetConfig::for_context(128000).max_tokens, 8000);
    }

    #[test]
    fn test_update_rule_match() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig::for_context(8000);
        let matches = match_skills(&registry, "修改规则 temperature-rule", budget);
        assert!(
            matches.iter().any(|m| m.skill_id == "rule-management"),
            "Should match rule-management"
        );
    }

    #[test]
    fn test_empty_registry_returns_empty() {
        let registry = SkillRegistry::new();
        let budget = TokenBudgetConfig::for_context(8000);
        let matches = match_skills(&registry, "删除规则", budget);
        assert!(matches.is_empty());
    }

    /// trigger-eval (agentskills.io): semantically-equivalent phrasings that
    /// share NO literal keyword must still trigger via the description.
    #[test]
    fn test_description_matches_semantic_synonyms() {
        // device-onboarding with an intent description carrying quoted synonyms.
        let skill = r#"---
id: device-onboarding
name: Device Onboarding
description: Use when the user wants to send a control command to a device ("turn off the pump", "把泵停掉", "set the fan speed", "停下来"). Includes 设备接入/控制/停机/调速.
category: device
priority: 90
token_budget: 800
triggers:
  keywords: [device, 接入, MQTT, control]
tool_target:
  tool: device
  actions: [create, control]
anti_triggers:
  keywords: [rule, 规则]
---
# Device
Control a device."#;
        let mut registry = SkillRegistry::new();
        registry.add_user_skill(skill).unwrap();
        let budget = TokenBudgetConfig::for_context(8000);

        // Should-trigger: no literal keyword, but description synonym matches.
        for q in ["turn off the pump", "把泵停掉", "set the fan speed to 50%"] {
            let m = match_skills(&registry, q, budget);
            assert!(
                m.iter().any(|x| x.skill_id == "device-onboarding"),
                "should trigger via description for {:?}, got {:?}",
                q,
                m.iter().map(|x| (&x.skill_id, x.score)).collect::<Vec<_>>()
            );
        }

        // Should-NOT-trigger (near-miss: mentions "device" but is rule work —
        // the rule anti-trigger must exclude it).
        let m = match_skills(&registry, "device 温度超过30就创建规则告警", budget);
        let has = m.iter().any(|x| x.skill_id == "device-onboarding");
        assert!(
            !has,
            "anti-trigger rule should exclude, got {:?}",
            m.iter().map(|x| &x.skill_id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_description_no_overfit_weather() {
        let skill = r#"---
id: device-onboarding
name: Device Onboarding
description: Use when controlling a device ("shut down the pump"). Includes 设备控制/停机.
category: device
priority: 90
token_budget: 800
triggers:
  keywords: [device, MQTT]
tool_target:
  tool: device
  actions: [control]
---
# Device
Control."#;
        let mut registry = SkillRegistry::new();
        registry.add_user_skill(skill).unwrap();
        let budget = TokenBudgetConfig::for_context(8000);
        let m = match_skills(&registry, "天气怎么样", budget);
        for x in &m {
            assert!(x.score < 0.2, "unrelated query low score, got {}", x.score);
        }
    }

    #[test]
    fn bm25_ab_ranking_comparison() {
        // Direct A/B: legacy scorer vs legacy+BM25 on real builtin corpus.
        let registry = crate::skills::registry::SkillRegistry::load_all(None);
        let budget = TokenBudgetConfig::for_context(16000);
        let cases = [
            ("把泵停掉", "device-onboarding"),
            ("帮我创建一条温度超30度就告警的规则", "rule-management"),
            ("把车间数据推到 webhook", "data-push-management"),
            ("安装一个天气扩展", "extension-management"),
            ("查一下服务器CPU占用", "system-info"),
            ("配置一个LLM后端连本地模型", "llm-management"),
            ("创建一个新仪表板", "dashboard-management"),
            ("开发一个自定义扩展", "extension-development"),
            ("帮我管理通知渠道", "message-management"),
            ("修改系统时区", "settings-management"),
            // Welcome-chip phrasings + colloquial agent synonyms (jobs /
            // AI tasks / 盯着) — these are user-facing copy; if routing
            // drifts, users hit it first.
            ("帮我创建一个虚拟设备（模拟数据源）", "device-onboarding"),
            (
                "Create a virtual device with simulated data",
                "device-onboarding",
            ),
            ("帮我添加一个大模型后端", "llm-management"),
            ("Help me add an LLM backend", "llm-management"),
            ("看看我的 AI 代理都在做什么", "agent-management"),
            ("What are my AI agents doing?", "agent-management"),
            ("建个AI job每天检查电池", "agent-management"),
            ("make an AI task", "agent-management"),
            (
                "把温湿度数据推送到外部 webhook 服务器",
                "data-push-management",
            ),
            ("把华氏温度转换成摄氏度", "transform-management"),
            ("用模拟数据测试一下这个 transform", "transform-management"),
            ("模拟数据上报", "device-onboarding"),
            ("给温湿度传感器模拟上报24小时历史数据", "device-onboarding"),
            (
                "simulate telemetry data for device vth_living",
                "device-onboarding",
            ),
            (
                "现在这些传感器没数据，帮我模拟上报最近6小时的温度和湿度数据，每小时一条，让仪表板能显示趋势",
                "device-onboarding",
            ),
            (
                "帮我往客厅温湿度传感器推送模拟温湿度数据，造几条过去几小时的数据出来测试仪表盘",
                "device-onboarding",
            ),
            ("帮我盯着冷库的温度", "agent-management"),
        ];
        println!("=== BM25 A/B (query -> expected) ===");
        for (q, expect) in cases {
            let mut legacy: Vec<(String, f32)> = registry
                .list()
                .iter()
                .map(|s| (s.metadata.id.clone(), score_skill(s, q)))
                .filter(|(_, sc)| *sc > 0.0)
                .collect();
            legacy.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            let full = match_skills(&registry, q, budget);
            let full_ids: Vec<String> = full.iter().map(|m| m.skill_id.clone()).collect();
            let leg_ids: Vec<String> = legacy
                .iter()
                .map(|(i, _): &(String, f32)| i.clone())
                .collect();
            let leg_top = leg_ids.first().cloned().unwrap_or_default();
            let full_top = full_ids.first().cloned().unwrap_or_default();
            let leg_hit = leg_top == expect;
            let full_hit = full_top == expect;
            let flag = if leg_hit && full_hit {
                "="
            } else if full_hit && !leg_hit {
                "▲BM25救"
            } else if !full_hit && leg_hit {
                "▼BM25害"
            } else {
                "✗双双错"
            };
            println!(
                "{q:34} expect={expect:24} legacy_top={leg_top:24} full_top={full_top:24} {flag}"
            );
            assert_eq!(
                full_top, expect,
                "BM25 full path must route {q:?} to {expect}, got {full_top} (legacy gave {leg_top})"
            );
        }
    }

    #[test]
    fn unrelated_query_returns_zero_matches_despite_priority() {
        let registry = make_test_registry();
        let budget = TokenBudgetConfig::for_context(16000);
        let matches = match_skills(&registry, "zzzz_nonexistent_token_999", budget);
        assert!(
            matches.is_empty(),
            "zero-relevance query must return empty matches, got {:?}",
            matches
                .iter()
                .map(|m| (&m.skill_id, m.score))
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn empty_trigger_keyword_does_not_force_match() {
        let mut reg = SkillRegistry::new();
        reg.reinsert(Skill {
            metadata: SkillMetadata {
                id: "empty-kw".into(),
                name: "Empty KW".into(),
                description: "Specific skill".into(),
                summary: String::new(),
                not_for: vec![],
                aliases: vec![],
                category: SkillCategory::General,
                origin: SkillOrigin::User,
                priority: 90,
                token_budget: 300,
                triggers: SkillTriggers {
                    keywords: vec!["".into(), "   ".into()],
                    tool_target: vec![],
                },
                anti_triggers: SkillAntiTriggers {
                    keywords: vec!["".into()],
                },
                source_extension_id: None,
            },
            body: "Steps".into(),
        });
        let matches = match_skills(
            &reg,
            "zzzz_nonexistent_token_999",
            TokenBudgetConfig::for_context(16000),
        );
        assert!(
            matches.is_empty(),
            "empty keywords must never auto-inject: {matches:?}"
        );
    }

    #[test]
    fn user_skill_beats_builtin_on_clean_session_replay_and_reports_anti_triggers() {
        let mut reg = SkillRegistry::new();
        reg.reinsert(Skill {
            metadata: SkillMetadata {
                id: "device-onboarding".into(),
                name: "Builtin Device Onboarding".into(),
                description: "Generic builtin MQTT device onboarding guide.".into(),
                summary: String::new(),
                not_for: vec![],
                aliases: vec![],
                category: SkillCategory::Device,
                origin: SkillOrigin::Builtin,
                priority: 80,
                token_budget: 600,
                triggers: SkillTriggers {
                    keywords: vec!["mqtt".into(), "onboard".into()],
                    tool_target: vec![],
                },
                anti_triggers: SkillAntiTriggers::default(),
                source_extension_id: None,
            },
            body: "Generic builtin guide".into(),
        });
        reg.add_user_skill(
            r#"---
id: mqtt-camera-onboard
name: MQTT Camera Onboard
description: Distilled MQTT ne101_camera device onboarding workflow.
category: device
priority: 50
triggers:
  keywords: [mqtt, onboard, 接入]
---
# MQTT Camera Onboard
1. Check types with `neomind device types`"#,
        )
        .unwrap();
        reg.add_user_skill(
            r#"---
id: device-delete-only
name: Device Delete
description: Delete obsolete MQTT devices.
category: device
triggers:
  keywords: [mqtt]
anti_triggers:
  keywords: [onboard, 接入]
---
Delete device workflow"#,
        )
        .unwrap();

        let en_report = match_skills_detailed(
            &reg,
            "Following the custom Skill we just saved, onboard a new MQTT device lab-mqtt-02",
            TokenBudgetConfig::for_context(16000),
        );
        assert_eq!(
            en_report.matches.first().map(|m| m.skill_id.as_str()),
            Some("mqtt-camera-onboard"),
            "user skill should rank first on EN custom-skill replay: {:?}",
            en_report.matches
        );
        assert!(
            en_report
                .excluded_by_anti_trigger
                .iter()
                .any(|m| m.skill_id == "device-delete-only"),
            "expected anti-trigger diagnostic for device-delete-only"
        );

        let zh_matches = match_skills(
            &reg,
            "按照刚才保存的自定义技能，接入新的 MQTT 设备 lab-mqtt-02",
            TokenBudgetConfig::for_context(16000),
        );
        assert_eq!(
            zh_matches.first().map(|m| m.skill_id.as_str()),
            Some("mqtt-camera-onboard")
        );
    }
}

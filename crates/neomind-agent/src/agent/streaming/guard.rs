//! Turn-guard ledger + pure decision table.
//!
//! The chat loop accumulated several post-hoc guards over successive field
//! incidents (narration nudge, stated-intent directive, list-only coercion,
//! explore recovery, turn-end labels). Each one grew its own inline condition,
//! budget, and log line, so their firing rate and outcomes had to be
//! reconstructed from raw logs after an incident.
//!
//! This module does NOT change what the guards do. It gives them:
//!   1. one pure decision surface (`should_*` functions) that can be unit
//!      tested and replayed, and
//!   2. a ledger that records every decision as a structured event, so a turn
//!      can be summarized ("nudge fired once, label skipped, directive fired")
//!      and aggregated across turns.
//!
//! Behaviour-preserving by construction: every `should_*` mirrors the exact
//! inline condition it replaces.

/// Which guard made a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardKind {
    /// NM-250: one bounded continue when this round ends on action foreshadow
    /// (no tool call in the round) or an active unfinished TaskState operation.
    ForeshadowContinue,
    /// What a forced retry round did: Fired = it produced a tool call,
    /// Skipped = it still produced none. This is the measurement that
    /// decides whether the continue earns its latency budget.
    NarrationNudgeOutcome,
    /// Turn-end "progress report, not a result" label or PostMutationSummary gate.
    NarrationLabel,
    /// Per-turn workflow-guide exploration exhausted without useful progress.
    SkillExploration,
    /// One bounded continuation using capabilities other than guide lookup.
    SkillRecovery,
    /// The whole action-guard family muted for a plan-only request.
    PlanOnlySuppression,
    /// The whole action-guard family muted by the ablation switch
    /// (`NEOMIND_GUARD_MODE=off`) — eval A/B only.
    GuardsDisabled,
}

impl GuardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardKind::ForeshadowContinue => "foreshadow_continue",
            GuardKind::NarrationNudgeOutcome => "narration_nudge_outcome",
            GuardKind::NarrationLabel => "narration_label",
            GuardKind::SkillExploration => "skill_exploration",
            GuardKind::SkillRecovery => "skill_recovery",
            GuardKind::PlanOnlySuppression => "plan_only_suppression",
            GuardKind::GuardsDisabled => "guards_disabled",
        }
    }
}

/// What a guard did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardOutcome {
    /// The guard took its action (extra round, note, directive, …).
    Fired,
    /// The guard was eligible but its budget/gate declined.
    Skipped,
    /// The guard was disabled for this turn (e.g. plan-only request).
    Suppressed,
}

impl GuardOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardOutcome::Fired => "fired",
            GuardOutcome::Skipped => "skipped",
            GuardOutcome::Suppressed => "suppressed",
        }
    }
}

/// One guard decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardEvent {
    pub kind: GuardKind,
    pub outcome: GuardOutcome,
    pub round: usize,
    /// Short, stable reason code (not free text) so counts stay comparable.
    pub reason: &'static str,
}

/// Per-turn collection of guard decisions.
#[derive(Debug, Default)]
pub struct GuardLedger {
    events: Vec<GuardEvent>,
}

impl GuardLedger {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a decision and emit it as one structured log line.
    pub fn record(
        &mut self,
        kind: GuardKind,
        outcome: GuardOutcome,
        round: usize,
        reason: &'static str,
    ) {
        tracing::info!(
            guard = kind.as_str(),
            outcome = outcome.as_str(),
            round,
            reason,
            "turn guard decision"
        );
        self.events.push(GuardEvent {
            kind,
            outcome,
            round,
            reason,
        });
    }

    pub fn events(&self) -> &[GuardEvent] {
        &self.events
    }

    /// Count decisions of one kind/outcome — used by tests today; the same
    /// aggregate is what eval reporting will read from a run's ledger.
    #[cfg(test)]
    pub fn count(&self, kind: GuardKind, outcome: GuardOutcome) -> usize {
        self.events
            .iter()
            .filter(|e| e.kind == kind && e.outcome == outcome)
            .count()
    }

    /// Compact, deterministic summary: `kind=outcome×n` in first-seen order.
    pub fn summary(&self) -> String {
        let mut grouped: Vec<(GuardKind, GuardOutcome, usize)> = Vec::new();
        for e in self.events() {
            match grouped
                .iter_mut()
                .find(|(k, o, _)| *k == e.kind && *o == e.outcome)
            {
                Some((_, _, n)) => *n += 1,
                None => grouped.push((e.kind, e.outcome, 1)),
            }
        }
        grouped
            .iter()
            .map(|(k, o, n)| format!("{}={}×{}", k.as_str(), o.as_str(), n))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// One line per turn. Silent when no guard had anything to say.
    pub fn emit_summary(&self) {
        if !self.events.is_empty() {
            tracing::info!(guards = %self.summary(), "turn guard ledger summary");
        }
    }
}

// ---------------------------------------------------------------------------
// Pure decision table — mirrors the inline conditions it replaces.
// ---------------------------------------------------------------------------

/// Turn-end progress label: a promise-shaped reply that the continue did not
/// (or could not) lift. Suppressed for plan-only requests and greetings.
pub fn should_label_narration(
    is_narration: bool,
    no_execution_requested: bool,
    greeting_input: bool,
) -> bool {
    // greeting_input: the USER's message was a simple greeting — no action
    // was requested, so a promise-shaped reply ("好的，我来帮您…：") is
    // small-model chatter, not a stalled turn. Same suppression rationale
    // as plan-only.
    is_narration && !no_execution_requested && !greeting_input
}

/// NM-250 foreshadow bounded continue: a foreshadow-only or active-unfinished
/// end deserves bounded recovery rounds — even if earlier rounds already
/// searched / listed. Plan-only and greetings stay suppressed.
pub fn should_foreshadow_continue(
    is_foreshadow: bool,
    continue_budget_left: bool,
    no_execution_requested: bool,
    greeting_input: bool,
    iteration_budget_left: bool,
    wall_clock_left: bool,
) -> bool {
    is_foreshadow
        && !no_execution_requested
        && !greeting_input
        && continue_budget_left
        && iteration_budget_left
        && wall_clock_left
}

/// End-note after a foreshadow continue already spent its budget and the
/// reply is STILL foreshadow-only. Prefer an honest "no result" over asking
/// the user to type 继续.
pub fn foreshadow_no_result_note_for_lang(prefers_chinese: bool) -> String {
    if prefers_chinese {
        "本次未取得结果。".to_string()
    } else {
        "No result obtained this turn.".to_string()
    }
}

#[cfg(test)]
pub fn foreshadow_no_result_note(language_hint: &str) -> String {
    foreshadow_no_result_note_for_lang(crate::agent::text_prefers_chinese(language_hint))
}

/// Eval-only ablation switch: `NEOMIND_GUARD_MODE=off` (case-insensitive)
/// disables turn-end action guards (`ForeshadowContinue`, `NarrationLabel`) so
/// an A/B run can measure their net lift. Loop breakers (`SkillExploration`,
/// `SkillRecovery`) and safety caps are NOT ablated.
pub fn guards_disabled(mode: Option<&str>) -> bool {
    matches!(mode.map(str::trim), Some(m) if m.eq_ignore_ascii_case("off"))
}

/// Turn-local guide exploration loop breaker. Successful mutations reset it at the caller.
#[derive(Default)]
pub(crate) struct SkillExplorationBudget {
    empty_searches: usize,
    repeated_loads: usize,
    loaded_guides: std::collections::HashSet<String>,
}

impl SkillExplorationBudget {
    pub(crate) fn observe(&mut self, arguments: &serde_json::Value, data: &serde_json::Value) {
        match arguments.get("action").and_then(|v| v.as_str()) {
            Some("search") => match data.get("found").and_then(|v| v.as_bool()) {
                Some(false) => self.empty_searches += 1,
                Some(true) => self.empty_searches = 0,
                None => {}
            },
            // Turn-scoped single-copy load: repeating the exact same `(id, section)`
            // returns `{"already_present": true, ...}` without re-emitting the body.
            // Count it as repeated exploration so the budget still bounds loops.
            Some("load") if data.get("already_present").and_then(|v| v.as_bool()) == Some(true) => {
                self.repeated_loads += 1;
            }
            Some("load") if data.get("guide").is_some() && data.get("id").is_some() => {
                // Track the resolved guide and its actual revision/content,
                // not spelling variations of its requested id.
                let key = serde_json::json!([data["id"], data["guide"]]).to_string();
                if !self.loaded_guides.insert(key) {
                    self.repeated_loads += 1;
                } else {
                    self.repeated_loads = 0;
                }
            }
            // skill-routing contract: an unresolvable id returns
            // status='needs_selection'/'not_found' (no guide). Re-asking with
            // the SAME unresolved name is a no-progress loop just like a
            // repeated load — count it, or the new contract would let the
            // model spin on "pick a candidate" forever without tripping the
            // budget.
            Some("load")
                if data.get("status").and_then(|v| v.as_str()) == Some("needs_selection")
                    || data.get("status").and_then(|v| v.as_str()) == Some("not_found") =>
            {
                let requested = arguments.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let key = serde_json::json!(["unresolved", requested]).to_string();
                if !self.loaded_guides.insert(key) {
                    self.repeated_loads += 1;
                } else {
                    self.repeated_loads = 0;
                }
            }
            _ => {}
        }
    }

    pub(crate) fn exhausted(&self) -> bool {
        self.empty_searches >= 2 || self.repeated_loads >= 2
    }
}

/// The model has already failed to use these guides productively. Do not
/// ask the same model to invent a final account of the evidence.
pub(crate) fn guide_exploration_reply_for_lang(prefers_chinese: bool) -> &'static str {
    if prefers_chinese {
        "这次操作还没有完成。反复查阅同一份指南没有获得新的进展，我也还没能通过其他工具完成请求。现有结果不足以确认成功。"
    } else {
        "This task is not complete. Re-reading the same guides made no further progress, and the remaining execution did not verify success."
    }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn guide_exploration_reply(request: &str) -> &'static str {
    use crate::agent::semantic_mapper::{Language, SemanticToolMapper};
    guide_exploration_reply_for_lang(matches!(
        SemanticToolMapper::detect_language(request),
        Language::Chinese | Language::Mixed
    ))
}

/// This brief contains only the observed execution state, never an unrelated
/// device inventory or guide content that could be mistaken for vendor facts.
pub(crate) fn guide_recovery_directive() -> &'static str {
    "Guide lookup repeated without new evidence. The skill tool is unavailable \
     for this request only. Continue the ORIGINAL user request using remaining \
     capabilities when useful, respecting its original scope. Use information \
     already supplied. Ask only for a genuinely missing required input; do not \
     invent prerequisites because guide lookup failed. You may answer naturally \
     when you have sufficient verified results."
}

pub(crate) fn guide_exploration_brief() -> &'static str {
    "Verified execution state: repeated workflow-guide lookup made no further \
     progress, and the available results do not resolve the task. \
     Task completion has not been verified by this exit. Answer naturally in \
     the ORIGINAL user's language in at most three short sentences. Use the \
     original goal and supplied information. State what remains unverified. \
     Ask one useful question ONLY if required information is actually missing; \
     otherwise acknowledge incomplete execution without inventing prerequisites. \
     Do not narrate reasoning or claim success."
}

pub(crate) fn usable_exploration_reply(text: &str) -> bool {
    let text = text.trim();
    !text.is_empty()
        && text.chars().count() <= 600
        && !text.starts_with('{')
        && !text.starts_with('[')
        && !text.contains("<think>")
        && !text.contains("</think>")
        && !["the user", "i need to", "let me", "i should"]
            .iter()
            .any(|prefix| text.to_lowercase().starts_with(prefix))
}

pub(crate) fn forced_summary_prompt() -> &'static str {
    "The execution budget or loop guard ended this turn. Answer in the language of \
     the ORIGINAL user request. Use only facts supported by the actual tool results. \
     Distinguish completed and verified work from missing information, failed work, \
     or an unknown outcome. A workflow guide is not evidence about a third-party \
     device or protocol. If no relevant evidence was found, say so explicitly; \
     do not invent protocols, brands, device types, commands, or a successful search. \
     Describe capability limits only if established by the available tools. \
     Ask one concise question if a user-provided detail would unblock the task. \
     Do NOT output tool calls, and do NOT write future-tense promises or retry claims \
     (e.g. 'I will try...', 'Let me check...', '我将尝试...') — execution is ending NOW. \
     Speak directly to the user; never quote internal task-state headers, tool rules, or meta-notes."
}

pub(crate) fn forced_summary_prompt_for_state(has_errors_or_halted: bool) -> String {
    if !has_errors_or_halted {
        return forced_summary_prompt().to_string();
    }
    format!(
        "{}\n\nCRITICAL HONESTY RULE: Execution stopped with tool errors or incomplete progress. \
         NEVER fabricate, guess, or report outputs from failed tool calls as if they succeeded — \
         explicitly report what succeeded, what failed or remains unverified, and suggest concrete next steps.",
        forced_summary_prompt()
    )
}

#[cfg(test)]
mod forced_summary_tests {
    use super::*;

    #[test]
    fn forced_summary_prompt_forbids_promises_and_fabrication() {
        let p = forced_summary_prompt_for_state(true);
        assert!(p.contains("future-tense promises"));
        assert!(p.contains("NEVER fabricate"));
    }
}

#[cfg(test)]
mod exploration_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn misses_are_turn_local_and_rephrasing_cannot_buy_unlimited_search() {
        let mut first = SkillExplorationBudget::default();
        let second = SkillExplorationBudget::default();
        first.observe(
            &json!({"action":"search","query":"小米协议"}),
            &json!({"found":false}),
        );
        assert!(!first.exhausted());
        first.observe(
            &json!({"action":"search","query":"Xiaomi protocols"}),
            &json!({"found":false}),
        );
        assert!(first.exhausted());
        assert!(!second.exhausted());
    }

    #[test]
    fn a_real_match_resets_the_empty_search_streak() {
        let mut budget = SkillExplorationBudget::default();
        let args = json!({"action":"search"});
        budget.observe(&args, &json!({"found":false}));
        budget.observe(&args, &json!({"found":true}));
        budget.observe(&args, &json!({"found":false}));
        assert!(!budget.exhausted());
    }

    #[test]
    fn different_guides_and_revised_guides_are_not_repeated_exploration() {
        let mut budget = SkillExplorationBudget::default();
        let args = json!({"action":"load"});
        for id in ["device", "rule", "dashboard", "agent"] {
            budget.observe(&args, &json!({"id":id,"guide":"body"}));
            assert!(!budget.exhausted());
        }
        budget.observe(&args, &json!({"id":"agent","guide":"body"}));
        assert!(!budget.exhausted());
        budget.observe(&args, &json!({"id":"agent","guide":"new revision"}));
        assert!(!budget.exhausted());
        budget.observe(&args, &json!({"id":"agent","guide":"new revision"}));
        budget.observe(&args, &json!({"id":"agent","guide":"new revision"}));
        assert!(budget.exhausted());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(l: &mut GuardLedger, k: GuardKind, o: GuardOutcome) {
        l.record(k, o, 1, "test");
    }

    #[test]
    fn overview_then_distinct_sections_are_progress_but_repeats_are_not() {
        let mut budget = SkillExplorationBudget::default();
        for (section, guide) in [
            (None, "overview"),
            (Some("Syntax"), "syntax"),
            (Some("Errors"), "errors"),
        ] {
            budget.observe(
                &serde_json::json!({"action":"load","id":"rule-management","section":section}),
                &serde_json::json!({"id":"rule-management","section":section,"guide":guide}),
            );
            assert!(!budget.exhausted());
        }
        for _ in 0..2 {
            budget.observe(
                &serde_json::json!({"action":"load"}),
                &serde_json::json!({"id":"rule-management","section":"Errors","guide":"errors"}),
            );
        }
        assert!(budget.exhausted());
    }

    #[test]
    fn ledger_counts_and_summary() {
        let mut l = GuardLedger::new();
        rec(&mut l, GuardKind::ForeshadowContinue, GuardOutcome::Fired);
        rec(&mut l, GuardKind::NarrationLabel, GuardOutcome::Skipped);
        rec(&mut l, GuardKind::ForeshadowContinue, GuardOutcome::Fired);
        assert_eq!(
            l.count(GuardKind::ForeshadowContinue, GuardOutcome::Fired),
            2
        );
        assert_eq!(l.count(GuardKind::NarrationLabel, GuardOutcome::Skipped), 1);
        assert_eq!(l.count(GuardKind::SkillRecovery, GuardOutcome::Fired), 0);
        let s = l.summary();
        assert_eq!(
            s, "foreshadow_continue=fired×2; narration_label=skipped×1",
            "{s}"
        );
    }

    #[test]
    fn empty_ledger_is_silent() {
        let l = GuardLedger::new();
        assert!(l.events().is_empty());
        assert_eq!(l.summary(), "");
    }

    #[test]
    fn label_is_suppressed_for_plan_only_requests() {
        assert!(should_label_narration(true, false, false));
        assert!(!should_label_narration(true, true, false));
        assert!(!should_label_narration(false, false, false));
        // A greeting input suppresses the label: promise-shaped replies to
        // "你好" are chatter, not a stalled task. Same suppression rationale
        // as plan-only.
        assert!(!should_label_narration(true, false, true));
    }

    #[test]
    fn ablation_switch_parses_env_value() {
        assert!(guards_disabled(Some("off")));
        assert!(guards_disabled(Some("OFF")));
        assert!(guards_disabled(Some(" off ")));
        assert!(!guards_disabled(Some("on")));
        assert!(!guards_disabled(Some("")));
        assert!(!guards_disabled(None));
    }

    #[test]
    fn foreshadow_continue_requires_budget_not_prior_tools() {
        assert!(should_foreshadow_continue(
            true, true, false, false, true, true
        ));
        // Already continued once.
        assert!(!should_foreshadow_continue(
            true, false, false, false, true, true
        ));
        // Plan-only / greeting.
        assert!(!should_foreshadow_continue(
            true, true, true, false, true, true
        ));
        assert!(!should_foreshadow_continue(
            true, true, false, true, true, true
        ));
        // Iteration / wall clock.
        assert!(!should_foreshadow_continue(
            true, true, false, false, false, true
        ));
        assert!(!should_foreshadow_continue(
            true, true, false, false, true, false
        ));
    }

    #[test]
    fn foreshadow_no_result_note_follows_language() {
        assert_eq!(
            foreshadow_no_result_note("今天天气怎么样"),
            "本次未取得结果。"
        );
        assert_eq!(
            foreshadow_no_result_note("What's the weather today?"),
            "No result obtained this turn."
        );
    }

    /// `already_present: true` repeat loads must still count toward
    /// `SkillExplorationBudget::repeated_loads` and exhaust at 2 repeats.
    #[test]
    fn skill_exploration_budget_tracks_already_present_repeats() {
        let mut budget = SkillExplorationBudget::default();
        budget.observe(
            &serde_json::json!({"action": "load", "id": "rule-management"}),
            &serde_json::json!({"id": "rule-management", "guide": "overview"}),
        );
        assert!(!budget.exhausted());

        let load_args = serde_json::json!({"action": "load", "id": "rule-management"});
        let already = serde_json::json!({
            "id": "rule-management",
            "already_present": true,
            "hint": "Guide already in context — do not reload it. Proceed with the next command, or ask the user concisely if a required detail is missing."
        });
        budget.observe(&load_args, &already);
        assert!(!budget.exhausted());
        budget.observe(&load_args, &already);
        assert!(budget.exhausted());
    }
}

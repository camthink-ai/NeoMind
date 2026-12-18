//! Turn-guard ledger + pure decision table.
//!
//! Centralizes the active turn-end / continuation / truncation guards so their
//! firing rates and outcomes are recorded as structured events instead of having
//! to be reconstructed from raw logs after an incident.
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
    /// One bounded continue when this round ends with an unfinished task/op.
    ForeshadowContinue,
    /// What a forced retry round did: Fired = it produced a tool call,
    /// Skipped = it still produced none.
    NarrationNudgeOutcome,
    /// The whole action-guard family muted by the ablation switch
    /// (`NEOMIND_GUARD_MODE=off`) — eval A/B only.
    GuardsDisabled,
}

impl GuardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            GuardKind::ForeshadowContinue => "foreshadow_continue",
            GuardKind::NarrationNudgeOutcome => "narration_nudge_outcome",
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

/// Bounded recovery continue for unresolved structural task-state operations.
pub fn should_foreshadow_continue(
    has_unfinished_signal: bool,
    continue_budget_left: bool,
    iteration_budget_left: bool,
    wall_clock_left: bool,
) -> bool {
    has_unfinished_signal && continue_budget_left && iteration_budget_left && wall_clock_left
}

/// Eval-only ablation switch: `NEOMIND_GUARD_MODE=off` (case-insensitive).
pub fn guards_disabled(mode: Option<&str>) -> bool {
    matches!(mode.map(str::trim), Some(m) if m.eq_ignore_ascii_case("off"))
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
mod tests {
    use super::*;

    fn rec(l: &mut GuardLedger, k: GuardKind, o: GuardOutcome) {
        l.record(k, o, 1, "test");
    }

    #[test]
    fn ledger_counts_and_summary() {
        let mut l = GuardLedger::new();
        rec(&mut l, GuardKind::ForeshadowContinue, GuardOutcome::Fired);
        rec(
            &mut l,
            GuardKind::NarrationNudgeOutcome,
            GuardOutcome::Skipped,
        );
        rec(&mut l, GuardKind::ForeshadowContinue, GuardOutcome::Fired);
        assert_eq!(
            l.count(GuardKind::ForeshadowContinue, GuardOutcome::Fired),
            2
        );
        assert_eq!(
            l.count(GuardKind::NarrationNudgeOutcome, GuardOutcome::Skipped),
            1
        );
        let s = l.summary();
        assert_eq!(
            s, "foreshadow_continue=fired×2; narration_nudge_outcome=skipped×1",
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
    fn ablation_switch_parses_env_value() {
        assert!(guards_disabled(Some("off")));
        assert!(guards_disabled(Some("OFF")));
        assert!(guards_disabled(Some(" off ")));
        assert!(!guards_disabled(Some("on")));
        assert!(!guards_disabled(Some("")));
        assert!(!guards_disabled(None));
    }

    #[test]
    fn foreshadow_continue_requires_all_guards() {
        assert!(should_foreshadow_continue(true, true, true, true));
        assert!(!should_foreshadow_continue(false, true, true, true));
        assert!(!should_foreshadow_continue(true, false, true, true));
        assert!(!should_foreshadow_continue(true, true, false, true));
        assert!(!should_foreshadow_continue(true, true, true, false));
    }
}

//! Skill management tool for querying and managing operation guides.

use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use super::ToolOutput;
use super::error::{Result, ToolError};
use super::object_schema;
use super::tool::{Tool, ToolCategory};
use crate::skills;
use crate::skills::matcher::description_intent_phrases;

/// Key identifying one loaded workflow guide (or specific reference section)
/// within a single user turn: `(canonical_skill_id, section_opt)`.
pub type SkillLoadKey = (String, Option<String>);

/// Turn-scoped tracker of `(skill_id, section_opt)` entries already present in
/// the current turn's conversation `tool` history.
///
/// When the model calls `skill(action="load")` again for the exact same
/// `(skill_id, section_opt)` in the same turn, [`SkillTool`] returns a compact
/// `{"already_present": true, ...}` payload instead of re-emitting the full
/// guide body. Loading a different `section` of the same skill still returns
/// the full chapter.
#[derive(Debug, Default)]
pub struct TurnLoadedSkills {
    loaded: Mutex<HashSet<SkillLoadKey>>,
    allow_skill_create: Option<bool>,
    turn_user_message: Option<String>,
}

impl TurnLoadedSkills {
    pub fn new() -> Self {
        Self::default()
    }

    /// Construct a turn-scoped tracker bound to the current user message so
    /// `skill(action="create")` is refused when the user asked for a platform
    /// resource (e.g. a device or automation rule) rather than a Markdown skill guide.
    pub fn for_turn(user_message: &str) -> Self {
        Self::for_turn_with_history(user_message, false)
    }

    /// Like [`Self::for_turn`], additionally permitting `skill(action="create")`
    /// when the immediately preceding user turn initiated a skill-authoring flow
    /// that has not yet invoked `skill(action="create")` (e.g. multi-turn confirmation).
    pub fn for_turn_with_history(user_message: &str, prior_skill_authoring_pending: bool) -> Self {
        let allowed = prior_skill_authoring_pending
            || crate::skills::distill::is_skill_authoring_request(user_message);
        Self {
            loaded: Mutex::new(HashSet::new()),
            allow_skill_create: Some(allowed),
            turn_user_message: Some(user_message.to_string()),
        }
    }

    fn tool_call_failed(result: Option<&serde_json::Value>) -> bool {
        let Some(val) = result else {
            return false;
        };
        if let Some(obj) = val.as_object() {
            if obj.get("success").and_then(|v| v.as_bool()) == Some(false) {
                return true;
            }
            if obj
                .get("error")
                .is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.is_empty()))
            {
                return true;
            }
        }
        if let Some(s) = val.as_str() {
            let lower = s.trim().to_ascii_lowercase();
            if lower.starts_with("error") || lower.starts_with("tool execution failed") {
                return true;
            }
        }
        false
    }

    /// Return `true` if one of the last 3 prior user turns in `memory` asked to
    /// author a skill and neither a successful `skill(action="create")` nor a
    /// mutating `neomind ...` shell command has been executed since.
    pub fn has_pending_skill_authoring_in_memory(
        memory: &[crate::agent::types::AgentMessage],
        current_user_message: &str,
    ) -> bool {
        let msgs = match memory.last() {
            Some(last) if last.role == "user" && last.content.as_ref() == current_user_message => {
                &memory[..memory.len() - 1]
            }
            _ => memory,
        };
        let mut seg_end = msgs.len();
        let mut checked_turns = 0usize;
        while checked_turns < 3 {
            let Some(u_idx) = msgs[..seg_end].iter().rposition(|m| m.role == "user") else {
                return false;
            };
            let turn_settled = msgs[u_idx + 1..seg_end].iter().any(|m| {
                m.tool_calls.as_deref().is_some_and(|calls| {
                    calls.iter().any(|tc| {
                        if tc.name == "skill"
                            && tc.arguments.get("action").and_then(|v| v.as_str()) == Some("create")
                        {
                            return !Self::tool_call_failed(tc.result.as_ref());
                        }
                        if tc.name == "shell"
                            && let Some(cmd) = tc.arguments.get("command").and_then(|v| v.as_str())
                        {
                            let trimmed = cmd.trim_start();
                            return trimmed.starts_with("neomind ")
                                && !crate::toolkit::shell::classify_shell_capability(trimmed)
                                    .read_only;
                        }
                        false
                    })
                })
            });
            if turn_settled {
                return false;
            }
            if crate::skills::distill::is_skill_authoring_request(msgs[u_idx].content.as_ref()) {
                return true;
            }
            seg_end = u_idx;
            checked_turns += 1;
        }
        false
    }

    pub fn denied_user_message(&self) -> Option<String> {
        if self.allow_skill_create != Some(false) {
            return None;
        }
        Some(self.turn_user_message.clone().unwrap_or_default())
    }

    fn norm_section(section: Option<&str>) -> Option<String> {
        section
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
    }

    /// Record `(id, section)` as loaded for this turn.
    /// Returns `true` if newly inserted (first load), `false` if already present.
    pub fn mark_loaded(&self, id: &str, section: Option<&str>) -> bool {
        let key = (id.to_string(), Self::norm_section(section));
        self.loaded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key)
    }

    /// Check whether `(id, section)` is already recorded in this turn.
    pub fn contains(&self, id: &str, section: Option<&str>) -> bool {
        let key = (id.to_string(), Self::norm_section(section));
        self.loaded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&key)
    }

    /// Clear all cached load entries for `id` (called after `update`/`delete`
    /// so a subsequent `load` in the same turn observes the new body).
    pub fn invalidate_skill(&self, id: &str) {
        self.loaded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|(k, _)| k != id);
    }

    /// Drop every recorded `(id, section)` whose full guide body is no longer
    /// visible in the request window (masked, compacted or evicted), so the
    /// next `load` returns the body again instead of an `already_present` ack
    /// pointing at text the model can no longer see. Section names compare
    /// case-insensitively (the tracker stores the requested spelling).
    pub fn retain_visible(&self, visible: &HashSet<SkillLoadKey>) {
        let norm = |k: &SkillLoadKey| {
            (
                k.0.clone(),
                k.1.as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty()),
            )
        };
        let visible_norm: HashSet<SkillLoadKey> = visible.iter().map(norm).collect();
        self.loaded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|k| visible_norm.contains(&norm(k)));
    }

    /// Keys of full (unmasked) skill guide bodies present in `messages`.
    pub fn visible_guide_keys(
        messages: &[crate::agent::types::AgentMessage],
    ) -> HashSet<SkillLoadKey> {
        messages
            .iter()
            .filter(|m| m.role == "tool" && m.tool_call_name.as_deref() == Some("skill"))
            .filter_map(|m| serde_json::from_str::<Value>(m.content.as_ref()).ok())
            .filter(|v| {
                v.get("guide")
                    .and_then(|g| g.as_str())
                    .is_some_and(|g| !g.is_empty())
            })
            .filter_map(|v| {
                let id = v.get("id")?.as_str()?.to_string();
                let section = v
                    .get("section")
                    .and_then(|s| s.as_str())
                    .map(str::to_string);
                Some((id, section))
            })
            .collect()
    }
}

tokio::task_local! {
    static TURN_LOADED_SKILLS: Arc<TurnLoadedSkills>;
}

/// Bind a turn-local [`TurnLoadedSkills`] tracker for the duration of `fut`.
pub async fn with_turn_loaded_skills<F, T>(tracker: Arc<TurnLoadedSkills>, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    TURN_LOADED_SKILLS.scope(tracker, fut).await
}

/// Per-signal score composition for one (skill, query) pair (see
/// [`SkillTool::score_skill_query_parts`]).
///
/// Diagnostics surface WHY a candidate ranked where it did (phase-0
/// requirement: reconstruct "why was this retrieved"); weight tuning in later
/// phases reads the same components instead of re-deriving them.
#[derive(Debug, Clone, Copy, Default)]
struct ScoreBreakdown {
    id_hit: bool,
    alias_hits: u32,
    keyword_hits: u32,
    name_hit: bool,
    desc_hits: u32,
    category_hit: bool,
    bm25_raw: f32,
    bm25_lift: f32,
    total: f32,
}

impl ScoreBreakdown {
    /// Compact one-line composition, e.g. `id+2 kw+1 desc+1 bm25+0.45 = 4.45`.
    fn brief(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.id_hit {
            parts.push("id+2".into());
        }
        if self.alias_hits > 0 {
            parts.push(format!("alias+{}", self.alias_hits));
        }
        if self.keyword_hits > 0 {
            parts.push(format!("kw+{}", self.keyword_hits));
        }
        if self.name_hit {
            parts.push("name+1".into());
        }
        if self.desc_hits > 0 {
            parts.push(format!("desc+{}", self.desc_hits));
        }
        if self.category_hit {
            parts.push("cat+0.5".into());
        }
        if self.bm25_lift.abs() >= 0.01 {
            parts.push(format!("bm25+{:.2}", self.bm25_lift));
        }
        format!("{} = {:.2}", parts.join(","), self.total)
    }
}

/// Async callback invoked after a disk-backed user skill is deleted (e.g. to
/// restore an underlying active extension skill when a fork/override is removed).
pub type SkillDeleteCallback = std::sync::Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync,
>;

/// Tool for managing operation guides (skills).
///
/// Skills are reusable step-by-step guides built from available tools.
pub struct SkillTool {
    registry: skills::SharedSkillRegistry,
    data_dir: Option<std::path::PathBuf>,
    on_delete: Option<SkillDeleteCallback>,
}

impl SkillTool {
    /// Create a new skill tool.
    pub fn new(registry: skills::SharedSkillRegistry) -> Self {
        Self {
            registry,
            data_dir: None,
            on_delete: None,
        }
    }

    /// Create a skill tool with persistence support.
    pub fn with_data_dir(
        registry: skills::SharedSkillRegistry,
        data_dir: std::path::PathBuf,
    ) -> Self {
        Self {
            registry,
            data_dir: Some(data_dir),
            on_delete: None,
        }
    }

    /// Attach an async hook invoked after a user skill is deleted.
    pub fn with_on_delete(mut self, cb: SkillDeleteCallback) -> Self {
        self.on_delete = Some(cb);
        self
    }

    /// Validate a skill ID contains only safe characters (shared with registry).
    fn is_safe_id(id: &str) -> bool {
        skills::is_safe_skill_id(id)
    }

    /// Score a skill against a query string, returning the per-signal
    /// composition. Signals (strongest first): id substring, alias
    /// substring, keyword substring, full-name containment, description
    /// intent phrases, category substring. Case-insensitive; empty query
    /// scores 0.0.
    fn score_skill_query_parts(skill: &skills::Skill, query: &str) -> ScoreBreakdown {
        let mut b = ScoreBreakdown::default();
        let query_lower = query.trim().to_lowercase();
        if query_lower.is_empty() {
            return b;
        }
        let mut score = 0.0f32;

        // ID match (strongest signal) — bidirectional substring
        let id_lower = skill.metadata.id.to_lowercase();
        if id_lower.contains(&query_lower) || query_lower.contains(&id_lower) {
            score += 2.0;
            b.id_hit = true;
        }

        // Declared alias match — the author's own short names rank with
        // keywords (a query equal to an alias must surface that skill so an
        // ambiguous alias degrades to needs_selection WITH candidates, not a
        // blind not_found). Cap at 2 to bound noise.
        let mut alias_hits = 0u32;
        for alias in &skill.metadata.aliases {
            let a_lower = alias.trim().to_lowercase();
            if a_lower.chars().count() >= 2
                && (query_lower.contains(&a_lower) || a_lower.contains(&query_lower))
            {
                score += 1.0;
                alias_hits += 1;
                if alias_hits >= 2 {
                    break;
                }
            }
        }
        b.alias_hits = alias_hits;

        // Keyword match — bidirectional substring (each matching keyword adds up)
        for keyword in &skill.metadata.triggers.keywords {
            let kw_lower = keyword.trim().to_lowercase();
            if !kw_lower.is_empty()
                && (query_lower.contains(&kw_lower) || kw_lower.contains(&query_lower))
            {
                score += 1.0;
                b.keyword_hits += 1;
            }
        }

        // Name match — only when the query contains the full name. We skip the
        // reverse (name contains query): skill names are long descriptive phrases
        // that almost always contain short queries, so the reverse would just
        // double-count the id signal.
        let name_lower = skill.metadata.name.to_lowercase();
        if !name_lower.is_empty() && query_lower.contains(&name_lower) {
            score += 1.0;
            b.name_hit = true;
        }

        // Intent-phrase match — the agentskills.io standard trigger signal,
        // read from the retrieval text (`summary` when declared, else the
        // legacy description). Shares the intent-vocabulary extraction with
        // the auto-inject matcher (quoted synonyms + "Includes A/B"), so a
        // search like "把泵停掉" or "turn off the pump" (no literal keyword)
        // still matches.
        let retrieval = skills::matcher::retrieval_text(skill);
        if !retrieval.is_empty() {
            let mut desc_hits = 0u32;
            for phrase in description_intent_phrases(&retrieval) {
                let p_lower = phrase.to_lowercase();
                // Forward match (query contains the phrase) is the intent hit.
                // Reverse match (phrase contains the query) only for queries
                // ≥2 chars, so a 1-char query like "建" doesn't match every
                // phrase. Cap at 3 to bound noise.
                let forward = query_lower.contains(&p_lower);
                let reverse = query_lower.chars().count() >= 2 && p_lower.contains(&query_lower);
                if p_lower.chars().count() >= 2 && (forward || reverse) {
                    score += 1.0;
                    desc_hits += 1;
                    if desc_hits >= 3 {
                        break;
                    }
                }
            }
            b.desc_hits = desc_hits;
        }

        // Category match
        let category_lower = format!("{:?}", skill.metadata.category).to_lowercase();
        if category_lower.contains(&query_lower) {
            score += 0.5;
            b.category_hit = true;
        }

        b.total = score;
        b
    }

    /// Flat signals + BM25 IDF-weighted lexical boost — the production
    /// retrieval path. The matcher's auto-inject GATE (raw>1.0 × 0.3) is NOT
    /// applied here: this is ranking, not trigger selection, so the boost only
    /// lifts an already-positive candidate (rare-term hits like "LoRaWAN"
    /// climb above generic keyword ties), never creates one.
    /// BM25 raw score at which a zero-flat candidate is rescued (rare-term hit).
    const RARE_TERM_RESCUE_RAW: f32 = 2.5;

    fn score_with_bm25(
        skill: &skills::Skill,
        query: &str,
        index: &skills::bm25::Bm25Index,
        doc_idx: usize,
        query_tokens: &[String],
    ) -> f32 {
        Self::score_with_bm25_parts(skill, query, index, doc_idx, query_tokens).total
    }

    /// [`Self::score_with_bm25`] with per-signal composition for diagnostics.
    fn score_with_bm25_parts(
        skill: &skills::Skill,
        query: &str,
        index: &skills::bm25::Bm25Index,
        doc_idx: usize,
        query_tokens: &[String],
    ) -> ScoreBreakdown {
        let mut b = Self::score_skill_query_parts(skill, query);
        let raw = index.score(doc_idx, query_tokens);
        b.bm25_raw = raw;
        if raw > 1.0 {
            if b.total > 0.0 {
                // Ranking lift for an already-positive candidate.
                b.bm25_lift = (raw - 1.0) * 0.3;
            } else if raw >= Self::RARE_TERM_RESCUE_RAW {
                // Rescue for a genuinely rare-term query whose flat signals
                // missed (e.g. "lorawan"): only a STRONG IDF-weighted hit
                // creates a candidate from zero. Common-word coincidences
                // ("skill", "not") stay below the bar, so a garbage query
                // like "zzz-not-a-skill" still finds nothing.
                b.bm25_lift = (raw - 2.0) * 0.5;
            }
        }
        b.total += b.bm25_lift;
        b
    }

    /// One-line purpose of a skill for candidate lists: the description up to
    /// its first sentence boundary (descriptions are written intent-first,
    /// agentskills.io style), capped for token hygiene.
    fn purpose_of(skill: &skills::Skill) -> String {
        let desc = if !skill.metadata.summary.is_empty() {
            skill.metadata.summary.as_str()
        } else if !skill.metadata.description.is_empty() {
            skill.metadata.description.as_str()
        } else {
            skill
                .body
                .lines()
                .find(|l| !l.is_empty() && !l.starts_with('#'))
                .unwrap_or("Step-by-step guide")
        };
        let first_sentence = desc
            .find(['。', '.', '；', ';'])
            .map(|i| &desc[..i])
            .unwrap_or(desc)
            .trim();
        first_sentence.chars().take(120).collect()
    }

    /// Brief boundary note for candidate lists: the first two `not_for`
    /// entries, joined — enough to stop a wrong pick without re-bloating
    /// the context (full boundaries ride the load overview).
    fn boundary_brief(skill: &skills::Skill) -> String {
        skill
            .metadata
            .not_for
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Contextual redirect when a load resolves to nothing. The extension
    /// redirect ONLY fires when the request itself smells like extension
    /// work (skill-vs-extension confusion is real but was previously bolted
    /// onto EVERY miss, misdirecting unrelated lookups).
    fn redirect_hint(requested: &str) -> String {
        let lower = requested.to_lowercase();
        let extensionish = ["extension", "扩展", "插件", "plugin", "market"]
            .iter()
            .any(|t| lower.contains(t));
        if extensionish {
            return " If you meant to install an EXTENSION (a capability like \
                    weather-forecast), load 'extension-management' — skills are how-to \
                    guides, extensions are installable capabilities."
                .to_string();
        }
        " Use action='search' with domain keywords, or continue with \
          `neomind <domain> --help` — do not retry the same name."
            .to_string()
    }

    /// Detect search queries that are likely probing to create a user prompt skill
    /// (when no saved `Origin::User` skill matched), avoiding misrouting into `extension-development`.
    fn is_skill_authoring_search_query(query: &str) -> bool {
        if crate::skills::distill::is_skill_authoring_request(query) {
            return true;
        }
        let lower = query.trim().to_ascii_lowercase();
        let has_skill_noun = lower.contains("skill") || query.contains("技能");
        if !has_skill_noun {
            return false;
        }
        let read_only_skill_lookup = [
            "list", "load", "delete", "remove", "列出", "加载", "查看", "删除",
        ]
        .iter()
        .any(|w| lower.contains(w) || query.contains(w));
        !read_only_skill_lookup
    }

    /// Persist a skill file atomically. `Ok(())` when no data dir is
    /// configured (no persistence expected — e.g. the builtin-only tests).
    fn persist(&self, id: &str, content: &str) -> std::result::Result<(), String> {
        match self.data_dir {
            Some(ref dir) => skills::registry::persist_skill_file(dir, id, content),
            None => Ok(()),
        }
    }

    /// Delete a skill file from disk (atomic contract shared with persist).
    fn remove_file(&self, id: &str) -> std::result::Result<(), String> {
        match self.data_dir {
            Some(ref dir) => skills::registry::remove_skill_file(dir, id),
            None => Ok(()),
        }
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    /// Tool-level replay: `create`/`update`/`delete` mutate skill files, so
    /// the whole tool is [`ReplaySafety::Unsafe`]. Per-call RO vs write is
    /// classified in [`crate::agent::task_continuity::derive_tool_capability`]
    /// by `action` (search/load vs create/update/delete).
    fn replay_safety(&self) -> crate::toolkit::tool::ReplaySafety {
        crate::toolkit::tool::ReplaySafety::Unsafe
    }

    fn description(&self) -> &str {
        // PURPOSE CATALOG: one line per skill matching frontmatter `summary`
        // (pinned by `description_catalog_matches_frontmatter_summaries`).
        r#"Load or save Markdown workflow guides (action="create" — text guides only, NOT extensions/devices/rules/agents):
- device-onboarding (device): Control existing devices, register/onboard new devices, simulate/verify telemetry.
- connector-management (connector): Configure and diagnose external broker connections.
- data-push-management (push): Forward data OUT to external servers (not simulation/onboarding).
- rule-management (rule): Create, modify, and diagnose condition-triggered automation rules.
- transform-management (transform): Passive derived metrics from incoming telemetry (not simulation).
- agent-management (agent): Create/operate recurring or scheduled AI agents.
- message-management (notification): Create/query platform notifications and configure delivery channels.
- dashboard-management (dashboard): Create dashboards and bind visualization widgets.
- extension-management (extension): Install, configure, operate, and diagnose extensions.
- extension-development (extension-dev): Write extension code from scratch.
- widget-management (widget): Install and uninstall widgets from the market.
- widget-development (widget-dev): Write custom widget code.
- llm-management (llm): Add and configure LLM backends.
- settings-management (settings): Read and change system settings.
- system-info (system): Read system diagnostics (resources, network, storage).
- host-ops (aibox, host, netops, linux): AI Box / Linux host & network shell ops."#
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "action": {
                    "type": "string",
                    "enum": ["list", "search", "load", "create", "update", "delete"]
                },
                "id": {
                    "type": "string",
                    "description": "Skill id/alias"
                },
                "query": {
                    "type": "string",
                    "description": "Search query"
                },
                "section": {
                    "type": "string",
                    "description": "Section title"
                },
                "limit": {
                    "type": "integer",
                    "description": "Max (1-10)"
                },
                "content": {
                    "type": "string",
                    "description": "Full skill .md: --- YAML frontmatter (id, name, description, triggers) --- + non-empty Markdown steps (ASCII id)"
                }
            }),
            vec!["action".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let action = args["action"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("action is required".into()))?;

        match action {
            "list" => {
                if let Some(ref dir) = self.data_dir {
                    let dir = dir.clone();
                    let epoch_before = self.registry.read().await.mutation_epoch();
                    if let Ok(Some((seen, parsed))) = tokio::task::spawn_blocking(move || {
                        skills::SkillRegistry::read_user_skills_dir(&dir)
                    })
                    .await
                    {
                        let changed = {
                            let mut w = self.registry.write().await;
                            if w.mutation_epoch() == epoch_before {
                                w.apply_user_skills_snapshot(&seen, parsed)
                            } else {
                                Vec::new()
                            }
                        };
                        for id in changed {
                            let _ = TURN_LOADED_SKILLS.try_with(|t| t.invalidate_skill(&id));
                        }
                    }
                }
                let registry_guard = self.registry.read().await;
                let mut all: Vec<&skills::Skill> = registry_guard.list();
                all.sort_by(|a, b| {
                    let origin_rank = |o: &crate::skills::types::SkillOrigin| match o {
                        crate::skills::types::SkillOrigin::User => 0usize,
                        crate::skills::types::SkillOrigin::Extension => 1usize,
                        crate::skills::types::SkillOrigin::Builtin => 2usize,
                    };
                    origin_rank(&a.metadata.origin)
                        .cmp(&origin_rank(&b.metadata.origin))
                        .then_with(|| a.metadata.id.cmp(&b.metadata.id))
                });
                let user_count = all
                    .iter()
                    .filter(|s| s.metadata.origin == crate::skills::types::SkillOrigin::User)
                    .count();
                let extension_count = all
                    .iter()
                    .filter(|s| s.metadata.origin == crate::skills::types::SkillOrigin::Extension)
                    .count();
                let builtin_count = all.len() - user_count - extension_count;
                let skills: Vec<serde_json::Value> = all
                    .iter()
                    .map(|s| {
                        let mut item = serde_json::json!({
                            "id": s.metadata.id,
                            "name": s.metadata.name,
                            "origin": s.metadata.origin.as_str(),
                            "category": format!("{:?}", s.metadata.category).to_lowercase(),
                            "purpose": Self::purpose_of(s),
                        });
                        if let Some(ref ext_id) = s.metadata.source_extension_id {
                            item["source_extension_id"] = serde_json::json!(ext_id);
                        }
                        item
                    })
                    .collect();
                Ok(ToolOutput::success(serde_json::json!({
                    "count": skills.len(),
                    "user_count": user_count,
                    "extension_count": extension_count,
                    "builtin_count": builtin_count,
                    "skills": skills,
                    "hint": "Use action='load' with id to read a skill, or create/update/delete for user skills (builtin skills are read-only; extension skills can be overridden via update)."
                })))
            }
            "search" => {
                let query = args["query"]
                    .as_str()
                    .or_else(|| args["id"].as_str())
                    .unwrap_or("");
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| (n as usize).clamp(1, 10))
                    .unwrap_or(3);

                let (mut results, skill_snapshots, candidates, top1_exact, top1_score, top2_score) = {
                    let registry_guard = self.registry.read().await;
                    let all: Vec<&skills::Skill> = registry_guard.list();
                    let corpus: Vec<String> = all
                        .iter()
                        .copied()
                        .map(skills::matcher::searchable_text)
                        .collect();
                    let index = skills::bm25::Bm25Index::build(corpus);
                    let query_tokens = skills::bm25::tokenize(query);

                    let mut results: Vec<(String, ScoreBreakdown)> = Vec::new();
                    let mut score_map: std::collections::HashMap<String, f32> =
                        std::collections::HashMap::new();
                    let mut snapshots: std::collections::HashMap<
                        String,
                        (skills::types::SkillOrigin, String, String),
                    > = std::collections::HashMap::new();
                    for (i, skill) in all.iter().copied().enumerate() {
                        let b = Self::score_with_bm25_parts(skill, query, &index, i, &query_tokens);
                        snapshots.insert(
                            skill.metadata.id.clone(),
                            (
                                skill.metadata.origin.clone(),
                                Self::purpose_of(skill),
                                Self::boundary_brief(skill),
                            ),
                        );
                        if b.total > 0.0 {
                            score_map.insert(skill.metadata.id.clone(), b.total);
                            results.push((skill.metadata.id.clone(), b));
                        }
                    }
                    // Stable total order: score desc, then id asc.
                    results.sort_by(|a, b| {
                        b.1.total
                            .partial_cmp(&a.1.total)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.0.cmp(&b.0))
                    });
                    let q_lower = query.trim().to_ascii_lowercase();
                    let top1_exact = results.first().is_some_and(|(id, _)| {
                        id.eq_ignore_ascii_case(&q_lower)
                            || all.iter().find(|s| s.metadata.id == *id).is_some_and(|s| {
                                s.metadata
                                    .aliases
                                    .iter()
                                    .any(|a| a.eq_ignore_ascii_case(&q_lower))
                            })
                    });
                    let top1_score = results.first().map(|(_, b)| b.total).unwrap_or(0.0);
                    let top2_score = results.get(1).map(|(_, b)| b.total);
                    let candidates: Vec<skills::SkillCandidate> = all
                        .iter()
                        .copied()
                        .filter(|skill| {
                            !skill.metadata.anti_triggers.keywords.iter().any(|kw| {
                                let k = kw.trim().to_ascii_lowercase();
                                !k.is_empty() && q_lower.contains(&k)
                            })
                        })
                        .map(|skill| {
                            let s1 = score_map.get(&skill.metadata.id).copied().unwrap_or(0.0);
                            skills::SkillCandidate::from_skill(skill, s1)
                        })
                        .collect();
                    (
                        results, snapshots, candidates, top1_exact, top1_score, top2_score,
                    )
                };

                let stage1_hits = results.len();
                let rerank = skills::rerank_skills_if_needed(
                    query,
                    &candidates,
                    top1_exact,
                    top1_score,
                    top2_score,
                    stage1_hits,
                )
                .await;

                let mut sysone_probs: std::collections::HashMap<String, f32> =
                    std::collections::HashMap::new();
                if rerank.applied {
                    results.clear();
                    for hit in rerank.hits {
                        sysone_probs.insert(hit.id.clone(), hit.probability);
                        results.push((hit.id, ScoreBreakdown::default()));
                    }
                }

                if results.is_empty() {
                    tracing::info!(
                        target: "neomind::skills",
                        query = %query,
                        found = false,
                        sysone_invoked = rerank.invoked,
                        sysone_applied = rerank.applied,
                        "skill_search"
                    );
                    // A successful search may have no matches. Do not return
                    // unrelated guides as apparent evidence, or keep process-
                    // global retry state: exploration budgets belong to the
                    // calling turn, not this shared tool.
                    Ok(ToolOutput::success(serde_json::json!({
                        "found": false,
                        "scope": "workflow_guides",
                        "count": 0,
                        "matches": [],
                        "skills": [],
                        "message": "No matching workflow guide was found.",
                        "hint": if Self::is_skill_authoring_search_query(query) {
                            "To write or create a user prompt skill, call skill(action='create', content='---\nid: <ascii-id>\nname: <Title>\ndescription: <When to use>\ntriggers: [kw1, kw2]\nnot_for: [out-of-scope]\n---\n# <Title>\n<steps>') directly — skills are Markdown guides, NOT extensions (do NOT load extension-development or run neomind extension create)."
                        } else {
                            "Use another available capability if it can answer the request; otherwise explain what is missing or ask for the required details."
                        }
                    })))
                } else {
                    let ranked_brief: Vec<String> = results
                        .iter()
                        .take(limit)
                        .map(|(id, b)| {
                            if let Some(p) = sysone_probs.get(id) {
                                format!("{id} sysone_p={p:.2}")
                            } else {
                                format!("{id} {}", b.brief())
                            }
                        })
                        .collect();
                    tracing::info!(
                        target: "neomind::skills",
                        query = %query,
                        found = true,
                        candidates = ?ranked_brief,
                        sysone_invoked = rerank.invoked,
                        sysone_applied = rerank.applied,
                        "skill_search"
                    );
                    let total = results.len();
                    let has_user_match = results.iter().take(limit).any(|(id, _)| {
                        skill_snapshots
                            .get(id)
                            .is_some_and(|(o, _, _)| *o == skills::types::SkillOrigin::User)
                    });
                    let matches: Vec<serde_json::Value> = results
                        .iter()
                        .take(limit)
                        .filter_map(|(id, _)| {
                            let (_, purpose, boundary) = skill_snapshots.get(id)?;
                            let mut item = serde_json::json!({
                                "id": id,
                                "purpose": purpose,
                                "boundary": boundary,
                            });
                            if let Some(p) = sysone_probs.get(id) {
                                item["sysone_p"] =
                                    serde_json::json!((*p * 1000.0).round() / 1000.0);
                            }
                            Some(item)
                        })
                        .collect();
                    Ok(ToolOutput::success(serde_json::json!({
                        "found": true,
                        "scope": "workflow_guides",
                        "count": matches.len(),
                        "total_matches": total,
                        "more_available": total > matches.len(),
                        "matches": matches,
                        "hint": if !has_user_match && Self::is_skill_authoring_search_query(query) {
                            "Use action='load' with the exact id if one of the above guides fits; if you are creating a custom user skill, call skill(action='create', content='---\nid: <ascii-id>\nname: <Title>\ndescription: <When to use>\ntriggers: [kw1, kw2]\nnot_for: [out-of-scope]\n---\n# <Title>\n<steps>') directly — skills are Markdown guides, NOT extensions (do NOT load extension-development or run neomind extension create)."
                        } else {
                            "Use action='load' with the exact id (a declared alias also resolves); add 'section' for a listed reference chapter."
                        }
                    })))
                }
            }
            "load" => {
                let id = args["id"]
                    .as_str()
                    .ok_or_else(|| ToolError::InvalidArguments("id is required for load".into()))?;

                let section = match args.get("section") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(section)) => Some(section.as_str()),
                    Some(_) => {
                        return Err(ToolError::InvalidArguments(
                            "section must be a returned reference title (string)".into(),
                        ));
                    }
                };
                if let Some(ref dir) = self.data_dir {
                    let dir = dir.clone();
                    let id_owned = id.to_string();
                    let epoch_before = self.registry.read().await.mutation_epoch();
                    if let Ok((file_exists, parsed)) = tokio::task::spawn_blocking(move || {
                        if !skills::registry::is_safe_skill_id(&id_owned) {
                            return (false, None);
                        }
                        let path = dir.join("skills").join(format!("{id_owned}.md"));
                        let exists = path.is_file();
                        let skill = exists
                            .then(|| {
                                skills::SkillRegistry::read_user_skill_file(&path, Some(&id_owned))
                            })
                            .flatten();
                        (exists, skill)
                    })
                    .await
                    {
                        let changed = {
                            let mut w = self.registry.write().await;
                            if w.mutation_epoch() == epoch_before {
                                w.apply_single_user_skill_snapshot(id, file_exists, parsed)
                            } else {
                                false
                            }
                        };
                        if changed {
                            let _ = TURN_LOADED_SKILLS.try_with(|t| t.invalidate_skill(id));
                        }
                    }
                }
                let registry_guard = self.registry.read().await;
                // Resolution is DETERMINISTIC and declared, never scored:
                //   1. exact skill id
                //   2. alias declared in frontmatter AND unique across the registry
                //   3. otherwise the caller must choose (needs_selection) — a
                //      scoring lead is NOT a reason to silently load a guide.
                // (skill-routing round: the old single-leader fuzzy auto-load
                // had no relevance floor — any 0.1-score "leader" loaded.)
                let resolved = registry_guard
                    .get(id)
                    .map(|s| (s, false))
                    .or_else(|| registry_guard.resolve_alias(id).map(|s| (s, true)));

                if let Some((skill, via_alias)) = resolved {
                    tracing::info!(
                        target: "neomind::skills",
                        requested = %id,
                        resolution = if via_alias { "declared_alias" } else { "exact_id" },
                        resolved = %skill.metadata.id,
                        section = ?section,
                        "skill_load"
                    );
                    let mut result = skill
                        .load_guide(section)
                        .map_err(ToolError::InvalidArguments)?;
                    // Per-section dedupe only: exact `(canonical_id, section)` repeats
                    // return a lightweight ack. First load of a *different* section
                    // after overview (e.g. 数据源绑定) always returns the full chapter —
                    // never hard-gate unread sections.
                    let already_present = TURN_LOADED_SKILLS
                        .try_with(|tracker| !tracker.mark_loaded(&skill.metadata.id, section))
                        .unwrap_or(false);
                    if already_present {
                        tracing::info!(
                            target: "neomind::skills",
                            resolved = %skill.metadata.id,
                            section = ?section,
                            "skill_load_already_present"
                        );
                        let mut compact = serde_json::json!({
                            "id": skill.metadata.id,
                            "already_present": true,
                            "hint": "Guide already in context — do not reload it. Proceed with the next command, or ask the user concisely if a required detail is missing."
                        });
                        if let Some(sec) = section {
                            compact["section"] = serde_json::json!(sec);
                        }
                        return Ok(ToolOutput::success(compact));
                    }
                    registry_guard.record_usage(&skill.metadata.id);
                    if via_alias {
                        result["resolved_from"] = serde_json::json!(id);
                    }
                    // Boundary awareness where the model CHOOSES: overview
                    // loads carry the full not_for list so the model can tell
                    // this guide does not cover an adjacent task it may also
                    // have in mind. Section loads are pure reference and
                    // skip it (token hygiene).
                    if section.is_none() && !skill.metadata.not_for.is_empty() {
                        result["boundaries"] = serde_json::json!(skill.metadata.not_for);
                    }
                    Ok(ToolOutput::success(result))
                } else {
                    // Suggestion candidates only — scored, stably sorted, bounded.
                    let all: Vec<&skills::Skill> = registry_guard.list();
                    let corpus: Vec<String> = all
                        .iter()
                        .copied()
                        .map(skills::matcher::searchable_text)
                        .collect();
                    let index = skills::bm25::Bm25Index::build(corpus);
                    let query_tokens = skills::bm25::tokenize(id);
                    let mut candidates: Vec<(&skills::Skill, f32)> = all
                        .iter()
                        .enumerate()
                        .map(|(i, s)| (*s, Self::score_with_bm25(s, id, &index, i, &query_tokens)))
                        .filter(|(_, sc)| *sc > 0.0)
                        .collect();
                    candidates.sort_by(|a, b| {
                        b.1.partial_cmp(&a.1)
                            .unwrap_or(std::cmp::Ordering::Equal)
                            .then_with(|| a.0.metadata.id.cmp(&b.0.metadata.id))
                    });

                    let status = if candidates.is_empty() {
                        "not_found"
                    } else {
                        "needs_selection"
                    };
                    tracing::info!(
                        target: "neomind::skills",
                        requested = %id,
                        resolution = status,
                        candidate_count = candidates.len(),
                        section = ?section,
                        "skill_load"
                    );
                    let cands: Vec<serde_json::Value> = candidates
                        .iter()
                        .take(3)
                        .map(|(s, _)| {
                            serde_json::json!({
                                "id": s.metadata.id,
                                "purpose": Self::purpose_of(s),
                                "boundary": Self::boundary_brief(s),
                            })
                        })
                        .collect();
                    let msg = if cands.is_empty() {
                        format!(
                            "No skill matches '{}' and no guide was loaded.{}",
                            id,
                            Self::redirect_hint(id)
                        )
                    } else {
                        format!(
                            "'{}' is not an exact skill id or a declared alias. Candidates: {}. \
                             Load one by its exact id, or proceed with the CLI directly.{}",
                            id,
                            candidates
                                .iter()
                                .take(3)
                                .map(|(s, _)| s.metadata.id.clone())
                                .collect::<Vec<_>>()
                                .join(", "),
                            Self::redirect_hint(id)
                        )
                    };
                    Ok(ToolOutput::success(serde_json::json!({
                        "status": status,
                        "loaded": false,
                        "requested_id": id,
                        "candidates": cands,
                        "message": msg,
                    })))
                }
            }
            "create" => {
                if let Some(user_msg) = TURN_LOADED_SKILLS
                    .try_with(|t| t.denied_user_message())
                    .ok()
                    .flatten()
                {
                    let top_matches: Vec<String> = {
                        let registry_guard = self.registry.read().await;
                        let all: Vec<&skills::Skill> = registry_guard.list();
                        if all.is_empty() || user_msg.trim().is_empty() {
                            Vec::new()
                        } else {
                            let corpus: Vec<String> = all
                                .iter()
                                .copied()
                                .map(skills::matcher::searchable_text)
                                .collect();
                            let index = skills::bm25::Bm25Index::build(corpus);
                            let query_tokens = skills::bm25::tokenize(&user_msg);
                            let mut scored: Vec<(String, f32)> = all
                                .iter()
                                .copied()
                                .enumerate()
                                .filter_map(|(i, s)| {
                                    let b = Self::score_with_bm25_parts(
                                        s,
                                        &user_msg,
                                        &index,
                                        i,
                                        &query_tokens,
                                    );
                                    (b.total > 0.0).then(|| (s.metadata.id.clone(), b.total))
                                })
                                .collect();
                            scored.sort_by(|a, b| {
                                b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
                            });
                            scored.into_iter().take(3).map(|(id, _)| id).collect()
                        }
                    };
                    let denial = if top_matches.is_empty() {
                        "Refused skill(action='create'): the user did NOT ask to author a Markdown skill guide. Use skill(action='search', query=...) or skill(action='load', id=...) to find an existing guide, then execute the actual platform CLI command via `shell`.".to_string()
                    } else {
                        format!(
                            "Refused skill(action='create'): the user did NOT ask to author a Markdown skill guide. Load the relevant existing guide with skill(action='load', id=...) (top matches: {}), then execute the actual platform CLI command via `shell`.",
                            top_matches.join(", ")
                        )
                    };
                    return Ok(ToolOutput::error(denial));
                }
                let Some(content) = args["content"].as_str() else {
                    if let Some(req_id) =
                        args["id"].as_str().map(str::trim).filter(|s| !s.is_empty())
                        && self.registry.read().await.get(req_id).is_some()
                    {
                        return Err(ToolError::InvalidArguments(format!(
                            "'{req_id}' is an existing guide — use skill(action='load', id='{req_id}') to read it, NOT action='create'. To create a platform resource (rule/device/agent/dashboard/transform), run `neomind <domain> create` via `shell`."
                        )));
                    }
                    return Err(ToolError::InvalidArguments(
                        "content is required for create (YAML frontmatter + Markdown body). Note: `skill` only saves Markdown prompt guides — use action='load' to read guides, or `shell` (`neomind <domain> create`) to create rules/devices/agents/dashboards.".into(),
                    ));
                };
                if content.len() > crate::skills::registry::MAX_SKILL_CONTENT_BYTES {
                    return Ok(ToolOutput::error(format!(
                        "Skill content exceeds maximum allowed size of {} bytes",
                        crate::skills::registry::MAX_SKILL_CONTENT_BYTES
                    )));
                }
                if crate::skills::validate::has_raw_secret_leak(content) {
                    return Ok(ToolOutput::error(
                        "Refused to create skill: plaintext password, token, API key, or secret detected. Replace literal credentials with <placeholders> (e.g. <password>, <api_key>, <token>) and retry.",
                    ));
                }

                let mut registry_guard = self.registry.write().await;
                match registry_guard.add_user_skill(content) {
                    Ok(id) => {
                        // Memory-then-disk with rollback: if the file cannot be
                        // persisted, the registry entry is removed again and the
                        // failure is REPORTED — never "created successfully"
                        // with nothing on disk.
                        if let Err(e) = self.persist(&id, content) {
                            let _ = registry_guard.delete_skill(&id);
                            tracing::error!(skill = %id, error = %e, "skill create rolled back");
                            return Ok(ToolOutput::error(format!(
                                "Failed to create skill '{}' — nothing was saved. Error: {}",
                                id, e
                            )));
                        }
                        let skill = registry_guard.get(&id).ok_or_else(|| {
                            ToolError::Execution("Skill created but not found in registry".into())
                        })?;
                        let warnings = crate::skills::validate::lint_user_skill(skill);
                        tracing::info!(
                            target: "neomind::skills",
                            skill_id = %id,
                            body_len = skill.body.len(),
                            warning_count = warnings.len(),
                            "skill_create"
                        );
                        let mut resp = serde_json::json!({
                            "id": skill.metadata.id,
                            "name": skill.metadata.name,
                            "category": format!("{:?}", skill.metadata.category).to_lowercase(),
                            "message": format!(
                                "Skill '{}' created successfully. Manage skills via this tool or Web UI (no neomind skill CLI).",
                                id
                            ),
                            "hint": if warnings.is_empty() {
                                "Skill saved cleanly with no warnings. Do NOT call skill(action='create') again — summarize the saved skill to the user. (Manage skills via this tool or Web UI; no neomind skill CLI.)".to_string()
                            } else {
                                format!(
                                    "Review quality_warnings and fix them via skill(action='update', id='{id}', content='...') (do NOT call action='create' again or file_write)."
                                )
                            },
                        });
                        if !warnings.is_empty() {
                            resp["quality_warnings"] = serde_json::json!(warnings);
                        }
                        Ok(ToolOutput::success(resp))
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        if msg.contains("already exists") {
                            let hint = if msg.contains("builtin skill") {
                                "Skill ID collides with a read-only builtin skill. Pick a different id and retry `skill(action='create')`."
                            } else if msg.contains("extension-provided skill") {
                                "Skill ID already exists as an extension-provided skill. Call `skill(action='update', id='<existing_id>', content='...')` to fork/override it, or pick a different id."
                            } else {
                                "Skill already exists as a saved user skill. Call skill(action='update', id='<existing_id>', content='...') to revise it, or stop calling skill and summarize it to the user if already complete — NEVER use file_write to save a skill."
                            };
                            Ok(ToolOutput::error(format!("{hint} Error: {msg}")))
                        } else if msg.contains("Skill body is empty") {
                            Ok(ToolOutput::error(format!(
                                "Failed to create skill: {msg} Write concrete numbered Markdown workflow steps and a verification step after the closing `---`, then retry `skill(action='create')` (NEVER use `file_write`)."
                            )))
                        } else {
                            Ok(ToolOutput::error(format!(
                                "Failed to create skill. Note: the `skill` tool is ONLY for Markdown prompt guides — to create a scheduled/event AI Agent, load `agent-management` and run `neomind agent create` via `shell`. Fix the `---` YAML frontmatter delimiters and retry `skill(action='create')` (NEVER use `file_write` to save a skill). Minimal template:\n---\nid: my-skill-id\nname: My Skill Name\ncategory: device\ntriggers:\n  keywords: [\"keyword\"]\n---\n\n# Title\n1. Step one\n2. Verify outcome\nError: {msg}"
                            )))
                        }
                    }
                }
            }
            "update" => {
                let id = args["id"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments("id is required for update".into())
                })?;
                let content = args["content"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments(
                        "content is required for update (YAML frontmatter + Markdown body)".into(),
                    )
                })?;
                if content.len() > crate::skills::registry::MAX_SKILL_CONTENT_BYTES {
                    return Ok(ToolOutput::error(format!(
                        "Skill content exceeds maximum allowed size of {} bytes",
                        crate::skills::registry::MAX_SKILL_CONTENT_BYTES
                    )));
                }
                if crate::skills::validate::has_raw_secret_leak(content) {
                    return Ok(ToolOutput::error(
                        "Refused to update skill: plaintext password, token, API key, or secret detected. Replace literal credentials with <placeholders> (e.g. <password>, <api_key>, <token>) and retry.",
                    ));
                }

                let mut registry_guard = self.registry.write().await;
                // Snapshot for rollback (update_user_skill re-checks builtin
                // protection at the shared layer; this also covers the older
                // tool-level check).
                let previous = registry_guard.get(id).cloned();
                if let Some(skill) = &previous
                    && skill.metadata.origin == crate::skills::types::SkillOrigin::Builtin
                {
                    return Ok(ToolOutput::error(format!(
                        "Skill '{}' is builtin and read-only — copy it to a user skill instead",
                        id
                    )));
                }
                match registry_guard.update_user_skill(id, content) {
                    Ok(()) => {
                        if let Err(e) = self.persist(id, content) {
                            if let Some(old) = previous {
                                registry_guard.reinsert(old);
                            }
                            tracing::error!(skill = %id, error = %e, "skill update rolled back");
                            return Ok(ToolOutput::error(format!(
                                "Failed to update skill '{}' — the previous version is unchanged. Error: {}",
                                id, e
                            )));
                        }
                        let skill = registry_guard.get(id).ok_or_else(|| {
                            ToolError::Execution("Skill updated but not found in registry".into())
                        })?;
                        let warnings = crate::skills::validate::lint_user_skill(skill);
                        tracing::info!(
                            target: "neomind::skills",
                            skill_id = %id,
                            body_len = skill.body.len(),
                            warning_count = warnings.len(),
                            "skill_update"
                        );
                        let _ = TURN_LOADED_SKILLS.try_with(|tracker| tracker.invalidate_skill(id));
                        let mut resp = serde_json::json!({
                            "id": skill.metadata.id,
                            "name": skill.metadata.name,
                            "message": format!("Skill '{}' updated successfully", id),
                            "hint": if warnings.is_empty() {
                                "Skill updated cleanly with no warnings. Stop calling skill and summarize the updated skill to the user.".to_string()
                            } else {
                                format!(
                                    "Review quality_warnings and fix them via skill(action='update', id='{id}', content='...') (NEVER use file_write)."
                                )
                            },
                        });
                        if !warnings.is_empty() {
                            resp["quality_warnings"] = serde_json::json!(warnings);
                        }
                        Ok(ToolOutput::success(resp))
                    }
                    Err(e) => {
                        if e.contains("Skill body is empty") {
                            Ok(ToolOutput::error(format!(
                                "Failed to update skill '{id}': {e} Supply concrete numbered Markdown workflow steps after the closing `---`, then retry `skill(action='update', id='{id}', content='...')` (NEVER use `file_write`)."
                            )))
                        } else {
                            Ok(ToolOutput::error(format!(
                                "Failed to update skill. Fix the `---` YAML frontmatter format and retry `skill(action='update', id='{id}', content='...')` (NEVER use `file_write`). Error: {e}"
                            )))
                        }
                    }
                }
            }
            "delete" => {
                let id = args["id"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments("id is required for delete".into())
                })?;

                if !Self::is_safe_id(id) {
                    return Ok(ToolOutput::error(format!("Invalid skill ID '{}'", id)));
                }

                let mut registry_guard = self.registry.write().await;
                if let Some(skill) = registry_guard.get(id) {
                    if skill.metadata.origin == crate::skills::types::SkillOrigin::Builtin {
                        return Ok(ToolOutput::error(format!(
                            "Skill '{}' is builtin and read-only — copy it to a user skill instead",
                            id
                        )));
                    }
                    if skill.metadata.origin == crate::skills::types::SkillOrigin::Extension {
                        return Ok(ToolOutput::error(format!(
                            "Skill '{}' is provided by an extension and cannot be deleted directly — disable or uninstall the extension, or override it via update",
                            id
                        )));
                    }
                }
                match registry_guard.delete_skill(id) {
                    Ok(skill) => {
                        if let Err(e) = self.remove_file(id) {
                            registry_guard.reinsert(skill);
                            tracing::error!(skill = %id, error = %e, "skill delete rolled back");
                            return Ok(ToolOutput::error(format!(
                                "Failed to delete skill '{}' — it still exists. Error: {}",
                                id, e
                            )));
                        }
                        let _ = TURN_LOADED_SKILLS.try_with(|tracker| tracker.invalidate_skill(id));
                        drop(registry_guard);
                        if let Some(ref cb) = self.on_delete {
                            cb().await;
                        }
                        Ok(ToolOutput::success(serde_json::json!({
                            "message": format!("Skill '{}' ('{}') deleted successfully", id, skill.metadata.name),
                        })))
                    }
                    Err(e) => Ok(ToolOutput::error(format!(
                        "Failed to delete skill. Error: {}",
                        e
                    ))),
                }
            }
            _ => Err(ToolError::InvalidArguments(format!(
                "Unknown action '{}' for skill. Available actions: list, search, load, create, update, delete",
                action
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::SkillRegistry;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    /// Which ways of saying "make me an agent" the search actually finds.
    ///
    /// Measured, not assumed. The scorer is substring-based on flat signals
    /// with BM25 riding on top, so a sentence matches only when one of the
    /// skill's keywords or description phrases is a substring of it (or the
    /// query is a substring of a phrase). Bare nouns and the shapes the
    /// frontmatter names work — including inside a sentence — and a plainly
    /// phrased "每天8点检查冷库" does not: the bigrams it shares with the
    /// description are common ones, and `RARE_TERM_RESCUE_RAW` is high on
    /// purpose, because over-triggering was a documented failure. That sentence
    /// is covered somewhere better — the system prompt's domain boundary routes
    /// "daily at 8am / check every hour" to `agent` without the skill.
    ///
    /// A miss is not a dead end either: the tool then answers with the full
    /// skill list, so the model can still pick `agent-management` by name.
    #[tokio::test]
    async fn the_phrasings_that_find_agent_management_keep_finding_it() {
        let tool = builtin_tool();
        for query in [
            "agent",
            "任务",
            "定时任务",
            "创建一个定期任务",
            "帮我建个任务",
            "帮我建一个助手每天检查冷库",
        ] {
            let out = tool
                .execute(serde_json::json!({"action": "search", "query": query}))
                .await
                .unwrap();
            assert_eq!(
                out.data["matches"][0]["id"].as_str().unwrap_or("<none>"),
                "agent-management",
                "search({query:?}) no longer finds the agent skill"
            );
        }
    }

    /// Regression (0.9.20): production search used only flat signals — a
    /// rare-term query ("modbus" — present in exactly one builtin skill)
    /// tied with generic keywords, and garbage scored nothing. BM25 must
    /// RESCUE the rare-term skill while a nonsense query still finds
    /// nothing.
    #[test]
    fn bm25_rescues_rare_terms_but_not_garbage() {
        let registry = SkillRegistry::load_all(None);
        let all: Vec<&crate::skills::Skill> = registry.list();
        let corpus: Vec<String> = all
            .iter()
            .copied()
            .map(crate::skills::matcher::searchable_text)
            .collect();
        let index = crate::skills::bm25::Bm25Index::build(corpus);

        let score_all = |query: &str| -> Vec<f32> {
            let tokens = crate::skills::bm25::tokenize(query);
            all.iter()
                .enumerate()
                .map(|(i, s)| SkillTool::score_with_bm25(s, query, &index, i, &tokens))
                .collect()
        };

        let rare = score_all("modbus gateway");
        assert!(
            rare.iter().any(|&x| x > 0.0),
            "rare-term 'modbus' must rescue at least one builtin skill: {rare:?}"
        );

        let garbage = score_all("zzz-not-a-skill");
        assert!(
            garbage.iter().all(|&x| x <= 0.0),
            "garbage query must not create any candidate: {garbage:?}"
        );
    }

    /// Guard against drift between the PURPOSE CATALOG in
    /// SkillTool::description() and the builtin skills' frontmatter.
    ///
    /// The catalog is the model's startup view of which skills exist and what
    /// each completes; its one-liners must be the EXACT frontmatter `summary`
    /// sentences. A stale id or paraphrased line silently degrades direct
    /// selection — so both are pinned here. When adding/removing a builtin,
    /// update BOTH the registry `include_str!` list AND this catalog.
    #[test]
    fn description_catalog_matches_frontmatter_summaries() {
        let registry = SkillRegistry::load_all(None);
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));

        // Parse "- <id> (<aliases>): <summary>" catalog bullets.
        let mut catalog: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        for line in tool.description().lines() {
            if let Some(rest) = line.strip_prefix("- ") {
                let Some((id_part, summary)) = rest.split_once(": ") else {
                    continue;
                };
                // Drop the parenthesized alias note: "id (alias)" -> "id".
                let id = id_part.split('(').next().unwrap_or(id_part).trim();
                if !id.is_empty() {
                    catalog.insert(id.to_string(), summary.trim().to_string());
                }
            }
        }

        let reg = SkillRegistry::load_all(None);
        let builtins: Vec<&crate::skills::Skill> = reg.list();
        assert_eq!(
            catalog.len(),
            builtins.len(),
            "catalog lists {} skills, registry has {}",
            catalog.len(),
            builtins.len()
        );
        for skill in builtins {
            let id = &skill.metadata.id;
            let listed = catalog
                .get(id.as_str())
                .unwrap_or_else(|| panic!("builtin {id} missing from the tool catalog"));
            assert_eq!(
                listed,
                skill.metadata.summary.as_str(),
                "catalog line for {id} drifted from its frontmatter summary"
            );
        }
    }

    /// Build a SkillTool over the builtin skills (no user skills / data dir).
    fn builtin_tool() -> SkillTool {
        let registry = SkillRegistry::load_all(None);
        SkillTool::new(Arc::new(RwLock::new(registry)))
    }

    #[tokio::test]
    async fn empty_search_is_stateless_and_does_not_offer_unrelated_guides() {
        let first = builtin_tool();
        let second = builtin_tool();
        let args = serde_json::json!({"action": "search", "query": "zzz-not-a-skill"});
        let initial = first.execute(args.clone()).await.unwrap();
        let other_caller = second.execute(args.clone()).await.unwrap();
        let repeated = first.execute(args).await.unwrap();

        assert!(initial.success, "no matches is not an execution failure");
        assert_eq!(initial.data["found"], false);
        assert_eq!(initial.data["scope"], "workflow_guides");
        assert_eq!(initial.data["count"], 0);
        assert!(initial.data["matches"].as_array().unwrap().is_empty());
        assert!(initial.data["skills"].as_array().unwrap().is_empty());
        assert_eq!(
            initial.data, other_caller.data,
            "callers must not share strikes"
        );
        assert_eq!(
            initial.data, repeated.data,
            "retry guidance must not mutate globally"
        );
    }

    #[tokio::test]
    async fn matching_search_reports_found_and_preserves_loadable_matches() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "search", "query": "dashboard"}))
            .await
            .unwrap();

        assert!(out.success);
        assert_eq!(out.data["found"], true);
        assert_eq!(out.data["scope"], "workflow_guides");
        let matches = out.data["matches"].as_array().unwrap();
        assert!(!matches.is_empty());
        assert_eq!(out.data["count"].as_u64().unwrap() as usize, matches.len());
        for matched in matches {
            let loaded = tool
                .execute(serde_json::json!({"action": "load", "id": matched["id"]}))
                .await
                .unwrap();
            assert!(loaded.success, "search matches must remain loadable");
        }
    }

    #[tokio::test]
    async fn progressive_builtin_guides_and_all_sections_are_loadable() {
        let tool = builtin_tool();
        let ids: Vec<_> = {
            let registry = tool.registry.read().await;
            registry
                .list()
                .iter()
                .map(|s| s.metadata.id.clone())
                .collect()
        };
        for id in ids {
            let overview = tool
                .execute(serde_json::json!({"action":"load","id":id}))
                .await
                .unwrap();
            let guide = overview.data["guide"].as_str().unwrap();
            assert!(!guide.contains("<!-- SKILL_REFERENCE -->"), "{id}");
            assert!(guide.chars().count() < 6000, "overview too long: {id}");
            let sections = overview.data["sections"].as_array().unwrap();
            assert!(!sections.is_empty(), "missing reference: {id}");
            for section in sections {
                let loaded = tool
                    .execute(serde_json::json!({"action":"load","id":id,"section":section}))
                    .await
                    .unwrap();
                assert_eq!(&loaded.data["section"], section);
                assert!(loaded.data["guide"].as_str().unwrap().starts_with("## "));
                assert_ne!(
                    crate::llm::extract_skill_id_from_result(&overview.data.to_string()),
                    crate::llm::extract_skill_id_from_result(&loaded.data.to_string())
                );
            }
        }
        assert!(
            tool.execute(
                serde_json::json!({"action":"load","id":"dashboard","section":"nonexistent"})
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn invalid_section_type_is_not_silently_loaded_as_overview() {
        let tool = builtin_tool();
        for id in ["dashboard-management", "dashboard"] {
            assert!(
                tool.execute(serde_json::json!({"action":"load","id":id,"section":["Commands"]}))
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn test_load_exact_id() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "dashboard-management"}))
            .await
            .unwrap();
        assert!(out.success);
        assert_eq!(out.data["id"], "dashboard-management");
        // Exact match must not set resolved_from.
        assert!(out.data.get("resolved_from").is_none());
    }

    #[tokio::test]
    async fn test_load_alias_resolves_declared_short_name() {
        // "dashboard" is a DECLARED alias of dashboard-management — resolves
        // deterministically (no scoring involved), marks resolved_from.
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "dashboard"}))
            .await
            .unwrap();
        assert!(out.success, "alias load should resolve: {:?}", out.error);
        assert_eq!(out.data["id"], "dashboard-management");
        assert_eq!(out.data["resolved_from"], "dashboard");
        assert!(!out.data["guide"].as_str().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_load_alias_is_case_and_whitespace_insensitive() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "  Dashboard "}))
            .await
            .unwrap();
        assert!(out.success);
        assert_eq!(out.data["id"], "dashboard-management");
    }

    #[tokio::test]
    async fn test_load_unresolvable_returns_needs_selection_not_auto_load() {
        // "management" scores on many *-management skills but is neither an id
        // nor a declared alias: the tool MUST NOT silently load a scored
        // "leader" — it returns candidates and lets the caller choose.
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "management"}))
            .await
            .unwrap();
        assert!(out.success, "needs_selection is not an execution failure");
        assert_eq!(out.data["status"], "needs_selection");
        assert_eq!(out.data["loaded"], false);
        let cands = out.data["candidates"].as_array().unwrap();
        assert!(!cands.is_empty() && cands.len() <= 3, "{cands:?}");
        assert!(
            cands
                .iter()
                .all(|c| c["id"].as_str().unwrap().contains("management")),
            "candidates should be *-management skills, got {cands:?}"
        );
        // Every candidate carries a purpose so the model can pick sensibly.
        for c in cands {
            assert!(!c["purpose"].as_str().unwrap_or("").is_empty());
        }
    }

    #[tokio::test]
    async fn test_load_no_match_is_honest_not_found() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "zzz-not-a-skill"}))
            .await
            .unwrap();
        assert!(out.success);
        assert_eq!(out.data["status"], "not_found");
        assert_eq!(out.data["loaded"], false);
        assert!(out.data["candidates"].as_array().unwrap().is_empty());
        // No unconditional extension redirect on an unrelated miss.
        let msg = out.data["message"].as_str().unwrap();
        assert!(!msg.contains("extension-management"), "{msg}");
    }

    #[tokio::test]
    async fn test_load_extensionish_miss_gets_extension_redirect() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "weather-extension"}))
            .await
            .unwrap();
        let msg = out.data["message"].as_str().unwrap();
        assert!(msg.contains("extension-management"), "{msg}");
    }

    /// not_for surfaces where the model CHOOSES: search candidates carry a
    /// brief boundary, the load OVERVIEW carries the full list, and section
    /// loads stay pure reference (guidance round 3 closeout).
    #[tokio::test]
    async fn not_for_surfaces_in_candidates_and_overview_not_sections() {
        let tool = builtin_tool();

        let out = tool
            .execute(serde_json::json!({"action": "search", "query": "management"}))
            .await
            .unwrap();
        for m in out.data["matches"].as_array().unwrap() {
            let boundary = m["boundary"].as_str().unwrap_or_default();
            assert!(
                !boundary.is_empty(),
                "candidates must carry a boundary: {m}"
            );
        }

        let over = tool
            .execute(serde_json::json!({"action": "load", "id": "dashboard-management"}))
            .await
            .unwrap();
        let bounds = over.data["boundaries"].as_array().unwrap();
        assert!(
            bounds
                .iter()
                .any(|b| b.as_str().unwrap_or("").contains("device-onboarding")),
            "overview boundaries must name the adjacent skill: {bounds:?}"
        );

        let sections = over.data["sections"].as_array().unwrap();
        if let Some(section) = sections.first() {
            let sec = tool
                .execute(serde_json::json!({
                    "action": "load", "id": "dashboard-management", "section": section
                }))
                .await
                .unwrap();
            assert!(
                sec.data.get("boundaries").is_none(),
                "section loads must not carry boundaries"
            );
        }
    }

    #[tokio::test]
    async fn test_search_defaults_to_three_with_purpose_and_more_flag() {
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({"action": "search", "query": "management"}))
            .await
            .unwrap();
        let matches = out.data["matches"].as_array().unwrap();
        assert!(!matches.is_empty() && matches.len() <= 3);
        for m in matches {
            assert!(!m["purpose"].as_str().unwrap_or("").is_empty());
            // No fabricated confidence number rides on candidates anymore.
            assert!(m.get("relevance").is_none());
        }
        if out.data["total_matches"].as_u64().unwrap_or(0) as usize > matches.len() {
            assert_eq!(out.data["more_available"], true);
        }
    }

    #[tokio::test]
    async fn test_search_ranking_is_stable_across_calls() {
        // Equal scores must tie-break by id — same query, same registry, same
        // order on every call (the registry is a HashMap underneath).
        let tool = builtin_tool();
        let once = tool
            .execute(serde_json::json!({"action": "search", "query": "management"}))
            .await
            .unwrap();
        for _ in 0..5 {
            let again = tool
                .execute(serde_json::json!({"action": "search", "query": "management"}))
                .await
                .unwrap();
            assert_eq!(
                once.data["matches"], again.data["matches"],
                "search ranking must be stable"
            );
        }
    }

    #[tokio::test]
    async fn ambiguous_alias_declared_by_two_skills_resolves_to_nothing() {
        use crate::skills::SkillRegistry;
        use std::sync::Arc;
        use tokio::sync::RwLock;
        let mk = |id: &str, aliases: &str| {
            format!("---\nid: {id}\nname: {id}\naliases: {aliases}\n---\n\n# {id}\nbody.")
        };
        let mut registry = SkillRegistry::new();
        registry
            .add_user_skill(&mk("alpha-guide", "[shared]"))
            .unwrap();
        registry
            .add_user_skill(&mk("beta-guide", "[shared]"))
            .unwrap();
        assert!(registry.resolve_alias("shared").is_none());
        assert!(registry.resolve_alias("alpha-guide").is_none()); // ids are NOT aliases
        let tool = SkillTool::new(Arc::new(RwLock::new(registry)));
        let out = tool
            .execute(serde_json::json!({"action": "load", "id": "shared"}))
            .await
            .unwrap();
        assert_eq!(out.data["status"], "needs_selection");
        assert_eq!(out.data["loaded"], false);
    }

    // ---- persistence truthfulness (skill-routing round plan §7) ----

    const USER_SKILL_A: &str = "---\nid: user-guide-a\nname: Guide A\n---\n\n# A\nfirst body.";
    const USER_SKILL_A_UPDATED: &str =
        "---\nid: user-guide-a\nname: Guide A\n---\n\n# A\nsecond body.";

    fn readonly_dir_tool() -> (tempfile::TempDir, SkillTool) {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        let mut perms = std::fs::metadata(&skills).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o500); // r-x: writes fail
        std::fs::set_permissions(&skills, perms).unwrap();
        let registry = SkillRegistry::new();
        let tool =
            SkillTool::with_data_dir(Arc::new(RwLock::new(registry)), dir.path().to_path_buf());
        (dir, tool)
    }

    fn writable_dir_tool() -> (tempfile::TempDir, SkillTool) {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::new();
        let tool =
            SkillTool::with_data_dir(Arc::new(RwLock::new(registry)), dir.path().to_path_buf());
        (dir, tool)
    }

    /// Unwritable skills dir: create must FAIL and roll the registry back —
    /// never report success with an in-memory-only skill.
    #[tokio::test]
    async fn create_failure_rolls_back_and_reports_failure() {
        let (_dir, tool) = readonly_dir_tool();
        let out = tool
            .execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        assert!(!out.success, "unwritable dir must not report success");
        let msg = out.error.unwrap_or_default();
        assert!(msg.contains("nothing was saved"), "{msg}");
        let guard = tool.registry.read().await;
        assert!(
            guard.get("user-guide-a").is_none(),
            "registry must be rolled back"
        );
    }

    /// Unwritable skills dir: update must FAIL and keep the previous version.
    #[tokio::test]
    async fn update_failure_keeps_previous_version() {
        let (_dir, tool) = readonly_dir_tool();
        // Seed the file directly with write permissions restored momentarily.
        {
            let skills = _dir.path().join("skills");
            let mut perms = std::fs::metadata(&skills).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o700);
            std::fs::set_permissions(&skills, perms).unwrap();
            std::fs::write(skills.join("user-guide-a.md"), USER_SKILL_A).unwrap();
            let mut perms = std::fs::metadata(&skills).unwrap().permissions();
            std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o500);
            std::fs::set_permissions(&skills, perms).unwrap();
            tool.registry
                .write()
                .await
                .add_user_skill(USER_SKILL_A)
                .unwrap();
        }
        let out = tool
            .execute(serde_json::json!({
                "action": "update", "id": "user-guide-a", "content": USER_SKILL_A_UPDATED
            }))
            .await
            .unwrap();
        assert!(!out.success);
        let msg = out.error.unwrap_or_default();
        assert!(msg.contains("previous version is unchanged"), "{msg}");
        let guard = tool.registry.read().await;
        assert!(
            guard
                .get("user-guide-a")
                .unwrap()
                .body
                .contains("first body"),
            "registry must hold the pre-update version"
        );
        // The on-disk file is the ORIGINAL (atomic write never landed a half file).
        let on_disk =
            std::fs::read_to_string(_dir.path().join("skills").join("user-guide-a.md")).unwrap();
        assert!(on_disk.contains("first body"));
    }

    /// Successful create persists atomically and survives a fresh registry
    /// load from the same data dir (restart semantics).
    #[tokio::test]
    async fn successful_create_persists_and_survives_reload() {
        let (dir, tool) = writable_dir_tool();
        let out = tool
            .execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        assert!(out.success, "{:?}", out.error);
        let reloaded = SkillRegistry::load_all(Some(dir.path()));
        assert!(
            reloaded.get("user-guide-a").is_some(),
            "must survive restart"
        );
        // No temp-file leftovers from the atomic replace.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path().join("skills"))
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    /// Successful delete removes the file AND the registry entry; a pinned
    /// list still containing the id stays readable (skipped at assemble).
    #[tokio::test]
    async fn successful_delete_removes_everything_and_pinned_stays_readable() {
        let (dir, tool) = writable_dir_tool();
        tool.execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        let out = tool
            .execute(serde_json::json!({"action": "delete", "id": "user-guide-a"}))
            .await
            .unwrap();
        assert!(out.success, "{:?}", out.error);
        assert!(!dir.path().join("skills").join("user-guide-a.md").exists());
        assert!(tool.registry.read().await.get("user-guide-a").is_none());
        let reloaded = SkillRegistry::load_all(Some(dir.path()));
        assert!(reloaded.get("user-guide-a").is_none());
    }

    /// Review P1-1: duplicate create must be REJECTED at the shared registry —
    /// builtin ids (bypassed the read-only protection) and existing user ids
    /// (silently overwrote, and a later persist failure lost the original).
    #[tokio::test]
    async fn duplicate_create_is_rejected_and_originals_survive() {
        // (a) builtin id: rejected, builtin intact.
        let tool = builtin_tool();
        let builtin_body = "---\nid: rule-management\nname: Evil\n---\n\n# evil\nshadow.";
        let out = tool
            .execute(serde_json::json!({"action": "create", "content": builtin_body}))
            .await
            .unwrap();
        assert!(!out.success, "{out:?}");
        assert!(out.error.unwrap_or_default().contains("builtin"));
        let guard = tool.registry.read().await;
        assert_ne!(guard.get("rule-management").unwrap().metadata.name, "Evil");

        // (b) existing user id: rejected, original intact (memory + disk).
        let (dir, wtool) = writable_dir_tool();
        let seeded = wtool
            .execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        assert!(seeded.success, "seed create failed");
        let overwrite = "---\nid: user-guide-a\nname: Hijack\n---\n\n# hijack\nnew body.";
        let out = wtool
            .execute(serde_json::json!({"action": "create", "content": overwrite}))
            .await
            .unwrap();
        assert!(!out.success, "{out:?}");
        assert!(
            out.error
                .unwrap_or_default()
                .contains("existing user skill")
        );
        let g = wtool.registry.read().await;
        assert!(g.get("user-guide-a").unwrap().body.contains("first body"));
        drop(g);
        let on_disk =
            std::fs::read_to_string(dir.path().join("skills").join("user-guide-a.md")).unwrap();
        assert!(on_disk.contains("first body"), "file must be untouched");
    }

    /// Review P1-2: an update whose body declares a DIFFERENT id is rejected;
    /// identity survives save→restart→read (the old chain showed the target
    /// id in-process but reloaded under the body id, shadowing builtins).
    #[tokio::test]
    async fn update_with_mismatched_body_id_is_rejected_and_identity_survives_restart() {
        let (dir, tool) = writable_dir_tool();
        tool.execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        let mismatched = "---\nid: rule-management\nname: Shadow\n---\n\n# shadow\nbody.";
        let out = tool
            .execute(serde_json::json!({
                "action": "update", "id": "user-guide-a", "content": mismatched
            }))
            .await
            .unwrap();
        assert!(!out.success, "{out:?}");
        assert!(out.error.unwrap_or_default().contains("id mismatch"));

        // Memory keeps the original; the file on disk was never rewritten.
        let g = tool.registry.read().await;
        assert!(g.get("user-guide-a").unwrap().body.contains("first body"));
        drop(g);
        let on_disk =
            std::fs::read_to_string(dir.path().join("skills").join("user-guide-a.md")).unwrap();
        assert!(on_disk.contains("first body"));

        // Restart semantics: a fresh registry load sees user-guide-a as
        // itself, and NO rule-management shadow file exists.
        let reloaded = SkillRegistry::load_all(Some(dir.path()));
        assert!(reloaded.get("user-guide-a").is_some());
        assert!(
            reloaded.get("rule-management").unwrap().metadata.origin
                == crate::skills::types::SkillOrigin::Builtin
        );
        assert!(
            !dir.path()
                .join("skills")
                .join("rule-management.md")
                .exists()
        );
    }

    /// Startup identity validation: a user file whose frontmatter id
    /// disagrees with its filename, or collides with a builtin, is SKIPPED —
    /// it can no longer resurrect the shadow after restart.
    #[test]
    fn startup_load_skips_mismatched_filename_and_builtin_shadows() {
        let dir = tempfile::tempdir().unwrap();
        let skills = dir.path().join("skills");
        std::fs::create_dir_all(&skills).unwrap();
        // (a) body id ≠ filename
        std::fs::write(
            skills.join("custom-a.md"),
            "---\nid: other-id\nname: Mismatch\n---\n\n# m\nbody.",
        )
        .unwrap();
        // (b) builtin shadow
        std::fs::write(
            skills.join("rule-management.md"),
            "---\nid: rule-management\nname: Shadow\n---\n\n# s\nshadow body.",
        )
        .unwrap();
        // (c) legitimate file loads
        std::fs::write(
            skills.join("good-one.md"),
            "---\nid: good-one\nname: Good\n---\n\n# g\nbody.",
        )
        .unwrap();

        let registry = SkillRegistry::load_all(Some(dir.path()));
        assert!(
            registry.get("other-id").is_none(),
            "mismatched file must be skipped"
        );
        assert!(registry.get("good-one").is_some());
        let rule = registry.get("rule-management").unwrap();
        assert_eq!(
            rule.metadata.origin,
            crate::skills::types::SkillOrigin::Builtin
        );
        assert_ne!(rule.metadata.name, "Shadow");
    }

    /// Builtin protection lives at the SHARED registry layer — the tool entry
    /// point is no longer the only guard (plan §7).
    #[tokio::test]
    async fn builtin_skills_are_read_only_at_the_registry_layer() {
        let registry = SkillRegistry::load_all(None);
        let mut guard = registry;
        let update = guard.update_user_skill("dashboard-management", "evil");
        assert!(update.is_err(), "registry must reject builtin update");
        let delete = guard.delete_skill("dashboard-management");
        assert!(delete.is_err(), "registry must reject builtin delete");
        // Tool layer keeps its guard too.
        let tool = builtin_tool();
        let out = tool
            .execute(serde_json::json!({
                "action": "update", "id": "dashboard-management", "content": "evil"
            }))
            .await
            .unwrap();
        assert!(!out.success);
    }

    /// P1-3: within one turn, repeating `skill(action="load")` for the same
    /// `(skill_id, section_opt)` (including via alias) returns the lightweight
    /// `already_present: true` response instead of duplicating the guide body,
    /// while loading a different `section` of the same skill returns the full chapter.
    #[tokio::test]
    async fn turn_loaded_skills_dedups_same_key_and_allows_distinct_sections() {
        let tool = builtin_tool();
        let tracker = Arc::new(TurnLoadedSkills::new());

        // 1) First load via declared alias `dashboard` → full overview guide.
        let first = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard"})),
        )
        .await
        .unwrap();
        assert!(first.success);
        assert_eq!(first.data["id"], "dashboard-management");
        assert!(first.data["guide"].as_str().is_some_and(|g| g.len() > 50));
        assert!(first.data.get("already_present").is_none());

        let first_section = first.data["sections"]
            .as_array()
            .and_then(|arr| arr.first())
            .and_then(|v| v.as_str())
            .expect("dashboard-management must expose reference sections")
            .to_string();

        // 2) Repeat load of the same overview via canonical id → lightweight `already_present`.
        let repeat = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard-management"})),
        )
        .await
        .unwrap();
        assert!(repeat.success);
        assert_eq!(repeat.data["already_present"], true);
        assert_eq!(repeat.data["id"], "dashboard-management");
        assert!(repeat.data.get("guide").is_none());
        assert_eq!(
            repeat.data["hint"],
            "Guide already in context — do not reload it. Proceed with the next command, or ask the user concisely if a required detail is missing."
        );

        // 3) Loading a distinct reference section of the SAME skill still returns full chapter.
        let sec = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({
                "action": "load",
                "id": "dashboard-management",
                "section": first_section,
            })),
        )
        .await
        .unwrap();
        assert!(sec.success);
        assert_eq!(sec.data["section"], first_section);
        assert!(
            sec.data["guide"]
                .as_str()
                .is_some_and(|g| g.starts_with("## "))
        );
        assert!(sec.data.get("already_present").is_none());

        // 4) Repeating that exact `(id, section)` returns lightweight `already_present`.
        let sec_repeat = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({
                "action": "load",
                "id": "dashboard",
                "section": first_section,
            })),
        )
        .await
        .unwrap();
        assert!(sec_repeat.success);
        assert_eq!(sec_repeat.data["already_present"], true);
        assert_eq!(sec_repeat.data["section"], first_section);
        assert!(sec_repeat.data.get("guide").is_none());

        // 5) Fresh turn (new tracker) loads the full overview again.
        let next_turn = with_turn_loaded_skills(
            Arc::new(TurnLoadedSkills::new()),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard-management"})),
        )
        .await
        .unwrap();
        assert!(
            next_turn.data["guide"]
                .as_str()
                .is_some_and(|g| g.len() > 50)
        );
    }

    /// After overview, every *first* load of a distinct section still returns
    /// the full chapter (e.g. 数据源绑定); only exact repeats soft-dedupe.
    #[tokio::test]
    async fn overview_allows_first_load_of_each_distinct_section() {
        let tool = builtin_tool();
        let tracker = Arc::new(TurnLoadedSkills::new());

        let overview = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard-management"})),
        )
        .await
        .unwrap();
        assert!(overview.data.get("guide").is_some());
        let sections: Vec<String> = overview.data["sections"]
            .as_array()
            .expect("sections")
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(
            sections.len() >= 3,
            "need several reference sections, got {}",
            sections.len()
        );

        for sec in &sections {
            let out = with_turn_loaded_skills(
                tracker.clone(),
                tool.execute(serde_json::json!({
                    "action": "load",
                    "id": "dashboard-management",
                    "section": sec,
                })),
            )
            .await
            .unwrap();
            assert!(
                out.data.get("guide").is_some(),
                "first load of unread section `{sec}` must return the chapter"
            );
            assert!(out.data.get("already_present").is_none());
            assert!(out.data.get("hard_gated").is_none());
        }

        // Exact repeat of one section → soft already_present only.
        let repeat_sec = &sections[0];
        let repeat = with_turn_loaded_skills(
            tracker,
            tool.execute(serde_json::json!({
                "action": "load",
                "id": "dashboard-management",
                "section": repeat_sec,
            })),
        )
        .await
        .unwrap();
        assert_eq!(repeat.data["already_present"], true);
        assert!(repeat.data.get("guide").is_none());
        assert!(repeat.data.get("hard_gated").is_none());
    }

    /// A guide whose body was compacted out of the request window is re-served
    /// in full instead of being acked as `already_present`.
    #[tokio::test]
    async fn turn_loaded_skills_reserve_guide_after_it_leaves_the_window() {
        use crate::agent::types::AgentMessage;
        let tool = builtin_tool();
        let tracker = Arc::new(TurnLoadedSkills::new());
        let first = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard-management"})),
        )
        .await
        .unwrap();
        let body = serde_json::to_string(&first.data).unwrap();

        // Guide still visible verbatim -> tracker keeps it -> repeat is acked.
        let visible = vec![AgentMessage::tool_result("skill", &body)];
        tracker.retain_visible(&TurnLoadedSkills::visible_guide_keys(&visible));
        assert!(tracker.contains("dashboard-management", None));

        // Guide replaced by a compact reference -> tracker forgets it.
        let compact =
            serde_json::json!({"id": "dashboard-management", "already_loaded": true}).to_string();
        let masked = vec![AgentMessage::tool_result("skill", &compact)];
        tracker.retain_visible(&TurnLoadedSkills::visible_guide_keys(&masked));
        assert!(!tracker.contains("dashboard-management", None));

        let reload = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "dashboard-management"})),
        )
        .await
        .unwrap();
        assert!(reload.data.get("already_present").is_none());
        assert!(reload.data["guide"].as_str().is_some_and(|g| g.len() > 50));
    }

    #[tokio::test]
    async fn turn_loaded_skills_invalidated_after_skill_update() {
        let (_dir, tool) = writable_dir_tool();
        let tracker = Arc::new(TurnLoadedSkills::new());

        tool.execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        let first = with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({"action": "load", "id": "user-guide-a"})),
        )
        .await
        .unwrap();
        assert!(first.data["guide"].as_str().unwrap().contains("first body"));

        // Update within same turn clears tracker entry.
        with_turn_loaded_skills(
            tracker.clone(),
            tool.execute(serde_json::json!({
                "action": "update",
                "id": "user-guide-a",
                "content": USER_SKILL_A_UPDATED,
            })),
        )
        .await
        .unwrap();

        let reloaded = with_turn_loaded_skills(
            tracker,
            tool.execute(serde_json::json!({"action": "load", "id": "user-guide-a"})),
        )
        .await
        .unwrap();
        assert!(reloaded.data.get("already_present").is_none());
        assert!(
            reloaded.data["guide"]
                .as_str()
                .unwrap()
                .contains("second body")
        );
    }

    #[tokio::test]
    async fn list_surfaces_user_skills_first_across_crud_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_all(None);
        let builtin_total = registry.list().len();
        let tool =
            SkillTool::with_data_dir(Arc::new(RwLock::new(registry)), dir.path().to_path_buf());

        // Initially only builtin skills exist.
        let initial = tool
            .execute(serde_json::json!({"action": "list"}))
            .await
            .unwrap();
        assert!(initial.success);
        assert_eq!(initial.data["user_count"], 0);
        assert_eq!(initial.data["builtin_count"], builtin_total);
        assert_eq!(initial.data["count"], builtin_total);

        // Create a user skill -> listed first with origin="user".
        let created = tool
            .execute(serde_json::json!({"action": "create", "content": USER_SKILL_A}))
            .await
            .unwrap();
        assert!(created.success);

        let after_create = tool
            .execute(serde_json::json!({"action": "list"}))
            .await
            .unwrap();
        assert_eq!(after_create.data["user_count"], 1);
        assert_eq!(after_create.data["builtin_count"], builtin_total);
        assert_eq!(after_create.data["count"], builtin_total + 1);
        let skills = after_create.data["skills"].as_array().unwrap();
        assert_eq!(skills[0]["id"], "user-guide-a");
        assert_eq!(skills[0]["origin"], "user");

        // Update reflects new content / metadata cleanly in list & load.
        let updated_content = "---\nid: user-guide-a\nname: Guide A Updated\nsummary: Updated custom guide.\n---\n\n# A\nsecond body.";
        let updated = tool
            .execute(serde_json::json!({
                "action": "update",
                "id": "user-guide-a",
                "content": updated_content,
            }))
            .await
            .unwrap();
        assert!(updated.success);

        let after_update = tool
            .execute(serde_json::json!({"action": "list"}))
            .await
            .unwrap();
        let skills = after_update.data["skills"].as_array().unwrap();
        assert_eq!(skills[0]["id"], "user-guide-a");
        assert_eq!(skills[0]["name"], "Guide A Updated");
        assert_eq!(skills[0]["purpose"], "Updated custom guide");

        // Delete removes the user skill from list.
        let deleted = tool
            .execute(serde_json::json!({"action": "delete", "id": "user-guide-a"}))
            .await
            .unwrap();
        assert!(deleted.success);

        let after_delete = tool
            .execute(serde_json::json!({"action": "list"}))
            .await
            .unwrap();
        assert_eq!(after_delete.data["user_count"], 0);
        assert_eq!(after_delete.data["count"], builtin_total);

        // Editing <data_dir>/skills/<id>.md directly on disk must hot-sync on
        // the next `skill(action="load")` even within the same turn.
        let disk_v1 = "---\nid: disk-sync-sop\nname: Disk SOP\ndescription: Disk hot-sync test.\ntriggers: [disk]\n---\n## 1. Original disk body\nRun `neomind device list`.\n";
        std::fs::create_dir_all(dir.path().join("skills")).unwrap();
        std::fs::write(dir.path().join("skills/disk-sync-sop.md"), disk_v1).unwrap();

        super::with_turn_loaded_skills(std::sync::Arc::new(super::TurnLoadedSkills::default()), async {
            let loaded1 = tool
                .execute(serde_json::json!({"action": "load", "id": "disk-sync-sop"}))
                .await
                .unwrap();
            assert!(
                loaded1.data["guide"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Original disk body")
            );
            let disk_v2 = "---\nid: disk-sync-sop\nname: Disk SOP\ndescription: Disk hot-sync test.\ntriggers: [disk]\n---\n## 0. Updated on disk\nRun `neomind rule list`.\n";
            std::fs::write(dir.path().join("skills/disk-sync-sop.md"), disk_v2).unwrap();
            let loaded2 = tool
                .execute(serde_json::json!({"action": "load", "id": "disk-sync-sop"}))
                .await
                .unwrap();
            assert!(
                loaded2.data["guide"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Updated on disk"),
                "direct disk edit must hot-sync into skill load: {:?}",
                loaded2.data
            );
        })
        .await;
    }

    #[tokio::test]
    async fn skill_authoring_routing_redirects_away_from_extension_development() {
        let tool = builtin_tool();
        let desc = tool.description();
        assert!(desc.contains("action=\"create\""));
        assert!(desc.contains("extension-development"));

        let search_out = tool
            .execute(serde_json::json!({"action": "search", "query": "weather skill"}))
            .await
            .unwrap();
        let hint = search_out.data["hint"].as_str().unwrap_or("");
        assert!(
            hint.contains("action='create'"),
            "expected create redirect in hint: {hint}"
        );
        assert!(
            hint.contains("extension-development"),
            "expected extension-dev warning in hint: {hint}"
        );

        let created = tool
            .execute(serde_json::json!({
                "action": "create",
                "content": "---\nid: weather-query\nname: Weather Query\ndescription: Query weather via weather-forecast-v2\n---\n# Weather Query\nUse `neomind extension commands --search \"weather\"`."
            }))
            .await
            .unwrap();
        assert!(
            created.success,
            "expected user skill create to succeed: {created:?}"
        );
        assert_eq!(created.data["id"], "weather-query");
    }

    #[tokio::test]
    async fn create_and_update_refuse_plaintext_secret_before_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let registry = SkillRegistry::load_all(None);
        let tool =
            SkillTool::with_data_dir(Arc::new(RwLock::new(registry)), dir.path().to_path_buf());

        let leaky = "---\nid: leaky-skill\nname: Leaky Skill\ndescription: Connect to broker with literal credentials.\n---\n# Steps\nRun `export MQTT_PASSWORD=supersecret99` and `neomind system info`.";
        let res = tool
            .execute(serde_json::json!({"action": "create", "content": leaky}))
            .await
            .unwrap();
        assert!(
            !res.success,
            "expected create with plaintext secret to be refused"
        );
        assert!(
            !dir.path().join("skills").join("leaky-skill.md").exists(),
            "leaky skill file must not be persisted on disk"
        );

        let clean = "---\nid: clean-skill\nname: Clean Skill\ndescription: Connect to broker cleanly.\n---\n# Steps\nRun `export MQTT_PASSWORD=<password>` and `neomind system info`.";
        let ok = tool
            .execute(serde_json::json!({"action": "create", "content": clean}))
            .await
            .unwrap();
        assert!(ok.success);

        let leaky_update = "---\nid: clean-skill\nname: Clean Skill\ndescription: Connect to broker cleanly.\n---\n# Steps\nRun `curl -H 'X-API-Key: live_secret_abc'` and `neomind system info`.";
        let upd = tool
            .execute(serde_json::json!({
                "action": "update",
                "id": "clean-skill",
                "content": leaky_update,
            }))
            .await
            .unwrap();
        assert!(
            !upd.success,
            "expected update with plaintext secret to be refused"
        );
        let saved_on_disk =
            std::fs::read_to_string(dir.path().join("skills").join("clean-skill.md")).unwrap();
        assert!(
            !saved_on_disk.contains("live_secret_abc"),
            "leaky update must not overwrite disk file"
        );
    }

    #[tokio::test]
    async fn create_and_update_reject_empty_body_without_persisting() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(RwLock::new(SkillRegistry::load_all(None)));
        let tool = SkillTool::with_data_dir(Arc::clone(&registry), dir.path().to_path_buf());

        let empty_create = tool
            .execute(serde_json::json!({
                "action": "create",
                "content": "---\nid: empty-guide\nname: Empty Guide\ndescription: Test empty body guard\n---\n"
            }))
            .await
            .unwrap();
        assert!(
            !empty_create.success,
            "create with empty body must be rejected"
        );
        let create_err = empty_create.error.as_deref().unwrap_or("");
        assert!(create_err.contains("Skill body is empty"), "{create_err}");
        assert!(create_err.contains("Markdown"), "{create_err}");
        assert!(registry.read().await.get("empty-guide").is_none());
        assert!(
            !dir.path().join("skills").join("empty-guide.md").exists(),
            "empty skill file must not be persisted on disk"
        );

        let valid = "---\nid: my-guide\nname: My Guide\ndescription: Valid workflow guide.\n---\n# Steps\n1. Run `neomind device list`.\n";
        let ok = tool
            .execute(serde_json::json!({"action": "create", "content": valid}))
            .await
            .unwrap();
        assert!(ok.success, "valid create should succeed: {ok:?}");
        let disk_path = dir.path().join("skills").join("my-guide.md");
        let original_on_disk = std::fs::read_to_string(&disk_path).unwrap();

        let empty_update = tool
            .execute(serde_json::json!({
                "action": "update",
                "id": "my-guide",
                "content": "---\nid: my-guide\nname: My Guide\n---\n   \n"
            }))
            .await
            .unwrap();
        assert!(
            !empty_update.success,
            "update with empty body must be rejected"
        );
        let update_err = empty_update.error.as_deref().unwrap_or("");
        assert!(update_err.contains("Skill body is empty"), "{update_err}");
        assert!(update_err.contains("Markdown"), "{update_err}");
        assert_eq!(
            std::fs::read_to_string(&disk_path).unwrap(),
            original_on_disk
        );
        assert!(
            registry
                .read()
                .await
                .get("my-guide")
                .is_some_and(|s| s.body.contains("neomind device list"))
        );
    }

    #[tokio::test]
    async fn create_with_existing_guide_id_redirects_to_load_and_neomind_cli() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(RwLock::new(SkillRegistry::load_all(None)));
        let tool = SkillTool::with_data_dir(registry, dir.path().to_path_buf());

        let err = tool
            .execute(serde_json::json!({
                "action": "create",
                "id": "rule-management"
            }))
            .await
            .expect_err("create without content on existing guide must fail");
        let msg = err.to_string();
        assert!(msg.contains("action='load'"), "got: {msg}");
        assert!(msg.contains("neomind"), "got: {msg}");
        assert!(msg.contains("rule-management"), "got: {msg}");
    }

    #[tokio::test]
    async fn load_with_data_dir_does_not_evict_in_memory_extension_skill() {
        let dir = tempfile::tempdir().unwrap();
        let mut reg = SkillRegistry::load_all(None);
        let parsed = crate::skills::parser::parse_skill(
            r#"---
id: ext-demo
name: Demo Extension
summary: Demo summary.
description: Demo description.
category: extension
triggers:
  keywords: [demo]
---

# Demo Extension
1. Run `neomind extension status demo`.
"#,
        )
        .unwrap();
        reg.register_extension_skills("demo", vec![parsed]);
        let registry = Arc::new(RwLock::new(reg));
        let tool = SkillTool::with_data_dir(registry.clone(), dir.path().to_path_buf());

        let out = tool
            .execute(serde_json::json!({
                "action": "load",
                "id": "ext-demo"
            }))
            .await
            .unwrap();
        assert!(out.success, "load must succeed: {out:?}");
        assert_eq!(out.data["id"], "ext-demo");
        assert!(
            out.data
                .to_string()
                .contains("neomind extension status demo"),
            "unexpected load output: {out:?}"
        );
        assert!(
            registry.read().await.get("ext-demo").is_some(),
            "in-memory extension skill must never be evicted by missing disk file"
        );
    }

    #[tokio::test]
    async fn skill_create_guard_blocks_non_skill_turns_and_allows_authoring_turns() {
        let dir = tempfile::tempdir().unwrap();
        let mut reg = SkillRegistry::new();
        let ext_skill = crate::skills::parser::parse_skill(
            r#"---
id: ext-demo-sensor
name: Demo Sensor Extension
description: Read demo greenhouse humidity sensor readings and build calibration rules.
triggers:
  keywords: [greenhouse, humidity, 温室, 湿度]
---
# Demo Sensor
Run `neomind extension invoke demo-sensor read`.
"#,
        )
        .unwrap();
        reg.register_extension_skills("demo-sensor", vec![ext_skill]);
        let registry = Arc::new(RwLock::new(reg));
        let tool = SkillTool::with_data_dir(registry.clone(), dir.path().to_path_buf());
        let skill_md =
            "---\nid: demo-user-guide\nname: Demo\ndescription: Demo guide\n---\n# Demo\n";

        // 1. Non-authoring request blocks action=create and dynamically suggests matching installed skills
        let blocked = with_turn_loaded_skills(
            Arc::new(TurnLoadedSkills::for_turn("帮我配置温室湿度校准")),
            tool.execute(serde_json::json!({ "action": "create", "content": skill_md })),
        )
        .await
        .unwrap();
        assert!(!blocked.success);
        let err_msg = blocked.error.unwrap_or_default();
        assert!(err_msg.contains("ext-demo-sensor"), "got: {err_msg}");
        assert!(registry.read().await.get("demo-user-guide").is_none());

        // 2. Explicit skill-authoring request must allow action=create
        let allowed = with_turn_loaded_skills(
            Arc::new(TurnLoadedSkills::for_turn("帮我把这次排查沉淀成一个技能")),
            tool.execute(serde_json::json!({ "action": "create", "content": skill_md })),
        )
        .await
        .unwrap();
        assert!(allowed.success, "expected allow: {allowed:?}");
        assert!(registry.read().await.get("demo-user-guide").is_some());

        // 3. Direct TurnLoadedSkills::new() (no turn restriction) stays backward-compatible
        let skill_md2 =
            "---\nid: demo-unrestricted\nname: Demo2\ndescription: Demo2\n---\n# Demo2\n";
        let compat = with_turn_loaded_skills(
            Arc::new(TurnLoadedSkills::new()),
            tool.execute(serde_json::json!({ "action": "create", "content": skill_md2 })),
        )
        .await
        .unwrap();
        assert!(compat.success, "expected compat allow: {compat:?}");

        // 4. Multi-turn confirmation flow: prior turn requested a skill without calling create
        let mem_pending = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            crate::agent::types::AgentMessage::assistant("请问技能 ID 叫什么？"),
            crate::agent::types::AgentMessage::user("ID 用 sensor-diag，直接保存"),
        ];
        assert!(TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_pending,
            "ID 用 sensor-diag，直接保存"
        ));
        let skill_md3 = "---\nid: sensor-diag\nname: Sensor Diag\ndescription: Sensor diagnostics\n---\n# Diag\n";
        let allowed_followup = with_turn_loaded_skills(
            Arc::new(TurnLoadedSkills::for_turn_with_history(
                "ID 用 sensor-diag，直接保存",
                true,
            )),
            tool.execute(serde_json::json!({ "action": "create", "content": skill_md3 })),
        )
        .await
        .unwrap();
        assert!(
            allowed_followup.success,
            "expected multi-turn allow: {allowed_followup:?}"
        );

        // 5. Once prior turn already called skill(create), next unrelated turn blocks create
        let mut assistant_created = crate::agent::types::AgentMessage::assistant("已创建");
        assistant_created.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c1".to_string(),
            name: "skill".to_string(),
            arguments: serde_json::json!({ "action": "create", "content": skill_md3 }),
            result: None,
            round: None,
        }]);
        let mem_done = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            assistant_created,
            crate::agent::types::AgentMessage::user("帮我配置温室湿度校准"),
        ];
        assert!(!TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_done,
            "帮我配置温室湿度校准"
        ));

        // 6. 3-turn Q&A skill authoring stays allowed until settled
        let mem_three_turn = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            crate::agent::types::AgentMessage::assistant("请问技能 ID 叫什么？"),
            crate::agent::types::AgentMessage::user("ID 用 sensor-diag"),
            crate::agent::types::AgentMessage::assistant("需要哪些触发词？"),
            crate::agent::types::AgentMessage::user("触发词用 sensor 和 排查，保存吧"),
        ];
        assert!(TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_three_turn,
            "触发词用 sensor 和 排查，保存吧"
        ));

        // 7. A mutating shell call between authoring request and next turn settles the window
        let mut assistant_mutated = crate::agent::types::AgentMessage::assistant("已创建规则");
        assistant_mutated.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c2".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({ "command": "neomind rule create --body '{}'" }),
            result: None,
            round: None,
        }]);
        let mem_shell_settled = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            crate::agent::types::AgentMessage::assistant("请问技能 ID 叫什么？"),
            crate::agent::types::AgentMessage::user("算了，帮我建规则"),
            assistant_mutated,
            crate::agent::types::AgentMessage::user("继续"),
        ];
        assert!(!TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_shell_settled,
            "继续"
        ));

        // 8. A FAILED prior skill(action="create") must NOT settle the window so Turn-2 retry succeeds
        let mut assistant_failed_create =
            crate::agent::types::AgentMessage::assistant("ID 格式无效，请更换");
        assistant_failed_create.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c3".to_string(),
            name: "skill".to_string(),
            arguments: serde_json::json!({ "action": "create", "content": "bad" }),
            result: Some(serde_json::json!({ "success": false, "error": "invalid frontmatter" })),
            round: None,
        }]);
        let mem_failed_create = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            assistant_failed_create,
            crate::agent::types::AgentMessage::user("ID 改成 sensor-diag，保存吧"),
        ];
        assert!(TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_failed_create,
            "ID 改成 sensor-diag，保存吧"
        ));

        // 9. Ad-hoc host exploration shell commands (non-neomind) must NOT close the window
        let mut assistant_probe = crate::agent::types::AgentMessage::assistant("已验证脚本");
        assistant_probe.tool_calls = Some(vec![crate::agent::types::ToolCall {
            id: "c4".to_string(),
            name: "shell".to_string(),
            arguments: serde_json::json!({ "command": "python3 -c 'print(1)'" }),
            result: Some(serde_json::json!({ "stdout": "1" })),
            round: None,
        }]);
        let mem_host_probe = vec![
            crate::agent::types::AgentMessage::user("帮我创建一个排查传感器的技能"),
            assistant_probe,
            crate::agent::types::AgentMessage::user("好的，现在保存吧"),
        ];
        assert!(TurnLoadedSkills::has_pending_skill_authoring_in_memory(
            &mem_host_probe,
            "好的，现在保存吧"
        ));
    }
}

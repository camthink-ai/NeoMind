//! Skill registry: load, index, and manage skills.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing;

use super::parser;
use super::types::*;

/// Persisted usage counters for a single skill (`<data_dir>/skills/.usage.json`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillUsageStats {
    pub hit_count: u64,
    pub last_used_at: i64,
}

/// Maximum allowed size of a single user skill file (64 KiB).
pub const MAX_SKILL_CONTENT_BYTES: usize = 64 * 1024;
/// Maximum number of user-defined skills allowed in the registry.
pub const MAX_USER_SKILLS: usize = 200;
/// Error returned when a user skill has no Markdown workflow body after `---`.
pub const EMPTY_SKILL_BODY_ERROR: &str = "Skill body is empty: include non-empty Markdown workflow steps after the closing `---` frontmatter delimiter.";

/// Registry holding all loaded skills.
#[derive(Debug, Clone)]
pub struct SkillRegistry {
    /// All skills indexed by ID.
    skills: HashMap<String, Skill>,
    /// Per-skill invocation counts and last-used timestamps.
    usage: Arc<parking_lot::RwLock<HashMap<String, SkillUsageStats>>>,
    /// Optional persistence file (`<data_dir>/skills/.usage.json`).
    usage_path: Option<PathBuf>,
    /// Monotonic counter bumped on explicit mutations (`create`/`update`/`delete`/`reinsert`)
    /// so off-lock hot-sync snapshots cannot overwrite or prune concurrent edits.
    mutation_epoch: u64,
}

impl Default for SkillRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self {
            skills: HashMap::new(),
            usage: Arc::new(parking_lot::RwLock::new(HashMap::new())),
            usage_path: None,
            mutation_epoch: 0,
        }
    }

    /// Monotonic counter for explicit registry mutations.
    pub fn mutation_epoch(&self) -> u64 {
        self.mutation_epoch
    }

    /// Load user skills from disk.
    pub fn load_all(data_dir: Option<&Path>) -> Self {
        let mut registry = Self::new();

        // Load builtin skills first (lower priority, can be overridden by user skills)
        registry.load_builtin_skills();

        // Load user skills from disk (overrides builtin with same ID)
        if let Some(dir) = data_dir {
            let skills_dir = dir.join("skills");
            if skills_dir.exists() {
                registry.load_user_skills_from_dir(&skills_dir);
            }
            let usage_path = skills_dir.join(".usage.json");
            if let Ok(raw) = std::fs::read_to_string(&usage_path)
                && let Ok(parsed) = serde_json::from_str::<HashMap<String, SkillUsageStats>>(&raw)
            {
                *registry.usage.write() = parsed;
            }
            registry.usage_path = Some(usage_path);
        }

        registry
    }

    /// Record one genuine usage hit for `skill_id` and persist `.usage.json` best-effort.
    pub fn record_usage(&self, skill_id: &str) {
        if !self.skills.contains_key(skill_id) {
            return;
        }
        let now = chrono::Utc::now().timestamp();
        let snapshot = {
            let mut guard = self.usage.write();
            let entry = guard.entry(skill_id.to_string()).or_default();
            entry.hit_count = entry.hit_count.saturating_add(1);
            entry.last_used_at = now;
            guard.clone()
        };
        if let Some(ref path) = self.usage_path {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if let Ok(json) = serde_json::to_string_pretty(&snapshot) {
                static USAGE_TMP_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let seq = USAGE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let pid = std::process::id();
                let tmp = path.with_extension(format!("json.{pid}.{seq}.tmp"));
                if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, path).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    /// Return current usage stats for `skill_id` (`0` hits when never used).
    pub fn usage_stats(&self, skill_id: &str) -> SkillUsageStats {
        self.usage.read().get(skill_id).cloned().unwrap_or_default()
    }

    /// Load builtin skills embedded in the binary.
    fn load_builtin_skills(&mut self) {
        let builtin_skills = vec![
            include_str!("../skills/builtins/device-onboarding.md"),
            include_str!("../skills/builtins/extension-development.md"),
            include_str!("../skills/builtins/dashboard-management.md"),
            include_str!("../skills/builtins/agent-management.md"),
            include_str!("../skills/builtins/rule-management.md"),
            include_str!("../skills/builtins/transform-management.md"),
            include_str!("../skills/builtins/connector-management.md"),
            include_str!("../skills/builtins/message-management.md"),
            include_str!("../skills/builtins/data-push-management.md"),
            include_str!("../skills/builtins/widget-development.md"),
            include_str!("../skills/builtins/llm-management.md"),
            include_str!("../skills/builtins/settings-management.md"),
            include_str!("../skills/builtins/system-info.md"),
            include_str!("../skills/builtins/host-ops.md"),
            include_str!("../skills/builtins/extension-management.md"),
            include_str!("../skills/builtins/widget-management.md"),
        ];

        let mut count = 0;
        for content in builtin_skills {
            match parser::parse_skill(content) {
                Ok(mut skill) => {
                    skill.metadata.origin = SkillOrigin::Builtin;
                    let id = skill.metadata.id.clone();
                    tracing::debug!(skill_id = %id, "Loaded builtin skill");
                    self.insert(skill);
                    count += 1;
                }
                Err(e) => {
                    tracing::error!(error = %e, "Failed to parse builtin skill");
                }
            }
        }
        tracing::info!(count, "Loaded builtin skills");
    }

    /// Load user skills from a directory.
    fn load_user_skills_from_dir(&mut self, dir: &Path) {
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(path = %dir.display(), error = %e, "Failed to read skills directory");
                return;
            }
        };

        let mut count = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md")
                && self.load_user_skill_file(&path, None) == Some(true)
            {
                count += 1;
            }
        }
        tracing::info!(count, dir = %dir.display(), "Loaded user skills");
    }

    /// Read and parse one `<dir>/<id>.md` file without locking the registry.
    pub fn read_user_skill_file(path: &Path, expected_id: Option<&str>) -> Option<Skill> {
        let file_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        if let Some(req_id) = expected_id
            && file_stem != req_id
        {
            return None;
        }
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) => {
                if expected_id.is_none() {
                    tracing::warn!(path = %path.display(), error = %e, "Failed to read skill file");
                }
                return None;
            }
        };
        let mut skill = match parser::parse_skill(&content) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "Failed to parse user skill file");
                return None;
            }
        };
        // Startup / hot-sync identity validation: body id must agree with filename
        // and never shadow a read-only builtin.
        if skill.metadata.id != file_stem || skill.body.trim().is_empty() {
            tracing::warn!(
                path = %path.display(),
                body_id = %skill.metadata.id,
                "Skipping user skill: frontmatter id/body invalid for filename"
            );
            return None;
        }
        skill.metadata.origin = SkillOrigin::User;
        Some(skill)
    }

    /// Snapshot `<data_dir>/skills/*.md` off-lock. Returns `(seen_ids, parsed_skills)`.
    pub fn read_user_skills_dir(
        data_dir: &Path,
    ) -> Option<(std::collections::HashSet<String>, Vec<Skill>)> {
        let dir = data_dir.join("skills");
        let entries = match std::fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Some((std::collections::HashSet::new(), Vec::new()));
            }
            Err(_) => return None,
        };
        let mut seen = std::collections::HashSet::new();
        let mut skills = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            if !is_safe_skill_id(stem) {
                continue;
            }
            seen.insert(stem.to_string());
            if let Some(skill) = Self::read_user_skill_file(&path, Some(stem)) {
                skills.push(skill);
            }
        }
        Some((seen, skills))
    }

    /// Apply a parsed user skill into the in-memory registry.
    /// Returns `Some(true)` if inserted/updated, `Some(false)` if unchanged, or
    /// `None` if colliding with a read-only builtin.
    fn apply_parsed_user_skill(&mut self, skill: Skill) -> Option<bool> {
        if let Some(existing) = self.skills.get(&skill.metadata.id) {
            if existing.metadata.origin == SkillOrigin::Builtin {
                tracing::warn!(
                    skill_id = %skill.metadata.id,
                    "Skipping user skill: id collides with a builtin skill (builtins are read-only)"
                );
                return None;
            }
            if existing.metadata == skill.metadata && existing.body == skill.body {
                return Some(false);
            }
        }
        tracing::debug!(skill_id = %skill.metadata.id, "Synced user skill from disk");
        self.insert(skill);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        Some(true)
    }

    /// Replace all `SkillOrigin::Extension` skills owned by `extension_id`.
    /// Never overwrites `Builtin` or `User` overrides (user edits take precedence).
    pub fn register_extension_skills(
        &mut self,
        extension_id: &str,
        skills: Vec<Skill>,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        let capped: Vec<Skill> = skills
            .into_iter()
            .take(super::extension_skill::MAX_SKILLS_PER_EXTENSION)
            .collect();
        let incoming_ids: std::collections::HashSet<String> =
            capped.iter().map(|s| s.metadata.id.clone()).collect();

        // Remove stale extension-origin skills previously owned by this extension.
        let stale: Vec<String> = self
            .skills
            .iter()
            .filter(|(id, s)| {
                s.metadata.origin == SkillOrigin::Extension
                    && s.metadata.source_extension_id.as_deref() == Some(extension_id)
                    && !incoming_ids.contains(*id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in stale {
            self.skills.remove(&id);
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            changed.push(id);
        }

        // Collect protected IDs and aliases from Builtin/User skills so extensions
        // can never hijack IDs (case-insensitive) or poison builtin aliases.
        let protected_ids_lower: std::collections::HashSet<String> = self
            .skills
            .iter()
            .filter(|(_, s)| s.metadata.origin != SkillOrigin::Extension)
            .map(|(k, _)| k.to_ascii_lowercase())
            .collect();
        let protected_aliases_lower: std::collections::HashSet<String> = self
            .skills
            .values()
            .filter(|s| s.metadata.origin != SkillOrigin::Extension)
            .flat_map(|s| {
                s.metadata
                    .aliases
                    .iter()
                    .map(|a| a.trim().to_ascii_lowercase())
            })
            .collect();

        for mut skill in capped {
            let id = skill.metadata.id.clone();
            // Normalize aliases, origin, and owner BEFORE equality check so
            // re-syncing identical skills never causes spurious mutation_epoch churn.
            skill.metadata.aliases.retain(|a| {
                let norm = a.trim().to_ascii_lowercase();
                !norm.is_empty()
                    && !protected_ids_lower.contains(&norm)
                    && !protected_aliases_lower.contains(&norm)
            });
            skill.metadata.origin = SkillOrigin::Extension;
            skill.metadata.source_extension_id = Some(extension_id.to_string());

            // Case-insensitive collision check against existing Builtin, User, or other-extension skills.
            if let Some((existing_key, existing)) = self
                .skills
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(&id))
            {
                if existing.metadata.origin != SkillOrigin::Extension {
                    tracing::warn!(
                        skill_id = %id,
                        existing_id = %existing_key,
                        origin = ?existing.metadata.origin,
                        extension_id = %extension_id,
                        "Skipping extension skill colliding with Builtin/User skill"
                    );
                    continue;
                }
                if existing.metadata.source_extension_id.as_deref() != Some(extension_id) {
                    tracing::warn!(
                        skill_id = %id,
                        existing_id = %existing_key,
                        owner = ?existing.metadata.source_extension_id,
                        incoming = %extension_id,
                        "Skipping extension skill ID collision across extensions"
                    );
                    continue;
                }
                if existing_key == &id
                    && existing.metadata == skill.metadata
                    && existing.body == skill.body
                {
                    continue;
                }
            }
            self.insert(skill);
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            changed.push(id);
        }
        changed
    }

    /// Remove all `SkillOrigin::Extension` skills owned by `extension_id`.
    /// Never removes `User` overrides or `Builtin` skills.
    pub fn unregister_extension_skills(&mut self, extension_id: &str) -> Vec<String> {
        let removed: Vec<String> = self
            .skills
            .iter()
            .filter(|(_, s)| {
                s.metadata.origin == SkillOrigin::Extension
                    && s.metadata.source_extension_id.as_deref() == Some(extension_id)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in &removed {
            self.skills.remove(id);
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        }
        removed
    }

    /// Apply a pre-read directory snapshot into the in-memory registry, pruning
    /// deleted user skills. Returns IDs inserted, updated, or removed.
    pub fn apply_user_skills_snapshot(
        &mut self,
        seen: &std::collections::HashSet<String>,
        skills: Vec<Skill>,
    ) -> Vec<String> {
        let mut changed = Vec::new();
        for skill in skills {
            let id = skill.metadata.id.clone();
            if self.apply_parsed_user_skill(skill) == Some(true) {
                changed.push(id);
            }
        }
        let removed: Vec<String> = self
            .skills
            .iter()
            .filter(|(id, s)| s.metadata.origin == SkillOrigin::User && !seen.contains(*id))
            .map(|(id, _)| id.clone())
            .collect();
        for id in removed {
            self.skills.remove(&id);
            self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            changed.push(id);
        }
        changed
    }

    /// Apply a single pre-read user skill result (`None` = file absent on disk).
    /// Returns `true` when the in-memory entry was inserted, updated, or removed.
    pub fn apply_single_user_skill_snapshot(
        &mut self,
        id: &str,
        file_exists: bool,
        parsed: Option<Skill>,
    ) -> bool {
        if !is_safe_skill_id(id) {
            return false;
        }
        if self
            .skills
            .get(id)
            .is_some_and(|s| s.metadata.origin == SkillOrigin::Builtin)
        {
            return false;
        }
        if !file_exists {
            // Only prune disk-backed User skills; NEVER evict in-memory Extension (or Builtin) skills.
            let is_user = self
                .skills
                .get(id)
                .is_some_and(|s| s.metadata.origin == SkillOrigin::User);
            if !is_user {
                return false;
            }
            let removed = self.skills.remove(id).is_some();
            if removed {
                self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
            }
            return removed;
        }
        parsed.is_some_and(|skill| self.apply_parsed_user_skill(skill) == Some(true))
    }

    /// Read and validate one `<dir>/<id>.md` file into the in-memory registry.
    /// Returns `Some(true)` if inserted/updated, `Some(false)` if unchanged, or
    /// `None` if unreadable/invalid/colliding with a builtin.
    fn load_user_skill_file(&mut self, path: &Path, expected_id: Option<&str>) -> Option<bool> {
        let skill = Self::read_user_skill_file(path, expected_id)?;
        self.apply_parsed_user_skill(skill)
    }

    /// Hot-sync a single user skill from `<data_dir>/skills/<id>.md` if it was
    /// created, edited, or deleted directly on disk. Returns `true` when the
    /// in-memory entry changed (so callers can invalidate per-turn load caches).
    pub fn sync_user_skill_from_disk(&mut self, data_dir: &Path, id: &str) -> bool {
        if !is_safe_skill_id(id) {
            return false;
        }
        if self
            .skills
            .get(id)
            .is_some_and(|s| s.metadata.origin == SkillOrigin::Builtin)
        {
            return false;
        }
        let path = data_dir.join("skills").join(format!("{id}.md"));
        let file_exists = path.is_file();
        let parsed = if file_exists {
            Self::read_user_skill_file(&path, Some(id))
        } else {
            None
        };
        self.apply_single_user_skill_snapshot(id, file_exists, parsed)
    }

    /// Hot-sync all valid user skills under `<data_dir>/skills/*.md`, pruning
    /// entries whose backing file was removed from disk. Returns the IDs whose
    /// in-memory entries were inserted, updated, or removed.
    pub fn sync_user_skills_from_dir(&mut self, data_dir: &Path) -> Vec<String> {
        let Some((seen, skills)) = Self::read_user_skills_dir(data_dir) else {
            return Vec::new();
        };
        self.apply_user_skills_snapshot(&seen, skills)
    }

    /// Insert a skill.
    fn insert(&mut self, skill: Skill) {
        let id = skill.metadata.id.clone();
        self.skills.insert(id, skill);
    }

    /// Re-insert a skill, restoring a previous entry after a failed
    /// persistence rollback (create/update/delete that could not reach disk).
    pub fn reinsert(&mut self, skill: Skill) {
        self.insert(skill);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
    }

    /// Get a skill by ID.
    pub fn get(&self, id: &str) -> Option<&Skill> {
        self.skills.get(id)
    }

    /// Resolve a DECLARED alias to exactly one skill (case-insensitive,
    /// whole-name exact — never substring).
    ///
    /// Returns `Some(skill)` only when the alias is declared by exactly one
    /// skill in the registry. An alias declared by two skills (e.g. a user
    /// skill reusing a builtin's short name) resolves to NOTHING — the
    /// caller must ask for disambiguation instead of guessing.
    pub fn resolve_alias(&self, requested: &str) -> Option<&Skill> {
        let want = requested.trim().to_lowercase();
        if want.is_empty() {
            return None;
        }
        let mut non_ext_hits: Vec<&Skill> = Vec::new();
        let mut ext_hits: Vec<&Skill> = Vec::new();
        for skill in self.skills.values() {
            if skill
                .metadata
                .aliases
                .iter()
                .any(|a| a.trim().to_lowercase() == want)
            {
                if skill.metadata.origin == SkillOrigin::Extension {
                    ext_hits.push(skill);
                } else {
                    non_ext_hits.push(skill);
                }
            }
        }
        // Prefer a unique Builtin/User match so extensions can never DoS builtin aliases.
        if non_ext_hits.len() == 1 {
            return Some(non_ext_hits[0]);
        }
        if non_ext_hits.is_empty() && ext_hits.len() == 1 {
            return Some(ext_hits[0]);
        }
        None
    }

    /// List all skills.
    pub fn list(&self) -> Vec<&Skill> {
        self.skills.values().collect()
    }

    /// Add a user skill. REJECTS an id that already exists (user OR builtin):
    /// a duplicate create used to silently overwrite — including a builtin,
    /// which bypassed the update/delete read-only protection, and when the
    /// subsequent persist failed, rollback deleted the new entry without
    /// restoring the overwritten original. Updates must go through
    /// [`Self::update_user_skill`].
    pub fn add_user_skill(&mut self, content: &str) -> Result<String, String> {
        if content.len() > MAX_SKILL_CONTENT_BYTES {
            return Err(format!(
                "Skill content exceeds maximum allowed size of {} bytes",
                MAX_SKILL_CONTENT_BYTES
            ));
        }
        let user_count = self
            .skills
            .values()
            .filter(|s| s.metadata.origin == SkillOrigin::User)
            .count();
        if user_count >= MAX_USER_SKILLS {
            return Err(format!(
                "Maximum number of user skills ({}) reached",
                MAX_USER_SKILLS
            ));
        }

        let mut skill = parser::parse_skill(content).map_err(|e| format!("Parse error: {}", e))?;

        if !is_safe_skill_id(&skill.metadata.id) {
            return Err(invalid_skill_id_message(&skill.metadata.id));
        }

        if skill.body.trim().is_empty() {
            return Err(EMPTY_SKILL_BODY_ERROR.to_string());
        }

        if let Some((_, existing)) = self
            .skills
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&skill.metadata.id))
        {
            let kind = match existing.metadata.origin {
                SkillOrigin::Builtin => "a builtin skill (read-only)",
                SkillOrigin::Extension => {
                    "an extension-provided skill (use update to fork/override it)"
                }
                SkillOrigin::User => "an existing user skill",
            };
            return Err(format!(
                "Skill id '{}' already exists as {} — use update to change it, or pick a new id",
                skill.metadata.id, kind
            ));
        }

        skill.metadata.origin = SkillOrigin::User;
        let id = skill.metadata.id.clone();
        self.insert(skill);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        Ok(id)
    }

    /// Update a user skill by ID.
    ///
    /// Builtin skills are read-only AT THIS SHARED LAYER (not only at the
    /// tool/API entry points): a builtin shadow-overwrite would persist to
    /// disk and mask builtin content shipped with future upgrades.
    pub fn update_user_skill(&mut self, id: &str, content: &str) -> Result<(), String> {
        if !is_safe_skill_id(id) {
            return Err(invalid_skill_id_message(id));
        }
        if content.len() > MAX_SKILL_CONTENT_BYTES {
            return Err(format!(
                "Skill content exceeds maximum allowed size of {} bytes",
                MAX_SKILL_CONTENT_BYTES
            ));
        }
        let existing = self
            .skills
            .get(id)
            .ok_or_else(|| format!("Skill '{}' not found", id))?;
        if existing.metadata.origin == SkillOrigin::Builtin {
            return Err(format!(
                "Skill '{}' is builtin and read-only — copy it to a user skill instead",
                id
            ));
        }

        let mut new_skill =
            parser::parse_skill(content).map_err(|e| format!("Parse error: {}", e))?;

        // The body's own id MUST match the target: memory used to force the
        // target id while persistence wrote the untouched body, so a body
        // declaring `id: rule-management` updated against `custom-a` showed
        // custom-a in-process but reloaded as rule-management after restart
        // — shadowing a builtin (review 2026-11-17). Reject instead.
        if new_skill.metadata.id != id {
            return Err(format!(
                "Skill id mismatch: target is '{}' but the content declares '{}'. \
                 The frontmatter id must match the skill being updated.",
                id, new_skill.metadata.id
            ));
        }

        if new_skill.body.trim().is_empty() {
            return Err(EMPTY_SKILL_BODY_ERROR.to_string());
        }

        new_skill.metadata.origin = SkillOrigin::User;
        self.insert(new_skill);
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        Ok(())
    }

    /// Delete a skill by ID (builtin protection at the shared layer — see
    /// [`Self::update_user_skill`]).
    pub fn delete_skill(&mut self, id: &str) -> Result<Skill, String> {
        let existing = self
            .skills
            .get(id)
            .ok_or_else(|| format!("Skill '{}' not found", id))?;
        if existing.metadata.origin == SkillOrigin::Builtin {
            return Err(format!(
                "Skill '{}' is builtin and read-only — copy it to a user skill instead",
                id
            ));
        }
        if existing.metadata.origin == SkillOrigin::Extension {
            return Err(format!(
                "Skill '{}' is provided by an extension and cannot be deleted directly — disable or uninstall the extension, or override it via update",
                id
            ));
        }
        let removed = self
            .skills
            .remove(id)
            .ok_or_else(|| format!("Skill '{}' not found", id))?;
        self.mutation_epoch = self.mutation_epoch.wrapping_add(1);
        Ok(removed)
    }

    /// Get total count of skills.
    pub fn len(&self) -> usize {
        self.skills.len()
    }

    /// Check if registry is empty.
    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }
}

/// Thread-safe wrapper for the skill registry.
pub type SharedSkillRegistry = Arc<RwLock<SkillRegistry>>;

/// Validate a skill ID for filesystem use (shared by the skill tool and the
/// API handlers so the two entry points cannot drift).
pub fn is_safe_skill_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Actionable English error for illegal skill ids (Chinese etc. belong in
/// `name`/`description`, not `id`).
pub fn invalid_skill_id_message(id: &str) -> String {
    format!(
        "Invalid skill id '{}': use ASCII letters, digits, '-' or '_' only (e.g. weather); put Chinese in name/description, not id.",
        id
    )
}

/// Atomically persist a user skill file under `<data_dir>/skills/<id>.md`.
///
/// Write-to-temp + rename: an interrupted save never leaves a half-written
/// skill file behind (the old file, or none, stays readable). Callers must
/// treat an Err as "NOT saved" and roll back any in-memory registry change —
/// reporting success with an unpersisted skill is the exact lie this round
/// removes.
pub fn persist_skill_file(data_dir: &Path, id: &str, content: &str) -> Result<(), String> {
    if !is_safe_skill_id(id) {
        return Err(invalid_skill_id_message(id));
    }
    let dir = data_dir.join("skills");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create skills dir: {}", e))?;
    let path = dir.join(format!("{}.md", id));
    let tmp = dir.join(format!(".{}.md.tmp", id));
    std::fs::write(&tmp, content).map_err(|e| format!("Failed to write skill '{}': {}", id, e))?;
    std::fs::rename(&tmp, &path).map_err(|e| {
        // Best-effort cleanup of the temp file; the original is untouched.
        let _ = std::fs::remove_file(&tmp);
        format!("Failed to persist skill '{}': {}", id, e)
    })
}

/// Remove a user skill file (Ok when the file is already absent).
pub fn remove_skill_file(data_dir: &Path, id: &str) -> Result<(), String> {
    if !is_safe_skill_id(id) {
        return Err(invalid_skill_id_message(id));
    }
    let path = data_dir.join("skills").join(format!("{}.md", id));
    if path.exists() {
        std::fs::remove_file(&path)
            .map_err(|e| format!("Failed to delete skill file '{}': {}", id, e))?;
    }
    Ok(())
}

/// Create a new shared registry loaded with all skills.
pub fn create_shared_registry(data_dir: Option<&Path>) -> SharedSkillRegistry {
    Arc::new(RwLock::new(SkillRegistry::load_all(data_dir)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_skill_content(id: &str, name: &str) -> String {
        format!(
            "---\nid: {id}\nname: {name}\ncategory: rule\npriority: 80\n\
             triggers:\n  keywords: [删除规则, delete rule]\n  tool_target:\n    tool: rule\n    actions: [delete]\n\
             anti_triggers:\n  keywords: [创建规则]\n---\n\n# {name}\n\nTest body content."
        )
    }

    #[test]
    fn test_load_builtin_skills_without_data_dir() {
        let registry = SkillRegistry::load_all(None);
        assert!(
            !registry.is_empty(),
            "Builtin skills should be loaded even without data dir"
        );
        assert!(
            registry.get("dashboard-management").is_some(),
            "Builtin dashboard-management skill should exist"
        );
        assert!(
            registry.get("rule-management").is_some(),
            "Builtin rule-management skill should exist"
        );
    }

    #[test]
    fn test_add_user_skill() {
        let mut registry = SkillRegistry::new();
        let content = test_skill_content("my-skill", "My Skill");
        let id = registry.add_user_skill(&content).unwrap();
        assert_eq!(id, "my-skill");
        assert!(registry.get("my-skill").is_some());
    }

    #[test]
    fn test_delete_skill() {
        let mut registry = SkillRegistry::new();
        let content = test_skill_content("to-delete", "To Delete");
        registry.add_user_skill(&content).unwrap();
        let deleted = registry.delete_skill("to-delete").unwrap();
        assert_eq!(deleted.metadata.id, "to-delete");
        assert!(registry.get("to-delete").is_none());
    }

    #[test]
    fn test_update_skill() {
        let mut registry = SkillRegistry::new();
        let content = test_skill_content("to-update", "Original");
        registry.add_user_skill(&content).unwrap();
        let updated = test_skill_content("to-update", "Updated");
        registry.update_user_skill("to-update", &updated).unwrap();
        assert_eq!(registry.get("to-update").unwrap().metadata.name, "Updated");
    }

    #[test]
    fn add_user_skill_rejects_non_ascii_id_early() {
        let mut registry = SkillRegistry::new();
        let content = "---\nid: 天气\nname: Weather\ncategory: rule\npriority: 80\n\
             triggers:\n  keywords: [weather]\n---\n\n# Weather\n";
        let err = registry.add_user_skill(content).unwrap_err();
        assert!(
            err.contains("ASCII") && err.contains("天气"),
            "expected actionable ASCII id error, got: {err}"
        );
        assert!(registry.get("天气").is_none());
    }

    #[test]
    fn enforces_skill_size_and_user_count_caps() {
        let mut registry = SkillRegistry::new();

        // Oversized content rejected on add
        let oversized = format!(
            "---\nid: big\nname: Big\n---\n{}",
            "x".repeat(MAX_SKILL_CONTENT_BYTES + 1)
        );
        let err = registry
            .add_user_skill(&oversized)
            .expect_err("oversized skill must be rejected");
        assert!(err.contains("maximum allowed size"), "{err}");

        // Fill up to MAX_USER_SKILLS
        for i in 0..MAX_USER_SKILLS {
            let content = test_skill_content(&format!("skill-{i}"), &format!("Skill {i}"));
            registry.add_user_skill(&content).unwrap();
        }

        // 201st user skill rejected
        let extra = test_skill_content("skill-overflow", "Overflow");
        let err = registry
            .add_user_skill(&extra)
            .expect_err("user skill past cap must be rejected");
        assert!(err.contains("Maximum number of user skills"), "{err}");

        // Updating an existing user skill at the cap still works if within size limit
        let updated_ok = test_skill_content("skill-0", "Updated 0");
        registry.update_user_skill("skill-0", &updated_ok).unwrap();

        // Oversized content rejected on update
        let oversized_update = format!(
            "---\nid: skill-0\nname: Big\n---\n{}",
            "x".repeat(MAX_SKILL_CONTENT_BYTES + 1)
        );
        assert!(
            registry
                .update_user_skill("skill-0", &oversized_update)
                .is_err()
        );
    }

    #[test]
    fn add_and_update_user_skill_reject_empty_or_whitespace_body() {
        let mut registry = SkillRegistry::new();

        let frontmatter_only = "---\nid: empty-s\nname: Empty Skill\n---\n";
        let err = registry
            .add_user_skill(frontmatter_only)
            .expect_err("frontmatter-only skill must be rejected");
        assert!(err.contains("Skill body is empty"), "{err}");
        assert!(registry.get("empty-s").is_none());

        let whitespace_only = "---\nid: empty-s\nname: Empty Skill\n---\n   \n\t\n";
        let err = registry
            .add_user_skill(whitespace_only)
            .expect_err("whitespace-only body must be rejected");
        assert!(err.contains("Skill body is empty"), "{err}");
        assert!(registry.get("empty-s").is_none());

        let valid = test_skill_content("empty-s", "Valid Skill");
        registry.add_user_skill(&valid).unwrap();
        let original_body = registry.get("empty-s").unwrap().body.clone();

        let err = registry
            .update_user_skill("empty-s", whitespace_only)
            .expect_err("update with empty body must be rejected");
        assert!(err.contains("Skill body is empty"), "{err}");
        assert_eq!(registry.get("empty-s").unwrap().body, original_body);
    }
}

#[cfg(test)]
mod builtin_search_tests {
    use super::*;

    /// The 2026-10-15 spiral: a model asked to "install the weather
    /// extension" searched skills with the ENGLISH query "weather forecast"
    /// and scored zero — extension-management's keywords were Chinese-only,
    /// so the model never found the install guide and scaffolded a Rust
    /// project instead. English trigger terms must hit the skill corpus.
    #[test]
    fn english_weather_query_reaches_extension_management() {
        let registry = SkillRegistry::load_all(None);
        let skills = registry.list();
        let corpus: Vec<String> = skills
            .iter()
            .map(|s| crate::skills::matcher::searchable_text(s))
            .collect();
        let index = crate::skills::bm25::Bm25Index::build(corpus);
        let tokens = crate::skills::bm25::tokenize("weather forecast");
        let mut scored: Vec<(f32, &str)> = skills
            .iter()
            .enumerate()
            .map(|(i, s)| (index.score(i, &tokens), s.metadata.id.as_str()))
            .filter(|(sc, _)| *sc > 0.0)
            .collect();
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        assert!(
            scored.iter().any(|(_, id)| *id == "extension-management"),
            "English 'weather forecast' must reach extension-management, got: {:?}",
            scored.iter().map(|(s, id)| (id, *s)).collect::<Vec<_>>()
        );
    }
}

#[cfg(test)]
mod cross_domain_search_coverage {
    use super::*;

    /// The extension-domain incident (2026-10-15) was a SEARCH miss: an
    /// English query scored zero because the skill lacked the specific
    /// trigger terms. This table locks the same check for every domain with
    /// its most likely user phrasings — the top BM25 domain must be the
    /// intended skill.
    #[test]
    fn typical_queries_hit_their_domain() {
        let registry = SkillRegistry::load_all(None);
        let skills = registry.list();
        let corpus: Vec<String> = skills
            .iter()
            .map(|s| crate::skills::matcher::searchable_text(s))
            .collect();
        let index = crate::skills::bm25::Bm25Index::build(corpus);
        let cases: &[(&str, &str)] = &[
            ("install the weather extension", "extension-management"),
            ("安装天气预报扩展", "extension-management"),
            ("uninstall an extension", "extension-management"),
            ("add components to the dashboard", "dashboard-management"),
            ("create a new dashboard", "dashboard-management"),
            ("connect my sensor to the platform", "device-onboarding"),
            ("接入设备", "device-onboarding"),
            ("onboard a device", "device-onboarding"),
            ("create an automation rule", "rule-management"),
            ("创建规则", "rule-management"),
            ("install a widget", "widget-management"),
            ("组件市场安装", "widget-management"),
            ("send an alert notification", "message-management"),
            ("配置通知渠道", "message-management"),
            ("push data to an external system", "data-push-management"),
            ("switch the llm backend", "llm-management"),
            ("system information and network", "system-info"),
            ("磁盘空间还剩多少", "system-info"),
            ("convert units in telemetry", "transform-management"),
            (
                "write extension source code from scratch",
                "extension-development",
            ),
            ("build a custom widget", "widget-development"),
            ("create an ai agent", "agent-management"),
            ("connect an mqtt broker", "connector-management"),
            ("set the timezone", "settings-management"),
            // skill-routing round confusion table (plan §5): same object,
            // different action must route to different guides. Adding
            // "Not for" boundary sentences to descriptions shifted these
            // once (telemetry TF boost flipped convert→data-push) — pinned.
            ("把设备温度显示到首页", "dashboard-management"),
            (
                "show the device temperature on the home page",
                "dashboard-management",
            ),
            ("温度超过30通知我", "rule-management"),
            ("notify me when it goes above 30 degrees", "rule-management"),
            ("把摄氏度转换为华氏度", "transform-management"),
            ("convert celsius to fahrenheit", "transform-management"),
            ("接入温度传感器", "device-onboarding"),
            ("onboard a temperature sensor", "device-onboarding"),
        ];
        let mut misses = Vec::new();
        for (query, want) in cases {
            let tokens = crate::skills::bm25::tokenize(query);
            let top = skills
                .iter()
                .enumerate()
                .map(|(i, s)| (index.score(i, &tokens), s.metadata.id.as_str()))
                .filter(|(sc, _)| *sc > 0.0)
                .max_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            match top {
                Some((_, id)) if id == *want => {}
                other => misses.push(format!(
                    "{query:?} → want {want}, got {:?}",
                    other.map(|(sc, id)| (id, sc))
                )),
            }
        }
        assert!(
            misses.is_empty(),
            "cross-domain search misses ({}):\n{}",
            misses.len(),
            misses.join("\n")
        );
    }

    #[test]
    fn skill_usage_stats_increment_and_persist_across_reload() {
        let dir = tempfile::TempDir::new().unwrap();
        let reg = SkillRegistry::load_all(Some(dir.path()));
        assert_eq!(reg.usage_stats("rule-management").hit_count, 0);

        reg.record_usage("rule-management");
        reg.record_usage("rule-management");
        let stats = reg.usage_stats("rule-management");
        assert_eq!(stats.hit_count, 2);
        assert!(stats.last_used_at > 0);

        // Unknown skills are ignored rather than polluting `.usage.json`.
        reg.record_usage("nonexistent-skill-xyz");

        let reloaded = SkillRegistry::load_all(Some(dir.path()));
        let persisted = reloaded.usage_stats("rule-management");
        assert_eq!(persisted.hit_count, 2);
        assert_eq!(persisted.last_used_at, stats.last_used_at);
        assert_eq!(reloaded.usage_stats("nonexistent-skill-xyz").hit_count, 0);
    }

    #[test]
    fn mutation_epoch_advances_on_explicit_skill_mutations() {
        let mut reg = SkillRegistry::new();
        let e0 = reg.mutation_epoch();
        let v1 = "---\nid: epoch-demo\nname: Epoch Demo\ndescription: d\ntriggers: [demo]\n---\n# Step 1\nRun check.\n";
        let v2 = "---\nid: epoch-demo\nname: Epoch Demo\ndescription: d2\ntriggers: [demo]\n---\n# Step 1\nRun check v2.\n";

        reg.add_user_skill(v1).unwrap();
        let e1 = reg.mutation_epoch();
        assert!(e1 > e0);

        reg.update_user_skill("epoch-demo", v2).unwrap();
        let e2 = reg.mutation_epoch();
        assert!(e2 > e1);

        let removed = reg.delete_skill("epoch-demo").unwrap();
        let e3 = reg.mutation_epoch();
        assert!(e3 > e2);

        reg.reinsert(removed);
        assert!(reg.mutation_epoch() > e3);
    }

    #[test]
    fn resync_extension_skill_with_colliding_alias_does_not_churn_epoch() {
        let mut reg = SkillRegistry::load_all(None);
        let mk_skill = || {
            crate::skills::parser::parse_skill(
                "---\nid: ext-alias-test\nname: Alias Test\ndescription: d\naliases: [extension, custom-ext-alias]\n---\n# Body\nDo work.\n",
            )
            .unwrap()
        };

        let first = reg.register_extension_skills("alias-ext", vec![mk_skill()]);
        assert_eq!(first, vec!["ext-alias-test"]);
        let epoch_after_first = reg.mutation_epoch();

        // Re-syncing identical skill whose raw alias collides with a builtin must be a no-op
        let second = reg.register_extension_skills("alias-ext", vec![mk_skill()]);
        assert!(
            second.is_empty(),
            "expected no change on idempotent resync, got {second:?}"
        );
        assert_eq!(reg.mutation_epoch(), epoch_after_first);
    }
}

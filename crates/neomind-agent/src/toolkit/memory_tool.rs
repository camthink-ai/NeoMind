//! Memory management tool for persistent and session-scoped storage.

use async_trait::async_trait;
use neomind_storage::{KnowledgeFileRef, MarkdownMemoryStore};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::memory::dedup::DedupProcessor;

use super::ToolOutput;
use super::error::{Result, ToolError};
use super::tool::{MemoryToolHandles, Tool, ToolCategory};

/// Type alias for the per-execution agent_id handle.
type AgentIdHandle = Arc<RwLock<Option<String>>>;
/// Type alias for the per-execution knowledge_files handle.
type KnowledgeFilesHandle = Arc<RwLock<Vec<KnowledgeFileRef>>>;

/// Tool for managing persistent memory across sessions.
///
/// Supports:
/// - Persistent: USER.md (user profile), KNOWLEDGE.md (domain facts), PROCEDURES.md (SOPs/how-tos)
/// - Agent-scoped custom files: `custom:{name}` → `agents/{agent_id}/custom/{name}.md`
/// - Session: `sessions/{id}/notes.md` (multi-step task tracking, 7-day TTL)
///
/// ## Concurrency safety
/// `agent_id` and `knowledge_files` use **per-execution Arc handles** stored in a
/// `parking_lot::RwLock`. Each execution swaps in its own fresh Arc before the tool
/// loop and reads it back after. Concurrent agent executions never interfere because
/// each swaps its own independent Arc — no shared mutable state between executions.
pub struct MemoryTool {
    store: Arc<RwLock<MarkdownMemoryStore>>,
    session_id: Arc<RwLock<Option<String>>>,
    /// Per-execution agent ID handle — swapped atomically via parking_lot::RwLock.
    agent_id: parking_lot::RwLock<AgentIdHandle>,
    /// Per-execution knowledge file index handle — swapped atomically via parking_lot::RwLock.
    knowledge_files: parking_lot::RwLock<KnowledgeFilesHandle>,
}

impl MemoryTool {
    /// Create a new memory tool (no agent context — global scope).
    pub fn new(store: Arc<RwLock<MarkdownMemoryStore>>) -> Self {
        Self {
            store,
            session_id: Arc::new(RwLock::new(None)),
            agent_id: parking_lot::RwLock::new(Arc::new(RwLock::new(None))),
            knowledge_files: parking_lot::RwLock::new(Arc::new(RwLock::new(Vec::new()))),
        }
    }

    /// Chat sessions share durable files, never the mutable session-note handle.
    pub(crate) fn for_chat_session(&self, session_id: &str) -> Self {
        Self::with_session_handle(
            self.store.clone(),
            Arc::new(RwLock::new(Some(session_id.to_string()))),
        )
    }

    /// Create a new memory tool with a shared session ID handle.
    pub fn with_session_handle(
        store: Arc<RwLock<MarkdownMemoryStore>>,
        session_handle: Arc<RwLock<Option<String>>>,
    ) -> Self {
        Self {
            store,
            session_id: session_handle,
            agent_id: parking_lot::RwLock::new(Arc::new(RwLock::new(None))),
            knowledge_files: parking_lot::RwLock::new(Arc::new(RwLock::new(Vec::new()))),
        }
    }

    /// Create a new memory tool with shared handles for all dynamic state.
    /// The agent_id and knowledge_files handles are shared with the executor
    /// so it can inject agent_id per-execution and sync knowledge_files back.
    pub fn with_shared_handles(
        store: Arc<RwLock<MarkdownMemoryStore>>,
        session_handle: Arc<RwLock<Option<String>>>,
        agent_id_handle: AgentIdHandle,
        knowledge_files_handle: KnowledgeFilesHandle,
    ) -> Self {
        Self {
            store,
            session_id: session_handle,
            agent_id: parking_lot::RwLock::new(agent_id_handle),
            knowledge_files: parking_lot::RwLock::new(knowledge_files_handle),
        }
    }

    /// Get a handle to set the agent ID per-execution.
    pub fn agent_id_handle(&self) -> AgentIdHandle {
        self.agent_id.read().clone()
    }

    /// Get a handle to read/modify the knowledge file index.
    /// The executor reads this after tool loop to sync back to AgentMemory.
    pub fn knowledge_files_handle(&self) -> KnowledgeFilesHandle {
        self.knowledge_files.read().clone()
    }

    /// Set the session ID for session-scoped memory operations (chat path).
    /// Called by the Agent at the start of each process cycle to ensure the
    /// correct session ID is active, avoiding the global-handle race where
    /// a concurrent session could overwrite the ID between handler-set and tool-read.
    pub async fn set_session_id(&self, id: String) {
        *self.session_id.write().await = Some(id);
    }

    /// Swap in a fresh per-execution agent_id handle.
    /// Returns the new handle for the executor to use.
    /// This is concurrency-safe: each execution creates its own Arc.
    pub fn swap_agent_id_handle(&self, new_handle: AgentIdHandle) -> AgentIdHandle {
        let mut guard = self.agent_id.write();
        *guard = new_handle;
        guard.clone()
    }

    /// Swap in a fresh per-execution knowledge_files handle.
    /// Returns the new handle for the executor to use.
    pub fn swap_knowledge_files_handle(
        &self,
        new_handle: KnowledgeFilesHandle,
    ) -> KnowledgeFilesHandle {
        let mut guard = self.knowledge_files.write();
        *guard = new_handle;
        guard.clone()
    }

    /// Get preview text (first 50 chars).
    fn get_preview(content: &str) -> String {
        // Long enough to judge relevance without a read; the full text is one
        // `read` away. A 50-char preview once left a cleanup task no way to
        // see what it was cleaning, so it escaped to file_write.
        content.chars().take(200).collect::<String>()
    }

    /// Append content to existing content.
    fn append_content(existing: &str, new_content: &str) -> String {
        if existing.is_empty() {
            new_content.to_string()
        } else if existing.ends_with('\n') {
            format!("{}{}", existing, new_content)
        } else {
            format!("{}\n{}", existing, new_content)
        }
    }

    /// Parse markdown content into a leading preamble and ordered `(header_line, body_lines)` sections.
    ///
    /// `body_lines` excludes the header line itself. Lines before the first `##`/`###`
    /// header accumulate into the preamble.
    fn parse_sections(content: &str) -> (String, Vec<(String, Vec<String>)>) {
        let mut preamble = String::new();
        let mut sections: Vec<(String, Vec<String>)> = Vec::new();
        let mut current: Option<(String, Vec<String>)> = None;
        for line in content.lines() {
            if line.starts_with("## ") || line.starts_with("### ") {
                if let Some((h, b)) = current.take() {
                    sections.push((h, b));
                }
                current = Some((line.to_string(), Vec::new()));
            } else if let Some((_, body)) = current.as_mut() {
                body.push(line.to_string());
            } else {
                preamble.push_str(line);
                preamble.push('\n');
            }
        }
        if let Some((h, b)) = current.take() {
            sections.push((h, b));
        }
        (preamble, sections)
    }

    /// Strip leading `#` and whitespace from a header line for equality comparison.
    fn clean_header(header_line: &str) -> String {
        header_line.trim_start_matches('#').trim().to_string()
    }

    /// Merge `new_content` into `existing`, returning the full resulting file.
    ///
    /// Sections split on `##`/`###` headers. For each section in `new_content`:
    /// - **Header matches an existing section** → only the body lines NOT already
    ///   present are appended in place to that section. If every line is already
    ///   there, the section is unchanged (exact duplicate dropped).
    /// - **Header is new** → appended as a new section, unless it's a near-identical
    ///   duplicate (similarity ≥ 0.9) of any existing block.
    /// - **Header-less leading text** → novel non-blank lines appended to the file.
    ///
    /// This stops the quadratic blowup where an agent re-sends an entire growing
    /// section (e.g. "Pattern Tracking") on every analysis: only the new timestamp
    /// line lands inside its section, instead of the full history being appended again.
    fn merge_custom_content(existing: &str, new_content: &str, dedup: &DedupProcessor) -> String {
        let (existing_preamble, existing_sections) = Self::parse_sections(existing);
        let (new_preamble, new_sections) = Self::parse_sections(new_content);

        // Working copy: (header_line, body_lines)
        let mut sections: Vec<(String, Vec<String>)> = existing_sections.clone();
        let mut appended_loose: Vec<String> = Vec::new();

        // Collect every existing non-blank line for novel-line checks on loose text.
        let existing_all_lines: Vec<String> = {
            let mut v: Vec<String> = existing_preamble
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .collect();
            for (_, b) in &sections {
                v.extend(
                    b.iter()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty()),
                );
            }
            v
        };

        // Header-less leading text in the new content: append each novel line.
        for line in new_preamble.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let already = existing_all_lines.iter().any(|l| *l == t)
                || appended_loose.iter().any(|l| l.trim() == t);
            if !already {
                appended_loose.push(line.to_string());
            }
        }

        for (nheader, nbody) in &new_sections {
            let nhead_clean = Self::clean_header(nheader);
            if nhead_clean.is_empty() {
                continue;
            }
            let idx = sections
                .iter()
                .position(|(h, _)| Self::clean_header(h) == nhead_clean);
            match idx {
                Some(i) => {
                    // Same section: append only novel body lines in place.
                    for line in nbody {
                        let t = line.trim();
                        if t.is_empty() {
                            continue;
                        }
                        let already = sections[i].1.iter().any(|l| l.trim() == t);
                        if !already {
                            sections[i].1.push(line.clone());
                        }
                    }
                }
                None => {
                    // New section — guard against near-duplicate of an existing block.
                    let nb_full = format!("{}\n{}", nheader, nbody.join("\n"));
                    let is_near_dup = sections.iter().any(|(h, b)| {
                        let eb_full = format!("{}\n{}", h, b.join("\n"));
                        dedup.similarity(&nb_full, &eb_full) >= 0.9
                    });
                    if !is_near_dup {
                        sections.push((nheader.clone(), nbody.clone()));
                    }
                }
            }
        }

        // Reassemble.
        let mut out = String::new();
        if !existing_preamble.trim().is_empty() {
            out.push_str(&existing_preamble);
        }
        for (h, b) in &sections {
            out.push_str(h);
            out.push('\n');
            for line in b {
                out.push_str(line);
                out.push('\n');
            }
        }
        for line in &appended_loose {
            out.push_str(line);
            out.push('\n');
        }
        // Normalize trailing newlines to exactly one.
        let trimmed = out.trim_end_matches('\n');
        format!("{}\n", trimmed)
    }

    /// Format a clear, actionable mismatch error preserving the prefix and
    /// giving small models safe guidance (avoiding raw `user` PII in error logs).
    fn text_not_found_error(content: &str, old_text: &str, include_preview: bool) -> ToolError {
        let mut shown_old: String = old_text.chars().take(120).collect();
        if old_text.chars().count() > 120 {
            shown_old.push_str("...");
        }
        let total_chars = content.chars().count();
        if total_chars == 0 {
            return ToolError::InvalidArguments(format!(
                "Text '{}' not found in content. Target is empty (0 chars); use action='append' or action='rewrite'.",
                shown_old
            ));
        }
        if !include_preview {
            return ToolError::InvalidArguments(format!(
                "Text '{}' not found in content. Target has {} chars; call memory(action='read', ...) first to inspect exact text.",
                shown_old, total_chars
            ));
        }
        let mut preview: String = content.chars().take(240).collect();
        if total_chars > 240 {
            preview.push_str("...");
        }
        let preview_oneline = preview.replace('\r', "").replace('\n', " ⏎ ");
        ToolError::InvalidArguments(format!(
            "Text '{}' not found in content. Call memory(action='read', ...) first to copy exact text ({} chars total). Start of content: {}",
            shown_old, total_chars, preview_oneline
        ))
    }

    /// Find and replace text in content (first occurrence only).
    fn replace_in_content_for_target(
        target: &str,
        content: &str,
        old_text: &str,
        new_text: &str,
    ) -> Result<String> {
        if !content.contains(old_text) {
            if !new_text.trim().is_empty() && content.contains(new_text.trim()) {
                let preview: String = old_text.chars().take(80).collect();
                return Err(ToolError::InvalidArguments(format!(
                    "Text '{}' not found in '{}', but the replacement text is already present — the update appears already applied. Call memory(action='read', target='{}') to verify instead of retrying replace.",
                    preview, target, target
                )));
            }
            return Err(Self::text_not_found_error(
                content,
                old_text,
                target != "user",
            ));
        }
        Ok(content.replacen(old_text, new_text, 1))
    }

    /// Find and remove text from content (first occurrence only).
    fn remove_from_content_for_target(
        target: &str,
        content: &str,
        old_text: &str,
    ) -> Result<String> {
        if !content.contains(old_text) {
            return Err(Self::text_not_found_error(
                content,
                old_text,
                target != "user",
            ));
        }
        Ok(content.replacen(old_text, "", 1))
    }

    /// Validate that session_id is set for session-scoped operations.
    async fn require_session_id(&self) -> Result<String> {
        self.session_id.read().await.clone().ok_or_else(|| {
            ToolError::Execution("Session ID required for session-scoped operations.".into())
        })
    }

    /// Parse a target string. Returns Some(name) for custom:{name}, None for built-in targets.
    fn parse_custom_target(target: &str) -> Option<&str> {
        target.strip_prefix("custom:")
    }

    /// Get the current agent_id from the per-execution handle.
    async fn get_agent_id(&self) -> Option<String> {
        let handle: AgentIdHandle = self.current_agent_id_handle();
        let guard = handle.read().await;
        guard.clone()
    }

    /// Read the current agent_id Arc handle (synchronous).
    fn current_agent_id_handle(&self) -> AgentIdHandle {
        self.agent_id.read().clone()
    }

    /// Read the current knowledge_files Arc handle (synchronous).
    fn current_knowledge_files_handle(&self) -> KnowledgeFilesHandle {
        self.knowledge_files.read().clone()
    }

    /// Read a custom file, respecting agent scope.
    fn read_custom(
        &self,
        store: &MarkdownMemoryStore,
        agent_id: Option<&str>,
        name: &str,
    ) -> Result<String> {
        if let Some(aid) = agent_id {
            store
                .read_agent_custom_file(aid, name)
                .map_err(|e| ToolError::Execution(e.to_string()))
        } else {
            store
                .read_custom_file(name)
                .map_err(|e| ToolError::Execution(e.to_string()))
        }
    }

    /// Write a custom file, respecting agent scope.
    async fn write_custom(
        &self,
        store: &MarkdownMemoryStore,
        agent_id: Option<&str>,
        name: &str,
        content: &str,
    ) -> Result<()> {
        if let Some(aid) = agent_id {
            store
                .write_agent_custom_file(aid, name, content)
                .await
                .map_err(|e| ToolError::Execution(e.to_string()))
        } else {
            store
                .write_custom_file(name, content)
                .await
                .map_err(|e| ToolError::Execution(e.to_string()))
        }
    }

    /// Update the knowledge file index when creating a new custom file.
    async fn register_knowledge_file(&self, name: &str, description: &str) {
        let now = chrono::Utc::now().timestamp();
        let handle = self.current_knowledge_files_handle();
        let mut files = handle.write().await;
        if let Some(existing) = files.iter_mut().find(|f| f.name == name) {
            existing.updated_at = now;
        } else {
            files.push(KnowledgeFileRef {
                name: name.to_string(),
                description: truncate_to(description, 100),
                created_at: now,
                updated_at: now,
            });
        }
    }

    /// Atomic read-modify-write bridge for replace/remove on
    /// user/knowledge/procedures: runs `op` over the file's current content
    /// under the store's shared write lock, surfacing the operation's own
    /// error (text not found) unchanged. Returns the new content's char
    /// count. The previous read_file→write_file composition held the lock
    /// only for the write half, so a background marker write landing
    /// between the two halves was silently reverted.
    async fn modify_persisted<F>(store: &MarkdownMemoryStore, target: &str, op: F) -> Result<usize>
    where
        F: Fn(&str) -> std::result::Result<String, ToolError>,
    {
        let mut op_err: Option<ToolError> = None;
        let mut chars = 0usize;
        store
            .modify_file(target, |existing| match op(existing) {
                Ok(new_content) => {
                    chars = new_content.chars().count();
                    new_content
                }
                Err(e) => {
                    op_err = Some(e);
                    existing.to_string()
                }
            })
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        match op_err {
            Some(e) => Err(e),
            None => Ok(chars),
        }
    }

    /// Async twin of [`modify_persisted`] for custom files — the custom-file
    /// path runs its blocking IO on the pool under the store's async
    /// custom-write lock (same fake-async treatment as the main files).
    async fn modify_custom_persisted<F>(
        store: &MarkdownMemoryStore,
        agent_id: Option<&str>,
        name: &str,
        op: F,
    ) -> Result<usize>
    where
        F: Fn(&str) -> std::result::Result<String, ToolError>,
    {
        let mut op_err: Option<ToolError> = None;
        let mut chars = 0usize;
        store
            .modify_custom_file(agent_id, name, |existing| match op(existing) {
                Ok(new_content) => {
                    chars = new_content.chars().count();
                    new_content
                }
                Err(e) => {
                    op_err = Some(e);
                    existing.to_string()
                }
            })
            .await
            .map_err(|e| ToolError::Execution(e.to_string()))?;
        match op_err {
            Some(e) => Err(e),
            None => Ok(chars),
        }
    }
}

fn truncate_to(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let truncated: String = text.chars().take(max_chars.saturating_sub(3)).collect();
        truncated + "..."
    }
}

#[async_trait]
impl Tool for MemoryTool {
    fn name(&self) -> &str {
        "memory"
    }

    fn description(&self) -> &str {
        "Persistent cross-session memory (not preloaded). Targets: user, knowledge, procedures, session, custom:{name}."
    }

    fn parameters(&self) -> Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["add", "rewrite", "replace", "remove", "read", "list", "create"],
                    "description": "Operation."
                },
                "target": {
                    "type": "string",
                    "description": "user, knowledge, procedures, session, or custom:{name}."
                },
                "content": {
                    "type": "string",
                    "description": "Text for add/rewrite/replace/create."
                },
                "old_text": {
                    "type": "string",
                    "description": "Match text for replace/remove."
                }
            },
            "required": ["action"]
        })
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn clone_for_chat_session(&self, session_id: &str) -> Option<super::tool::DynTool> {
        Some(Arc::new(self.for_chat_session(session_id)))
    }

    fn swap_agent_context(
        &self,
        agent_id: String,
        knowledge_files: Vec<neomind_storage::KnowledgeFileRef>,
    ) -> MemoryToolHandles {
        let id_handle = std::sync::Arc::new(tokio::sync::RwLock::new(Some(agent_id)));
        let kf_handle = std::sync::Arc::new(tokio::sync::RwLock::new(knowledge_files));

        self.swap_agent_id_handle(id_handle.clone());
        self.swap_knowledge_files_handle(kf_handle.clone());

        Some((id_handle, kf_handle))
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let action = args["action"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("action is required".into()))?;

        let raw_target = args["target"].as_str().unwrap_or("");
        let target: &str = if action != "create"
            && matches!(
                raw_target.trim().to_ascii_lowercase().as_str(),
                "memory" | "preferences" | "profile" | "default"
            ) {
            "user"
        } else {
            raw_target
        };

        match action {
            "list" => {
                // target is optional for list
            }
            _ => {
                if target.is_empty() {
                    return Err(ToolError::InvalidArguments(
                        "target is required for this action".into(),
                    ));
                }
            }
        }

        // Read agent_id once for this execution
        let agent_id = self.get_agent_id().await;

        match action {
            "create" => {
                let content = args["content"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments("content is required for create".into())
                })?;

                let custom_name = Self::parse_custom_target(target).ok_or_else(|| {
                    ToolError::InvalidArguments(format!(
                        "Create action requires target in format 'custom:{{name}}'. Got: '{}'",
                        target
                    ))
                })?;

                let store = self.store.write().await;
                // Stricter bar for GLOBAL custom files (chat scope, agent_id=None):
                // these leak across all agents and accumulate noise. Log a warn so
                // operators can audit; agent-scoped custom writes are unrestricted.
                if agent_id.is_none() {
                    tracing::warn!(
                        custom = %custom_name,
                        chars = content.chars().count(),
                        "Global custom memory file write — chat scope. Prefer user/knowledge/procedures targets \
                         unless content is genuinely scoped and reusable across all future conversations."
                    );
                }
                self.write_custom(&store, agent_id.as_deref(), custom_name, content)
                    .await?;

                // Extract description from first line of content
                let description = content
                    .lines()
                    .next()
                    .unwrap_or("Knowledge file")
                    .trim_start_matches("# ")
                    .to_string();

                drop(store);
                self.register_knowledge_file(custom_name, &description)
                    .await;

                Ok(ToolOutput::success(serde_json::json!({
                    "message": format!("Created custom file '{}' ({} chars)", custom_name, content.chars().count())
                })))
            }
            "add" => {
                let content = args["content"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments("content is required for add".into())
                })?;

                let store = self.store.write().await;
                let dedup = DedupProcessor::with_defaults();

                let result = if let Some(custom_name) = Self::parse_custom_target(target) {
                    // Atomic read-merge-write under the store's shared custom-write
                    // lock, so a concurrent writer (another toolchain instance, the
                    // background summarizer) cannot be silently reverted. The merge
                    // deduplicates at the section level — without it custom files
                    // grow quadratically (an agent re-sends its full pattern
                    // history every analysis).
                    let mut skipped = false;
                    let mut merged_chars = 0usize;
                    store
                        .modify_custom_file(agent_id.as_deref(), custom_name, |existing| {
                            let merged = Self::merge_custom_content(existing, content, &dedup);
                            if merged.trim() == existing.trim() {
                                skipped = true;
                                existing.to_string()
                            } else {
                                merged_chars = merged.chars().count();
                                merged
                            }
                        })
                        .await?;
                    if skipped {
                        return Ok(ToolOutput::success(serde_json::json!({
                            "message": format!(
                                "Skipped: content duplicates existing sections in custom:{}",
                                custom_name
                            )
                        })));
                    }
                    format!("Added to custom:{} ({} chars)", custom_name, merged_chars)
                } else {
                    match target {
                        "user" | "knowledge" | "procedures" => {
                            // Atomic read-dedup-append-write under the shared write
                            // lock — the previous read_file→write_file pair could
                            // revert a concurrent background marker write landing
                            // between its two halves.
                            let mut skip_sim: Option<f32> = None;
                            let mut appended_chars = 0usize;
                            store
                                .modify_file(target, |existing| {
                                    let existing_lines: Vec<String> = existing
                                        .lines()
                                        .filter(|l| l.trim().starts_with("- ["))
                                        .filter_map(|l| {
                                            let trimmed = l.trim();
                                            let after_date = trimmed.strip_prefix("- [")?;
                                            let close_bracket = after_date.find(']')?;
                                            let content_part = &after_date[close_bracket + 1..];
                                            let cleaned = if let Some(idx) =
                                                content_part.rfind(" [importance:")
                                            {
                                                &content_part[..idx]
                                            } else {
                                                content_part
                                            };
                                            Some(cleaned.trim().to_string())
                                        })
                                        .collect();
                                    if let Some((_, sim)) =
                                        dedup.find_similar(content, &existing_lines)
                                    {
                                        skip_sim = Some(sim);
                                        return existing.to_string();
                                    }
                                    let new_content = Self::append_content(existing, content);
                                    appended_chars = new_content.chars().count();
                                    new_content
                                })
                                .await?;
                            if let Some(sim) = skip_sim {
                                return Ok(ToolOutput::success(serde_json::json!({
                                    "message": format!("Skipped: similar content already exists (similarity: {:.0}%)", sim * 100.0)
                                })));
                            }
                            format!("Added to {} ({} chars)", target, appended_chars)
                        }
                        "session" => {
                            let session_id = self.require_session_id().await?;
                            let existing = store.read_session_file(&session_id, "notes").await?;
                            let new_content = Self::append_content(&existing, content);
                            store
                                .write_session_file(&session_id, "notes", &new_content)
                                .await?;
                            format!(
                                "Added to session notes ({} chars)",
                                new_content.chars().count()
                            )
                        }
                        _ => {
                            return Err(ToolError::InvalidArguments(format!(
                                "Invalid target '{}'. Must be one of: user, knowledge, procedures, session, custom:{{name}}",
                                target
                            )));
                        }
                    }
                };

                Ok(ToolOutput::success(serde_json::json!({
                    "message": result
                })))
            }
            "rewrite" => {
                let content = args["content"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments("content is required for rewrite".into())
                })?;

                let store = self.store.write().await;

                // Whole-file replacement — the cleanup/consolidation path.
                // Without it, a "clean up my memory" request had no tool-
                // level expression and escaped to file_write, bypassing the
                // per-file budgets and the store's write path entirely.
                let result = if let Some(custom_name) = Self::parse_custom_target(target) {
                    let new_chars = Self::modify_custom_persisted(
                        &store,
                        agent_id.as_deref(),
                        custom_name,
                        |_| Ok(content.to_string()),
                    )
                    .await?;
                    format!("Rewrote custom:{} ({} chars)", custom_name, new_chars)
                } else {
                    match target {
                        // modify_file enforces the configured char limit on
                        // the result and reports the exact limit on overflow.
                        "user" | "knowledge" | "procedures" => {
                            let new_chars =
                                Self::modify_persisted(&store, target, |_| Ok(content.to_string()))
                                    .await?;
                            format!("Rewrote {} ({} chars)", target, new_chars)
                        }
                        "session" => {
                            let session_id = self.require_session_id().await?;
                            store
                                .write_session_file(&session_id, "notes", content)
                                .await?;
                            format!("Rewrote session notes ({} chars)", content.chars().count())
                        }
                        _ => {
                            return Err(ToolError::InvalidArguments(format!(
                                "Invalid target '{}'. Must be one of: user, knowledge, procedures, session, custom:{{name}}",
                                target
                            )));
                        }
                    }
                };

                Ok(ToolOutput::success(serde_json::json!({
                    "message": result
                })))
            }
            "replace" => {
                let content = args["content"]
                    .as_str()
                    .or_else(|| args["new_text"].as_str())
                    .or_else(|| args["new_content"].as_str())
                    .ok_or_else(|| {
                        ToolError::InvalidArguments("content is required for replace".into())
                    })?;
                let old_text = args["old_text"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments(
                        "old_text is required for replace. Call memory(action='read', ...) first to inspect exact text to match, or use action='rewrite' to replace the entire target."
                            .into(),
                    )
                })?;

                let store = self.store.write().await;

                let result = if let Some(custom_name) = Self::parse_custom_target(target) {
                    let new_chars = Self::modify_custom_persisted(
                        &store,
                        agent_id.as_deref(),
                        custom_name,
                        |existing| {
                            Self::replace_in_content_for_target(target, existing, old_text, content)
                        },
                    )
                    .await?;
                    format!("Replaced in custom:{} ({} chars)", custom_name, new_chars)
                } else {
                    match target {
                        "user" | "knowledge" | "procedures" => {
                            let new_chars = Self::modify_persisted(&store, target, |existing| {
                                Self::replace_in_content_for_target(
                                    target, existing, old_text, content,
                                )
                            })
                            .await?;
                            format!("Replaced in {} ({} chars)", target, new_chars)
                        }
                        "session" => {
                            let session_id = self.require_session_id().await?;
                            let existing = store.read_session_file(&session_id, "notes").await?;
                            let new_content = Self::replace_in_content_for_target(
                                target, &existing, old_text, content,
                            )?;
                            store
                                .write_session_file(&session_id, "notes", &new_content)
                                .await?;
                            format!(
                                "Replaced in session notes ({} chars)",
                                new_content.chars().count()
                            )
                        }
                        _ => {
                            return Err(ToolError::InvalidArguments(format!(
                                "Invalid target '{}'. Must be one of: user, knowledge, procedures, session, custom:{{name}}",
                                target
                            )));
                        }
                    }
                };

                Ok(ToolOutput::success(serde_json::json!({
                    "message": result,
                    "updated": true,
                    "hint": "Replacement saved — do not repeat this replace; call memory(action='read', ...) only if you need to inspect the full text."
                })))
            }
            "remove" => {
                let old_text = args["old_text"].as_str().ok_or_else(|| {
                    ToolError::InvalidArguments(
                        "old_text is required for remove. Call memory(action='read', ...) first to inspect exact text to match, or use action='rewrite' to clear/overwrite."
                            .into(),
                    )
                })?;

                let store = self.store.write().await;

                let result = if let Some(custom_name) = Self::parse_custom_target(target) {
                    let new_chars = Self::modify_custom_persisted(
                        &store,
                        agent_id.as_deref(),
                        custom_name,
                        |existing| Self::remove_from_content_for_target(target, existing, old_text),
                    )
                    .await?;
                    format!("Removed from custom:{} ({} chars)", custom_name, new_chars)
                } else {
                    match target {
                        "user" | "knowledge" | "procedures" => {
                            let new_chars = Self::modify_persisted(&store, target, |existing| {
                                Self::remove_from_content_for_target(target, existing, old_text)
                            })
                            .await?;
                            format!("Removed from {} ({} chars)", target, new_chars)
                        }
                        "session" => {
                            let session_id = self.require_session_id().await?;
                            let existing = store.read_session_file(&session_id, "notes").await?;
                            let new_content =
                                Self::remove_from_content_for_target(target, &existing, old_text)?;
                            store
                                .write_session_file(&session_id, "notes", &new_content)
                                .await?;
                            format!(
                                "Removed from session notes ({} chars)",
                                new_content.chars().count()
                            )
                        }
                        _ => {
                            return Err(ToolError::InvalidArguments(format!(
                                "Invalid target '{}'. Must be one of: user, knowledge, procedures, session, custom:{{name}}",
                                target
                            )));
                        }
                    }
                };

                Ok(ToolOutput::success(serde_json::json!({
                    "message": result
                })))
            }
            "read" => {
                let store = self.store.read().await;

                let result = if let Some(custom_name) = Self::parse_custom_target(target) {
                    let content = self.read_custom(&store, agent_id.as_deref(), custom_name)?;
                    serde_json::json!({
                        "target": target,
                        "content": content,
                        "chars": content.chars().count(),
                        "_note": "Historical memory notes may be outdated. Always verify live environment, system, device, or file state with current tools before reporting current status."
                    })
                } else {
                    match target {
                        "user" | "knowledge" | "procedures" => {
                            let content = store.read_file(target).await?;
                            let custom_files = if let Some(ref aid) = agent_id {
                                store.list_agent_custom_files(aid).unwrap_or_default()
                            } else {
                                store.list_custom_files().unwrap_or_default()
                            };
                            let mut obj = serde_json::json!({
                                "target": target,
                                "content": content,
                                "chars": content.chars().count(),
                                "_note": "Historical memory notes may be outdated. Always verify live environment, system, device, or file state with current tools before reporting current status."
                            });
                            if !custom_files.is_empty() {
                                obj["available_custom_notes"] = serde_json::json!(
                                    custom_files
                                        .iter()
                                        .map(|(n, _)| format!("custom:{n}"))
                                        .collect::<Vec<_>>()
                                );
                            }
                            obj
                        }
                        "session" => {
                            let session_id = self.require_session_id().await?;
                            let content = store.read_session_file(&session_id, "notes").await?;
                            serde_json::json!({
                                "target": "session",
                                "content": content,
                                "chars": content.chars().count()
                            })
                        }
                        _ => {
                            return Err(ToolError::InvalidArguments(format!(
                                "Invalid target '{}'. Must be one of: user, knowledge, procedures, session, custom:{{name}}",
                                target
                            )));
                        }
                    }
                };

                Ok(ToolOutput::success(result))
            }
            "list" => {
                let store = self.store.read().await;

                let user_content = store.read_file("user").await?;
                let knowledge_content = store.read_file("knowledge").await?;
                let procedures_content = store.read_file("procedures").await?;

                let mut result = serde_json::json!({
                    "user": {
                        "chars": user_content.chars().count(),
                        "preview": Self::get_preview(&user_content)
                    },
                    "knowledge": {
                        "chars": knowledge_content.chars().count(),
                        "preview": Self::get_preview(&knowledge_content)
                    },
                    "procedures": {
                        "chars": procedures_content.chars().count(),
                        "preview": Self::get_preview(&procedures_content)
                    }
                });

                if let Some(session_id) = self.session_id.read().await.clone() {
                    let notes_content = store.read_session_file(&session_id, "notes").await?;
                    result["session"] = serde_json::json!({
                        "chars": notes_content.chars().count(),
                        "preview": Self::get_preview(&notes_content)
                    });
                }

                // Read custom files (agent-scoped or global)
                let custom_files = if let Some(ref aid) = agent_id {
                    store
                        .list_agent_custom_files(aid)
                        .map_err(|e| ToolError::Execution(e.to_string()))?
                } else {
                    store
                        .list_custom_files()
                        .map_err(|e| ToolError::Execution(e.to_string()))?
                };

                if !custom_files.is_empty() {
                    let mut customs = serde_json::Map::new();
                    for (name, chars) in &custom_files {
                        let content = self.read_custom(&store, agent_id.as_deref(), name)?;
                        customs.insert(
                            format!("custom:{}", name),
                            serde_json::json!({
                                "chars": chars,
                                "preview": Self::get_preview(&content)
                            }),
                        );
                    }
                    result["custom_files"] = Value::Object(customs);
                }

                Ok(ToolOutput::success(result))
            }
            _ => Err(ToolError::InvalidArguments(format!(
                "Unknown action '{}'. Available actions: add, replace, rewrite, remove, read, list, create",
                action
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::dedup::DedupProcessor;

    #[test]
    fn test_merge_exact_duplicate_section_is_noop() {
        let existing = "# Task\n\n## Role\nYou are an agent.\n\n## 2026-06-11 22:00 Analysis\n- temp 25C\n- ok\n";
        let dedup = DedupProcessor::with_defaults();
        let merged = MemoryTool::merge_custom_content(existing, existing, &dedup);
        assert_eq!(
            merged.trim(),
            existing.trim(),
            "re-merging identical content must be a no-op"
        );
    }

    #[test]
    fn test_merge_pattern_tracking_superset_grows_by_one_line() {
        // The real-world quadratic blowup: agent re-sends the full Pattern Tracking
        // history plus one new timestamp line on every analysis.
        let existing = "## Pattern Tracking\n- 22:00: temp 25C\n- 21:00: temp 24C\n";
        let resent =
            "## Pattern Tracking\n- 22:00: temp 25C\n- 21:00: temp 24C\n- 23:00: temp 26C\n";
        let dedup = DedupProcessor::with_defaults();
        let merged = MemoryTool::merge_custom_content(existing, resent, &dedup);
        // Only the genuinely-new line should land — NOT the full resent block.
        assert!(
            merged.contains("- 23:00: temp 26C"),
            "new line must be present"
        );
        // The two old lines must appear exactly ONCE (not duplicated).
        assert_eq!(
            merged.matches("- 22:00: temp 25C").count(),
            1,
            "old lines must not be duplicated"
        );
        assert_eq!(
            merged.matches("- 21:00: temp 24C").count(),
            1,
            "old lines must not be duplicated"
        );
    }

    #[test]
    fn test_merge_genuinely_new_section_appended() {
        let existing = "## Role\nYou are an agent.\n";
        let new = "## Thresholds\n- CPU alert: >85%\n- Temp alert: >40C\n";
        let dedup = DedupProcessor::with_defaults();
        let merged = MemoryTool::merge_custom_content(existing, new, &dedup);
        assert!(merged.contains("## Thresholds"));
        assert!(merged.contains("- CPU alert: >85%"));
        assert!(merged.contains("## Role"), "existing section preserved");
    }

    #[test]
    fn test_merge_near_duplicate_whole_block_dropped() {
        // Two near-identical timestamped analyses with different headers are kept
        // (distinct events), but a near-identical block under a NEW header is dropped.
        let existing = "## 2026-06-11 22:00 Analysis\nThe temperature sensor reported 25C and everything is within normal range.\n";
        // Same body, different (new) header — near-duplicate of the existing block.
        let dup = "## 2026-06-11 22:00 Analysis 2\nThe temperature sensor reported 25C and everything is within normal range.\n";
        let dedup = DedupProcessor::with_defaults();
        let merged = MemoryTool::merge_custom_content(existing, dup, &dedup);
        assert_eq!(
            merged.trim(),
            existing.trim(),
            "near-duplicate block must be dropped"
        );
    }

    #[tokio::test]
    async fn test_add_then_read_user_roundtrip() {
        // Reproduce eval case tools-memory-read: add to user, then read must
        // observe the just-written content. Previously read returned the empty
        // template even though add reported a successful cumulative length.
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let store = std::sync::Arc::new(tokio::sync::RwLock::new(store));
        let tool = MemoryTool::new(store.clone());

        // 1. Baseline read: returns init() template (34 chars)
        let r = tool
            .execute(serde_json::json!({"action":"read","target":"user"}))
            .await
            .unwrap();
        let body0 = &r.data;
        let chars0 = body0["chars"].as_u64().unwrap();
        assert!(
            chars0 < 60,
            "baseline USER.md should be the template, got {} chars: {:?}",
            chars0,
            body0["content"]
        );

        // 2. Add new content
        let a = tool
            .execute(serde_json::json!({
                "action": "add",
                "target": "user",
                "content": "## 传感器告警阈值偏好\n\n- 仓库 B 区 3 号货架：摄氏 35 度告警（非默认 40°C）",
            }))
            .await
            .unwrap();
        let msg = a.data["message"].as_str().unwrap_or("");
        assert!(
            msg.starts_with("Added to user"),
            "add must succeed: {}",
            msg
        );

        // 3. Read MUST observe the new content
        let r2 = tool
            .execute(serde_json::json!({"action":"read","target":"user"}))
            .await
            .unwrap();
        let body2 = &r2.data;
        let content2 = body2["content"].as_str().unwrap_or("");
        let chars2 = body2["chars"].as_u64().unwrap_or(0);
        assert!(
            content2.contains("35") && content2.contains("仓库"),
            "read after add must contain the new content; got {} chars: {:?}",
            chars2,
            content2
        );
    }
    #[tokio::test]
    async fn test_rewrite_replaces_whole_file_and_enforces_budget() {
        let temp = tempfile::TempDir::new().unwrap();
        // Small explicit knowledge budget so the overflow case does not
        // depend on the default limits.
        let config = neomind_storage::MemoryConfig {
            knowledge_char_limit: 300,
            ..Default::default()
        };
        let store = neomind_storage::MarkdownMemoryStore::with_config(temp.path(), config.clone());
        store.init().unwrap();
        let store = std::sync::Arc::new(tokio::sync::RwLock::new(store));
        let tool = MemoryTool::new(store.clone());

        // Seed noise, then clean up via rewrite.
        tool.execute(serde_json::json!({
            "action": "add", "target": "knowledge",
            "content": "- stale widget fault entry that should disappear"
        }))
        .await
        .unwrap();

        let r = tool
            .execute(serde_json::json!({
                "action": "rewrite", "target": "knowledge",
                "content": "# Knowledge\n- lab sensor uses MQTT"
            }))
            .await
            .unwrap();
        assert!(
            r.data["message"]
                .as_str()
                .unwrap()
                .starts_with("Rewrote knowledge"),
            "rewrite must succeed: {:?}",
            r.data
        );

        let read = tool
            .execute(serde_json::json!({"action":"read","target":"knowledge"}))
            .await
            .unwrap();
        let content = read.data["content"].as_str().unwrap();
        assert!(content.contains("lab sensor uses MQTT"));
        assert!(
            !content.contains("stale widget fault"),
            "rewrite must fully replace prior content"
        );

        // Over-budget rewrite is rejected with the exact limit named — no
        // silent truncation of a carefully written replacement.
        let over = "x".repeat(config.knowledge_char_limit + 10);
        let over_err = tool
            .execute(serde_json::json!({
                "action": "rewrite", "target": "knowledge", "content": over
            }))
            .await;
        assert!(over_err.is_err(), "over-limit rewrite must be rejected");
    }

    #[tokio::test]
    async fn test_rewrite_rejects_missing_content_and_bad_target() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let tool = MemoryTool::new(std::sync::Arc::new(tokio::sync::RwLock::new(store)));

        assert!(
            tool.execute(serde_json::json!({"action":"rewrite","target":"user"}))
                .await
                .is_err()
        );
        assert!(
            tool.execute(serde_json::json!({
                "action":"rewrite","target":"nonexistent","content":"x"
            }))
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn test_list_preview_is_long_enough_to_judge_relevance() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let store = std::sync::Arc::new(tokio::sync::RwLock::new(store));
        let tool = MemoryTool::new(store);

        let body = "- ".to_string() + &"fact ".repeat(60); // ~300 chars
        tool.execute(serde_json::json!({
            "action": "rewrite", "target": "user", "content": body
        }))
        .await
        .unwrap();

        let list = tool
            .execute(serde_json::json!({"action":"list"}))
            .await
            .unwrap();
        let preview = list.data["user"]["preview"].as_str().unwrap();
        assert!(
            preview.chars().count() >= 150,
            "preview must be a substantial sample, got {} chars",
            preview.chars().count()
        );
    }

    #[tokio::test]
    async fn test_replace_and_remove_errors_carry_read_and_preview_hints() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let tool = MemoryTool::new(std::sync::Arc::new(tokio::sync::RwLock::new(store)));

        tool.execute(serde_json::json!({
            "action": "rewrite",
            "target": "knowledge",
            "content": "- preferred language: zh-CN\n"
        }))
        .await
        .unwrap();
        tool.execute(serde_json::json!({
            "action": "rewrite",
            "target": "user",
            "content": "- secret_note: sensitive\n"
        }))
        .await
        .unwrap();

        let missing_old = tool
            .execute(serde_json::json!({
                "action": "replace",
                "target": "knowledge",
                "content": "- preferred language: en-US\n"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(missing_old.contains("old_text is required for replace"));
        assert!(missing_old.contains("action='read'"), "{missing_old}");

        let not_found = tool
            .execute(serde_json::json!({
                "action": "remove",
                "target": "knowledge",
                "old_text": "nonexistent line"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(not_found.contains("Text 'nonexistent line' not found in content"));
        assert!(
            not_found.contains("preferred language: zh-CN"),
            "{not_found}"
        );

        let user_err = tool
            .execute(serde_json::json!({
                "action": "remove",
                "target": "user",
                "old_text": "missing"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(user_err.contains("Text 'missing' not found in content"));
        assert!(!user_err.contains("sensitive"), "{user_err}");
    }

    #[tokio::test]
    async fn test_read_user_exposes_available_custom_notes() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let tool = MemoryTool::new(std::sync::Arc::new(tokio::sync::RwLock::new(store)));

        let r0 = tool
            .execute(serde_json::json!({"action": "read", "target": "user"}))
            .await
            .unwrap();
        assert!(r0.data.get("available_custom_notes").is_none());

        tool.execute(serde_json::json!({
            "action": "create",
            "target": "custom:handover_2026",
            "content": "# Handover\nCheck ahu-floor3.\n"
        }))
        .await
        .unwrap();

        let r1 = tool
            .execute(serde_json::json!({"action": "read", "target": "user"}))
            .await
            .unwrap();
        assert_eq!(
            r1.data["available_custom_notes"],
            serde_json::json!(["custom:handover_2026"])
        );
    }

    #[tokio::test]
    async fn target_alias_and_replace_already_applied_guard() {
        let temp = tempfile::TempDir::new().unwrap();
        let store = neomind_storage::MarkdownMemoryStore::new(temp.path());
        store.init().unwrap();
        let tool = MemoryTool::new(std::sync::Arc::new(tokio::sync::RwLock::new(store)));

        tool.execute(serde_json::json!({
            "action": "add",
            "target": "memory",
            "content": "priority_device: coldroom-01"
        }))
        .await
        .expect("target='memory' must map to user");

        let read_back = tool
            .execute(serde_json::json!({"action": "read", "target": "memory"}))
            .await
            .unwrap();
        assert!(
            read_back.data["content"]
                .as_str()
                .unwrap()
                .contains("priority_device: coldroom-01")
        );

        let rep = tool
            .execute(serde_json::json!({
                "action": "replace",
                "target": "user",
                "old_text": "priority_device: coldroom-01",
                "new_text": "priority_device: coldroom-02"
            }))
            .await
            .expect("replace should accept new_text alias");
        assert_eq!(rep.data["updated"], serde_json::json!(true));

        let retry = tool
            .execute(serde_json::json!({
                "action": "replace",
                "target": "user",
                "old_text": "priority_device: coldroom-01",
                "new_text": "priority_device: coldroom-02"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            retry.contains("already present — the update appears already applied"),
            "{retry}"
        );
    }
}

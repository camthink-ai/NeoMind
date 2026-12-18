//! Memory system configuration
//!
//! Simplified configuration using character limits for memory files.

use serde::{Deserialize, Serialize};

/// Simplified memory system configuration.
#[derive(utoipa::ToSchema, Debug, Clone, Serialize, Deserialize)]
pub struct MemoryConfig {
    /// Whether the memory system is enabled
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Opt-in LLM extraction after chat turns. Explicit memory-tool writes
    /// remain available when false; existing configs default to false.
    #[serde(default)]
    pub auto_extract: bool,
    /// Storage path for memory files
    #[serde(default = "default_storage_path")]
    pub storage_path: String,
    /// Max chars for USER.md
    #[serde(default = "default_user_limit")]
    pub user_char_limit: usize,
    /// Max chars for KNOWLEDGE.md
    #[serde(default = "default_knowledge_limit")]
    pub knowledge_char_limit: usize,
    /// Max chars for PROCEDURES.md (SOPs / playbooks / how-tos)
    #[serde(default = "default_procedures_limit")]
    pub procedures_char_limit: usize,
    /// Max chars per agent/custom memory file
    #[serde(default = "default_agent_limit")]
    pub agent_char_limit: usize,
    /// TTL in days for session temp files
    #[serde(default = "default_ttl")]
    pub temp_file_ttl_days: u64,
    /// Interval in seconds for system context resource inventory refresh
    #[serde(default = "default_context_interval")]
    pub system_context_interval_secs: u64,
    /// Interval in seconds for LLM-based chat/agent summarization
    #[serde(default = "default_summary_interval")]
    pub summary_interval_secs: u64,
    /// LLM backend ID for summarization. None = use active backend.
    #[serde(default)]
    pub summary_backend_id: Option<String>,
}

fn default_enabled() -> bool {
    true
}
fn default_storage_path() -> String {
    neomind_core::paths::data_dir()
        .join("memory")
        .to_string_lossy()
        .to_string()
}
fn default_user_limit() -> usize {
    // 4000 (raised from 2000, 2026-10-20): the three marker blocks
    // (system-context 800 + summaries 500 + tag overhead) alone could eat
    // ~1400 chars of the old budget — live files hit "markers alone exceed
    // the budget" with facts squeezed to zero.
    4000
}
fn default_knowledge_limit() -> usize {
    // 6000 (raised with user limit, same marker-pressure rationale).
    6000
}
fn default_procedures_limit() -> usize {
    3000
}
fn default_agent_limit() -> usize {
    20000
}
fn default_ttl() -> u64 {
    7
}
fn default_context_interval() -> u64 {
    600
}
fn default_summary_interval() -> u64 {
    7200
}

impl Default for MemoryConfig {
    fn default() -> Self {
        Self {
            enabled: default_enabled(),
            auto_extract: false,
            storage_path: default_storage_path(),
            user_char_limit: default_user_limit(),
            knowledge_char_limit: default_knowledge_limit(),
            procedures_char_limit: default_procedures_limit(),
            agent_char_limit: default_agent_limit(),
            temp_file_ttl_days: default_ttl(),
            system_context_interval_secs: default_context_interval(),
            summary_interval_secs: default_summary_interval(),
            summary_backend_id: None,
        }
    }
}

/// Maximum allowed character limit for persistent memory files (USER/KNOWLEDGE/PROCEDURES).
pub const MAX_PERSISTENT_CHAR_LIMIT: usize = 100_000;
/// Maximum allowed character limit for agent/custom memory files.
pub const MAX_AGENT_CHAR_LIMIT: usize = 200_000;
/// Minimum session temp file TTL in days.
pub const MIN_TEMP_FILE_TTL_DAYS: u64 = 1;
/// Maximum session temp file TTL in days.
pub const MAX_TEMP_FILE_TTL_DAYS: u64 = 3650;
/// Minimum refresh interval for system context inventory in seconds.
pub const MIN_SYSTEM_CONTEXT_INTERVAL_SECS: u64 = 60;
/// Minimum interval for LLM summarization in seconds.
pub const MIN_SUMMARY_INTERVAL_SECS: u64 = 600;

impl MemoryConfig {
    /// Clamp numeric bounds to safe limits to prevent memory exhaustion,
    /// `chrono::Duration::days` overflow panics, or tight background-task loops.
    pub fn clamp_bounds(&mut self) {
        self.user_char_limit = self.user_char_limit.min(MAX_PERSISTENT_CHAR_LIMIT);
        self.knowledge_char_limit = self.knowledge_char_limit.min(MAX_PERSISTENT_CHAR_LIMIT);
        self.procedures_char_limit = self.procedures_char_limit.min(MAX_PERSISTENT_CHAR_LIMIT);
        self.agent_char_limit = self.agent_char_limit.min(MAX_AGENT_CHAR_LIMIT);
        self.temp_file_ttl_days = self
            .temp_file_ttl_days
            .clamp(MIN_TEMP_FILE_TTL_DAYS, MAX_TEMP_FILE_TTL_DAYS);
        self.system_context_interval_secs = self
            .system_context_interval_secs
            .max(MIN_SYSTEM_CONTEXT_INTERVAL_SECS);
        self.summary_interval_secs = self.summary_interval_secs.max(MIN_SUMMARY_INTERVAL_SECS);
    }

    /// Normalize legacy pre-1.5.2 builtin instance IDs in-place.
    pub fn normalize_legacy_ids(&mut self) -> bool {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };
        if self.summary_backend_id.as_deref() == Some(LEGACY_BUILTIN_INSTANCE_ID) {
            self.summary_backend_id = Some(BUILTIN_INSTANCE_ID.to_string());
            true
        } else {
            false
        }
    }

    /// Configuration file path
    pub fn config_file() -> std::path::PathBuf {
        neomind_core::paths::store_path("memory_config.json")
    }

    /// Load configuration from an explicit path, migrating any legacy IDs on read.
    pub(crate) fn load_from_path(path: &std::path::Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        let mut cfg: Self = std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        cfg.clamp_bounds();
        if cfg.normalize_legacy_ids() {
            let _ = cfg.save_to_path(path);
        }
        cfg
    }

    /// Save configuration to an explicit path.
    pub(crate) fn save_to_path(&self, path: &std::path::Path) -> std::io::Result<()> {
        let content = serde_json::to_string_pretty(self)?;
        crate::atomic_write::write(path, content)
    }

    /// Load configuration from file
    pub fn load() -> Self {
        Self::load_from_path(&Self::config_file())
    }

    /// Save configuration to file
    pub fn save(&self) -> std::io::Result<()> {
        self.save_to_path(&Self::config_file())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_extraction_is_opt_in_for_new_and_existing_configs() {
        assert!(!MemoryConfig::default().auto_extract);
        let old: MemoryConfig = serde_json::from_str(r#"{"enabled":true}"#).unwrap();
        assert!(old.enabled);
        assert!(!old.auto_extract);
        let explicit: MemoryConfig = serde_json::from_str(r#"{"auto_extract":true}"#).unwrap();
        assert!(explicit.auto_extract);
    }

    #[test]
    fn test_default_config() {
        let config = MemoryConfig::default();
        assert!(config.enabled);
        assert_eq!(config.user_char_limit, 4000);
        assert_eq!(config.knowledge_char_limit, 6000);
        assert_eq!(config.procedures_char_limit, 3000);
        assert_eq!(config.agent_char_limit, 20000);
        assert_eq!(config.temp_file_ttl_days, 7);
        assert_eq!(config.system_context_interval_secs, 600);
        assert_eq!(config.summary_interval_secs, 7200);
        assert!(config.summary_backend_id.is_none());
    }

    #[test]
    fn test_config_serde_roundtrip() {
        let config = MemoryConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        let parsed: MemoryConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(config.user_char_limit, parsed.user_char_limit);
    }

    #[test]
    fn test_old_config_fields_ignored() {
        // Old config JSON with removed fields (max_agents, schedule_interval_secs) should still parse
        let old_json = r#"{
            "enabled": true,
            "storage_path": "data/memory",
            "user_char_limit": 2000,
            "knowledge_char_limit": 3000,
            "max_agents": 5,
            "schedule_interval_secs": 3600,
            "extraction": {"similarity_threshold": 0.85}
        }"#;
        let config: MemoryConfig = serde_json::from_str(old_json).unwrap();
        assert!(config.enabled);
        assert_eq!(config.system_context_interval_secs, 600); // uses default
    }

    #[test]
    fn load_from_path_migrates_legacy_builtin_summary_backend_id() {
        use neomind_core::builtin_llm::manifest::{
            BUILTIN_INSTANCE_ID, LEGACY_BUILTIN_INSTANCE_ID,
        };

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory_config.json");
        let legacy = MemoryConfig {
            summary_backend_id: Some(LEGACY_BUILTIN_INSTANCE_ID.to_string()),
            ..Default::default()
        };
        legacy.save_to_path(&path).unwrap();

        let loaded = MemoryConfig::load_from_path(&path);
        assert_eq!(
            loaded.summary_backend_id.as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );

        let disk: MemoryConfig =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            disk.summary_backend_id.as_deref(),
            Some(BUILTIN_INSTANCE_ID)
        );
    }
}

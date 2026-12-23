//! Extension Registry Storage
//!
//! This module provides persistent storage for dynamically loaded extensions,
//! ensuring that registered extensions survive server restarts.

use parking_lot::Mutex;
use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use redb::{Database, ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};

use crate::Error;

// Extensions table: key = extension_id, value = ExtensionRecord (serialized)
const EXTENSIONS_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("extensions");

/// Singleton for extension storage
static EXTENSION_STORE_SINGLETON: Mutex<Option<Arc<ExtensionStore>>> = Mutex::new(None);

/// Extension record for storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionRecord {
    /// Extension ID
    pub id: String,

    /// Display name
    pub name: String,

    /// File path to the extension binary
    pub file_path: String,

    /// Extension type
    #[serde(rename = "extension_type")]
    pub extension_type: String,

    /// Version
    pub version: String,

    /// Description
    pub description: Option<String>,

    /// Author
    pub author: Option<String>,

    /// Whether to auto-start the extension on server startup
    pub auto_start: bool,

    /// Run / load switch. When false, `load_auto_start()` skips this
    /// extension after restart. Independent of AI access (`ai_enabled`).
    pub enabled: bool,

    /// Whether Chat / Agent may call this extension's tools.
    /// Missing in historical DB rows → defaults to `true` (AI allowed;
    /// upgrade must not reinterpret old `enabled` as AI-off unload).
    #[serde(default = "default_true")]
    pub ai_enabled: bool,

    /// Whether the extension has been uninstalled by the user
    /// This prevents auto-discovery from re-registering it
    #[serde(default)]
    pub uninstalled: bool,

    /// Per-command AI disable list (master AI off is `ai_enabled: false`).
    /// Entries are command names WITHOUT the extension-id prefix —
    /// e.g. `["get_alerts"]` for tool `weather-forecast:get_alerts`.
    /// Agent tool-loop filters these out at lookup time.
    #[serde(default)]
    pub disabled_commands: Vec<String>,

    /// Extension configuration (key-value pairs)
    /// This config is passed to the extension when loaded
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Value>,

    /// Last error message if the extension failed to load or execute
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,

    /// Last error timestamp
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_at: Option<i64>,

    /// Extension health status: "ok", "warning", "error", "unknown"
    #[serde(default = "default_health_status")]
    pub health_status: String,

    /// Installed package SHA-256 checksum (separate from user `config`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,

    /// Extracted frontend directory path (separate from user `config`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontend_path: Option<String>,

    /// Last updated timestamp
    pub updated_at: i64,

    /// Registered at timestamp
    pub registered_at: i64,
}

fn default_health_status() -> String {
    "unknown".to_string()
}

fn default_true() -> bool {
    true
}

impl ExtensionRecord {
    /// Create a new extension record
    pub fn new(
        id: String,
        name: String,
        file_path: String,
        extension_type: String,
        version: String,
    ) -> Self {
        let now = Utc::now().timestamp();
        Self {
            id,
            name,
            file_path,
            extension_type,
            version,
            description: None,
            author: None,
            auto_start: false,
            enabled: true,
            ai_enabled: true,
            uninstalled: false,
            disabled_commands: Vec::new(),
            config: None,
            last_error: None,
            last_error_at: None,
            health_status: "unknown".to_string(),
            checksum: None,
            frontend_path: None,
            updated_at: now,
            registered_at: now,
        }
    }

    /// Builder pattern: set description
    pub fn with_description(mut self, description: Option<String>) -> Self {
        self.description = description;
        self
    }

    /// Builder pattern: set author
    pub fn with_author(mut self, author: Option<String>) -> Self {
        self.author = author;
        self
    }

    /// Builder pattern: set auto_start
    pub fn with_auto_start(mut self, auto_start: bool) -> Self {
        self.auto_start = auto_start;
        self
    }

    /// Builder pattern: set config
    pub fn with_config(mut self, config: serde_json::Value) -> Self {
        self.config = Some(config);
        self
    }

    /// Builder pattern: set checksum (stored in dedicated field, not `config`).
    pub fn with_checksum(mut self, checksum: Option<String>) -> Self {
        self.checksum = checksum;
        self
    }

    /// Builder pattern: set frontend path (stored in dedicated field, not `config`).
    pub fn with_frontend_path(mut self, frontend_path: Option<String>) -> Self {
        self.frontend_path = frontend_path;
        self
    }

    /// Get package checksum, falling back to legacy `config["checksum"]` for
    /// pre-1.5.4 records.
    pub fn checksum(&self) -> Option<&str> {
        self.checksum.as_deref().or_else(|| {
            self.config
                .as_ref()
                .and_then(|c| c.get("checksum"))
                .and_then(|v| v.as_str())
        })
    }

    /// Get extracted frontend path, falling back to legacy
    /// `config["frontend_path"]` for pre-1.5.4 records.
    pub fn frontend_path(&self) -> Option<&str> {
        self.frontend_path.as_deref().or_else(|| {
            self.config
                .as_ref()
                .and_then(|c| c.get("frontend_path"))
                .and_then(|v| v.as_str())
        })
    }

    /// Return user configuration with any legacy platform metadata keys
    /// (`checksum`, `frontend_path`) stripped so they never leak into
    /// `configure()` or the config UI.
    pub fn user_config(&self) -> Option<serde_json::Value> {
        let cfg = self.config.as_ref()?;
        if let Some(map) = cfg.as_object() {
            if !map.contains_key("checksum") && !map.contains_key("frontend_path") {
                return Some(cfg.clone());
            }
            let mut clean = map.clone();
            clean.remove("checksum");
            clean.remove("frontend_path");
            if clean.is_empty() {
                None
            } else {
                Some(serde_json::Value::Object(clean))
            }
        } else {
            Some(cfg.clone())
        }
    }

    /// Update the timestamp
    pub fn touch(&mut self) {
        self.updated_at = Utc::now().timestamp();
    }

    /// Validate the record
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("Extension ID cannot be empty".to_string());
        }

        if self.name.is_empty() {
            return Err("Extension name cannot be empty".to_string());
        }

        if self.file_path.is_empty() && self.health_status != "error" && !self.uninstalled {
            return Err("File path cannot be empty".to_string());
        }

        if self.version.is_empty() {
            return Err("Version cannot be empty".to_string());
        }

        Ok(())
    }
}

/// Extension storage
pub struct ExtensionStore {
    db: Arc<Database>,
    /// Path to the database file
    path: String,
}

impl ExtensionStore {
    /// Get or create the extension store singleton.
    ///
    /// For production use, pass a file path like `"data/extensions.redb"`.
    /// For testing, pass `":memory:"` to create an isolated temporary database
    /// (each call gets its own DB — no singleton caching, no file lock conflicts).
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Arc<Self>, Error> {
        let path_ref = path.as_ref();
        let path_str = path_ref.to_string_lossy().to_string();

        // :memory: — create isolated temp DB for tests (skip singleton)
        if path_str == ":memory:" {
            let temp_dir = std::env::temp_dir();
            let temp_path = temp_dir.join(format!("neomind_ext_{}", uuid::Uuid::new_v4()));
            let db = Database::create(&temp_path)?;
            let store = Arc::new(ExtensionStore {
                db: Arc::new(db),
                path: temp_path.to_string_lossy().to_string(),
            });
            store.ensure_tables()?;
            return Ok(store);
        }

        // Check if we already have a store for this path
        {
            let singleton = EXTENSION_STORE_SINGLETON.lock();
            if let Some(store) = singleton.as_ref()
                && store.path == path_str
            {
                return Ok(store.clone());
            }
        }

        let db = if path_ref.exists() {
            Database::open(path_ref)?
        } else {
            Database::create(path_ref)?
        };
        // Rollback guard: refuse databases stamped by a newer build (see schema.rs).
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("schema version: {e}")))?;

        let store = Arc::new(ExtensionStore {
            db: Arc::new(db),
            path: path_str,
        });

        // Ensure tables exist
        store.ensure_tables()?;

        // Update the singleton
        *EXTENSION_STORE_SINGLETON.lock() = Some(store.clone());

        Ok(store)
    }

    /// Ensure all required tables exist
    fn ensure_tables(&self) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let _ = write_txn.open_table(EXTENSIONS_TABLE)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Save an extension record
    pub fn save(&self, record: &ExtensionRecord) -> Result<(), Error> {
        record
            .validate()
            .map_err(|e| Error::InvalidInput(e.to_string()))?;

        let mut record = record.clone();
        record.touch();

        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            let value =
                serde_json::to_vec(&record).map_err(|e| Error::Serialization(e.to_string()))?;
            table.insert(record.id.as_str(), value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load an extension record by ID
    pub fn load(&self, id: &str) -> Result<Option<ExtensionRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTENSIONS_TABLE)?;

        match table.get(id)? {
            Some(data) => {
                let record: ExtensionRecord = serde_json::from_slice(data.value())
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                Ok(Some(record))
            }
            _ => Ok(None),
        }
    }

    /// Test seam: write opaque table bytes that [`Self::load`] cannot
    /// deserialize (forces a storage/read error without mocking the store).
    ///
    /// Gated behind `test-utils` so it never compiles into a release binary.
    #[cfg(feature = "test-utils")]
    #[doc(hidden)]
    pub fn insert_unreadable_bytes_for_test(&self, id: &str, bytes: &[u8]) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            table.insert(id, bytes)?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Load all extension records
    pub fn load_all(&self) -> Result<Vec<ExtensionRecord>, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTENSIONS_TABLE)?;

        let mut records = Vec::new();
        let iter = table.iter()?;
        for result in iter {
            let (_, data) = result?;
            let record: ExtensionRecord = serde_json::from_slice(data.value())
                .map_err(|e| Error::Serialization(e.to_string()))?;
            records.push(record);
        }

        Ok(records)
    }

    /// Load all auto-start extensions eligible to run after restart.
    ///
    /// Uses only run-state gates (`auto_start`, `enabled`, `uninstalled`).
    /// `ai_enabled` is intentionally ignored — AI-off must not unload the
    /// process used by Dashboard / Transform / Rule / human API.
    pub fn load_auto_start(&self) -> Result<Vec<ExtensionRecord>, Error> {
        let all = self.load_all()?;
        Ok(all
            .into_iter()
            .filter(|r| r.auto_start && r.enabled && !r.uninstalled)
            .collect())
    }

    /// Update extension error status
    /// Clear a stale error status after a successful load. The load-failure
    /// paths write health_status="error" via `update_error_status`, but the
    /// success paths never reset it — an extension that failed once (e.g.
    /// a transiently missing runner binary) kept listing "Error" on every
    /// later healthy boot (observed 2026-09-10).
    pub fn clear_error_status(&self, id: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            let bytes = match table.get(id)? {
                Some(guard) => guard.value().to_vec(),
                None => return Ok(()),
            };
            let mut record: ExtensionRecord =
                serde_json::from_slice(&bytes).map_err(|e| Error::Serialization(e.to_string()))?;
            if record.uninstalled {
                return Ok(()); // never mutate or delete an uninstalled tombstone
            }
            if record.last_error.is_none()
                && record.health_status == "ok"
                && !record.file_path.is_empty()
            {
                return Ok(()); // already clean — no insert needed
            }
            if record.file_path.is_empty() {
                // Synthetic error stub has no binary path; remove instead of persisting an invalid "ok" row.
                table.remove(id)?;
            } else {
                record.last_error = None;
                record.last_error_at = None;
                record.health_status = "ok".to_string();
                record.touch();
                let updated =
                    serde_json::to_vec(&record).map_err(|e| Error::Serialization(e.to_string()))?;
                table.insert(id, updated.as_slice())?;
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    pub fn update_error_status(&self, id: &str, error: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            let new_value: Vec<u8> = match table.get(id)? {
                Some(guard) => {
                    let bytes = guard.value().to_vec();
                    drop(guard);
                    let mut record: ExtensionRecord = serde_json::from_slice(&bytes)
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                    record.last_error = Some(error.to_string());
                    record.last_error_at = Some(Utc::now().timestamp());
                    record.health_status = "error".to_string();
                    record.touch();
                    serde_json::to_vec(&record).map_err(|e| Error::Serialization(e.to_string()))?
                }
                None => {
                    // Atomically create a synthetic error stub inside the same write txn so
                    // concurrent install() can never be clobbered by a read-then-write race.
                    let mut record = ExtensionRecord::new(
                        id.to_string(),
                        id.to_string(),
                        String::new(),
                        "unknown".to_string(),
                        "unknown".to_string(),
                    );
                    record.last_error = Some(error.to_string());
                    record.last_error_at = Some(Utc::now().timestamp());
                    record.health_status = "error".to_string();
                    serde_json::to_vec(&record).map_err(|e| Error::Serialization(e.to_string()))?
                }
            };
            table.insert(id, new_value.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Update extension health status
    pub fn update_health_status(&self, id: &str, status: &str) -> Result<(), Error> {
        let write_txn = self.db.begin_write()?;
        {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            enum Action {
                None,
                Remove,
                Upsert(Vec<u8>),
            }
            let action = match table.get(id)? {
                Some(guard) => {
                    let bytes = guard.value().to_vec();
                    drop(guard);
                    let mut record: ExtensionRecord = serde_json::from_slice(&bytes)
                        .map_err(|e| Error::Serialization(e.to_string()))?;
                    if record.uninstalled {
                        Action::None
                    } else if record.file_path.is_empty() && status != "error" {
                        Action::Remove
                    } else {
                        record.health_status = status.to_string();
                        if status == "ok" {
                            record.last_error = None;
                            record.last_error_at = None;
                        }
                        record.touch();
                        Action::Upsert(
                            serde_json::to_vec(&record)
                                .map_err(|e| Error::Serialization(e.to_string()))?,
                        )
                    }
                }
                None => Action::None,
            };
            match action {
                Action::None => {}
                Action::Remove => {
                    table.remove(id)?;
                }
                Action::Upsert(value) => {
                    table.insert(id, value.as_slice())?;
                }
            }
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Mark an extension as uninstalled (prevents auto-discovery from re-registering)
    pub fn mark_uninstalled(&self, id: &str) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let updated = {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;
            let existing = table.get(id)?.map(|guard| guard.value().to_vec());
            if let Some(bytes) = existing {
                let mut record: ExtensionRecord = serde_json::from_slice(&bytes)
                    .map_err(|e| Error::Serialization(e.to_string()))?;
                record.uninstalled = true;
                record.auto_start = false;
                record.touch();
                let encoded =
                    serde_json::to_vec(&record).map_err(|e| Error::Serialization(e.to_string()))?;
                table.insert(id, encoded.as_slice())?;
                true
            } else {
                false
            }
        };
        write_txn.commit()?;
        Ok(updated)
    }

    /// Check if an extension is marked as uninstalled
    pub fn is_uninstalled(&self, id: &str) -> Result<bool, Error> {
        match self.load(id)? {
            Some(record) => Ok(record.uninstalled),
            None => Ok(false),
        }
    }

    /// Delete an extension record
    pub fn delete(&self, id: &str) -> Result<bool, Error> {
        let write_txn = self.db.begin_write()?;
        let existed = {
            let mut table = write_txn.open_table(EXTENSIONS_TABLE)?;

            table.remove(id)?.is_some()
        };
        write_txn.commit()?;
        Ok(existed)
    }

    /// Check if an extension exists
    pub fn contains(&self, id: &str) -> Result<bool, Error> {
        let read_txn = self.db.begin_read()?;
        let table = read_txn.open_table(EXTENSIONS_TABLE)?;
        Ok(table.get(id)?.is_some())
    }

    /// Export all extension records
    pub fn export(&self) -> Result<Vec<ExtensionRecord>, Error> {
        self.load_all()
    }

    /// Import extension records
    pub fn import(&self, records: Vec<ExtensionRecord>) -> Result<(), Error> {
        for record in records {
            self.save(&record)?;
        }
        Ok(())
    }

    /// Get statistics about registered extensions
    pub fn get_stats(&self) -> Result<ExtensionStats, Error> {
        let all = self.load_all()?;

        let total_by_type = all
            .iter()
            .fold(std::collections::HashMap::new(), |mut acc, record| {
                *acc.entry(record.extension_type.clone()).or_insert(0) += 1;
                acc
            });

        let auto_start_count = all.iter().filter(|r| r.auto_start).count();
        let enabled_count = all.iter().filter(|r| r.enabled).count();

        Ok(ExtensionStats {
            total_extensions: all.len(),
            auto_start_count,
            enabled_count,
            total_by_type,
        })
    }
}

/// Statistics about registered extensions
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionStats {
    pub total_extensions: usize,
    pub auto_start_count: usize,
    pub enabled_count: usize,
    pub total_by_type: std::collections::HashMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extension_record_creation() {
        let record = ExtensionRecord::new(
            "test.extension".to_string(),
            "Test Extension".to_string(),
            "/path/to/test.so".to_string(),
            "tool".to_string(),
            "0.1.0".to_string(),
        );

        assert_eq!(record.id, "test.extension");
        assert_eq!(record.name, "Test Extension");
        assert!(record.enabled);
        assert!(record.ai_enabled);
        assert!(record.validate().is_ok());
    }

    #[test]
    fn test_extension_record_validation() {
        let mut record = ExtensionRecord::new(
            "test".to_string(),
            "Test".to_string(),
            "/path/to/test.so".to_string(),
            "tool".to_string(),
            "0.1.0".to_string(),
        );

        // Valid record
        assert!(record.validate().is_ok());

        // Empty ID
        record.id = "".to_string();
        assert!(record.validate().is_err());
    }

    /// Pre-split DB rows omit `ai_enabled`; Serde must default it to true so
    /// upgrades keep AI allowed and do not reinterpret historical `enabled`.
    #[test]
    fn legacy_json_without_ai_enabled_defaults_ai_on() {
        let raw = serde_json::json!({
            "id": "weather",
            "name": "Weather",
            "file_path": "/tmp/weather.so",
            "extension_type": "tool",
            "version": "1.0.0",
            "auto_start": true,
            "enabled": true,
            "updated_at": 1,
            "registered_at": 1
        });
        let record: ExtensionRecord = serde_json::from_value(raw).unwrap();
        assert!(record.enabled);
        assert!(
            record.ai_enabled,
            "missing ai_enabled must default true (AI allowed on upgrade)"
        );
    }

    #[test]
    fn load_auto_start_ignores_ai_enabled_false() {
        // :memory: avoids the path singleton shared across process tests.
        let store = ExtensionStore::open(":memory:").unwrap();

        let mut keep_running = ExtensionRecord::new(
            "keep".into(),
            "Keep".into(),
            "/tmp/keep.so".into(),
            "tool".into(),
            "1.0.0".into(),
        );
        keep_running.auto_start = true;
        keep_running.enabled = true;
        keep_running.ai_enabled = false;
        store.save(&keep_running).unwrap();

        let mut run_off = ExtensionRecord::new(
            "off".into(),
            "Off".into(),
            "/tmp/off.so".into(),
            "tool".into(),
            "1.0.0".into(),
        );
        run_off.auto_start = true;
        run_off.enabled = false;
        run_off.ai_enabled = true;
        store.save(&run_off).unwrap();

        let loaded = store.load_auto_start().unwrap();
        let ids: Vec<_> = loaded.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["keep"],
            "ai_enabled=false must still auto-start; enabled=false must not"
        );
        assert!(!loaded[0].ai_enabled);
    }

    #[test]
    fn checksum_and_frontend_path_are_decoupled_from_user_config() {
        let record = ExtensionRecord::new(
            "ext".into(),
            "Ext".into(),
            "/tmp/ext.dylib".into(),
            "native".into(),
            "1.0.0".into(),
        )
        .with_checksum(Some("abc123".into()))
        .with_frontend_path(Some("/tmp/frontend".into()));

        assert_eq!(record.checksum(), Some("abc123"));
        assert_eq!(record.frontend_path(), Some("/tmp/frontend"));
        assert!(record.config.is_none());
        assert!(record.user_config().is_none());

        // Legacy row with checksum/frontend_path embedded in config still resolves cleanly.
        let legacy = ExtensionRecord::new(
            "legacy".into(),
            "Legacy".into(),
            "/tmp/legacy.dylib".into(),
            "native".into(),
            "1.0.0".into(),
        )
        .with_config(serde_json::json!({
            "checksum": "old-sum",
            "frontend_path": "/old/fe",
            "api_url": "https://example.com"
        }));

        assert_eq!(legacy.checksum(), Some("old-sum"));
        assert_eq!(legacy.frontend_path(), Some("/old/fe"));
        let clean = legacy.user_config().unwrap();
        assert_eq!(
            clean,
            serde_json::json!({ "api_url": "https://example.com" })
        );
    }

    #[test]
    fn update_error_status_on_missing_record_and_atomic_clear() {
        let dir = tempfile::tempdir().unwrap();
        let store = ExtensionStore::open(dir.path().join("extensions.redb")).unwrap();
        store
            .update_error_status("missing-ext", "boom on discover")
            .expect("error stub must pass validate()");
        let loaded = store.load("missing-ext").unwrap().unwrap();
        assert_eq!(loaded.health_status, "error");
        assert_eq!(loaded.last_error.as_deref(), Some("boom on discover"));

        store.clear_error_status("missing-ext").unwrap();
        assert!(
            store.load("missing-ext").unwrap().is_none(),
            "synthetic empty-file_path error stub must be deleted instead of persisting invalid ok row"
        );

        let mut tombstoned = ExtensionRecord::new(
            "tomb".into(),
            "Tomb".into(),
            String::new(),
            "unknown".into(),
            "1.0.0".into(),
        );
        tombstoned.uninstalled = true;
        assert!(tombstoned.validate().is_ok());

        store.save(&tombstoned).unwrap();
        store.clear_error_status("tomb").unwrap();
        store.update_health_status("tomb", "ok").unwrap();
        let kept = store.load("tomb").unwrap().expect("tombstone must survive");
        assert!(kept.uninstalled);

        // Transactional mark_uninstalled preserves existing record fields
        let live = ExtensionRecord::new(
            "live-ext".into(),
            "Live".into(),
            "/tmp/live.dylib".into(),
            "native".into(),
            "1.0.0".into(),
        );
        store.save(&live).unwrap();
        assert!(store.mark_uninstalled("live-ext").unwrap());
        let marked = store.load("live-ext").unwrap().unwrap();
        assert!(marked.uninstalled);
        assert!(!marked.auto_start);
        assert!(!store.mark_uninstalled("does-not-exist").unwrap());
    }
}

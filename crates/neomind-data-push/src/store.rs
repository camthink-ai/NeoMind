//! Redb persistence for push targets and delivery logs.

use anyhow::Result;
use redb::{Database, ReadableTable, TableDefinition};
use std::path::Path;
use std::sync::Arc;

use crate::types::{DeliveryLog, PushTarget};

const TARGETS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("push_targets");
const LOGS_TABLE: TableDefinition<&str, &str> = TableDefinition::new("delivery_logs");

const MAX_LOG_PAYLOAD_BYTES: usize = 4096;
const TRUNCATED_SUFFIX: &str = "... [truncated]";

/// Strip inline base64 image data URIs and cap persisted log payloads at 4 KiB
/// on a valid UTF-8 boundary so `redb` never bloats with multi-MB images.
pub fn sanitize_payload_for_log(payload: &str) -> String {
    let lower = payload.to_ascii_lowercase();
    let mut out = if lower.contains("data:image/") {
        let mut buf = String::with_capacity(payload.len().min(MAX_LOG_PAYLOAD_BYTES));
        let mut cursor = 0usize;
        while let Some(rel) = lower[cursor..].find("data:image/") {
            let start = cursor + rel;
            buf.push_str(&payload[cursor..start]);

            let header_end_limit = payload[start..]
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '}' | '<' | '>' | '&')
                })
                .map(|i| start + i)
                .unwrap_or(payload.len());

            if let Some(b64_rel) = lower[start..header_end_limit].find(";base64,") {
                let blob_start = start + b64_rel + ";base64,".len();
                let blob_end = payload[blob_start..]
                    .find(|c: char| {
                        c.is_whitespace()
                            || matches!(c, '"' | '\'' | ')' | ']' | '}' | '<' | '>' | '&' | ',')
                    })
                    .map(|i| blob_start + i)
                    .unwrap_or(payload.len());
                buf.push_str("[image omitted]");
                cursor = blob_end;
            } else {
                buf.push_str(&payload[start..header_end_limit]);
                cursor = header_end_limit;
            }
        }
        buf.push_str(&payload[cursor..]);
        buf
    } else {
        payload.to_string()
    };

    if out.len() > MAX_LOG_PAYLOAD_BYTES {
        let mut end = MAX_LOG_PAYLOAD_BYTES.saturating_sub(TRUNCATED_SUFFIX.len());
        while end > 0 && !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push_str(TRUNCATED_SUFFIX);
    }
    out
}

/// Persistent store for data push configuration and logs.
#[derive(Clone)]
pub struct DataPushStore {
    db: Arc<Database>,
}

impl DataPushStore {
    /// Open or create the store at the given path.
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db = Database::create(path)?;
        // Create tables
        let write_tx = db.begin_write()?;
        write_tx.open_table(TARGETS_TABLE)?;
        write_tx.open_table(LOGS_TABLE)?;
        write_tx.commit()?;
        Ok(Self { db: Arc::new(db) })
    }

    /// Create an in-memory store for testing.
    pub fn memory() -> Result<Self> {
        let db = Database::builder().create_with_backend(redb::backends::InMemoryBackend::new())?;
        let write_tx = db.begin_write()?;
        write_tx.open_table(TARGETS_TABLE)?;
        write_tx.open_table(LOGS_TABLE)?;
        write_tx.commit()?;
        Ok(Self { db: Arc::new(db) })
    }

    // ========== Target CRUD ==========

    pub fn save_target(&self, target: &PushTarget) -> Result<()> {
        let write_tx = self.db.begin_write()?;
        {
            let mut table = write_tx.open_table(TARGETS_TABLE)?;
            let json = serde_json::to_string(target)?;
            table.insert(target.id.as_str(), json.as_str())?;
        }
        write_tx.commit()?;
        Ok(())
    }

    pub fn load_target(&self, id: &str) -> Result<Option<PushTarget>> {
        let read_tx = self.db.begin_read()?;
        let table = read_tx.open_table(TARGETS_TABLE)?;
        Ok(table
            .get(id)?
            .and_then(|v| serde_json::from_str(v.value()).ok()))
    }

    pub fn list_targets(&self) -> Result<Vec<PushTarget>> {
        let read_tx = self.db.begin_read()?;
        let table = read_tx.open_table(TARGETS_TABLE)?;
        let mut targets = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            if let Ok(t) = serde_json::from_str::<PushTarget>(value.value()) {
                targets.push(t);
            }
        }
        Ok(targets)
    }

    pub fn delete_target(&self, id: &str) -> Result<bool> {
        let write_tx = self.db.begin_write()?;
        let deleted = {
            let mut table = write_tx.open_table(TARGETS_TABLE)?;
            let existed = table.get(id)?.is_some();
            if existed {
                table.remove(id)?;
            }
            existed
        };
        write_tx.commit()?;
        Ok(deleted)
    }

    // ========== Delivery Logs ==========

    pub fn save_delivery_log(&self, log: &DeliveryLog) -> Result<()> {
        let mut to_store = log.clone();
        to_store.payload_sent = sanitize_payload_for_log(&log.payload_sent);
        let write_tx = self.db.begin_write()?;
        {
            let mut table = write_tx.open_table(LOGS_TABLE)?;
            let json = serde_json::to_string(&to_store)?;
            table.insert(to_store.id.as_str(), json.as_str())?;
        }
        write_tx.commit()?;
        Ok(())
    }

    pub fn update_delivery_log(&self, log: &DeliveryLog) -> Result<()> {
        self.save_delivery_log(log)
    }

    pub fn list_delivery_logs(
        &self,
        target_id: &str,
        limit: usize,
        offset: usize,
    ) -> Result<(Vec<DeliveryLog>, usize)> {
        let read_tx = self.db.begin_read()?;
        let table = read_tx.open_table(LOGS_TABLE)?;
        let mut all = Vec::new();
        for entry in table.iter()? {
            let (_, value) = entry?;
            if let Ok(l) = serde_json::from_str::<DeliveryLog>(value.value()) {
                if l.target_id == target_id {
                    all.push(l);
                }
            }
        }
        // LOGS_TABLE is keyed by UUID (not time), so iteration order is
        // unrelated to recency. Sort newest-first by `created_at` so pagination
        // (skip/take) returns the most recent deliveries first.
        all.sort_by_key(|t| std::cmp::Reverse(t.created_at));
        let total = all.len();
        let logs: Vec<DeliveryLog> = all.into_iter().skip(offset).take(limit).collect();
        Ok((logs, total))
    }

    fn remove_logs_where<F>(&self, mut predicate: F) -> Result<usize>
    where
        F: FnMut(&DeliveryLog) -> bool,
    {
        let write_tx = self.db.begin_write()?;
        let count = {
            let mut table = write_tx.open_table(LOGS_TABLE)?;
            let mut to_remove = Vec::new();
            for entry in table.iter()? {
                let (key, value) = entry?;
                if let Ok(l) = serde_json::from_str::<DeliveryLog>(value.value()) {
                    if predicate(&l) {
                        to_remove.push(key.value().to_string());
                    }
                }
            }
            let count = to_remove.len();
            for key in &to_remove {
                table.remove(key.as_str())?;
            }
            count
        };
        write_tx.commit()?;
        Ok(count)
    }

    /// Remove all delivery logs belonging to a specific push target.
    pub fn delete_logs_for_target(&self, target_id: &str) -> Result<usize> {
        self.remove_logs_where(|l| l.target_id == target_id)
    }

    /// Remove logs older than the given unix timestamp.
    pub fn cleanup_logs(&self, before_ts: i64) -> Result<usize> {
        self.remove_logs_where(|l| l.created_at < before_ts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    #[test]
    fn test_target_crud() {
        let store = DataPushStore::memory().unwrap();
        let target = PushTarget {
            id: "test-1".to_string(),
            name: "Test Target".to_string(),
            enabled: true,
            target_type: PushTargetType::Webhook,
            config: serde_json::json!({"url": "http://example.com"}),
            schedule: PushSchedule::EventDriven {
                event_types: vec!["device_metric".to_string()],
            },
            data_filter: DataSourceFilter {
                source_patterns: vec!["device:s1:".to_string()],
                only_changes: false,
            },
            template: None,
            retry_config: RetryConfig::default(),
            batch_config: BatchConfig::default(),
            created_at: 1700000000,
            updated_at: 1700000000,
        };

        store.save_target(&target).unwrap();
        let loaded = store.load_target("test-1").unwrap().unwrap();
        assert_eq!(loaded.name, "Test Target");

        let targets = store.list_targets().unwrap();
        assert_eq!(targets.len(), 1);

        assert!(store.delete_target("test-1").unwrap());
        assert!(store.load_target("test-1").unwrap().is_none());
    }

    #[test]
    fn test_delivery_logs() {
        let store = DataPushStore::memory().unwrap();
        let log = DeliveryLog {
            id: "log-1".to_string(),
            target_id: "t-1".to_string(),
            status: DeliveryStatus::Success,
            data_source_id: "device:s1:temp".to_string(),
            payload_sent: "{}".to_string(),
            response: None,
            attempts: 1,
            created_at: 1700000000,
            completed_at: Some(1700000001),
            error: None,
        };

        store.save_delivery_log(&log).unwrap();
        let (logs, total) = store.list_delivery_logs("t-1", 10, 0).unwrap();
        assert_eq!(logs.len(), 1);
        assert_eq!(total, 1);

        // Cleanup old logs
        let cleaned = store.cleanup_logs(1700000001).unwrap();
        assert_eq!(cleaned, 1);
    }

    #[test]
    fn test_delivery_logs_sorted_newest_first() {
        // LOGS_TABLE is keyed by UUID (not time), so ordering must come from
        // created_at. Insert with lexicographically-ascending ids but
        // non-monotonic timestamps to prove the sort is by time, not key.
        let store = DataPushStore::memory().unwrap();
        let mk = |id: &str, ts: i64| DeliveryLog {
            id: id.to_string(),
            target_id: "t-1".to_string(),
            status: DeliveryStatus::Success,
            data_source_id: "device:s1:temp".to_string(),
            payload_sent: "{}".to_string(),
            response: None,
            attempts: 1,
            created_at: ts,
            completed_at: None,
            error: None,
        };
        store.save_delivery_log(&mk("a", 1000)).unwrap(); // oldest, but sorts first lexicographically
        store.save_delivery_log(&mk("b", 3000)).unwrap(); // newest
        store.save_delivery_log(&mk("c", 2000)).unwrap(); // middle

        let (logs, total) = store.list_delivery_logs("t-1", 10, 0).unwrap();
        assert_eq!(total, 3);
        // newest-first by created_at — NOT key order (which would be a, b, c)
        assert_eq!(logs[0].id, "b");
        assert_eq!(logs[1].id, "c");
        assert_eq!(logs[2].id, "a");
    }

    #[test]
    fn test_delete_logs_for_target_isolates_other_targets() {
        let store = DataPushStore::memory().unwrap();
        let mk = |id: &str, target_id: &str| DeliveryLog {
            id: id.to_string(),
            target_id: target_id.to_string(),
            status: DeliveryStatus::Success,
            data_source_id: "device:s1:temp".to_string(),
            payload_sent: "{}".to_string(),
            response: None,
            attempts: 1,
            created_at: 1000,
            completed_at: None,
            error: None,
        };
        store.save_delivery_log(&mk("l1", "t-1")).unwrap();
        store.save_delivery_log(&mk("l2", "t-1")).unwrap();
        store.save_delivery_log(&mk("l3", "t-2")).unwrap();

        let removed = store.delete_logs_for_target("t-1").unwrap();
        assert_eq!(removed, 2);
        assert_eq!(store.list_delivery_logs("t-1", 10, 0).unwrap().1, 0);
        let (t2_logs, t2_total) = store.list_delivery_logs("t-2", 10, 0).unwrap();
        assert_eq!(t2_total, 1);
        assert_eq!(t2_logs[0].id, "l3");
    }

    #[test]
    fn test_save_delivery_log_strips_base64_and_truncates_utf8_safely() {
        let store = DataPushStore::memory().unwrap();
        let big_b64 = "A".repeat(20_000);
        let payload_with_img = format!(
            "{{\"img\":\"data:image/jpeg;base64,{big_b64}\",\"note\":\"{}\"}}",
            "中".repeat(2000) // 6000 UTF-8 bytes (3 bytes/char)
        );
        let log = DeliveryLog {
            id: "log-img".to_string(),
            target_id: "t-img".to_string(),
            status: DeliveryStatus::Success,
            data_source_id: "device:cam:frame".to_string(),
            payload_sent: payload_with_img.clone(),
            response: None,
            attempts: 1,
            created_at: 1700000000,
            completed_at: Some(1700000001),
            error: None,
        };

        store.save_delivery_log(&log).unwrap();
        // Original caller struct stays unmodified
        assert_eq!(log.payload_sent, payload_with_img);

        let (logs, total) = store.list_delivery_logs("t-img", 10, 0).unwrap();
        assert_eq!(total, 1);
        let stored = &logs[0].payload_sent;
        assert!(!stored.contains("AAAA"), "base64 blob must be stripped");
        assert!(stored.contains("[image omitted]"));
        assert!(stored.len() <= MAX_LOG_PAYLOAD_BYTES);
        assert!(stored.ends_with(TRUNCATED_SUFFIX));
        assert!(std::str::from_utf8(stored.as_bytes()).is_ok());
    }
}

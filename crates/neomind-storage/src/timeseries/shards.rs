//! Transparent ISO-week sharding for file-backed [`TimeSeriesStore`].
//!
//! Shards live alongside `telemetry.redb` under `<stem>_shards/YYYY-Www.redb`
//! (i.e. `data/telemetry_shards/2026-W50.redb`). Legacy `telemetry.redb` remains
//! readable in-place until expired by retention; in-memory stores (`:memory:`)
//! keep `ShardManager` disabled so zero disk files are created.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{DateTime, Datelike, NaiveDate, Utc, Weekday};
use parking_lot::RwLock;
use redb::Database;

use super::{mark_catalog_ready_new_db, telemetry_cache_size_bytes};
use crate::Error;

/// ISO calendar week key backing weekly telemetry shards (`YYYY-Www`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WeekKey {
    pub year: i32,
    pub week: u32,
}

impl WeekKey {
    /// Resolve the UTC ISO week for `ts` when `ts >= 0` falls in `1970..=2100`.
    /// Negative or out-of-range sentinel timestamps (e.g. `i64::MIN`/`i64::MAX`)
    /// return `None` and stay in the legacy database handle cleanly.
    pub fn from_timestamp(ts: i64) -> Option<Self> {
        if ts < 0 {
            return None;
        }
        let dt = DateTime::from_timestamp(ts, 0)?;
        let iso = dt.iso_week();
        let year = iso.year();
        if !(1969..=2100).contains(&year) {
            return None;
        }
        Some(Self {
            year,
            week: iso.week(),
        })
    }

    /// Current UTC ISO week.
    pub fn current_utc() -> Self {
        let iso = Utc::now().iso_week();
        Self {
            year: iso.year(),
            week: iso.week(),
        }
    }

    /// Inclusive UTC timestamp range `[monday_00_00_00, sunday_23_59_59]` for this week.
    pub fn bounds(&self) -> Option<(i64, i64)> {
        let mon = NaiveDate::from_isoywd_opt(self.year, self.week, Weekday::Mon)?;
        let sun = NaiveDate::from_isoywd_opt(self.year, self.week, Weekday::Sun)?;
        let start = mon.and_hms_opt(0, 0, 0)?.and_utc().timestamp();
        let end = sun.and_hms_opt(23, 59, 59)?.and_utc().timestamp();
        Some((start, end))
    }

    /// Canonical week label (`YYYY-Www`).
    pub fn label(&self) -> String {
        format!("{:04}-W{:02}", self.year, self.week)
    }

    /// Canonical filename (`YYYY-Www.redb`).
    pub fn filename(&self) -> String {
        format!("{}.redb", self.label())
    }

    /// Parse a canonical shard filename (`YYYY-Www.redb`).
    pub fn parse_filename(name: &str) -> Option<Self> {
        let stem = name.strip_suffix(".redb")?;
        let (year_str, week_str) = stem.split_once("-W")?;
        if year_str.len() != 4 || week_str.len() != 2 {
            return None;
        }
        let year: i32 = year_str.parse().ok()?;
        let week: u32 = week_str.parse().ok()?;
        NaiveDate::from_isoywd_opt(year, week, Weekday::Mon)?;
        Some(Self { year, week })
    }
}

/// Manages weekly shard `Database` instances under `<stem>_shards/`.
pub(super) struct ShardManager {
    shard_dir: PathBuf,
    open_shards: RwLock<BTreeMap<WeekKey, Arc<RwLock<Database>>>>,
    per_shard_cache_bytes: usize,
}

impl ShardManager {
    /// Build a shard manager for a file-backed `TimeSeriesStore`.
    /// Discovers and opens any pre-existing `YYYY-Www.redb` shards, without
    /// creating the shard directory until the first sharded write.
    pub(super) fn open_existing(base_path: &Path) -> Result<Self, Error> {
        let parent = base_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let stem = base_path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("telemetry");
        let shard_dir = parent.join(format!("{stem}_shards"));
        let per_shard_cache_bytes =
            (telemetry_cache_size_bytes() / 4).clamp(4 * 1024 * 1024, 64 * 1024 * 1024);

        let mut map = BTreeMap::new();
        if shard_dir.is_dir() {
            let mut found = Vec::new();
            for entry in std::fs::read_dir(&shard_dir)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if let Some(wk) = WeekKey::parse_filename(fname) {
                    found.push((wk, path));
                }
            }
            found.sort_by_key(|(wk, _)| *wk);
            for (wk, path) in found {
                let mut builder = Database::builder();
                builder.set_cache_size(per_shard_cache_bytes);
                let db = builder.open(&path)?;
                crate::schema::check_or_stamp(&db)
                    .map_err(|e| Error::Storage(format!("shard schema version: {e}")))?;
                map.insert(wk, Arc::new(RwLock::new(db)));
            }
        }

        Ok(Self {
            shard_dir,
            open_shards: RwLock::new(map),
            per_shard_cache_bytes,
        })
    }

    /// Return the shard handle for `key`, creating `YYYY-Www.redb` if absent.
    pub(super) fn get_or_create_shard(&self, key: WeekKey) -> Result<Arc<RwLock<Database>>, Error> {
        if let Some(existing) = self.open_shards.read().get(&key).cloned() {
            return Ok(existing);
        }

        let mut guard = self.open_shards.write();
        if let Some(existing) = guard.get(&key).cloned() {
            return Ok(existing);
        }

        std::fs::create_dir_all(&self.shard_dir)?;
        let shard_path = self.shard_dir.join(key.filename());
        let mut builder = Database::builder();
        builder.set_cache_size(self.per_shard_cache_bytes);
        let is_new = !shard_path.exists();
        let db = if is_new {
            builder.create(&shard_path)?
        } else {
            builder.open(&shard_path)?
        };
        crate::schema::check_or_stamp(&db)
            .map_err(|e| Error::Storage(format!("shard schema version: {e}")))?;
        if is_new {
            mark_catalog_ready_new_db(&db)?;
        }

        let handle = Arc::new(RwLock::new(db));
        guard.insert(key, handle.clone());
        Ok(handle)
    }

    /// Shards sorted oldest -> newest whose week bounds overlap `[start, end]`.
    pub(super) fn shards_overlapping(
        &self,
        start: i64,
        end: i64,
    ) -> Vec<(WeekKey, Arc<RwLock<Database>>)> {
        if start > end {
            return Vec::new();
        }
        self.open_shards
            .read()
            .iter()
            .filter(|(wk, _)| wk.bounds().is_some_and(|(s, e)| e >= start && s <= end))
            .map(|(wk, db)| (*wk, db.clone()))
            .collect()
    }

    /// All open shards sorted chronologically (oldest -> newest).
    pub(super) fn all_shards(&self) -> Vec<(WeekKey, Arc<RwLock<Database>>)> {
        self.open_shards
            .read()
            .iter()
            .map(|(wk, db)| (*wk, db.clone()))
            .collect()
    }

    /// Close and delete the shard file for `key` in O(1).
    pub(super) fn drop_shard(&self, key: WeekKey) -> Result<bool, Error> {
        let removed = self.open_shards.write().remove(&key);
        let Some(handle) = removed else {
            return Ok(false);
        };
        // Drop the `Database` handle before unlinking its file on disk.
        drop(handle);
        let shard_path = self.shard_dir.join(key.filename());
        if shard_path.exists() {
            std::fs::remove_file(&shard_path)?;
        }
        Ok(true)
    }

    /// Summarize on-disk weekly shard count, byte footprint, and UTC week span.
    pub(super) fn stats(&self) -> (usize, u64, Option<String>, Option<String>) {
        let keys: Vec<WeekKey> = self.open_shards.read().keys().copied().collect();
        if keys.is_empty() {
            return (0, 0, None, None);
        }
        let mut shard_bytes = 0u64;
        for wk in &keys {
            shard_bytes = shard_bytes.saturating_add(
                std::fs::metadata(self.shard_dir.join(wk.filename()))
                    .map(|m| m.len())
                    .unwrap_or(0),
            );
        }
        let oldest = keys.first().map(WeekKey::label);
        let newest = keys.last().map(WeekKey::label);
        (keys.len(), shard_bytes, oldest, newest)
    }
}

/// On-disk footprint breakdown across legacy single-file and weekly shard stores.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct TelemetryStorageStats {
    pub legacy_bytes: u64,
    pub shard_count: usize,
    pub shard_bytes: u64,
    pub total_bytes: u64,
    pub oldest_shard: Option<String>,
    pub newest_shard: Option<String>,
}

//! Transparent ISO-week sharding for file-backed [`TimeSeriesStore`].
//!
//! Shards live alongside `telemetry.redb` under `<stem>_shards/YYYY-Www.redb`
//! (i.e. `data/telemetry_shards/2026-W50.redb`). Legacy `telemetry.redb` remains
//! readable in-place until expired by retention; in-memory stores (`:memory:`)
//! keep `ShardManager` disabled so zero disk files are created.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Datelike, NaiveDate, Utc, Weekday};
use parking_lot::{Mutex, RwLock};
use redb::Database;

use super::{mark_catalog_ready_new_db, telemetry_cache_size_bytes};
use crate::Error;

/// Bounded handle count kept simultaneously open in `ShardManager::open_shards`.
const MAX_OPEN_SHARDS: usize = 16;
/// Earliest UTC timestamp eligible for weekly shard creation (2000-01-01T00:00:00Z).
const MIN_SHARD_TIMESTAMP: i64 = 946_684_800;

/// Unified handle over either the permanent legacy `telemetry.redb` database
/// or a weekly shard slot (`Option<Database>` becomes `None` once atomically
/// closed prior to `remove_file`).
#[derive(Clone)]
pub(crate) enum DbHandle {
    Legacy(Arc<RwLock<Database>>),
    Shard(Arc<RwLock<Option<Database>>>),
}

impl DbHandle {
    /// Execute `f` with read access to the underlying `Database`, returning
    /// `Ok(None)` if this shard was concurrently dropped before locking.
    pub(crate) fn with_read<R>(
        &self,
        f: impl FnOnce(&Database) -> Result<R, Error>,
    ) -> Result<Option<R>, Error> {
        match self {
            Self::Legacy(db) => {
                let guard = db.read();
                f(&guard).map(Some)
            }
            Self::Shard(slot) => {
                let guard = slot.read();
                match guard.as_ref() {
                    Some(db) => f(db).map(Some),
                    None => Ok(None),
                }
            }
        }
    }

    /// Execute `f` with exclusive `&mut Database` access (e.g. `compact`),
    /// returning `Ok(None)` if the shard was concurrently dropped.
    pub(crate) fn with_write<R>(
        &self,
        f: impl FnOnce(&mut Database) -> Result<R, Error>,
    ) -> Result<Option<R>, Error> {
        match self {
            Self::Legacy(db) => {
                let mut guard = db.write();
                f(&mut guard).map(Some)
            }
            Self::Shard(slot) => {
                let mut guard = slot.write();
                match guard.as_mut() {
                    Some(db) => f(db).map(Some),
                    None => Ok(None),
                }
            }
        }
    }
}

/// ISO calendar week key backing weekly telemetry shards (`YYYY-Www`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WeekKey {
    pub year: i32,
    pub week: u32,
}

impl WeekKey {
    /// Resolve the UTC ISO week for `ts` (seconds or milliseconds) when it falls in `1970..=2100`.
    /// Negative or out-of-range sentinel timestamps (e.g. `i64::MIN`/`i64::MAX`)
    /// return `None` and stay in the legacy database handle cleanly.
    pub fn from_timestamp(ts: i64) -> Option<Self> {
        let ts_secs = super::timestamp_to_secs(ts);
        if ts_secs < 0 {
            return None;
        }
        let dt = DateTime::from_timestamp(ts_secs, 0)?;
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

    /// Resolve a shard week only for plausible wall-clock timestamps
    /// (`>= 2000-01-01` and `<= now + 7 days`) so unset-RTC (`1970-W01`) or
    /// far-future timestamps stay in the legacy database instead of spawning
    /// unbounded un-evictable shard files.
    pub(super) fn from_bounded_timestamp(ts: i64, now_ts: i64) -> Option<Self> {
        let ts_secs = super::timestamp_to_secs(ts);
        let now_secs = super::timestamp_to_secs(now_ts);
        if ts_secs < MIN_SHARD_TIMESTAMP || ts_secs > now_secs.saturating_add(7 * 86_400) {
            return None;
        }
        Self::from_timestamp(ts_secs)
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
    /// All known valid `YYYY-Www.redb` shards currently on disk.
    known_shards: RwLock<BTreeSet<WeekKey>>,
    /// Bounded LRU of open shard slots; evicted entries drop `Database` when unused.
    open_shards: RwLock<BTreeMap<WeekKey, (u64, Arc<RwLock<Option<Database>>>)>>,
    /// Serializes cold shard opens/creations against `try_drop_shard_if` unlinks.
    lifecycle_lock: Mutex<()>,
    access_seq: AtomicU64,
    per_shard_cache_bytes: usize,
}

impl ShardManager {
    fn next_seq(&self) -> u64 {
        self.access_seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn evict_cold_shards_locked(
        map: &mut BTreeMap<WeekKey, (u64, Arc<RwLock<Option<Database>>>)>,
        keep: WeekKey,
        current_week: WeekKey,
    ) {
        while map.len() > MAX_OPEN_SHARDS {
            let victim = map
                .iter()
                .filter(|&(&wk, (_, handle))| {
                    wk != keep && wk != current_week && Arc::strong_count(handle) == 1
                })
                .min_by_key(|(_, (seq, _))| *seq)
                .map(|(&wk, _)| wk);
            let Some(victim_key) = victim else {
                break;
            };
            if let Some((_, handle)) = map.remove(&victim_key)
                && let Some(mut slot) = handle.try_write()
            {
                let db = slot.take();
                drop(db);
            }
        }
    }

    /// Build a shard manager for a file-backed `TimeSeriesStore`.
    /// Discovers all pre-existing `YYYY-Www.redb` shards and eagerly opens only
    /// up to `MAX_OPEN_SHARDS` newest valid shards, skipping corrupt files.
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
            (telemetry_cache_size_bytes() / 16).clamp(4 * 1024 * 1024, 16 * 1024 * 1024);

        let mut known = BTreeSet::new();
        let mut map = BTreeMap::new();
        let access_seq = AtomicU64::new(0);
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
            let eager_start = found.len().saturating_sub(MAX_OPEN_SHARDS);
            for (idx, (wk, path)) in found.into_iter().enumerate() {
                if idx < eager_start {
                    known.insert(wk);
                    continue;
                }
                let mut builder = Database::builder();
                builder.set_cache_size(per_shard_cache_bytes);
                match builder.open(&path) {
                    Ok(db) => {
                        if let Err(e) = crate::schema::check_or_stamp(&db) {
                            tracing::error!(
                                category = "storage",
                                shard = %wk.filename(),
                                error = %e,
                                "Skipping incompatible telemetry shard during startup"
                            );
                            continue;
                        }
                        known.insert(wk);
                        let seq = access_seq.fetch_add(1, Ordering::Relaxed) + 1;
                        map.insert(wk, (seq, Arc::new(RwLock::new(Some(db)))));
                    }
                    Err(e) => {
                        tracing::error!(
                            category = "storage",
                            shard = %wk.filename(),
                            error = %e,
                            "Skipping corrupt telemetry shard during startup"
                        );
                    }
                }
            }
        }

        Ok(Self {
            shard_dir,
            known_shards: RwLock::new(known),
            open_shards: RwLock::new(map),
            lifecycle_lock: Mutex::new(()),
            access_seq,
            per_shard_cache_bytes,
        })
    }

    fn get_or_open_known(&self, key: WeekKey) -> Result<Option<DbHandle>, Error> {
        {
            let mut open = self.open_shards.write();
            if let Some((seq, handle)) = open.get_mut(&key) {
                *seq = self.next_seq();
                return Ok(Some(DbHandle::Shard(handle.clone())));
            }
        }

        let _life = self.lifecycle_lock.lock();
        if !self.known_shards.read().contains(&key) {
            return Ok(None);
        }
        {
            let mut open = self.open_shards.write();
            if let Some((seq, handle)) = open.get_mut(&key) {
                *seq = self.next_seq();
                return Ok(Some(DbHandle::Shard(handle.clone())));
            }
        }

        let shard_path = self.shard_dir.join(key.filename());
        if !shard_path.is_file() {
            self.known_shards.write().remove(&key);
            return Ok(None);
        }

        let mut builder = Database::builder();
        builder.set_cache_size(self.per_shard_cache_bytes);
        let db = match builder.open(&shard_path) {
            Ok(db) => db,
            Err(e) => {
                tracing::error!(
                    category = "storage",
                    shard = %key.filename(),
                    error = %e,
                    "Failed to open evicted telemetry shard"
                );
                return Ok(None);
            }
        };
        if let Err(e) = crate::schema::check_or_stamp(&db) {
            tracing::error!(
                category = "storage",
                shard = %key.filename(),
                error = %e,
                "Evicted telemetry shard failed schema check"
            );
            return Ok(None);
        }

        let handle = Arc::new(RwLock::new(Some(db)));
        let seq = self.next_seq();
        let mut open = self.open_shards.write();
        open.insert(key, (seq, handle.clone()));
        Self::evict_cold_shards_locked(&mut open, key, WeekKey::current_utc());
        Ok(Some(DbHandle::Shard(handle)))
    }

    /// Return the shard handle for `key`, creating `YYYY-Www.redb` if absent.
    pub(super) fn get_or_create_shard(&self, key: WeekKey) -> Result<DbHandle, Error> {
        {
            let mut open = self.open_shards.write();
            if let Some((seq, handle)) = open.get_mut(&key) {
                *seq = self.next_seq();
                return Ok(DbHandle::Shard(handle.clone()));
            }
        }

        let _life = self.lifecycle_lock.lock();
        {
            let mut open = self.open_shards.write();
            if let Some((seq, handle)) = open.get_mut(&key) {
                *seq = self.next_seq();
                return Ok(DbHandle::Shard(handle.clone()));
            }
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

        self.known_shards.write().insert(key);
        let handle = Arc::new(RwLock::new(Some(db)));
        let seq = self.next_seq();
        let mut open = self.open_shards.write();
        open.insert(key, (seq, handle.clone()));
        Self::evict_cold_shards_locked(&mut open, key, WeekKey::current_utc());
        Ok(DbHandle::Shard(handle))
    }

    /// Shards sorted oldest -> newest whose week bounds overlap `[start, end]`.
    pub(super) fn shards_overlapping(&self, start: i64, end: i64) -> Vec<(WeekKey, DbHandle)> {
        let start_s = if start == i64::MIN {
            i64::MIN
        } else {
            super::timestamp_to_secs(start)
        };
        let end_s = if end == i64::MAX {
            i64::MAX
        } else {
            super::timestamp_to_secs(end)
        };
        if start_s > end_s {
            return Vec::new();
        }
        let keys: Vec<WeekKey> = self
            .known_shards
            .read()
            .iter()
            .copied()
            .filter(|wk| wk.bounds().is_some_and(|(s, e)| e >= start_s && s <= end_s))
            .collect();
        let mut out = Vec::with_capacity(keys.len());
        for wk in keys {
            if let Ok(Some(h)) = self.get_or_open_known(wk) {
                out.push((wk, h));
            }
        }
        out
    }

    /// All known shards sorted chronologically (oldest -> newest).
    pub(super) fn all_shards(&self) -> Vec<(WeekKey, DbHandle)> {
        let keys: Vec<WeekKey> = self.known_shards.read().iter().copied().collect();
        let mut out = Vec::with_capacity(keys.len());
        for wk in keys {
            if let Ok(Some(h)) = self.get_or_open_known(wk) {
                out.push((wk, h));
            }
        }
        out
    }

    /// Known historical shard week keys on disk without forcing eager DB opens.
    pub(super) fn closed_weeks_before(&self, current_week: WeekKey) -> Vec<WeekKey> {
        self.known_shards
            .read()
            .iter()
            .copied()
            .filter(|wk| *wk < current_week)
            .collect()
    }

    /// Closed historical shards (`< current_week`) sorted oldest -> newest with on-disk file size.
    pub(super) fn closed_shards_with_sizes(&self, current_week: WeekKey) -> Vec<(WeekKey, u64)> {
        self.closed_weeks_before(current_week)
            .into_iter()
            .map(|wk| {
                let bytes = std::fs::metadata(self.shard_dir.join(wk.filename()))
                    .map(|m| m.len())
                    .unwrap_or(0);
                (wk, bytes)
            })
            .collect()
    }

    /// Open `key` if known (for retention inspection).
    pub(super) fn open_known(&self, key: WeekKey) -> Result<Option<DbHandle>, Error> {
        self.get_or_open_known(key)
    }

    /// Atomically verify `still_expired(&Database)` under exclusive shard write
    /// ownership, drop the `Database` handle cleanly, and unlink `YYYY-Www.redb`.
    /// Prevents concurrent writes to ghost inodes and retention TOCTOU loss.
    pub(super) fn try_drop_shard_if<T, F>(
        &self,
        key: WeekKey,
        still_expired: F,
    ) -> Result<Option<T>, Error>
    where
        F: FnOnce(&Database) -> Result<Option<T>, Error>,
    {
        let _life = self.lifecycle_lock.lock();
        if !self.known_shards.read().contains(&key) {
            return Ok(None);
        }

        let shard_path = self.shard_dir.join(key.filename());
        let removed_open = self.open_shards.write().remove(&key);
        let handle = if let Some((_, h)) = removed_open {
            h
        } else {
            if !shard_path.is_file() {
                self.known_shards.write().remove(&key);
                return Ok(None);
            }
            let mut builder = Database::builder();
            builder.set_cache_size(self.per_shard_cache_bytes);
            let db = builder.open(&shard_path)?;
            crate::schema::check_or_stamp(&db)
                .map_err(|e| Error::Storage(format!("shard schema version: {e}")))?;
            Arc::new(RwLock::new(Some(db)))
        };

        // Block until every cloned `Arc` reader/writer releases its guard.
        let mut slot = handle.write();
        let Some(db_ref) = slot.as_ref() else {
            self.known_shards.write().remove(&key);
            return Ok(None);
        };

        let result = still_expired(db_ref)?;
        let Some(payload) = result else {
            // Re-check found live/unexpired data — restore shard into open_shards.
            let seq = self.next_seq();
            let mut open = self.open_shards.write();
            open.insert(key, (seq, handle.clone()));
            Self::evict_cold_shards_locked(&mut open, key, WeekKey::current_utc());
            return Ok(None);
        };

        // Destroy the sole `Database` instance before unlinking on disk.
        let db = slot.take();
        drop(db);
        drop(slot);
        self.known_shards.write().remove(&key);
        if shard_path.exists() {
            std::fs::remove_file(&shard_path)?;
        }
        Ok(Some(payload))
    }

    /// Summarize on-disk weekly shard count, byte footprint, and UTC week span.
    pub(super) fn stats(&self) -> (usize, u64, Option<String>, Option<String>) {
        let keys: Vec<WeekKey> = self.known_shards.read().iter().copied().collect();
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

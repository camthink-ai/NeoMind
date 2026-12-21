//! Series catalog (`series_catalog`), one-time legacy backfill, and source-prefix migration.

use redb::{Database, ReadableTable, TableDefinition};

use super::{EPOCH_MS_THRESHOLD, TIMESERIES_TABLE, TimeSeriesStore, timestamp_sort_key};
use crate::Error;

/// Companion catalog table: `(source_id, metric) -> latest timestamp seen in this DB`.
pub(super) const SERIES_CATALOG_TABLE: TableDefinition<(&str, &str), i64> =
    TableDefinition::new("series_catalog");

/// Metadata flags table (distinct from `crate::schema`'s `schema_meta`).
pub(super) const TIMESERIES_META_TABLE: TableDefinition<&str, u64> =
    TableDefinition::new("timeseries_meta");

pub(super) const CATALOG_READY_KEY: &str = "catalog_v1_ready";
pub(super) const DEVICE_PREFIX_MIGRATED_KEY: &str = "device_prefix_v1_migrated";

/// Mark a newly created database/shard as having an up-to-date empty series catalog
/// and already-migrated `"device:"` prefix keys.
pub(super) fn mark_catalog_ready_new_db(db: &Database) -> Result<(), Error> {
    let write_txn = db.begin_write()?;
    {
        let _ = write_txn.open_table(SERIES_CATALOG_TABLE)?;
        let mut meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
        meta.insert(CATALOG_READY_KEY, 1)?;
        meta.insert(DEVICE_PREFIX_MIGRATED_KEY, 1)?;
    }
    write_txn.commit()?;
    Ok(())
}

/// Find the chronologically newest raw timestamp for `(sid, metric)` across both
/// legacy Unix-second keys and Unix-millisecond keys.
fn latest_raw_ts_in_table(
    table: &redb::Table<'_, (&str, &str, i64), &[u8]>,
    sid: &str,
    metric: &str,
) -> Result<Option<i64>, Error> {
    let sec_ts = table
        .range((sid, metric, i64::MIN)..=(sid, metric, EPOCH_MS_THRESHOLD - 1))?
        .next_back()
        .transpose()?
        .map(|(k, _)| k.value().2);
    let ms_ts = table
        .range((sid, metric, EPOCH_MS_THRESHOLD)..=(sid, metric, i64::MAX))?
        .next_back()
        .transpose()?
        .map(|(k, _)| k.value().2);
    Ok(match (sec_ts, ms_ts) {
        (Some(s), Some(m)) => {
            if (timestamp_sort_key(m), m) >= (timestamp_sort_key(s), s) {
                Some(m)
            } else {
                Some(s)
            }
        }
        (Some(s), None) => Some(s),
        (None, Some(m)) => Some(m),
        (None, None) => None,
    })
}

/// Check if `TIMESERIES_META_TABLE[CATALOG_READY_KEY] == 1`; if not, run a single
/// B-tree skip-scan over `TIMESERIES_TABLE` to backfill `SERIES_CATALOG_TABLE` once.
pub(super) fn ensure_series_catalog_ready(db: &Database) -> Result<(), Error> {
    {
        let read_txn = db.begin_read()?;
        if let Ok(meta) = read_txn.open_table(TIMESERIES_META_TABLE)
            && meta.get(CATALOG_READY_KEY)?.is_some_and(|v| v.value() == 1)
        {
            return Ok(());
        }
    }

    let write_txn = db.begin_write()?;
    {
        let already_ready = write_txn
            .open_table(TIMESERIES_META_TABLE)?
            .get(CATALOG_READY_KEY)?
            .is_some_and(|v| v.value() == 1);
        if already_ready {
            drop(write_txn);
            return Ok(());
        }

        let mut entries: Vec<(String, String, i64)> = Vec::new();
        let has_ts = write_txn
            .list_tables()?
            .any(|h| redb::TableHandle::name(&h) == "timeseries");
        if has_ts {
            use std::ops::Bound;
            let table = write_txn.open_table(TIMESERIES_TABLE)?;
            let mut cursor = table.first()?;
            while let Some((key, _value)) = cursor {
                let (sid, metric, first_ts) = key.value();
                let sid_owned = sid.to_string();
                let metric_owned = metric.to_string();
                let last_ts =
                    latest_raw_ts_in_table(&table, &sid_owned, &metric_owned)?.unwrap_or(first_ts);
                entries.push((sid_owned.clone(), metric_owned.clone(), last_ts));
                cursor = table
                    .range((
                        Bound::Excluded((sid_owned.as_str(), metric_owned.as_str(), i64::MAX)),
                        Bound::Unbounded,
                    ))?
                    .next()
                    .transpose()?;
            }
        }

        {
            let mut catalog = write_txn.open_table(SERIES_CATALOG_TABLE)?;
            for (sid, metric, last_ts) in entries {
                catalog.insert((sid.as_str(), metric.as_str()), last_ts)?;
            }
        }
        {
            let mut meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
            meta.insert(CATALOG_READY_KEY, 1)?;
        }
    }
    write_txn.commit()?;
    Ok(())
}

impl TimeSeriesStore {
    /// One-time migration: rewrite bare device_id keys to "device:" prefix format.
    ///
    /// Returns the number of migrated keys across legacy and sharded databases.
    pub fn migrate_device_prefix(&self) -> Result<u64, Error> {
        self.migrate_device_prefix_with_status().map(|(n, _)| n)
    }

    /// Run one-time `"device:"` prefix migration and report `(migrated_count, all_skipped)`
    /// where `all_skipped` is `true` when every database already carried the sentinel key
    /// and skipped the table scan.
    pub fn migrate_device_prefix_with_status(&self) -> Result<(u64, bool), Error> {
        let dbs = self.all_dbs();
        if dbs.is_empty() {
            return Ok((0, false));
        }
        let mut total_migrated = 0u64;
        let mut all_skipped = true;
        for db in dbs {
            let (migrated, skipped) = self.migrate_device_prefix_on_db(&db)?;
            total_migrated += migrated;
            all_skipped &= skipped;
        }
        Ok((total_migrated, all_skipped))
    }

    fn migrate_device_prefix_on_db(
        &self,
        db: &super::shards::DbHandle,
    ) -> Result<(u64, bool), Error> {
        let already_migrated = db
            .with_read(|db_guard| {
                let read_txn = db_guard.begin_read()?;
                let migrated = if let Ok(meta) = read_txn.open_table(TIMESERIES_META_TABLE) {
                    meta.get(DEVICE_PREFIX_MIGRATED_KEY)?
                        .is_some_and(|v| v.value() == 1)
                } else {
                    false
                };
                Ok(migrated)
            })?
            .unwrap_or(false);
        if already_migrated {
            return Ok((0, true));
        }

        let (migrated, skipped) = db
            .with_read(|db_guard| {
                let write_txn = db_guard.begin_write()?;
                let migrated;

                {
                    let already = {
                        let meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
                        meta.get(DEVICE_PREFIX_MIGRATED_KEY)?
                            .is_some_and(|v| v.value() == 1)
                    };
                    if already {
                        drop(write_txn);
                        return Ok((0, true));
                    }
                    if !write_txn
                        .list_tables()?
                        .any(|h| redb::TableHandle::name(&h) == "timeseries")
                    {
                        let mut meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
                        meta.insert(DEVICE_PREFIX_MIGRATED_KEY, 1)?;
                        drop(meta);
                        write_txn.commit()?;
                        return Ok((0, false));
                    }
                    let mut table = write_txn.open_table(TIMESERIES_TABLE)?;

                    let mut to_migrate: Vec<((String, String, i64), Vec<u8>, String)> = Vec::new();
                    for result in table.iter()? {
                        let (key, value) = result?;
                        let (source_id, metric, ts) = key.value();
                        if source_id.contains(':') {
                            if let Some(agent_source) = source_id.strip_prefix("device:ai:") {
                                to_migrate.push((
                                    (format!("ai:{agent_source}"), metric.to_string(), ts),
                                    value.value().to_vec(),
                                    source_id.to_string(),
                                ));
                            }
                            continue;
                        }
                        to_migrate.push((
                            (format!("device:{source_id}"), metric.to_string(), ts),
                            value.value().to_vec(),
                            source_id.to_string(),
                        ));
                    }

                    for (new_key, value, _) in &to_migrate {
                        table.insert(
                            (new_key.0.as_str(), new_key.1.as_str(), new_key.2),
                            value.as_slice(),
                        )?;
                    }

                    for ((_, metric, ts), _, old_source) in &to_migrate {
                        table.remove((old_source.as_str(), metric.as_str(), *ts))?;
                    }

                    if !to_migrate.is_empty()
                        && write_txn
                            .list_tables()?
                            .any(|h| redb::TableHandle::name(&h) == "series_catalog")
                    {
                        let mut touched_pairs: std::collections::HashSet<(String, String, String)> =
                            std::collections::HashSet::new();
                        for ((new_source, metric, _), _, old_source) in &to_migrate {
                            touched_pairs.insert((
                                old_source.clone(),
                                new_source.clone(),
                                metric.clone(),
                            ));
                        }
                        let mut updates: Vec<(String, String, i64)> = Vec::new();
                        let mut removals: Vec<(String, String)> = Vec::new();
                        for (old_src, new_src, met) in touched_pairs {
                            let old_still_has = table
                                .range(
                                    (old_src.as_str(), met.as_str(), i64::MIN)
                                        ..=(old_src.as_str(), met.as_str(), i64::MAX),
                                )?
                                .next()
                                .is_some();
                            if !old_still_has {
                                removals.push((old_src, met.clone()));
                            }
                            if let Some(last_ts) = latest_raw_ts_in_table(&table, &new_src, &met)? {
                                updates.push((new_src, met, last_ts));
                            }
                        }
                        drop(table);
                        let mut cat = write_txn.open_table(SERIES_CATALOG_TABLE)?;
                        for (old_src, met) in removals {
                            cat.remove((old_src.as_str(), met.as_str()))?;
                        }
                        for (new_src, met, ts) in updates {
                            let cur = cat
                                .get((new_src.as_str(), met.as_str()))?
                                .map(|g| g.value());
                            let merged = cur.map_or(ts, |c| {
                                if (timestamp_sort_key(ts), ts) >= (timestamp_sort_key(c), c) {
                                    ts
                                } else {
                                    c
                                }
                            });
                            cat.insert((new_src.as_str(), met.as_str()), merged)?;
                        }
                    }

                    for ((new_source, metric, _), _, old_source) in &to_migrate {
                        self.latest_cache
                            .invalidate(&(old_source.clone(), metric.clone()));
                        self.latest_cache
                            .invalidate(&(new_source.clone(), metric.clone()));
                    }

                    migrated = to_migrate.len() as u64;
                }

                {
                    let mut meta = write_txn.open_table(TIMESERIES_META_TABLE)?;
                    meta.insert(DEVICE_PREFIX_MIGRATED_KEY, 1)?;
                }
                write_txn.commit()?;
                Ok((migrated, false))
            })?
            .unwrap_or((0, false));
        Ok((migrated, skipped))
    }
}

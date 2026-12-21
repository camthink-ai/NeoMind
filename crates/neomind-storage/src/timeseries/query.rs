//! `query` — split from the former timeseries.rs monolith.

use super::*;

impl TimeSeriesStore {
    pub(super) fn open_ts_table_ro(
        read_txn: &redb::ReadTransaction,
    ) -> Result<Option<redb::ReadOnlyTable<(&'static str, &'static str, i64), &'static [u8]>>, Error>
    {
        match read_txn.open_table(TIMESERIES_TABLE) {
            Ok(t) => Ok(Some(t)),
            Err(redb::TableError::TableDoesNotExist(_)) => Ok(None),
            Err(e) => Err(Error::Storage(format!("Failed to open table: {}", e))),
        }
    }

    /// Query data points in a time range across legacy DB and any overlapping weekly shards.
    ///
    /// When `limit` is `Some(n)`, at most `n` data points are returned in `points`
    /// and `total_count` is set. When `limit` is `None`, all matching points are
    /// returned and `total_count` is `None` (backward compatible).
    pub async fn query_range(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
    ) -> Result<TimeSeriesResult, Error> {
        let dbs = self.dbs_for_range(start, end);
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            Self::query_range_multi(&dbs, &src, &met, start, end, limit)
        })
        .await
        .map_err(|e| Error::Storage(format!("query_range join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    fn query_range_multi(
        dbs: &[shards::DbHandle],
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
    ) -> Result<TimeSeriesResult, Error> {
        // Fast path for single DB (memory stores or non-sharded ranges)
        if dbs.len() == 1 {
            return Ok(dbs[0]
                .with_read(|db_guard| {
                    Self::query_range_impl(db_guard, source_id, metric, start, end, limit)
                })?
                .unwrap_or_else(|| TimeSeriesResult {
                    source_id: source_id.to_string(),
                    metric: metric.to_string(),
                    points: Vec::new(),
                    total_count: Some(0),
                }));
        }

        let bands = dual_band_ranges(start, end);
        let mut merged: std::collections::BTreeMap<(i64, i64), DataPoint> =
            std::collections::BTreeMap::new();
        let mut seen_extra = false;

        // Ordered [legacy, shard_oldest..shard_newest] so shard entries overwrite identical raw keys.
        for db in dbs {
            db.with_read(|db_guard| -> Result<(), Error> {
                let read_txn = db_guard.begin_read()?;
                let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                    return Ok(());
                };
                for &(band_start, band_end) in &bands {
                    let start_key = (source_id, metric, band_start);
                    let end_key = (source_id, metric, band_end);
                    for (per_db_collected, result) in table.range(start_key..=end_key)?.enumerate()
                    {
                        let (_key, value) = result?;
                        if limit.is_some_and(|n| per_db_collected >= n) {
                            seen_extra = true;
                            break;
                        }
                        let point = decode_datapoint(value.value())?;
                        merged.insert(
                            (timestamp_sort_key(point.timestamp), point.timestamp),
                            point,
                        );
                    }
                }
                Ok(())
            })?;
        }

        let points: Vec<DataPoint> = match limit {
            Some(n) => {
                if merged.len() > n {
                    seen_extra = true;
                }
                merged.into_values().take(n).collect()
            }
            None => merged.into_values().collect(),
        };
        let total_count = limit.map(|n| {
            if seen_extra && points.len() == n {
                n + 1
            } else {
                points.len()
            }
        });

        Ok(TimeSeriesResult {
            source_id: source_id.to_string(),
            metric: metric.to_string(),
            points,
            total_count,
        })
    }

    fn query_range_impl(
        db: &Database,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
    ) -> Result<TimeSeriesResult, Error> {
        let read_txn = db.begin_read()?;
        let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points: Vec::new(),
                total_count: None,
            });
        };

        let bands = dual_band_ranges(start, end);
        if bands.len() <= 1 {
            let Some(&(band_start, band_end)) = bands.first() else {
                return Ok(TimeSeriesResult {
                    source_id: source_id.to_string(),
                    metric: metric.to_string(),
                    points: Vec::new(),
                    total_count: limit.map(|_| 0),
                });
            };
            let start_key = (source_id, metric, band_start);
            let end_key = (source_id, metric, band_end);
            let cap = limit.map(|n| n.min(5000)).unwrap_or(0);
            let mut points = Vec::with_capacity(cap);
            let mut collected = 0usize;
            let mut total_count = 0u32;

            for result in table.range(start_key..=end_key)? {
                total_count += 1;
                let (_key, value) = result?;
                if limit.is_none_or(|n| collected < n) {
                    points.push(decode_datapoint(value.value())?);
                    collected += 1;
                } else {
                    break;
                }
            }

            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points,
                total_count: limit.map(|_| total_count as usize),
            });
        }

        let mut merged: std::collections::BTreeMap<(i64, i64), DataPoint> =
            std::collections::BTreeMap::new();
        for &(band_start, band_end) in &bands {
            let start_key = (source_id, metric, band_start);
            let end_key = (source_id, metric, band_end);
            for result in table.range(start_key..=end_key)? {
                let (_key, value) = result?;
                let point = decode_datapoint(value.value())?;
                merged.insert(
                    (timestamp_sort_key(point.timestamp), point.timestamp),
                    point,
                );
            }
        }
        let total = merged.len();
        let points: Vec<DataPoint> = match limit {
            Some(n) => merged.into_values().take(n).collect(),
            None => merged.into_values().collect(),
        };

        Ok(TimeSeriesResult {
            source_id: source_id.to_string(),
            metric: metric.to_string(),
            points,
            total_count: limit.map(|_| total),
        })
    }
}
impl TimeSeriesStore {
    /// Query data points in **descending** timestamp order (newest first).
    pub async fn query_range_rev(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<TimeSeriesResult, Error> {
        let dbs = self.dbs_for_range(start, end);
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            Self::query_range_rev_multi(&dbs, &src, &met, start, end, limit, offset)
        })
        .await
        .map_err(|e| Error::Storage(format!("query_range_rev join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    /// Newest-first sample probe WITHOUT `total_count` (`O(n)` bounded per DB).
    pub async fn query_latest_samples(
        &self,
        source_id: &str,
        metric: &str,
        n: usize,
    ) -> Result<Vec<DataPoint>, Error> {
        let dbs = self.all_dbs();
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || -> Result<Vec<DataPoint>, Error> {
            let mut merged: std::collections::BTreeMap<(i64, i64), DataPoint> =
                std::collections::BTreeMap::new();
            let bands = [
                (i64::MIN, EPOCH_MS_THRESHOLD - 1),
                (EPOCH_MS_THRESHOLD, i64::MAX),
            ];
            for db in &dbs {
                db.with_read(|db_guard| -> Result<(), Error> {
                    let read_txn = db_guard.begin_read()?;
                    let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                        return Ok(());
                    };
                    for &(b_start, b_end) in &bands {
                        for (per_db, result) in table
                            .range(
                                (src.as_str(), met.as_str(), b_start)
                                    ..=(src.as_str(), met.as_str(), b_end),
                            )?
                            .rev()
                            .enumerate()
                        {
                            if per_db >= n {
                                break;
                            }
                            let (_key, value) = result?;
                            let pt = decode_datapoint(value.value())?;
                            merged.insert((timestamp_sort_key(pt.timestamp), pt.timestamp), pt);
                        }
                    }
                    Ok(())
                })?;
            }
            Ok(merged.into_values().rev().take(n).collect())
        })
        .await
        .map_err(|e| Error::Storage(format!("query_latest_samples join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    fn query_range_rev_multi(
        dbs: &[shards::DbHandle],
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<TimeSeriesResult, Error> {
        if dbs.len() == 1 {
            return Ok(dbs[0]
                .with_read(|db_guard| {
                    Self::query_range_rev_impl(
                        db_guard, source_id, metric, start, end, limit, offset,
                    )
                })?
                .unwrap_or_else(|| TimeSeriesResult {
                    source_id: source_id.to_string(),
                    metric: metric.to_string(),
                    points: Vec::new(),
                    total_count: Some(0),
                }));
        }

        let bands = dual_band_ranges(start, end);
        // Pass 1: key-only scan across DBs and timestamp bands (no `decode_datapoint`)
        // so pagination avoids loading/decoding every point in `[start, end]` into RAM.
        let mut winning_db_by_ts: std::collections::BTreeMap<(i64, i64), (usize, i64)> =
            std::collections::BTreeMap::new();
        for (db_idx, db) in dbs.iter().enumerate() {
            db.with_read(|db_guard| -> Result<(), Error> {
                let read_txn = db_guard.begin_read()?;
                let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                    return Ok(());
                };
                for &(band_start, band_end) in &bands {
                    let start_key = (source_id, metric, band_start);
                    let end_key = (source_id, metric, band_end);
                    for result in table.range(start_key..=end_key)? {
                        let (key, _value) = result?;
                        let raw_ts = key.value().2;
                        winning_db_by_ts
                            .insert((timestamp_sort_key(raw_ts), raw_ts), (db_idx, raw_ts));
                    }
                }
                Ok(())
            })?;
        }

        let total_count = winning_db_by_ts.len();
        let page_targets: Vec<((i64, i64), (usize, i64))> = match limit {
            Some(n) => winning_db_by_ts
                .into_iter()
                .rev()
                .skip(offset)
                .take(n)
                .collect(),
            None => winning_db_by_ts.into_iter().rev().skip(offset).collect(),
        };

        // Pass 2: group requested timestamps by DB and decode ONLY the page rows.
        let mut by_db: std::collections::BTreeMap<usize, Vec<i64>> =
            std::collections::BTreeMap::new();
        for &(_sort_pair, (db_idx, raw_ts)) in &page_targets {
            by_db.entry(db_idx).or_default().push(raw_ts);
        }

        let mut decoded_by_key: std::collections::HashMap<(i64, usize), DataPoint> =
            std::collections::HashMap::with_capacity(page_targets.len());
        for (db_idx, ts_list) in by_db {
            dbs[db_idx].with_read(|db_guard| -> Result<(), Error> {
                let read_txn = db_guard.begin_read()?;
                let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                    return Ok(());
                };
                for raw_ts in ts_list {
                    if let Some(val) = table.get((source_id, metric, raw_ts))? {
                        decoded_by_key.insert((raw_ts, db_idx), decode_datapoint(val.value())?);
                    }
                }
                Ok(())
            })?;
        }

        let points: Vec<DataPoint> = page_targets
            .into_iter()
            .filter_map(|(_sort_pair, (db_idx, raw_ts))| decoded_by_key.remove(&(raw_ts, db_idx)))
            .collect();

        Ok(TimeSeriesResult {
            source_id: source_id.to_string(),
            metric: metric.to_string(),
            points,
            total_count: Some(total_count),
        })
    }

    fn query_range_rev_impl(
        db: &Database,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
        offset: usize,
    ) -> Result<TimeSeriesResult, Error> {
        let read_txn = db.begin_read()?;
        let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points: Vec::new(),
                total_count: None,
            });
        };

        let bands = dual_band_ranges(start, end);
        if bands.len() <= 1 {
            let Some(&(band_start, band_end)) = bands.first() else {
                return Ok(TimeSeriesResult {
                    source_id: source_id.to_string(),
                    metric: metric.to_string(),
                    points: Vec::new(),
                    total_count: Some(0),
                });
            };
            let start_key = (source_id, metric, band_start);
            let end_key = (source_id, metric, band_end);
            let cap = limit.map(|n| n.min(5000)).unwrap_or(0);
            let mut points = Vec::with_capacity(cap);
            let mut collected = 0usize;
            let mut skipped = 0usize;
            let mut total_count = 0u32;

            for result in table.range(start_key..=end_key)?.rev() {
                total_count += 1;
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                if limit.is_none_or(|n| collected < n) {
                    let (_key, value) = result?;
                    points.push(decode_datapoint(value.value())?);
                    collected += 1;
                }
            }

            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points,
                total_count: Some(total_count as usize),
            });
        }

        let mut keys: Vec<((i64, i64), i64)> = Vec::new();
        for &(band_start, band_end) in &bands {
            let start_key = (source_id, metric, band_start);
            let end_key = (source_id, metric, band_end);
            for result in table.range(start_key..=end_key)? {
                let (key, _value) = result?;
                let raw_ts = key.value().2;
                keys.push(((timestamp_sort_key(raw_ts), raw_ts), raw_ts));
            }
        }
        keys.sort_by_key(|(sort_pair, _)| *sort_pair);
        let total_count = keys.len();
        let page_targets: Vec<i64> = match limit {
            Some(n) => keys
                .into_iter()
                .rev()
                .skip(offset)
                .take(n)
                .map(|(_, raw_ts)| raw_ts)
                .collect(),
            None => keys
                .into_iter()
                .rev()
                .skip(offset)
                .map(|(_, raw_ts)| raw_ts)
                .collect(),
        };
        let mut points = Vec::with_capacity(page_targets.len());
        for raw_ts in page_targets {
            if let Some(val) = table.get((source_id, metric, raw_ts))? {
                points.push(decode_datapoint(val.value())?);
            }
        }

        Ok(TimeSeriesResult {
            source_id: source_id.to_string(),
            metric: metric.to_string(),
            points,
            total_count: Some(total_count),
        })
    }
}
impl TimeSeriesStore {
    async fn query_single_metric(
        dbs: Vec<shards::DbHandle>,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        limit: Option<usize>,
    ) -> Result<TimeSeriesResult, Error> {
        let src = source_id.to_string();
        let met = metric.to_string();
        tokio::task::spawn_blocking(move || {
            Self::query_range_multi(&dbs, &src, &met, start, end, limit)
        })
        .await
        .map_err(|e| Error::Storage(format!("query_single_metric join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    /// Query multiple metrics for a device in parallel.
    pub async fn query_range_batch(
        &self,
        source_id: &str,
        metrics: &[&str],
        start: i64,
        end: i64,
    ) -> Result<std::collections::HashMap<String, TimeSeriesResult>, Error> {
        if metrics.is_empty() {
            return Ok(std::collections::HashMap::new());
        }

        let dbs = self.dbs_for_range(start, end);
        let source_id = source_id.to_string();
        let metrics: Vec<String> = metrics.iter().map(|s| s.to_string()).collect();

        let query_tasks: Vec<_> = metrics
            .iter()
            .map(|metric| {
                let dbs = dbs.clone();
                let source_id = source_id.clone();
                let metric = metric.clone();
                tokio::spawn(async move {
                    Self::query_single_metric(dbs, &source_id, &metric, start, end, None).await
                })
            })
            .collect();

        let results_vec = try_join_all(query_tasks).await?;
        let mut results = std::collections::HashMap::new();
        for result in results_vec {
            match result {
                Ok(res) => {
                    results.insert(res.metric.clone(), res);
                }
                Err(e) => {
                    tracing::warn!("query_range_batch: metric query failed: {}", e);
                }
            }
        }
        Ok(results)
    }
}
impl TimeSeriesStore {
    /// Query the latest data point.
    pub async fn query_latest(
        &self,
        source_id: &str,
        metric: &str,
    ) -> Result<Option<DataPoint>, Error> {
        let start = Instant::now();
        let cache_key = (source_id.to_string(), metric.to_string());

        // Check cache first
        {
            if let Some(entry) = self.latest_cache.get(&cache_key)
                && entry.cached_at.elapsed() < self.cache_ttl
            {
                let mut stats = self.stats.write().await;
                stats.record_cache_hit();
                stats.record_read(start.elapsed());
                return Ok(Some(entry.point.clone()));
            }
        }

        // Cache miss - query from database across legacy DB + shards.
        let dbs = self.all_dbs();
        let src = source_id.to_string();
        let met = metric.to_string();
        let latest: Option<DataPoint> =
            tokio::task::spawn_blocking(move || Self::query_latest_multi(&dbs, &src, &met))
                .await
                .map_err(|e| Error::Storage(format!("query_latest join error: {}", e)))??;

        // Update cache with result
        if let Some(ref point) = latest {
            self.update_cache(source_id, metric, point.clone()).await;
        }

        // Record stats
        let mut stats = self.stats.write().await;
        stats.record_cache_miss();
        stats.record_read(start.elapsed());

        Ok(latest)
    }
}
impl TimeSeriesStore {
    /// Read the latest data point WITHOUT touching the LRU cache or read stats.
    ///
    /// Used by `apply_retention()` to peek at the most recent value for
    /// content-based image detection. Bypassing the cache is important:
    /// apply_retention walks every metric pair, and if each lookup populated
    /// `latest_cache` (capacity 1000), a single cleanup pass would evict
    /// the hot entries users are actively querying, causing a flurry of
    /// cache misses for ~60s after each hourly cleanup run.
    /// Latest value straight from disk, bypassing the cache. No longer on
    /// the retention path (which now classifies over a sample window), but
    /// kept for callers that explicitly need the persisted truth.
    #[allow(dead_code)]
    pub(crate) async fn query_latest_uncached(
        &self,
        source_id: &str,
        metric: &str,
    ) -> Result<Option<DataPoint>, Error> {
        let dbs = self.all_dbs();
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || Self::query_latest_multi(&dbs, &src, &met))
            .await
            .map_err(|e| Error::Storage(format!("query_latest_uncached join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    fn query_latest_multi(
        dbs: &[shards::DbHandle],
        source_id: &str,
        metric: &str,
    ) -> Result<Option<DataPoint>, Error> {
        let mut best: Option<DataPoint> = None;
        for db in dbs {
            if let Some(Some(pt)) = db.with_read(|db_guard| {
                Self::query_latest_uncached_impl(db_guard, source_id, metric)
            })? {
                // `>=` ensures chronologically newer (and shard on ties) wins.
                if best.as_ref().is_none_or(|b| {
                    (timestamp_sort_key(pt.timestamp), pt.timestamp)
                        >= (timestamp_sort_key(b.timestamp), b.timestamp)
                }) {
                    best = Some(pt);
                }
            }
        }
        Ok(best)
    }

    #[allow(dead_code)]
    pub(crate) fn query_latest_uncached_impl(
        db: &Database,
        source_id: &str,
        metric: &str,
    ) -> Result<Option<DataPoint>, Error> {
        let read_txn = db.begin_read()?;
        let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
            return Ok(None);
        };
        let sec_latest = table
            .range((source_id, metric, i64::MIN)..=(source_id, metric, EPOCH_MS_THRESHOLD - 1))?
            .next_back()
            .map(|result| -> Result<DataPoint, Error> {
                let (_key, value) = result?;
                decode_datapoint(value.value())
            })
            .transpose()?;
        let ms_latest = table
            .range((source_id, metric, EPOCH_MS_THRESHOLD)..=(source_id, metric, i64::MAX))?
            .next_back()
            .map(|result| -> Result<DataPoint, Error> {
                let (_key, value) = result?;
                decode_datapoint(value.value())
            })
            .transpose()?;
        Ok(match (sec_latest, ms_latest) {
            (Some(s), Some(m)) => {
                if (timestamp_sort_key(m.timestamp), m.timestamp)
                    >= (timestamp_sort_key(s.timestamp), s.timestamp)
                {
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
}
impl TimeSeriesStore {
    /// Batch query the latest data point for multiple metrics of a source.
    ///
    /// Shares a single read transaction across all metrics, avoiding N separate
    /// transaction overhead. Results are returned as a `HashMap<metric_name, DataPoint>`.
    pub async fn query_latest_batch(
        &self,
        source_id: &str,
        metrics: &[&str],
    ) -> Result<std::collections::HashMap<String, DataPoint>, Error> {
        if metrics.is_empty() {
            return Ok(std::collections::HashMap::new());
        }

        let start = Instant::now();

        // Partition into cache hits and cache misses
        let mut results = std::collections::HashMap::with_capacity(metrics.len());
        let mut misses: Vec<&str> = Vec::new();

        for &metric in metrics {
            let cache_key = (source_id.to_string(), metric.to_string());
            if let Some(entry) = self.latest_cache.get(&cache_key)
                && entry.cached_at.elapsed() < self.cache_ttl
            {
                results.insert(metric.to_string(), entry.point.clone());
                continue;
            }
            misses.push(metric);
        }

        let cache_hits = results.len();

        // Batch query cache misses with a single read transaction.
        // [fake-async fix] the redb reads run on the blocking pool; the
        // cache updates stay async.
        if !misses.is_empty() {
            let dbs = self.all_dbs();
            let src = source_id.to_string();
            let miss_list: Vec<String> = misses.iter().map(|m| m.to_string()).collect();
            let from_db: std::collections::HashMap<String, DataPoint> =
                tokio::task::spawn_blocking(move || -> Result<_, Error> {
                    let mut found: std::collections::HashMap<String, DataPoint> =
                        std::collections::HashMap::new();
                    for db in &dbs {
                        db.with_read(|db_guard| -> Result<(), Error> {
                            let read_txn = db_guard.begin_read()?;
                            let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                                return Ok(());
                            };
                            for metric in &miss_list {
                                let sec_latest = table
                                    .range(
                                        (&*src, &**metric, i64::MIN)
                                            ..=(&*src, &**metric, EPOCH_MS_THRESHOLD - 1),
                                    )?
                                    .next_back()
                                    .map(|result| -> Result<DataPoint, Error> {
                                        let (_key, value) = result?;
                                        decode_datapoint(value.value())
                                    })
                                    .transpose()?;
                                let ms_latest = table
                                    .range(
                                        (&*src, &**metric, EPOCH_MS_THRESHOLD)
                                            ..=(&*src, &**metric, i64::MAX),
                                    )?
                                    .next_back()
                                    .map(|result| -> Result<DataPoint, Error> {
                                        let (_key, value) = result?;
                                        decode_datapoint(value.value())
                                    })
                                    .transpose()?;
                                let latest = match (sec_latest, ms_latest) {
                                    (Some(s), Some(m)) => {
                                        if (timestamp_sort_key(m.timestamp), m.timestamp)
                                            >= (timestamp_sort_key(s.timestamp), s.timestamp)
                                        {
                                            Some(m)
                                        } else {
                                            Some(s)
                                        }
                                    }
                                    (Some(s), None) => Some(s),
                                    (None, Some(m)) => Some(m),
                                    (None, None) => None,
                                };
                                if let Some(latest) = latest {
                                    found
                                        .entry(metric.clone())
                                        .and_modify(|cur| {
                                            if (
                                                timestamp_sort_key(latest.timestamp),
                                                latest.timestamp,
                                            ) >= (
                                                timestamp_sort_key(cur.timestamp),
                                                cur.timestamp,
                                            ) {
                                                *cur = latest.clone();
                                            }
                                        })
                                        .or_insert(latest);
                                }
                            }
                            Ok(())
                        })?;
                    }
                    Ok(found)
                })
                .await
                .map_err(|e| Error::Storage(format!("query_latest_batch join error: {}", e)))??;

            for (metric, latest) in from_db {
                self.update_cache(source_id, &metric, latest.clone()).await;
                results.insert(metric, latest);
            }
        }

        // Record stats
        let mut stats = self.stats.write().await;
        for _ in 0..cache_hits {
            stats.record_cache_hit();
        }
        for _ in 0..misses.len() {
            stats.record_cache_miss();
        }
        stats.record_read(start.elapsed());

        Ok(results)
    }
}
impl TimeSeriesStore {
    /// Delete data points in a time range.
    ///
    /// Deletes in batches of `DELETE_BATCH_SIZE` per write transaction so a
    /// huge backlog (e.g. first time enabling image_retention on a metric
    /// with millions of historical points) doesn't:
    ///   - hold a single write_txn open for minutes, starving other writers
    ///   - load every key into a Vec at once (~100 bytes/key → OOM risk)
    ///   - balloon redb's WAL
    ///
    /// Partial failure leaves an inconsistent state (some batches committed,
    /// some not), but deletion is idempotent — the next apply_retention pass
    /// picks up where this one left off.
    pub async fn delete_range(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
    ) -> Result<usize, Error> {
        let bands = dual_band_ranges(start, end);
        let dbs = self.dbs_for_range(start, end);
        let src = source_id.to_string();
        let met = metric.to_string();
        let total_count = tokio::task::spawn_blocking(move || -> Result<usize, Error> {
            const DELETE_BATCH_SIZE: usize = 1000;
            let mut total_count = 0usize;

            for db in dbs {
                for &(band_start, band_end) in &bands {
                    while let Some(batch_count) =
                        db.with_read(|db_guard| -> Result<usize, Error> {
                            let write_txn = db_guard.begin_write()?;
                            let has_ts = write_txn
                                .list_tables()?
                                .any(|h| redb::TableHandle::name(&h) == "timeseries");
                            if !has_ts {
                                drop(write_txn);
                                return Ok(0);
                            }
                            let mut batch_count = 0usize;
                            let series_empty_after;

                            {
                                let mut table = write_txn.open_table(TIMESERIES_TABLE)?;
                                let start_key = (src.as_str(), met.as_str(), band_start);
                                let end_key = (src.as_str(), met.as_str(), band_end);

                                let mut keys_batch: Vec<(String, String, i64)> =
                                    Vec::with_capacity(DELETE_BATCH_SIZE);
                                for result in table.range(start_key..=end_key)? {
                                    let (key_ref, _val_ref) = result?;
                                    let did: &str = key_ref.value().0;
                                    let met_k: &str = key_ref.value().1;
                                    let ts: i64 = key_ref.value().2;
                                    keys_batch.push((did.to_string(), met_k.to_string(), ts));
                                    if keys_batch.len() >= DELETE_BATCH_SIZE {
                                        break;
                                    }
                                }

                                if keys_batch.is_empty() {
                                    drop(table);
                                    drop(write_txn);
                                    return Ok(0);
                                }

                                for key in &keys_batch {
                                    table.remove((key.0.as_str(), key.1.as_str(), key.2))?;
                                    batch_count += 1;
                                }

                                series_empty_after = table
                                    .range(
                                        (src.as_str(), met.as_str(), i64::MIN)
                                            ..=(src.as_str(), met.as_str(), i64::MAX),
                                    )?
                                    .next()
                                    .is_none();
                            }

                            if series_empty_after
                                && write_txn
                                    .list_tables()?
                                    .any(|h| redb::TableHandle::name(&h) == "series_catalog")
                            {
                                let mut catalog = write_txn.open_table(SERIES_CATALOG_TABLE)?;
                                catalog.remove((src.as_str(), met.as_str()))?;
                            }

                            write_txn.commit()?;
                            Ok(batch_count)
                        })?
                    {
                        if batch_count == 0 {
                            break;
                        }
                        total_count += batch_count;

                        if batch_count < DELETE_BATCH_SIZE {
                            break;
                        }
                    }
                }
            }

            Ok(total_count)
        })
        .await
        .map_err(|e| Error::Storage(format!("delete_range join error: {}", e)))??;

        // Invalidate caches for this metric
        let cache_key = (source_id.to_string(), metric.to_string());
        self.latest_cache.invalidate(&cache_key);

        // If full metric deleted (full range), remove from metrics_info too
        if start == i64::MIN && end == i64::MAX {
            let metric_key = format!("{}:{}", source_id, metric);
            self.metrics_info.remove(&metric_key);
        }

        Ok(total_count)
    }
}
impl TimeSeriesStore {
    /// Every (source_id, metric) pair that has data across all DBs/shards, in O(#series)
    /// using `SERIES_CATALOG_TABLE` (backfilled once on legacy DBs).
    pub async fn list_series_scan(&self) -> Result<Vec<(String, String)>, Error> {
        let dbs = self.all_dbs();
        tokio::task::spawn_blocking(move || {
            let mut set = std::collections::BTreeSet::new();
            for db in &dbs {
                db.with_read(|db_guard| -> Result<(), Error> {
                    ensure_series_catalog_ready(db_guard)?;
                    let read_txn = db_guard.begin_read()?;
                    if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                        for result in cat.iter()? {
                            let (key, _) = result?;
                            let (source_id, metric) = key.value();
                            set.insert((source_id.to_string(), metric.to_string()));
                        }
                    }
                    Ok(())
                })?;
            }
            Ok(set.into_iter().collect())
        })
        .await
        .map_err(|e| Error::Storage(format!("list_series_scan join error: {}", e)))?
    }

    /// Get all metrics for a device.
    pub async fn list_metrics(&self, source_id: &str) -> Result<Vec<String>, Error> {
        let mut metrics = std::collections::HashSet::new();
        let prefix = format!("{}:", source_id);

        if self.index_rebuilt.load(Ordering::Acquire) {
            for entry in self.metrics_info.iter() {
                if let Some(metric) = entry.key().strip_prefix(&prefix) {
                    metrics.insert(metric.to_string());
                }
            }
        } else {
            let dbs = self.all_dbs();
            let sid_owned = source_id.to_string();
            let disk_metrics = tokio::task::spawn_blocking(
                move || -> Result<std::collections::HashSet<String>, Error> {
                    let mut found = std::collections::HashSet::new();
                    for db in &dbs {
                        db.with_read(|db_guard| -> Result<(), Error> {
                            ensure_series_catalog_ready(db_guard)?;
                            let read_txn = db_guard.begin_read()?;
                            if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                                for result in cat.range((sid_owned.as_str(), "")..)? {
                                    let (key, _) = result?;
                                    let (sid, metric) = key.value();
                                    if sid != sid_owned {
                                        break;
                                    }
                                    found.insert(metric.to_string());
                                }
                            }
                            Ok(())
                        })?;
                    }
                    Ok(found)
                },
            )
            .await
            .map_err(|e| Error::Storage(format!("list_metrics join error: {}", e)))??;

            metrics.extend(disk_metrics);
            for entry in self.metrics_info.iter() {
                if let Some(metric) = entry.key().strip_prefix(&prefix) {
                    metrics.insert(metric.to_string());
                }
            }
        }

        // Union buffered writes and latest_cache entries so newly defined metrics
        // are visible immediately before the 500ms background flush commits them.
        for metric in self.write_buffer.pending_metrics_for(source_id) {
            metrics.insert(metric);
        }
        for (entry_key, _) in self.latest_cache.iter() {
            if entry_key.0 == source_id {
                metrics.insert(entry_key.1.clone());
            }
        }

        let mut list: Vec<String> = metrics.into_iter().collect();
        list.sort();
        Ok(list)
    }
}
impl TimeSeriesStore {
    fn merge_pending_grouped(
        &self,
        grouped: &mut std::collections::HashMap<String, std::collections::HashSet<String>>,
    ) {
        for (source_id, metric) in self.write_buffer.pending_metrics_all() {
            grouped.entry(source_id).or_default().insert(metric);
        }
        for (entry_key, _) in self.latest_cache.iter() {
            grouped
                .entry(entry_key.0.clone())
                .or_default()
                .insert(entry_key.1.clone());
        }
    }

    /// Get all metrics for ALL sources in a single table scan.
    /// Returns a map of source_id → set of metric names.
    /// Much faster than calling list_metrics() per source when you need all sources.
    pub async fn list_all_metrics_grouped(
        &self,
    ) -> Result<std::collections::HashMap<String, std::collections::HashSet<String>>, Error> {
        // Fast path helper: only valid AFTER `index_rebuilt` has been set.
        let collect_from_index = || {
            let mut grouped: std::collections::HashMap<String, std::collections::HashSet<String>> =
                std::collections::HashMap::new();

            for entry in self.metrics_info.iter() {
                let key = entry.key();
                // metrics_info key format: "{source_part}:{metric}"
                // where source_part = "{type}:{id}" (e.g. "device:camera01").
                // Split at the SECOND colon to correctly separate source_part from metric.
                let colon_positions: Vec<usize> = key
                    .char_indices()
                    .filter_map(|(i, c)| if c == ':' { Some(i) } else { None })
                    .collect();
                if colon_positions.len() >= 2 {
                    let second_colon = colon_positions[1];
                    let source_id = &key[..second_colon];
                    let metric = &key[second_colon + 1..];
                    grouped
                        .entry(source_id.to_string())
                        .or_default()
                        .insert(metric.to_string());
                }
            }

            self.merge_pending_grouped(&mut grouped);
            grouped
        };

        // Fast path: only trust metrics_info as complete AFTER a full cold-start
        // skip-scan has populated all historical keys from redb (`index_rebuilt`).
        if self.index_rebuilt.load(Ordering::Acquire) {
            return Ok(collect_from_index());
        }

        // Single-flight guard: serialize cold-start rebuilds so concurrent callers
        // on a multi-GB telemetry.redb do not spawn redundant parallel table scans.
        let _rebuild_guard = self.index_rebuild_lock.lock().await;
        if self.index_rebuilt.load(Ordering::Acquire) {
            return Ok(collect_from_index());
        }

        // Cold-start fallback: full index not yet rebuilt since process start.
        // Use B-tree skip-scan over distinct (source_id, metric) pairs instead of
        // scanning every telemetry row in redb.
        tracing::info!(
            "list_all_metrics_grouped: cold start, rebuilding metrics index from database"
        );

        let dbs = self.all_dbs();
        let (mut grouped, metric_last_ts): (
            std::collections::HashMap<String, std::collections::HashSet<String>>,
            std::collections::HashMap<String, i64>,
        ) = tokio::task::spawn_blocking(move || -> Result<_, Error> {
            let mut grouped: std::collections::HashMap<String, std::collections::HashSet<String>> =
                std::collections::HashMap::new();
            let mut metric_last_ts: std::collections::HashMap<String, i64> =
                std::collections::HashMap::new();

            for db in &dbs {
                db.with_read(|db_guard| -> Result<(), Error> {
                    ensure_series_catalog_ready(db_guard)?;
                    let read_txn = db_guard.begin_read()?;
                    if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                        for result in cat.iter()? {
                            let (key, val) = result?;
                            let (sid, metric) = key.value();
                            let last_ts = val.value();
                            grouped
                                .entry(sid.to_string())
                                .or_default()
                                .insert(metric.to_string());
                            metric_last_ts
                                .entry(format!("{}:{}", sid, metric))
                                .and_modify(|cur| {
                                    if (timestamp_sort_key(last_ts), last_ts)
                                        >= (timestamp_sort_key(*cur), *cur)
                                    {
                                        *cur = last_ts;
                                    }
                                })
                                .or_insert(last_ts);
                        }
                    }
                    Ok(())
                })?;
            }
            Ok((grouped, metric_last_ts))
        })
        .await
        .map_err(|e| Error::Storage(format!("list_all_metrics_grouped join error: {}", e)))??;

        // Populate metrics_info for the fast path (unknown counts → 0), preserving any
        // fresher writes that occurred concurrently while scanning.
        for (metric_key, last_update) in metric_last_ts {
            self.metrics_info
                .entry(metric_key)
                .and_modify(|info| {
                    if (timestamp_sort_key(last_update), last_update)
                        > (timestamp_sort_key(info.last_update), info.last_update)
                    {
                        info.last_update = last_update;
                    }
                })
                .or_insert_with(|| MetricInfo {
                    last_update,
                    point_count: 0,
                });
        }
        // Also merge any metrics flushed concurrently during the scan into `grouped`.
        for entry in self.metrics_info.iter() {
            let key = entry.key();
            let colon_positions: Vec<usize> = key
                .char_indices()
                .filter_map(|(i, c)| if c == ':' { Some(i) } else { None })
                .collect();
            if colon_positions.len() >= 2 {
                let second_colon = colon_positions[1];
                let source_id = &key[..second_colon];
                let metric = &key[second_colon + 1..];
                grouped
                    .entry(source_id.to_string())
                    .or_default()
                    .insert(metric.to_string());
            }
        }

        tracing::info!(
            "list_all_metrics_grouped: rebuilt index with {} source groups",
            grouped.len()
        );

        self.metrics_initialized.store(true, Ordering::Release);
        self.index_rebuilt.store(true, Ordering::Release);

        self.merge_pending_grouped(&mut grouped);
        Ok(grouped)
    }
}
impl TimeSeriesStore {
    /// Delete all data for a specific metric.
    pub async fn delete_metric(&self, source_id: &str, metric: &str) -> Result<usize, Error> {
        self.delete_range(source_id, metric, i64::MIN, i64::MAX)
            .await
    }
}
impl TimeSeriesStore {
    pub async fn query_range_bucketed(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        target_count: usize,
    ) -> Result<TimeSeriesResult, Error> {
        let dbs = self.dbs_for_range(start, end);
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            Self::query_range_bucketed_multi(&dbs, &src, &met, start, end, target_count)
        })
        .await
        .map_err(|e| Error::Storage(format!("query_range_bucketed join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    fn query_range_bucketed_multi(
        dbs: &[shards::DbHandle],
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        target_count: usize,
    ) -> Result<TimeSeriesResult, Error> {
        let is_epoch = start >= EPOCH_SEC_MIN || end >= EPOCH_SEC_MIN;
        let bucket_range_start = if is_epoch {
            timestamp_to_secs(start)
        } else {
            start
        };
        let bucket_range_end = if is_epoch {
            timestamp_to_secs(end)
        } else {
            end
        };
        let range = bucket_range_end.saturating_sub(bucket_range_start);
        if range < 0 || (range == 0 && !is_epoch) || target_count == 0 {
            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points: Vec::new(),
                total_count: None,
            });
        }

        let bands = dual_band_ranges(start, end);

        let mut total_count = 0usize;
        for db in dbs {
            db.with_read(|db_guard| -> Result<(), Error> {
                let read_txn = db_guard.begin_read()?;
                let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                    return Ok(());
                };
                for &(band_start, band_end) in &bands {
                    let start_key = (source_id, metric, band_start);
                    let end_key = (source_id, metric, band_end);
                    for result in table.range(start_key..=end_key)? {
                        let _ = result?;
                        total_count += 1;
                    }
                }
                Ok(())
            })?;
        }

        if total_count == 0 {
            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points: Vec::new(),
                total_count: None,
            });
        }

        if total_count <= target_count {
            let mut merged: std::collections::BTreeMap<(i64, i64), DataPoint> =
                std::collections::BTreeMap::new();
            for db in dbs {
                db.with_read(|db_guard| -> Result<(), Error> {
                    let read_txn = db_guard.begin_read()?;
                    let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                        return Ok(());
                    };
                    for &(band_start, band_end) in &bands {
                        let start_key = (source_id, metric, band_start);
                        let end_key = (source_id, metric, band_end);
                        for result in table.range(start_key..=end_key)? {
                            let (_key, value) = result?;
                            match decode_datapoint(value.value()) {
                                Ok(point) => {
                                    merged.insert(
                                        (timestamp_sort_key(point.timestamp), point.timestamp),
                                        point,
                                    );
                                }
                                Err(e) => {
                                    tracing::warn!("query_range_bucketed: deserialize error: {}", e)
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            let points: Vec<DataPoint> = merged.into_values().collect();
            let exact = points.len();
            return Ok(TimeSeriesResult {
                source_id: source_id.to_string(),
                metric: metric.to_string(),
                points,
                total_count: Some(exact),
            });
        }

        let effective_range = range.max(1);
        let raw_bucket = (effective_range as f64 / target_count as f64).ceil() as i64;
        let bucket_size = snap_bucket_size(raw_bucket);
        let aligned_start = (bucket_range_start / bucket_size) * bucket_size;
        let actual_buckets =
            ((bucket_range_end - aligned_start) as f64 / bucket_size as f64).ceil() as usize;
        let actual_buckets = actual_buckets.max(1);
        let mut buckets: Vec<Option<DataPoint>> = vec![None; actual_buckets];

        for db in dbs {
            db.with_read(|db_guard| -> Result<(), Error> {
                let read_txn = db_guard.begin_read()?;
                let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                    return Ok(());
                };
                for &(band_start, band_end) in &bands {
                    let start_key = (source_id, metric, band_start);
                    let end_key = (source_id, metric, band_end);
                    for result in table.range(start_key..=end_key)? {
                        let (key, value) = result?;
                        let (_, _, raw_ts) = key.value();
                        let bucket_ts = if is_epoch {
                            timestamp_to_secs(raw_ts)
                        } else {
                            raw_ts
                        };
                        let offset = bucket_ts.saturating_sub(aligned_start);
                        let idx = if bucket_size > 0 {
                            (offset / bucket_size) as usize
                        } else {
                            0
                        };
                        let idx = idx.min(actual_buckets - 1);
                        match decode_datapoint(value.value()) {
                            Ok(point) => {
                                if buckets[idx].as_ref().is_none_or(|cur| {
                                    (timestamp_sort_key(point.timestamp), point.timestamp)
                                        >= (timestamp_sort_key(cur.timestamp), cur.timestamp)
                                }) {
                                    buckets[idx] = Some(point);
                                }
                            }
                            Err(e) => {
                                tracing::warn!("query_range_bucketed: deserialize error: {}", e)
                            }
                        }
                    }
                }
                Ok(())
            })?;
        }

        let points: Vec<DataPoint> = buckets.into_iter().flatten().collect();
        Ok(TimeSeriesResult {
            source_id: source_id.to_string(),
            metric: metric.to_string(),
            points,
            total_count: Some(total_count),
        })
    }
}

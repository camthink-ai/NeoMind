//! `aggregation` — split from the former timeseries.rs monolith.

use super::*;

impl TimeSeriesStore {
    /// Aggregate data over a time range using streaming fold (no Vec materialization).
    ///
    /// Accumulates count, sum, min, max in a single pass over the redb range scan,
    /// keeping only O(1) intermediate state instead of O(n).
    pub async fn aggregate_range(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
    ) -> Result<AggregateResult, Error> {
        // [fake-async fix] see query_range — dashboard aggregate reads were
        // blocking a tokio worker per call.
        let dbs = self.dbs_for_range(start, end);
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            Self::aggregate_range_multi(&dbs, &src, &met, start, end)
        })
        .await
        .map_err(|e| Error::Storage(format!("aggregate_range join error: {}", e)))?
    }
}
impl TimeSeriesStore {
    fn aggregate_range_multi(
        dbs: &[shards::DbHandle],
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
    ) -> Result<AggregateResult, Error> {
        let mut count: u64 = 0;
        let mut sum: f64 = 0.0;
        let mut min_val: f64 = f64::INFINITY;
        let mut max_val: f64 = f64::NEG_INFINITY;
        let mut has_numeric = false;
        let mut first_entry: Option<(i64, serde_json::Value)> = None;
        let mut last_entry: Option<(i64, serde_json::Value)> = None;

        let bands = dual_band_ranges(start, end);
        if dbs.len() <= 1 {
            if let Some(db) = dbs.first() {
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
                            let point = match decode_datapoint(value.value()) {
                                Ok(p) => p,
                                Err(e) => {
                                    tracing::warn!(
                                        "aggregate_range: failed to deserialize data point: {}",
                                        e
                                    );
                                    continue;
                                }
                            };
                            count += 1;
                            let pt_key = (timestamp_sort_key(point.timestamp), point.timestamp);
                            if first_entry
                                .as_ref()
                                .is_none_or(|(ts, _)| pt_key < (timestamp_sort_key(*ts), *ts))
                            {
                                first_entry = Some((point.timestamp, point.value.clone()));
                            }
                            if last_entry
                                .as_ref()
                                .is_none_or(|(ts, _)| pt_key >= (timestamp_sort_key(*ts), *ts))
                            {
                                last_entry = Some((point.timestamp, point.value.clone()));
                            }
                            if let Some(n) = point.value.as_f64() {
                                sum += n;
                                min_val = min_val.min(n);
                                max_val = max_val.max(n);
                                has_numeric = true;
                            }
                        }
                    }
                    Ok(())
                })?;
            }
        } else {
            // Bounded-memory chunked k-way merge across legacy + shards and both
            // timestamp bands so overlapping raw timestamps are deduplicated
            // (latest DB wins) while seconds/ms points interleave chronologically.
            use std::cmp::Reverse;
            use std::collections::{BinaryHeap, VecDeque};

            const CHUNK: usize = 1024;
            struct DbCursor {
                db_idx: usize,
                next_start: i64,
                band_end: i64,
                exhausted: bool,
                buf: VecDeque<DataPoint>,
            }
            let mut cursors: Vec<DbCursor> = Vec::with_capacity(dbs.len() * bands.len());
            for db_idx in 0..dbs.len() {
                for &(band_start, band_end) in &bands {
                    cursors.push(DbCursor {
                        db_idx,
                        next_start: band_start,
                        band_end,
                        exhausted: false,
                        buf: VecDeque::new(),
                    });
                }
            }

            let refill = |cur: &mut DbCursor| -> Result<(), Error> {
                if cur.exhausted || cur.next_start > cur.band_end {
                    cur.exhausted = true;
                    return Ok(());
                }
                let start_k = cur.next_start;
                let end_k = cur.band_end;
                let got =
                    dbs[cur.db_idx].with_read(|db_guard| -> Result<Vec<DataPoint>, Error> {
                        let read_txn = db_guard.begin_read()?;
                        let Some(table) = Self::open_ts_table_ro(&read_txn)? else {
                            return Ok(Vec::new());
                        };
                        let mut pts = Vec::with_capacity(CHUNK);
                        for res in table
                            .range((source_id, metric, start_k)..=(source_id, metric, end_k))?
                        {
                            let (_k, v) = res?;
                            match decode_datapoint(v.value()) {
                                Ok(pt) => pts.push(pt),
                                Err(e) => tracing::warn!(
                                    "aggregate_range: failed to deserialize data point: {}",
                                    e
                                ),
                            }
                            if pts.len() >= CHUNK {
                                break;
                            }
                        }
                        Ok(pts)
                    })?;
                match got {
                    Some(pts) if !pts.is_empty() => {
                        let last_ts = pts.last().map(|p| p.timestamp).unwrap_or(end_k);
                        if pts.len() < CHUNK || last_ts >= end_k {
                            cur.exhausted = true;
                        } else {
                            cur.next_start = last_ts + 1;
                        }
                        cur.buf.extend(pts);
                    }
                    _ => cur.exhausted = true,
                }
                Ok(())
            };

            let mut heap: BinaryHeap<(Reverse<(i64, i64)>, usize, usize)> = BinaryHeap::new();
            for (cur_idx, cur) in cursors.iter_mut().enumerate() {
                refill(cur)?;
                if let Some(front) = cur.buf.front() {
                    heap.push((
                        Reverse((timestamp_sort_key(front.timestamp), front.timestamp)),
                        cur.db_idx,
                        cur_idx,
                    ));
                }
            }

            let mut pending_key: Option<(i64, i64)> = None;
            let mut pending_pt: Option<DataPoint> = None;
            let mut fold_point = |point: DataPoint| {
                count += 1;
                let pt_key = (timestamp_sort_key(point.timestamp), point.timestamp);
                if first_entry
                    .as_ref()
                    .is_none_or(|(ts, _)| pt_key < (timestamp_sort_key(*ts), *ts))
                {
                    first_entry = Some((point.timestamp, point.value.clone()));
                }
                if last_entry
                    .as_ref()
                    .is_none_or(|(ts, _)| pt_key >= (timestamp_sort_key(*ts), *ts))
                {
                    last_entry = Some((point.timestamp, point.value.clone()));
                }
                if let Some(n) = point.value.as_f64() {
                    sum += n;
                    min_val = min_val.min(n);
                    max_val = max_val.max(n);
                    has_numeric = true;
                }
            };

            while let Some((Reverse(sort_pair), _db_idx, cur_idx)) = heap.pop() {
                let pt = cursors[cur_idx]
                    .buf
                    .pop_front()
                    .expect("non-empty cursor buffer");
                if cursors[cur_idx].buf.is_empty() && !cursors[cur_idx].exhausted {
                    refill(&mut cursors[cur_idx])?;
                }
                if let Some(next) = cursors[cur_idx].buf.front() {
                    heap.push((
                        Reverse((timestamp_sort_key(next.timestamp), next.timestamp)),
                        cursors[cur_idx].db_idx,
                        cur_idx,
                    ));
                }

                if pending_key == Some(sort_pair) {
                    // Heap pops smallest `(sort_key, raw_ts)` first, and on ties
                    // pops largest `db_idx` (newest shard) first — keep that winning point.
                    continue;
                }
                if let Some(prev) = pending_pt.take() {
                    fold_point(prev);
                }
                pending_key = Some(sort_pair);
                pending_pt = Some(pt);
            }
            if let Some(last) = pending_pt.take() {
                fold_point(last);
            }
        }

        Ok(AggregateResult {
            count,
            sum: if has_numeric { Some(sum) } else { None },
            min: if has_numeric { Some(min_val) } else { None },
            max: if has_numeric { Some(max_val) } else { None },
            first_value: first_entry.map(|(_, v)| v),
            last_value: last_entry.map(|(_, v)| v),
        })
    }
}
impl TimeSeriesStore {
    /// Query data points aggregated into time buckets.
    pub async fn query_aggregated(
        &self,
        source_id: &str,
        metric: &str,
        start: i64,
        end: i64,
        bucket_size_secs: i64,
    ) -> Result<Vec<TimeSeriesBucket>, Error> {
        // Guard against divide-by-zero panic. Integer division by zero aborts
        // the process; bubble up as a user-facing error instead.
        if bucket_size_secs <= 0 {
            return Err(Error::InvalidInput(format!(
                "bucket_size_secs must be positive (got {})",
                bucket_size_secs
            )));
        }

        let result = self
            .query_range(source_id, metric, start, end, None)
            .await?;

        let mut buckets: std::collections::HashMap<i64, TimeSeriesBucket> =
            std::collections::HashMap::new();

        for point in result.points {
            let ts_secs = timestamp_to_secs(point.timestamp);
            let bucket_key = (ts_secs / bucket_size_secs) * bucket_size_secs;
            let bucket_end = bucket_key + bucket_size_secs;
            buckets
                .entry(bucket_key)
                .or_insert_with(|| TimeSeriesBucket::new(bucket_key, bucket_end))
                .add(&point.value);
        }

        let mut bucket_list: Vec<_> = buckets.into_values().collect();
        bucket_list.sort_by_key(|b| b.start);

        Ok(bucket_list)
    }
}
/// Snap a raw bucket size (seconds) up to the nearest "nice" aligned interval.
/// This keeps bucket boundaries stable across refreshes.
pub(crate) fn snap_bucket_size(raw_secs: i64) -> i64 {
    const NICE: &[i64] = &[
        30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 10800, 21600, 43200, 86400,
    ];
    for &n in NICE {
        if n >= raw_secs {
            return n;
        }
    }
    // For very large ranges, round up to nearest hour.
    ((raw_secs + 3599) / 3600) * 3600
}

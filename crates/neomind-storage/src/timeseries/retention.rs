//! `retention` — split from the former timeseries.rs monolith.

use redb::ReadableTableMetadata;

use super::*;

impl TimeSeriesStore {
    async fn resolve_effective_retention_hours(
        &self,
        policy: &RetentionPolicy,
        source_id: &str,
        metric: &str,
        cache: &mut std::collections::HashMap<(String, String), Option<u64>>,
    ) -> Option<u64> {
        let key = (source_id.to_string(), metric.to_string());
        if let Some(&cached) = cache.get(&key) {
            return cached;
        }
        let device_type = "";
        let explicit_hours = policy.get_retention_hours(device_type, metric);
        let effective = if source_id.starts_with("system:") {
            policy.system_metrics_retention_hours
        } else if explicit_hours == policy.default_hours {
            let use_image = match policy.image_retention_hours {
                Some(img_hours) if Some(img_hours) != explicit_hours => self
                    .recent_samples_look_like_images(source_id, metric)
                    .await
                    .unwrap_or(false),
                _ => false,
            };
            if use_image {
                policy.image_retention_hours
            } else {
                explicit_hours
            }
        } else {
            explicit_hours
        };
        cache.insert(key, effective);
        effective
    }

    fn cutoff_for_hours(now: i64, hours: u64) -> Option<i64> {
        let cutoff = if hours == 0 {
            now
        } else {
            let secs = i64::try_from(hours).ok()?.checked_mul(3600)?;
            now.saturating_sub(secs)
        };
        (hours == 0 || cutoff < now).then_some(cutoff)
    }

    /// Apply retention policy and clean up old data in `O(#series)` using
    /// `SERIES_CATALOG_TABLE` and `O(1)` whole-shard unlink for expired closed weeks.
    pub async fn apply_retention(&self) -> Result<RetentionPolicyCleanupResult, Error> {
        if self
            .retention_in_progress
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            tracing::debug!("apply_retention: another run is in progress, skipping");
            return Ok(RetentionPolicyCleanupResult {
                points_removed: 0,
                metrics_cleaned: Vec::new(),
            });
        }

        struct RetentionGuard<'a>(&'a AtomicBool);
        impl Drop for RetentionGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _guard = RetentionGuard(&self.retention_in_progress);

        let policy = self.retention_policy.read().await.clone();
        let now = Utc::now().timestamp();
        let mut total_removed: u64 = 0;
        let mut in_place_removed: u64 = 0;
        let mut metrics_cleaned: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut retention_hours_cache: std::collections::HashMap<(String, String), Option<u64>> =
            std::collections::HashMap::new();

        // Phase 1: O(1) whole-shard eviction for closed historical weeks where every
        // series present in that shard has fully aged past `shard_end_ts`.
        if let Some(ref sm) = self.shards {
            let current_week = WeekKey::current_utc();
            let closed_weeks = sm.closed_weeks_before(current_week);

            let mut dropped_series: std::collections::HashSet<(String, String)> =
                std::collections::HashSet::new();
            for wk in closed_weeks {
                let Some((_start_ts, shard_end_ts)) = wk.bounds() else {
                    continue;
                };
                let Some(shard_handle) = sm.open_known(wk)? else {
                    continue;
                };
                let shard_series: Vec<(String, String)> =
                    tokio::task::spawn_blocking(move || -> Result<Vec<(String, String)>, Error> {
                        Ok(shard_handle
                            .with_read(|db_guard| -> Result<Vec<(String, String)>, Error> {
                                ensure_series_catalog_ready(db_guard)?;
                                let read_txn = db_guard.begin_read()?;
                                let mut list = Vec::new();
                                if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                                    for res in cat.iter()? {
                                        let (k, _) = res?;
                                        let (sid, met) = k.value();
                                        list.push((sid.to_string(), met.to_string()));
                                    }
                                }
                                Ok(list)
                            })?
                            .unwrap_or_default())
                    })
                    .await
                    .map_err(|e| Error::Storage(format!("shard retention probe error: {e}")))??;

                let mut all_expired = true;
                for (src, met) in &shard_series {
                    let Some(hours) = self
                        .resolve_effective_retention_hours(
                            &policy,
                            src,
                            met,
                            &mut retention_hours_cache,
                        )
                        .await
                    else {
                        all_expired = false;
                        break;
                    };
                    let Some(cutoff) = Self::cutoff_for_hours(now, hours) else {
                        all_expired = false;
                        break;
                    };
                    if cutoff <= shard_end_ts {
                        all_expired = false;
                        break;
                    }
                }

                if all_expired {
                    let sm_clone = Arc::clone(sm);
                    let cache_snapshot = retention_hours_cache.clone();
                    let policy_snapshot = policy.clone();
                    let dropped = tokio::task::spawn_blocking(
                        move || -> Result<Option<(Vec<(String, String)>, u64)>, Error> {
                            sm_clone.try_drop_shard_if(wk, |db_guard| {
                                ensure_series_catalog_ready(db_guard)?;
                                let read_txn = db_guard.begin_read()?;
                                let mut live_series = Vec::new();
                                if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                                    for res in cat.iter()? {
                                        let (k, _) = res?;
                                        let (sid, met) = k.value();
                                        live_series.push((sid.to_string(), met.to_string()));
                                    }
                                }
                                let point_count = match read_txn.open_table(TIMESERIES_TABLE) {
                                    Ok(t) => t.len()?,
                                    Err(redb::TableError::TableDoesNotExist(_)) => 0,
                                    Err(e) => {
                                        return Err(Error::Storage(format!(
                                            "Failed to open table: {e}"
                                        )));
                                    }
                                };
                                // Refuse dropping if points exist without catalog entries
                                if point_count > 0 && live_series.is_empty() {
                                    return Ok(None);
                                }
                                for (src, met) in &live_series {
                                    let hours_opt =
                                        match cache_snapshot.get(&(src.clone(), met.clone())) {
                                            Some(cached) => *cached,
                                            None => {
                                                // Newly arrived series during TOCTOU window: only drop
                                                // if synchronous policy unequivocally expires it.
                                                if policy_snapshot.image_retention_hours.is_some()
                                                    && !src.starts_with("system:")
                                                {
                                                    return Ok(None);
                                                }
                                                if src.starts_with("system:") {
                                                    policy_snapshot.system_metrics_retention_hours
                                                } else {
                                                    policy_snapshot.get_retention_hours("", met)
                                                }
                                            }
                                        };
                                    let Some(hours) = hours_opt else {
                                        return Ok(None);
                                    };
                                    let Some(cutoff) = Self::cutoff_for_hours(now, hours) else {
                                        return Ok(None);
                                    };
                                    if cutoff <= shard_end_ts {
                                        return Ok(None);
                                    }
                                }
                                drop(read_txn);
                                Ok(Some((live_series, point_count)))
                            })
                        },
                    )
                    .await
                    .map_err(|e| Error::Storage(format!("shard drop join error: {e}")))??;

                    if let Some((dropped_list, point_count)) = dropped {
                        total_removed += point_count;
                        for (src, met) in dropped_list {
                            metrics_cleaned.insert(format!("{}:{}", src, met));
                            self.latest_cache.invalidate(&(src.clone(), met.clone()));
                            dropped_series.insert((src, met));
                        }
                        tracing::info!(
                            category = "storage",
                            shard = %wk.filename(),
                            points_removed = point_count,
                            "Dropped expired weekly telemetry shard"
                        );
                    }
                }
            }

            for (src, met) in dropped_series {
                if !self.has_any_point(&src, &met).await {
                    self.metrics_info.remove(&format!("{}:{}", src, met));
                }
            }
        }

        // Phase 2: O(#series) catalog scan across legacy DB + remaining active/partially-expired shards.
        let dbs = self.all_dbs();
        let metric_pairs: std::collections::BTreeSet<(String, String)> =
            tokio::task::spawn_blocking(move || -> crate::Result<_> {
                let mut pairs: std::collections::BTreeSet<(String, String)> =
                    std::collections::BTreeSet::new();
                for db in &dbs {
                    db.with_read(|db_guard| -> Result<(), Error> {
                        ensure_series_catalog_ready(db_guard)?;
                        let read_txn = db_guard.begin_read()?;
                        if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                            for result in cat.iter()? {
                                let (key, _) = result?;
                                let (source_id, metric) = key.value();
                                pairs.insert((source_id.to_string(), metric.to_string()));
                            }
                        }
                        Ok(())
                    })?;
                }
                Ok(pairs)
            })
            .await
            .map_err(|e| Error::Storage(format!("retention scan join error: {}", e)))??;

        for (source_id, metric) in &metric_pairs {
            let metric_key = format!("{}:{}", source_id, metric);
            if let Some(hours) = self
                .resolve_effective_retention_hours(
                    &policy,
                    source_id,
                    metric,
                    &mut retention_hours_cache,
                )
                .await
                && let Some(cutoff) = Self::cutoff_for_hours(now, hours)
            {
                let removed = self
                    .delete_range(source_id, metric, i64::MIN, cutoff)
                    .await?;
                if removed > 0 {
                    let removed_u64 = removed as u64;
                    total_removed += removed_u64;
                    in_place_removed += removed_u64;
                    metrics_cleaned.insert(metric_key.clone());
                    if !self.has_any_point(source_id, metric).await {
                        self.metrics_info.remove(&metric_key);
                    }
                }
            }
        }

        // Update stats
        {
            let mut stats = self.stats.write().await;
            stats.cleanup_points_removed += total_removed;
            stats.last_cleanup_timestamp = Some(now);
        }

        const AUTO_COMPACT_MIN_REMOVED: u64 = 10_000;
        if in_place_removed >= AUTO_COMPACT_MIN_REMOVED
            && let Err(e) = self.compact().await
        {
            tracing::warn!(
                category = "storage",
                points_removed = in_place_removed,
                error = %e,
                "Post-retention telemetry compaction failed"
            );
        }

        Ok(RetentionPolicyCleanupResult {
            points_removed: total_removed,
            metrics_cleaned: metrics_cleaned.into_iter().collect(),
        })
    }

    /// Enforce an on-disk telemetry storage cap by dropping the oldest closed
    /// weekly shards (`< current UTC ISO week`) in `O(1)` file unlinks.
    ///
    /// Never drops the active current-week shard or the legacy single-file DB,
    /// avoiding destructive loss of live data and heavy in-place compaction
    /// wear on edge eMMC flash.
    pub async fn enforce_storage_quota(
        &self,
        max_bytes: u64,
    ) -> Result<QuotaEvictionResult, Error> {
        if self
            .retention_in_progress
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::Acquire,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            tracing::debug!("enforce_storage_quota: another cleanup run is in progress, skipping");
            return Ok(QuotaEvictionResult {
                remaining_bytes: self.storage_stats().total_bytes,
                ..Default::default()
            });
        }

        struct RetentionGuard<'a>(&'a AtomicBool);
        impl Drop for RetentionGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _guard = RetentionGuard(&self.retention_in_progress);

        let mut remaining = self.storage_stats().total_bytes;
        if remaining <= max_bytes {
            return Ok(QuotaEvictionResult {
                remaining_bytes: remaining,
                ..Default::default()
            });
        }

        let mut shards_dropped = 0usize;
        let mut bytes_reclaimed = 0u64;
        let mut points_removed = 0u64;
        let mut dropped_series: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();

        if let Some(ref sm) = self.shards {
            let candidates = sm.closed_shards_with_sizes(WeekKey::current_utc());
            for (wk, shard_bytes) in candidates {
                if remaining <= max_bytes {
                    break;
                }
                let sm_clone = Arc::clone(sm);
                let dropped = tokio::task::spawn_blocking(
                    move || -> Result<Option<(Vec<(String, String)>, u64)>, Error> {
                        sm_clone.try_drop_shard_if(wk, |db_guard| {
                            ensure_series_catalog_ready(db_guard)?;
                            let read_txn = db_guard.begin_read()?;
                            let mut live_series = Vec::new();
                            if let Ok(cat) = read_txn.open_table(SERIES_CATALOG_TABLE) {
                                for res in cat.iter()? {
                                    let (k, _) = res?;
                                    let (sid, met) = k.value();
                                    live_series.push((sid.to_string(), met.to_string()));
                                }
                            }
                            let point_count = match read_txn.open_table(TIMESERIES_TABLE) {
                                Ok(t) => t.len()?,
                                Err(redb::TableError::TableDoesNotExist(_)) => 0,
                                Err(e) => {
                                    return Err(Error::Storage(format!(
                                        "Failed to open table: {e}"
                                    )));
                                }
                            };
                            drop(read_txn);
                            Ok(Some((live_series, point_count)))
                        })
                    },
                )
                .await
                .map_err(|e| Error::Storage(format!("quota shard drop join error: {e}")))??;

                if let Some((dropped_list, point_count)) = dropped {
                    shards_dropped += 1;
                    bytes_reclaimed = bytes_reclaimed.saturating_add(shard_bytes);
                    points_removed = points_removed.saturating_add(point_count);
                    remaining = remaining.saturating_sub(shard_bytes);
                    for (src, met) in dropped_list {
                        self.latest_cache.invalidate(&(src.clone(), met.clone()));
                        dropped_series.insert((src, met));
                    }
                    tracing::info!(
                        category = "storage",
                        shard = %wk.filename(),
                        bytes_reclaimed = shard_bytes,
                        points_removed = point_count,
                        "Dropped oldest closed telemetry shard to enforce storage quota"
                    );
                }
            }

            for (src, met) in dropped_series {
                if !self.has_any_point(&src, &met).await {
                    self.metrics_info.remove(&format!("{}:{}", src, met));
                }
            }
        }

        if points_removed > 0 {
            let now = Utc::now().timestamp();
            let mut stats = self.stats.write().await;
            stats.cleanup_points_removed += points_removed;
            stats.last_cleanup_timestamp = Some(now);
        }

        remaining = self.storage_stats().total_bytes;
        if remaining > max_bytes {
            tracing::warn!(
                category = "storage",
                remaining_bytes = remaining,
                max_bytes,
                shards_dropped,
                "Telemetry storage still exceeds quota after dropping all closed weekly shards; active week and legacy DB preserved"
            );
        }

        Ok(QuotaEvictionResult {
            shards_dropped,
            bytes_reclaimed,
            points_removed,
            remaining_bytes: remaining,
        })
    }
}
impl TimeSeriesStore {
    /// Query data points with uniform time-bucket downsampling.
    ///
    /// Scans the time range in a single forward pass, divides it into `target_count`
    /// equal-sized time buckets, and returns the **newest** (last) point from each
    /// non-empty bucket.  This guarantees even temporal coverage regardless of how
    /// many raw points exist — perfect for chart rendering.
    ///
    /// If total points ≤ target_count, returns all points without bucketing.
    /// Cheap existence probe: does (source, metric) have at least one point?
    /// Whether the series' recent samples are (strict) majority image
    /// payloads. `None` when nothing is readable.
    async fn recent_samples_look_like_images(&self, source_id: &str, metric: &str) -> Option<bool> {
        const SAMPLES: usize = 16;
        // BOUNDED reverse probe: query_range_rev (even with a limit) scans
        // the whole range for an exact total_count — O(series) per metric
        // per cycle on camera deployments. query_latest_samples BREAKS the
        // reverse iteration after SAMPLES keys: O(SAMPLES) regardless of
        // series size.
        let points = self
            .query_latest_samples(source_id, metric, SAMPLES)
            .await
            .ok()?;
        if points.is_empty() {
            return None;
        }
        let recent: Vec<_> = points.iter().take(SAMPLES).collect();
        let image_count = recent
            .iter()
            .filter(|p| value_looks_like_image(&p.value))
            .count();
        Some(image_count * 2 > recent.len())
    }

    async fn has_any_point(&self, source_id: &str, metric: &str) -> bool {
        let dbs = self.all_dbs();
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            for db in dbs {
                if let Ok(Some(true)) = db.with_read(|db_guard| -> Result<bool, Error> {
                    let read_txn = db_guard.begin_read()?;
                    let Ok(table) = read_txn.open_table(TIMESERIES_TABLE) else {
                        return Ok(false);
                    };
                    let mut range = table.range(
                        (src.as_str(), met.as_str(), i64::MIN)
                            ..=(src.as_str(), met.as_str(), i64::MAX),
                    )?;
                    Ok(range.next().is_some())
                }) {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap_or(false)
    }
}
/// Result of retention policy cleanup.
#[derive(Debug, Clone)]
pub struct RetentionPolicyCleanupResult {
    /// Total number of data points removed
    pub points_removed: u64,
    /// List of metrics that were cleaned
    pub metrics_cleaned: Vec<String>,
}

/// Result of enforcing an on-disk telemetry storage quota.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct QuotaEvictionResult {
    /// Number of closed historical weekly shards deleted.
    pub shards_dropped: usize,
    /// Total file bytes reclaimed across dropped shards.
    pub bytes_reclaimed: u64,
    /// Total data points contained in the dropped shards.
    pub points_removed: u64,
    /// Actual remaining telemetry footprint after eviction (legacy + shards).
    pub remaining_bytes: u64,
}

/// Configuration for time series store.
#[derive(Debug, Clone)]
pub struct TimeSeriesConfig {
    /// Retention policy
    pub retention_policy: RetentionPolicy,
    /// Cache TTL for latest values
    pub cache_ttl: Duration,
    /// Maximum cache size
    /// Latest-value cache budget. BYTE-weighted since the camera-era fix
    /// (each entry is charged its serialized value size) — tune with image
    /// payload sizes in mind, not entry counts.
    pub max_cache_size: usize,
    /// Maximum concurrent writes
    pub max_concurrent_writes: usize,
    /// Write buffer size — single-point writes are buffered until this many
    /// points accumulate, then flushed as a batch transaction.
    pub write_buffer_size: usize,
    /// How often the background task flushes buffered writes to disk.
    pub write_buffer_flush_interval: Duration,
}

impl Default for TimeSeriesConfig {
    fn default() -> Self {
        Self {
            retention_policy: RetentionPolicy::default(),
            cache_ttl: Duration::from_secs(60), // 1 minute
            // 32 MiB of byte-weighted latest cache: roughly 4-8 camera
            // frames' worth of base64, or hundreds of thousands of scalar
            // readings — sized for memory, not entry count.
            max_cache_size: 32 * 1024 * 1024,
            max_concurrent_writes: 10,
            write_buffer_size: 200,
            write_buffer_flush_interval: Duration::from_millis(500),
        }
    }
}

// ============================================================================
// Adaptive Series Compression
// ============================================================================

//! `retention` — split from the former timeseries.rs monolith.

use super::*;

impl TimeSeriesStore {
    /// Apply retention policy and clean up old data.
    ///
    /// Concurrency: guarded by `retention_in_progress`. If another invocation
    /// is already running (e.g. the hourly background task while the user
    /// also hits PUT /settings/retention), this call returns a zero-result
    /// immediately rather than piling on. redb's single-writer lock would
    /// otherwise serialize them, but each would still pay the upfront
    /// full-table scan and per-metric query_latest_uncached cost.
    pub async fn apply_retention(&self) -> Result<RetentionPolicyCleanupResult, Error> {
        // Try to acquire the retention lock. compare_exchange returns Ok
        // if we flipped false→true; Err means someone else holds it.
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

        // RAII guard: ensures the flag is cleared on every exit path
        // (success, error, panic). Drop is sync; the only await points are
        // inside the wrapped block, and a panic would unwind through them.
        struct RetentionGuard<'a>(&'a AtomicBool);
        impl Drop for RetentionGuard<'_> {
            fn drop(&mut self) {
                self.0.store(false, std::sync::atomic::Ordering::Release);
            }
        }
        let _guard = RetentionGuard(&self.retention_in_progress);

        // CLONE the policy so the read lock releases at the end of this
        // statement: holding it across the whole cleanup (full-table scan +
        // per-metric deletes — minutes on a ~1GB store) blocked
        // PUT /settings/retention for the entire run. The clone is tiny;
        // one cycle running on a just-superseded policy is harmless.
        let policy = self.retention_policy.read().await.clone();

        let mut total_removed: u64 = 0;
        let mut metrics_cleaned: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        // Collect all (source_id, metric) pairs. [fake-async fix] the
        // full-table key scan is blocking redb work — on a ~1GB store it
        // stalled a tokio worker for seconds every retention cycle. The
        // whole open-scan-collect runs on the blocking pool; only the
        // result set crosses back.
        let db = self.db.clone();
        let metric_pairs: std::collections::HashSet<(String, String)> =
            tokio::task::spawn_blocking(move || -> crate::Result<_> {
                let db_guard = db.read();
                let read_txn = db_guard.begin_read()?;
                let table = match read_txn.open_table(TIMESERIES_TABLE) {
                    Ok(t) => t,
                    Err(redb::TableError::TableDoesNotExist(_)) => {
                        return Ok(Default::default());
                    }
                    Err(e) => return Err(Error::Storage(format!("Failed to open table: {}", e))),
                };
                let mut pairs: std::collections::HashSet<(String, String)> =
                    std::collections::HashSet::new();
                for result in table.iter()? {
                    let (key, _) = result?;
                    let (source_id, metric, _) = key.value();
                    pairs.insert((source_id.to_string(), metric.to_string()));
                }
                Ok(pairs)
            })
            .await
            .map_err(|e| Error::Storage(format!("retention scan join error: {}", e)))??;
        if metric_pairs.is_empty() {
            tracing::debug!("apply_retention: no timeseries series found, returning empty result");
            return Ok(RetentionPolicyCleanupResult {
                points_removed: 0,
                metrics_cleaned: Vec::new(),
            });
        }

        let now = Utc::now().timestamp();

        // Process each metric pair
        for (source_id, metric) in &metric_pairs {
            // Get device type from metrics_info if available
            let metric_key = format!("{}:{}", source_id, metric);
            let device_type = ""; // Could be enhanced to look up device type

            // Resolve effective retention hours.
            //
            // Priority: explicit metric_overrides → device_type_overrides →
            // image_retention_hours (if the latest sample actually looks
            // like image data) → default_hours.
            //

            // The image-content check is content-based (peeks at the latest
            // data point's value), NOT name-based, so it works for any
            // metric name as long as the payload really is image data.
            let explicit_hours = policy.get_retention_hours(device_type, metric);
            // Do NOT also require explicit_hours.is_some(): when
            // default_retention=null but image_retention is set, explicit_hours
            // is None — gating on .is_some() would skip this branch so image
            // rows never purge here while image_cleanup deletes their files
            // → dangling 404 URLs forever.
            let effective_hours = if source_id.starts_with("system:") {
                policy.system_metrics_retention_hours
            } else if explicit_hours == policy.default_hours {
                // No explicit override — fell through to default. Check
                // whether this metric actually carries image data, and if
                // so, apply image_retention instead.
                let use_image = match policy.image_retention_hours {
                    Some(img_hours) if Some(img_hours) != explicit_hours => {
                        // MAJORITY of recent samples, not just the newest
                        // one. A single-sample check misclassified mixed
                        // series both ways: a `_raw` metric whose newest
                        // entry happened to be a status string kept its
                        // image blobs a month (storage bloat), and one whose
                        // newest entry happened to be a frame purged a month
                        // of interleaved normal data at image retention (data
                        // loss). Majority-image applies the short window
                        // only to series that really ARE image streams; a
                        // genuine mixed series falls to normal retention —
                        // the safe direction (kept too long, never lost).
                        // unreadable/empty → don't risk misclassifying
                        self.recent_samples_look_like_images(source_id, metric)
                            .await
                            .unwrap_or(false)
                    }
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

            if let Some(hours) = effective_hours {
                let cutoff = if hours == 0 {
                    now
                } else {
                    now - (hours as i64 * 3600)
                };
                if hours == 0 || cutoff < now {
                    let removed = self
                        .delete_range(source_id, metric, i64::MIN, cutoff)
                        .await?;
                    if removed > 0 {
                        total_removed += removed as u64;
                        metrics_cleaned.insert(metric_key.clone());
                        // [orphan fix] A metric whose points have ALL aged out
                        // used to keep its metrics_info entry for the process
                        // lifetime (only full-range deletes pruned it). Probe
                        // for remaining points and drop the entry when empty —
                        // the boot rebuild would prune it anyway, but between
                        // restarts it kept dead sources in list_metrics.
                        if !self.has_any_point(source_id, metric).await {
                            self.metrics_info.remove(&metric_key);
                        }
                    }
                }
            } else {
                // effective_hours=None → no retention configured, skip silently
            }
        }

        // Update stats
        {
            let mut stats = self.stats.write().await;
            stats.cleanup_points_removed += total_removed;
            stats.last_cleanup_timestamp = Some(now);
        }

        const AUTO_COMPACT_MIN_REMOVED: u64 = 10_000;
        if total_removed >= AUTO_COMPACT_MIN_REMOVED {
            if let Err(e) = self.compact().await {
                tracing::warn!(
                    category = "storage",
                    points_removed = total_removed,
                    error = %e,
                    "Post-retention telemetry compaction failed"
                );
            }
        }

        Ok(RetentionPolicyCleanupResult {
            points_removed: total_removed,
            metrics_cleaned: metrics_cleaned.into_iter().collect(),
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
        let db = self.db.clone();
        let (src, met) = (source_id.to_string(), metric.to_string());
        tokio::task::spawn_blocking(move || {
            let db_guard = db.read();
            let read_txn = match db_guard.begin_read() {
                Ok(t) => t,
                Err(_) => return false,
            };
            let table = match read_txn.open_table(TIMESERIES_TABLE) {
                Ok(t) => t,
                Err(_) => return false,
            };
            let mut range = match table.range(
                (src.as_str(), met.as_str(), i64::MIN)..=(src.as_str(), met.as_str(), i64::MAX),
            ) {
                Ok(r) => r,
                Err(_) => return false,
            };
            range.next().is_some()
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

//! Disk-watermark guard and unified storage cleanup runner.
//!
//! Coordinates time-based retention, explicit byte quotas (`max_images_mb`,
//! `max_telemetry_mb`), and low-disk-space watermark eviction
//! (`min_free_disk_percent`) so 64 GB eMMC edge boxes never run out of space.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use neomind_storage::settings::RetentionConfig;
use neomind_storage::{AgentStore, SessionStore, TimeSeriesStore};

use crate::server::image_cleanup::{
    cleanup_expired_images_with_protection, collect_latest_device_metric_images,
    collect_recent_images, collect_referenced_image_files, compute_images_storage_stats,
    enforce_image_quota_with_protection,
};

const MIB: u64 = 1024 * 1024;

/// Absolute cap on the percentage-based free-disk watermark so large desktop or
/// NAS partitions (460 GiB–16 TiB) do not treat 30+ GiB of free space as an
/// emergency, while 64 GiB eMMC edge boxes still enforce the full 15% (~9.6 GiB).
pub const MAX_WATERMARK_FLOOR_BYTES: u64 = 10 * 1024 * MIB;

/// Minimum on-disk image budget preserved during non-critical watermark eviction
/// so flushing tiny image directories never breaks live device views to chase a
/// multi-gigabyte deficit caused by unrelated files on the host partition.
pub const MIN_WATERMARK_IMAGE_FLOOR_BYTES: u64 = 32 * MIB;

/// Below this absolute free-space threshold, watermark eviction drops the image
/// floor and recent-image grace window to protect the host from a full disk.
pub const CRITICAL_FREE_DISK_BYTES: u64 = 1024 * MIB;

/// Newly received images within this window are protected during non-critical
/// watermark eviction.
pub const WATERMARK_RECENT_IMAGE_GRACE_SECS: u64 = 1800;

/// Partition capacity snapshot for a directory path.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PartitionDiskInfo {
    pub mount: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_bytes: u64,
    pub free_percent: f64,
    pub below_watermark: bool,
}

/// Combined outcome of one storage cleanup cycle.
#[derive(Debug, Clone, Default)]
pub struct StorageCleanupSummary {
    pub points_removed: u64,
    pub telemetry_shards_dropped: usize,
    pub telemetry_bytes_reclaimed: u64,
    pub images_deleted: usize,
    pub image_bytes_reclaimed: u64,
    pub watermark_triggered: bool,
}

/// Bytes that must be reclaimed to bring `available_bytes` up to
/// `min(min_free_percent% of total_bytes, MAX_WATERMARK_FLOOR_BYTES)`.
pub fn bytes_needed_for_watermark(
    total_bytes: u64,
    available_bytes: u64,
    min_free_percent: u8,
) -> u64 {
    if total_bytes == 0 || min_free_percent == 0 {
        return 0;
    }
    let pct_target = ((total_bytes as u128) * (min_free_percent as u128)).div_ceil(100) as u64;
    let target_available = pct_target.min(MAX_WATERMARK_FLOOR_BYTES);
    target_available.saturating_sub(available_bytes)
}

/// Target byte cap for `images_dir` during Phase C watermark eviction.
/// Keeps a small floor (`MIN_WATERMARK_IMAGE_FLOOR_BYTES`) unless free disk
/// space has dropped below `CRITICAL_FREE_DISK_BYTES`.
pub fn compute_watermark_image_target_bytes(
    current_images_bytes: u64,
    deficit: u64,
    available_bytes: u64,
) -> u64 {
    let raw = current_images_bytes.saturating_sub(deficit);
    if available_bytes >= CRITICAL_FREE_DISK_BYTES {
        let floor = MIN_WATERMARK_IMAGE_FLOOR_BYTES.min(current_images_bytes);
        raw.max(floor)
    } else {
        raw
    }
}

fn resolve_for_disk_probe(path: &Path) -> PathBuf {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return canon;
    }
    for ancestor in path.ancestors() {
        if !ancestor.as_os_str().is_empty()
            && let Ok(canon) = std::fs::canonicalize(ancestor)
        {
            return canon;
        }
    }
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Probe the mounted partition backing `path` and evaluate `min_free_disk_percent`.
pub fn probe_partition_for_path(
    path: &Path,
    min_free_disk_percent: Option<u8>,
) -> Option<PartitionDiskInfo> {
    let resolved = resolve_for_disk_probe(path);
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let list = disks.list();
    let disk = list
        .iter()
        .filter(|d| {
            let mount = d.mount_point();
            !mount.as_os_str().is_empty() && resolved.starts_with(mount)
        })
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .or_else(|| list.iter().find(|d| d.mount_point() == Path::new("/")))
        .or_else(|| list.first())?;

    let total_bytes = disk.total_space();
    let available_bytes = disk.available_space();
    let used_bytes = total_bytes.saturating_sub(available_bytes);
    let free_percent = if total_bytes > 0 {
        ((available_bytes as f64 / total_bytes as f64) * 1000.0).round() / 10.0
    } else {
        0.0
    };
    let below_watermark = min_free_disk_percent.is_some_and(|min_pct| {
        total_bytes > 0 && bytes_needed_for_watermark(total_bytes, available_bytes, min_pct) > 0
    });

    Some(PartitionDiskInfo {
        mount: disk.mount_point().to_string_lossy().to_string(),
        total_bytes,
        available_bytes,
        used_bytes,
        free_percent,
        below_watermark,
    })
}

/// Execute one unified cleanup cycle:
/// - Phase A (`run_time_based`): telemetry & image time retention.
/// - Phase B: explicit `max_images_mb` / `max_telemetry_mb` byte quotas.
/// - Phase C: `min_free_disk_percent` partition watermark eviction (oldest
///   unprotected images first, then oldest closed weekly telemetry shards).
pub async fn run_storage_cleanup_cycle(
    data_dir: &Path,
    images_dir: &Path,
    config: &RetentionConfig,
    ts_store: &Arc<TimeSeriesStore>,
    session_store: &Arc<SessionStore>,
    agent_store: &Arc<AgentStore>,
    run_time_based: bool,
) -> StorageCleanupSummary {
    let mut summary = StorageCleanupSummary::default();
    let mut protected_cache: Option<std::collections::HashSet<String>> = None;

    async fn get_protected<'a>(
        cache: &'a mut Option<std::collections::HashSet<String>>,
        images_dir: &Path,
        session_store: &Arc<SessionStore>,
        agent_store: &Arc<AgentStore>,
    ) -> &'a std::collections::HashSet<String> {
        if cache.is_none() {
            let mut set = collect_referenced_image_files(session_store, agent_store).await;
            let images_path = images_dir.to_path_buf();
            let latest = tokio::task::spawn_blocking(move || {
                collect_latest_device_metric_images(&images_path)
            })
            .await
            .unwrap_or_default();
            set.extend(latest);
            *cache = Some(set);
        }
        cache.as_ref().expect("populated above")
    }

    // Phase A: time-based retention
    if run_time_based {
        let policy = config.to_retention_policy();
        ts_store.set_retention_policy(policy).await;
        match ts_store.apply_retention().await {
            Ok(result) => {
                summary.points_removed =
                    summary.points_removed.saturating_add(result.points_removed);
                if result.points_removed > 0 {
                    tracing::info!(
                        points_removed = result.points_removed,
                        metrics_cleaned = result.metrics_cleaned.len(),
                        "Retention cleanup completed"
                    );
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "Retention cleanup failed");
            }
        }

        if let Some(image_retention_hours) = config.image_retention {
            let protected =
                get_protected(&mut protected_cache, images_dir, session_store, agent_store).await;
            match cleanup_expired_images_with_protection(
                images_dir,
                image_retention_hours,
                protected,
            )
            .await
            {
                Ok((files_deleted, dirs_cleaned)) => {
                    summary.images_deleted = summary.images_deleted.saturating_add(files_deleted);
                    if files_deleted > 0 || dirs_cleaned > 0 {
                        tracing::info!(
                            files_deleted,
                            dirs_cleaned,
                            retention_hours = image_retention_hours,
                            "Image retention cleanup completed"
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Image retention cleanup failed");
                }
            }
        }
    }

    // Phase B: explicit capacity quotas
    if let Some(max_images_mb) = config.max_images_mb
        && max_images_mb > 0
    {
        let cap_bytes = max_images_mb.saturating_mul(MIB);
        let protected =
            get_protected(&mut protected_cache, images_dir, session_store, agent_store).await;
        match enforce_image_quota_with_protection(images_dir, cap_bytes, protected).await {
            Ok(res) => {
                summary.images_deleted = summary.images_deleted.saturating_add(res.files_deleted);
                summary.image_bytes_reclaimed = summary
                    .image_bytes_reclaimed
                    .saturating_add(res.bytes_reclaimed);
            }
            Err(e) => {
                tracing::warn!(error = %e, "Image quota eviction failed");
            }
        }
    }

    if let Some(max_telemetry_mb) = config.max_telemetry_mb
        && max_telemetry_mb > 0
    {
        let cap_bytes = max_telemetry_mb.saturating_mul(MIB);
        match ts_store.enforce_storage_quota(cap_bytes).await {
            Ok(res) => {
                summary.telemetry_shards_dropped = summary
                    .telemetry_shards_dropped
                    .saturating_add(res.shards_dropped);
                summary.telemetry_bytes_reclaimed = summary
                    .telemetry_bytes_reclaimed
                    .saturating_add(res.bytes_reclaimed);
                summary.points_removed = summary.points_removed.saturating_add(res.points_removed);
            }
            Err(e) => {
                tracing::warn!(error = %e, "Telemetry quota eviction failed");
            }
        }
    }

    // Phase C: disk watermark guard
    if let Some(min_pct) = config.min_free_disk_percent
        && min_pct > 0
    {
        let images_path = images_dir.to_path_buf();
        let images_disk = tokio::task::spawn_blocking(move || {
            probe_partition_for_path(&images_path, Some(min_pct))
        })
        .await
        .ok()
        .flatten();

        if let Some(info) = images_disk
            && info.below_watermark
        {
            summary.watermark_triggered = true;
            let deficit =
                bytes_needed_for_watermark(info.total_bytes, info.available_bytes, min_pct);
            let images_path = images_dir.to_path_buf();
            let current_images_bytes = tokio::task::spawn_blocking(move || {
                compute_images_storage_stats(&images_path).total_bytes
            })
            .await
            .unwrap_or(0);
            if current_images_bytes > 0 {
                let target_bytes = compute_watermark_image_target_bytes(
                    current_images_bytes,
                    deficit,
                    info.available_bytes,
                );
                if current_images_bytes > target_bytes {
                    let base_protected =
                        get_protected(&mut protected_cache, images_dir, session_store, agent_store)
                            .await;
                    let grace_protected;
                    let effective_protected = if info.available_bytes >= CRITICAL_FREE_DISK_BYTES {
                        let images_path = images_dir.to_path_buf();
                        let recent = tokio::task::spawn_blocking(move || {
                            collect_recent_images(&images_path, WATERMARK_RECENT_IMAGE_GRACE_SECS)
                        })
                        .await
                        .unwrap_or_default();
                        let mut merged = base_protected.clone();
                        merged.extend(recent);
                        grace_protected = merged;
                        &grace_protected
                    } else {
                        base_protected
                    };
                    match enforce_image_quota_with_protection(
                        images_dir,
                        target_bytes,
                        effective_protected,
                    )
                    .await
                    {
                        Ok(res) => {
                            summary.images_deleted =
                                summary.images_deleted.saturating_add(res.files_deleted);
                            summary.image_bytes_reclaimed = summary
                                .image_bytes_reclaimed
                                .saturating_add(res.bytes_reclaimed);
                            // Emergency disk protection takes precedence over queued
                            // S3 uploads: evicting local files prevents full-disk outages
                            // even if an image has not finished offloading yet.
                            if res.files_deleted > 0 && neomind_core::s3::offload_stats().active {
                                tracing::warn!(
                                    category = "storage",
                                    files_deleted = res.files_deleted,
                                    bytes_reclaimed = res.bytes_reclaimed,
                                    "Emergency watermark eviction removed local images while S3 offloading is active; queued files may have been evicted before upload completed"
                                );
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "Watermark image eviction failed");
                        }
                    }
                }
            }
        }

        // Re-probe data_dir after image eviction so shared partitions reflect reclaimed space.
        let data_path = data_dir.to_path_buf();
        let data_disk = tokio::task::spawn_blocking(move || {
            probe_partition_for_path(&data_path, Some(min_pct))
        })
        .await
        .ok()
        .flatten();

        if let Some(info) = data_disk
            && info.below_watermark
        {
            summary.watermark_triggered = true;
            let deficit =
                bytes_needed_for_watermark(info.total_bytes, info.available_bytes, min_pct);
            let telemetry_bytes = ts_store.storage_stats().total_bytes;
            if telemetry_bytes > 0 {
                let target_bytes = telemetry_bytes.saturating_sub(deficit);
                match ts_store.enforce_storage_quota(target_bytes).await {
                    Ok(res) => {
                        summary.telemetry_shards_dropped = summary
                            .telemetry_shards_dropped
                            .saturating_add(res.shards_dropped);
                        summary.telemetry_bytes_reclaimed = summary
                            .telemetry_bytes_reclaimed
                            .saturating_add(res.bytes_reclaimed);
                        summary.points_removed =
                            summary.points_removed.saturating_add(res.points_removed);
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "Watermark telemetry eviction failed");
                    }
                }
            }

            let data_path = data_dir.to_path_buf();
            if let Ok(Some(after)) = tokio::task::spawn_blocking(move || {
                probe_partition_for_path(&data_path, Some(min_pct))
            })
            .await
                && after.below_watermark
            {
                tracing::warn!(
                    category = "storage",
                    mount = %after.mount,
                    free_percent = after.free_percent,
                    min_free_disk_percent = min_pct,
                    "Disk space remains below configured watermark after evicting unprotected images and closed telemetry shards"
                );
            }
        }
    }

    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_needed_for_watermark_math() {
        let gib = 1024 * MIB;
        // Above threshold -> 0
        assert_eq!(bytes_needed_for_watermark(1000, 200, 15), 0);
        // Exact boundary -> 0
        assert_eq!(bytes_needed_for_watermark(1000, 150, 15), 0);
        // Below threshold -> deficit
        assert_eq!(bytes_needed_for_watermark(1000, 100, 15), 50);
        // Ceiling rounding for non-divisible sizes
        assert_eq!(bytes_needed_for_watermark(101, 10, 15), 6); // ceil(15.15) = 16
        // Zero total / disabled watermark
        assert_eq!(bytes_needed_for_watermark(0, 0, 15), 0);
        assert_eq!(bytes_needed_for_watermark(1000, 0, 0), 0);
        // 64 GiB edge eMMC: 15% = 9.6 GiB (uncapped)
        let edge_64g = 64 * gib;
        let expected_edge_target = ((edge_64g as u128 * 15).div_ceil(100)) as u64;
        assert!(expected_edge_target < MAX_WATERMARK_FLOOR_BYTES);
        assert_eq!(
            bytes_needed_for_watermark(edge_64g, 2 * gib, 15),
            expected_edge_target - 2 * gib
        );
        // 460 GiB desktop SSD with 31 GiB free: capped at 10 GiB -> 0 deficit
        assert_eq!(bytes_needed_for_watermark(460 * gib, 31 * gib, 15), 0);
        // 460 GiB desktop SSD with 5 GiB free: capped at 10 GiB -> 5 GiB deficit
        assert_eq!(bytes_needed_for_watermark(460 * gib, 5 * gib, 15), 5 * gib);
        // Large disk (16 TiB): capped at MAX_WATERMARK_FLOOR_BYTES (10 GiB)
        let sixteen_tib = 16u64 * 1024 * gib;
        assert_eq!(
            bytes_needed_for_watermark(sixteen_tib, 0, 15),
            MAX_WATERMARK_FLOOR_BYTES
        );
    }

    #[test]
    fn compute_watermark_image_target_bytes_respects_floor_and_critical_threshold() {
        // Non-critical (5 GiB free): tiny images dir keeps all bytes (no max_bytes=0 wipe)
        assert_eq!(
            compute_watermark_image_target_bytes(19 * MIB, 38 * 1024 * MIB, 5 * 1024 * MIB),
            19 * MIB
        );
        // Non-critical: large images dir is capped down to MIN_WATERMARK_IMAGE_FLOOR_BYTES (32 MiB)
        assert_eq!(
            compute_watermark_image_target_bytes(120 * MIB, 200 * MIB, 5 * 1024 * MIB),
            MIN_WATERMARK_IMAGE_FLOOR_BYTES
        );
        // Non-critical: partial deficit still above floor
        assert_eq!(
            compute_watermark_image_target_bytes(120 * MIB, 40 * MIB, 5 * 1024 * MIB),
            80 * MIB
        );
        // Truly critical (< 1 GiB free): drops the floor to fight full-disk outage
        assert_eq!(
            compute_watermark_image_target_bytes(19 * MIB, 500 * MIB, 512 * MIB),
            0
        );
    }

    #[tokio::test]
    async fn run_storage_cleanup_cycle_preserves_latest_device_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let images_dir = data_dir.join("images");
        let cam_dir = images_dir.join("9999").join("values.image");
        std::fs::create_dir_all(&cam_dir).unwrap();

        let now = chrono::Utc::now().timestamp();
        let old_expired = cam_dir.join(format!("{}_old.jpg", now - 200 * 3600));
        let newest_expired = cam_dir.join(format!("{}_latest.jpg", now - 100 * 3600));
        let payload = vec![b'a'; 1024 * 1024]; // 1 MiB each
        std::fs::write(&old_expired, &payload).unwrap();
        std::fs::write(&newest_expired, &payload).unwrap();

        let ts_store = Arc::new(TimeSeriesStore::memory().unwrap());
        let session_store = SessionStore::open(dir.path().join("sessions.redb")).unwrap();
        let agent_store = AgentStore::open(dir.path().join("agents.redb")).unwrap();
        let config = RetentionConfig {
            enabled: true,
            image_retention: Some(1),
            max_images_mb: Some(1),
            min_free_disk_percent: None,
            ..Default::default()
        };

        let summary = run_storage_cleanup_cycle(
            &data_dir,
            &images_dir,
            &config,
            &ts_store,
            &session_store,
            &agent_store,
            true,
        )
        .await;

        assert!(summary.images_deleted >= 1);
        assert!(
            !old_expired.exists(),
            "older unreferenced frame must be evicted"
        );
        assert!(
            newest_expired.exists(),
            "latest frame per <device>/<metric> must survive retention and quota eviction"
        );
    }

    #[test]
    fn probe_partition_handles_existing_and_nonexistent_child_paths() {
        let dir = tempfile::tempdir().unwrap();
        let existing = probe_partition_for_path(dir.path(), Some(15));
        assert!(existing.is_some());
        let nested = dir.path().join("does-not-exist-yet").join("images");
        let missing = probe_partition_for_path(&nested, Some(15));
        assert!(missing.is_some());
        assert_eq!(existing.unwrap().mount, missing.unwrap().mount);
    }
}

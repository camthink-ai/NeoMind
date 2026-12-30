//! Image file retention cleanup.
//!
//! Provides cleanup functionality for expired image files stored in
//! `data/images/<device>/<metric>/<timestamp>.<ext>`. This prevents
//! disk space leaks from accumulating image data over time.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// On-disk footprint summary for the images directory.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ImageStorageStats {
    pub path: String,
    pub custom_dir: bool,
    pub total_bytes: u64,
    pub file_count: usize,
}

/// Result of enforcing an image directory capacity quota.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ImageQuotaCleanupResult {
    pub files_deleted: usize,
    pub bytes_reclaimed: u64,
    pub dirs_cleaned: usize,
    pub remaining_bytes: u64,
    pub protected_bytes: u64,
}

/// Minimum age before an orphaned `.tmp.*` file becomes eligible for quota eviction.
const TMP_FILE_GRACE_SECS: i64 = 300;

/// Compute total bytes and regular-file count under `images_dir` without following symlinks.
pub fn compute_images_storage_stats(images_dir: &Path) -> ImageStorageStats {
    let custom_dir = neomind_core::paths::has_custom_images_dir()
        && neomind_core::paths::paths_refer_to_same_dir(
            images_dir,
            &neomind_core::paths::images_dir(),
        );
    compute_images_storage_stats_with_flag(images_dir, custom_dir)
}

/// Testable core accepting an explicit `custom_dir` flag.
pub fn compute_images_storage_stats_with_flag(
    images_dir: &Path,
    custom_dir: bool,
) -> ImageStorageStats {
    let mut total_bytes = 0u64;
    let mut file_count = 0usize;
    if images_dir.exists() {
        let mut stack = vec![images_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_dir() {
                    stack.push(entry.path());
                } else if ft.is_file()
                    && let Ok(meta) = entry.metadata()
                {
                    total_bytes = total_bytes.saturating_add(meta.len());
                    file_count += 1;
                }
            }
        }
    }
    ImageStorageStats {
        path: images_dir.to_string_lossy().to_string(),
        custom_dir,
        total_bytes,
        file_count,
    }
}

/// Cleanup expired image files from the images directory.
///
/// This function recursively scans the `images_dir` and deletes files
/// whose timestamp (extracted from the filename) is older than the
/// specified retention period. It also cleans up empty directories.
///
/// # Arguments
///
/// * `images_dir` - Path to the images directory (e.g., `data/images`)
/// * `retention_hours` - Retention period in hours (files older than this are deleted)
///
/// # File Format
///
/// Images must be stored as: `<device>/<metric>/<timestamp>.<ext>`
/// where `timestamp` is **seconds** since Unix epoch — matching what
/// `save_image_binary` writes (ingest adapters `mqtt.rs` / `webhook.rs` pass
/// `now.timestamp()`, i.e. seconds). Comparing the filename ts in a different
/// unit than it was written in makes every image parse as 1970 and get deleted.
///
/// # Returns
///
/// Returns the number of files deleted and the number of directories cleaned up.
pub async fn cleanup_expired_images(
    images_dir: &Path,
    retention_hours: u64,
) -> anyhow::Result<(usize, usize)> {
    cleanup_expired_images_with_protection(images_dir, retention_hours, &Default::default()).await
}

/// Collect the image filenames still referenced by any session message or
/// agent journal outcome (`/api/images/<file>` occurrences).
///
/// The hourly cleanup deletes timestamp-expired device frames AND — via the
/// mtime fallback — flat top-level files (chat uploads `chat-<hash>.<ext>`,
/// image_edit outputs `<uuid>.<ext>`). Those flat files are referenced from
/// conversation history that outlives any image-retention window (session
/// retention is a separate, default-OFF policy), so deleting them on the
/// image schedule turned `![...](/api/images/<file>)` into 404s across old
/// conversations. Files named in this set are skipped by
/// [`cleanup_expired_images_with_protection`]; they become collectible once
/// the sessions referencing them are themselves cleaned.
pub async fn collect_referenced_image_files(
    session_store: &std::sync::Arc<neomind_storage::SessionStore>,
    agent_store: &std::sync::Arc<neomind_storage::AgentStore>,
) -> std::collections::HashSet<String> {
    let session_store = std::sync::Arc::clone(session_store);
    let agent_store = std::sync::Arc::clone(agent_store);
    tokio::task::spawn_blocking(move || {
        collect_referenced_image_files_blocking(&session_store, &agent_store)
    })
    .await
    .unwrap_or_default()
}

fn collect_referenced_image_files_blocking(
    session_store: &neomind_storage::SessionStore,
    agent_store: &neomind_storage::AgentStore,
) -> std::collections::HashSet<String> {
    const MARKER: &str = "/api/images/";
    let mut referenced = std::collections::HashSet::new();

    if let Ok(ids) = session_store.list_sessions() {
        for id in ids {
            if let Ok(messages) = session_store.load_history(&id) {
                for msg in &messages {
                    if msg.content.contains(MARKER) {
                        extract_image_refs(&msg.content, &mut referenced);
                    }
                    if let Some(ref images) = msg.images {
                        for img in images {
                            if img.data.contains(MARKER) {
                                extract_image_refs(&img.data, &mut referenced);
                            }
                        }
                    }
                    if let Some(ref round_contents) = msg.round_contents {
                        extract_image_refs_from_json(round_contents, &mut referenced);
                    }
                    if let Some(ref tool_calls) = msg.tool_calls {
                        for tc in tool_calls {
                            extract_image_refs_from_json(tc, &mut referenced);
                        }
                    }
                    if let Some(ref attachments) = msg.attachments {
                        for att in attachments {
                            extract_image_refs_from_json(att, &mut referenced);
                        }
                    }
                }
            }
        }
    }

    if let Ok(record_store) = neomind_storage::AgentRecordStore::from_arc(agent_store.db())
        && let Ok(specs) = record_store.list_specs()
    {
        for spec in specs {
            if let Ok(Some(memory)) = record_store.get_memory(&spec.id) {
                for record in &memory.journal.records {
                    if record.outcome.contains(MARKER) {
                        extract_image_refs(&record.outcome, &mut referenced);
                    }
                }
            }
            if let Ok(rows) = record_store.list_formal_executions(&spec.id) {
                for row in rows {
                    extract_image_refs_from_json(&row.evidence, &mut referenced);
                    if let Some(ref conclusion) = row.conclusion
                        && conclusion.contains(MARKER)
                    {
                        extract_image_refs(conclusion, &mut referenced);
                    }
                    if let Some(ref brief) = row.brief_text
                        && brief.contains(MARKER)
                    {
                        extract_image_refs(brief, &mut referenced);
                    }
                    for tc in &row.tool_calls {
                        extract_image_refs_from_json(&tc.arguments, &mut referenced);
                        if tc.result_preview.contains(MARKER) {
                            extract_image_refs(&tc.result_preview, &mut referenced);
                        }
                    }
                }
            }
        }
    }

    referenced
}

/// Collect the single newest regular non-`.tmp.*` file inside each
/// `<images_dir>/<device>/<metric>/` directory so retention and quota eviction
/// never leave a device metric's latest telemetry value pointing at a 404.
pub fn collect_latest_device_metric_images(images_dir: &Path) -> std::collections::HashSet<String> {
    let mut latest = std::collections::HashSet::new();
    let Ok(device_entries) = fs::read_dir(images_dir) else {
        return latest;
    };

    for dev_entry in device_entries.flatten() {
        if !dev_entry.file_type().is_ok_and(|ft| ft.is_dir()) {
            continue;
        }
        let dev_name = dev_entry.file_name().to_string_lossy().to_string();
        let Ok(metric_entries) = fs::read_dir(dev_entry.path()) else {
            continue;
        };
        for metric_entry in metric_entries.flatten() {
            if !metric_entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                continue;
            }
            let metric_name = metric_entry.file_name().to_string_lossy().to_string();
            let Ok(file_entries) = fs::read_dir(metric_entry.path()) else {
                continue;
            };
            let mut newest: Option<(i64, String)> = None;
            for file_entry in file_entries.flatten() {
                if !file_entry.file_type().is_ok_and(|ft| ft.is_file()) {
                    continue;
                }
                let filename = file_entry.file_name().to_string_lossy().to_string();
                if filename.starts_with(".tmp.") {
                    continue;
                }
                let path = file_entry.path();
                let ts = extract_timestamp_from_filename(&path)
                    .or_else(|| file_mtime_secs(&path))
                    .unwrap_or(0);
                let replace = match &newest {
                    None => true,
                    Some((best_ts, best_name)) => (ts, &filename) > (*best_ts, best_name),
                };
                if replace {
                    newest = Some((ts, filename));
                }
            }
            if let Some((_, filename)) = newest {
                latest.insert(format!("{dev_name}/{metric_name}/{filename}"));
            }
        }
    }

    latest
}

/// Collect relative paths of regular non-`.tmp.*` image files whose filename
/// timestamp (or mtime fallback) falls within the trailing `grace_secs` window.
pub fn collect_recent_images(
    images_dir: &Path,
    grace_secs: u64,
) -> std::collections::HashSet<String> {
    let mut recent = std::collections::HashSet::new();
    if grace_secs == 0 || !images_dir.exists() {
        return recent;
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let cutoff = now_secs.saturating_sub(grace_secs as i64);

    let mut stack = vec![images_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if filename.starts_with(".tmp.") {
                continue;
            }
            let ts = extract_timestamp_from_filename(&path).or_else(|| file_mtime_secs(&path));
            if ts.is_some_and(|t| t >= cutoff)
                && let Ok(rel) = path.strip_prefix(images_dir)
                && let Some(rel_str) = rel.to_str()
            {
                recent.insert(rel_str.replace('\\', "/"));
            }
        }
    }

    recent
}

/// Recursively extract `/api/images/<name>` references from arbitrary JSON values
/// (e.g. `msg.round_contents`).
fn extract_image_refs_from_json(
    value: &serde_json::Value,
    out: &mut std::collections::HashSet<String>,
) {
    const MARKER: &str = "/api/images/";
    match value {
        serde_json::Value::String(s) => {
            if s.contains(MARKER) {
                extract_image_refs(s, out);
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                extract_image_refs_from_json(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            for val in map.values() {
                extract_image_refs_from_json(val, out);
            }
        }
        _ => {}
    }
}

/// Pull every `/api/images/<name>` occurrence out of `text` into `out`,
/// stripping any trailing `?query` or `#fragment`.
fn extract_image_refs(text: &str, out: &mut std::collections::HashSet<String>) {
    const MARKER: &str = "/api/images/";
    let mut from = 0usize;
    while let Some(i) = text[from..].find(MARKER) {
        let start = from + i + MARKER.len();
        let raw: String = text[start..]
            .chars()
            .take_while(|c| !matches!(c, ')' | ' ' | ']' | '"' | '\'' | '\n' | '\r' | '<' | '>'))
            .collect();
        let without_query = raw.split_once('?').map(|(s, _)| s).unwrap_or(&raw);
        let without_frag = without_query
            .split_once('#')
            .map(|(s, _)| s)
            .unwrap_or(without_query);
        let name = without_frag
            .split_once(';')
            .map(|(s, _)| s)
            .unwrap_or(without_frag);
        if !name.is_empty() {
            out.insert(name.to_string());
        }
        from = start;
    }
}

/// Retention cleanup that refuses to delete files still referenced by
/// conversations or agent journals (see [`collect_referenced_image_files`]).
pub async fn cleanup_expired_images_with_protection(
    images_dir: &Path,
    retention_hours: u64,
    protected_files: &std::collections::HashSet<String>,
) -> anyhow::Result<(usize, usize)> {
    let images_dir = images_dir.to_path_buf();
    let protected_files = protected_files.clone();
    tokio::task::spawn_blocking(move || {
        cleanup_expired_images_with_protection_blocking(
            &images_dir,
            retention_hours,
            &protected_files,
        )
    })
    .await
    .map_err(|e| anyhow::anyhow!("Image cleanup task failed: {}", e))?
}

fn cleanup_expired_images_with_protection_blocking(
    images_dir: &Path,
    retention_hours: u64,
    protected_files: &std::collections::HashSet<String>,
) -> anyhow::Result<(usize, usize)> {
    let retention_duration = Duration::from_secs(retention_hours * 3600);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| anyhow::anyhow!("Failed to get current time: {}", e))?;

    let cutoff_timestamp_secs = now
        .checked_sub(retention_duration)
        .ok_or_else(|| anyhow::anyhow!("Invalid retention duration: would underflow"))?
        .as_secs() as i64;

    tracing::debug!(
        retention_hours = retention_hours,
        cutoff_timestamp_secs = cutoff_timestamp_secs,
        "Starting image cleanup"
    );

    if !images_dir.exists() {
        tracing::debug!("Images directory does not exist, skipping cleanup");
        return Ok((0, 0));
    }

    let mut files_deleted = 0usize;

    // Collect all files first to avoid borrowing issues
    let files_to_delete: Vec<(PathBuf, i64)> =
        collect_expired_files(images_dir, cutoff_timestamp_secs)?
            .into_iter()
            .filter(|(path, _)| {
                let rel = path
                    .strip_prefix(images_dir)
                    .ok()
                    .and_then(|p| p.to_str())
                    .map(|s| s.replace('\\', "/"));
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let is_protected = rel.as_deref().is_some_and(|r| protected_files.contains(r))
                    || protected_files.contains(name);
                if is_protected {
                    tracing::debug!(
                        file = %path.display(),
                        "skipping cleanup — still referenced by a session or agent journal"
                    );
                    false
                } else {
                    true
                }
            })
            .collect();

    // Delete files
    for (file_path, timestamp_secs) in &files_to_delete {
        match fs::remove_file(file_path) {
            Ok(_) => {
                files_deleted += 1;
                tracing::debug!(
                    file = %file_path.display(),
                    timestamp_secs = timestamp_secs,
                    "Deleted expired image file"
                );
            }
            Err(e) => {
                tracing::warn!(
                    file = %file_path.display(),
                    error = %e,
                    "Failed to delete expired image file"
                );
            }
        }
    }

    // Clean up empty directories
    let dirs_cleaned = cleanup_empty_directories(images_dir)?;

    if files_deleted > 0 || dirs_cleaned > 0 {
        tracing::info!(
            files_deleted = files_deleted,
            dirs_cleaned = dirs_cleaned,
            retention_hours = retention_hours,
            "Image cleanup completed"
        );
    } else {
        tracing::debug!("No expired images found to clean up");
    }

    Ok((files_deleted, dirs_cleaned))
}

fn is_file_protected(
    images_dir: &Path,
    path: &Path,
    protected_files: &std::collections::HashSet<String>,
) -> bool {
    let rel = path
        .strip_prefix(images_dir)
        .ok()
        .and_then(|p| p.to_str())
        .map(|s| s.replace('\\', "/"));
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    rel.as_deref().is_some_and(|r| protected_files.contains(r)) || protected_files.contains(name)
}

/// Enforce an on-disk size cap on `images_dir` by evicting oldest unprotected
/// files first. Files referenced by chat sessions or agent journals survive.
pub async fn enforce_image_quota_with_protection(
    images_dir: &Path,
    max_bytes: u64,
    protected_files: &std::collections::HashSet<String>,
) -> anyhow::Result<ImageQuotaCleanupResult> {
    let images_dir = images_dir.to_path_buf();
    let protected_files = protected_files.clone();
    tokio::task::spawn_blocking(move || {
        enforce_image_quota_with_protection_blocking(&images_dir, max_bytes, &protected_files)
    })
    .await
    .map_err(|e| anyhow::anyhow!("Image quota cleanup task failed: {}", e))?
}

fn enforce_image_quota_with_protection_blocking(
    images_dir: &Path,
    max_bytes: u64,
    protected_files: &std::collections::HashSet<String>,
) -> anyhow::Result<ImageQuotaCleanupResult> {
    if !images_dir.exists() {
        return Ok(ImageQuotaCleanupResult::default());
    }

    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let mut total_bytes = 0u64;
    let mut protected_bytes = 0u64;
    let mut unprotected: Vec<(PathBuf, i64, u64)> = Vec::new();

    let mut stack = vec![images_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let size = meta.len();
            total_bytes = total_bytes.saturating_add(size);

            let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if filename.starts_with(".tmp.") {
                let mtime = file_mtime_secs(&path).unwrap_or(now_secs);
                if now_secs.saturating_sub(mtime) < TMP_FILE_GRACE_SECS {
                    // Preserve fresh in-flight temp files written by save_image_binary.
                    protected_bytes = protected_bytes.saturating_add(size);
                    continue;
                }
            }

            if is_file_protected(images_dir, &path, protected_files) {
                protected_bytes = protected_bytes.saturating_add(size);
                continue;
            }

            let effective_ts = extract_timestamp_from_filename(&path)
                .or_else(|| file_mtime_secs(&path))
                .unwrap_or(0);
            unprotected.push((path, effective_ts, size));
        }
    }

    if total_bytes <= max_bytes {
        return Ok(ImageQuotaCleanupResult {
            remaining_bytes: total_bytes,
            protected_bytes,
            ..Default::default()
        });
    }

    // Oldest first; path tie-breaker keeps eviction deterministic.
    unprotected.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

    let mut remaining_bytes = total_bytes;
    let mut files_deleted = 0usize;
    let mut bytes_reclaimed = 0u64;

    for (path, _ts, size) in unprotected {
        if remaining_bytes <= max_bytes {
            break;
        }
        match fs::remove_file(&path) {
            Ok(_) => {
                files_deleted += 1;
                bytes_reclaimed = bytes_reclaimed.saturating_add(size);
                remaining_bytes = remaining_bytes.saturating_sub(size);
            }
            Err(e) => {
                tracing::warn!(
                    file = %path.display(),
                    error = %e,
                    "Failed to delete image file during quota eviction"
                );
            }
        }
    }

    let dirs_cleaned = cleanup_empty_directories(images_dir)?;
    if remaining_bytes > max_bytes {
        tracing::warn!(
            category = "storage",
            remaining_bytes,
            protected_bytes,
            max_bytes,
            "Images directory still exceeds quota; remaining bytes are protected by active sessions/journals or in-flight writes"
        );
    } else if files_deleted > 0 {
        tracing::info!(
            category = "storage",
            files_deleted,
            bytes_reclaimed,
            dirs_cleaned,
            remaining_bytes,
            max_bytes,
            "Image quota eviction completed"
        );
    }

    Ok(ImageQuotaCleanupResult {
        files_deleted,
        bytes_reclaimed,
        dirs_cleaned,
        remaining_bytes,
        protected_bytes,
    })
}

/// Collect all expired image files from the images directory.
///
/// This function recursively scans the directory and collects files
/// whose timestamp is older than the cutoff.
fn collect_expired_files(
    images_dir: &Path,
    cutoff_timestamp_secs: i64,
) -> anyhow::Result<Vec<(PathBuf, i64)>> {
    let mut expired_files = Vec::new();

    let entries = match fs::read_dir(images_dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(
                dir = %images_dir.display(),
                error = %e,
                "Failed to read images directory"
            );
            return Ok(expired_files);
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };

        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };

        if file_type.is_dir() {
            // Recursively process subdirectories
            let sub_files = collect_expired_files(&path, cutoff_timestamp_secs)?;
            expired_files.extend(sub_files);
        } else if file_type.is_file() {
            let filename = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if filename.starts_with(".tmp.") {
                // Stale temp file from a crashed save_image_binary — a
                // successful save renames .tmp -> final immediately, so a
                // lingering .tmp.* means a crash mid-write. Expire by mtime
                // (the temp name has no parseable timestamp) and only when
                // older than the cutoff, so an in-flight write is never touched.
                if let Some(mtime_secs) = file_mtime_secs(&path)
                    && mtime_secs < cutoff_timestamp_secs
                {
                    expired_files.push((path, mtime_secs));
                }
            } else {
                // Timestamp-named files (save_image_binary: `<ts>[_<n>].<ext>`)
                // expire by their filename timestamp. Files whose name carries
                // no parseable timestamp — e.g. CLI-materialized images named by
                // content hash (`<hash>.<ext>`, from `device get` on a base64
                // image metric) — fall back to mtime so they don't leak on disk
                // forever. Without this, every agent `device get` of a changing
                // camera image would leak one never-cleaned file (edge boxes
                // fill over days/weeks). Same cutoff; a dedup-skip leaves mtime
                // at first materialization, which is the correct expiry point.
                let file_ts =
                    extract_timestamp_from_filename(&path).or_else(|| file_mtime_secs(&path));
                if let Some(timestamp_secs) = file_ts
                    && timestamp_secs < cutoff_timestamp_secs
                {
                    expired_files.push((path, timestamp_secs));
                }
            }
        }
    }

    Ok(expired_files)
}

/// Extract timestamp from filename.
///
/// Expects filename format: `<timestamp>.<ext>` where timestamp is
/// seconds since Unix epoch.
fn extract_timestamp_from_filename(path: &Path) -> Option<i64> {
    let filename = path.file_name()?.to_str()?;

    // Split by extension
    let parts: Vec<&str> = filename.rsplitn(2, '.').collect();
    if parts.len() != 2 || parts.is_empty() {
        return None;
    }

    // The timestamp is the part before the extension. Primary format is
    // `<timestamp>.<ext>`; save_image_binary also emits `<timestamp>_<n>.<ext>`
    // on same-(device,metric,ts) write collisions. Strip the `_<n>` uniquifier
    // so those files are still expired by retention — otherwise they parse as
    // non-numeric and leak on disk forever (collect_expired_files skips them).
    let timestamp_str = parts.get(1)?;
    let ts_segment = timestamp_str.split('_').next()?;

    // Parse as i64 and normalize 13-digit millisecond timestamps to seconds so
    // ms-named files still expire alongside seconds-named files.
    let ts = ts_segment.parse::<i64>().ok()?;
    Some(if ts > 10_000_000_000 { ts / 1000 } else { ts })
}

/// File mtime in seconds since Unix epoch (for temp files that have no
/// parseable timestamp in their name).
fn file_mtime_secs(path: &Path) -> Option<i64> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    let age = mtime.duration_since(UNIX_EPOCH).ok()?;
    Some(age.as_secs() as i64)
}

/// Clean up empty directories in the images directory.
///
/// Returns the number of empty directories removed.
fn cleanup_empty_directories(images_dir: &Path) -> anyhow::Result<usize> {
    let mut dirs_cleaned = 0usize;

    // Collect all directories first (bottom-up)
    let mut all_dirs = Vec::new();

    fn collect_all_dirs(dir: &Path, all_dirs: &mut Vec<PathBuf>) -> anyhow::Result<()> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(_) => return Ok(()),
        };

        for entry in entries {
            let entry = match entry {
                Ok(e) => e,
                Err(_) => continue,
            };

            let path = entry.path();
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };

            if file_type.is_dir() {
                all_dirs.push(path.clone());
                collect_all_dirs(&path, all_dirs)?;
            }
        }

        Ok(())
    }

    collect_all_dirs(images_dir, &mut all_dirs)?;

    // Sort by depth (deepest first)
    all_dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

    // Remove empty directories
    for dir in all_dirs {
        // Check if directory is empty
        let is_empty = match fs::read_dir(&dir) {
            Ok(mut entries) => entries.next().is_none(),
            Err(_) => false,
        };

        if is_empty {
            match fs::remove_dir(&dir) {
                Ok(_) => {
                    dirs_cleaned += 1;
                    tracing::debug!(dir = %dir.display(), "Removed empty directory");
                }
                Err(e) => {
                    tracing::warn!(
                        dir = %dir.display(),
                        error = %e,
                        "Failed to remove empty directory"
                    );
                }
            }
        }
    }

    Ok(dirs_cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write;

    fn create_test_image_file(dir: &Path, filename: &str) -> PathBuf {
        let file_path = dir.join(filename);
        let mut file = File::create(&file_path).unwrap();
        file.write_all(b"test image data").unwrap();
        file_path
    }

    fn create_test_dir_structure(base_dir: &Path) -> PathBuf {
        let device_dir = base_dir.join("device-001");
        let metric_dir = device_dir.join("image");
        fs::create_dir_all(&metric_dir).unwrap();
        metric_dir
    }

    #[test]
    fn test_extract_timestamp_from_filename() {
        // Valid timestamps (13-digit ms normalized to 10-digit seconds)
        assert_eq!(
            extract_timestamp_from_filename(Path::new("1634567890000.jpg")),
            Some(1634567890)
        );
        assert_eq!(
            extract_timestamp_from_filename(Path::new("123456789.png")),
            Some(123456789)
        );
        assert_eq!(
            extract_timestamp_from_filename(Path::new("0.webp")),
            Some(0)
        );

        // Fallback collision format `<ts>_<n>.<ext>` emitted by save_image_binary
        // on same-(device,metric,ts) writes — must still parse so retention can
        // expire them (otherwise they leak forever).
        assert_eq!(
            extract_timestamp_from_filename(Path::new("1700000000_5.jpg")),
            Some(1700000000)
        );
        assert_eq!(
            extract_timestamp_from_filename(Path::new("1700000000_12.png")),
            Some(1700000000)
        );

        // Invalid filenames
        assert_eq!(
            extract_timestamp_from_filename(Path::new("notimestamp.jpg")),
            None
        );
        assert_eq!(extract_timestamp_from_filename(Path::new("text.txt")), None);
        assert_eq!(
            extract_timestamp_from_filename(Path::new("163abc.jpg")),
            None
        );
    }

    #[tokio::test]
    async fn test_cleanup_expired_images() {
        // Create temporary directory
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let metric_dir = create_test_dir_structure(&images_dir);

        // Create test files with different timestamps
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        // Recent file (within retention period) - 1 hour ago
        let recent_file = create_test_image_file(&metric_dir, &format!("{}.jpg", now - 3600));

        // Expired file (older than retention period) - 5 hours ago
        let expired_file = create_test_image_file(&metric_dir, &format!("{}.jpg", now - 18000));

        // Run cleanup with 2 hours retention
        let result = cleanup_expired_images(&images_dir, 2).await.unwrap();

        // Assert: recent file should exist, expired file should be deleted
        assert!(recent_file.exists());
        assert!(!expired_file.exists());
        assert_eq!(result, (1, 0)); // 1 file deleted, 0 dirs cleaned
    }

    #[tokio::test]
    async fn test_cleanup_with_empty_directories() {
        // Create temporary directory
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");

        // Create nested directory structure with only expired files
        let device_dir = images_dir.join("device-002");
        let metric_dir = device_dir.join("temperature");
        fs::create_dir_all(&metric_dir).unwrap();

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let expired_file = create_test_image_file(&metric_dir, &format!("{}.jpg", now - 5_000)); // ~1.4 hours ago

        // Run cleanup with 1 hour retention to ensure file is deleted
        let result = cleanup_expired_images(&images_dir, 1).await.unwrap();

        // Assert: file should be deleted and empty directories should be cleaned
        assert!(!expired_file.exists());
        assert!(!metric_dir.exists()); // empty metric dir should be removed
        assert!(!device_dir.exists()); // empty device dir should be removed
        assert_eq!(result.0, 1); // 1 file deleted
        assert!(result.1 > 0); // some dirs cleaned
    }

    #[tokio::test]
    async fn test_cleanup_nonexistent_directory() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let nonexistent_dir = temp_dir.path().join("nonexistent");

        let result = cleanup_expired_images(&nonexistent_dir, 72).await.unwrap();
        assert_eq!(result, (0, 0));
    }

    #[tokio::test]
    async fn test_cleanup_no_expired_files() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let metric_dir = create_test_dir_structure(&images_dir);

        // Create only recent files
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let recent_file = create_test_image_file(&metric_dir, &format!("{}.jpg", now));

        // Run cleanup with long retention
        let result = cleanup_expired_images(&images_dir, 720).await.unwrap(); // 30 days

        // Assert: no files should be deleted
        assert!(recent_file.exists());
        assert_eq!(result, (0, 0));
    }

    #[tokio::test]
    async fn test_cleanup_multiple_devices() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        // Create multiple devices with mixed file ages
        for device_id in 1..=3 {
            let device_dir = images_dir.join(format!("device-{:03}", device_id));
            let metric_dir = device_dir.join("image");
            fs::create_dir_all(&metric_dir).unwrap();

            // Recent file (1 hour ago)
            create_test_image_file(&metric_dir, &format!("{}.jpg", now - 3600));

            // Expired file (5 hours ago)
            create_test_image_file(&metric_dir, &format!("{}.jpg", now - 18000));
        }

        // Run cleanup with 2 hours retention
        let result = cleanup_expired_images(&images_dir, 2).await.unwrap();

        // Assert: 3 expired files deleted, 3 recent files remain
        assert_eq!(result.0, 3); // 3 files deleted
    }

    #[tokio::test]
    async fn test_cleanup_removes_stale_tmp_files() {
        // A .tmp.* file left by a crashed save_image_binary has no parseable
        // timestamp; cleanup must still expire it by mtime. A recent .tmp
        // (in-flight write) must be left alone.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let metric_dir = images_dir.join("cam").join("image");
        std::fs::create_dir_all(&metric_dir).unwrap();

        // Stale .tmp (old mtime) — should be deleted.
        let stale_tmp = metric_dir.join(".tmp.1700000000");
        std::fs::write(&stale_tmp, b"stale").unwrap();
        let old = SystemTime::now() - Duration::from_secs(100_000); // ~28h ago
        let f = std::fs::File::open(&stale_tmp).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(f);

        // Regular expired image — should also be deleted.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let expired = create_test_image_file(&metric_dir, &format!("{}.jpg", now - 18000));

        // Recent .tmp (in-flight write) — must NOT be deleted.
        let fresh_tmp = metric_dir.join(".tmp.9999");
        std::fs::write(&fresh_tmp, b"fresh").unwrap();

        let result = cleanup_expired_images(&images_dir, 2).await.unwrap();
        // 2 deleted: stale .tmp + expired image. fresh .tmp kept.
        assert!(!stale_tmp.exists(), "stale .tmp should be deleted");
        assert!(!expired.exists(), "expired image should be deleted");
        assert!(fresh_tmp.exists(), "fresh .tmp (in-flight) must be kept");
        assert_eq!(result.0, 2);
    }

    #[tokio::test]
    async fn test_cleanup_removes_hash_named_files_by_mtime() {
        // Regression: the CLI's materialize_data_url (agent `device get` on a
        // base64 image metric) writes files named by content hash
        // (`<hex>.<ext>`) — no parseable timestamp. extract_timestamp_from_filename
        // returns None for them, so pre-fix they were skipped forever (disk leak
        // on edge boxes that query changing camera images). collect_expired_files
        // must fall back to mtime for such files. A fresh one must be kept.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let metric_dir = images_dir.join("cam").join("image");
        std::fs::create_dir_all(&metric_dir).unwrap();

        // Old hash-named file — must be deleted via mtime fallback.
        let stale_hash = create_test_image_file(&metric_dir, "a1b2c3d4e5f6a7b8.jpg");
        let old = SystemTime::now() - Duration::from_secs(100_000); // ~28h ago
        let f = std::fs::File::open(&stale_hash).unwrap();
        f.set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(f);

        // Fresh hash-named file — must be kept (within retention).
        let fresh_hash = create_test_image_file(&metric_dir, "0fedcba987654321.jpg");

        let result = cleanup_expired_images(&images_dir, 2).await.unwrap();
        assert!(
            !stale_hash.exists(),
            "old hash-named file should expire by mtime"
        );
        assert!(fresh_hash.exists(), "fresh hash-named file must be kept");
        assert_eq!(result.0, 1);
    }

    /// Flat top-level files (chat uploads, image_edit outputs) whose names
    /// still appear in a conversation must survive cleanup even when their
    /// mtime is far past retention — the old behavior turned those
    /// conversations' markdown images into 404s after the 72h default.
    #[tokio::test]
    async fn test_cleanup_keeps_referenced_flat_files() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        std::fs::create_dir_all(&images_dir).unwrap();

        // An "old" chat upload + an "old" image_edit output (mtime pushed back).
        let chat_img = create_test_image_file(&images_dir, "chat-abc123def.png");
        let edit_img =
            create_test_image_file(&images_dir, "9c8b7a6e-1111-2222-3333-444455556666.png");
        let old = SystemTime::now() - Duration::from_secs(100 * 3600);
        for f in [&chat_img, &edit_img] {
            let fh = std::fs::File::open(f).unwrap();
            fh.set_times(std::fs::FileTimes::new().set_modified(old))
                .unwrap();
        }

        // Unreferenced old flat file — still collectible.
        let orphan = create_test_image_file(&images_dir, "orphan-hash-no-ref.jpg");
        let fh = std::fs::File::open(&orphan).unwrap();
        fh.set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(fh);

        let mut protected = std::collections::HashSet::new();
        protected.insert("chat-abc123def.png".to_string());
        protected.insert("9c8b7a6e-1111-2222-3333-444455556666.png".to_string());

        let (deleted, _) = cleanup_expired_images_with_protection(&images_dir, 2, &protected)
            .await
            .unwrap();

        assert!(
            chat_img.exists(),
            "session-referenced chat upload must survive"
        );
        assert!(
            edit_img.exists(),
            "referenced image_edit output must survive"
        );
        assert!(
            !orphan.exists(),
            "unreferenced old flat file is still collected"
        );
        assert_eq!(deleted, 1);
    }

    #[test]
    fn test_extract_image_refs() {
        let mut out = std::collections::HashSet::new();
        extract_image_refs(
            "水印已添加 ![image](/api/images/chat-abc.png)。详情见 /api/images/dev/m/1.jpg 和 [link](/api/images/9c8b-uuid.png) 尾随",
            &mut out,
        );
        assert!(out.contains("chat-abc.png"));
        assert!(
            out.contains("dev/m/1.jpg"),
            "three-segment refs extract whole path"
        );
        assert!(out.contains("9c8b-uuid.png"));
        assert_eq!(out.len(), 3);
    }

    #[tokio::test]
    async fn test_cleanup_keeps_new_image_stamped_in_seconds() {
        // Regression (real production bug): ingest adapters stamp image
        // filenames with a SECOND-granularity `now.timestamp()` (mqtt.rs /
        // webhook.rs), NOT milliseconds. Pre-fix, cleanup treated the filename
        // ts as milliseconds, so a brand-new image (ts ~= 1.75e9 seconds) parsed
        // as 1970-01-21 and was ALWAYS deleted → every recent image returned
        // "image not found" on download. Cleanup must interpret the filename ts
        // as SECONDS to match what save_image_binary actually writes.
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let metric_dir = create_test_dir_structure(&images_dir);

        // Brand-new image, filename ts in SECONDS (exactly as production writes).
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let fresh = create_test_image_file(&metric_dir, &format!("{}.jpg", now_secs));

        // 72h retention — a seconds-old image MUST survive.
        let (deleted, _) = cleanup_expired_images(&images_dir, 72).await.unwrap();

        assert!(
            fresh.exists(),
            "new second-granularity image must NOT be deleted"
        );
        assert_eq!(
            deleted, 0,
            "nothing should be deleted for a brand-new image"
        );
    }

    #[test]
    fn test_extract_image_refs_strips_query_and_fragment() {
        let mut out = std::collections::HashSet::new();
        extract_image_refs(
            "![a](/api/images/chat-abc.png?v=123&size=lg#top) and /api/images/cam-1/image/1000.jpg#preview and /api/images/cam-2/snap/2000.webp?t=9",
            &mut out,
        );
        assert!(out.contains("chat-abc.png"));
        assert!(out.contains("cam-1/image/1000.jpg"));
        assert!(out.contains("cam-2/snap/2000.webp"));
        assert_eq!(out.len(), 3);
    }

    #[tokio::test]
    async fn test_cleanup_protects_msg_images_and_three_segment_paths() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let images_dir = temp_dir.path().join("images");
        let cam_metric_dir = images_dir.join("cam-01").join("image");
        fs::create_dir_all(&cam_metric_dir).unwrap();

        let old = SystemTime::now() - Duration::from_secs(100 * 3600);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let expired_ts = now - 100 * 3600;

        // 1. User-uploaded chat photo referenced ONLY in msg.images
        let chat_photo = create_test_image_file(&images_dir, "chat-userupload99.png");
        let fh = File::open(&chat_photo).unwrap();
        fh.set_times(fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(fh);

        // 2. Expired 3-segment device snapshot referenced ONLY in msg.round_contents
        let protected_snap_name = format!("{}.jpg", expired_ts);
        let protected_snap = create_test_image_file(&cam_metric_dir, &protected_snap_name);

        // 3. Unreferenced expired 3-segment device snapshot — MUST be deleted
        let orphan_snap =
            create_test_image_file(&cam_metric_dir, &format!("{}.jpg", expired_ts - 10));

        // Populate a real SessionStore + AgentStore
        let session_db_path = temp_dir.path().join("sessions.redb");
        let session_store = neomind_storage::SessionStore::open(&session_db_path).unwrap();
        let agent_store = neomind_storage::AgentStore::memory().unwrap();

        let mut user_msg = neomind_storage::SessionMessage::user("check my upload");
        user_msg.images = Some(vec![neomind_storage::SessionMessageImage {
            data: "/api/images/chat-userupload99.png?v=2".to_string(),
            mime_type: Some("image/png".to_string()),
            caption: None,
        }]);

        let mut assistant_msg = neomind_storage::SessionMessage::assistant("analyzed");
        assistant_msg.round_contents = Some(serde_json::json!({
            "1": format!("Frame: ![snap](/api/images/cam-01/image/{}#zoom)", protected_snap_name)
        }));

        session_store
            .save_history("sess-protect-test", &[user_msg, assistant_msg])
            .unwrap();

        let protected = collect_referenced_image_files(&session_store, &agent_store).await;
        assert!(
            protected.contains("chat-userupload99.png"),
            "msg.images ref must be collected: {:?}",
            protected
        );
        assert!(
            protected.contains(&format!("cam-01/image/{}", protected_snap_name)),
            "round_contents 3-segment ref must be collected: {:?}",
            protected
        );

        let (deleted, _) = cleanup_expired_images_with_protection(&images_dir, 2, &protected)
            .await
            .unwrap();

        assert!(
            chat_photo.exists(),
            "user chat upload referenced via msg.images must survive cleanup"
        );
        assert!(
            protected_snap.exists(),
            "3-segment <device>/<metric>/<file> referenced via round_contents must survive cleanup"
        );
        assert!(
            !orphan_snap.exists(),
            "unreferenced expired 3-segment snapshot must be deleted"
        );
        assert_eq!(deleted, 1);
    }

    #[tokio::test]
    async fn test_cleanup_protects_tool_call_images_and_expires_ms_filenames() {
        let temp_dir = tempfile::tempdir().unwrap();
        let images_dir = temp_dir.path().join("images");
        let cam_dir = images_dir.join("cam-ms").join("image");
        std::fs::create_dir_all(&cam_dir).unwrap();

        let old_ms_ts = (chrono::Utc::now().timestamp() - 72 * 3600) * 1000;
        let ms_expired = cam_dir.join(format!("{old_ms_ts}.jpg"));
        std::fs::write(&ms_expired, b"expired-ms").unwrap();

        let tc_protected_name = format!("{}.jpg", chrono::Utc::now().timestamp() - 72 * 3600);
        let tc_protected = cam_dir.join(&tc_protected_name);
        std::fs::write(&tc_protected, b"tool-call-protected").unwrap();

        let session_store =
            neomind_storage::SessionStore::open(temp_dir.path().join("sessions.redb")).unwrap();
        let agent_store =
            neomind_storage::AgentStore::open(temp_dir.path().join("agents.redb")).unwrap();
        let mut assistant_msg = neomind_storage::SessionMessage::assistant("inspected");
        assistant_msg.tool_calls = Some(vec![serde_json::json!({
            "name": "vision",
            "arguments": {"image": format!("/api/images/cam-ms/image/{tc_protected_name}")},
            "result": {"analysis": "ok"},
        })]);
        session_store
            .save_history("sess-tc-protect", &[assistant_msg])
            .unwrap();

        let protected = collect_referenced_image_files(&session_store, &agent_store).await;
        assert!(protected.contains(&format!("cam-ms/image/{tc_protected_name}")));

        let (deleted, _) = cleanup_expired_images_with_protection(&images_dir, 2, &protected)
            .await
            .unwrap();
        assert!(tc_protected.exists());
        assert!(!ms_expired.exists());
        assert_eq!(deleted, 1);
    }

    #[tokio::test]
    async fn test_enforce_image_quota_evicts_oldest_and_respects_protection() {
        let temp_dir = tempfile::tempdir().unwrap();
        let images_dir = temp_dir.path().join("images");
        let cam_dir = images_dir.join("cam-q").join("image");
        std::fs::create_dir_all(&cam_dir).unwrap();

        let now = chrono::Utc::now().timestamp();
        let oldest = cam_dir.join(format!("{}.jpg", now - 300));
        let middle = cam_dir.join(format!("{}.jpg", now - 200));
        let newest = cam_dir.join(format!("{}.jpg", now - 100));
        let protected_file = cam_dir.join(format!("{}.jpg", now - 400));
        let fresh_tmp = cam_dir.join(".tmp.inflight");
        let payload = vec![b'x'; 1024];

        for p in [&protected_file, &oldest, &middle, &newest, &fresh_tmp] {
            std::fs::write(p, &payload).unwrap();
        }

        let stats = compute_images_storage_stats_with_flag(&images_dir, false);
        assert_eq!(stats.file_count, 5);
        assert_eq!(stats.total_bytes, 5 * 1024);

        let mut protected = std::collections::HashSet::new();
        protected.insert(format!(
            "cam-q/image/{}",
            protected_file.file_name().unwrap().to_string_lossy()
        ));

        // Cap at 3 KiB: protected (1 KiB) + fresh_tmp (1 KiB) + newest (1 KiB) survive;
        // oldest + middle are evicted.
        let res = enforce_image_quota_with_protection(&images_dir, 3 * 1024, &protected)
            .await
            .unwrap();
        assert_eq!(res.files_deleted, 2);
        assert_eq!(res.bytes_reclaimed, 2 * 1024);
        assert_eq!(res.remaining_bytes, 3 * 1024);
        assert_eq!(res.protected_bytes, 2 * 1024);
        assert!(protected_file.exists());
        assert!(fresh_tmp.exists());
        assert!(newest.exists());
        assert!(!oldest.exists());
        assert!(!middle.exists());
    }

    #[test]
    fn test_collect_latest_device_metric_images_preserves_newest_per_device_metric() {
        let temp_dir = tempfile::tempdir().unwrap();
        let images_dir = temp_dir.path().join("images");
        let m1 = images_dir.join("cam-1").join("values.image");
        let m2 = images_dir.join("cam-2").join("snap");
        fs::create_dir_all(&m1).unwrap();
        fs::create_dir_all(&m2).unwrap();

        let now = chrono::Utc::now().timestamp();
        create_test_image_file(&m1, &format!("{}_old.jpg", now - 200));
        let m1_newest_name = format!("{}_new.jpg", now - 10);
        create_test_image_file(&m1, &m1_newest_name);
        create_test_image_file(&m1, ".tmp.9999999999");

        let m2_newest_name = format!("{}_only.png", now - 500);
        create_test_image_file(&m2, &m2_newest_name);

        // Flat top-level file must be ignored by device/metric latest selector.
        create_test_image_file(&images_dir, "chat-flat.png");

        let latest = collect_latest_device_metric_images(&images_dir);
        assert_eq!(latest.len(), 2);
        assert!(latest.contains(&format!("cam-1/values.image/{m1_newest_name}")));
        assert!(latest.contains(&format!("cam-2/snap/{m2_newest_name}")));
        assert!(!latest.contains("chat-flat.png"));
    }

    #[test]
    fn test_collect_recent_images_respects_grace_window() {
        let temp_dir = tempfile::tempdir().unwrap();
        let images_dir = temp_dir.path().join("images");
        let cam_dir = images_dir.join("cam-r").join("image");
        fs::create_dir_all(&cam_dir).unwrap();

        let now = chrono::Utc::now().timestamp();
        let fresh_name = format!("{}_fresh.jpg", now - 300);
        let old_name = format!("{}_old.jpg", now - 3600);
        create_test_image_file(&cam_dir, &fresh_name);
        create_test_image_file(&cam_dir, &old_name);
        create_test_image_file(&cam_dir, ".tmp.inflight");

        let recent = collect_recent_images(&images_dir, 1800);
        assert!(recent.contains(&format!("cam-r/image/{fresh_name}")));
        assert!(!recent.contains(&format!("cam-r/image/{old_name}")));
        assert!(!recent.contains("cam-r/image/.tmp.inflight"));
        assert!(collect_recent_images(&images_dir, 0).is_empty());

        // SameReport `;report_id=...` suffix must be stripped when extracting protected refs.
        let mut refs = std::collections::HashSet::new();
        extract_image_refs(
            "vision_path=/api/images/cam-1/values.image/1700000.jpg;report_id=rep_42?foo=1#bar",
            &mut refs,
        );
        assert!(refs.contains("cam-1/values.image/1700000.jpg"));
    }
}

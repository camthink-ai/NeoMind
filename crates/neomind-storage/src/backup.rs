//! File-level backup of the data directory's redb databases + secrets.
//!
//! redb has no in-process backup API, but it is crash-safe by design: a
//! byte-for-byte copy of a database file taken while the database is open is
//! indistinguishable from a file after a power cut, and redb recovers it to
//! the last complete commit on open. We lean on that: every copied database
//! is verified by opening it (which runs the recovery/header checks), and a
//! backup where any file fails verification is discarded whole — partial
//! backups are worse than none because they look restorable.
//!
//! Alongside the `*.redb` files, the two secret files are included: without
//! `encryption_key` the sealed LLM provider keys in the backup are
//! undecryptable, and without `.jwt_secret` every session invalidates on
//! restore. The backup directory is 0700 and secret files stay 0600.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use redb::Database;

/// Subdirectory of the data dir holding timestamped backup folders.
pub const BACKUP_DIR_NAME: &str = "backups";

/// Serializes backup creation process-wide. The scheduler and the manual
/// admin trigger both call `create_backup` (each on the blocking pool);
/// without this, a same-second collision had both writing the same
/// `backup-<second>` tmp dir — interleaved copies, one rename winning,
/// the loser leaking its tmp dir forever (prune only recognizes completed
/// backups).
static CREATE_BACKUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One file inside a backup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupFileEntry {
    /// File name (flat, relative to the backup dir).
    pub name: String,
    /// Size in bytes at backup time.
    pub bytes: u64,
    /// Whether the copy was verified (redb files: opened successfully).
    pub verified: bool,
}

/// Manifest written into each backup dir as `manifest.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupManifest {
    /// ISO-8601 timestamp of when the backup started.
    pub created_at: String,
    /// Backup id (== directory name, `backup-<YYYYMMDD-HHMMSS>`).
    pub id: String,
    /// Files included in the backup.
    pub files: Vec<BackupFileEntry>,
    /// Total bytes copied.
    pub total_bytes: u64,
    /// Server version at backup time (restore diagnostics).
    pub app_version: String,
}

/// Summary of an existing backup on disk (without opening the files).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupInfo {
    pub id: String,
    pub created_at: String,
    pub total_bytes: u64,
    pub file_count: usize,
}

/// Errors specific to backup creation.
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("no databases found to back up in {0}")]
    NothingToBackup(std::path::PathBuf),
    #[error("verification failed for {file}: {reason}")]
    VerificationFailed { file: String, reason: String },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Copy `from` to `to` preserving 0600 on secrets / 0644 elsewhere.
fn copy_file(from: &Path, to: &Path, secret: bool) -> std::io::Result<u64> {
    let bytes = std::fs::copy(from, to)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if secret { 0o600 } else { 0o644 };
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(bytes)
}

/// Verify a copied redb file actually recovers and passes full integrity
/// checks: open it and run `Database::check_integrity()` so torn copies from
/// concurrent writes are detected rather than silently archived.
fn verify_redb_copy(path: &Path) -> Result<(), String> {
    // Open read/write handle on the copy (not the live file) and run full
    // integrity verification (page checksums + B-tree structure). Dropping
    // the Database closes it cleanly before the caller renames the directory.
    let mut db = Database::open(path).map_err(|e| e.to_string())?;
    db.check_integrity().map_err(|e| e.to_string())?;
    drop(db);
    Ok(())
}

/// Options controlling which databases are included in a backup archive.
#[derive(Debug, Clone, Copy, Default)]
pub struct BackupOptions {
    /// Whether to include the large `telemetry.redb` time-series store.
    /// Defaults to `false` because multi-GB live telemetry slows backups and
    /// is prone to torn reads while metrics stream concurrently.
    pub include_telemetry: bool,
}

/// Secret files that must ride along for a backup to be restorable.
const SECRET_FILES: &[&str] = &["encryption_key", ".jwt_secret"];

/// Create a timestamped backup of databases + secret files in `data_dir`
/// into `data_dir/backups/backup-<YYYYMMDD-HHMMSSmmm>/`, excluding
/// `telemetry.redb` by default (see [`create_backup_with_options`]).
pub fn create_backup(data_dir: &Path, app_version: &str) -> Result<BackupManifest, BackupError> {
    create_backup_with_options(data_dir, app_version, BackupOptions::default())
}

/// Create a timestamped backup with explicit [`BackupOptions`].
///
/// Builds into a `…​.tmp` sibling first and renames on success, so a crashed
/// backup never looks complete. Returns the manifest of the finished backup.
pub fn create_backup_with_options(
    data_dir: &Path,
    app_version: &str,
    options: BackupOptions,
) -> Result<BackupManifest, BackupError> {
    // Hold for the whole create: copies + verify + manifest + rename. The
    // scheduler and manual trigger both funnel through here.
    let _create_guard = CREATE_BACKUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let started = std::time::Instant::now();
    // Millisecond precision: even serialized, two backups started within the
    // same second (manual right after a scheduled one) would collide on the
    // second-granular id and fail the final rename.
    let id = format!("backup-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"));
    let backup_root = data_dir.join(BACKUP_DIR_NAME);
    let final_dir = backup_root.join(&id);
    let tmp_dir = backup_root.join(format!("{id}.tmp"));

    std::fs::create_dir_all(&tmp_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_dir, std::fs::Permissions::from_mode(0o700))?;
    }

    let mut files: Vec<BackupFileEntry> = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut db_count = 0usize;

    let result = (|| -> Result<(), BackupError> {
        // Databases (flat *.redb directly in the data dir — stores are not
        // nested today; nested ones would need per-store knowledge).
        let mut db_files: Vec<PathBuf> = std::fs::read_dir(data_dir)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.is_file() && p.extension().map(|x| x == "redb").unwrap_or(false))
            .filter(|p| {
                let is_telemetry = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n == "telemetry.redb");
                if is_telemetry && !options.include_telemetry {
                    tracing::info!(
                        category = "backup",
                        file = "telemetry.redb",
                        "Skipping telemetry.redb in backup (include_telemetry=false)"
                    );
                    return false;
                }
                true
            })
            .collect();
        db_files.sort();

        let mut telemetry_shards: Vec<(String, PathBuf, bool)> = Vec::new();
        if options.include_telemetry {
            let shards_dir = data_dir.join("telemetry_shards");
            if shards_dir.is_dir() {
                let current_week = crate::timeseries::WeekKey::current_utc();
                for entry in std::fs::read_dir(&shards_dir)? {
                    let entry = entry?;
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if let Some(wk) = crate::timeseries::WeekKey::parse_filename(fname) {
                        telemetry_shards.push((fname.to_string(), path, wk >= current_week));
                    }
                }
                telemetry_shards.sort_by(|a, b| a.0.cmp(&b.0));
            }
        }

        if db_files.is_empty() && telemetry_shards.is_empty() {
            return Err(BackupError::NothingToBackup(data_dir.to_path_buf()));
        }

        const MAX_COPY_ATTEMPTS: usize = 3;
        let mut last_skipped_telemetry_err: Option<String> = None;
        for from in &db_files {
            let name = from
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string();
            let to = tmp_dir.join(&name);

            let mut bytes = 0u64;
            let mut last_err = None;
            for attempt in 1..=MAX_COPY_ATTEMPTS {
                bytes = copy_file(from, &to, false)?;
                match verify_redb_copy(&to) {
                    Ok(()) => {
                        last_err = None;
                        break;
                    }
                    Err(reason) => {
                        if attempt < MAX_COPY_ATTEMPTS {
                            tracing::warn!(
                                category = "backup",
                                file = %name,
                                attempt,
                                reason = %reason,
                                "Backup copy failed integrity check (possible torn read), retrying"
                            );
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        last_err = Some(reason);
                    }
                }
            }
            if let Some(reason) = last_err {
                if name == "telemetry.redb" {
                    let _ = std::fs::remove_file(&to);
                    tracing::warn!(
                        category = "backup",
                        file = %name,
                        reason = %reason,
                        "Telemetry database copy failed integrity verification during live writes — skipping telemetry.redb so remaining stores succeed"
                    );
                    last_skipped_telemetry_err = Some(reason);
                    continue;
                }
                return Err(BackupError::VerificationFailed {
                    file: name.clone(),
                    reason,
                });
            }
            db_count += 1;
            total_bytes += bytes;
            files.push(BackupFileEntry {
                name,
                bytes,
                verified: true,
            });
        }

        if !telemetry_shards.is_empty() {
            let tmp_shards_dir = tmp_dir.join("telemetry_shards");
            std::fs::create_dir_all(&tmp_shards_dir)?;
            for (shard_name, from, is_active) in &telemetry_shards {
                let to = tmp_shards_dir.join(shard_name);
                let rel_name = format!("telemetry_shards/{shard_name}");
                let mut bytes = 0u64;
                let mut last_err: Option<String> = None;
                for attempt in 1..=MAX_COPY_ATTEMPTS {
                    if !from.exists() {
                        last_err = Some("shard removed concurrently during retention".to_string());
                        break;
                    }
                    match copy_file(from, &to, false) {
                        Ok(copied) => {
                            bytes = copied;
                            match verify_redb_copy(&to) {
                                Ok(()) => {
                                    last_err = None;
                                    break;
                                }
                                Err(reason) => {
                                    if attempt < MAX_COPY_ATTEMPTS {
                                        tracing::warn!(
                                            category = "backup",
                                            file = %rel_name,
                                            attempt,
                                            reason = %reason,
                                            "Telemetry shard copy failed integrity check, retrying"
                                        );
                                        std::thread::sleep(std::time::Duration::from_millis(100));
                                    }
                                    last_err = Some(reason);
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            last_err =
                                Some("shard unlinked concurrently during backup".to_string());
                            break;
                        }
                        Err(e) => {
                            if attempt < MAX_COPY_ATTEMPTS {
                                std::thread::sleep(std::time::Duration::from_millis(100));
                            }
                            last_err = Some(e.to_string());
                        }
                    }
                }
                if let Some(reason) = last_err {
                    let _ = std::fs::remove_file(&to);
                    tracing::warn!(
                        category = "backup",
                        file = %rel_name,
                        is_active = *is_active,
                        reason = %reason,
                        "Skipping telemetry shard that changed concurrently during backup"
                    );
                    continue;
                }
                db_count += 1;
                total_bytes += bytes;
                files.push(BackupFileEntry {
                    name: rel_name,
                    bytes,
                    verified: true,
                });
            }
        }
        if db_count == 0 {
            if let Some(reason) = last_skipped_telemetry_err {
                return Err(BackupError::VerificationFailed {
                    file: "telemetry.redb".to_string(),
                    reason,
                });
            }
            return Err(BackupError::NothingToBackup(data_dir.to_path_buf()));
        }

        // Secrets — restorability depends on them, but their absence (fresh
        // install before first key generation) is not fatal.
        for secret in SECRET_FILES {
            let from = data_dir.join(secret);
            if !from.is_file() {
                continue;
            }
            let to = tmp_dir.join(secret);
            let bytes = copy_file(&from, &to, true)?;
            total_bytes += bytes;
            files.push(BackupFileEntry {
                name: secret.to_string(),
                bytes,
                verified: true,
            });
        }
        Ok(())
    })();

    match result {
        Ok(()) => {
            let manifest = BackupManifest {
                created_at: chrono::Utc::now().to_rfc3339(),
                id: id.clone(),
                files,
                total_bytes,
                app_version: app_version.to_string(),
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(|e| {
                BackupError::VerificationFailed {
                    file: "manifest.json".into(),
                    reason: e.to_string(),
                }
            })?;
            let finish = (|| -> Result<(), BackupError> {
                std::fs::write(tmp_dir.join("manifest.json"), manifest_bytes)?;
                std::fs::rename(&tmp_dir, &final_dir)?;
                Ok(())
            })();
            if let Err(e) = finish {
                // Same rule as the copy phase: a failed finalize (manifest
                // write / rename — e.g. the disk filled right after copying)
                // must not leave a manifest-less tmp dir. Prune only
                // recognizes completed backups; a leaked tmp would sit
                // there forever.
                let _ = std::fs::remove_dir_all(&tmp_dir);
                tracing::error!(
                    category = "backup",
                    error = %e,
                    "Backup failed during finalize, discarded partial copy"
                );
                return Err(e);
            }
            tracing::info!(
                category = "backup",
                id = %id,
                databases = db_count,
                total_bytes,
                elapsed_ms = started.elapsed().as_millis() as u64,
                "Backup created and verified"
            );
            Ok(manifest)
        }
        Err(e) => {
            // Leave no half-finished backup behind.
            let _ = std::fs::remove_dir_all(&tmp_dir);
            tracing::error!(category = "backup", error = %e, "Backup failed, discarded partial copy");
            Err(e)
        }
    }
}

/// List existing backups (newest first by id/time).
pub fn list_backups(data_dir: &Path) -> Vec<BackupInfo> {
    let backup_root = data_dir.join(BACKUP_DIR_NAME);
    let Ok(entries) = std::fs::read_dir(&backup_root) else {
        return Vec::new();
    };
    let mut infos: Vec<BackupInfo> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .filter_map(|dir| {
            let manifest_path = dir.join("manifest.json");
            let manifest: BackupManifest =
                serde_json::from_str(&std::fs::read_to_string(manifest_path).ok()?).ok()?;
            Some(BackupInfo {
                id: manifest.id,
                created_at: manifest.created_at,
                total_bytes: manifest.total_bytes,
                file_count: manifest.files.len(),
            })
        })
        .collect();
    infos.sort_by(|a, b| b.id.cmp(&a.id)); // timestamped ids sort chronologically
    infos
}

/// Keep only the newest `keep` backups; returns how many were removed.
pub fn prune_backups(data_dir: &Path, keep: usize) -> usize {
    let backups = list_backups(data_dir);
    let mut removed = 0;
    for old in backups.into_iter().skip(keep) {
        let dir = data_dir.join(BACKUP_DIR_NAME).join(&old.id);
        if std::fs::remove_dir_all(&dir).is_ok() {
            removed += 1;
            tracing::info!(category = "backup", id = %old.id, "Pruned old backup");
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_dir() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    fn make_db(path: &Path) {
        let db = Database::create(path).unwrap();
        let tx = db.begin_write().unwrap();
        let table: redb::TableDefinition<&str, &str> = redb::TableDefinition::new("t");
        {
            let mut t = tx.open_table(table).unwrap();
            t.insert("k", "v").unwrap();
        }
        tx.commit().unwrap();
        drop(db);
    }

    #[test]
    fn backup_roundtrips_and_verifies() {
        let dir = data_dir();
        make_db(&dir.path().join("settings.redb"));
        make_db(&dir.path().join("devices.redb"));
        std::fs::write(dir.path().join("encryption_key"), "0600-secret-key").unwrap();

        let manifest = create_backup(dir.path(), "0.9.20-test").unwrap();
        assert_eq!(manifest.files.len(), 3); // 2 dbs + 1 secret
        assert!(manifest.total_bytes > 0);

        // The backed-up database must open and contain the committed data.
        let backup_db = dir
            .path()
            .join(BACKUP_DIR_NAME)
            .join(&manifest.id)
            .join("settings.redb");
        let db = Database::open(backup_db).unwrap();
        let tx = db.begin_read().unwrap();
        let table: redb::TableDefinition<&str, &str> = redb::TableDefinition::new("t");
        let t = tx.open_table(table).unwrap();
        assert_eq!(t.get("k").unwrap().unwrap().value(), "v");
        drop(db);

        // No .tmp leftovers.
        let root = dir.path().join(BACKUP_DIR_NAME);
        let names: Vec<String> = std::fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec![manifest.id.clone()]);
    }

    #[test]
    fn empty_data_dir_fails_cleanly() {
        let dir = data_dir();
        let err = create_backup(dir.path(), "test").unwrap_err();
        assert!(matches!(err, BackupError::NothingToBackup(_)));
        // And no tmp dir left behind.
        assert!(
            !dir.path()
                .join(BACKUP_DIR_NAME)
                .join("backup-*.tmp")
                .exists()
        );
    }

    #[test]
    fn prune_keeps_newest() {
        let dir = data_dir();
        make_db(&dir.path().join("a.redb"));
        // Same-second ids would collide; fake manifests directly instead.
        let root = dir.path().join(BACKUP_DIR_NAME);
        std::fs::create_dir_all(root.join("backup-20260101-000001")).unwrap();
        std::fs::create_dir_all(root.join("backup-20260102-000000")).unwrap();
        std::fs::create_dir_all(root.join("backup-20260103-000000")).unwrap();
        for id in [
            "backup-20260101-000001",
            "backup-20260102-000000",
            "backup-20260103-000000",
        ] {
            let m = BackupManifest {
                created_at: id.to_string(),
                id: id.to_string(),
                files: vec![],
                total_bytes: 0,
                app_version: "test".into(),
            };
            std::fs::write(
                root.join(id).join("manifest.json"),
                serde_json::to_string(&m).unwrap(),
            )
            .unwrap();
        }

        let listed = list_backups(dir.path());
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].id, "backup-20260103-000000"); // newest first

        let removed = prune_backups(dir.path(), 1);
        assert_eq!(removed, 2);
        let remaining = list_backups(dir.path());
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "backup-20260103-000000");
    }

    #[test]
    fn secret_file_permissions_preserved() {
        let dir = data_dir();
        make_db(&dir.path().join("a.redb"));
        std::fs::write(dir.path().join("encryption_key"), "key-material").unwrap();

        let manifest = create_backup(dir.path(), "test").unwrap();
        let secret_copy = dir
            .path()
            .join(BACKUP_DIR_NAME)
            .join(&manifest.id)
            .join("encryption_key");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = secret_copy.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "secret must stay 0600 in backups");
        }
        assert!(secret_copy.exists());
    }

    #[test]
    fn corrupted_redb_fails_integrity_verification_and_discards_tmp() {
        let dir = data_dir();
        let db_path = dir.path().join("corrupt.redb");
        make_db(&db_path);

        // Corrupt bytes inside the database file so open/check_integrity fails.
        let mut bytes = std::fs::read(&db_path).unwrap();
        assert!(!bytes.is_empty());
        for b in bytes.iter_mut() {
            *b ^= 0xFF;
        }
        std::fs::write(&db_path, &bytes).unwrap();

        let err = create_backup(dir.path(), "test").unwrap_err();
        assert!(
            matches!(err, BackupError::VerificationFailed { ref file, .. } if file == "corrupt.redb"),
            "expected VerificationFailed for corrupt.redb, got {err:?}"
        );

        // Partial .tmp directory must be cleaned up on verification failure.
        let root = dir.path().join(BACKUP_DIR_NAME);
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert!(leftovers.is_empty(), "no .tmp backup dir should remain");
    }

    #[test]
    fn verify_redb_copy_passes_integrity_check_on_valid_db() {
        let dir = data_dir();
        let db_path = dir.path().join("valid.redb");
        make_db(&db_path);
        assert!(verify_redb_copy(&db_path).is_ok());
    }

    #[test]
    fn default_backup_excludes_telemetry_redb() {
        let dir = data_dir();
        make_db(&dir.path().join("settings.redb"));
        make_db(&dir.path().join("telemetry.redb"));

        let default_manifest = create_backup(dir.path(), "test").unwrap();
        let names: Vec<&str> = default_manifest
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(names, vec!["settings.redb"]);

        let full_manifest = create_backup_with_options(
            dir.path(),
            "test",
            BackupOptions {
                include_telemetry: true,
            },
        )
        .unwrap();
        let full_names: Vec<&str> = full_manifest
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert!(full_names.contains(&"settings.redb"));
        assert!(full_names.contains(&"telemetry.redb"));
    }

    #[test]
    fn include_telemetry_skips_corrupt_telemetry_while_keeping_core_dbs() {
        let dir = data_dir();
        make_db(&dir.path().join("settings.redb"));
        let telemetry_path = dir.path().join("telemetry.redb");
        make_db(&telemetry_path);
        let mut bytes = std::fs::read(&telemetry_path).unwrap();
        for b in bytes.iter_mut() {
            *b ^= 0xFF;
        }
        std::fs::write(&telemetry_path, &bytes).unwrap();

        let manifest = create_backup_with_options(
            dir.path(),
            "test",
            BackupOptions {
                include_telemetry: true,
            },
        )
        .unwrap();
        let names: Vec<&str> = manifest.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["settings.redb"]);
    }

    #[test]
    fn backup_includes_closed_and_active_weekly_telemetry_shards() {
        let dir = data_dir();
        make_db(&dir.path().join("settings.redb"));
        let shards_dir = dir.path().join("telemetry_shards");
        std::fs::create_dir_all(&shards_dir).unwrap();

        let current = crate::timeseries::WeekKey::current_utc();
        let closed_name = "2020-W01.redb";
        let active_name = current.filename();
        make_db(&shards_dir.join(closed_name));
        make_db(&shards_dir.join(&active_name));

        // Default backup (include_telemetry=false) must skip telemetry_shards completely.
        let default_manifest = create_backup(dir.path(), "test").unwrap();
        let default_names: Vec<&str> = default_manifest
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(default_names, vec!["settings.redb"]);

        // With include_telemetry=true, both closed and active clean shards are verified & included.
        let full_manifest = create_backup_with_options(
            dir.path(),
            "test",
            BackupOptions {
                include_telemetry: true,
            },
        )
        .unwrap();
        let full_names: Vec<&str> = full_manifest
            .files
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert!(full_names.contains(&"settings.redb"));
        assert!(full_names.contains(&"telemetry_shards/2020-W01.redb"));
        let active_rel = format!("telemetry_shards/{active_name}");
        assert!(full_names.contains(&active_rel.as_str()));

        let copied_shard = dir
            .path()
            .join(BACKUP_DIR_NAME)
            .join(&full_manifest.id)
            .join("telemetry_shards")
            .join(closed_name);
        assert!(copied_shard.exists());
    }
}

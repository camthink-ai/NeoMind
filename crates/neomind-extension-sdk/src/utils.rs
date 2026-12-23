//! Utility functions for extension development

/// Get current timestamp in milliseconds
pub fn current_timestamp_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Get current timestamp in seconds
pub fn current_timestamp_secs() -> i64 {
    current_timestamp_ms() / 1000
}

/// Format bytes as human-readable size
pub fn format_bytes(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;
    const GB: u64 = MB * 1024;

    if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.2} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.2} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

/// Format duration in milliseconds to human-readable string
pub fn format_duration_ms(ms: u64) -> String {
    const SECOND: u64 = 1000;
    const MINUTE: u64 = SECOND * 60;
    const HOUR: u64 = MINUTE * 60;
    const DAY: u64 = HOUR * 24;

    if ms >= DAY {
        format!("{:.1}d", ms as f64 / DAY as f64)
    } else if ms >= HOUR {
        format!("{:.1}h", ms as f64 / HOUR as f64)
    } else if ms >= MINUTE {
        format!("{:.1}m", ms as f64 / MINUTE as f64)
    } else if ms >= SECOND {
        format!("{:.1}s", ms as f64 / SECOND as f64)
    } else {
        format!("{}ms", ms)
    }
}

/// Resolve an extension's persistent data directory from environment variables:
/// 1. `NEOMIND_EXTENSION_DATA_DIR` (if set and non-empty)
/// 2. `NEOMIND_EXTENSION_DIR/data` (if set and non-empty)
/// 3. `NEOMIND_DATA_DIR/extensions/<safe_id>/data` (if set and non-empty)
/// 4. Relative fallback `"data"`
fn resolve_extension_data_dir_with<F>(extension_id: &str, get_env: F) -> std::path::PathBuf
where
    F: Fn(&str) -> Option<String>,
{
    use std::path::{Component, Path, PathBuf};

    let non_empty = |key: &str| -> Option<String> {
        get_env(key).and_then(|v| {
            let trimmed = v.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
    };

    if let Some(dir) = non_empty("NEOMIND_EXTENSION_DATA_DIR") {
        return PathBuf::from(dir);
    }
    if let Some(ext_dir) = non_empty("NEOMIND_EXTENSION_DIR") {
        return PathBuf::from(ext_dir).join("data");
    }
    if let Some(data_dir) = non_empty("NEOMIND_DATA_DIR") {
        let mut comps = Path::new(extension_id).components();
        let safe_id = match (comps.next(), comps.next()) {
            (Some(Component::Normal(_)), None) => extension_id,
            _ => "extension",
        };
        return PathBuf::from(data_dir)
            .join("extensions")
            .join(safe_id)
            .join("data");
    }
    PathBuf::from("data")
}

/// Resolve and ensure the extension's persistent data directory exists.
///
/// Resolution order:
/// 1. `NEOMIND_EXTENSION_DATA_DIR`
/// 2. `NEOMIND_EXTENSION_DIR/data`
/// 3. `NEOMIND_DATA_DIR/extensions/<extension_id>/data`
/// 4. `"data"`
pub fn extension_data_dir(extension_id: &str) -> std::path::PathBuf {
    let dir = resolve_extension_data_dir_with(extension_id, |k| std::env::var(k).ok());
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn migrate_legacy_root_file_in(
    data_dir: &std::path::Path,
    legacy_root: Option<&std::path::Path>,
    filename: &str,
) -> std::path::PathBuf {
    use std::path::{Component, Path};

    let target = data_dir.join(filename);
    let mut comps = Path::new(filename).components();
    let is_single_normal = matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    );
    if !is_single_normal {
        return target;
    }

    if std::fs::symlink_metadata(&target).is_err() {
        if let Some(root) = legacy_root {
            let legacy = root.join(filename);
            if legacy != target
                && std::fs::symlink_metadata(&legacy)
                    .map(|m| m.is_file())
                    .unwrap_or(false)
                && std::fs::rename(&legacy, &target).is_err()
            {
                static MIGRATE_NONCE: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let seq = MIGRATE_NONCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let tmp = data_dir.join(format!(
                    ".{}.migrate.{}.{}",
                    filename,
                    std::process::id(),
                    seq
                ));
                let copied = std::fs::copy(&legacy, &tmp).is_ok();
                let renamed = copied && std::fs::rename(&tmp, &target).is_ok();
                if renamed {
                    let _ = std::fs::remove_file(&legacy);
                } else {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
    target
}

/// Return `<data_dir>/<filename>`, performing a one-time migration from
/// `<NEOMIND_EXTENSION_DIR>/<filename>` if the file does not yet exist in
/// `<data_dir>` and the legacy path is a regular file.
pub fn migrate_legacy_root_file(extension_id: &str, filename: &str) -> std::path::PathBuf {
    let data_dir = extension_data_dir(extension_id);
    let legacy_root = std::env::var("NEOMIND_EXTENSION_DIR").ok().and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(std::path::PathBuf::from(trimmed))
        }
    });
    migrate_legacy_root_file_in(&data_dir, legacy_root.as_deref(), filename)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_bytes() {
        assert_eq!(format_bytes(500), "500 B");
        assert_eq!(format_bytes(1024), "1.00 KB");
        assert_eq!(format_bytes(1024 * 1024), "1.00 MB");
    }

    #[test]
    fn test_format_duration() {
        assert_eq!(format_duration_ms(500), "500ms");
        assert_eq!(format_duration_ms(1000), "1.0s");
        assert_eq!(format_duration_ms(60000), "1.0m");
    }

    #[test]
    fn test_resolve_extension_data_dir_priority_and_safety() {
        use std::path::PathBuf;

        let make_env = |data_dir: Option<&'static str>,
                        ext_dir: Option<&'static str>,
                        global_dir: Option<&'static str>| {
            move |key: &str| match key {
                "NEOMIND_EXTENSION_DATA_DIR" => data_dir.map(str::to_string),
                "NEOMIND_EXTENSION_DIR" => ext_dir.map(str::to_string),
                "NEOMIND_DATA_DIR" => global_dir.map(str::to_string),
                _ => None,
            }
        };

        assert_eq!(
            resolve_extension_data_dir_with(
                "modbus",
                make_env(Some("/p/data"), Some("/p/ext"), Some("/p/global"))
            ),
            PathBuf::from("/p/data")
        );
        assert_eq!(
            resolve_extension_data_dir_with(
                "modbus",
                make_env(Some("   "), Some("/p/ext"), Some("/p/global"))
            ),
            PathBuf::from("/p/ext/data")
        );
        assert_eq!(
            resolve_extension_data_dir_with("modbus", make_env(None, Some(""), Some("/p/global"))),
            PathBuf::from("/p/global/extensions/modbus/data")
        );
        assert_eq!(
            resolve_extension_data_dir_with("../evil", make_env(None, None, Some("/p/global"))),
            PathBuf::from("/p/global/extensions/extension/data")
        );
        assert_eq!(
            resolve_extension_data_dir_with("modbus", make_env(None, None, None)),
            PathBuf::from("data")
        );
    }

    #[test]
    fn test_migrate_legacy_root_file_in() {
        let base = std::env::temp_dir().join(format!(
            "neomind-sdk-migrate-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("ext");
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();

        // Migrates regular file when target missing
        std::fs::write(root.join("devices.json"), br#"{"legacy":true}"#).unwrap();
        let target = migrate_legacy_root_file_in(&data, Some(&root), "devices.json");
        assert_eq!(target, data.join("devices.json"));
        assert_eq!(std::fs::read(&target).unwrap(), br#"{"legacy":true}"#);
        assert!(!root.join("devices.json").exists());

        // Preserves existing target file when both exist
        std::fs::write(root.join("config.json"), br#"{"old":1}"#).unwrap();
        std::fs::write(data.join("config.json"), br#"{"new":2}"#).unwrap();
        let cfg_target = migrate_legacy_root_file_in(&data, Some(&root), "config.json");
        assert_eq!(std::fs::read(&cfg_target).unwrap(), br#"{"new":2}"#);
        assert!(root.join("config.json").exists());

        // Ignores legacy == target
        let same_target = migrate_legacy_root_file_in(&root, Some(&root), "config.json");
        assert_eq!(same_target, root.join("config.json"));
        assert_eq!(std::fs::read(&same_target).unwrap(), br#"{"old":1}"#);

        // Rejects path traversal and subdirectories
        std::fs::write(root.join("escape.json"), b"stay").unwrap();
        let _ = migrate_legacy_root_file_in(&data, Some(&root), "../escape.json");
        assert_eq!(std::fs::read(root.join("escape.json")).unwrap(), b"stay");
        assert!(!data.join("escape.json").exists());

        // Ignores directories and symlinks
        std::fs::create_dir_all(root.join("state.dir")).unwrap();
        let _ = migrate_legacy_root_file_in(&data, Some(&root), "state.dir");
        assert!(root.join("state.dir").is_dir());
        assert!(!data.join("state.dir").exists());

        #[cfg(unix)]
        {
            std::fs::write(base.join("real.json"), b"real").unwrap();
            std::os::unix::fs::symlink(base.join("real.json"), root.join("sym.json")).unwrap();
            let _ = migrate_legacy_root_file_in(&data, Some(&root), "sym.json");
            assert!(!data.join("sym.json").exists());
            assert!(std::fs::symlink_metadata(root.join("sym.json")).is_ok());

            // Never follow or overwrite a dangling symlink at the target path
            let dangling_dst = base.join("outside-missing.json");
            std::fs::write(root.join("dangling.json"), b"legacy-data").unwrap();
            std::os::unix::fs::symlink(&dangling_dst, data.join("dangling.json")).unwrap();
            let _ = migrate_legacy_root_file_in(&data, Some(&root), "dangling.json");
            assert!(!dangling_dst.exists());
            assert_eq!(
                std::fs::read(root.join("dangling.json")).unwrap(),
                b"legacy-data"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }
}

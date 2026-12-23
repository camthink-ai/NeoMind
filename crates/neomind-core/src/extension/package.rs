//! NeoMind Extension Package (.nep) parser and installer
//!
//! A .nep (NeoMind Extension Package) is a ZIP archive containing:
//! - manifest.json - Extension metadata
//! - binaries/ - Platform-specific extension binaries
//! - frontend/ - Frontend components and assets
//!
//! # Package Structure
//!
//! ```text
//! {extension-id}-{version}.nep
//! ├── manifest.json
//! ├── binaries/
//! │   ├── darwin_aarch64/
//! │   │   └── extension.dylib
//! │   ├── darwin_x86_64/
//! │   │   └── extension.dylib
//! │   ├── linux_amd64/
//! │   │   └── extension.so
//! │   └── windows_amd64/
//! │       └── extension.dll
//! └── frontend/
//!     ├── dist/
//!     │   ├── bundle.js
//!     │   └── bundle.css
//!     └── assets/
//!         └── icons/
//! ```

use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

use serde::{Deserialize, Serialize};

use crate::extension::types::ExtensionError;

/// Extension package format identifier
pub const PACKAGE_FORMAT: &str = "neomind-extension-package";
/// Current supported ABI version (determines package format compatibility)
/// This single version number controls:
/// - Package format compatibility
/// - FFI interface compatibility
/// - Extension loading compatibility
pub const CURRENT_ABI_VERSION: u32 = 3;
/// Minimum supported ABI version
pub const MIN_ABI_VERSION: u32 = 3;

/// Parsed extension package
#[derive(Debug, Clone)]
pub struct ExtensionPackage {
    /// Package file path (if loaded from file)
    pub path: Option<PathBuf>,
    /// Parsed manifest
    pub manifest: ExtensionPackageManifest,
    /// Package file SHA256 checksum
    pub checksum: String,
    /// Package file size in bytes
    pub size: u64,
}

/// Extension package manifest
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionPackageManifest {
    /// Package format identifier
    pub format: String,
    /// Package format version (deprecated, use abi_version)
    /// Still accepted for backward compatibility
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format_version: Option<String>,

    /// ABI version - determines binary compatibility
    /// This is the primary version check for extension loading
    #[serde(default = "default_abi_version")]
    pub abi_version: u32,

    /// Extension metadata
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,

    /// Minimum NeoMind version required
    #[serde(skip_serializing_if = "Option::is_none")]
    pub neomind: Option<NeomindRequirements>,

    /// Binary files for different platforms
    #[serde(default)]
    pub binaries: HashMap<String, String>,

    /// Frontend components
    /// Supports both string (e.g., "frontend/") and struct format for backward compatibility
    #[serde(skip_serializing_if = "Option::is_none")]
    #[serde(deserialize_with = "deserialize_frontend_opt", default)]
    pub frontend: Option<FrontendConfig>,

    /// Extension capabilities (metrics, commands)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,

    /// Permissions required
    #[serde(default)]
    pub permissions: Vec<String>,

    /// Extension type (native, frontend-only)
    #[serde(default = "default_extension_type")]
    #[serde(rename = "type")]
    pub extension_type: String,

    /// Opt-in env vars the runner injects at spawn, for extensions that
    /// need runtime-specific library paths (e.g. `ORT_DYLIB_PATH` for
    /// load-dynamic ONNX Runtime). Value is a path template with
    /// `{binaries}` (this spawn's platform binaries dir) and
    /// `{extension_dir}` placeholders. A hint applies only when the env var
    /// is unset and the resolved file exists — absent entries are skipped,
    /// so variant builds (jetson/cuda) can ship conditional libraries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_hints: Option<HashMap<String, String>>,
}

/// Outcome of preserving an extension's `data/` directory across atomic swap.
enum DataMoveOutcome {
    /// Directory was atomically renamed (`src` no longer exists).
    Renamed,
    /// Cross-device fallback copied `src -> dst` while leaving `src` intact.
    Copied,
}

/// Preserve `src` into `dst` without destructively deleting `src` on EXDEV.
/// On `EXDEV` (Unix 18 / Windows 17), recursively copies `src -> dst` (preserving
/// symlinks and permissions) and leaves `src` untouched until swap commit so a
/// mountpoint or rollback can never destroy the only copy of user `data/`.
fn is_cross_device_or_busy(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(err.raw_os_error(), Some(libc::EXDEV) | Some(libc::EBUSY))
    }
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(17))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = err;
        false
    }
}

fn preserve_entry(src: &Path, dst: &Path) -> std::io::Result<DataMoveOutcome> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(src, dst) {
        Ok(()) => Ok(DataMoveOutcome::Renamed),
        Err(e) if is_cross_device_or_busy(&e) => {
            let meta = std::fs::symlink_metadata(src)?;
            if meta.file_type().is_symlink() {
                #[cfg(unix)]
                {
                    let link_target = std::fs::read_link(src)?;
                    std::os::unix::fs::symlink(link_target, dst)?;
                }
                #[cfg(not(unix))]
                {
                    if src.is_dir() {
                        if let Err(copy_err) = copy_dir_recursive_sync(src, dst) {
                            let _ = std::fs::remove_dir_all(dst);
                            return Err(copy_err);
                        }
                    } else if let Err(copy_err) = std::fs::copy(src, dst) {
                        let _ = std::fs::remove_file(dst);
                        return Err(copy_err);
                    }
                }
            } else if meta.is_dir() {
                if let Err(copy_err) = copy_dir_recursive_sync(src, dst) {
                    let _ = std::fs::remove_dir_all(dst);
                    return Err(copy_err);
                }
            } else {
                if let Err(copy_err) = std::fs::copy(src, dst) {
                    let _ = std::fs::remove_file(dst);
                    return Err(copy_err);
                }
                #[cfg(unix)]
                {
                    if let Ok(src_meta) = std::fs::metadata(src) {
                        let _ = std::fs::set_permissions(dst, src_meta.permissions());
                    }
                }
            }
            Ok(DataMoveOutcome::Copied)
        }
        Err(e) => Err(e),
    }
}

fn copy_dir_recursive_sync(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_path = entry.path();
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive_sync(&src_path, &target)?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = std::fs::read_link(&src_path)?;
                std::os::unix::fs::symlink(link_target, &target)?;
            }
            #[cfg(not(unix))]
            {
                let _ = std::fs::copy(&src_path, &target);
            }
        } else if file_type.is_file() {
            std::fs::copy(&src_path, &target)?;
            #[cfg(unix)]
            {
                if let Ok(meta) = std::fs::metadata(&src_path) {
                    let _ = std::fs::set_permissions(&target, meta.permissions());
                }
            }
        }
    }
    Ok(())
}

/// Outcome of removing a directory tree while preserving mountpoints and
/// explicitly skipped paths.
struct RemoveOutcome {
    all_removed: bool,
    first_error: Option<std::io::Error>,
}

impl RemoveOutcome {
    fn ok() -> Self {
        Self {
            all_removed: true,
            first_error: None,
        }
    }

    fn skipped() -> Self {
        Self {
            all_removed: false,
            first_error: None,
        }
    }

    fn err(e: std::io::Error) -> Self {
        Self {
            all_removed: false,
            first_error: Some(e),
        }
    }

    fn merge(&mut self, other: Self) {
        if !other.all_removed {
            self.all_removed = false;
        }
        if self.first_error.is_none() {
            self.first_error = other.first_error;
        }
    }
}

/// Remove `path` safely without wiping any EXDEV/EBUSY-copied source entry or
/// any mounted / bind-mounted subdirectory on a different filesystem.
/// Distinguishes intentional skips (`all_removed == false, first_error == None`)
/// from real I/O errors (`first_error.is_some()`).
fn remove_dir_preserving_mounts(
    path: &Path,
    parent_dev: Option<u64>,
    skip_paths: &[std::path::PathBuf],
) -> RemoveOutcome {
    if skip_paths.iter().any(|p| p == path) {
        tracing::warn!(
            path = %path.display(),
            "Skipping deletion of entry (preserved data or EXDEV/EBUSY backup)"
        );
        return RemoveOutcome::skipped();
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return RemoveOutcome::ok(),
        Err(e) => return RemoveOutcome::err(e),
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut res = std::fs::remove_file(path);
        #[cfg(windows)]
        if res.is_err() && meta.file_type().is_symlink() {
            res = std::fs::remove_dir(path);
        }
        return match res {
            Ok(()) => RemoveOutcome::ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => RemoveOutcome::ok(),
            Err(e) => RemoveOutcome::err(e),
        };
    }
    #[cfg(unix)]
    let child_parent_dev = {
        use std::os::unix::fs::MetadataExt;
        let dev = meta.dev();
        if let Some(pdev) = parent_dev
            && dev != pdev
        {
            tracing::warn!(
                path = %path.display(),
                "Skipping deletion of directory on a different filesystem (mount/bind-mount)"
            );
            return RemoveOutcome::skipped();
        }
        Some(dev)
    };
    #[cfg(not(unix))]
    let child_parent_dev = {
        let _ = parent_dev;
        None
    };

    let entries = match std::fs::read_dir(path) {
        Ok(e) => e,
        Err(e) => return RemoveOutcome::err(e),
    };
    let mut outcome = RemoveOutcome::ok();
    for entry_res in entries {
        match entry_res {
            Ok(entry) => {
                outcome.merge(remove_dir_preserving_mounts(
                    &entry.path(),
                    child_parent_dev,
                    skip_paths,
                ));
            }
            Err(e) => outcome.merge(RemoveOutcome::err(e)),
        }
    }
    if outcome.all_removed {
        if let Err(e) = std::fs::remove_dir(path)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            outcome.merge(RemoveOutcome::err(e));
        }
    }
    outcome
}

fn remove_backup_dir_safely(backup_dir: &Path, copied_backup_paths: &[std::path::PathBuf]) {
    let outcome = remove_dir_preserving_mounts(backup_dir, None, copied_backup_paths);
    if let Some(e) = outcome.first_error {
        tracing::warn!(
            path = %backup_dir.display(),
            error = %e,
            "Failed to clean up backup directory after swap commit"
        );
    }
}

fn is_reserved_data_rel_path(rel_path: &str) -> bool {
    Path::new(rel_path)
        .components()
        .find_map(|c| match c {
            std::path::Component::Normal(os) => os.to_str(),
            _ => None,
        })
        .is_some_and(|first| first.eq_ignore_ascii_case("data"))
}

fn is_valid_extension_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(unix)]
fn has_descendant_mountpoint(dir: &Path, parent_dev: u64) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&child) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        if meta.dev() != parent_dev {
            return true;
        }
        if has_descendant_mountpoint(&child, parent_dev) {
            return true;
        }
    }
    false
}

fn has_child_mountpoint(ext_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let Ok(parent_meta) = std::fs::symlink_metadata(ext_dir) else {
            return false;
        };
        has_descendant_mountpoint(ext_dir, parent_meta.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = ext_dir;
        false
    }
}

fn merge_staged_dir_over(src_dir: &Path, dst_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst_dir)?;
    #[cfg(unix)]
    let dst_dev = {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(dst_dir).ok().map(|m| m.dev())
    };
    #[cfg(not(unix))]
    let dst_dev: Option<u64> = None;

    for entry in std::fs::read_dir(src_dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let src_child = entry.path();
        let dst_child = dst_dir.join(entry.file_name());
        let dst_meta = std::fs::symlink_metadata(&dst_child);
        if file_type.is_dir()
            && dst_meta
                .as_ref()
                .map(|m| !m.file_type().is_symlink() && m.is_dir())
                .unwrap_or(false)
        {
            merge_staged_dir_over(&src_child, &dst_child)?;
        } else {
            if dst_meta.is_ok() {
                let outcome = remove_dir_preserving_mounts(&dst_child, dst_dev, &[]);
                if let Some(err) = outcome.first_error {
                    return Err(err);
                }
                if !outcome.all_removed {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        format!(
                            "Refusing to overwrite mountpoint at {}",
                            dst_child.display()
                        ),
                    ));
                }
            }
            preserve_entry(&src_child, &dst_child)?;
        }
    }
    Ok(())
}

/// Swap `staging_dir` into `ext_dir` in-place when `ext_dir` hosts a mounted
/// child volume (at any depth), keeping active mountpoints intact instead of
/// renaming `ext_dir` away from them. Moves replaced top-level entries to a
/// sibling backup dir and rolls back on error.
fn swap_in_place_preserving_mounts(ext_dir: &Path, staging_dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    let ext_dev = {
        use std::os::unix::fs::MetadataExt;
        std::fs::symlink_metadata(ext_dir).ok().map(|m| m.dev())
    };
    #[cfg(not(unix))]
    let ext_dev: Option<u64> = None;

    let backup_parent = ext_dir.parent().unwrap_or(ext_dir);
    let ext_name = ext_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("ext");
    let backup_dir = backup_parent.join(format!(".{}.backup.{}", ext_name, uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&backup_dir)?;

    let mut moved_to_backup: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut placed_paths: Vec<PathBuf> = Vec::new();
    let mut copied_backup_paths: Vec<PathBuf> = Vec::new();

    let rollback = |placed: &[PathBuf], moved: &[(PathBuf, PathBuf)], backup: &Path| {
        for p in placed.iter().rev() {
            let _ = remove_dir_preserving_mounts(p, ext_dev, &[]);
        }
        let mut all_restored = true;
        for (orig_path, backup_path) in moved.iter().rev() {
            if let Err(re) = preserve_entry(backup_path, orig_path) {
                tracing::error!(
                    orig = %orig_path.display(),
                    backup = %backup_path.display(),
                    error = %re,
                    "Failed to roll back in-place upgrade entry"
                );
                all_restored = false;
            }
        }
        if all_restored {
            let _ = remove_dir_preserving_mounts(backup, None, &[]);
        } else {
            tracing::error!(
                backup = %backup.display(),
                "In-place rollback incomplete — keeping backup directory for manual recovery"
            );
        }
    };

    // Loop 1: move old non-mount, non-preserved entries into sibling backup_dir.
    let loop1_res: std::io::Result<()> = (|| {
        for entry in std::fs::read_dir(ext_dir)? {
            let entry = entry?;
            let file_name = entry.file_name();
            if file_name == "data" || file_name == "models" {
                continue;
            }
            let entry_path = entry.path();
            #[cfg(unix)]
            if let Some(pdev) = ext_dev {
                use std::os::unix::fs::MetadataExt;
                if let Ok(meta) = std::fs::symlink_metadata(&entry_path)
                    && !meta.file_type().is_symlink()
                    && meta.is_dir()
                    && (meta.dev() != pdev || has_descendant_mountpoint(&entry_path, pdev))
                {
                    continue;
                }
            }
            let file_type = entry.file_type()?;
            if file_type.is_file()
                && let Some(name) = file_name.to_str()
                && is_legacy_root_state_file(ext_dir, name)
                && std::fs::symlink_metadata(staging_dir.join(&file_name)).is_err()
            {
                continue;
            }
            let backup_entry = backup_dir.join(&file_name);
            let outcome = preserve_entry(&entry_path, &backup_entry)?;
            if matches!(outcome, DataMoveOutcome::Copied) {
                copied_backup_paths.push(backup_entry.clone());
            }
            moved_to_backup.push((entry_path, backup_entry));
        }
        Ok(())
    })();
    if let Err(e) = loop1_res {
        rollback(&placed_paths, &moved_to_backup, &backup_dir);
        return Err(e);
    }

    // Loop 2: install staged entries, skipping `data/` and merging into any existing dir.
    let loop2_res: std::io::Result<()> = (|| {
        for entry in std::fs::read_dir(staging_dir)? {
            let entry = entry?;
            let file_name = entry.file_name();
            if file_name == "data" {
                continue;
            }
            let staged_child = entry.path();
            let ext_child = ext_dir.join(&file_name);
            let staged_meta = std::fs::symlink_metadata(&staged_child)?;
            let ext_meta = std::fs::symlink_metadata(&ext_child);
            if !staged_meta.file_type().is_symlink()
                && staged_meta.is_dir()
                && ext_meta
                    .as_ref()
                    .map(|m| !m.file_type().is_symlink() && m.is_dir())
                    .unwrap_or(false)
            {
                merge_staged_dir_over(&staged_child, &ext_child)?;
            } else {
                if ext_meta.is_ok() {
                    let outcome = remove_dir_preserving_mounts(&ext_child, ext_dev, &[]);
                    if let Some(err) = outcome.first_error {
                        return Err(err);
                    }
                    if !outcome.all_removed {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!(
                                "Refusing to overwrite mountpoint at {}",
                                ext_child.display()
                            ),
                        ));
                    }
                }
                preserve_entry(&staged_child, &ext_child)?;
                placed_paths.push(ext_child);
            }
        }
        Ok(())
    })();
    if let Err(e) = loop2_res {
        rollback(&placed_paths, &moved_to_backup, &backup_dir);
        return Err(e);
    }

    // Commit succeeded — clean up backup dir.
    remove_backup_dir_safely(&backup_dir, &copied_backup_paths);
    Ok(())
}

fn is_dynamic_library_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".dylib")
        || lower.ends_with(".so")
        || lower.ends_with(".dll")
        || lower.contains(".so.")
}

fn is_legacy_root_state_file(backup_dir: &Path, name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if name.eq_ignore_ascii_case("manifest.json")
        || name.eq_ignore_ascii_case("SKILL.md")
        || lower.ends_with(".wasm")
        || is_dynamic_library_filename(name)
    {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes.len() > 5 && bytes[bytes.len() - 5..].eq_ignore_ascii_case(b".json") {
        let stem = &name[..name.len() - 5];
        for ext in [".dylib", ".so", ".dll", ".wasm"] {
            if std::fs::symlink_metadata(backup_dir.join(format!("{stem}{ext}"))).is_ok() {
                return false;
            }
        }
    }
    true
}

fn preserve_unpacked_models_dir(
    src_dir: &Path,
    dst_dir: &Path,
    moved: &mut Vec<(std::path::PathBuf, std::path::PathBuf, DataMoveOutcome)>,
) -> std::io::Result<()> {
    let dst_meta = std::fs::symlink_metadata(dst_dir);
    if dst_meta.is_err() {
        let outcome = preserve_entry(src_dir, dst_dir)?;
        moved.push((src_dir.to_path_buf(), dst_dir.to_path_buf(), outcome));
        return Ok(());
    }
    if dst_meta.map(|m| m.is_dir()).unwrap_or(false) {
        for entry in std::fs::read_dir(src_dir)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let src_child = entry.path();
            let dst_child = dst_dir.join(entry.file_name());
            let dst_child_meta = std::fs::symlink_metadata(&dst_child);
            if dst_child_meta.is_err() {
                if file_type.is_file() || file_type.is_dir() || file_type.is_symlink() {
                    let outcome = preserve_entry(&src_child, &dst_child)?;
                    moved.push((src_child, dst_child, outcome));
                }
            } else if file_type.is_dir() && dst_child_meta.map(|m| m.is_dir()).unwrap_or(false) {
                preserve_unpacked_models_dir(&src_child, &dst_child, moved)?;
            }
        }
    }
    Ok(())
}

fn preserve_upgrade_state(
    backup_dir: &Path,
    staging_dir: &Path,
    moved: &mut Vec<(std::path::PathBuf, std::path::PathBuf, DataMoveOutcome)>,
) -> std::io::Result<()> {
    let backup_data = backup_dir.join("data");
    if std::fs::symlink_metadata(&backup_data).is_ok() {
        let staged_data = staging_dir.join("data");
        let outcome = preserve_entry(&backup_data, &staged_data)?;
        moved.push((backup_data, staged_data, outcome));
    }

    for entry in std::fs::read_dir(backup_dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !is_legacy_root_state_file(backup_dir, name) {
            continue;
        }
        let backup_child = entry.path();
        let staged_child = staging_dir.join(&file_name);
        if std::fs::symlink_metadata(&staged_child).is_err() {
            let outcome = preserve_entry(&backup_child, &staged_child)?;
            moved.push((backup_child, staged_child, outcome));
        }
    }

    let backup_models = backup_dir.join("models");
    let staged_models = staging_dir.join("models");
    match std::fs::symlink_metadata(&backup_models) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if std::fs::symlink_metadata(&staged_models).is_err() {
                let outcome = preserve_entry(&backup_models, &staged_models)?;
                moved.push((backup_models, staged_models, outcome));
            } else {
                tracing::warn!(
                    backup_models = %backup_models.display(),
                    "New package ships bundled models/; replacing legacy models symlink (symlink target left untouched)"
                );
            }
        }
        Ok(meta) if meta.is_dir() => {
            preserve_unpacked_models_dir(&backup_models, &staged_models, moved)?;
        }
        _ => {}
    }

    Ok(())
}

fn rollback_preserved_entries(
    ext_id: &str,
    moved: &[(std::path::PathBuf, std::path::PathBuf, DataMoveOutcome)],
) -> bool {
    let mut all_restored = true;
    for (backup_path, staged_path, outcome) in moved.iter().rev() {
        if !matches!(outcome, DataMoveOutcome::Renamed) {
            continue;
        }
        if let Err(re) = preserve_entry(staged_path, backup_path) {
            // CRITICAL: never let StagingGuard delete the only copy of user state/models.
            tracing::error!(
                extension_id = %ext_id,
                staged_path = %staged_path.display(),
                backup_path = %backup_path.display(),
                error = %re,
                "CRITICAL: failed to restore preserved entry during install rollback — keeping staging directory intact for manual recovery"
            );
            all_restored = false;
        }
    }
    all_restored
}

fn rollback_backup_dir(
    ext_id: &str,
    backup_dir: &Path,
    ext_dir: &Path,
    moved_entries: &[(std::path::PathBuf, std::path::PathBuf, DataMoveOutcome)],
) -> bool {
    if rollback_preserved_entries(ext_id, moved_entries) {
        if let Err(restore_err) = std::fs::rename(backup_dir, ext_dir) {
            tracing::error!(
                extension_id = %ext_id,
                backup_dir = %backup_dir.display(),
                ext_dir = %ext_dir.display(),
                error = %restore_err,
                "CRITICAL: failed to restore backup directory during install rollback — keeping backup intact for manual recovery"
            );
        }
        true
    } else {
        false
    }
}

fn default_abi_version() -> u32 {
    CURRENT_ABI_VERSION
}

fn default_extension_type() -> String {
    "native".to_string()
}

/// NeoMind compatibility requirements
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NeomindRequirements {
    /// Minimum NeoMind version
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_version: Option<String>,
}

/// Frontend configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FrontendConfig {
    /// Dashboard components provided by this extension
    #[serde(default)]
    pub components: Vec<DashboardComponentDef>,
    /// Standalone pages contributed into the main app (routes + nav).
    /// Rendered by the core web via ExtensionPageHost.
    #[serde(default)]
    pub pages: Vec<ExtensionPageDef>,
}

/// A page contributed by an extension into the main application.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionPageDef {
    /// Page type ID (unique per extension)
    #[serde(rename = "type")]
    pub page_type: String,
    /// Display title (used as page heading fallback and nav tooltip)
    pub title: String,
    /// Optional localized display titles keyed by language code (e.g. "en", "zh")
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title_i18n: Option<std::collections::HashMap<String, String>>,
    #[serde(default)]
    pub description: String,
    /// Optional localized descriptions keyed by language code
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_i18n: Option<std::collections::HashMap<String, String>>,
    /// Route path inside the main app, e.g. "/devices/wifi-onboarding"
    #[serde(default)]
    pub route: String,
    /// Nav placement: "main" appends to the primary group, a known section
    /// id (e.g. "devices") inserts after that item. Empty = route only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_section: Option<String>,
    /// Nav label (plain text fallback; extensions may supply nav_label_i18n)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_label: Option<String>,
    /// Optional localized nav labels keyed by language code
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav_label_i18n: Option<std::collections::HashMap<String, String>>,
    /// Icon name from the lucide set (e.g. "wifi"); default puzzle
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Path to bundled JS file (relative to frontend/)
    pub bundle_path: String,
    /// Exported component name inside the bundle
    pub export_name: String,
    /// Global variable name for the bundle (script tag loading)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_name: Option<String>,
}

/// Intermediate type for deserializing frontend field that accepts both string and struct formats
/// This provides backward compatibility with older extension packages
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FrontendField {
    /// String format (e.g., "frontend/") - used in older extension packages
    String(String),
    /// Struct format with components
    Struct(FrontendConfig),
}

impl FrontendField {
    /// Convert to FrontendConfig, handling both formats
    pub fn into_config(self) -> FrontendConfig {
        match self {
            FrontendField::String(_) => FrontendConfig {
                components: Vec::new(),
                pages: Vec::new(),
            },
            FrontendField::Struct(config) => config,
        }
    }
}

/// Helper function to deserialize optional frontend field
fn deserialize_frontend_opt<'de, D>(deserializer: D) -> Result<Option<FrontendConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt: Option<FrontendField> = Option::deserialize(deserializer)?;
    Ok(opt.map(|f| f.into_config()))
}

/// Dashboard component definition
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DashboardComponentDef {
    /// Component type ID
    #[serde(rename = "type")]
    pub component_type: String,
    /// Display name
    pub name: String,
    /// Description
    pub description: String,
    /// Component category
    pub category: String,
    /// Icon name
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Path to bundled JS file (relative to frontend/)
    pub bundle_path: String,
    /// Exported component name
    pub export_name: String,
    /// Global variable name for the bundle (used for script tag loading)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global_name: Option<String>,
    /// Size constraints
    #[serde(default)]
    pub size_constraints: SizeConstraints,
    /// Has data source configuration
    #[serde(default)]
    pub has_data_source: bool,
    /// Has display configuration
    #[serde(default)]
    pub has_display_config: bool,
    /// Has actions configuration
    #[serde(default)]
    pub has_actions: bool,
    /// Maximum data sources
    #[serde(default)]
    pub max_data_sources: usize,
    /// Configuration schema
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
    /// Data source schema
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data_source_schema: Option<serde_json::Value>,
    /// Default configuration
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_config: Option<serde_json::Value>,
    /// Component variants
    #[serde(default)]
    pub variants: Vec<String>,
    /// Data binding configuration
    #[serde(default)]
    pub data_binding: DataBindingConfig,
}

/// Size constraints for dashboard components
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SizeConstraints {
    #[serde(default = "default_min")]
    pub min_w: usize,
    #[serde(default = "default_min")]
    pub min_h: usize,
    #[serde(default = "default_2")]
    pub default_w: usize,
    #[serde(default = "default_4")]
    pub default_h: usize,
    #[serde(default)]
    pub max_w: Option<usize>,
    #[serde(default)]
    pub max_h: Option<usize>,
    #[serde(default)]
    pub preserve_aspect: bool,
}

fn default_min() -> usize {
    1
}

fn default_2() -> usize {
    2
}

fn default_4() -> usize {
    4
}

/// Data binding configuration
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DataBindingConfig {
    /// Extension metric to bind to
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_metric: Option<String>,
    /// Extension command to execute
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extension_command: Option<String>,
    /// Required fields from command result
    #[serde(default)]
    pub required_fields: Vec<String>,
}

/// Extension capabilities
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default)]
    pub metrics: Vec<MetricDescriptor>,
    #[serde(default)]
    pub commands: Vec<CommandDescriptor>,
}

/// Metric descriptor
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetricDescriptor {
    pub name: String,
    pub display_name: String,
    pub data_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

/// Command descriptor
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandDescriptor {
    pub name: String,
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameters: Option<serde_json::Value>,
    /// Whether this command is exposed to the LLM as a tool (default true).
    /// `false` hides it from `definitions_for_llm()` regardless of admin
    /// toggles — the extension author's decision wins.
    #[serde(default = "default_true", skip_serializing_if = "bool::clone")]
    pub ai_exposed: bool,
}

fn default_true() -> bool {
    true
}

/// Installation result
#[derive(Debug, Clone)]
pub struct InstallResult {
    /// Extension ID
    pub extension_id: String,
    /// Installed version
    pub version: String,
    /// Binary file path
    pub binary_path: PathBuf,
    /// Manifest file path
    pub manifest_path: PathBuf,
    /// Frontend directory (if any)
    pub frontend_dir: Option<PathBuf>,
    /// Installed dashboard components
    pub components: Vec<DashboardComponentDef>,
    /// Package checksum
    pub checksum: String,
    /// Resources directory (if any) - contains models, configs, etc.
    pub resources_dir: Option<PathBuf>,
    /// Models directory (if any) - contains AI model files
    pub models_dir: Option<PathBuf>,
}

/// Extension package error
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("Invalid package format: {0}")]
    InvalidFormat(String),

    #[error("Missing required file: {0}")]
    MissingFile(String),

    #[error("Unsupported platform: {0}")]
    UnsupportedPlatform(String),

    #[error("Invalid manifest: {0}")]
    InvalidManifest(String),

    #[error("Incompatible version: required {required}, got {got}")]
    IncompatibleVersion { required: String, got: String },

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("ZIP error: {0}")]
    Zip(String),

    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

impl From<PackageError> for ExtensionError {
    fn from(err: PackageError) -> Self {
        ExtensionError::LoadFailed(err.to_string())
    }
}

impl ExtensionPackage {
    /// Stream-hash a file's contents for the checksum without buffering the
    /// whole file in memory. Used by [`load`](Self::load) so opening a large
    /// `.nep` (e.g. ML model bundle) for upload doesn't OOM.
    async fn stream_hash_file(path: &Path) -> Result<String, PackageError> {
        use sha2::{Digest, Sha256};
        use tokio::io::AsyncReadExt;
        let mut f = tokio::fs::File::open(path).await?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = f.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(format!("{:x}", hasher.finalize()))
    }

    /// Load a package from a file
    pub async fn load(path: &Path) -> Result<Self, PackageError> {
        let size = tokio::fs::metadata(path).await?.len();

        // Stream-hash the file for the checksum — do NOT read_to_end, large
        // packages would OOM.
        let checksum = Self::stream_hash_file(path).await?;

        // Parse the manifest only, via a File-backed archive (no full buffer).
        let std_file = std::fs::File::open(path)?;
        let mut archive =
            ZipArchive::new(std_file).map_err(|e| PackageError::Zip(e.to_string()))?;

        // Read manifest.json
        let manifest_content = Self::read_file_from_zip(&mut archive, "manifest.json")?;
        let manifest: ExtensionPackageManifest = serde_json::from_str(&manifest_content)?;

        // Validate manifest
        Self::validate_manifest(&manifest)?;

        Ok(Self {
            path: Some(path.to_path_buf()),
            manifest,
            checksum,
            size,
        })
    }

    /// Load a package from bytes
    pub fn from_bytes(data: Vec<u8>) -> Result<Self, PackageError> {
        let checksum = Self::calculate_checksum(&data);
        let size = data.len() as u64;

        let cursor = Cursor::new(data);
        let mut archive = ZipArchive::new(cursor).map_err(|e| PackageError::Zip(e.to_string()))?;

        let manifest_content = Self::read_file_from_zip(&mut archive, "manifest.json")?;
        let manifest: ExtensionPackageManifest = serde_json::from_str(&manifest_content)?;

        Self::validate_manifest(&manifest)?;

        Ok(Self {
            path: None,
            manifest,
            checksum,
            size,
        })
    }

    /// Validate the manifest
    fn validate_manifest(manifest: &ExtensionPackageManifest) -> Result<(), PackageError> {
        if manifest.format != PACKAGE_FORMAT {
            return Err(PackageError::InvalidFormat(format!(
                "Expected format '{}', got '{}'",
                PACKAGE_FORMAT, manifest.format
            )));
        }

        // Check ABI version compatibility (primary version check)
        if manifest.abi_version < MIN_ABI_VERSION || manifest.abi_version > CURRENT_ABI_VERSION {
            return Err(PackageError::IncompatibleVersion {
                required: format!("{}-{}", MIN_ABI_VERSION, CURRENT_ABI_VERSION),
                got: manifest.abi_version.to_string(),
            });
        }

        // Validate extension ID — unified with API `validate_extension_id`:
        // 1..=128 ASCII alphanumeric, '-', or '_' (rejects ".", "..", ".hidden", spaces, paths).
        if !is_valid_extension_id(&manifest.id) {
            return Err(PackageError::InvalidManifest(format!(
                "Invalid extension ID {:?}: must be 1-128 ASCII alphanumeric, '-', or '_' characters",
                manifest.id
            )));
        }

        // Validate version
        if manifest.version.is_empty() {
            return Err(PackageError::InvalidManifest(
                "Version is required".to_string(),
            ));
        }

        // Reject binary paths targeting the reserved persistent `data/` directory.
        for (platform_key, rel_path) in &manifest.binaries {
            if is_reserved_data_rel_path(rel_path) {
                return Err(PackageError::InvalidManifest(format!(
                    "Binary path '{}' for platform '{}' must not reside under reserved 'data/' directory",
                    rel_path, platform_key
                )));
            }
        }

        // Enforce optional `neomind.min_version` semver requirement (fail closed).
        if let Some(min_ver_raw) = manifest
            .neomind
            .as_ref()
            .and_then(|n| n.min_version.as_deref())
        {
            Self::validate_min_version(min_ver_raw, env!("CARGO_PKG_VERSION"))?;
        }

        Ok(())
    }

    /// Parse and enforce `neomind.min_version` against `current_version` (fail closed).
    /// Supports plain versions (`"1.5.0"`, `"v1.5.0"`, `"V1.5"`, `"1.5"`), `">= v1.5.0"`,
    /// and standard semver requirements (`"^1.5.0"`, `">=1.5.0, <2.0.0"`).
    /// When `current_version` is a pre-release of the same major.minor.patch as a
    /// release requirement with no pre-release tag, treats the pre-release candidate
    /// as satisfying the base version.
    pub(crate) fn validate_min_version(
        min_ver_raw: &str,
        current_version: &str,
    ) -> Result<(), PackageError> {
        let trimmed = min_ver_raw.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let current = semver::Version::parse(current_version).map_err(|e| {
            PackageError::InvalidManifest(format!(
                "Host version '{}' is not valid semver: {}",
                current_version, e
            ))
        })?;

        // Strip leading ">=" and optional whitespace + leading 'v'/'V'
        let stripped = trimmed.strip_prefix(">=").map(str::trim).unwrap_or(trimmed);
        let stripped = stripped
            .strip_prefix('v')
            .or_else(|| stripped.strip_prefix('V'))
            .map(str::trim)
            .unwrap_or(stripped);

        // Two-part shorthand like "1.5" -> "1.5.0"
        let normalized_cow;
        let normalized = if stripped.matches('.').count() == 1
            && stripped.chars().all(|c| c.is_ascii_digit() || c == '.')
        {
            normalized_cow = format!("{stripped}.0");
            normalized_cow.as_str()
        } else {
            stripped
        };

        if let Ok(required) = semver::Version::parse(normalized) {
            let satisfies = if !current.pre.is_empty() && required.pre.is_empty() {
                (current.major, current.minor, current.patch)
                    >= (required.major, required.minor, required.patch)
            } else {
                current >= required
            };
            if !satisfies {
                return Err(PackageError::IncompatibleVersion {
                    required: min_ver_raw.to_string(),
                    got: current_version.to_string(),
                });
            }
            return Ok(());
        }

        // Fall back to full semver VersionReq (e.g. "^1.5.0", ">=1.5.0, <2.0.0").
        let req = semver::VersionReq::parse(trimmed).map_err(|e| {
            PackageError::InvalidManifest(format!(
                "Invalid neomind.min_version '{}': {}",
                min_ver_raw, e
            ))
        })?;
        let current_cmp = semver::Version::new(current.major, current.minor, current.patch);
        if !req.matches(&current) && (current.pre.is_empty() || !req.matches(&current_cmp)) {
            return Err(PackageError::IncompatibleVersion {
                required: min_ver_raw.to_string(),
                got: current_version.to_string(),
            });
        }
        Ok(())
    }

    /// Calculate SHA256 checksum of data
    fn calculate_checksum(data: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(data);
        format!("{:x}", hasher.finalize())
    }

    /// Maximum size (1 MiB) for small text files read into memory from a ZIP
    /// archive (such as `manifest.json`). Prevents a crafted ZIP from causing OOM.
    pub(crate) const MAX_ZIP_TEXT_FILE_SIZE: u64 = 1024 * 1024;

    /// Read a file from the ZIP archive (bounded to 1 MiB to prevent OOM / zip-bomb).
    fn read_file_from_zip<R: Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        path: &str,
    ) -> Result<String, PackageError> {
        let mut file = archive
            .by_name(path)
            .map_err(|e| PackageError::MissingFile(format!("{}: {}", path, e)))?;

        if file.size() > Self::MAX_ZIP_TEXT_FILE_SIZE {
            return Err(PackageError::Zip(format!(
                "File '{}' is {} bytes (exceeds {} byte limit)",
                path,
                file.size(),
                Self::MAX_ZIP_TEXT_FILE_SIZE
            )));
        }

        let mut buf = Vec::new();
        std::io::Read::take(&mut file, Self::MAX_ZIP_TEXT_FILE_SIZE + 1).read_to_end(&mut buf)?;
        if buf.len() as u64 > Self::MAX_ZIP_TEXT_FILE_SIZE {
            return Err(PackageError::Zip(format!(
                "File '{}' decompressed size exceeds {} byte limit",
                path,
                Self::MAX_ZIP_TEXT_FILE_SIZE
            )));
        }
        String::from_utf8(buf).map_err(|e| {
            PackageError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("File '{}' is not valid UTF-8: {}", path, e),
            ))
        })
    }

    /// Get the native binary path for the current platform.
    pub fn get_binary_path(&self) -> Option<String> {
        let platform = detect_platform();
        self.manifest.binaries.get(&platform).cloned()
    }

    /// Install the package to a target directory (unified with the sync
    /// atomic-staging implementation so sibling shared libraries, `data/`
    /// preservation, rollback on error, and `resources/` extraction never drift).
    pub async fn install(&self, target_dir: &Path) -> Result<InstallResult, PackageError> {
        let path = self.path.clone().ok_or_else(|| {
            PackageError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "Package has no file path",
            ))
        })?;
        let target_dir = target_dir.to_path_buf();
        let checksum = self.checksum.clone();
        tokio::task::spawn_blocking(move || {
            Self::install_from_file_with_checksum(&path, &target_dir, Some(checksum))
        })
        .await
        .map_err(|e| {
            PackageError::Io(std::io::Error::other(format!("Install task panicked: {e}")))
        })?
    }

    /// Install the package synchronously (for use in spawn_blocking)
    /// Takes raw package bytes since from_bytes() doesn't store them
    /// Install the package synchronously (for use in spawn_blocking).
    /// Takes raw package bytes since from_bytes() doesn't store them.
    /// In-memory variant — used by the upload path where the body limit
    /// already bounds the size. The download path should use
    /// [`install_from_file`](Self::install_from_file) to avoid buffering
    /// large packages in memory.
    pub fn install_sync(data: &[u8], target_dir: &Path) -> Result<InstallResult, PackageError> {
        tracing::info!(
            "install_sync: {} bytes, target={}",
            data.len(),
            target_dir.display()
        );
        let checksum = Self::calculate_checksum(data);
        let cursor = Cursor::new(data.to_vec());
        let mut archive = ZipArchive::new(cursor).map_err(|e| PackageError::Zip(e.to_string()))?;
        Self::install_from_archive(&mut archive, target_dir, checksum)
    }

    /// Install a package from a file path — streams the ZIP from the file
    /// instead of buffering it in memory. Used by the marketplace download
    /// path so that large `.nep` packages (ML model bundles + CUDA ORT) do
    /// not OOM. Only the file header + individual entries are held in memory
    /// at a time, never the whole archive.
    pub fn install_from_file(
        data_path: &Path,
        target_dir: &Path,
    ) -> Result<InstallResult, PackageError> {
        Self::install_from_file_with_checksum(data_path, target_dir, None)
    }

    pub fn install_from_file_with_checksum(
        data_path: &Path,
        target_dir: &Path,
        known_checksum: Option<String>,
    ) -> Result<InstallResult, PackageError> {
        tracing::info!(
            "install_from_file: {}, target={}",
            data_path.display(),
            target_dir.display()
        );

        let checksum = match known_checksum {
            Some(c) if !c.is_empty() => c,
            _ => {
                // Stream-hash the file for the checksum (do not buffer it all).
                use std::io::Read;
                let mut hasher = Sha256::new();
                let mut f = std::fs::File::open(data_path)?;
                let mut buf = [0u8; 64 * 1024];
                loop {
                    let n = f.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                }
                format!("{:x}", hasher.finalize())
            }
        };

        let file = std::fs::File::open(data_path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| PackageError::Zip(e.to_string()))?;
        Self::install_from_archive(&mut archive, target_dir, checksum)
    }

    /// Core install logic over an already-opened ZIP archive. Extracts into a
    /// sibling staging directory on the same filesystem, preserves any existing
    /// `data/` directory across upgrades, and atomically swaps into place with
    /// automatic rollback on failure.
    fn install_from_archive<R: Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        target_dir: &Path,
        checksum: String,
    ) -> Result<InstallResult, PackageError> {
        struct StagingGuard(Option<PathBuf>);
        impl Drop for StagingGuard {
            fn drop(&mut self) {
                if let Some(dir) = self.0.take() {
                    let _ = std::fs::remove_dir_all(dir);
                }
            }
        }

        // Read manifest from archive
        let manifest_content = Self::read_file_from_zip(archive, "manifest.json")?;
        let manifest: ExtensionPackageManifest = serde_json::from_str(&manifest_content)?;

        Self::validate_manifest(&manifest)?;

        let ext_id = &manifest.id;
        let version = &manifest.version;
        tracing::info!("install: manifest OK ({} v{})", ext_id, version);

        std::fs::create_dir_all(target_dir)?;
        let ext_dir = target_dir.join(ext_id);
        let staging_dir = target_dir.join(format!(".{}.staging.{}", ext_id, uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&staging_dir)?;
        let mut staging_guard = StagingGuard(Some(staging_dir.clone()));

        // Extract manifest.json
        let staged_manifest_path = staging_dir.join("manifest.json");
        let mut budget = InstallBudget::new();
        Self::extract_file_sync(archive, "manifest.json", &staged_manifest_path, &mut budget)?;

        // Get native binary path for current platform (WASM extensions are no longer supported)
        let platform = detect_platform();
        let binary_rel_path = manifest
            .binaries
            .get(&platform)
            .cloned()
            .ok_or_else(|| {
                let available_platforms: Vec<String> = manifest.binaries.keys().cloned().collect();
                tracing::error!(
                    "install FAILED: no native binary for platform '{}' (have: {})",
                    platform,
                    available_platforms.join(", ")
                );
                let wasm_note = if manifest.binaries.contains_key("wasm") {
                    " (WASM extensions are no longer supported)"
                } else {
                    ""
                };
                PackageError::UnsupportedPlatform(format!(
                    "{}{}. Available platforms: {}",
                    platform,
                    wasm_note,
                    available_platforms.join(", ")
                ))
            })?;

        if is_reserved_data_rel_path(&binary_rel_path) {
            return Err(PackageError::InvalidManifest(format!(
                "Binary path '{}' must not reside under reserved 'data/' directory",
                binary_rel_path
            )));
        }

        tracing::info!("install: platform {} -> {}", platform, binary_rel_path);

        // Extract binary and preserve directory structure.
        let staged_binary_file = Self::safe_join_within(&staging_dir, &binary_rel_path)?;
        Self::extract_file_sync(archive, &binary_rel_path, &staged_binary_file, &mut budget)?;
        Self::apply_extracted_unix_permissions(&staged_binary_file, None, true);
        tracing::info!("install: binary extracted");

        // Extract all sibling files in the same directory as the binary
        // (bundled shared libraries such as libonnxruntime.dylib / ffmpeg dylibs)
        if let Some(binary_dir) = std::path::Path::new(&binary_rel_path).parent() {
            let dir_prefix = if binary_dir.as_os_str().is_empty() {
                "".to_string()
            } else {
                format!("{}/", binary_dir.to_string_lossy())
            };
            let dest_dir = staging_dir.join(binary_dir);

            for i in 0..archive.len() {
                if let Ok(mut file) = archive.by_index(i) {
                    let name = file.name().map(|n| n.to_string()).unwrap_or_default();
                    let is_reserved_non_lib = name == "manifest.json"
                        || name == "SKILL.md"
                        || name.starts_with("skills/");
                    let allow_sibling = if dir_prefix.is_empty() {
                        is_dynamic_library_filename(&name)
                    } else {
                        true
                    };
                    if !name.is_empty()
                        && !is_reserved_non_lib
                        && allow_sibling
                        && name.starts_with(&dir_prefix)
                        && !name.ends_with('/')
                        && name != binary_rel_path
                        && !name.starts_with("data/")
                        && name.matches('/').count() == binary_rel_path.matches('/').count()
                    {
                        if file.is_symlink() {
                            return Err(PackageError::Zip(format!(
                                "symlink entry rejected: '{}'",
                                name
                            )));
                        }
                        if file.size() > Self::effective_max_file_size() {
                            return Err(PackageError::Zip(format!(
                                "Bundled library '{}' is {} bytes (exceeds limit)",
                                name,
                                file.size()
                            )));
                        }
                        if file.size() > budget.remaining_bytes() {
                            return Err(PackageError::Zip(format!(
                                "Total extracted size exceeds {} bytes across the whole install (zip-bomb suspected)",
                                Self::effective_max_total_size()
                            )));
                        }
                        let dest = Self::safe_join_within(
                            &dest_dir,
                            name.trim_start_matches(&dir_prefix),
                        )?;
                        if let Some(parent) = dest.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if dest.exists() {
                            let _ = std::fs::remove_file(&dest);
                        }
                        let unix_mode = file.unix_mode();
                        Self::copy_zip_entry_bounded_sync(
                            &mut file,
                            &dest,
                            &name,
                            Self::effective_max_file_size(),
                            &mut budget,
                        )?;
                        Self::apply_extracted_unix_permissions(&dest, unix_mode, false);
                        tracing::info!("Extracted bundled library: {}", name);
                    }
                }
            }
        }

        // Create sidecar JSON file for all extension types
        let sidecar_json = staged_binary_file.with_extension("json");
        Self::create_sidecar_json_sync(&manifest, &sidecar_json)?;
        tracing::info!("install: sidecar json + sibling libs done");

        // Extract frontend directory if exists
        let has_frontend = manifest.frontend.is_some();
        if has_frontend {
            let frontend_path = staging_dir.join("frontend");
            Self::extract_directory_sync(archive, "frontend/", &frontend_path, &mut budget)?;
        }

        // Extract optional directories (propagate zip-slip / symlink / zip-bomb errors)
        let staged_models_path = staging_dir.join("models");
        Self::extract_directory_sync(archive, "models/", &staged_models_path, &mut budget)?;

        let staged_assets_path = staging_dir.join("assets");
        Self::extract_directory_sync(archive, "assets/", &staged_assets_path, &mut budget)?;

        let staged_config_path = staging_dir.join("config");
        Self::extract_directory_sync(archive, "config/", &staged_config_path, &mut budget)?;

        let staged_resources_path = staging_dir.join("resources");
        Self::extract_directory_sync(archive, "resources/", &staged_resources_path, &mut budget)?;

        // Optional bundled agent skills (`skills/*.md` and/or root `SKILL.md`),
        // strictly capped at 64 KiB decompressed per file and 16 files total, never executable.
        const MAX_SKILL_ENTRY_BYTES: u64 = 64 * 1024;
        const MAX_SKILL_FILES: usize = 16;
        let staged_skills_path = staging_dir.join("skills");
        Self::extract_skills_directory_sync(
            archive,
            "skills/",
            &staged_skills_path,
            MAX_SKILL_ENTRY_BYTES,
            MAX_SKILL_FILES,
            &mut budget,
        )?;
        if let Ok(mut skill_md) = archive.by_name("SKILL.md")
            && !skill_md.name().unwrap_or_default().ends_with('/')
        {
            if skill_md.is_symlink() {
                return Err(PackageError::Zip(
                    "symlink entry rejected: 'SKILL.md'".to_string(),
                ));
            }
            if skill_md.size() > MAX_SKILL_ENTRY_BYTES {
                return Err(PackageError::Zip(
                    "SKILL.md exceeds 64 KiB limit".to_string(),
                ));
            }
            let skill_dst = staging_dir.join("SKILL.md");
            if skill_dst.exists() {
                let _ = std::fs::remove_file(&skill_dst);
            }
            Self::copy_zip_entry_bounded_sync(
                &mut skill_md,
                &skill_dst,
                "SKILL.md",
                MAX_SKILL_ENTRY_BYTES,
                &mut budget,
            )?;
        }
        tracing::info!("install: resource dirs done");

        let staged_frontend_path = staging_dir.join("frontend");
        let has_frontend_files = has_frontend
            && staged_frontend_path.exists()
            && std::fs::read_dir(&staged_frontend_path)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
        let has_assets = staged_assets_path.exists()
            && std::fs::read_dir(&staged_assets_path)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
        let has_config = staged_config_path.exists()
            && std::fs::read_dir(&staged_config_path)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
        let has_resources = staged_resources_path.exists()
            && std::fs::read_dir(&staged_resources_path)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);

        // macOS: Re-sign all extracted dylibs in staging BEFORE atomic swap.
        #[cfg(target_os = "macos")]
        {
            if let Some(binary_dir) = staged_binary_file.parent() {
                tracing::info!("install: re-signing dylibs (macOS)");
                Self::resign_dylibs_macos(binary_dir);
                tracing::info!("install: resign done");
            }
        }

        // Serialize concurrent installs of the same `ext_id` within this process
        // so overlapping upgrades cannot race and orphan `data/`.
        let _install_lock = {
            static LOCKS: std::sync::OnceLock<
                parking_lot::Mutex<
                    std::collections::HashMap<String, std::sync::Arc<parking_lot::Mutex<()>>>,
                >,
            > = std::sync::OnceLock::new();
            let map =
                LOCKS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashMap::new()));
            map.lock()
                .entry(ext_id.clone())
                .or_insert_with(|| std::sync::Arc::new(parking_lot::Mutex::new(())))
                .clone()
        };
        let _ext_guard = _install_lock.lock();

        // Atomic swap with data/, legacy root state, and non-packaged models/
        // preservation, EXDEV copy fallback, and lossless rollback. When a child
        // directory (`data/` or `models/`) is a mountpoint, swap in-place so the
        // active mountpoint is never orphaned inside `.backup.<uuid>/`.
        if ext_dir.exists() && has_child_mountpoint(&ext_dir) {
            swap_in_place_preserving_mounts(&ext_dir, &staging_dir)?;
            // `staging_guard` drops and removes the drained `staging_dir`.
        } else if ext_dir.exists() {
            let backup_dir =
                target_dir.join(format!(".{}.backup.{}", ext_id, uuid::Uuid::new_v4()));
            std::fs::rename(&ext_dir, &backup_dir)?;

            let mut moved_entries = Vec::new();
            if let Err(e) = preserve_upgrade_state(&backup_dir, &staging_dir, &mut moved_entries) {
                if !rollback_backup_dir(ext_id, &backup_dir, &ext_dir, &moved_entries) {
                    staging_guard.0 = None;
                }
                return Err(PackageError::Io(e));
            }

            if let Err(e) = std::fs::rename(&staging_dir, &ext_dir) {
                if !rollback_backup_dir(ext_id, &backup_dir, &ext_dir, &moved_entries) {
                    staging_guard.0 = None;
                }
                return Err(PackageError::Io(e));
            }

            staging_guard.0 = None; // swap committed
            let copied_backup_paths: Vec<PathBuf> = moved_entries
                .iter()
                .filter(|(_, _, outcome)| matches!(outcome, DataMoveOutcome::Copied))
                .map(|(bp, _, _)| bp.clone())
                .collect();
            remove_backup_dir_safely(&backup_dir, &copied_backup_paths);
        } else {
            std::fs::rename(&staging_dir, &ext_dir)?;
            staging_guard.0 = None; // swap committed
        }

        // Compute returned paths relative to final `ext_dir`.
        let binary_file = Self::safe_join_within(&ext_dir, &binary_rel_path)?;
        let manifest_path = ext_dir.join("manifest.json");
        let frontend_dir = has_frontend_files.then(|| ext_dir.join("frontend"));
        let final_models_path = ext_dir.join("models");
        let has_models = final_models_path.exists()
            && std::fs::read_dir(&final_models_path)
                .map(|mut d| d.next().is_some())
                .unwrap_or(false);
        let models_dir = has_models.then_some(final_models_path);
        let resources_dir = if has_resources {
            Some(ext_dir.join("resources"))
        } else if has_assets || has_config {
            Some(ext_dir.join("assets"))
        } else {
            None
        };

        // Get component definitions
        let components = manifest
            .frontend
            .as_ref()
            .map(|f| f.components.clone())
            .unwrap_or_default();

        tracing::info!("install: success ({} v{})", ext_id, version);
        Ok(InstallResult {
            extension_id: ext_id.clone(),
            version: version.clone(),
            binary_path: binary_file,
            manifest_path,
            frontend_dir,
            components,
            checksum,
            models_dir,
            resources_dir,
        })
    }

    /// Re-sign all .dylib files in the binary directory on macOS.
    /// This ensures macOS kernel code-signing cache is updated after
    /// overwriting existing dylibs during .nep installation.
    #[cfg(target_os = "macos")]
    fn resign_dylibs_macos(dir: &Path) {
        // Collect dylib paths first so we can dispatch them in parallel.
        // codesign is an external process — no shared mutable state, so
        // parallel execution is safe. This matters for bundles like
        // stream-player which ship 60+ FFmpeg dylibs: serial signing
        // takes 30-130s and blows past HTTP upload timeouts.
        let dylibs: Vec<std::path::PathBuf> = match std::fs::read_dir(dir) {
            Ok(e) => e
                .flatten()
                .map(|entry| entry.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("dylib"))
                .collect(),
            Err(_) => return,
        };

        if dylibs.is_empty() {
            return;
        }

        let start = std::time::Instant::now();
        let total = dylibs.len();

        // Spawn one thread per dylib. codesign is I/O-bound (fork + exec +
        // Mach IPC to the codesign daemon), so threads stay cheap even for
        // 60+ files. Capped implicitly by the OS scheduler.
        let successes = std::thread::scope(|s| {
            let handles: Vec<_> = dylibs
                .into_iter()
                .map(|path| {
                    s.spawn(move || {
                        match std::process::Command::new("codesign")
                            .args(["--force", "--sign", "-"])
                            .arg(&path)
                            .output()
                        {
                            Ok(output) if output.status.success() => true,
                            Ok(output) => {
                                tracing::warn!(
                                    "codesign failed for {}: {}",
                                    path.display(),
                                    String::from_utf8_lossy(&output.stderr).trim()
                                );
                                false
                            }
                            Err(e) => {
                                tracing::warn!("codesign failed for {}: {}", path.display(), e);
                                false
                            }
                        }
                    })
                })
                .collect();

            handles
                .into_iter()
                .map(|h| h.join().unwrap_or(false))
                .filter(|&ok| ok)
                .count()
        });

        tracing::info!(
            "Re-signed {}/{} dylib(s) in {}ms (parallel)",
            successes,
            total,
            start.elapsed().as_millis()
        );
    }

    /// Extract a single file from the archive (synchronous)
    fn extract_file_sync<R: Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        src_path: &str,
        dst_path: &Path,
        budget: &mut InstallBudget,
    ) -> Result<(), PackageError> {
        let mut file = archive
            .by_name(src_path)
            .map_err(|e| PackageError::MissingFile(format!("{}: {}", src_path, e)))?;

        if file.is_symlink() {
            return Err(PackageError::Zip(format!(
                "symlink entry rejected: '{}'",
                src_path
            )));
        }
        // Zip-bomb defense: reject oversized entries before touching disk, then
        // enforce actual decompressed byte cap during streaming.
        if file.size() > Self::effective_max_file_size() {
            return Err(PackageError::Zip(format!(
                "File '{}' is {} bytes (exceeds {} byte limit)",
                src_path,
                file.size(),
                Self::effective_max_file_size()
            )));
        }
        if file.size() > budget.remaining_bytes() {
            return Err(PackageError::Zip(format!(
                "Total extracted size exceeds {} bytes across the whole install (zip-bomb suspected)",
                Self::effective_max_total_size()
            )));
        }

        // Create parent directory
        if let Some(parent) = dst_path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        // macOS: clear any existing file first — code-signed dylibs with
        // `com.apple.provenance` xattr reject File::create with EACCES on
        // re-install. remove_file clears xattrs + inode.
        if dst_path.exists() {
            let _ = std::fs::remove_file(dst_path);
        }

        // Stream the entry to disk bounded by actual decompressed bytes.
        let unix_mode = file.unix_mode();
        Self::copy_zip_entry_bounded_sync(
            &mut file,
            dst_path,
            src_path,
            Self::effective_max_file_size(),
            budget,
        )?;
        Self::apply_extracted_unix_permissions(dst_path, unix_mode, false);
        Ok(())
    }

    /// Restore Unix executable permissions on extracted ZIP entries while
    /// stripping SUID/SGID/sticky and group/world write bits.
    #[cfg(unix)]
    fn apply_extracted_unix_permissions(
        dst_path: &Path,
        unix_mode: Option<u32>,
        force_executable: bool,
    ) {
        use std::os::unix::fs::PermissionsExt;
        let zip_exec = unix_mode.map(|m| (m & 0o111) != 0).unwrap_or(false);
        if zip_exec || force_executable {
            if let Err(e) =
                std::fs::set_permissions(dst_path, std::fs::Permissions::from_mode(0o755))
            {
                tracing::warn!(
                    "Failed to set executable permissions on '{}': {}",
                    dst_path.display(),
                    e
                );
            }
        }
    }

    #[cfg(not(unix))]
    fn apply_extracted_unix_permissions(
        _dst_path: &Path,
        _unix_mode: Option<u32>,
        _force_executable: bool,
    ) {
    }

    /// Zip-bomb defense caps — shared by BOTH extraction paths. The async
    /// path (`extract_file`/`extract_directory`, used by `install()`) had NO
    /// caps while the sync path did; one definition so they can't drift again.
    ///
    /// These are DEFAULTS, not hardwired limits: GPU deployments install
    /// extension bundles whose CUDA Execution Provider library alone is
    /// 330–390 MB (onnxruntime_providers_cuda.so statically links its CUDA
    /// kernels), which no vendor ships under the 200 MiB default. Set
    /// NEOMIND_EXTENSION_MAX_FILE_SIZE / NEOMIND_EXTENSION_MAX_TOTAL_SIZE
    /// (bytes) in the service environment to raise them; unset keeps the
    /// zip-bomb-safe defaults below.
    pub(crate) const MAX_EXTRACT_FILE_SIZE: u64 = 200 * 1024 * 1024;
    pub(crate) const MAX_EXTRACT_TOTAL_SIZE: u64 = 500 * 1024 * 1024;
    pub(crate) const MAX_EXTRACT_FILE_COUNT: usize = 10_000;

    /// Effective per-file extraction cap in bytes.
    pub(crate) fn effective_max_file_size() -> u64 {
        static CACHE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *CACHE.get_or_init(|| {
            std::env::var("NEOMIND_EXTENSION_MAX_FILE_SIZE")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(Self::MAX_EXTRACT_FILE_SIZE)
        })
    }

    /// Effective total-extraction cap in bytes.
    pub(crate) fn effective_max_total_size() -> u64 {
        static CACHE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
        *CACHE.get_or_init(|| {
            std::env::var("NEOMIND_EXTENSION_MAX_TOTAL_SIZE")
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .filter(|v| *v > 0)
                .unwrap_or(Self::MAX_EXTRACT_TOTAL_SIZE)
        })
    }

    /// Stream a single ZIP entry to `dst_path` while enforcing the per-file and
    /// cumulative install byte caps on the ACTUAL decompressed byte stream
    /// (rather than trusting spoofable ZIP central-directory `file.size()`).
    fn copy_zip_entry_bounded_sync<R: Read>(
        file: &mut R,
        dst_path: &Path,
        entry_name: &str,
        max_entry_bytes: u64,
        budget: &mut InstallBudget,
    ) -> Result<(), PackageError> {
        budget.check_file_count_before_add()?;
        let max_file = Self::effective_max_file_size().min(max_entry_bytes);
        let cap = max_file.min(budget.remaining_bytes());

        let mut out = std::fs::File::create(dst_path)?;
        let mut limited = file.take(cap.saturating_add(1));
        let written = match std::io::copy(&mut limited, &mut out) {
            Ok(n) => n,
            Err(e) => {
                drop(out);
                let _ = std::fs::remove_file(dst_path);
                return Err(e.into());
            }
        };
        drop(out);
        if written > cap {
            let _ = std::fs::remove_file(dst_path);
            if written > max_file {
                return Err(PackageError::Zip(format!(
                    "File '{}' decompressed past {} byte limit (zip-bomb suspected)",
                    entry_name, max_file
                )));
            }
            return Err(PackageError::Zip(format!(
                "Total extracted size exceeds {} bytes across the whole install (zip-bomb suspected)",
                Self::effective_max_total_size()
            )));
        }
        budget.charge(written)?;
        Ok(())
    }

    /// Resolve `rel_path` against `dst_dir`, rejecting any entry that would
    /// escape `dst_dir` via `..` traversal or absolute paths.
    ///
    /// This is the central zip-slip defense — both `extract_directory_sync`
    /// and `extract_directory` MUST route every zip entry through this helper.
    /// A malicious `.nep` package could otherwise include an entry such as
    /// `frontend/../../etc/cron.d/backdoor` and write outside the install dir.
    fn safe_join_within(
        dst_dir: &Path,
        rel_path: &str,
    ) -> Result<std::path::PathBuf, PackageError> {
        let mut resolved = dst_dir.to_path_buf();
        for component in std::path::Path::new(rel_path).components() {
            match component {
                std::path::Component::Normal(p) => resolved.push(p),
                std::path::Component::CurDir => {}
                std::path::Component::ParentDir => {
                    return Err(PackageError::Zip(format!(
                        "path traversal rejected ( '..' in '{}')",
                        rel_path
                    )));
                }
                std::path::Component::RootDir | std::path::Component::Prefix(_) => {
                    return Err(PackageError::Zip(format!(
                        "absolute path rejected in '{}'",
                        rel_path
                    )));
                }
            }
        }
        Ok(resolved)
    }

    /// Extract bundled `skills/` markdown entries with strict file count,
    /// decompressed byte cap, symlink rejection, and non-executable permissions.
    fn extract_skills_directory_sync<R: Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        src_prefix: &str,
        dst_dir: &Path,
        max_entry_bytes: u64,
        max_files: usize,
        budget: &mut InstallBudget,
    ) -> Result<(), PackageError> {
        let mut created_root = false;
        let mut extracted_count = 0usize;

        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| PackageError::Zip(format!("Failed to access file {}: {}", i, e)))?;
            let name = file.name().map(|n| n.to_string()).unwrap_or_default();
            if !name.starts_with(src_prefix) || name.ends_with('/') {
                continue;
            }
            if file.is_symlink() {
                return Err(PackageError::Zip(format!(
                    "symlink entry rejected: '{}'",
                    name
                )));
            }
            let rel_path = &name[src_prefix.len()..];
            // Only extract top-level `.md` files under `skills/` (matches skill loader).
            if rel_path.contains('/') || !rel_path.to_ascii_lowercase().ends_with(".md") {
                continue;
            }
            if extracted_count >= max_files {
                tracing::warn!(
                    entry = %name,
                    max_files,
                    "Ignoring extra bundled skill file beyond limit"
                );
                continue;
            }
            if file.size() > max_entry_bytes {
                return Err(PackageError::Zip(format!(
                    "Skill file '{}' exceeds {} byte limit",
                    name, max_entry_bytes
                )));
            }
            let dst_path = Self::safe_join_within(dst_dir, rel_path)?;
            if !created_root {
                std::fs::create_dir_all(dst_dir)?;
                created_root = true;
            }
            if dst_path.exists() {
                let _ = std::fs::remove_file(&dst_path);
            }
            Self::copy_zip_entry_bounded_sync(
                &mut file,
                &dst_path,
                &name,
                max_entry_bytes,
                budget,
            )?;
            extracted_count += 1;
        }
        Ok(())
    }

    /// Extract a directory from the archive (synchronous)
    fn extract_directory_sync<R: Read + std::io::Seek>(
        archive: &mut ZipArchive<R>,
        src_prefix: &str,
        dst_dir: &Path,
        budget: &mut InstallBudget,
    ) -> Result<(), PackageError> {
        let mut created_root = false;

        for i in 0..archive.len() {
            let mut file = archive
                .by_index(i)
                .map_err(|e| PackageError::Zip(format!("Failed to access file {}: {}", i, e)))?;

            // zip 9: `name()` validates UTF-8 and returns Result — an invalid
            // name can never match an expected prefix, so it degrades to "".
            let name = file.name().map(|n| n.to_string()).unwrap_or_default();

            // Check if file starts with prefix
            if name.starts_with(src_prefix) && !name.ends_with('/') {
                // Remove prefix to get relative path
                let rel_path = name[src_prefix.len()..].to_string();
                let dst_path = Self::safe_join_within(dst_dir, &rel_path)?;

                // Per-file + cumulative size caps.
                let entry_size = file.size();
                if file.is_symlink() {
                    return Err(PackageError::Zip(format!(
                        "symlink entry rejected: '{}'",
                        name
                    )));
                }
                if entry_size > Self::effective_max_file_size() {
                    return Err(PackageError::Zip(format!(
                        "File '{}' is {} bytes (exceeds {} byte limit)",
                        name,
                        entry_size,
                        Self::effective_max_file_size()
                    )));
                }
                if entry_size > budget.remaining_bytes() {
                    return Err(PackageError::Zip(format!(
                        "Total extracted size exceeds {} bytes across the whole install (zip-bomb suspected)",
                        Self::effective_max_total_size()
                    )));
                }

                // Create root and parent directories lazily on the first matching entry.
                if !created_root {
                    std::fs::create_dir_all(dst_dir)?;
                    created_root = true;
                }
                if let Some(parent) = dst_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }

                // Extract file bounded by actual decompressed bytes.
                if dst_path.exists() {
                    let _ = std::fs::remove_file(&dst_path);
                }
                let unix_mode = file.unix_mode();
                Self::copy_zip_entry_bounded_sync(
                    &mut file,
                    &dst_path,
                    &name,
                    Self::effective_max_file_size(),
                    budget,
                )?;
                Self::apply_extracted_unix_permissions(&dst_path, unix_mode, false);
            }
        }

        Ok(())
    }

    /// Create a sidecar JSON file for WASM extensions (synchronous)
    fn create_sidecar_json_sync(
        manifest: &ExtensionPackageManifest,
        json_path: &Path,
    ) -> Result<(), PackageError> {
        use serde_json::json;

        // Build metrics array if capabilities exist
        let metrics = manifest
            .capabilities
            .as_ref()
            .map(|cap| {
                cap.metrics
                    .iter()
                    .map(|m| {
                        json!({
                            "name": m.name,
                            "display_name": m.display_name,
                            "data_type": m.data_type,
                            "unit": m.unit,
                            "min": m.min,
                            "max": m.max,
                            "required": false
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        // Build commands array if capabilities exist
        let commands = manifest.capabilities.as_ref().map(|cap| {
            cap.commands.iter().map(|c| {
                json!({
                    "name": c.name,
                    "display_name": c.display_name,
                    "payload_template": "",
                    "parameters": c.parameters.as_ref().map(|params| {
                        if let serde_json::Value::Object(props) = params {
                            if let Some(serde_json::Value::Object(props_map)) = props.get("properties") {
                                return props_map.iter().map(|(name, _)| {
                                    json!({
                                        "name": name,
                                        "display_name": name,
                                        "description": "",
                                        "param_type": "String",
                                        "required": false,
                                        "default_value": null,
                                        "min": null,
                                        "max": null,
                                        "options": []
                                    })
                                }).collect::<Vec<_>>();
                            }
                        }
                        Vec::<serde_json::Value>::new()
                    }).unwrap_or_default(),
                    "fixed_values": {},
                    "samples": [],
                    "description": ""
                })
            }).collect::<Vec<_>>()
        }).unwrap_or_default();

        let sidecar_data = json!({
            "id": manifest.id,
            "name": manifest.name,
            "version": manifest.version,
            "description": manifest.description,
            "author": manifest.author,
            "homepage": manifest.homepage,
            "license": manifest.license,
            "file_path": None::<String>,
            "metrics": metrics,
            "commands": commands
        });

        let content = serde_json::to_string_pretty(&sidecar_data).map_err(|e| {
            PackageError::InvalidManifest(format!("Failed to serialize sidecar JSON: {}", e))
        })?;

        std::fs::write(json_path, content).map_err(|e| {
            PackageError::Io(std::io::Error::other(format!(
                "Failed to write sidecar JSON: {}",
                e
            )))
        })?;

        Ok(())
    }

    /// Uninstall an extension — removes its directory EXCEPT the
    /// extension-private `data/` subdir, which the platform contract
    /// guarantees survives upgrades AND uninstall (pipelines, face
    /// libraries, licenses, capture history live there). Operators wipe
    /// it explicitly if they truly want a clean removal.
    pub async fn uninstall(install_dir: &Path, extension_id: &str) -> Result<(), PackageError> {
        if !is_valid_extension_id(extension_id) {
            return Err(PackageError::InvalidManifest(format!(
                "Invalid extension id '{}'",
                extension_id
            )));
        }
        let ext_dir = install_dir.join(extension_id);
        if std::fs::symlink_metadata(&ext_dir).is_ok() {
            let data_dir = ext_dir.join("data");
            tracing::info!(
                "uninstall: removing extension directory while preserving data/ and mounts: {}",
                ext_dir.display()
            );
            let outcome = tokio::task::spawn_blocking(move || {
                remove_dir_preserving_mounts(&ext_dir, None, &[data_dir])
            })
            .await
            .map_err(|e| PackageError::Io(std::io::Error::other(e.to_string())))?;
            if let Some(err) = outcome.first_error {
                return Err(PackageError::Io(err));
            }
        }

        Ok(())
    }
}

/// Platform format types used in the extension system
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformFormat {
    /// Hyphen format: "windows-x86_64", "darwin-aarch64"
    /// Used in marketplace metadata `builds` keys
    Hyphen,
    /// Underscore format: "windows_amd64", "darwin_aarch64"
    /// Used in .nep package `binaries` keys and filenames
    Underscore,
}

/// Detect the current platform
/// Returns platform string in underscore format (e.g., "darwin_aarch64")
/// to match the format used in extension packages
pub fn detect_platform() -> String {
    detect_platform_with_format(PlatformFormat::Underscore)
}

/// Detect the current platform with specified format
pub fn detect_platform_with_format(format: PlatformFormat) -> String {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;

    match (os, arch, format) {
        // macOS
        ("macos", "aarch64", PlatformFormat::Hyphen) => "darwin-aarch64".to_string(),
        ("macos", "aarch64", PlatformFormat::Underscore) => "darwin_aarch64".to_string(),
        ("macos", "x86_64", PlatformFormat::Hyphen) => "darwin-x86_64".to_string(),
        ("macos", "x86_64", PlatformFormat::Underscore) => "darwin_x86_64".to_string(),
        // Linux
        ("linux", "x86_64", PlatformFormat::Hyphen) => "linux-x86_64".to_string(),
        ("linux", "x86_64", PlatformFormat::Underscore) => "linux_amd64".to_string(),
        ("linux", "aarch64", PlatformFormat::Hyphen) => "linux-aarch64".to_string(),
        ("linux", "aarch64", PlatformFormat::Underscore) => "linux_arm64".to_string(),
        // Windows
        ("windows", "x86_64", PlatformFormat::Hyphen) => "windows-x86_64".to_string(),
        ("windows", "x86_64", PlatformFormat::Underscore) => "windows_amd64".to_string(),
        ("windows", "aarch64", PlatformFormat::Hyphen) => "windows-aarch64".to_string(),
        ("windows", "aarch64", PlatformFormat::Underscore) => "windows_arm64".to_string(),
        // Fallback
        _ => match format {
            PlatformFormat::Hyphen => format!("{}-{}", os, arch),
            PlatformFormat::Underscore => format!("{}_{}", os, arch),
        },
    }
}

/// Convert platform format between hyphen and underscore
pub fn convert_platform_format(platform: &str, target_format: PlatformFormat) -> String {
    // Detect source format
    let (os, arch) = if platform.contains('-') {
        // Hyphen format: "windows-x86_64"
        let parts: Vec<&str> = platform.splitn(2, '-').collect();
        if parts.len() == 2 {
            (parts[0], parts[1])
        } else {
            return platform.to_string();
        }
    } else if platform.contains('_') {
        // Underscore format: "windows_amd64"
        let parts: Vec<&str> = platform.splitn(2, '_').collect();
        if parts.len() == 2 {
            (parts[0], parts[1])
        } else {
            return platform.to_string();
        }
    } else {
        return platform.to_string();
    };

    // Map arch names: x86_64 <-> amd64, aarch64 <-> arm64
    let normalized_arch = match arch {
        "x86_64" | "amd64" => ("x86_64", "amd64"),
        "aarch64" | "arm64" => ("aarch64", "arm64"),
        _ => (arch, arch),
    };

    match target_format {
        PlatformFormat::Hyphen => format!("{}-{}", os, normalized_arch.0),
        PlatformFormat::Underscore => format!("{}_{}", os, normalized_arch.1),
    }
}

/// Per-INSTALL extraction budget, shared across every phase (manifest,
/// binary, bundled libs, frontend/models/assets/config directories).
/// Each phase used to carry its own 500MB budget — a crafted package
/// could legally extract ~2.7GB total. One budget, charged by all.
#[derive(Debug)]
pub(crate) struct InstallBudget {
    total_bytes: u64,
    file_count: usize,
}

impl InstallBudget {
    pub(crate) fn new() -> Self {
        Self {
            total_bytes: 0,
            file_count: 0,
        }
    }

    pub(crate) fn remaining_bytes(&self) -> u64 {
        ExtensionPackage::effective_max_total_size().saturating_sub(self.total_bytes)
    }

    pub(crate) fn check_file_count_before_add(&self) -> Result<(), PackageError> {
        if self.file_count + 1 > ExtensionPackage::MAX_EXTRACT_FILE_COUNT {
            return Err(PackageError::Zip(format!(
                "More than {} files extracted across the whole install (zip-bomb suspected)",
                ExtensionPackage::MAX_EXTRACT_FILE_COUNT
            )));
        }
        Ok(())
    }

    /// Charge one extracted file; error when cumulative caps blow.
    pub(crate) fn charge(&mut self, bytes: u64) -> Result<(), PackageError> {
        self.total_bytes = self.total_bytes.saturating_add(bytes);
        self.file_count += 1;
        if self.total_bytes > ExtensionPackage::effective_max_total_size() {
            return Err(PackageError::Zip(format!(
                "Total extracted size exceeds {} bytes across the whole install (zip-bomb suspected)",
                ExtensionPackage::effective_max_total_size()
            )));
        }
        if self.file_count > ExtensionPackage::MAX_EXTRACT_FILE_COUNT {
            return Err(PackageError::Zip(format!(
                "More than {} files extracted across the whole install (zip-bomb suspected)",
                ExtensionPackage::MAX_EXTRACT_FILE_COUNT
            )));
        }
        Ok(())
    }
}

impl Default for InstallBudget {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod data_dir_tests {
    use super::*;

    fn scratch(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("nep-datadir-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn uninstall_preserves_extension_data_dir() {
        let install_dir = scratch("un");
        let ext_dir = install_dir.join("vision-hub");
        std::fs::create_dir_all(ext_dir.join("data")).unwrap();
        std::fs::write(ext_dir.join("data/pipelines.json"), r#"[{"id":"gate"}]"#).unwrap();
        std::fs::write(ext_dir.join("data/license.key"), "NP1.x.y").unwrap();
        std::fs::write(ext_dir.join("manifest.json"), "{}").unwrap();
        std::fs::create_dir_all(ext_dir.join("binaries")).unwrap();
        std::fs::write(ext_dir.join("binaries/extension.dylib"), b"bin").unwrap();

        ExtensionPackage::uninstall(&install_dir, "vision-hub")
            .await
            .unwrap();

        // Package files gone…
        assert!(!ext_dir.join("manifest.json").exists());
        assert!(!ext_dir.join("binaries").exists());
        // …private data survives
        assert!(ext_dir.join("data/pipelines.json").exists());
        assert!(ext_dir.join("data/license.key").exists());
        let _ = std::fs::remove_dir_all(&install_dir);
    }
}

#[cfg(test)]
mod install_budget_tests {
    use super::*;

    #[test]
    fn budget_is_cumulative_across_phases() {
        // Each phase used to carry its own 500MB budget; the shared budget
        // must trip on the CUMULATIVE total, which is the whole point.
        let mut b = InstallBudget::new();
        let per = 200 * 1024 * 1024 + 1; // exceeds nothing alone? 200MB+1 each
        // 500MB cap / (200MB+1) → third charge must blow the total.
        assert!(b.charge(200 * 1024 * 1024).is_ok());
        assert!(b.charge(200 * 1024 * 1024).is_ok());
        let err = b.charge(per).unwrap_err().to_string();
        assert!(err.contains("Total extracted size"), "got: {err}");
        let _ = per;
    }

    #[test]
    fn budget_counts_files_cumulatively() {
        let mut b = InstallBudget::new();
        for _ in 0..ExtensionPackage::MAX_EXTRACT_FILE_COUNT {
            b.charge(1).unwrap();
        }
        let err = b.charge(1).unwrap_err().to_string();
        assert!(err.contains("files"), "got: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safe_join_within_rejects_traversal() {
        use ExtensionPackage;
        let dst = std::path::Path::new("/tmp/ext-install");

        // Normal relative path resolves within dst_dir
        let ok = ExtensionPackage::safe_join_within(dst, "frontend/dist/bundle.js").unwrap();
        assert!(
            ok.starts_with(dst),
            "normal path should stay within dst_dir"
        );

        // '..' in rel_path must be rejected (zip slip)
        assert!(
            ExtensionPackage::safe_join_within(dst, "../../etc/cron.d/backdoor").is_err(),
            "traversal via .. must be rejected"
        );
        // Mid-path '..' also rejected
        assert!(
            ExtensionPackage::safe_join_within(dst, "frontend/../../../etc/passwd").is_err(),
            "mid-path traversal must be rejected"
        );
        // Absolute path rejected
        assert!(
            ExtensionPackage::safe_join_within(dst, "/etc/passwd").is_err(),
            "absolute path must be rejected"
        );
        // '.' is allowed (no-op)
        assert!(
            ExtensionPackage::safe_join_within(dst, "frontend/./bundle.js").is_ok(),
            "current-dir component should be allowed"
        );
    }

    #[test]
    fn test_detect_platform() {
        let platform = detect_platform();
        println!("Detected platform: {}", platform);
        assert!(!platform.is_empty());
    }

    #[test]
    fn test_format_constants() {
        assert_eq!(PACKAGE_FORMAT, "neomind-extension-package");
        assert_eq!(CURRENT_ABI_VERSION, 3);
        assert_eq!(MIN_ABI_VERSION, 3);
    }

    #[test]
    fn test_frontend_string_format() {
        // Test that frontend field accepts string format (backward compatibility)
        let json = r#"{
            "format": "neomind-extension-package",
            "abi_version": 3,
            "id": "test-extension",
            "name": "Test Extension",
            "version": "1.0.0",
            "frontend": "frontend/"
        }"#;

        let manifest: ExtensionPackageManifest =
            serde_json::from_str(json).expect("Failed to parse manifest with string frontend");

        assert_eq!(manifest.id, "test-extension");
        assert!(manifest.frontend.is_some());
        assert!(manifest.frontend.as_ref().unwrap().components.is_empty());
    }

    #[test]
    fn test_frontend_struct_format() {
        // Test that frontend field accepts struct format
        let json = r#"{
            "format": "neomind-extension-package",
            "abi_version": 3,
            "id": "test-extension",
            "name": "Test Extension",
            "version": "1.0.0",
            "frontend": {
                "components": [
                    {
                        "type": "card",
                        "name": "Weather Card",
                        "description": "A weather display card",
                        "category": "widget",
                        "bundle_path": "dist/bundle.js",
                        "export_name": "WeatherCard"
                    }
                ]
            }
        }"#;

        let manifest: ExtensionPackageManifest =
            serde_json::from_str(json).expect("Failed to parse manifest with struct frontend");

        assert_eq!(manifest.id, "test-extension");
        assert!(manifest.frontend.is_some());
        assert_eq!(manifest.frontend.as_ref().unwrap().components.len(), 1);
        assert_eq!(
            manifest.frontend.as_ref().unwrap().components[0].name,
            "Weather Card"
        );
    }

    #[test]
    fn test_frontend_null_format() {
        // Test that frontend field accepts null/missing
        let json = r#"{
            "format": "neomind-extension-package",
            "abi_version": 3,
            "id": "test-extension",
            "name": "Test Extension",
            "version": "1.0.0"
        }"#;

        let manifest: ExtensionPackageManifest =
            serde_json::from_str(json).expect("Failed to parse manifest without frontend");

        assert_eq!(manifest.id, "test-extension");
        assert!(manifest.frontend.is_none());
    }

    fn unique_nonce() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        N.fetch_add(1, Ordering::SeqCst)
    }

    /// Build a minimal valid .nep (in-memory) for the current platform, so
    /// install tests don't depend on a real extension package.
    fn build_test_nep() -> Vec<u8> {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-install-file","name":"Test","version":"9.9.9","binaries":{{"{}":"{}"}},"type":"native"}}"#,
            platform, binary_entry
        );
        let buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(buf);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("manifest.json", opts).unwrap();
        zw.write_all(manifest.as_bytes()).unwrap();
        zw.start_file(&binary_entry, opts).unwrap();
        zw.write_all(b"fake binary").unwrap();
        zw.finish().unwrap().into_inner()
    }

    #[test]
    fn test_install_from_file_streams_archive() {
        // install_from_file must match install_sync for identical package
        // data (both share install_from_archive) — proves the file-backed
        // path works end-to-end without buffering the archive in memory.
        let zip_bytes = build_test_nep();
        let tmp = std::env::temp_dir().join(format!("neomind-test-install-{}.nep", unique_nonce()));
        std::fs::write(&tmp, &zip_bytes).unwrap();

        let target_sync =
            std::env::temp_dir().join(format!("neomind-test-sync-{}", unique_nonce()));
        let target_file =
            std::env::temp_dir().join(format!("neomind-test-file-{}", unique_nonce()));
        std::fs::create_dir_all(&target_sync).unwrap();
        std::fs::create_dir_all(&target_file).unwrap();

        let via_sync = ExtensionPackage::install_sync(&zip_bytes, &target_sync);
        let via_file = ExtensionPackage::install_from_file(&tmp, &target_file);

        // cleanup
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&target_sync);
        let _ = std::fs::remove_dir_all(&target_file);

        let via_sync = via_sync.expect("install_sync should succeed on test package");
        let via_file = via_file.expect("install_from_file should succeed on test package");

        // Same package → same metadata + checksum (computed via &[u8] vs a
        // streamed file, but the underlying bytes are identical).
        assert_eq!(via_file.extension_id, via_sync.extension_id);
        assert_eq!(via_file.version, via_sync.version);
        assert_eq!(via_file.checksum, via_sync.checksum);
        assert_eq!(via_file.extension_id, "test-install-file");
        assert!(!via_file.checksum.is_empty());
    }

    /// Current process RSS in KB (ps-based; works on macOS + Linux).
    fn current_rss_kb() -> u64 {
        let out = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps failed");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse()
            .unwrap_or(0)
    }

    /// Proves install_from_file does NOT buffer the whole package in memory.
    /// Builds a ~150 MB package streaming to disk (1 MB write buffer, so the
    /// build itself stays low-memory), then measures RSS before/after install.
    /// A streaming install's RSS delta is far below the package size; an
    /// in-memory install would spike by ~3x the package size and fail.
    #[test]
    #[ignore = "allocates 150 MB temp .nep package to verify streaming RSS footprint"]
    fn test_install_from_file_memory_footprint() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-mem","name":"T","version":"1.0.0","binaries":{{"{}":"{}"}},"type":"native"}}"#,
            platform, binary_entry
        );

        // Stream-build a ~150 MB Stored (uncompressed) zip: 1 MB buffer in a
        // loop, so the package bytes are never all in memory during build.
        let target_pkg_mb: u64 = 150;
        let tmp = std::env::temp_dir().join(format!("neomind-memtest-{}.nep", unique_nonce()));
        {
            let file = std::fs::File::create(&tmp).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            let chunk = vec![0xABu8; 1024 * 1024]; // 1 MB
            for _ in 0..target_pkg_mb {
                zw.write_all(&chunk).unwrap();
            }
            zw.finish().unwrap();
        }
        let pkg_size = std::fs::metadata(&tmp).unwrap().len();
        let pkg_mb = pkg_size as f64 / 1024.0 / 1024.0;
        println!("package size: {:.0} MB", pkg_mb);

        let target =
            std::env::temp_dir().join(format!("neomind-memtest-target-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        let rss_before = current_rss_kb();
        let result = ExtensionPackage::install_from_file(&tmp, &target);
        let rss_after = current_rss_kb();

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&target);

        result.expect("install_from_file should succeed on a large package");

        let delta_mb = (rss_after as i64 - rss_before as i64) as f64 / 1024.0;
        println!(
            "RSS before: {} KB, after: {} KB, delta: {:.1} MB (package {:.0} MB)",
            rss_before, rss_after, delta_mb, pkg_mb
        );
        // Streaming: delta must be far below the package size — only chunk
        // buffers + zip metadata are held. An in-memory install would spike
        // by ~3x package size. Allow 30% headroom for allocator/page artifacts.
        assert!(
            delta_mb < pkg_mb * 0.3,
            "RSS grew {:.1} MB for a {:.0} MB package — install_from_file is buffering the whole package in memory!",
            delta_mb,
            pkg_mb
        );
    }

    /// Upload path = load (stream hash + manifest) + install (file-backed
    /// extract). Proves the async path also streams — a 150 MB upload must
    /// not spike RSS the way the old read_to_end + Cursor did.
    #[tokio::test]
    #[ignore = "allocates 150 MB temp .nep package to verify streaming RSS footprint"]
    async fn test_upload_path_memory_footprint() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-upload-mem","name":"T","version":"1.0.0","binaries":{{"{}":"{}"}},"type":"native"}}"#,
            platform, binary_entry
        );

        let target_pkg_mb: u64 = 150;
        let tmp =
            std::env::temp_dir().join(format!("neomind-upload-memtest-{}.nep", unique_nonce()));
        {
            let file = std::fs::File::create(&tmp).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored);
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            let chunk = vec![0xABu8; 1024 * 1024];
            for _ in 0..target_pkg_mb {
                zw.write_all(&chunk).unwrap();
            }
            zw.finish().unwrap();
        }
        let pkg_size = std::fs::metadata(&tmp).unwrap().len();
        let pkg_mb = pkg_size as f64 / 1024.0 / 1024.0;

        let target =
            std::env::temp_dir().join(format!("neomind-upload-memtest-target-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        let rss_before = current_rss_kb();
        let package = ExtensionPackage::load(&tmp)
            .await
            .expect("load should succeed");
        let _result = package
            .install(&target)
            .await
            .expect("install should succeed");
        let rss_after = current_rss_kb();

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&target);

        let delta_mb = (rss_after as i64 - rss_before as i64) as f64 / 1024.0;
        println!(
            "upload path RSS before: {} KB, after: {} KB, delta: {:.1} MB (package {:.0} MB)",
            rss_before, rss_after, delta_mb, pkg_mb
        );
        assert!(
            delta_mb < pkg_mb * 0.3,
            "upload path RSS grew {:.1} MB for {:.0} MB package — load/install not streaming!",
            delta_mb,
            pkg_mb
        );
    }

    #[test]
    fn test_install_handles_utf8_and_empty_entry_names() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        // Ends with a multi-byte UTF-8 character (previously panicked on &name[name.len() - 1..])
        let utf8_sibling = format!("binaries/{}/权重", platform);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-utf8-names","name":"UTF8","version":"1.0.0","binaries":{{"{}":"{}"}},"type":"native"}}"#,
            platform, binary_entry
        );

        let buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(buf);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("manifest.json", opts).unwrap();
        zw.write_all(manifest.as_bytes()).unwrap();
        zw.start_file(&binary_entry, opts).unwrap();
        zw.write_all(b"fake binary").unwrap();
        zw.start_file(&utf8_sibling, opts).unwrap();
        zw.write_all(b"utf8 sibling").unwrap();
        // Empty entry name (previously caused integer underflow on name.len() - 1)
        zw.start_file("", opts).unwrap();
        zw.write_all(b"empty").unwrap();
        let zip_bytes = zw.finish().unwrap().into_inner();

        let target = std::env::temp_dir().join(format!("neomind-test-utf8-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        let res = ExtensionPackage::install_sync(&zip_bytes, &target);
        let sibling_extracted = target.join("test-utf8-names").join(&utf8_sibling).exists();
        let _ = std::fs::remove_dir_all(&target);

        res.expect("install_sync must not panic on empty or multi-byte UTF-8 entry names");
        assert!(sibling_extracted, "UTF-8 sibling file should be extracted");
    }

    #[test]
    fn test_read_file_from_zip_rejects_oversized_manifest() {
        use std::io::Write;
        let buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(buf);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("manifest.json", opts).unwrap();
        let oversized = vec![b' '; (ExtensionPackage::MAX_ZIP_TEXT_FILE_SIZE + 64) as usize];
        zw.write_all(&oversized).unwrap();
        let zip_bytes = zw.finish().unwrap().into_inner();

        let err = ExtensionPackage::from_bytes(zip_bytes)
            .expect_err("oversized manifest.json must be rejected");
        assert!(
            matches!(err, PackageError::Zip(_)),
            "expected PackageError::Zip, got: {err:?}"
        );
    }

    #[tokio::test]
    async fn test_async_install_propagates_zip_slip_in_optional_dirs() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-zipslip-models","name":"Slip","version":"1.0.0","binaries":{{"{}":"{}"}},"type":"native"}}"#,
            platform, binary_entry
        );

        let tmp = std::env::temp_dir().join(format!("neomind-test-zipslip-{}.nep", unique_nonce()));
        {
            let file = std::fs::File::create(&tmp).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            zw.write_all(b"fake binary").unwrap();
            zw.start_file("models/../../escape.txt", opts).unwrap();
            zw.write_all(b"pwn").unwrap();
            zw.finish().unwrap();
        }

        let target =
            std::env::temp_dir().join(format!("neomind-test-zipslip-dir-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        let pkg = ExtensionPackage::load(&tmp).await.unwrap();
        let err = pkg
            .install(&target)
            .await
            .expect_err("zip-slip in models/ must propagate PackageError::Zip");

        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_dir_all(&target);

        assert!(
            matches!(err, PackageError::Zip(_)),
            "expected PackageError::Zip, got: {err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_install_sync_restores_executable_permissions_and_strips_suid() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;

        let platform = detect_platform();
        let lib_ext = if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let sidecar_entry = format!("binaries/{}/helper-sidecar", platform);
        let manifest = format!(
            r#"{{"format":"neomind-extension-package","abi_version":3,"id":"test-unix-perms","name":"Perms","version":"1.0.0","binaries":{{"{}":"{}"}},"type":"native","frontend":{{"components":[],"pages":[]}}}}"#,
            platform, binary_entry
        );

        let buf = std::io::Cursor::new(Vec::new());
        let mut zw = zip::ZipWriter::new(buf);
        let opts_data = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        let opts_exec = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
        let opts_suid = zip::write::SimpleFileOptions::default().unix_permissions(0o4755);

        zw.start_file("manifest.json", opts_data).unwrap();
        zw.write_all(manifest.as_bytes()).unwrap();
        zw.start_file(&binary_entry, opts_exec).unwrap();
        zw.write_all(b"fake binary").unwrap();
        zw.start_file(&sidecar_entry, opts_suid).unwrap();
        zw.write_all(b"#!/bin/sh\necho ok\n").unwrap();
        zw.start_file("frontend/app.js", opts_data).unwrap();
        zw.write_all(b"console.log('ok');").unwrap();
        let zip_bytes = zw.finish().unwrap().into_inner();

        let target = std::env::temp_dir().join(format!("neomind-test-perms-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        let res = ExtensionPackage::install_sync(&zip_bytes, &target)
            .expect("install_sync should succeed");

        let sidecar_mode = std::fs::metadata(target.join("test-unix-perms").join(&sidecar_entry))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        let binary_mode = std::fs::metadata(&res.binary_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        let frontend_mode = std::fs::metadata(target.join("test-unix-perms/frontend/app.js"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;

        let _ = std::fs::remove_dir_all(&target);

        assert_eq!(
            sidecar_mode, 0o755,
            "sidecar must be 0755 with SUID stripped, got {:o}",
            sidecar_mode
        );
        assert_ne!(binary_mode & 0o111, 0, "main binary must be executable");
        assert_eq!(
            frontend_mode & 0o111,
            0,
            "frontend asset must stay non-executable, got {:o}",
            frontend_mode
        );
    }

    #[test]
    fn test_validate_manifest_min_version() {
        let base = |min_ver: Option<&str>| ExtensionPackageManifest {
            format: PACKAGE_FORMAT.to_string(),
            format_version: None,
            abi_version: CURRENT_ABI_VERSION,
            id: "ver-check".to_string(),
            name: "Version Check".to_string(),
            description: None,
            version: "1.0.0".to_string(),
            author: None,
            license: None,
            homepage: None,
            repository: None,
            neomind: min_ver.map(|v| NeomindRequirements {
                min_version: Some(v.to_string()),
            }),
            binaries: HashMap::new(),
            frontend: None,
            capabilities: None,
            permissions: Vec::new(),
            extension_type: "native".to_string(),
            env_hints: None,
        };

        assert!(ExtensionPackage::validate_manifest(&base(None)).is_ok());
        assert!(ExtensionPackage::validate_manifest(&base(Some("0.1.0"))).is_ok());
        assert!(
            ExtensionPackage::validate_manifest(&base(Some(env!("CARGO_PKG_VERSION")))).is_ok()
        );
        let err = ExtensionPackage::validate_manifest(&base(Some("99.0.0")))
            .expect_err("future min_version must be rejected");
        assert!(matches!(err, PackageError::IncompatibleVersion { .. }));
    }

    #[test]
    fn test_install_atomic_staging_preserves_data_dir_and_rolls_back_on_error() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let build_pkg = |version: &str, payload: &[u8], extra_entry: Option<(&str, &[u8])>| {
            let manifest = format!(
                r#"{{"format":"neomind-extension-package","abi_version":3,"id":"atomic-ext","name":"Atomic","version":"{}","binaries":{{"{}":"{}"}},"type":"native"}}"#,
                version, platform, binary_entry
            );
            let buf = std::io::Cursor::new(Vec::new());
            let mut zw = zip::ZipWriter::new(buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            zw.write_all(payload).unwrap();
            if let Some((name, bytes)) = extra_entry {
                zw.start_file(name, opts).unwrap();
                zw.write_all(bytes).unwrap();
            }
            zw.finish().unwrap().into_inner()
        };

        let target = std::env::temp_dir().join(format!("neomind-test-atomic-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();

        // Install v1 and seed private `data/state.db`
        let v1 = build_pkg("1.0.0", b"bin-v1", Some(("resources/info.txt", b"res-v1")));
        let res1 = ExtensionPackage::install_sync(&v1, &target).expect("v1 install should succeed");
        assert_eq!(std::fs::read(&res1.binary_path).unwrap(), b"bin-v1");
        assert_eq!(
            std::fs::read(target.join("atomic-ext/resources/info.txt")).unwrap(),
            b"res-v1"
        );
        let data_file = target.join("atomic-ext/data/state.db");
        std::fs::create_dir_all(data_file.parent().unwrap()).unwrap();
        std::fs::write(&data_file, b"keep-me").unwrap();

        // Failed v2 upgrade (zip-slip in models/) must leave v1 and data/ untouched
        let bad_v2 = build_pkg(
            "2.0.0",
            b"bin-bad",
            Some(("models/../../escape.txt", b"pwn")),
        );
        assert!(ExtensionPackage::install_sync(&bad_v2, &target).is_err());
        assert_eq!(std::fs::read(&res1.binary_path).unwrap(), b"bin-v1");
        assert_eq!(std::fs::read(&data_file).unwrap(), b"keep-me");

        // Valid v2 upgrade swaps atomically and preserves `data/`
        let v2 = build_pkg("2.0.0", b"bin-v2", None);
        let res2 = ExtensionPackage::install_sync(&v2, &target).expect("v2 install should succeed");
        assert_eq!(std::fs::read(&res2.binary_path).unwrap(), b"bin-v2");
        assert_eq!(std::fs::read(&data_file).unwrap(), b"keep-me");
        assert!(!target.join("atomic-ext/resources").exists());

        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn test_validate_manifest_id_and_min_version_fail_closed() {
        let mut m = ExtensionPackageManifest {
            format: PACKAGE_FORMAT.to_string(),
            format_version: None,
            abi_version: CURRENT_ABI_VERSION,
            id: ".".to_string(),
            name: "Bad".to_string(),
            description: None,
            version: "1.0.0".to_string(),
            author: None,
            license: None,
            homepage: None,
            repository: None,
            neomind: None,
            binaries: HashMap::new(),
            frontend: None,
            capabilities: None,
            permissions: vec![],
            extension_type: "native".to_string(),
            env_hints: None,
        };
        assert!(ExtensionPackage::validate_manifest(&m).is_err());
        m.id = ".hidden".to_string();
        assert!(ExtensionPackage::validate_manifest(&m).is_err());
        m.id = "bad id".to_string();
        assert!(ExtensionPackage::validate_manifest(&m).is_err());
        m.id = "valid_ext-1".to_string();
        assert!(ExtensionPackage::validate_manifest(&m).is_ok());

        assert!(ExtensionPackage::validate_min_version(">= v99.0.0", "1.5.4").is_err());
        assert!(ExtensionPackage::validate_min_version("V99.0", "1.5.4").is_err());
        assert!(ExtensionPackage::validate_min_version("^99.0.0", "1.5.4").is_err());
        assert!(ExtensionPackage::validate_min_version("not-a-version", "1.5.4").is_err());
        assert!(ExtensionPackage::validate_min_version(">= v1.5.4", "1.5.4-rc.1").is_ok());
        assert!(ExtensionPackage::validate_min_version("1.5", "1.5.4").is_ok());
    }

    #[test]
    fn test_install_upgrade_preserves_legacy_root_state_and_downloaded_models() {
        use std::io::Write;
        let platform = detect_platform();
        let lib_ext = if platform.starts_with("windows") {
            "dll"
        } else if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let build_pkg = |version: &str, payload: &[u8], extras: &[(&str, &[u8])]| {
            let manifest = format!(
                r#"{{"format":"neomind-extension-package","abi_version":3,"id":"legacy-state-ext","name":"LegacyState","version":"{}","binaries":{{"{}":"{}"}},"type":"native"}}"#,
                version, platform, binary_entry
            );
            let buf = std::io::Cursor::new(Vec::new());
            let mut zw = zip::ZipWriter::new(buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            zw.write_all(payload).unwrap();
            for (name, bytes) in extras {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(bytes).unwrap();
            }
            zw.finish().unwrap().into_inner()
        };

        let target = std::env::temp_dir().join(format!("neomind-test-legacy-{}", unique_nonce()));
        std::fs::create_dir_all(&target).unwrap();
        let ext_dir = target.join("legacy-state-ext");

        // Install v1 with bundled model, resources, and root SKILL.md
        let v1 = build_pkg(
            "1.0.0",
            b"bin-v1",
            &[
                ("models/bundled.onnx", b"bundled-v1"),
                ("resources/old.txt", b"old-res"),
                ("SKILL.md", b"skill-v1"),
            ],
        );
        ExtensionPackage::install_sync(&v1, &target).expect("v1 install should succeed");

        // Seed private data/, legacy root runtime state files, stale lib+sidecar, and Model Zoo downloads
        std::fs::create_dir_all(ext_dir.join("data")).unwrap();
        std::fs::write(ext_dir.join("data/state.db"), b"data-keep").unwrap();
        std::fs::write(ext_dir.join("devices.json"), br#"{"devices":[1]}"#).unwrap();
        std::fs::write(ext_dir.join("config.json"), br#"{"host":"10.0.0.1"}"#).unwrap();
        std::fs::write(ext_dir.join("state.json"), br#"{"ok":true}"#).unwrap();
        std::fs::write(ext_dir.join("stale.dylib"), b"stale-lib").unwrap();
        std::fs::write(ext_dir.join("stale.json"), b"stale-sidecar").unwrap();
        std::fs::write(ext_dir.join("models/custom-zoo.onnx"), b"zoo-weights").unwrap();
        std::fs::create_dir_all(ext_dir.join("models/zoo-subdir")).unwrap();
        std::fs::write(ext_dir.join("models/zoo-subdir/model.bin"), b"zoo-sub").unwrap();

        // Upgrade to v2 with updated bundled model, no resources/, no SKILL.md
        let v2 = build_pkg(
            "2.0.0",
            b"bin-v2",
            &[("models/bundled.onnx", b"bundled-v2")],
        );
        let res2 = ExtensionPackage::install_sync(&v2, &target).expect("v2 install should succeed");
        assert_eq!(
            std::fs::read(ext_dir.join("data/state.db")).unwrap(),
            b"data-keep"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("devices.json")).unwrap(),
            br#"{"devices":[1]}"#
        );
        assert_eq!(
            std::fs::read(ext_dir.join("config.json")).unwrap(),
            br#"{"host":"10.0.0.1"}"#
        );
        assert_eq!(
            std::fs::read(ext_dir.join("state.json")).unwrap(),
            br#"{"ok":true}"#
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/custom-zoo.onnx")).unwrap(),
            b"zoo-weights"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/zoo-subdir/model.bin")).unwrap(),
            b"zoo-sub"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/bundled.onnx")).unwrap(),
            b"bundled-v2"
        );
        assert!(!ext_dir.join("stale.dylib").exists());
        assert!(!ext_dir.join("stale.json").exists());
        assert!(!ext_dir.join("SKILL.md").exists());
        assert!(!ext_dir.join("resources").exists());
        assert_eq!(res2.models_dir, Some(ext_dir.join("models")));

        // Upgrade to v3 with NO models/ directory in the .nep at all
        let v3 = build_pkg("3.0.0", b"bin-v3", &[]);
        let res3 = ExtensionPackage::install_sync(&v3, &target).expect("v3 install should succeed");
        assert_eq!(
            std::fs::read(ext_dir.join("models/custom-zoo.onnx")).unwrap(),
            b"zoo-weights"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/zoo-subdir/model.bin")).unwrap(),
            b"zoo-sub"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("devices.json")).unwrap(),
            br#"{"devices":[1]}"#
        );
        assert_eq!(
            std::fs::read(ext_dir.join("data/state.db")).unwrap(),
            b"data-keep"
        );
        assert_eq!(res3.models_dir, Some(ext_dir.join("models")));

        let _ = std::fs::remove_dir_all(&target);
    }

    #[test]
    fn test_rollback_preserved_entries_restores_data_root_and_models() {
        let root = std::env::temp_dir().join(format!("neomind-test-rollback-{}", unique_nonce()));
        let backup_dir = root.join("backup");
        let staging_dir = root.join("staging");
        std::fs::create_dir_all(backup_dir.join("data")).unwrap();
        std::fs::create_dir_all(backup_dir.join("models")).unwrap();
        std::fs::create_dir_all(staging_dir.join("models")).unwrap();

        std::fs::write(backup_dir.join("data/db.redb"), b"db-bytes").unwrap();
        std::fs::write(backup_dir.join("devices.json"), b"dev-bytes").unwrap();
        std::fs::write(backup_dir.join("models/zoo.onnx"), b"zoo-bytes").unwrap();
        std::fs::write(staging_dir.join("manifest.json"), b"{}").unwrap();
        std::fs::write(staging_dir.join("models/bundled.onnx"), b"bundled-new").unwrap();

        let mut moved = Vec::new();
        preserve_upgrade_state(&backup_dir, &staging_dir, &mut moved)
            .expect("preserve_upgrade_state should succeed");

        assert!(staging_dir.join("data/db.redb").exists());
        assert!(staging_dir.join("devices.json").exists());
        assert!(staging_dir.join("models/zoo.onnx").exists());
        assert!(!backup_dir.join("data/db.redb").exists());
        assert!(!backup_dir.join("devices.json").exists());
        assert!(!backup_dir.join("models/zoo.onnx").exists());

        assert!(rollback_preserved_entries("test-ext", &moved));
        assert_eq!(
            std::fs::read(backup_dir.join("data/db.redb")).unwrap(),
            b"db-bytes"
        );
        assert_eq!(
            std::fs::read(backup_dir.join("devices.json")).unwrap(),
            b"dev-bytes"
        );
        assert_eq!(
            std::fs::read(backup_dir.join("models/zoo.onnx")).unwrap(),
            b"zoo-bytes"
        );
        assert_eq!(
            std::fs::read(staging_dir.join("models/bundled.onnx")).unwrap(),
            b"bundled-new"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_remove_backup_dir_safely_preserves_copied_models_and_data() {
        let backup_dir =
            std::env::temp_dir().join(format!("neomind-test-rm-backup-{}", unique_nonce()));
        std::fs::create_dir_all(backup_dir.join("data")).unwrap();
        std::fs::create_dir_all(backup_dir.join("models")).unwrap();
        std::fs::create_dir_all(backup_dir.join("binaries")).unwrap();

        std::fs::write(backup_dir.join("data/db.redb"), b"db-keep").unwrap();
        std::fs::write(backup_dir.join("models/zoo.onnx"), b"zoo-keep").unwrap();
        std::fs::write(backup_dir.join("models/bundled.onnx"), b"bundled-drop").unwrap();
        std::fs::write(backup_dir.join("binaries/ext.dylib"), b"bin-drop").unwrap();
        std::fs::write(backup_dir.join("manifest.json"), b"{}").unwrap();

        let skip = vec![backup_dir.join("data"), backup_dir.join("models/zoo.onnx")];
        remove_backup_dir_safely(&backup_dir, &skip);

        assert_eq!(
            std::fs::read(backup_dir.join("data/db.redb")).unwrap(),
            b"db-keep"
        );
        assert_eq!(
            std::fs::read(backup_dir.join("models/zoo.onnx")).unwrap(),
            b"zoo-keep"
        );
        assert!(!backup_dir.join("models/bundled.onnx").exists());
        assert!(!backup_dir.join("binaries").exists());
        assert!(!backup_dir.join("manifest.json").exists());

        let _ = std::fs::remove_dir_all(&backup_dir);
    }

    #[cfg(unix)]
    #[test]
    fn test_install_upgrade_preserves_symlinked_data_and_models() {
        use std::io::Write;
        use std::os::unix::fs::symlink;

        let platform = detect_platform();
        let lib_ext = if platform.starts_with("darwin") {
            "dylib"
        } else {
            "so"
        };
        let binary_entry = format!("binaries/{}/extension.{}", platform, lib_ext);
        let build_pkg = |version: &str, payload: &[u8], extras: &[(&str, &[u8])]| {
            let manifest = format!(
                r#"{{"format":"neomind-extension-package","abi_version":3,"id":"symlink-ext","name":"SymlinkExt","version":"{}","binaries":{{"{}":"{}"}},"type":"native"}}"#,
                version, platform, binary_entry
            );
            let buf = std::io::Cursor::new(Vec::new());
            let mut zw = zip::ZipWriter::new(buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("manifest.json", opts).unwrap();
            zw.write_all(manifest.as_bytes()).unwrap();
            zw.start_file(&binary_entry, opts).unwrap();
            zw.write_all(payload).unwrap();
            for (name, bytes) in extras {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(bytes).unwrap();
            }
            zw.finish().unwrap().into_inner()
        };

        let nonce = unique_nonce();
        let target = std::env::temp_dir().join(format!("neomind-test-symlink-{}", nonce));
        let ext_data_target =
            std::env::temp_dir().join(format!("neomind-test-symlink-data-{}", nonce));
        let ext_models_target =
            std::env::temp_dir().join(format!("neomind-test-symlink-models-{}", nonce));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(&ext_data_target).unwrap();
        std::fs::create_dir_all(&ext_models_target).unwrap();
        std::fs::write(ext_data_target.join("state.db"), b"ext-db").unwrap();
        std::fs::write(ext_models_target.join("zoo.onnx"), b"ext-zoo").unwrap();

        let ext_dir = target.join("symlink-ext");

        // Install v1 (no models/) and symlink data/ + models/ to external targets
        let v1 = build_pkg("1.0.0", b"bin-v1", &[]);
        ExtensionPackage::install_sync(&v1, &target).expect("v1 install should succeed");
        symlink(&ext_data_target, ext_dir.join("data")).unwrap();
        symlink(&ext_models_target, ext_dir.join("models")).unwrap();

        // Upgrade to v2 (no models/): both symlinks and their target files must survive
        let v2 = build_pkg("2.0.0", b"bin-v2", &[]);
        ExtensionPackage::install_sync(&v2, &target).expect("v2 install should succeed");
        assert_eq!(
            std::fs::read_link(ext_dir.join("data")).unwrap(),
            ext_data_target
        );
        assert_eq!(
            std::fs::read_link(ext_dir.join("models")).unwrap(),
            ext_models_target
        );
        assert_eq!(
            std::fs::read(ext_data_target.join("state.db")).unwrap(),
            b"ext-db"
        );
        assert_eq!(
            std::fs::read(ext_models_target.join("zoo.onnx")).unwrap(),
            b"ext-zoo"
        );

        // Upgrade to v3 (ships models/bundled.onnx): bundled goes into real dir, external target untouched, data symlink intact
        let v3 = build_pkg(
            "3.0.0",
            b"bin-v3",
            &[("models/bundled.onnx", b"bundled-v3")],
        );
        ExtensionPackage::install_sync(&v3, &target).expect("v3 install should succeed");
        assert!(
            !std::fs::symlink_metadata(ext_dir.join("models"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/bundled.onnx")).unwrap(),
            b"bundled-v3"
        );
        assert_eq!(
            std::fs::read(ext_models_target.join("zoo.onnx")).unwrap(),
            b"ext-zoo"
        );
        assert_eq!(
            std::fs::read_link(ext_dir.join("data")).unwrap(),
            ext_data_target
        );

        // Replace data/ with a dangling symlink and upgrade to v4: dangling symlink must still survive
        let dangling_target =
            std::env::temp_dir().join(format!("neomind-test-dangling-missing-{}", nonce));
        std::fs::remove_file(ext_dir.join("data")).unwrap();
        symlink(&dangling_target, ext_dir.join("data")).unwrap();
        let v4 = build_pkg("4.0.0", b"bin-v4", &[]);
        ExtensionPackage::install_sync(&v4, &target).expect("v4 install should succeed");
        assert_eq!(
            std::fs::read_link(ext_dir.join("data")).unwrap(),
            dangling_target
        );

        let _ = std::fs::remove_dir_all(&target);
        let _ = std::fs::remove_dir_all(&ext_data_target);
        let _ = std::fs::remove_dir_all(&ext_models_target);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uninstall_handles_symlinked_models_without_enotdir() {
        let nonce = unique_nonce();
        let install_dir =
            std::env::temp_dir().join(format!("neomind-test-uninstall-sym-{}", nonce));
        let ext_models_target =
            std::env::temp_dir().join(format!("neomind-test-uninstall-models-{}", nonce));
        let ext_dir = install_dir.join("sym-ext");
        std::fs::create_dir_all(ext_dir.join("data")).unwrap();
        std::fs::create_dir_all(&ext_models_target).unwrap();
        std::fs::write(ext_dir.join("data/state.db"), b"keep-data").unwrap();
        std::fs::write(ext_models_target.join("zoo.onnx"), b"keep-zoo").unwrap();
        std::os::unix::fs::symlink(&ext_models_target, ext_dir.join("models")).unwrap();
        std::fs::write(ext_dir.join("manifest.json"), b"{}").unwrap();

        ExtensionPackage::uninstall(&install_dir, "sym-ext")
            .await
            .expect("uninstall must unlink directory symlinks without ENOTDIR");

        assert!(ext_dir.join("data/state.db").exists());
        assert!(!ext_dir.join("manifest.json").exists());
        assert!(std::fs::symlink_metadata(ext_dir.join("models")).is_err());
        assert_eq!(
            std::fs::read(ext_models_target.join("zoo.onnx")).unwrap(),
            b"keep-zoo"
        );

        assert!(
            ExtensionPackage::uninstall(&install_dir, "../escape")
                .await
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&install_dir);
        let _ = std::fs::remove_dir_all(&ext_models_target);
    }

    #[test]
    fn test_swap_in_place_preserving_mounts_preserves_data_root_and_models() {
        let nonce = unique_nonce();
        let root = std::env::temp_dir().join(format!("neomind-test-inplace-{}", nonce));
        let ext_dir = root.join("ext");
        let staging_dir = root.join("staging");
        std::fs::create_dir_all(ext_dir.join("data")).unwrap();
        std::fs::create_dir_all(ext_dir.join("models/sub")).unwrap();
        std::fs::create_dir_all(ext_dir.join("resources")).unwrap();
        std::fs::create_dir_all(staging_dir.join("models")).unwrap();

        std::fs::write(ext_dir.join("data/db.redb"), b"data-keep").unwrap();
        std::fs::write(ext_dir.join("devices.json"), b"dev-keep").unwrap();
        std::fs::write(ext_dir.join("manifest.json"), b"old-manifest").unwrap();
        std::fs::write(ext_dir.join("resources/old.txt"), b"old-res").unwrap();
        std::fs::write(ext_dir.join("models/bundled.onnx"), b"bundled-v1").unwrap();
        std::fs::write(ext_dir.join("models/zoo.onnx"), b"zoo-keep").unwrap();
        std::fs::write(ext_dir.join("models/sub/item.bin"), b"sub-keep").unwrap();

        std::fs::write(staging_dir.join("manifest.json"), b"new-manifest").unwrap();
        std::fs::write(staging_dir.join("models/bundled.onnx"), b"bundled-v2").unwrap();

        swap_in_place_preserving_mounts(&ext_dir, &staging_dir).unwrap();

        assert_eq!(
            std::fs::read(ext_dir.join("data/db.redb")).unwrap(),
            b"data-keep"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("devices.json")).unwrap(),
            b"dev-keep"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("manifest.json")).unwrap(),
            b"new-manifest"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/bundled.onnx")).unwrap(),
            b"bundled-v2"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/zoo.onnx")).unwrap(),
            b"zoo-keep"
        );
        assert_eq!(
            std::fs::read(ext_dir.join("models/sub/item.bin")).unwrap(),
            b"sub-keep"
        );
        assert!(!ext_dir.join("resources").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_validate_manifest_rejects_data_binary_path() {
        let mut manifest = ExtensionPackageManifest {
            format: PACKAGE_FORMAT.to_string(),
            format_version: None,
            abi_version: CURRENT_ABI_VERSION,
            id: "bad-data-bin".to_string(),
            name: "Bad Data Bin".to_string(),
            description: None,
            version: "1.0.0".to_string(),
            author: None,
            license: None,
            homepage: None,
            repository: None,
            neomind: None,
            binaries: std::collections::HashMap::from([(
                detect_platform(),
                "Data/libext.dylib".to_string(),
            )]),
            frontend: None,
            capabilities: None,
            permissions: Vec::new(),
            extension_type: "native".to_string(),
            env_hints: None,
        };
        let err = ExtensionPackage::validate_manifest(&manifest).unwrap_err();
        assert!(err.to_string().contains("reserved 'data/'"));

        manifest.binaries.insert(detect_platform(), "data/libext.so".to_string());
        assert!(ExtensionPackage::validate_manifest(&manifest).is_err());

        manifest
            .binaries
            .insert(detect_platform(), "binaries/darwin_aarch64/libext.dylib".to_string());
        assert!(ExtensionPackage::validate_manifest(&manifest).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn test_swap_in_place_preserving_mounts_rolls_back_on_error() {
        use std::os::unix::fs::PermissionsExt;

        let nonce = unique_nonce();
        let root = std::env::temp_dir().join(format!("neomind-test-inplace-rb-{}", nonce));
        let ext_dir = root.join("ext");
        let staging_dir = root.join("staging");
        let ro_dir = ext_dir.join("models/locked");
        std::fs::create_dir_all(ext_dir.join("data")).unwrap();
        std::fs::create_dir_all(&ro_dir).unwrap();
        std::fs::create_dir_all(staging_dir.join("models")).unwrap();

        std::fs::write(ext_dir.join("data/state.json"), b"keep-data").unwrap();
        std::fs::write(ext_dir.join("manifest.json"), b"v1-manifest").unwrap();
        std::fs::write(ext_dir.join("old_only.txt"), b"v1-only").unwrap();
        std::fs::write(ro_dir.join("keep.bin"), b"keep-locked").unwrap();

        // Trigger a merge failure by placing a regular file in staging matching a read-only dir.
        std::fs::write(staging_dir.join("manifest.json"), b"v2-manifest").unwrap();
        std::fs::write(staging_dir.join("new_only.txt"), b"v2-only").unwrap();
        std::fs::write(staging_dir.join("models/locked"), b"conflict").unwrap();

        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = swap_in_place_preserving_mounts(&ext_dir, &staging_dir);
        // Always restore write permission before assertions/cleanup.
        let _ = std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755));

        if unsafe { libc::geteuid() } != 0 {
            assert!(res.is_err(), "expected permission error triggering rollback");
            assert_eq!(
                std::fs::read(ext_dir.join("manifest.json")).unwrap(),
                b"v1-manifest"
            );
            assert_eq!(
                std::fs::read(ext_dir.join("old_only.txt")).unwrap(),
                b"v1-only"
            );
            assert!(!ext_dir.join("new_only.txt").exists());
            assert_eq!(
                std::fs::read(ext_dir.join("data/state.json")).unwrap(),
                b"keep-data"
            );
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn test_wasm_only_package_rejected() {
        use std::io::Write;
        let nonce = unique_nonce();
        let target_dir = std::env::temp_dir().join(format!("neomind-test-wasm-reject-{}", nonce));
        std::fs::create_dir_all(&target_dir).unwrap();

        let manifest = serde_json::json!({
            "format": PACKAGE_FORMAT,
            "abi_version": CURRENT_ABI_VERSION,
            "id": "wasm-legacy",
            "name": "WASM Legacy",
            "version": "1.0.0",
            "type": "wasm",
            "binaries": {
                "wasm": "binaries/wasm/extension.wasm"
            }
        });

        let mut buf = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("manifest.json", options).unwrap();
            zip.write_all(manifest.to_string().as_bytes()).unwrap();
            zip.start_file("binaries/wasm/extension.wasm", options)
                .unwrap();
            zip.write_all(b"\0asm\x01\x00\x00\x00").unwrap();
            zip.finish().unwrap();
        }
        let bytes = buf.into_inner();

        let pkg = ExtensionPackage::from_bytes(bytes.clone()).unwrap();
        assert!(pkg.get_binary_path().is_none());

        let err = ExtensionPackage::install_sync(&bytes, &target_dir).unwrap_err();
        match err {
            PackageError::UnsupportedPlatform(msg) => {
                assert!(
                    msg.contains("WASM extensions are no longer supported"),
                    "unexpected message: {msg}"
                );
            }
            other => panic!("expected UnsupportedPlatform, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&target_dir);
    }

    #[test]
    fn test_legacy_root_state_file_excludes_wasm_artifacts_and_sidecar() {
        let nonce = unique_nonce();
        let backup_dir = std::env::temp_dir().join(format!("neomind-test-wasm-state-{}", nonce));
        std::fs::create_dir_all(&backup_dir).unwrap();
        std::fs::write(backup_dir.join("legacy.wasm"), b"\0asm").unwrap();
        std::fs::write(backup_dir.join("legacy.json"), b"{}").unwrap();
        std::fs::write(backup_dir.join("devices.json"), b"[]").unwrap();

        assert!(!is_legacy_root_state_file(&backup_dir, "legacy.wasm"));
        assert!(!is_legacy_root_state_file(&backup_dir, "LEGACY.WASM"));
        assert!(!is_legacy_root_state_file(&backup_dir, "legacy.json"));
        assert!(is_legacy_root_state_file(&backup_dir, "devices.json"));

        let _ = std::fs::remove_dir_all(&backup_dir);
    }
}

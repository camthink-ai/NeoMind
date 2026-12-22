//! Canonical data-directory resolution for every persistent store.
//!
//! Historical state this module fixes: all redb stores were opened with
//! cwd-relative `"data/*.redb"` literals while extension install paths (and
//! a handful of agent helpers) honored `NEOMIND_DATA_DIR` — a split-brain
//! under custom data dirs, and the root cause behind "extensions silently
//! vanished after an upgrade" incidents. Every store now resolves through
//! [`data_dir`] / [`store_path`].
//!
//! Legacy compatibility: with `NEOMIND_DATA_DIR` set, if a store file
//! exists ONLY at the old cwd-relative `data/<file>` location we keep
//! using it, so existing deployments never lose data across an upgrade.
//! Fresh installs get everything inside the data dir. Migrating is a
//! plain file move; a warn (once per file) points the operator at it.

use std::path::{Path, PathBuf};

/// The platform's data directory: `$NEOMIND_DATA_DIR` when set (non-empty),
/// else the cwd-relative `"data"` default (what install.sh's systemd unit
/// guarantees via `WorkingDirectory`).
pub fn data_dir() -> PathBuf {
    match std::env::var_os("NEOMIND_DATA_DIR") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from("data"),
    }
}

/// Strict-override mode: `NEOMIND_STRICT_DATA_DIR` (any non-empty value)
/// disables the legacy cwd-relative fallback entirely. The fallback exists
/// so an operator who upgrades and points `NEOMIND_DATA_DIR` at a fresh
/// location does not silently start empty while their data still sits in
/// `./data/` — but it also means a stray cwd `data/` SILENTLY splits stores
/// across two trees (the exact trap a verification run fell into: temp
/// canonical dir + repo checkout cwd → half the stores followed the env,
/// half followed the legacy probe). Strict mode is the deterministic
/// override for tests, tooling, and operators who want exactly that.
pub fn strict_data_dir() -> bool {
    matches!(std::env::var_os("NEOMIND_STRICT_DATA_DIR"), Some(v) if !v.is_empty())
}

/// Resolve the path of a store file (e.g. `"extensions.redb"`, `"memory"`),
/// with the legacy cwd-relative fallback described in the module docs.
///
/// Env unset ⇒ always the historical path — zero behavior change for the
/// default deployment. `NEOMIND_STRICT_DATA_DIR` set ⇒ never falls back.
pub fn store_path(file: &str) -> PathBuf {
    match std::env::var_os("NEOMIND_DATA_DIR") {
        Some(v) if !v.is_empty() => {
            let canonical = data_dir().join(file);
            let legacy = Path::new("data").join(file);
            resolve(&canonical, &legacy, file, strict_data_dir())
        }
        _ => Path::new("data").join(file),
    }
}

/// Whether a custom images directory override (`NEOMIND_IMAGES_DIR`) is active.
pub fn has_custom_images_dir() -> bool {
    matches!(std::env::var_os("NEOMIND_IMAGES_DIR"), Some(v) if !v.is_empty())
}

/// Canonical images directory for this process: `$NEOMIND_IMAGES_DIR` when set
/// (non-empty), else `<data_dir>/images`.
pub fn images_dir() -> PathBuf {
    let canonical = data_dir();
    resolve_images_dir(
        std::env::var_os("NEOMIND_IMAGES_DIR").as_deref(),
        &canonical,
        &canonical,
    )
}

/// Resolve the images directory associated with `base_data_dir`.
///
/// When `base_data_dir` refers to the process's canonical [`data_dir`] (even if
/// one side is relative and the other is absolute/canonicalized), a non-empty
/// `NEOMIND_IMAGES_DIR` override applies. When callers pass an isolated
/// directory (e.g. a `TempDir` in unit tests), this stays strictly inside
/// `base_data_dir/images` so process-global env vars never hijack isolated runs.
pub fn images_dir_for(base_data_dir: &Path) -> PathBuf {
    let canonical = data_dir();
    resolve_images_dir(
        std::env::var_os("NEOMIND_IMAGES_DIR").as_deref(),
        base_data_dir,
        &canonical,
    )
}

/// Decision core for image-directory resolution, parameterized so tests cover
/// all branches without mutating process-global environment variables.
fn resolve_images_dir(
    env_override: Option<&std::ffi::OsStr>,
    base_data_dir: &Path,
    canonical_data_dir: &Path,
) -> PathBuf {
    if let Some(custom) = env_override
        && !custom.is_empty()
        && paths_refer_to_same_dir(base_data_dir, canonical_data_dir)
    {
        return PathBuf::from(custom);
    }
    base_data_dir.join("images")
}

fn normalize_lexical(p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    };
    let mut out = PathBuf::new();
    for component in abs.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if matches!(
                    out.components().next_back(),
                    Some(std::path::Component::Normal(_))
                ) {
                    out.pop();
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn canonicalize_or_ancestor(p: &Path) -> PathBuf {
    let abs = normalize_lexical(p);
    if let Ok(canon) = std::fs::canonicalize(&abs) {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = abs.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            tail.push(name.to_os_string());
        }
        if let Ok(mut canon) = std::fs::canonicalize(parent) {
            for seg in tail.into_iter().rev() {
                canon.push(seg);
            }
            return canon;
        }
        cur = parent;
    }
    abs
}

/// Whether `a` and `b` refer to the same directory, even when one path is
/// relative and the other is absolute, contains `./` or `..` segments, or does
/// not exist yet.
pub fn paths_refer_to_same_dir(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if normalize_lexical(a) == normalize_lexical(b) {
        return true;
    }
    canonicalize_or_ancestor(a) == canonicalize_or_ancestor(b)
}

/// Whether `path` resides inside `dir`.
///
/// Resolves relative paths against the current working directory and
/// canonicalizes the deepest existing ancestor so non-existent paths under
/// relative/absolute directories match while existing symlinks pointing outside
/// `dir` return `false`.
pub fn path_is_inside_dir(path: &Path, dir: &Path) -> bool {
    canonicalize_or_ancestor(path).starts_with(canonicalize_or_ancestor(dir))
}

/// Stores (file names) this process redirected to the legacy cwd-relative
/// path. Server startup logs this list prominently: a split-brain data dir
/// is invisible otherwise until data "goes missing".
pub fn legacy_redirected_stores() -> Vec<String> {
    WARNED.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Decision core, parameterized on strictness so tests cover both modes
/// without touching process-global env vars.
fn resolve(canonical: &Path, legacy: &Path, file: &str, strict: bool) -> PathBuf {
    if strict {
        canonical.to_path_buf()
    } else {
        resolve_with_legacy_fallback(canonical, legacy, file)
    }
}

fn resolve_with_legacy_fallback(canonical: &Path, legacy: &Path, file: &str) -> PathBuf {
    if canonical.exists() || !legacy.exists() {
        canonical.to_path_buf()
    } else {
        // Warn once per file — several call sites resolve per process.
        let mut warned = WARNED.lock().unwrap_or_else(|e| e.into_inner());
        if !warned.iter().any(|f| f == file) {
            warned.push(file.to_string());
            tracing::warn!(
                file,
                legacy = %legacy.display(),
                canonical = %canonical.display(),
                "Store found at the legacy cwd-relative path; using it for \
                 compatibility. Move the file to the canonical path to migrate."
            );
        }
        legacy.to_path_buf()
    }
}

static WARNED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nm-core-paths-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn canonical_wins_when_it_exists() {
        let tmp = scratch("c");
        for d in ["custom", "legacy"] {
            std::fs::create_dir_all(tmp.join(d)).unwrap();
            std::fs::write(tmp.join(d).join("x.redb"), b"").unwrap();
        }
        let got = resolve_with_legacy_fallback(
            &tmp.join("custom/x.redb"),
            &tmp.join("legacy/x.redb"),
            "x.redb",
        );
        assert_eq!(got, tmp.join("custom/x.redb"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn canonical_wins_when_neither_exists() {
        let tmp = scratch("n");
        let got = resolve_with_legacy_fallback(
            &tmp.join("custom/x.redb"),
            &tmp.join("legacy/x.redb"),
            "x.redb",
        );
        assert_eq!(got, tmp.join("custom/x.redb"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn legacy_used_when_only_it_exists() {
        let tmp = scratch("l");
        std::fs::create_dir_all(tmp.join("legacy")).unwrap();
        std::fs::write(tmp.join("legacy/x.redb"), b"").unwrap();
        let got = resolve_with_legacy_fallback(
            &tmp.join("custom/x.redb"),
            &tmp.join("legacy/x.redb"),
            "x.redb",
        );
        assert_eq!(got, tmp.join("legacy/x.redb"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn strict_mode_never_falls_back_even_when_only_legacy_exists() {
        let tmp = scratch("s");
        std::fs::create_dir_all(tmp.join("legacy")).unwrap();
        std::fs::write(tmp.join("legacy/x.redb"), b"").unwrap();
        let got = resolve(
            &tmp.join("custom/x.redb"),
            &tmp.join("legacy/x.redb"),
            "x.redb",
            true,
        );
        assert_eq!(got, tmp.join("custom/x.redb"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn non_strict_still_falls_back() {
        let tmp = scratch("ns");
        std::fs::create_dir_all(tmp.join("legacy")).unwrap();
        std::fs::write(tmp.join("legacy/x.redb"), b"").unwrap();
        let got = resolve(
            &tmp.join("custom/x.redb"),
            &tmp.join("legacy/x.redb"),
            "x.redb",
            false,
        );
        assert_eq!(got, tmp.join("legacy/x.redb"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn join_semantics() {
        assert_eq!(
            Path::new("data").join("a.redb"),
            PathBuf::from("data/a.redb")
        );
    }

    #[test]
    fn images_dir_falls_back_when_override_unset_or_empty() {
        let base = Path::new("/tmp/nm-data");
        assert_eq!(
            resolve_images_dir(None, base, base),
            PathBuf::from("/tmp/nm-data/images")
        );
        assert_eq!(
            resolve_images_dir(Some(std::ffi::OsStr::new("")), base, base),
            PathBuf::from("/tmp/nm-data/images")
        );
    }

    #[test]
    fn images_dir_uses_override_for_canonical_data_dir() {
        let base = Path::new("/tmp/nm-data");
        let custom = std::ffi::OsStr::new("/mnt/ssd/cam-images");
        assert_eq!(
            resolve_images_dir(Some(custom), base, base),
            PathBuf::from("/mnt/ssd/cam-images")
        );
    }

    #[test]
    fn images_dir_matches_relative_and_absolute_canonical_dir() {
        let cwd = std::env::current_dir().unwrap();
        let rel = Path::new("data");
        let abs = cwd.join("data");
        let custom = std::ffi::OsStr::new("/mnt/ssd/cam-images");
        assert_eq!(
            resolve_images_dir(Some(custom), &abs, rel),
            PathBuf::from("/mnt/ssd/cam-images")
        );
        assert_eq!(
            resolve_images_dir(Some(custom), rel, &abs),
            PathBuf::from("/mnt/ssd/cam-images")
        );
    }

    #[test]
    fn images_dir_ignores_override_for_isolated_temp_dir() {
        let canonical = Path::new("/var/lib/neomind/data");
        let isolated = Path::new("/tmp/isolated-test-dir");
        let custom = std::ffi::OsStr::new("/mnt/ssd/cam-images");
        assert_eq!(
            resolve_images_dir(Some(custom), isolated, canonical),
            PathBuf::from("/tmp/isolated-test-dir/images")
        );
    }

    #[test]
    fn paths_refer_to_same_dir_handles_relative_nonexistent_and_dot_segments() {
        let cwd = std::env::current_dir().unwrap();
        let rel = Path::new("./__nm_nonexistent_dir_a/../__nm_nonexistent_dir_b");
        let abs = cwd.join("__nm_nonexistent_dir_b");
        assert!(paths_refer_to_same_dir(rel, &abs));
        assert!(paths_refer_to_same_dir(&abs, rel));
        assert!(!paths_refer_to_same_dir(
            rel,
            &cwd.join("__nm_nonexistent_dir_c")
        ));
    }

    #[test]
    fn path_is_inside_dir_handles_relative_and_nonexistent_children() {
        let cwd = std::env::current_dir().unwrap();
        let rel_dir = Path::new("./__nm_nonexistent_root/images");
        let abs_child = cwd.join("__nm_nonexistent_root/images/cam1/img.png");
        let abs_other = cwd.join("__nm_nonexistent_other/images/cam1/img.png");
        assert!(path_is_inside_dir(&abs_child, rel_dir));
        assert!(!path_is_inside_dir(&abs_other, rel_dir));

        let tmp = scratch("inside");
        let images = tmp.join("images");
        let existing = images.join("a/b.png");
        std::fs::create_dir_all(existing.parent().unwrap()).unwrap();
        std::fs::write(&existing, b"ok").unwrap();
        assert!(path_is_inside_dir(&existing, &images));
        assert!(!path_is_inside_dir(&tmp.join("other.png"), &images));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}

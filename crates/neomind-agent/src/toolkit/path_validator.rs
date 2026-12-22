//! Shared path validation logic for file tools:
//! - [`PathValidator::resolve_path`]: strict directory allowlist (`data_dir` +
//!   `NEOMIND_ALLOWED_WRITE_DIRS`) used by `file_write` and `file_edit`.
//! - [`PathValidator::resolve_read_path`]: open absolute-path reads + minimal
//!   sensitive denylist used by `file_read`.

use std::path::{Path, PathBuf};

use super::error::{Result, ToolError};

/// File names that are always forbidden (security-sensitive).
const FORBIDDEN_NAMES: &[&str] = &[".env"];

/// Secret / credential filenames never readable even under open-read mode.
const FORBIDDEN_READ_SECRET_NAMES: &[&str] = &[
    ".netrc",
    ".pgpass",
    ".my.cnf",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".dockercfg",
];

/// Internal NeoMind secret/key filenames never writable or readable via file tools.
const FORBIDDEN_INTERNAL_SECRET_NAMES: &[&str] = &[
    ".jwt_secret",
    "jwt_secret",
    "encryption_key",
    "secret_key",
    "master_key",
];

/// Sensitive key / certificate store extensions forbidden for `file_read`.
const FORBIDDEN_READ_SECRET_EXTENSIONS: &[&str] =
    &["pem", "key", "p12", "pfx", "jks", "keystore", "kdbx"];

/// SSH private key basenames (without extension); `*.pub` stays allowed.
const FORBIDDEN_SSH_KEY_NAMES: &[&str] = &["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", "id_xmss"];

/// Binary extensions that are forbidden.
const FORBIDDEN_BINARY_EXTENSIONS: &[&str] = &["so", "dll", "exe", "sys"];

/// Binary image extensions forbidden for text file writes (`file_write` / `file_edit`);
/// models must use `image_edit` instead of writing placeholder text into `.jpg`/`.png`.
const FORBIDDEN_WRITE_IMAGE_EXTENSIONS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "gif", "bmp", "ico", "tif", "tiff",
];

/// Maximum content size for file_write (1 MB).
pub const MAX_CONTENT_SIZE: usize = 1024 * 1024;

/// Maximum file size for file_edit (10 MB).
pub const MAX_FILE_SIZE: usize = 10 * 1024 * 1024;

/// Path validation policy for file tools.
#[derive(Clone)]
pub struct PathValidator {
    /// Primary data directory.
    data_dir: PathBuf,
    /// Additional allowed directories (from NEOMIND_ALLOWED_WRITE_DIRS).
    extra_dirs: Vec<PathBuf>,
}

impl PathValidator {
    /// Create a new validator with the given data directory.
    /// The primary data directory this validator was built with (tests use
    /// it to construct sibling tools over the same sandbox).
    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn new(data_dir: PathBuf) -> Self {
        let mut extra_dirs = Self::load_extra_dirs();
        let resolved_images = neomind_core::paths::images_dir_for(&data_dir);
        if !resolved_images.starts_with(&data_dir) && !extra_dirs.contains(&resolved_images) {
            extra_dirs.push(resolved_images);
        }
        Self {
            data_dir,
            extra_dirs,
        }
    }

    /// Load extra allowed directories from the `NEOMIND_ALLOWED_WRITE_DIRS` env var.
    /// Multiple directories separated by `:`.
    fn load_extra_dirs() -> Vec<PathBuf> {
        if let Ok(dirs) = std::env::var("NEOMIND_ALLOWED_WRITE_DIRS") {
            dirs.split(':')
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .filter(|p| p.exists())
                .collect()
        } else {
            Vec::new()
        }
    }

    /// All allowed directories (data_dir + extra_dirs).
    fn allowed_dirs(&self) -> Vec<&PathBuf> {
        let mut dirs: Vec<&PathBuf> = vec![&self.data_dir];
        dirs.extend(self.extra_dirs.iter());
        dirs
    }

    /// Resolve and validate a workspace write/edit path — must resolve under
    /// one of the allowed directories and rejects binary image extensions.
    pub fn resolve_path(&self, path_str: &str) -> Result<PathBuf> {
        self.resolve_workspace_path_inner(path_str, true)
    }

    /// Resolve and validate a workspace file path for read-only preview/download
    /// under allowed directories (`data_dir` + `NEOMIND_ALLOWED_WRITE_DIRS`).
    ///
    /// Unlike [`Self::resolve_path`], permits reading existing workspace image files
    /// while still enforcing traversal, symlink escape, memory-dir, binary, and
    /// sensitive filename checks on both lexical and canonical paths.
    pub fn resolve_workspace_read_path(&self, path_str: &str) -> Result<PathBuf> {
        self.resolve_workspace_path_inner(path_str, false)
    }

    fn resolve_workspace_path_inner(
        &self,
        path_str: &str,
        reject_image_writes: bool,
    ) -> Result<PathBuf> {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return Err(ToolError::InvalidArguments("Path cannot be empty".into()));
        }
        if trimmed.starts_with("$cached:") || trimmed.starts_with("/cached:") {
            return Err(ToolError::InvalidArguments(
                "`$cached:...` / `/cached:...` are read-only cache handles, not writable file paths — pass them to `file_read` or `vision`, or provide a real target file path."
                    .into(),
            ));
        }
        let path = self.expand_env_and_tilde(trimmed)?;

        // Check for ".." as a path component (not just substring)
        for component in path.components() {
            if component == std::path::Component::ParentDir {
                return Err(ToolError::PermissionDenied(
                    "Path traversal (..) is not allowed".into(),
                ));
            }
        }

        // If relative, resolve against data_dir
        let resolved = if path.is_relative() {
            self.data_dir.join(&path)
        } else {
            path
        };

        Self::check_workspace_path_rules(&resolved, reject_image_writes)?;

        // Verify path is under one of the allowed directories
        if !self.is_path_allowed(&resolved) {
            let allowed_str: Vec<String> = self
                .allowed_dirs()
                .into_iter()
                .map(|d| d.display().to_string())
                .collect();
            let preferred_dir = allowed_str
                .first()
                .map(String::as_str)
                .unwrap_or("the workspace directory");
            let hint = if reject_image_writes {
                format!(
                    " Pass a relative path (e.g. 'script.py') or write inside '{}' (do not use '/tmp' or '/workspace').",
                    preferred_dir
                )
            } else {
                format!(
                    " Pass a relative path inside '{}' or inspect files under allowed directories.",
                    preferred_dir
                )
            };
            return Err(ToolError::PermissionDenied(format!(
                "Path '{}' is outside allowed directories ({}).{}",
                path_str,
                allowed_str.join(", "),
                hint
            )));
        }

        // Re-check forbidden extensions and sensitive filenames on the canonical
        // target so an in-sandbox symlink (`note.txt -> .jwt_secret`) cannot
        // leak or overwrite restricted files.
        if let Some(canon) = Self::canonicalize_with_nonexistent_tail(&resolved)
            && canon != resolved
        {
            Self::check_workspace_path_rules(&canon, reject_image_writes)?;
        }

        self.reject_if_in_memory_dir(&resolved, path_str)?;

        Ok(resolved)
    }

    fn check_workspace_path_rules(candidate: &Path, reject_image_writes: bool) -> Result<()> {
        if let Some(ext) = candidate.extension().and_then(|e| e.to_str()) {
            let ext_lower = ext.to_lowercase();
            if FORBIDDEN_BINARY_EXTENSIONS.contains(&ext_lower.as_str()) {
                return Err(ToolError::PermissionDenied(format!(
                    "Writing binary .{} files is not allowed",
                    ext
                )));
            }
            if reject_image_writes && FORBIDDEN_WRITE_IMAGE_EXTENSIONS.contains(&ext_lower.as_str())
            {
                return Err(ToolError::InvalidArguments(format!(
                    "file_write is for text files only and cannot write binary image '.{}' files. Use `image_edit` to create or modify images.",
                    ext
                )));
            }
        }

        if let Some(name) = candidate.file_name().and_then(|n| n.to_str()) {
            let name_lower = name.to_ascii_lowercase();
            if FORBIDDEN_NAMES.contains(&name_lower.as_str())
                || name_lower.starts_with(".env.")
                || FORBIDDEN_INTERNAL_SECRET_NAMES.contains(&name_lower.as_str())
            {
                return Err(ToolError::PermissionDenied(format!(
                    "Writing '{}' is not allowed",
                    name
                )));
            }
        }

        Ok(())
    }

    /// Resolve and validate a path for `file_read` under open host-read policy
    /// plus a minimal sensitive denylist:
    /// - Expands leading `~` / `~/` against `$HOME`
    /// - Rejects `..` path traversal
    /// - Resolves relative paths against `data_dir` while allowing arbitrary
    ///   absolute paths
    /// - Enforces `<data_dir>/memory/` exclusion (must use the `memory` tool)
    /// - Blocks sensitive credential/key/auth paths on BOTH lexical and
    ///   canonicalized paths (prevents symlink bypasses)
    pub fn resolve_read_path(&self, path_str: &str) -> Result<PathBuf> {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return Err(ToolError::InvalidArguments("Path cannot be empty".into()));
        }

        let expanded = self.expand_env_and_tilde(trimmed)?;

        // Check for ".." as a path component before joining.
        for component in expanded.components() {
            if component == std::path::Component::ParentDir {
                return Err(ToolError::PermissionDenied(
                    "Path traversal (..) is not allowed".into(),
                ));
            }
        }

        let resolved = if expanded.is_relative() {
            self.data_dir.join(&expanded)
        } else {
            expanded
        };

        self.validate_resolved_read_path(&resolved)?;

        Ok(resolved)
    }

    /// Validate an already-resolved filesystem [`Path`] for `file_read`
    /// without whitespace trimming, tilde expansion, lossy UTF-8 string
    /// round-trips, or re-joining `data_dir`.
    pub fn validate_resolved_read_path(&self, resolved: &Path) -> Result<()> {
        for component in resolved.components() {
            if component == std::path::Component::ParentDir {
                return Err(ToolError::PermissionDenied(
                    "Path traversal (..) is not allowed".into(),
                ));
            }
        }

        let display_cow = resolved.to_string_lossy();
        let display = display_cow.as_ref();

        self.reject_if_in_memory_dir(resolved, display)?;
        Self::reject_if_sensitive_read(resolved, display)?;

        if let Some(canon) = Self::canonicalize_with_nonexistent_tail(resolved)
            && canon != resolved
        {
            Self::reject_if_sensitive_read(&canon, display)?;
        }

        Ok(())
    }

    fn expand_env_and_tilde(&self, trimmed: &str) -> Result<PathBuf> {
        fn strip_sep(rest: &str) -> &str {
            rest.trim_start_matches(['/', '\\'])
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_DATA_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_DATA_DIR"))
            && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        {
            let sub = strip_sep(rest);
            return Ok(if sub.is_empty() {
                self.data_dir.clone()
            } else {
                self.data_dir.join(sub)
            });
        }
        if let Some(rest) = trimmed
            .strip_prefix("${NEOMIND_IMAGES_DIR}")
            .or_else(|| trimmed.strip_prefix("$NEOMIND_IMAGES_DIR"))
            && (rest.is_empty() || rest.starts_with('/') || rest.starts_with('\\'))
        {
            let images_base = neomind_core::paths::images_dir_for(&self.data_dir);
            let sub = strip_sep(rest);
            return Ok(if sub.is_empty() {
                images_base
            } else {
                images_base.join(sub)
            });
        }
        Self::expand_tilde(trimmed)
    }

    fn expand_tilde(trimmed: &str) -> Result<PathBuf> {
        if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
            let home = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .ok_or_else(|| {
                    ToolError::PermissionDenied(
                        "Cannot expand '~': HOME environment variable is not set".into(),
                    )
                })?;
            if trimmed == "~" {
                Ok(home)
            } else {
                Ok(home.join(&trimmed[2..]))
            }
        } else {
            Ok(PathBuf::from(trimmed))
        }
    }

    fn reject_if_in_memory_dir(&self, resolved: &Path, path_str: &str) -> Result<()> {
        let memory_dir = self.data_dir.join("memory");
        let in_memory_lexical = resolved.starts_with(&memory_dir);
        let in_memory_canonical = Self::canonicalize_with_nonexistent_tail(&memory_dir)
            .zip(Self::canonicalize_with_nonexistent_tail(resolved))
            .is_some_and(|(canon_mem, canon_target)| canon_target.starts_with(&canon_mem));
        let in_memory_case_insensitive = cfg!(any(target_os = "macos", target_os = "windows"))
            && (resolved
                .strip_prefix(&self.data_dir)
                .ok()
                .is_some_and(|rel| {
                    matches!(
                        rel.components().next(),
                        Some(std::path::Component::Normal(s))
                            if s.to_string_lossy().eq_ignore_ascii_case("memory")
                    )
                })
                || Self::canonicalize_with_nonexistent_tail(&self.data_dir)
                    .zip(Self::canonicalize_with_nonexistent_tail(resolved))
                    .is_some_and(|(canon_data, canon_target)| {
                        canon_target
                            .strip_prefix(&canon_data)
                            .ok()
                            .is_some_and(|rel| {
                                matches!(
                                    rel.components().next(),
                                    Some(std::path::Component::Normal(s))
                                        if s.to_string_lossy().eq_ignore_ascii_case("memory")
                                )
                            })
                    }));
        if in_memory_lexical || in_memory_canonical || in_memory_case_insensitive {
            return Err(ToolError::PermissionDenied(format!(
                "Path '{}' is inside the memory store. Use the `memory` tool \
                 (action=read/rewrite/...) instead of file tools.",
                path_str
            )));
        }
        Ok(())
    }

    fn reject_if_sensitive_read(candidate: &Path, display_path: &str) -> Result<()> {
        if let Some(ext) = candidate.extension().and_then(|e| e.to_str()) {
            let ext_lower = ext.to_ascii_lowercase();
            if FORBIDDEN_BINARY_EXTENSIONS.contains(&ext_lower.as_str()) {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading binary .{} files is not allowed",
                    ext
                )));
            }
            if FORBIDDEN_READ_SECRET_EXTENSIONS.contains(&ext_lower.as_str()) {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading sensitive key/credential file '{}' is not allowed",
                    display_path
                )));
            }
        }

        let name_lower = candidate
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_ascii_lowercase());

        if let Some(ref name) = name_lower {
            if FORBIDDEN_NAMES.contains(&name.as_str())
                || name.starts_with(".env.")
                || FORBIDDEN_READ_SECRET_NAMES.contains(&name.as_str())
                || FORBIDDEN_INTERNAL_SECRET_NAMES.contains(&name.as_str())
            {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading sensitive file '{}' is not allowed",
                    display_path
                )));
            }
            if !name.ends_with(".pub")
                && (FORBIDDEN_SSH_KEY_NAMES.contains(&name.as_str())
                    || FORBIDDEN_SSH_KEY_NAMES
                        .iter()
                        .any(|base| name.starts_with(&format!("{base}."))))
            {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading private SSH key '{}' is not allowed",
                    display_path
                )));
            }
        }

        let comps: Vec<String> = candidate
            .components()
            .filter_map(|c| match c {
                std::path::Component::Normal(s) => Some(s.to_string_lossy().to_ascii_lowercase()),
                _ => None,
            })
            .collect();

        if comps.iter().any(|c| c == ".gnupg") {
            return Err(ToolError::PermissionDenied(format!(
                "Reading sensitive GPG directory path '{}' is not allowed",
                display_path
            )));
        }

        if comps.iter().any(|c| c == ".ssh")
            && !name_lower.as_deref().is_some_and(|n| n.ends_with(".pub"))
        {
            return Err(ToolError::PermissionDenied(format!(
                "Reading sensitive SSH path '{}' is not allowed",
                display_path
            )));
        }

        if comps.windows(2).any(|w| {
            matches!(
                (w[0].as_str(), w[1].as_str()),
                (".aws", "credentials")
                    | (".kube", "config")
                    | (".docker", "config.json")
                    | ("neomind", "api_key")
            )
        }) {
            return Err(ToolError::PermissionDenied(format!(
                "Reading sensitive credential path '{}' is not allowed",
                display_path
            )));
        }

        if candidate.is_absolute() {
            let norm_comps: &[String] = match comps.as_slice() {
                [first, second, ..] if first == "private" && second == "etc" => &comps[1..],
                other => other,
            };
            if matches!(
                norm_comps,
                [etc, ssh, target]
                    if etc == "etc"
                        && ssh == "ssh"
                        && target.starts_with("ssh_host_")
                        && target.ends_with("_key")
            ) {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading SSH host key '{}' is not allowed",
                    display_path
                )));
            }
            if matches!(
                norm_comps,
                [etc, target]
                    if etc == "etc"
                        && matches!(
                            target.as_str(),
                            "shadow"
                                | "shadow-"
                                | "gshadow"
                                | "gshadow-"
                                | "master.passwd"
                                | "sudoers"
                                | "sudoers.d"
                        )
            ) || matches!(
                norm_comps,
                [etc, dir, ..] if etc == "etc" && dir == "sudoers.d"
            ) {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading system auth file '{}' is not allowed",
                    display_path
                )));
            }
            if comps.first().map(String::as_str) == Some("proc")
                && comps.last().map(String::as_str) == Some("environ")
            {
                return Err(ToolError::PermissionDenied(format!(
                    "Reading process environment file '{}' is not allowed",
                    display_path
                )));
            }
        }

        Ok(())
    }

    /// Check if a resolved path is under any of the allowed directories.
    ///
    /// Uses canonicalization for existing paths. For non-existent paths,
    /// walks up to find the longest existing ancestor, canonicalizes it,
    /// then verifies the remaining non-existent suffix is safe.
    /// Fails closed (denies) if canonicalization fails.
    fn is_path_allowed(&self, resolved: &Path) -> bool {
        for dir in self.allowed_dirs() {
            let Some(canon_dir) = dir
                .canonicalize()
                .ok()
                .or_else(|| Self::canonicalize_with_nonexistent_tail(dir))
            else {
                continue;
            };
            // Case 1: File exists — canonicalize both and check prefix
            if resolved.exists() {
                if let Ok(canon_resolved) = resolved.canonicalize()
                    && canon_resolved.starts_with(&canon_dir)
                {
                    return true;
                }
                continue;
            }

            // Case 2: File doesn't exist — walk up to find longest existing ancestor,
            // canonicalize it to resolve symlinks, then verify containment.
            if let Some(ancestor) = Self::find_existing_ancestor(resolved)
                && let Ok(canon_ancestor) = ancestor.canonicalize()
                && canon_ancestor.starts_with(&canon_dir)
            {
                return true;
            }
            // If no existing ancestor found at all, deny (fail closed)
        }
        false
    }

    /// Walk up the path to find the longest existing ancestor.
    /// Returns None if no component of the path exists on disk.
    fn find_existing_ancestor(path: &Path) -> Option<PathBuf> {
        let mut current = path;
        loop {
            if current.exists() {
                return Some(current.to_path_buf());
            }
            current = current.parent()?;
        }
    }

    /// Canonicalize `path`, or if it does not yet exist, canonicalize its
    /// longest existing ancestor and re-append the remaining non-existent
    /// path components.
    fn canonicalize_with_nonexistent_tail(path: &Path) -> Option<PathBuf> {
        if path.exists() {
            return path.canonicalize().ok();
        }
        let mut tail = Vec::new();
        let mut current = path;
        while !current.exists() {
            let name = current.file_name()?;
            tail.push(name.to_os_string());
            current = current.parent()?;
        }
        let mut base = current.canonicalize().ok()?;
        for component in tail.into_iter().rev() {
            base.push(component);
        }
        Some(base)
    }
}

/// Perform an atomic file write: write to temp file, then rename.
/// On POSIX, rename is atomic on the same filesystem.
/// Preserves existing file permissions on overwrite.
pub fn atomic_write(path: &Path, content: &str) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory",
        )
    })?;

    // Generate temp file name
    let file_name = path
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no file name")
        })?
        .to_string_lossy();
    let tmp_name = format!(".{}.tmp", file_name);
    let tmp_path = parent.join(&tmp_name);

    // Write to temp file
    std::fs::write(&tmp_path, content)?;

    // Preserve original file permissions if overwriting
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp_path, meta.permissions());
    }

    // Atomic rename
    match std::fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Clean up temp file on rename failure
            let _ = std::fs::remove_file(&tmp_path);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validator() -> PathValidator {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.keep();
        PathValidator::new(path)
    }

    #[test]
    fn test_rejects_parent_dir_component() {
        let v = validator();
        assert!(v.resolve_path("../../etc/passwd").is_err());
        assert!(v.resolve_path("foo/../bar").is_err());
    }

    #[test]
    fn test_allows_double_dot_in_filename() {
        let v = validator();
        // "file..backup.txt" contains ".." but not as a path component
        // Actually this should be rejected by the component check since
        // ".." inside a filename is a Normal component, not ParentDir
        let result = v.resolve_path("file..backup.txt");
        assert!(result.is_ok(), "Double-dot in filename should be allowed");
    }

    #[test]
    fn test_rejects_binary_extensions() {
        let v = validator();
        for ext in &["so", "dll", "exe", "sys"] {
            assert!(
                v.resolve_path(&format!("test.{}", ext)).is_err(),
                "Should reject .{}",
                ext
            );
        }
    }

    #[test]
    fn test_rejects_env_files() {
        let v = validator();
        assert!(v.resolve_path(".env").is_err());
        assert!(v.resolve_path(".env.local").is_err());
        assert!(v.resolve_path(".env.production").is_err());
    }

    #[test]
    fn test_accepts_rs_file() {
        let v = validator();
        assert!(v.resolve_path("src/lib.rs").is_ok());
    }

    #[test]
    fn test_accepts_toml_file() {
        let v = validator();
        assert!(v.resolve_path("Cargo.toml").is_ok());
    }

    #[test]
    fn test_atomic_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.keep().join("test.txt");
        atomic_write(&path, "hello world").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world");
    }

    #[test]
    fn test_atomic_write_overwrite() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.keep().join("test.txt");
        std::fs::write(&path, "old content").unwrap();
        atomic_write(&path, "new content").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new content");
    }

    #[test]
    fn test_atomic_write_preserves_permissions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.keep().join("secret.txt");

        // Create file with restrictive permissions
        std::fs::write(&path, "secret").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        // Overwrite via atomic_write
        atomic_write(&path, "new secret").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new secret");

        // Verify permissions preserved
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            // Mask off file type bits, keep permission bits (0o777)
            assert_eq!(
                mode & 0o777,
                0o600,
                "Permissions should be preserved as 0600"
            );
        }
    }

    #[test]
    fn test_symlink_escape_blocked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();

        // Create a symlink: data/link -> /tmp (outside allowed dir)
        let link = data_dir.join("link");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/tmp", &link).unwrap();
        }

        let v = PathValidator::new(data_dir.clone());

        // Writing to data/link/escape.txt should be blocked
        // because canonicalizing the symlink resolves to /tmp which is outside data_dir
        let path = data_dir.join("link").join("escape.txt");
        if cfg!(unix) {
            // On Unix, the symlink exists, so canonicalize resolves it to /tmp
            // and /tmp/escape.txt does NOT start with /tmp/../data (the allowed dir)
            assert!(
                !v.is_path_allowed(&path),
                "Symlink escape should be blocked"
            );
        }
    }

    #[test]
    fn test_memory_store_is_memory_tool_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("memory")).unwrap();
        let v = PathValidator::new(data.clone());

        // The live incident shape: cleaning memory via file tools.
        for path in [
            "memory/USER.md",
            "memory/memory.md",
            "memory/sessions/abc/notes.md",
        ] {
            let err = v
                .resolve_path(path)
                .expect_err("memory store paths must be denied");
            assert!(
                err.to_string().contains("memory"),
                "denial should point at the memory tool: {err}"
            );
        }

        // Only the exact `memory` directory is reserved.
        assert!(v.resolve_path("memory-notes.md").is_ok());
        assert!(v.resolve_path("memory-backup/x.md").is_ok());
        assert!(v.resolve_path("skills/memory-guide.md").is_ok());
    }

    #[test]
    fn test_memory_guard_blocks_canonical_and_symlink_bypasses() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real_data = dir.path().join("real_data");
        std::fs::create_dir_all(real_data.join("memory")).unwrap();

        #[cfg(unix)]
        {
            // 1. Validator rooted at a symlinked data_dir; attacker supplies
            //    the canonical absolute path to bypass lexical starts_with.
            let linked_data = dir.path().join("linked_data");
            std::os::unix::fs::symlink(&real_data, &linked_data).unwrap();
            let v = PathValidator::new(linked_data.clone());
            let canonical_target = real_data
                .canonicalize()
                .unwrap()
                .join("memory")
                .join("USER.md");
            let err = v
                .resolve_path(canonical_target.to_str().unwrap())
                .expect_err("canonical path into memory/ must be denied");
            assert!(err.to_string().contains("memory"), "got: {err}");

            // 2. Symlink inside data_dir pointing to data_dir/memory.
            let mem_alias = real_data.join("mem_alias");
            std::os::unix::fs::symlink(real_data.join("memory"), &mem_alias).unwrap();
            let v_real = PathValidator::new(real_data.clone());
            let err = v_real
                .resolve_path("mem_alias/new_subdir/KNOWLEDGE.md")
                .expect_err("in-sandbox symlink into memory/ must be denied");
            assert!(err.to_string().contains("memory"), "got: {err}");
        }

        // 3. Guard still applies even when data_dir/memory does not exist yet.
        let fresh_data = dir.path().join("fresh_data");
        std::fs::create_dir_all(&fresh_data).unwrap();
        let v_fresh = PathValidator::new(fresh_data.clone());
        let canon_new_mem = fresh_data
            .canonicalize()
            .unwrap()
            .join("memory")
            .join("USER.md");
        assert!(
            v_fresh
                .resolve_path(canon_new_mem.to_str().unwrap())
                .is_err()
        );
    }

    #[test]
    fn test_find_existing_ancestor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let existing = dir.path().join("a");
        std::fs::create_dir_all(&existing).unwrap();

        let non_existent = existing.join("b").join("c").join("file.txt");
        let ancestor = PathValidator::find_existing_ancestor(&non_existent);
        assert_eq!(ancestor, Some(existing));
    }

    #[test]
    fn test_resolve_read_path_open_host_plus_sensitive_denylist() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path().join("data");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(data.join("memory")).unwrap();
        std::fs::create_dir_all(outside.join(".ssh")).unwrap();
        std::fs::create_dir_all(outside.join(".gnupg")).unwrap();
        std::fs::create_dir_all(outside.join(".aws")).unwrap();
        std::fs::create_dir_all(outside.join(".kube")).unwrap();
        std::fs::create_dir_all(outside.join(".docker")).unwrap();

        let v = PathValidator::new(data.clone());

        // Write sandbox (`resolve_path`) STILL rejects outside paths.
        assert!(
            v.resolve_path(outside.join("nginx.conf").to_str().unwrap())
                .is_err()
        );

        // Open-read (`resolve_read_path`) allows arbitrary benign paths outside `data_dir`.
        assert!(
            v.resolve_read_path(outside.join("nginx.conf").to_str().unwrap())
                .is_ok()
        );
        assert!(v.resolve_read_path("/etc/hosts").is_ok());
        assert!(v.resolve_read_path("relative.txt").is_ok());
        assert!(
            v.resolve_read_path(outside.join(".ssh/id_rsa.pub").to_str().unwrap())
                .is_ok()
        );

        // Traversal and memory store remain denied.
        assert!(v.resolve_read_path("../../etc/hosts").is_err());
        assert!(v.resolve_read_path("memory/USER.md").is_err());

        // Credential, private-key, binary, and system auth paths remain denied.
        for blocked in [
            outside.join(".env").to_str().unwrap().to_string(),
            outside
                .join(".env.production")
                .to_str()
                .unwrap()
                .to_string(),
            outside.join("tls.key").to_str().unwrap().to_string(),
            outside.join("cert.pem").to_str().unwrap().to_string(),
            outside.join("id_rsa").to_str().unwrap().to_string(),
            outside.join("id_ed25519").to_str().unwrap().to_string(),
            outside.join(".ssh/config").to_str().unwrap().to_string(),
            outside
                .join(".gnupg/secring.gpg")
                .to_str()
                .unwrap()
                .to_string(),
            outside
                .join(".aws/credentials")
                .to_str()
                .unwrap()
                .to_string(),
            outside.join(".kube/config").to_str().unwrap().to_string(),
            outside
                .join(".docker/config.json")
                .to_str()
                .unwrap()
                .to_string(),
            outside.join("plugin.so").to_str().unwrap().to_string(),
            outside.join("tool.exe").to_str().unwrap().to_string(),
            data.join("encryption_key").to_str().unwrap().to_string(),
            data.join(".jwt_secret").to_str().unwrap().to_string(),
            "/etc/shadow".to_string(),
            "/etc/shadow-".to_string(),
            "/etc/gshadow-".to_string(),
            "/etc/sudoers".to_string(),
            "/etc/sudoers.d/admin".to_string(),
            "/etc/master.passwd".to_string(),
            "/proc/self/environ".to_string(),
            "/proc/self/task/1234/environ".to_string(),
        ] {
            assert!(
                v.resolve_read_path(&blocked).is_err(),
                "sensitive path must be blocked: {blocked}"
            );
        }

        // Write sandbox also blocks internal NeoMind secret filenames and mixed-case .ENV.
        for write_blocked in ["encryption_key", ".jwt_secret", ".ENV", "sub/.Env.local"] {
            assert!(
                v.resolve_path(write_blocked).is_err(),
                "write to internal secret/env must be blocked: {write_blocked}"
            );
        }

        // Case-insensitive memory guard before data_dir/memory exists on macOS.
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            let fresh = dir.path().join("fresh_case_mem");
            std::fs::create_dir_all(&fresh).unwrap();
            let v_fresh = PathValidator::new(fresh);
            assert!(v_fresh.resolve_path("MEMORY/USER.md").is_err());
            assert!(v_fresh.resolve_read_path("MEMORY/USER.md").is_err());
        }

        // Symlink to a sensitive file must also be blocked via canonical check.
        #[cfg(unix)]
        {
            let secret = outside.join(".env");
            std::fs::write(&secret, "API_KEY=secret\n").unwrap();
            let link = outside.join("innocent_readme.txt");
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            assert!(
                v.resolve_read_path(link.to_str().unwrap()).is_err(),
                "symlink to .env must be blocked"
            );
        }
    }

    #[test]
    fn rejects_cached_handles_on_write_and_expands_data_dir_and_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("Application Support").join("neomind");
        std::fs::create_dir_all(&data).unwrap();
        let v = PathValidator::new(data.clone());

        assert!(v.resolve_path("$cached:obs_shell#1").is_err());
        assert!(v.resolve_path("/cached:obs_shell#1").is_err());

        assert_eq!(
            v.resolve_path("$NEOMIND_DATA_DIR/collect.py").unwrap(),
            data.join("collect.py")
        );
        assert_eq!(
            v.resolve_read_path("${NEOMIND_DATA_DIR}/collect.py")
                .unwrap(),
            data.join("collect.py")
        );
        assert_eq!(v.resolve_read_path("$NEOMIND_DATA_DIR").unwrap(), data);

        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(h) = home {
            // Only outside-sandbox rejection vs home expansion check; `resolve_read_path`
            // accepts `~/...`.
            let read_home = v.resolve_read_path("~/test.txt").unwrap();
            assert_eq!(read_home, h.join("test.txt"));
            // `resolve_path` expands `~` rather than treating it as `<data_dir>/~`.
            let write_res = v.resolve_path("~/outside.txt");
            if !h.starts_with(&data) {
                assert!(write_res.is_err());
            }
        }
    }

    #[test]
    fn write_validator_rejects_image_extensions_with_image_edit_guidance() {
        let v = validator();
        for name in ["crane_detection.jpg", "nested/out.png", "preview.WEBP"] {
            let err = v
                .resolve_path(name)
                .expect_err("file_write must reject image extensions");
            assert!(
                err.to_string().contains("image_edit"),
                "error for {name} must point to image_edit: {err}"
            );
        }
    }

    #[test]
    fn blocks_api_key_host_ssh_keys_and_in_sandbox_secret_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().to_path_buf();
        let v = PathValidator::new(data.clone());

        assert!(
            v.resolve_read_path("/home/u/.config/neomind/api_key")
                .is_err()
        );
        assert!(
            v.resolve_read_path("/Users/u/Library/Application Support/neomind/api_key")
                .is_err()
        );
        assert!(
            v.resolve_read_path("/etc/ssh/ssh_host_ed25519_key")
                .is_err()
        );
        assert!(
            v.resolve_read_path("/etc/ssh/ssh_host_ed25519_key.pub")
                .is_ok()
        );

        // Workspace preview allows existing images while rejecting writes to them.
        assert!(v.resolve_workspace_read_path("preview.png").is_ok());
        assert!(v.resolve_path("preview.png").is_err());

        #[cfg(unix)]
        {
            std::fs::write(data.join(".jwt_secret"), "secret").unwrap();
            let link = data.join("note.txt");
            std::os::unix::fs::symlink(data.join(".jwt_secret"), &link).unwrap();
            assert!(
                v.resolve_path("note.txt").is_err(),
                "in-sandbox symlink to .jwt_secret must be blocked on write/edit"
            );
            assert!(
                v.resolve_workspace_read_path("note.txt").is_err(),
                "in-sandbox symlink to .jwt_secret must be blocked on workspace preview"
            );
        }
    }
}

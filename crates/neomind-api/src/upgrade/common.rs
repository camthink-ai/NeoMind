//! Shared release/semver/download primitives for server self-upgrade.
//!
//! Used by three callers:
//! - the interactive CLI path (`neomind upgrade`) in neomind-cli,
//! - the staged web-triggered path (stage phase, this crate's `service`),
//! - the root apply step (`neomind upgrade --apply-staged` via the systemd
//!   helper unit) in neomind-cli.
//!
//! Pure logic only: no printing, no stdin, no assumption about privileges.

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// GitHub repo that hosts releases (server tarballs + web tarball + OTA manifest).
pub const REPO: &str = "camthink-ai/NeoMind";

/// Hardcoded fallbacks mirroring `scripts/install.sh` (the installer's
/// generated unit is the real source of truth; these are the same defaults).
pub const DEFAULT_INSTALL_DIR: &str = "/usr/local/bin";
pub const DEFAULT_WEB_DIR: &str = "/var/www/neomind";

/// Download size cap for release tarballs (server bundle + web bundle).
/// The server tarball is ~100-200 MB; 2 GB leaves generous headroom for
/// bundles that grow (e.g. bundled models).
pub const MAX_RELEASE_DOWNLOAD_SIZE: u64 = 2 * 1024 * 1024 * 1024;

/// Maximum cumulative uncompressed bytes allowed when extracting a release tarball.
pub const MAX_TAR_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;

/// Maximum number of entries allowed inside a release tarball.
pub const MAX_TAR_ENTRIES: usize = 10_000;

/// Maximum size for a release `checksums.txt` file (1 MiB).
const MAX_CHECKSUMS_SIZE: usize = 1024 * 1024;

/// Name of the systemd helper units that run the privileged apply step.
/// The `.service` does the work as root; the `.path` watches for the trigger
/// file (written by this process) and starts the service — no sudo/polkit,
/// which matters because the API's own unit sets `NoNewPrivileges=true`
/// (sudo from inside it can never gain root).
pub const APPLY_UNIT_NAME: &str = "neomind-upgrade-apply.service";
pub const APPLY_PATH_UNIT_NAME: &str = "neomind-upgrade-apply.path";

/// Trigger file (inside the staging root) whose creation activates
/// [`APPLY_PATH_UNIT_NAME`]. Removed by the apply step first thing so the
/// path unit re-arms for the next upgrade.
pub const APPLY_TRIGGER_FILE: &str = "apply.trigger";

/// Staging manifest written by the stage phase, read by `--apply-staged`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct StagingManifest {
    /// Target version (no leading `v`).
    pub version: String,
    /// Host arch the tarball was downloaded for ("amd64" | "arm64").
    pub arch: String,
    /// Epoch millis when staging completed.
    pub staged_at: i64,
    /// Relative path (within the staging dir) of the extracted `neomind` binary.
    pub server_binary: String,
    /// Relative path of the downloaded server tarball (within the staging dir),
    /// used by the privileged apply step to verify release SHA-256 and re-extract
    /// into a root-owned directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_tarball: Option<String>,
    /// Relative path of the extracted `neomind-extension-runner`, if present.
    pub extension_runner: Option<String>,
    /// Relative path of the web tarball, if one was staged.
    pub web_tarball: Option<String>,
    /// PID of the running server (standalone non-systemd mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_pid: Option<u32>,
    /// CLI arguments (excluding argv[0]) to respawn the server (standalone mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_args: Option<Vec<String>>,
    /// Working directory of the running server (standalone mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_cwd: Option<String>,
    /// Install directory of the running server (standalone mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_dir: Option<String>,
    /// Web directory served by the running server (standalone mode only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_dir: Option<String>,
}

// ---------------------------------------------------------------------------
// Version parsing / validation / comparison
// ---------------------------------------------------------------------------

/// Strictly validate an upgrade version string and return the canonical version
/// without a leading `'v'`.
///
/// Rules:
/// - Strips at most one leading `'v'`.
/// - Must match `^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$`.
/// - Maximum length 64 characters.
/// - Rejects `/`, `\`, `..`, `?`, `#`, `%`, `\0`, whitespace, and empty strings.
pub fn validate_semver_version(raw: &str) -> std::result::Result<String, String> {
    if raw.is_empty() {
        return Err("version must not be empty".to_string());
    }
    if raw.len() > 64 {
        return Err("version exceeds maximum length of 64 characters".to_string());
    }
    if raw.contains("..")
        || raw
            .chars()
            .any(|c| matches!(c, '/' | '\\' | '?' | '#' | '%' | '\0') || c.is_whitespace())
    {
        return Err(format!("invalid characters in version: {raw:?}"));
    }

    let stripped = raw.strip_prefix('v').unwrap_or(raw);
    if stripped.is_empty() {
        return Err("version must not be empty".to_string());
    }

    let (core, prerelease) = match stripped.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (stripped, None),
    };

    let mut parts = core.split('.');
    let major = parts.next();
    let minor = parts.next();
    let patch = parts.next();
    if parts.next().is_some() {
        return Err(format!("invalid semver version: {raw:?}"));
    }
    let is_digits = |part: Option<&str>| -> bool {
        matches!(part, Some(s) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    };
    if !is_digits(major) || !is_digits(minor) || !is_digits(patch) {
        return Err(format!("invalid semver version: {raw:?}"));
    }

    if let Some(pre) = prerelease {
        if pre.is_empty()
            || pre.starts_with('.')
            || pre.ends_with('.')
            || !pre
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(format!("invalid semver prerelease: {raw:?}"));
        }
    }

    Ok(stripped.to_string())
}

/// Validate a single filename component (no directory separators, no `.` / `..`,
/// no NUL bytes, not empty, not absolute).
pub fn validate_single_filename(name: &str) -> Result<&str> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(anyhow!("invalid staged filename: {name:?}"));
    }
    let p = Path::new(name);
    if p.is_absolute() {
        return Err(anyhow!("staged filename must be relative: {name:?}"));
    }
    let mut comps = p.components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(name),
        _ => Err(anyhow!(
            "staged filename must be a single component: {name:?}"
        )),
    }
}

/// Resolve a staged file inside `staging`, rejecting invalid filenames,
/// symlinks, non-regular files, and any canonical path escaping `staging`.
pub fn resolve_staged_file(staging: &Path, name: &str) -> Result<PathBuf> {
    validate_single_filename(name)?;
    let canonical_staging = staging
        .canonicalize()
        .with_context(|| format!("cannot canonicalize staging dir {}", staging.display()))?;
    let candidate = canonical_staging.join(name);
    let meta = std::fs::symlink_metadata(&candidate)
        .with_context(|| format!("staged file missing: {}", candidate.display()))?;
    if !meta.file_type().is_file() {
        return Err(anyhow!(
            "staged file {} is not a regular file (symlinks and directories are forbidden)",
            candidate.display()
        ));
    }
    let canonical_candidate = candidate
        .canonicalize()
        .with_context(|| format!("cannot canonicalize staged file {}", candidate.display()))?;
    if !canonical_candidate.starts_with(&canonical_staging)
        || canonical_candidate.parent() != Some(canonical_staging.as_path())
    {
        return Err(anyhow!(
            "staged file {} escapes staging directory {}",
            canonical_candidate.display(),
            canonical_staging.display()
        ));
    }
    Ok(canonical_candidate)
}

/// Whether the operator explicitly opted into skipping checksum verification
/// via `NEOMIND_ALLOW_UNVERIFIED_UPGRADE=1`.
pub fn allow_unverified_upgrade() -> bool {
    std::env::var("NEOMIND_ALLOW_UNVERIFIED_UPGRADE")
        .map(|v| v == "1")
        .unwrap_or(false)
}

/// RAII temporary directory with `0700` permissions on Unix.
pub struct UpgradeTempDir(tempfile::TempDir);

impl UpgradeTempDir {
    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

/// Create a private (`0700`) temporary directory for upgrade extraction/staging.
pub fn create_upgrade_tempdir() -> Result<UpgradeTempDir> {
    let dir = tempfile::Builder::new()
        .prefix("neomind-upgrade-")
        .tempdir()
        .context("failed to create upgrade temporary directory")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(UpgradeTempDir(dir))
}

/// Parse the leading `major.minor.patch` ints out of a (possibly dirty)
/// version string. Non-digit chars act as separators; missing parts are 0.
pub fn semver(v: &str) -> [u64; 3] {
    let v = v.trim_start_matches('v');
    let mut parts = v.split(|c: char| !c.is_ascii_digit());
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    [major, minor, patch]
}

/// True when `target` is strictly newer than `current` (pre-release suffixes
/// are ignored, same as the CLI path always did).
pub fn is_newer(target: &str, current: &str) -> bool {
    let t = semver(target);
    let c = semver(current);
    t[0] > c[0] || (t[0] == c[0] && t[1] > c[1]) || (t[0] == c[0] && t[1] == c[1] && t[2] > c[2])
}

// ---------------------------------------------------------------------------
// Release metadata + URLs + checksums
// ---------------------------------------------------------------------------

/// Release asset arch component for the current host.
pub fn host_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "amd64"
    }
}

/// Validate a release arch token (`"amd64"` or `"arm64"`).
pub fn validate_arch(arch: &str) -> Result<&str> {
    match arch {
        "amd64" | "arm64" => Ok(arch),
        _ => Err(anyhow!("unsupported release arch: {arch:?}")),
    }
}

/// Release asset filename for the Linux server tarball.
pub fn server_tarball_filename(arch: &str) -> Result<String> {
    let arch = validate_arch(arch)?;
    Ok(format!("neomind-server-linux-{arch}.tar.gz"))
}

/// `releases/download` URL for the host-arch Linux server tarball.
pub fn server_tarball_url(version: &str, arch: &str) -> Result<String> {
    let clean = validate_semver_version(version).map_err(|e| anyhow!(e))?;
    let asset = server_tarball_filename(arch)?;
    Ok(format!(
        "https://github.com/{REPO}/releases/download/v{clean}/{asset}"
    ))
}

/// `releases/download` URL for the unversioned web-frontend tarball
/// (unversioned on purpose so `releases/latest/download/...` always works).
pub fn web_tarball_url(version: &str) -> Result<String> {
    let clean = validate_semver_version(version).map_err(|e| anyhow!(e))?;
    Ok(format!(
        "https://github.com/{REPO}/releases/download/v{clean}/neomind-web.tar.gz"
    ))
}

/// `releases/download` URL for the release `checksums.txt`.
pub fn checksums_url(version: &str) -> Result<String> {
    let clean = validate_semver_version(version).map_err(|e| anyhow!(e))?;
    Ok(format!(
        "https://github.com/{REPO}/releases/download/v{clean}/checksums.txt"
    ))
}

/// Parse standard `sha256sum` output (`<64-hex>  <filename>` or `<64-hex> *<filename>`).
pub fn parse_checksums_txt(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(hash_raw) = parts.next() else {
            continue;
        };
        let Some(file_raw) = parts.next() else {
            continue;
        };
        let hash = hash_raw.trim().to_ascii_lowercase();
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let file = file_raw
            .trim()
            .trim_start_matches('*')
            .trim_start_matches("./");
        if !file.is_empty() {
            map.insert(file.to_string(), hash);
        }
    }
    map
}

/// Fetch and parse `https://github.com/camthink-ai/NeoMind/releases/download/v{version}/checksums.txt`.
/// Fails if `checksums.txt` is missing (404) or unreachable.
pub async fn fetch_release_checksums(
    client: &reqwest::Client,
    version: &str,
) -> Result<HashMap<String, String>> {
    let url = checksums_url(version)?;
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to fetch release checksums: {url}"))?
        .error_for_status()
        .with_context(|| format!("release checksums unavailable: {url}"))?;
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_CHECKSUMS_SIZE {
            return Err(anyhow!("checksums.txt exceeds size limit ({len} bytes)"));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .context("failed to read release checksums body")?;
    if bytes.len() > MAX_CHECKSUMS_SIZE {
        return Err(anyhow!("checksums.txt exceeds size limit"));
    }
    let body = String::from_utf8(bytes.to_vec()).context("checksums.txt is not valid UTF-8")?;
    let map = parse_checksums_txt(&body);
    if map.is_empty() {
        return Err(anyhow!("checksums.txt contained no valid SHA-256 entries"));
    }
    Ok(map)
}

/// Fetch release `checksums.txt`, returning `Ok(None)` when the release does not
/// publish one (HTTP 404). Any other error (network, 5xx, malformed body) is
/// returned as `Err`.
pub async fn fetch_release_checksums_optional(
    client: &reqwest::Client,
    version: &str,
) -> Result<Option<HashMap<String, String>>> {
    let url = checksums_url(version)?;
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to fetch release checksums: {url}"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let resp = resp
        .error_for_status()
        .with_context(|| format!("release checksums request failed: {url}"))?;
    if let Some(len) = resp.content_length() {
        if len as usize > MAX_CHECKSUMS_SIZE {
            return Err(anyhow!("checksums.txt exceeds size limit ({len} bytes)"));
        }
    }
    let bytes = resp
        .bytes()
        .await
        .context("failed to read release checksums body")?;
    if bytes.len() > MAX_CHECKSUMS_SIZE {
        return Err(anyhow!("checksums.txt exceeds size limit"));
    }
    let body = String::from_utf8(bytes.to_vec()).context("checksums.txt is not valid UTF-8")?;
    let map = parse_checksums_txt(&body);
    if map.is_empty() {
        return Err(anyhow!("checksums.txt contained no valid SHA-256 entries"));
    }
    Ok(Some(map))
}

/// Compute the SHA-256 digest of `path` and verify it matches `expected_hex`.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(anyhow!(
            "invalid expected SHA-256 hex digest: {expected_hex:?}"
        ));
    }
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("cannot open {} for SHA-256 verification", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if actual != expected {
        return Err(anyhow!(
            "SHA-256 mismatch for {}: expected {}, got {}",
            path.display(),
            expected,
            actual
        ));
    }
    Ok(())
}

/// Resolve the latest release tag + release-notes body from the GitHub API
/// (tag has no leading `v`; body is markdown, may be absent).
pub async fn github_latest_release(client: &reqwest::Client) -> Result<(String, Option<String>)> {
    let resp: serde_json::Value = client
        .get(format!(
            "https://api.github.com/repos/{}/releases/latest",
            REPO
        ))
        .send()
        .await?
        .error_for_status()
        .context("GitHub latest-release lookup failed")?
        .json()
        .await?;
    let tag = resp["tag_name"]
        .as_str()
        .ok_or_else(|| anyhow!("release has no tag_name"))?;
    let clean = validate_semver_version(tag)
        .map_err(|e| anyhow!("GitHub release tag_name is not valid semver: {e}"))?;
    let body = resp["body"].as_str().map(str::to_string);
    Ok((clean, body))
}

/// Resolve the latest release tag from the GitHub API (no leading `v`).
pub async fn github_latest_version(client: &reqwest::Client) -> Result<String> {
    Ok(github_latest_release(client).await?.0)
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Web-frontend dir the server serves static files from: `NEOMIND_WEB_DIR`
/// when set (the installer unit exports it), else `/var/www/neomind` if it
/// exists, else `<exe_dir>/../web` or `<exe_dir>/web` (e.g. `/opt/neomind/web`
/// on standalone/Buildroot installs), falling back to `/var/www/neomind`.
pub fn web_dir() -> PathBuf {
    let env_val = std::env::var_os("NEOMIND_WEB_DIR");
    let exe_path = std::env::current_exe().ok();
    web_dir_with(env_val, exe_path.as_deref(), Path::new(DEFAULT_WEB_DIR))
}

fn web_dir_with(
    env_val: Option<std::ffi::OsString>,
    exe_path: Option<&Path>,
    default_dir: &Path,
) -> PathBuf {
    if let Some(v) = env_val {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    if default_dir.is_dir() {
        return default_dir.to_path_buf();
    }
    if let Some(exe_dir) = exe_path.and_then(|p| p.parent()) {
        for rel in ["../web", "web"] {
            let candidate = exe_dir.join(rel);
            if candidate.join("index.html").is_file() {
                return candidate.canonicalize().unwrap_or(candidate);
            }
        }
    }
    default_dir.to_path_buf()
}

/// Root of the writable staging area (inside the data dir the API can write).
pub fn staging_root(data_dir: &Path) -> PathBuf {
    data_dir.join("upgrade")
}

/// Staging dir for one specific target version (validated semver).
pub fn staging_dir(data_dir: &Path, version: &str) -> Result<PathBuf> {
    let clean = validate_semver_version(version).map_err(|e| anyhow!(e))?;
    Ok(staging_root(data_dir).join(format!("v{clean}")))
}

/// Remove stale `upgrade/v*` staging directories other than `keep_version`,
/// reclaiming space on small embedded partitions before downloading a new release.
pub fn cleanup_stale_staging_dirs(data_dir: &Path, keep_version: &str) {
    let root = staging_root(data_dir);
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let keep_name = format!("v{keep_version}");
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('v') && name_str != keep_name {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

// ---------------------------------------------------------------------------
// Download + extract + verify
// ---------------------------------------------------------------------------

/// Stream `url` to `dest` (a file path), enforcing
/// [`MAX_RELEASE_DOWNLOAD_SIZE`] via Content-Length and a running counter.
///
/// `on_progress` fires per chunk with `(downloaded, total)`; callers throttle
/// event publishing themselves (the builtin-LLM downloader pattern).
pub async fn download_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    mut on_progress: Option<&mut (dyn FnMut(u64, Option<u64>) + Send)>,
) -> Result<u64> {
    use futures::StreamExt;
    use tokio::io::AsyncWriteExt;

    let resp = client
        .get(url)
        .send()
        .await?
        .error_for_status()
        .with_context(|| format!("download failed: {url}"))?;

    let declared_total = resp.content_length();
    if let Some(len) = declared_total {
        if len > MAX_RELEASE_DOWNLOAD_SIZE {
            return Err(anyhow!(
                "release asset too large ({len} bytes > {} cap)",
                MAX_RELEASE_DOWNLOAD_SIZE
            ));
        }
    }

    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }

    let mut file = tokio::fs::File::create(dest)
        .await
        .with_context(|| format!("cannot create {}", dest.display()))?;
    let mut downloaded: u64 = 0;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.context("download stream error")?;
        downloaded += chunk.len() as u64;
        if downloaded > MAX_RELEASE_DOWNLOAD_SIZE {
            let _ = tokio::fs::remove_file(dest).await;
            return Err(anyhow!(
                "release asset exceeded {} cap while streaming",
                MAX_RELEASE_DOWNLOAD_SIZE
            ));
        }
        file.write_all(&chunk).await?;
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(downloaded, declared_total);
        }
    }
    file.flush().await?;
    Ok(downloaded)
}

/// Extract a `.tar.gz` safely into `dest_dir` (created if missing).
///
/// Hardening:
/// - Iterates entries explicitly instead of calling `Archive::unpack`.
/// - Rejects symlinks, hardlinks, character/block devices, FIFOs, and any
///   entry type other than regular files and directories.
/// - Rejects absolute paths and `..` traversal components.
/// - Verifies canonical parent directory containment inside `dest_dir`.
/// - Enforces cumulative extracted byte cap ([`MAX_TAR_EXTRACTED_BYTES`]) and
///   maximum entry count ([`MAX_TAR_ENTRIES`]).
pub fn extract_tar_gz(tarball: &Path, dest_dir: &Path) -> Result<()> {
    use std::io::Write;
    use tar::EntryType;

    std::fs::create_dir_all(dest_dir)?;
    let canonical_dest = dest_dir
        .canonicalize()
        .with_context(|| format!("cannot canonicalize dest dir {}", dest_dir.display()))?;

    let file = std::fs::File::open(tarball)
        .with_context(|| format!("cannot open {}", tarball.display()))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let mut entry_count: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut buf = [0u8; 64 * 1024];

    for entry_res in archive
        .entries()
        .with_context(|| format!("cannot read tar entries from {}", tarball.display()))?
    {
        entry_count += 1;
        if entry_count > MAX_TAR_ENTRIES {
            return Err(anyhow!(
                "tar archive {} exceeds maximum entry count ({})",
                tarball.display(),
                MAX_TAR_ENTRIES
            ));
        }

        let mut entry =
            entry_res.with_context(|| format!("corrupt tar entry in {}", tarball.display()))?;
        let entry_type = entry.header().entry_type();

        match entry_type {
            EntryType::Regular | EntryType::Directory => {}
            EntryType::Symlink | EntryType::Link => {
                return Err(anyhow!(
                    "tar archive {} contains forbidden link entry ({:?})",
                    tarball.display(),
                    entry_type
                ));
            }
            EntryType::Char | EntryType::Block | EntryType::Fifo => {
                return Err(anyhow!(
                    "tar archive {} contains forbidden special device/FIFO entry ({:?})",
                    tarball.display(),
                    entry_type
                ));
            }
            other => {
                return Err(anyhow!(
                    "tar archive {} contains unsupported entry type ({:?})",
                    tarball.display(),
                    other
                ));
            }
        }

        let rel_path = entry
            .path()
            .with_context(|| format!("invalid path in tar archive {}", tarball.display()))?
            .into_owned();
        if rel_path.is_absolute() {
            return Err(anyhow!(
                "tar archive {} contains absolute path: {}",
                tarball.display(),
                rel_path.display()
            ));
        }

        let mut clean_rel = PathBuf::new();
        for comp in rel_path.components() {
            match comp {
                Component::Normal(part) => clean_rel.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(anyhow!(
                        "tar archive {} contains disallowed path traversal: {}",
                        tarball.display(),
                        rel_path.display()
                    ));
                }
            }
        }

        if clean_rel.as_os_str().is_empty() {
            if entry_type == EntryType::Directory {
                continue;
            }
            return Err(anyhow!(
                "tar archive {} contains file with empty relative path",
                tarball.display()
            ));
        }

        let out_path = canonical_dest.join(&clean_rel);

        if entry_type == EntryType::Directory {
            std::fs::create_dir_all(&out_path)?;
            let canonical_out = out_path.canonicalize()?;
            if !canonical_out.starts_with(&canonical_dest) {
                return Err(anyhow!(
                    "tar directory {} escapes destination {}",
                    out_path.display(),
                    canonical_dest.display()
                ));
            }
            continue;
        }

        // Regular file
        let declared_size = entry.header().size().unwrap_or(0);
        if total_bytes.saturating_add(declared_size) > MAX_TAR_EXTRACTED_BYTES {
            return Err(anyhow!(
                "tar archive {} exceeds maximum extracted size ({} bytes)",
                tarball.display(),
                MAX_TAR_EXTRACTED_BYTES
            ));
        }

        let parent = out_path
            .parent()
            .ok_or_else(|| anyhow!("tar entry has no parent dir: {}", out_path.display()))?;
        std::fs::create_dir_all(parent)?;
        let canonical_parent = parent.canonicalize()?;
        if !canonical_parent.starts_with(&canonical_dest) {
            return Err(anyhow!(
                "tar entry {} escapes destination {}",
                out_path.display(),
                canonical_dest.display()
            ));
        }

        if let Ok(meta) = std::fs::symlink_metadata(&out_path) {
            if meta.file_type().is_symlink() {
                return Err(anyhow!(
                    "refusing to overwrite symlink during tar extraction: {}",
                    out_path.display()
                ));
            }
        }

        let mode = entry.header().mode().unwrap_or(0o644);
        let mut out_file = std::fs::File::create(&out_path)
            .with_context(|| format!("cannot create extracted file {}", out_path.display()))?;

        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > MAX_TAR_EXTRACTED_BYTES {
                drop(out_file);
                let _ = std::fs::remove_file(&out_path);
                return Err(anyhow!(
                    "tar archive {} exceeded maximum extracted size ({} bytes) while reading",
                    tarball.display(),
                    MAX_TAR_EXTRACTED_BYTES
                ));
            }
            out_file.write_all(&buf[..n])?;
        }
        out_file.flush()?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Strip setuid/setgid/sticky bits; keep only standard 0755 or 0644.
            let safe_mode = if (mode & 0o111) != 0 { 0o755 } else { 0o644 };
            std::fs::set_permissions(&out_path, std::fs::Permissions::from_mode(safe_mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
    }

    Ok(())
}

/// Run `bin --version` and require the output to reference `expected`.
///
/// This is the only content check before swapping binaries in (same policy
/// as the CLI path): it catches wrong-arch, truncated, and foreign binaries.
pub fn verify_binary_version(bin: &Path, expected: &str) -> Result<String> {
    let out = std::process::Command::new(bin)
        .arg("--version")
        .output()
        .with_context(|| format!("could not run the downloaded binary {}", bin.display()))?;
    let vstr = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !vstr.ends_with(expected) && !vstr.contains(&format!(" {expected}")) {
        return Err(anyhow!(
            "downloaded binary version mismatch: got {:?}, expected v{expected} — aborting",
            vstr
        ));
    }
    Ok(vstr)
}

// ---------------------------------------------------------------------------
// Apply-phase helpers (run as root via the systemd helper unit)
// ---------------------------------------------------------------------------

/// Run a command, optionally prefixing with sudo; error on non-zero exit.
/// Sync on purpose: only called from the CLI (interactive or root apply),
/// never from async API handlers.
pub fn run_shell(sudo: Option<&str>, args: &[&str]) -> Result<()> {
    let mut cmd = match sudo {
        Some(s) => {
            let mut c = std::process::Command::new(s);
            c.args(args);
            c
        }
        None => {
            let (first, rest) = args.split_first().ok_or_else(|| anyhow!("empty command"))?;
            let mut c = std::process::Command::new(first);
            c.args(rest);
            c
        }
    };
    let status = cmd
        .status()
        .with_context(|| format!("failed to run: {args:?}"))?;
    if !status.success() {
        return Err(anyhow!("command failed ({args:?}): {status}"));
    }
    Ok(())
}

/// Return `true` when the current process runs with UID 0.
pub fn is_current_uid_zero() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
        .map(|u| u == 0)
        .unwrap_or(false)
}

/// `None` when already root, else `Some("sudo")` when sudo exists.
pub fn sudo_prefix() -> Option<String> {
    if is_current_uid_zero() {
        None
    } else if std::process::Command::new("which")
        .arg("sudo")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        Some("sudo".to_string())
    } else {
        eprintln!(
            "⚠️ this operation needs root (run as root or with sudo); continuing best-effort"
        );
        None
    }
}

/// Result of a successful apply: where the rollback backups landed.
pub struct ApplyOutcome {
    pub backup_binary: PathBuf,
    pub backup_runner: Option<PathBuf>,
}

/// Best-effort cleanup of older `neomind.*.bak` and `neomind-extension-runner.*.bak`
/// files before creating the current version's backup, preventing eMMC exhaustion
/// on embedded devices across multiple upgrades.
fn prune_old_backups(
    sudo: Option<&str>,
    install_dir: &Path,
    keep_bin_bak: &Path,
    keep_runner_bak: &Path,
) {
    let Ok(entries) = std::fs::read_dir(install_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let path = entry.path();
        if path == keep_bin_bak || path == keep_runner_bak {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let is_old_backup = (name_str.starts_with("neomind.")
            || name_str.starts_with("neomind-extension-runner."))
            && name_str.ends_with(".bak");
        if !is_old_backup {
            continue;
        }
        if sudo.is_some() {
            let _ = run_shell(sudo, &["rm", "-f", "--", &path.to_string_lossy()]);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Pure-Rust atomic file install (`temp sibling` -> `chmod 0755` -> `fsync`
/// -> `rename` -> `fsync(parent)`), avoiding external GNU `install`/`cp` flags
/// on minimal BusyBox rootfs. The fsyncs make the swap durable before the old
/// server is signalled, so a power cut on eMMC/flash devices cannot leave an
/// empty binary (and an empty backup) behind.
pub fn copy_file_atomic(src: &Path, dst: &Path, mode: u32) -> Result<()> {
    let parent = dst
        .parent()
        .ok_or_else(|| anyhow!("destination {} has no parent directory", dst.display()))?;
    let file_name = dst
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| anyhow!("destination {} has invalid file name", dst.display()))?;
    let tmp = parent.join(format!(".{file_name}.new.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::fs::copy(src, &tmp).with_context(|| {
        format!(
            "failed to copy {} to temporary file {}",
            src.display(),
            tmp.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e).with_context(|| format!("failed to chmod {}", tmp.display()));
        }
    }
    #[cfg(not(unix))]
    let _ = mode;
    if let Err(e) = std::fs::File::open(&tmp).and_then(|f| f.sync_all()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("failed to fsync {}", tmp.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, dst) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e)
            .with_context(|| format!("failed to rename {} -> {}", tmp.display(), dst.display()));
    }
    // Persist the directory entry for the rename. Best-effort: some
    // filesystems reject fsync on directories, and the data is already synced.
    #[cfg(unix)]
    if let Ok(dir) = std::fs::File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Back up + atomically install the staged binaries (step shared by the CLI
/// interactive path and `--apply-staged`). `sudo` may be `None` when root or
/// running in standalone mode with direct write permissions.
///
/// Safety: `install -m 755` (or pure-Rust temp+rename when `sudo.is_none()`)
/// replaces atomically; the running process keeps executing the old inode until
/// restarted.
pub fn apply_binaries(
    sudo: Option<&str>,
    install_dir: &Path,
    new_bin: &Path,
    new_runner: Option<&Path>,
    current_version: &str,
) -> Result<ApplyOutcome> {
    let cur_bin = install_dir.join("neomind");
    let cur_runner = install_dir.join("neomind-extension-runner");
    let bak_bin = install_dir.join(format!("neomind.{current_version}.bak"));
    let bak_runner = install_dir.join(format!("neomind-extension-runner.{current_version}.bak"));

    prune_old_backups(sudo, install_dir, &bak_bin, &bak_runner);

    let had_cur_bin = cur_bin.exists();
    if had_cur_bin {
        if sudo.is_some() {
            run_shell(
                sudo,
                &[
                    "cp",
                    "-a",
                    &cur_bin.to_string_lossy(),
                    &bak_bin.to_string_lossy(),
                ],
            )?;
        } else {
            copy_file_atomic(&cur_bin, &bak_bin, 0o755)?;
        }
    }
    if new_runner.is_some() && cur_runner.exists() {
        if sudo.is_some() {
            run_shell(
                sudo,
                &[
                    "cp",
                    "-a",
                    &cur_runner.to_string_lossy(),
                    &bak_runner.to_string_lossy(),
                ],
            )?;
        } else {
            copy_file_atomic(&cur_runner, &bak_runner, 0o755)?;
        }
    }

    if sudo.is_some() {
        run_shell(
            sudo,
            &[
                "install",
                "-m",
                "755",
                &new_bin.to_string_lossy(),
                &cur_bin.to_string_lossy(),
            ],
        )?;
    } else {
        copy_file_atomic(new_bin, &cur_bin, 0o755)?;
    }
    if let Some(runner) = new_runner {
        // Only swap the runner when one is already installed — a standalone
        // binary-only install shouldn't grow a runner it never had.
        if cur_runner.exists() {
            let runner_res = if sudo.is_some() {
                run_shell(
                    sudo,
                    &[
                        "install",
                        "-m",
                        "755",
                        &runner.to_string_lossy(),
                        &cur_runner.to_string_lossy(),
                    ],
                )
            } else {
                copy_file_atomic(runner, &cur_runner, 0o755)
            };
            if let Err(err) = runner_res {
                // Roll back the already-swapped main binary so main & runner stay in sync.
                if had_cur_bin && bak_bin.exists() {
                    if sudo.is_some() {
                        let _ = run_shell(
                            sudo,
                            &[
                                "cp",
                                "-a",
                                &bak_bin.to_string_lossy(),
                                &cur_bin.to_string_lossy(),
                            ],
                        );
                    } else {
                        let _ = copy_file_atomic(&bak_bin, &cur_bin, 0o755);
                    }
                }
                return Err(err).context(
                    "failed to install neomind-extension-runner (rolled back neomind binary)",
                );
            }
        }
    }

    Ok(ApplyOutcome {
        backup_binary: bak_bin,
        backup_runner: if bak_runner.exists() {
            Some(bak_runner)
        } else {
            None
        },
    })
}

fn detect_web_dir_owner() -> Option<&'static str> {
    let has_user = |user: &str| -> bool {
        std::process::Command::new("id")
            .arg(user)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    };
    if has_user("www-data") {
        Some("www-data:www-data")
    } else if has_user("neomind") {
        Some("neomind:neomind")
    } else {
        None
    }
}

/// Stage-swap `web_tarball` into the live web dir (best-effort, atomic-ish).
pub fn apply_web_dir(sudo: Option<&str>, web_tarball: &Path) -> Result<bool> {
    apply_web_dir_at(sudo, web_tarball, &web_dir())
}

/// Stage-swap `web_tarball` into the specified `web` directory.
///
/// Ownership follows `install.sh` (`www-data` preferred, `neomind` fallback),
/// and is skipped when neither user exists (e.g. Buildroot/standalone root)
/// or when running unprivileged without `sudo`.
pub fn apply_web_dir_at(sudo: Option<&str>, web_tarball: &Path, web: &Path) -> Result<bool> {
    let web_str_raw = web.to_string_lossy();
    let trimmed = web_str_raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(anyhow!("refusing to replace root directory '/' as web dir"));
    }
    let web_str = trimmed.to_string();
    let web_norm = Path::new(&web_str);
    let stage = format!("{}.new.{}", web_str, std::process::id());
    let old = format!("{}.old.{}", web_str, std::process::id());

    // Extract into a fresh private 0700 tempdir (never inside the untrusted staging dir
    // with a predictable PID name) before moving into place.
    let extract_tmp = create_upgrade_tempdir()?;
    let extract_dir = extract_tmp.path().join("web");
    std::fs::create_dir_all(&extract_dir)?;
    extract_tar_gz(web_tarball, &extract_dir)?;

    run_shell(sudo, &["rm", "-rf", &stage])?;
    // `mv` falls back to copy across filesystems (e.g. /tmp → /var/www).
    let into_stage = run_shell(sudo, &["mv", &extract_dir.to_string_lossy(), &stage]);
    // No-op after a successful mv; cleans up when it failed.
    let _ = std::fs::remove_dir_all(&extract_dir);
    into_stage?;
    if sudo.is_some() || is_current_uid_zero() {
        if let Some(owner) = detect_web_dir_owner() {
            run_shell(sudo, &["chown", "-R", owner, &stage])?;
        }
    }
    run_shell(sudo, &["rm", "-rf", &old])?;
    let had_existing = web_norm.exists();
    if had_existing {
        run_shell(sudo, &["mv", &web_str, &old])?;
    }
    match run_shell(sudo, &["mv", &stage, &web_str]) {
        Ok(()) => {
            if had_existing {
                let _ = run_shell(sudo, &["rm", "-rf", &old]);
            }
            Ok(true)
        }
        Err(err) => {
            if had_existing {
                let _ = run_shell(sudo, &["mv", &old, &web_str]);
            }
            let _ = run_shell(sudo, &["rm", "-rf", &stage]);
            Err(err).context("failed to move staged web directory into place (restored previous)")
        }
    }
}

/// Locate the install dir from the running binary (canonicalized), with the
/// hardcoded default as fallback for exotic launch paths.
pub fn install_dir_from_exe() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.canonicalize().ok())
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| PathBuf::from(DEFAULT_INSTALL_DIR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_parses_dirty_versions() {
        assert_eq!(semver("0.9.21"), [0, 9, 21]);
        assert_eq!(semver("v1.2.3"), [1, 2, 3]);
        assert_eq!(semver("1.2.3-rc.1"), [1, 2, 3]);
        assert_eq!(semver("2"), [2, 0, 0]);
    }

    #[test]
    fn is_newer_compares_componentwise() {
        assert!(is_newer("0.9.22", "0.9.21"));
        assert!(is_newer("1.0.0", "0.9.99"));
        assert!(!is_newer("0.9.21", "0.9.21"));
        assert!(!is_newer("0.9.20", "0.9.21"));
        assert!(!is_newer("0.10.0-rc1", "0.10.0")); // pre-release NOT newer
    }

    #[test]
    fn urls_have_expected_shape() {
        assert_eq!(
            server_tarball_url("0.9.22", "arm64").unwrap(),
            "https://github.com/camthink-ai/NeoMind/releases/download/v0.9.22/neomind-server-linux-arm64.tar.gz"
        );
        assert_eq!(
            web_tarball_url("0.9.22").unwrap(),
            "https://github.com/camthink-ai/NeoMind/releases/download/v0.9.22/neomind-web.tar.gz"
        );
        assert_eq!(
            checksums_url("v1.4.0").unwrap(),
            "https://github.com/camthink-ai/NeoMind/releases/download/v1.4.0/checksums.txt"
        );
        assert!(server_tarball_url("../1.0.0", "arm64").is_err());
        assert!(server_tarball_url("1.0.0", "../evil").is_err());
        assert!(web_tarball_url("1.0.0?foo=bar").is_err());
    }

    #[test]
    fn staging_paths_nest_under_data_dir() {
        let root = staging_root(Path::new("/var/lib/neomind"));
        assert_eq!(root, Path::new("/var/lib/neomind/upgrade"));
        assert_eq!(
            staging_dir(Path::new("/var/lib/neomind"), "0.9.22").unwrap(),
            Path::new("/var/lib/neomind/upgrade/v0.9.22")
        );
        assert!(staging_dir(Path::new("/var/lib/neomind"), "../../etc").is_err());
    }

    #[test]
    fn validate_semver_accepts_valid_and_rejects_malicious() {
        assert_eq!(validate_semver_version("1.4.0").unwrap(), "1.4.0");
        assert_eq!(validate_semver_version("v1.4.0").unwrap(), "1.4.0");
        assert_eq!(
            validate_semver_version("v1.4.0-rc.1").unwrap(),
            "1.4.0-rc.1"
        );
        assert_eq!(
            validate_semver_version("0.10.2-beta-2.1").unwrap(),
            "0.10.2-beta-2.1"
        );

        let invalid = [
            "",
            "v",
            "vv1.4.0",
            "1.4",
            "1.4.0.1",
            "1.4.0-",
            "1.4.0-.rc",
            "1.4.0-rc.",
            "1.4.0-rc..1",
            "../1.4.0",
            "1.4.0/../../etc",
            "1.4.0\\evil",
            "1.4.0?token=1",
            "1.4.0#frag",
            "1.4.0%2f",
            "1.4.0 ",
            " 1.4.0",
            "1.4.0\n",
            "1.4.0+build",
            "1.4.0-rc_1",
        ];
        for bad in invalid {
            assert!(
                validate_semver_version(bad).is_err(),
                "expected invalid version to be rejected: {bad:?}"
            );
        }

        let too_long = format!("1.4.0-{}", "a".repeat(60));
        assert!(too_long.len() > 64);
        assert!(validate_semver_version(&too_long).is_err());
    }

    #[test]
    fn validate_single_filename_and_resolve_staged_file_block_escapes() {
        assert_eq!(validate_single_filename("neomind").unwrap(), "neomind");
        assert_eq!(
            validate_single_filename("neomind-web.tar.gz").unwrap(),
            "neomind-web.tar.gz"
        );
        for bad in [
            "",
            ".",
            "..",
            "../neomind",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "a\0b",
        ] {
            assert!(
                validate_single_filename(bad).is_err(),
                "expected filename to be rejected: {bad:?}"
            );
        }

        let tmp = tempfile::tempdir().unwrap();
        let staging = tmp.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let regular = staging.join("neomind");
        std::fs::write(&regular, b"binary").unwrap();
        let resolved = resolve_staged_file(&staging, "neomind").unwrap();
        assert_eq!(resolved, regular.canonicalize().unwrap());

        // Reject directory
        std::fs::create_dir_all(staging.join("subdir")).unwrap();
        assert!(resolve_staged_file(&staging, "subdir").is_err());

        // Reject symlink inside staging pointing outside
        #[cfg(unix)]
        {
            let outside = tmp.path().join("outside");
            std::fs::write(&outside, b"evil").unwrap();
            std::os::unix::fs::symlink(&outside, staging.join("link")).unwrap();
            assert!(resolve_staged_file(&staging, "link").is_err());
        }
    }

    #[test]
    fn parse_and_verify_sha256_works() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("asset.tar.gz");
        std::fs::write(&f, b"hello neomind").unwrap();
        let mut hasher = Sha256::new();
        hasher.update(b"hello neomind");
        let digest = hex::encode(hasher.finalize());

        let txt = format!(
            "# release checksums\n{digest}  neomind-server-linux-amd64.tar.gz\n{digest} *./neomind-web.tar.gz\ninvalid line\n"
        );
        let parsed = parse_checksums_txt(&txt);
        assert_eq!(
            parsed
                .get("neomind-server-linux-amd64.tar.gz")
                .map(String::as_str),
            Some(digest.as_str())
        );
        assert_eq!(
            parsed.get("neomind-web.tar.gz").map(String::as_str),
            Some(digest.as_str())
        );

        verify_file_sha256(&f, &digest).unwrap();
        let wrong = "0".repeat(64);
        assert!(verify_file_sha256(&f, &wrong).is_err());
        assert!(verify_file_sha256(&f, "not-hex").is_err());
    }

    #[test]
    fn extract_tar_gz_accepts_regular_and_rejects_symlinks_and_traversal() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let tmp = tempfile::tempdir().unwrap();

        // 1. Valid tarball with ./ prefix (like neomind-web.tar.gz)
        let good_tgz = tmp.path().join("good.tar.gz");
        {
            let f = std::fs::File::create(&good_tgz).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            let data = b"#!/bin/sh\necho ok\n";
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "./neomind", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dest = tmp.path().join("out-good");
        extract_tar_gz(&good_tgz, &dest).unwrap();
        assert_eq!(
            std::fs::read(dest.join("neomind")).unwrap(),
            b"#!/bin/sh\necho ok\n"
        );

        // 2. Symlink entry must be rejected
        let sym_tgz = tmp.path().join("sym.tar.gz");
        {
            let f = std::fs::File::create(&sym_tgz).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_mode(0o777);
            builder
                .append_link(&mut header, "evil", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dest_sym = tmp.path().join("out-sym");
        assert!(extract_tar_gz(&sym_tgz, &dest_sym).is_err());

        // 3. Hardlink entry must be rejected
        let hard_tgz = tmp.path().join("hard.tar.gz");
        {
            let f = std::fs::File::create(&hard_tgz).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            header.set_mode(0o644);
            builder
                .append_link(&mut header, "hard", "/etc/passwd")
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }
        let dest_hard = tmp.path().join("out-hard");
        assert!(extract_tar_gz(&hard_tgz, &dest_hard).is_err());

        // 4. Path traversal (`../escape`) must be rejected
        let trav_tgz = tmp.path().join("trav.tar.gz");
        {
            let mut raw_header = [0u8; 512];
            let name = b"../escape.txt";
            raw_header[..name.len()].copy_from_slice(name);
            raw_header[100..108].copy_from_slice(b"0000644\0");
            raw_header[108..116].copy_from_slice(b"0000000\0");
            raw_header[116..124].copy_from_slice(b"0000000\0");
            raw_header[124..136].copy_from_slice(b"00000000004\0");
            raw_header[136..148].copy_from_slice(b"00000000000\0");
            raw_header[148..156].copy_from_slice(b"        ");
            raw_header[156] = b'0'; // regular file
            let cksum: u32 = raw_header.iter().map(|&b| b as u32).sum();
            let cksum_str = format!("{cksum:06o}\0 ");
            raw_header[148..156].copy_from_slice(cksum_str.as_bytes());

            let mut data_block = [0u8; 512];
            data_block[..4].copy_from_slice(b"evil");
            let eof_blocks = [0u8; 1024];

            let f = std::fs::File::create(&trav_tgz).unwrap();
            let mut enc = GzEncoder::new(f, Compression::default());
            use std::io::Write;
            enc.write_all(&raw_header).unwrap();
            enc.write_all(&data_block).unwrap();
            enc.write_all(&eof_blocks).unwrap();
            enc.finish().unwrap();
        }
        let dest_trav = tmp.path().join("out-trav");
        assert!(extract_tar_gz(&trav_tgz, &dest_trav).is_err());
        assert!(!tmp.path().join("escape.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn apply_binaries_rolls_back_main_when_runner_install_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("bin");
        let staged_dir = tmp.path().join("staged");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::create_dir_all(&staged_dir).unwrap();

        let cur_bin = install_dir.join("neomind");
        let cur_runner = install_dir.join("neomind-extension-runner");
        let new_bin = staged_dir.join("neomind");
        let missing_runner = staged_dir.join("missing-runner");

        std::fs::write(&cur_bin, b"old-main-v1").unwrap();
        std::fs::write(&cur_runner, b"old-runner-v1").unwrap();
        std::fs::write(&new_bin, b"new-main-v2").unwrap();

        let err = apply_binaries(None, &install_dir, &new_bin, Some(&missing_runner), "1.3.0");
        assert!(err.is_err(), "expected runner install failure");
        assert_eq!(
            std::fs::read(&cur_bin).unwrap(),
            b"old-main-v1",
            "neomind binary must be rolled back on runner failure"
        );
        assert_eq!(std::fs::read(&cur_runner).unwrap(), b"old-runner-v1");
    }

    #[test]
    fn manifest_round_trips() {
        let m = StagingManifest {
            version: "0.9.22".into(),
            arch: "amd64".into(),
            staged_at: 12345,
            server_binary: "neomind".into(),
            server_tarball: Some("neomind.tar.gz".into()),
            extension_runner: Some("neomind-extension-runner".into()),
            web_tarball: Some("neomind-web.tar.gz".into()),
            server_pid: None,
            server_args: None,
            server_cwd: None,
            install_dir: None,
            web_dir: None,
        };
        let json = serde_json::to_string(&m).unwrap();
        let back: StagingManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back.version, "0.9.22");
        assert_eq!(back.server_tarball.as_deref(), Some("neomind.tar.gz"));
        assert_eq!(back.web_tarball.as_deref(), Some("neomind-web.tar.gz"));

        // Legacy manifest JSON without standalone fields must still deserialize.
        let legacy_json = r#"{
            "version": "1.4.6",
            "arch": "arm64",
            "staged_at": 999,
            "server_binary": "neomind",
            "extension_runner": null,
            "web_tarball": null
        }"#;
        let legacy: StagingManifest = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(legacy.version, "1.4.6");
        assert!(legacy.server_pid.is_none());
        assert!(legacy.server_args.is_none());

        // Full standalone manifest round-trips cleanly.
        let standalone = StagingManifest {
            version: "1.4.8".into(),
            arch: "arm64".into(),
            staged_at: 54321,
            server_binary: "neomind".into(),
            server_tarball: None,
            extension_runner: Some("neomind-extension-runner".into()),
            web_tarball: Some("neomind-web.tar.gz".into()),
            server_pid: Some(28447),
            server_args: Some(vec![
                "serve".into(),
                "--host".into(),
                "0.0.0.0".into(),
                "--port".into(),
                "9375".into(),
            ]),
            server_cwd: Some("/opt/neomind".into()),
            install_dir: Some("/opt/neomind/bin".into()),
            web_dir: Some("/opt/neomind/web".into()),
        };
        let standalone_json = serde_json::to_string(&standalone).unwrap();
        let standalone_back: StagingManifest = serde_json::from_str(&standalone_json).unwrap();
        assert_eq!(standalone_back.server_pid, Some(28447));
        assert_eq!(
            standalone_back.server_args.as_deref(),
            Some(
                [
                    "serve".to_string(),
                    "--host".to_string(),
                    "0.0.0.0".to_string(),
                    "--port".to_string(),
                    "9375".to_string()
                ]
                .as_slice()
            )
        );
        assert_eq!(standalone_back.web_dir.as_deref(), Some("/opt/neomind/web"));
    }

    #[test]
    fn web_dir_with_prefers_env_then_default_then_exe_sibling() {
        let tmp = tempfile::tempdir().unwrap();
        let opt_root = tmp.path().join("opt_neomind");
        let bin_dir = opt_root.join("bin");
        let sibling_web = opt_root.join("web");
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(&sibling_web).unwrap();
        std::fs::write(sibling_web.join("index.html"), b"<html></html>").unwrap();
        let exe = bin_dir.join("neomind");

        let missing_default = tmp.path().join("missing_var_www");

        // 1. Explicit NEOMIND_WEB_DIR wins.
        assert_eq!(
            web_dir_with(
                Some(std::ffi::OsString::from("/custom/web")),
                Some(&exe),
                &missing_default
            ),
            PathBuf::from("/custom/web")
        );

        // 2. Existing default (/var/www/neomind) wins when env unset.
        let existing_default = tmp.path().join("var_www");
        std::fs::create_dir_all(&existing_default).unwrap();
        assert_eq!(
            web_dir_with(None, Some(&exe), &existing_default),
            existing_default
        );

        // 3. Sibling ../web wins when default does not exist (Buildroot /opt/neomind/{bin,web}).
        assert_eq!(
            web_dir_with(None, Some(&exe), &missing_default),
            sibling_web.canonicalize().unwrap()
        );

        // 4. Fallback to default when nothing matches.
        assert_eq!(web_dir_with(None, None, &missing_default), missing_default);
    }

    #[test]
    fn cleanup_stale_staging_dirs_removes_only_other_versions() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let root = staging_root(data_dir);
        std::fs::create_dir_all(root.join("v1.4.6")).unwrap();
        std::fs::create_dir_all(root.join("v1.4.7")).unwrap();
        std::fs::create_dir_all(root.join("v1.4.8")).unwrap();
        std::fs::create_dir_all(root.join("other-dir")).unwrap();

        cleanup_stale_staging_dirs(data_dir, "1.4.8");

        assert!(!root.join("v1.4.6").exists());
        assert!(!root.join("v1.4.7").exists());
        assert!(root.join("v1.4.8").exists());
        assert!(root.join("other-dir").exists());
    }

    #[cfg(unix)]
    #[test]
    fn apply_binaries_prunes_older_backups_and_installs_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("bin");
        let staged_dir = tmp.path().join("staged");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::create_dir_all(&staged_dir).unwrap();

        let cur_bin = install_dir.join("neomind");
        let old_bak = install_dir.join("neomind.1.4.4.bak");
        let companion = install_dir.join("neomind-rkllm-server");
        let new_bin = staged_dir.join("neomind");

        std::fs::write(&cur_bin, b"v1.4.6-bin").unwrap();
        std::fs::write(&old_bak, b"v1.4.4-bak").unwrap();
        std::fs::write(&companion, b"rkllm").unwrap();
        std::fs::write(&new_bin, b"v1.4.8-bin").unwrap();

        let outcome = apply_binaries(None, &install_dir, &new_bin, None, "1.4.6").unwrap();
        assert_eq!(std::fs::read(&cur_bin).unwrap(), b"v1.4.8-bin");
        assert_eq!(
            std::fs::read(&outcome.backup_binary).unwrap(),
            b"v1.4.6-bin"
        );
        assert!(!old_bak.exists(), "older .bak must be pruned");
        assert!(companion.exists(), "companion binary must stay untouched");
    }

    #[test]
    fn apply_web_dir_at_swaps_without_requiring_neomind_user() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let tmp = tempfile::tempdir().unwrap();
        let web_dir = tmp.path().join("web");
        std::fs::create_dir_all(&web_dir).unwrap();
        std::fs::write(web_dir.join("index.html"), b"old").unwrap();

        let web_tgz = tmp.path().join("neomind-web.tar.gz");
        {
            let f = std::fs::File::create(&web_tgz).unwrap();
            let enc = GzEncoder::new(f, Compression::default());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            let data = b"<html>new</html>";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "./index.html", &data[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }

        assert!(apply_web_dir_at(None, &web_tgz, &web_dir).unwrap());
        assert_eq!(
            std::fs::read(web_dir.join("index.html")).unwrap(),
            b"<html>new</html>"
        );

        // Trailing slash must be stripped so stage/old dirs stay siblings, not children.
        let with_slash = PathBuf::from(format!("{}/", web_dir.display()));
        assert!(apply_web_dir_at(None, &web_tgz, &with_slash).unwrap());
        assert_eq!(
            std::fs::read(web_dir.join("index.html")).unwrap(),
            b"<html>new</html>"
        );

        // Root path '/' must be rejected.
        assert!(apply_web_dir_at(None, &web_tgz, Path::new("/")).is_err());
    }
}

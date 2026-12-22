//! Image binary storage for device telemetry.
//!
//! Provides functionality to store image metrics as binary files
//! instead of base64-encoded strings in the telemetry database.
//! This reduces database size and improves query performance.
//!
//! ## Path Structure
//!
//! Images are stored at:
//! ```text
//! <data_dir>/images/<device_id>/<metric>/<timestamp>_<content_id>.<ext>
//! ```
//!
//! And served via:
//! ```text
//! GET /api/images/<device_id>/<metric>/<timestamp>_<content_id>.<ext>
//! ```

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic counter appended to fallback image filenames when the primary
/// `{ts}.{ext}` path is already taken (concurrent same-timestamp save, or a
/// replayed timestamp): we retry `{ts}_{n}.{ext}`. A process-wide atomic
/// counter guarantees concurrent fallbacks pick distinct `n`.
static IMAGE_FILENAME_UNIQUIFIER: AtomicU64 = AtomicU64::new(0);

/// Error types for image storage operations.
#[derive(Debug)]
pub enum ImageStorageError {
    /// Invalid device_id or metric name (path traversal attempt).
    InvalidPathComponent(String),
    /// Unable to detect file type from magic bytes.
    UnknownFileType,
    /// I/O error during file write.
    IoError(std::io::Error),
    /// File exceeded the resolve size cap (bytes). Guards against OOM when
    /// resolving image URLs for inline base64 / LLM / external delivery.
    TooLarge(u64),
}

impl std::fmt::Display for ImageStorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPathComponent(s) => write!(f, "Invalid path component: {}", s),
            Self::UnknownFileType => write!(f, "Unknown file type from magic bytes"),
            Self::IoError(e) => write!(f, "I/O error: {}", e),
            Self::TooLarge(n) => write!(f, "Image file too large: {} bytes", n),
        }
    }
}

impl std::error::Error for ImageStorageError {}

impl From<std::io::Error> for ImageStorageError {
    fn from(e: std::io::Error) -> Self {
        Self::IoError(e)
    }
}

/// Result type for image storage operations.
pub type Result<T> = std::result::Result<T, ImageStorageError>;

/// Detect file extension from magic bytes (first 8 bytes of file data).
///
/// Returns the lowercase file extension without a dot, or "bin" if unknown.
///
/// ## Supported Formats
///
/// | Format | Magic Bytes | Extension |
/// |--------|-------------|-----------|
/// | JPEG   | `FF D8 FF` | jpg |
/// | PNG    | `89 50 4E 47` | png |
/// | GIF    | `47 49 46 38` | gif |
/// | WebP   | `52 49 46 46 ... 57 45 42 50` | webp |
///
/// # Examples
///
/// ```rust
/// use neomind_devices::image_storage::detect_extension;
///
/// let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];
/// assert_eq!(detect_extension(&jpeg_bytes), "jpg");
/// ```
pub fn detect_extension(bytes: &[u8]) -> &'static str {
    if bytes.len() < 4 {
        return "bin";
    }

    // JPEG: FF D8 FF
    if bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return "jpg";
    }

    // PNG: 89 50 4E 47
    if bytes[0] == 0x89 && bytes[1] == 0x50 && bytes[2] == 0x4E && bytes[3] == 0x47 {
        return "png";
    }

    // GIF: 47 49 46 38
    if bytes[0] == 0x47 && bytes[1] == 0x49 && bytes[2] == 0x46 && bytes[3] == 0x38 {
        return "gif";
    }

    // WebP: RIFF....WEBP (needs at least 12 bytes: "RIFF" + 4 bytes size + "WEBP")
    if bytes.len() >= 12
        && bytes[0] == 0x52
        && bytes[1] == 0x49
        && bytes[2] == 0x46
        && bytes[3] == 0x46
        && bytes[8] == 0x57
        && bytes[9] == 0x45
        && bytes[10] == 0x42
        && bytes[11] == 0x50
    {
        return "webp";
    }

    // BMP: 42 4D (BM)
    if bytes.len() >= 2 && bytes[0] == 0x42 && bytes[1] == 0x4D {
        return "bmp";
    }

    // TIFF: 49 49 2A 00 (little-endian) or 4D 4D 00 2A (big-endian)
    if bytes.len() >= 4 {
        if bytes[0] == 0x49 && bytes[1] == 0x49 && bytes[2] == 0x2A && bytes[3] == 0x00 {
            return "tiff";
        }
        if bytes[0] == 0x4D && bytes[1] == 0x4D && bytes[2] == 0x00 && bytes[3] == 0x2A {
            return "tiff";
        }
    }

    "bin"
}

/// Validate and sanitize a path component (device_id or metric name).
///
/// Rejects:
/// - Empty strings
/// - Strings containing `..` (parent directory reference)
/// - Strings containing `/` or `\` (path separators)
/// - Strings longer than 255 characters (filesystem limit)
///
/// # Returns
///
/// Returns the sanitized string if safe, or an error if rejected.
///
/// # Examples
///
/// ```rust
/// use neomind_devices::image_storage::validate_path_component;
///
/// assert!(validate_path_component("device-001").is_ok());
/// assert!(validate_path_component("temperature").is_ok());
/// assert!(validate_path_component("../etc").is_err());
/// assert!(validate_path_component("device/001").is_err());
/// ```
pub fn validate_path_component(component: &str) -> Result<String> {
    if component.is_empty() {
        return Err(ImageStorageError::InvalidPathComponent(
            "empty string".to_string(),
        ));
    }

    if component.contains("..") {
        return Err(ImageStorageError::InvalidPathComponent(format!(
            "contains path traversal: {}",
            component
        )));
    }

    if component.contains('/') || component.contains('\\') {
        return Err(ImageStorageError::InvalidPathComponent(format!(
            "contains path separator: {}",
            component
        )));
    }

    if component.contains('\0') {
        return Err(ImageStorageError::InvalidPathComponent(
            "contains null byte".to_string(),
        ));
    }

    if component.len() > 255 {
        return Err(ImageStorageError::InvalidPathComponent(
            "too long (>255 chars)".to_string(),
        ));
    }

    Ok(component.to_string())
}

const IMG_B64_PREFIXES: &[&str] = &[
    "/9j/",        // JPEG (standard base64)
    "_9j_",        // JPEG (URL-safe base64)
    "iVBORw0KGgo", // PNG
    "R0lGOD",      // GIF
    "UklGR",       // WebP (RIFF...)
    "Qk",          // BMP  (magic "BM")
    "SUk",         // TIFF little-endian (magic "II*\0")
    "TU0",         // TIFF big-endian   (magic "MM\0*")
];

/// Cheap O(1) prefix/length heuristic to detect base64-encoded image strings
/// without allocating or decoding the full payload.
pub fn looks_like_base64_image(s: &str) -> bool {
    let trimmed = s.trim_start();
    if trimmed.starts_with("data:image/") {
        let bytes = trimmed.as_bytes();
        let prefix = &bytes[..bytes.len().min(64)];
        return prefix
            .iter()
            .position(|&b| b == b',')
            .is_some_and(|comma| prefix[..comma].ends_with(b";base64"));
    }
    if trimmed.len() < 100
        || trimmed.starts_with("/api/images/")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        return false;
    }
    IMG_B64_PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

/// Try to decode a string as base64-encoded image data.
///
/// Handles data URLs (`data:image/png;base64,...`) and raw base64. Tolerates
/// the variants real devices emit: MIME-folded whitespace and missing/optional
/// padding (e.g. NE301 cameras send unpadded standard-alphabet base64).
/// Returns decoded bytes if it looks like an image, `None` otherwise.
pub fn try_decode_base64_image(s: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    let trimmed = s.trim_start();
    let raw_b64 = if trimmed.starts_with("data:image/") {
        let (meta, data) = trimmed.split_once(',')?;
        if meta.len() >= 64 || !meta.ends_with(";base64") {
            return None;
        }
        data
    } else if looks_like_base64_image(trimmed) {
        trimmed
    } else {
        return None;
    };
    // Tolerate the base64 variants real devices emit: MIME-folded whitespace
    // and missing/optional padding. NE301 cameras, for example, send unpadded
    // standard-alphabet base64 (len % 4 != 0, no `=`); the strict STANDARD
    // engine rejects it ("Incorrect padding"), and the URL_SAFE_NO_PAD
    // fallback uses the wrong alphabet. Strip whitespace + padding, then try
    // the standard alphabet (no-pad) before url-safe.
    let cleaned: Vec<u8> = raw_b64
        .bytes()
        .filter(|b| !b.is_ascii_whitespace() && *b != b'=')
        .collect();
    let decoded = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(&cleaned)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&cleaned))
        .ok()?;
    if detect_extension(&decoded) != "bin" {
        Some(decoded)
    } else {
        None
    }
}

/// Save image binary data to disk and return the URL path.
///
/// This function stores image metrics as binary files instead of
/// base64-encoded strings in the telemetry database, reducing storage
/// size and improving query performance.
///
/// # Arguments
///
/// * `device_id` - Device identifier (sanitized to prevent path traversal)
/// * `metric` - Metric name (sanitized to prevent path traversal)
/// * `timestamp` - Unix timestamp in milliseconds (used as filename)
/// * `bytes` - Image binary data
/// * `data_dir` - Root data directory path
///
/// # Returns
///
/// Returns the URL path that can be used to serve the image:
/// ```text
/// /api/images/<device_id>/<metric>/<timestamp>_<content_id>.<ext>
/// ```
///
/// # Path Structure
///
/// Files are stored at:
/// ```text
/// <data_dir>/images/<device_id>/<metric>/<timestamp>_<content_id>.<ext>
/// ```
///
/// # Example
///
/// ```no_run
/// use neomind_devices::image_storage::save_image_binary;
/// use std::path::PathBuf;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let device_id = "camera-001";
/// let metric = "image";
/// let timestamp = 1634567890000i64;
/// let bytes = b"\xFF\xD8\xFF\xE0\x00\x10\x4A\x46..."; // JPEG bytes
/// let data_dir = PathBuf::from("/data");
///
/// let url = save_image_binary(device_id, metric, timestamp, bytes, &data_dir)?;
/// // url shape: "/api/images/camera-001/image/<timestamp>_<content_id>.jpg"
/// # Ok(())
/// # }
/// ```
///
/// # Errors
///
/// Returns `ImageStorageError` if:
/// - `device_id` or `metric` contain invalid characters (path traversal)
/// - File I/O fails (disk full, permissions, etc.)
pub fn save_image_binary(
    device_id: &str,
    metric: &str,
    timestamp: i64,
    bytes: &[u8],
    data_dir: &Path,
) -> Result<String> {
    // 1. Validate and sanitize path components
    let safe_device_id = validate_path_component(device_id)?;
    let safe_metric = validate_path_component(metric)?;

    // 2. Detect file extension from magic bytes
    let ext = detect_extension(bytes);

    // 2b. Content-derived UUID (v5 of the image bytes). Two goals at once:
    //   - idempotent: the same frame saved twice (ingest forks one metric to
    //     both storage and the event bus) maps to the SAME filename, so both
    //     resolve to one file/URL instead of a duplicate;
    //   - non-enumerable: the UUID is a hash of the image content, so an
    //     attacker cannot guess it from outside (they'd need the bytes first).
    //     This defeats timestamp-based enumeration of
    //     /api/images/<device>/<metric>/<ts>.<ext> on public deployments.
    let content_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, bytes);

    // 3. Build directory: <images_dir>/<device_id>/<metric>/
    let metric_dir = neomind_core::paths::images_dir_for(data_dir)
        .join(&safe_device_id)
        .join(&safe_metric);
    std::fs::create_dir_all(&metric_dir)?;

    // 4. Stage the bytes in a UNIQUE temp file inside metric_dir, then atomically
    //    rename it into place. Decoupling the non-atomic write from the final
    //    filename is what makes concurrent saves safe: two calls sharing the same
    //    (device, metric, timestamp) — inevitable under dense reporting, since
    //    both ingest adapters (mqtt.rs / webhook.rs) stamp metrics with a
    //    second-granularity `now.timestamp()` — each write to their OWN temp file
    //    instead of clobbering one shared `.tmp.<ts>` (which interleaved/truncated
    //    bytes and produced corrupt images).
    let mut tmp = tempfile::NamedTempFile::new_in(&metric_dir)?;
    tmp.write_all(bytes)?;

    // 5. Atomically move into place. The primary path keeps the historical
    //    `{ts}.{ext}` shape so a non-colliding write still returns the same URL.
    //    If the primary is already taken (concurrent same-timestamp save, or a
    //    replayed timestamp), `persist_noclobber` refuses to overwrite and we
    //    retry with unique `{ts}_{n}.{ext}` names — never dropping or overwriting
    //    an earlier frame.
    let primary_name = format!("{}_{}.{}", timestamp, content_id.simple(), ext);
    let primary_path = metric_dir.join(&primary_name);
    let final_name = match tmp.persist_noclobber(&primary_path) {
        Ok(_) => primary_name,
        Err(err) => {
            // Collision on the primary path. Two cases, told apart by the
            // existing file's bytes:
            //  * identical bytes → the SAME frame saved again. Ingest forks one
            //    metric to BOTH storage and the event bus, so the same image is
            //    converted twice; return the existing primary URL so both refer
            //    to one image (idempotent, no duplicate file).
            //  * different bytes → a genuinely distinct frame sharing the
            //    timestamp. Pick a unique `{ts}_{n}.{ext}` name.
            if existing_matches(&primary_path, bytes) {
                primary_name
            } else {
                let mut last_err = err.error;
                let mut pending = err.file;
                let mut chosen = None;
                for _ in 0..256 {
                    let n = IMAGE_FILENAME_UNIQUIFIER.fetch_add(1, Ordering::Relaxed);
                    let name = format!("{}_{}_{}.{}", timestamp, content_id.simple(), n, ext);
                    let path = metric_dir.join(&name);
                    match pending.persist_noclobber(&path) {
                        Ok(_) => {
                            chosen = Some(name);
                            break;
                        }
                        Err(e) => {
                            // Same-frame idempotent hit on a fallback name is
                            // astronomically unlikely, but guard it for safety.
                            if existing_matches(&path, bytes) {
                                chosen = Some(name);
                                break;
                            }
                            last_err = e.error;
                            pending = e.file;
                        }
                    }
                }
                match chosen {
                    Some(name) => name,
                    None => return Err(ImageStorageError::IoError(last_err)),
                }
            }
        }
    };

    // 6. Notify optional background S3 offloader (non-blocking; no-op when disabled).
    let rel_key = format!("{}/{}/{}", safe_device_id, safe_metric, final_name);
    let full_path = metric_dir.join(&final_name);
    neomind_core::s3::notify_image_saved(&rel_key, &full_path, detect_mime_from_bytes(bytes));

    // 7. Return URL path
    Ok(format!("/api/images/{}", rel_key))
}

/// True iff `path` exists and its contents are byte-identical to `bytes`.
/// Makes [`save_image_binary`] idempotent: a frame saved twice (once into
/// storage, once onto the event bus) resolves to the same file/URL rather than
/// a duplicate, so both consumers stay consistent.
fn existing_matches(path: &Path, bytes: &[u8]) -> bool {
    match std::fs::read(path) {
        Ok(existing) => existing == bytes,
        Err(_) => false,
    }
}

/// Detect MIME type from magic bytes. Falls back to `image/jpeg`.
pub fn detect_mime_from_bytes(bytes: &[u8]) -> &'static str {
    match detect_extension(bytes) {
        "jpg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tiff" => "image/tiff",
        _ => "image/jpeg",
    }
}

/// Upper bound on a single image resolved via [`read_internal_image_url`].
/// Guards against OOM when a device/extension writes an oversized file and it
/// is then resolved for inline base64 (LLM context, webhook/MQTT push).
/// Callers that want a stricter per-path cap still can, post-read.
pub const MAX_INTERNAL_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

/// Read a NeoMind internal image URL (`/api/images/<dev>/<metric>/<ts>.<ext>`)
/// back into raw bytes + MIME. Read-side counterpart to `save_image_binary`;
/// single source of truth for path construction + security guards + MIME.
///
/// Guards applied (matching the public `GET /api/images/` handler):
/// - **traversal**: rejects `..`, absolute-root, and NUL in the URL;
/// - **symlink escape**: canonicalizes the resolved path and rejects anything
///   that does not stay under `<data_dir>/images/` (a symlinked entry under
///   `images/` pointing at e.g. `/etc/shadow` is refused);
/// - **size**: stats the file and rejects above [`MAX_INTERNAL_IMAGE_BYTES`]
///   *before* reading (prevents loading a multi-GB file into RAM);
/// - **magic bytes**: rejects content whose header is not a recognized image
///   (a `.bin` payload written by `save_image_binary` for unknown bytes is
///   not returned as a fake `image/jpeg`).
pub fn read_internal_image_url(url: &str, data_dir: &Path) -> Result<(Vec<u8>, &'static str)> {
    let url_path = url.strip_prefix("/api/images/").ok_or_else(|| {
        ImageStorageError::InvalidPathComponent(format!("not a /api/images/ URL: {url}"))
    })?;

    if url_path.contains('\0')
        || std::path::Path::new(url_path).components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::RootDir
            )
        })
    {
        return Err(ImageStorageError::InvalidPathComponent(
            "path traversal is not allowed in /api/images/ URL".to_string(),
        ));
    }

    let images_dir = neomind_core::paths::images_dir_for(data_dir);
    let image_path = images_dir.join(url_path);

    // Symlink-escape guard: resolve real paths and require the file to remain
    // under images_dir. When the local file (or images_dir) does not exist,
    // transparently fall back to S3 if configured for this data_dir.
    let local_bytes = (|| -> std::result::Result<Vec<u8>, ImageStorageError> {
        let canon_images = images_dir
            .canonicalize()
            .map_err(ImageStorageError::IoError)?;
        let canon_file = image_path
            .canonicalize()
            .map_err(ImageStorageError::IoError)?;
        if !canon_file.starts_with(&canon_images) {
            return Err(ImageStorageError::InvalidPathComponent(
                "image path escapes the images directory".to_string(),
            ));
        }

        // OOM guard: stat BEFORE reading so an oversized file never enters RAM.
        let len = std::fs::metadata(&canon_file)
            .map_err(ImageStorageError::IoError)?
            .len();
        if len > MAX_INTERNAL_IMAGE_BYTES {
            return Err(ImageStorageError::TooLarge(len));
        }

        std::fs::read(&canon_file).map_err(ImageStorageError::IoError)
    })();

    let bytes = match local_bytes {
        Ok(b) => b,
        Err(ImageStorageError::IoError(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            if std::fs::symlink_metadata(&image_path).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(ImageStorageError::InvalidPathComponent(
                    "dangling symlink is not allowed in /api/images/ URL".to_string(),
                ));
            }
            match neomind_core::s3::get_object_sync_for_data_dir(
                data_dir,
                url_path,
                MAX_INTERNAL_IMAGE_BYTES,
            ) {
                Some(Ok(Some((s3_bytes, _)))) => {
                    if s3_bytes.len() as u64 > MAX_INTERNAL_IMAGE_BYTES {
                        return Err(ImageStorageError::TooLarge(s3_bytes.len() as u64));
                    }
                    s3_bytes
                }
                Some(Err(neomind_core::s3::S3Error::TooLarge(n))) => {
                    return Err(ImageStorageError::TooLarge(n));
                }
                Some(Err(s3_err)) => {
                    tracing::warn!(
                        category = "storage",
                        url = %url,
                        error = %s3_err,
                        "S3 fallback read failed for internal image URL"
                    );
                    return Err(ImageStorageError::IoError(e));
                }
                _ => return Err(ImageStorageError::IoError(e)),
            }
        }
        Err(other) => return Err(other),
    };

    // Magic-byte gate: refuse non-image content (e.g. a `.bin` written by
    // save_image_binary for bytes it couldn't identify) rather than returning
    // it mislabeled as image/jpeg.
    if detect_extension(&bytes) == "bin" {
        return Err(ImageStorageError::UnknownFileType);
    }
    let mime = detect_mime_from_bytes(&bytes);
    Ok((bytes, mime))
}

/// Resolve a `/api/images/` URL to a self-contained `data:<mime>;base64,...`
/// string for delivery to consumers that can't reach the local file route
/// (external webhooks, MQTT brokers, LLM context).
///
/// Single source of truth for the url→data-url transform: data-push and the
/// transform engine both call this instead of each inlining base64+format.
/// Applies the same symlink/size/magic guards as [`read_internal_image_url`].
/// Returns `None` if `url` is not a `/api/images/` URL, the file is missing /
/// unreadable / too large / non-image — callers fall back to the raw value.
pub fn resolve_internal_image_to_data_url(url: &str, data_dir: &Path) -> Option<String> {
    use base64::Engine as _;
    let (bytes, mime) = read_internal_image_url(url, data_dir).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    Some(format!("data:{mime};base64,{b64}"))
}

/// Parameter names that carry image payloads into extension / vision commands.
const IMAGE_PARAM_KEYS: &[&str] = &[
    "image",
    "images",
    "image_base64",
    "base64_data",
    "image_data",
    "img",
];

fn is_image_param_key(key: &str) -> bool {
    IMAGE_PARAM_KEYS.contains(&key)
}

/// Materialize platform image handles inside a JSON value for process-isolated
/// consumers (extension IPC, CLI-only `extension invoke`).
///
/// - Only **declared image input params** ([`IMAGE_PARAM_KEYS`] and nested
///   values under them) resolve `/api/images/...` to **raw** base64 (no
///   `data:` prefix). Prose fields (`prompt`, `notes`, …) that happen to equal
///   a path string are left untouched.
/// - On those image keys, `data:image/...;base64,...` prefixes are stripped so
///   extensions do not choke on `:` in the data-URI header.
/// - Failures (missing file, traversal, too large, non-image) return `Err` —
///   never forward a hostless URL the child process cannot fetch.
///
/// Call this **after** PreparedInvoke claim/fingerprint (mint stays on the
/// short `/api/images/` form) and **before** `execute_command` / IPC.
pub fn materialize_internal_image_refs_in_value(
    args: &serde_json::Value,
    data_dir: &Path,
) -> std::result::Result<serde_json::Value, String> {
    materialize_image_value(args, data_dir, false)
}

fn resolve_internal_path_to_api_url(
    s: &str,
    data_dir: &Path,
) -> std::result::Result<Option<String>, String> {
    if let Some(rest) = s
        .strip_prefix("$NEOMIND_IMAGES_DIR/")
        .or_else(|| s.strip_prefix("${NEOMIND_IMAGES_DIR}/"))
        .or_else(|| s.strip_prefix("$NEOMIND_DATA_DIR/images/"))
        .or_else(|| s.strip_prefix("${NEOMIND_DATA_DIR}/images/"))
    {
        return Ok(Some(format!(
            "/api/images/{}",
            rest.trim_start_matches('/')
        )));
    }

    // Never misclassify raw JPEG base64 (`/9j/...`) as an absolute filesystem path.
    if s.starts_with("/9j/") {
        return Ok(None);
    }

    let candidate = Path::new(s);
    if !candidate.is_absolute() {
        return Ok(None);
    }

    let images_dir = neomind_core::paths::images_dir_for(data_dir);
    let canon_images = images_dir.canonicalize().ok();
    let norm_images = neomind_core::paths::canonicalize_or_ancestor(&images_dir);

    if candidate
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        let prefix_before_parent: std::path::PathBuf = candidate
            .components()
            .take_while(|c| !matches!(c, std::path::Component::ParentDir))
            .collect();
        let norm_prefix = neomind_core::paths::canonicalize_or_ancestor(&prefix_before_parent);
        let touches_images = prefix_before_parent.starts_with(&images_dir)
            || norm_prefix.starts_with(&norm_images)
            || canon_images.as_ref().is_some_and(|ci| {
                prefix_before_parent.starts_with(ci)
                    || prefix_before_parent
                        .canonicalize()
                        .ok()
                        .is_some_and(|cp| cp.starts_with(ci))
            });
        if touches_images {
            return Err(format!(
                "Cannot read internal image reference {s}: path traversal is not allowed"
            ));
        }
        return Ok(None);
    }

    let norm_candidate = neomind_core::paths::canonicalize_or_ancestor(candidate);
    let rel = candidate
        .strip_prefix(&images_dir)
        .ok()
        .map(Path::to_path_buf)
        .or_else(|| {
            canon_images
                .as_ref()
                .and_then(|ci| candidate.strip_prefix(ci).ok().map(Path::to_path_buf))
        })
        .or_else(|| {
            let ci = canon_images.as_ref()?;
            let cf = candidate.canonicalize().ok()?;
            cf.strip_prefix(ci).ok().map(Path::to_path_buf)
        })
        .or_else(|| {
            norm_candidate
                .strip_prefix(&norm_images)
                .ok()
                .map(Path::to_path_buf)
        });

    let Some(rel) = rel else {
        return Ok(None);
    };
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        return Ok(None);
    }
    Ok(Some(format!("/api/images/{}", parts.join("/"))))
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

fn looks_like_external_file_path(s: &str) -> bool {
    if s.is_empty()
        || s.starts_with("/9j/")
        || starts_with_ignore_ascii_case(s, "http://")
        || starts_with_ignore_ascii_case(s, "https://")
        || s.contains(";base64,")
    {
        return false;
    }
    // Line-wrapped raw base64 (e.g. JPEG 2000 `/0//...` or JXL `/wo...` with `\n`)
    // must not be confused with an external local path.
    if s.contains('\n') || s.contains('\r') {
        let mut non_ws = 0usize;
        let all_b64 = s.chars().all(|c| {
            if c.is_whitespace() {
                true
            } else {
                non_ws += 1;
                c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')
            }
        });
        if all_b64 && non_ws >= 32 {
            return false;
        }
    }
    if starts_with_ignore_ascii_case(s, "file://")
        || s.starts_with("$HOME/")
        || s.starts_with("${HOME}/")
    {
        return true;
    }
    let has_image_ext = s.rsplit_once('.').is_some_and(|(_, ext)| {
        matches!(
            ext.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff"
        )
    });
    if has_image_ext && !s.starts_with("/api/images/") {
        return true;
    }
    let is_windows_drive = s.len() >= 3
        && s.as_bytes()[0].is_ascii_alphabetic()
        && s.as_bytes()[1] == b':'
        && matches!(s.as_bytes()[2], b'\\' | b'/');
    let has_path_shape = s.starts_with('/')
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with("../")
        || is_windows_drive;
    if !has_path_shape {
        return false;
    }
    s.contains('.')
        || s.contains('-')
        || s.contains('\\')
        || s.chars().any(char::is_whitespace)
        || s.starts_with("/Users/")
        || s.starts_with("/home/")
        || s.starts_with("/tmp/")
        || s.starts_with("/var/")
        || s.starts_with("/etc/")
        || s.starts_with("/opt/")
        || s.starts_with("~/")
        || s.starts_with("./")
        || s.starts_with("../")
        || is_windows_drive
}

fn materialize_image_value(
    args: &serde_json::Value,
    data_dir: &Path,
    in_image_field: bool,
) -> std::result::Result<serde_json::Value, String> {
    use base64::Engine as _;
    use serde_json::Value;

    match args {
        Value::String(s) => {
            if in_image_field {
                let internal_url = if s.starts_with("/api/images/") {
                    Some(s.clone())
                } else {
                    resolve_internal_path_to_api_url(s, data_dir)?
                };
                if let Some(url) = internal_url {
                    let (bytes, _) = read_internal_image_url(&url, data_dir).map_err(|e| {
                        format!(
                            "Cannot read internal image reference {s}: {e}. \
                             Pass the /api/images/... reference unchanged; the host \
                             resolves it before extension dispatch (no curl / domain)."
                        )
                    })?;
                    return Ok(Value::String(
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    ));
                }
                if let Some(comma_pos) = s.find(";base64,") {
                    let data = &s[comma_pos + 8..];
                    if !data.is_empty() {
                        return Ok(Value::String(data.to_string()));
                    }
                }
                if looks_like_external_file_path(s) {
                    return Err(format!(
                        "Cannot pass external local file path '{s}' directly to extension image parameter: \
                         isolated extensions accept /api/images/... URLs (from neomind device get/history or session images), \
                         $NEOMIND_IMAGES_DIR/... paths, or base64 data. Use the device's /api/images/... URL, \
                         copy the file into $NEOMIND_IMAGES_DIR, or call the vision tool directly."
                    ));
                }
            }
            Ok(args.clone())
        }
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let nested_payload_key = in_image_field
                    && matches!(
                        k.to_ascii_lowercase().as_str(),
                        "data"
                            | "url"
                            | "uri"
                            | "src"
                            | "base64"
                            | "content"
                            | "value"
                            | "image_url"
                            | "path"
                            | "file_path"
                            | "source"
                    );
                let image_field = is_image_param_key(k) || nested_payload_key;
                let value = if image_field || v.is_object() || v.is_array() {
                    materialize_image_value(v, data_dir, image_field)?
                } else {
                    v.clone()
                };
                out.insert(k.clone(), value);
            }
            Ok(Value::Object(out))
        }
        Value::Array(items) => Ok(Value::Array(
            items
                .iter()
                .map(|v| materialize_image_value(v, data_dir, in_image_field))
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )),
        _ => Ok(args.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_detect_extension_jpeg() {
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];
        assert_eq!(detect_extension(&jpeg), "jpg");
    }

    #[test]
    fn test_detect_extension_png() {
        let png = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        assert_eq!(detect_extension(&png), "png");
    }

    #[test]
    fn test_detect_extension_gif() {
        let gif = [0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00];
        assert_eq!(detect_extension(&gif), "gif");
    }

    #[test]
    fn test_detect_extension_webp() {
        let mut webp = [0u8; 16];
        webp[0] = 0x52; // R
        webp[1] = 0x49; // I
        webp[2] = 0x46; // F
        webp[3] = 0x46; // F
        webp[8] = 0x57; // W
        webp[9] = 0x45; // E
        webp[10] = 0x42; // B
        webp[11] = 0x50; // P
        assert_eq!(detect_extension(&webp), "webp");
    }

    #[test]
    fn test_detect_extension_bmp() {
        let bmp = [0x42, 0x4D, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(detect_extension(&bmp), "bmp");
    }

    #[test]
    fn test_detect_extension_unknown() {
        let unknown = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
        assert_eq!(detect_extension(&unknown), "bin");
    }

    #[test]
    fn test_detect_extension_too_short() {
        let short = [0xFF, 0xD8];
        assert_eq!(detect_extension(&short), "bin");
    }

    #[test]
    fn test_validate_path_component_valid() {
        assert!(validate_path_component("device-001").is_ok());
        assert!(validate_path_component("temperature").is_ok());
        assert!(validate_path_component("image_metric").is_ok());
        assert!(validate_path_component("cam-01").is_ok());
    }

    #[test]
    fn test_validate_path_component_empty() {
        assert!(validate_path_component("").is_err());
    }

    #[test]
    fn test_validate_path_component_traversal() {
        assert!(validate_path_component("../etc").is_err());
        assert!(validate_path_component("..").is_err());
        assert!(validate_path_component("device/../etc").is_err());
    }

    #[test]
    fn test_validate_path_component_separators() {
        assert!(validate_path_component("device/001").is_err());
        assert!(validate_path_component("device\\001").is_err());
    }

    #[test]
    fn test_validate_path_component_null() {
        assert!(validate_path_component("device\x00").is_err());
    }

    #[test]
    fn test_validate_path_component_too_long() {
        let long = "a".repeat(256);
        assert!(validate_path_component(&long).is_err());
    }

    #[test]
    fn test_save_image_binary_jpeg() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        // JPEG header + minimal JPEG data
        let jpeg_bytes = [
            0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01,
        ];

        let url =
            save_image_binary("camera-001", "image", 1634567890000, &jpeg_bytes, data_dir).unwrap();

        // Filename embeds a content-derived UUID so the URL is not enumerable
        // by timestamp alone on public deployments: <ts>_<content_id>.<ext>
        let content_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, &jpeg_bytes);
        let expected = format!(
            "/api/images/camera-001/image/1634567890000_{}.jpg",
            content_id.simple()
        );
        assert_eq!(url, expected);

        // Verify file exists
        let file_path = data_dir.join(format!(
            "images/camera-001/image/1634567890000_{}.jpg",
            content_id.simple()
        ));
        assert!(file_path.exists());

        // Verify file contents
        let saved_bytes = std::fs::read(&file_path).unwrap();
        assert_eq!(saved_bytes, jpeg_bytes);
    }

    #[test]
    fn test_save_image_binary_png() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        // PNG header
        let png_bytes = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D,
        ];

        let url = save_image_binary(
            "sensor-02",
            "screenshot",
            1634567890001,
            &png_bytes,
            data_dir,
        )
        .unwrap();

        let content_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, &png_bytes);
        assert_eq!(
            url,
            format!(
                "/api/images/sensor-02/screenshot/1634567890001_{}.png",
                content_id.simple()
            )
        );

        let file_path = data_dir.join(format!(
            "images/sensor-02/screenshot/1634567890001_{}.png",
            content_id.simple()
        ));
        assert!(file_path.exists());
    }

    #[test]
    fn test_save_image_binary_invalid_device_id() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

        let result = save_image_binary("../etc", "image", 1634567890000, &jpeg_bytes, data_dir);
        assert!(result.is_err());
    }

    #[test]
    fn test_save_image_binary_invalid_metric() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

        let result = save_image_binary(
            "device-001",
            "metric/../etc",
            1634567890000,
            &jpeg_bytes,
            data_dir,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_save_image_binary_creates_directories() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

        save_image_binary(
            "new-device",
            "new-metric",
            1634567890000,
            &jpeg_bytes,
            data_dir,
        )
        .unwrap();

        let device_dir = data_dir.join("images/new-device");
        let metric_dir = device_dir.join("new-metric");
        assert!(device_dir.exists());
        assert!(metric_dir.exists());
    }

    #[test]
    fn test_read_internal_image_url_round_trip() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];
        let jpg_url = save_image_binary("cam-1", "image", 1000, &jpeg_bytes, data_dir).unwrap();
        let (bytes, mime) = read_internal_image_url(&jpg_url, data_dir).unwrap();
        assert_eq!(bytes, jpeg_bytes);
        assert_eq!(mime, "image/jpeg");

        let png_bytes = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
        let png_url = save_image_binary("cam-1", "image", 1001, &png_bytes, data_dir).unwrap();
        let (png_out, png_mime) = read_internal_image_url(&png_url, data_dir).unwrap();
        assert_eq!(png_out, png_bytes);
        assert_eq!(png_mime, "image/png");
    }

    /// Regression for v0.9.6 image-URL storage **corruption** under dense
    /// reporting.
    ///
    /// `save_image_binary` derived BOTH the temp file (`.tmp.<ts>`) and the
    /// target (`<ts>.<ext>`) from the timestamp alone. Both ingest adapters
    /// (`mqtt.rs` `now.timestamp()`, `webhook.rs`) pass a **second-granularity**
    /// timestamp, so frames arriving in the same second collide: concurrent
    /// `std::fs::write` to the shared temp path interleave/truncate each other's
    /// bytes, then each `rename`s onto the shared target — producing files that
    /// exist and look sized but decode as corrupt images. This races N writers
    /// on the SAME (device, metric, timestamp) and asserts every returned URL
    /// resolves to EXACTLY that writer's bytes, with no frame lost.
    #[test]
    fn test_save_image_binary_concurrent_same_timestamp_no_corruption() {
        use std::collections::HashSet;
        use std::sync::{Arc, Barrier, Mutex};
        use std::thread;

        let temp_dir = TempDir::new().unwrap();
        let data_dir = Arc::new(temp_dir.path().to_path_buf());

        const N: usize = 8;
        // Identical timestamp for every writer — emulates "same second" dense
        // reporting (mqtt/webhook both use second-granularity `now.timestamp()`).
        const TS: i64 = 1_700_000_000;

        // Each writer gets a distinct, self-checking JPEG: a fixed magic header
        // followed by that writer's index byte repeated. Interleaving/truncation
        // changes a fill byte and the readback won't equal the original.
        let payloads: Vec<Vec<u8>> = (0..N)
            .map(|i| {
                let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0]; // JPEG magic
                v.resize(4 + 8192, i as u8);
                v
            })
            .collect();
        let payloads = Arc::new(payloads);

        let barrier = Arc::new(Barrier::new(N));
        let results = Arc::new(Mutex::new(Vec::<(usize, String)>::with_capacity(N)));

        let handles: Vec<_> = (0..N)
            .map(|i| {
                let data_dir = Arc::clone(&data_dir);
                let payloads = Arc::clone(&payloads);
                let barrier = Arc::clone(&barrier);
                let results = Arc::clone(&results);
                thread::spawn(move || {
                    // Block until all writers are ready, then release together to
                    // maximize the window for interleaving on the shared temp file.
                    barrier.wait();
                    let url = save_image_binary("cam-1", "image", TS, &payloads[i], &data_dir)
                        .expect("save must succeed for every writer");
                    results.lock().unwrap().push((i, url));
                })
            })
            .collect();

        for h in handles {
            h.join().expect("writer thread panicked");
        }

        let results = results.lock().unwrap();
        assert_eq!(results.len(), N, "all {N} writers must complete");

        // (1) No corruption: every URL must read back EXACTLY its writer's bytes.
        for (i, url) in results.iter() {
            let (bytes, _mime) =
                read_internal_image_url(url, &data_dir).expect("file must be readable");
            assert_eq!(
                bytes, payloads[*i],
                "writer {} image corrupted (interleaved/truncated) at {}",
                i, url
            );
        }

        // (2) No frame loss: each writer must land a distinct file (no overwrite).
        let unique: HashSet<&str> = results.iter().map(|(_, u)| u.as_str()).collect();
        assert_eq!(
            unique.len(),
            N,
            "frames must not overwrite each other; URLs: {:?}",
            results
        );
    }

    /// Same root cause, serial symptom: saving the same (device, metric, ts)
    /// twice must keep BOTH frames. Pre-fix the second write overwrote the first
    /// (shared `<ts>.<ext>` target), silently dropping a frame.
    #[test]
    fn test_save_image_binary_same_timestamp_keeps_both() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();

        let a = [0xFF, 0xD8, 0xFF, 0xE0, 0xAA];
        let b = [0xFF, 0xD8, 0xFF, 0xE0, 0xBB];

        let url_a = save_image_binary("cam-1", "image", 1000, &a, data_dir).unwrap();
        let url_b = save_image_binary("cam-1", "image", 1000, &b, data_dir).unwrap();

        assert_ne!(url_a, url_b, "same-timestamp saves must get distinct URLs");
        let (ra, _) = read_internal_image_url(&url_a, data_dir).unwrap();
        let (rb, _) = read_internal_image_url(&url_b, data_dir).unwrap();
        assert_eq!(ra, a, "first frame must survive the second save");
        assert_eq!(rb, b);
    }

    /// Idempotency contract: saving the SAME frame (identical device/metric/ts/
    /// bytes) twice must resolve to the SAME URL. Ingest forks one metric to
    /// both storage and the event bus, so the same image is converted twice —
    /// both consumers must reference one file.
    #[test]
    fn test_save_image_binary_identical_bytes_is_idempotent() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let bytes = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];

        let url1 = save_image_binary("cam-1", "image", 7000, &bytes, data_dir).unwrap();
        let url2 = save_image_binary("cam-1", "image", 7000, &bytes, data_dir).unwrap();
        assert_eq!(
            url1, url2,
            "identical frame saved twice must resolve to the same URL"
        );

        // Exactly one file on disk for this frame (no duplicate).
        let files: Vec<_> = std::fs::read_dir(data_dir.join("images/cam-1/image"))
            .unwrap()
            .map(|e| e.unwrap())
            .collect();
        assert_eq!(files.len(), 1, "no duplicate file for an idempotent save");

        let (back, _) = read_internal_image_url(&url1, data_dir).unwrap();
        assert_eq!(back, bytes);
    }

    #[test]
    fn test_read_internal_image_url_not_found() {
        let temp_dir = TempDir::new().unwrap();
        let res = read_internal_image_url("/api/images/no-such/dev/m/1.jpg", temp_dir.path());
        assert!(matches!(res, Err(ImageStorageError::IoError(_))));
    }

    #[test]
    fn test_read_internal_image_url_bad_prefix() {
        let temp_dir = TempDir::new().unwrap();
        let res = read_internal_image_url("http://example.com/x.jpg", temp_dir.path());
        assert!(matches!(
            res,
            Err(ImageStorageError::InvalidPathComponent(_))
        ));
    }

    #[test]
    fn test_materialize_internal_image_refs_only_declared_image_keys() {
        use base64::Engine as _;
        use serde_json::json;

        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let png = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52,
        ];
        let images = data_dir.join("images").join("cam").join("frame");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("1.png"), png).unwrap();
        let path = "/api/images/cam/frame/1.png";

        let args = json!({
            "image": path,
            "url": path,
            "prompt": path,
            "notes": [path],
            "city": "Xiamen",
        });
        let out = materialize_internal_image_refs_in_value(&args, data_dir).unwrap();
        assert_eq!(out["city"], "Xiamen");
        assert_eq!(
            out["url"], path,
            "url is outbound-advertise, not base64 materialize"
        );
        assert_eq!(out["prompt"], path);
        assert_eq!(out["notes"][0], path);
        let got = out["image"].as_str().unwrap();
        assert!(!got.starts_with("/api/images/"), "image: {got}");
        assert!(!got.starts_with("data:"), "image: {got}");
        assert_eq!(
            base64::engine::general_purpose::STANDARD
                .decode(got)
                .unwrap(),
            png
        );
    }

    #[test]
    fn test_materialize_internal_image_refs_strips_data_uri_on_image_fields() {
        use serde_json::json;

        let args = json!({
            "image": "data:image/png;base64,abc123",
            "notes": "data:image/png;base64,leave-me",
        });
        let out = materialize_internal_image_refs_in_value(&args, TempDir::new().unwrap().path())
            .unwrap();
        assert_eq!(out["image"], "abc123");
        // Non-image keys keep a data-URI-shaped prose string untouched.
        assert_eq!(out["notes"], "data:image/png;base64,leave-me");
    }

    #[test]
    fn test_materialize_internal_image_refs_missing_fails_closed() {
        use serde_json::json;

        let temp_dir = TempDir::new().unwrap();
        let args = json!({ "image": "/api/images/missing/image/0.png" });
        let err = materialize_internal_image_refs_in_value(&args, temp_dir.path()).unwrap_err();
        assert!(
            err.contains("Cannot read internal image reference"),
            "got: {err}"
        );
    }

    #[test]
    fn test_materialize_internal_image_refs_accepts_images_dir_local_path_and_env_ref() {
        use base64::Engine as _;
        use serde_json::json;

        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let png = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52,
        ];
        let images_dir = data_dir.join("images");
        let nested = images_dir.join("cam").join("frame");
        std::fs::create_dir_all(&nested).unwrap();
        let img_file = nested.join("1.png");
        std::fs::write(&img_file, png).unwrap();
        let expected_b64 = base64::engine::general_purpose::STANDARD.encode(png);

        // 1. Absolute path under data_dir/images
        let out_abs =
            materialize_internal_image_refs_in_value(&json!({ "image": img_file }), data_dir)
                .unwrap();
        assert_eq!(out_abs["image"], expected_b64);

        // 2. $NEOMIND_IMAGES_DIR/... and ${NEOMIND_IMAGES_DIR}/...
        let out_env1 = materialize_internal_image_refs_in_value(
            &json!({ "image": "$NEOMIND_IMAGES_DIR/cam/frame/1.png" }),
            data_dir,
        )
        .unwrap();
        assert_eq!(out_env1["image"], expected_b64);
        let out_env2 = materialize_internal_image_refs_in_value(
            &json!({ "image": "${NEOMIND_IMAGES_DIR}/cam/frame/1.png" }),
            data_dir,
        )
        .unwrap();
        assert_eq!(out_env2["image"], expected_b64);

        // 3. Symlinked images directory pointing at data_dir/images (like /tmp/neomind-images-*)
        #[cfg(unix)]
        {
            let link_dir = data_dir.join("symlink-images");
            std::os::unix::fs::symlink(&images_dir, &link_dir).unwrap();
            let linked_file = link_dir.join("cam").join("frame").join("1.png");
            let out_sym = materialize_internal_image_refs_in_value(
                &json!({ "image": linked_file }),
                data_dir,
            )
            .unwrap();
            assert_eq!(out_sym["image"], expected_b64);
        }

        // 4. Raw JPEG base64 (`/9j/...`) must NOT be treated as an absolute local path
        let raw_jpeg_b64 = "/9j/4AAQSkZJRg==";
        let out_b64 =
            materialize_internal_image_refs_in_value(&json!({ "image": raw_jpeg_b64 }), data_dir)
                .unwrap();
        assert_eq!(out_b64["image"], raw_jpeg_b64);

        // 5. Path traversal under images_dir fails closed
        let traversal = images_dir.join("..").join("secret.txt");
        std::fs::write(data_dir.join("secret.txt"), b"TOPSECRET").unwrap();
        let err =
            materialize_internal_image_refs_in_value(&json!({ "image": traversal }), data_dir)
                .unwrap_err();
        assert!(err.contains("path traversal"), "got: {err}");

        // 6. Files outside data_dir/images are rejected with an actionable error (never read or forwarded as fake base64)
        let outside = data_dir.join("outside.png");
        std::fs::write(&outside, png).unwrap();
        let outside_err =
            materialize_internal_image_refs_in_value(&json!({ "image": outside }), data_dir)
                .unwrap_err();
        assert!(
            outside_err.contains("external local file path"),
            "got: {outside_err}"
        );
    }

    #[test]
    fn test_read_internal_image_url_rejects_traversal() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let secret = data_dir.join("secret.txt");
        std::fs::write(&secret, b"TOPSECRET").unwrap();
        for evil in [
            "/api/images/../../secret.txt",
            "/api/images/dev/../../../secret.txt",
            "/api/images/dev/m/../../../../secret.txt",
        ] {
            let res = read_internal_image_url(evil, data_dir);
            assert!(
                matches!(res, Err(ImageStorageError::InvalidPathComponent(_))),
                "{evil:?} should be rejected, got {res:?}"
            );
        }
    }

    #[test]
    fn test_read_internal_image_url_rejects_non_image() {
        // save_image_binary stores unrecognized magic as <ts>.bin; the reader
        // must refuse it (UnknownFileType) rather than return it as image/jpeg.
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let garbage = b"NOT_AN_IMAGE_plain_text_payload_here";
        let bin_url = save_image_binary("dev", "m", 1, garbage, data_dir).unwrap();
        assert!(bin_url.ends_with(".bin"), "expected .bin for non-image");
        let res = read_internal_image_url(&bin_url, data_dir);
        assert!(
            matches!(res, Err(ImageStorageError::UnknownFileType)),
            "non-image (.bin) content must be rejected, got {res:?}"
        );
    }

    #[test]
    fn test_read_internal_image_url_rejects_symlink_escape() {
        // A symlink planted under images/ pointing OUTSIDE must be refused by
        // the canonicalize + starts_with guard — even if the target is a valid
        // image (so the only reason for rejection is the escape).
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let jpeg_bytes = [0xFFu8, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];
        let secret = data_dir.join("secret.jpg");
        std::fs::write(&secret, jpeg_bytes).unwrap();
        let metric_dir = data_dir.join("images").join("dev").join("m");
        std::fs::create_dir_all(&metric_dir).unwrap();
        let link = metric_dir.join("evil.jpg");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&secret, &link).unwrap();
            let res = read_internal_image_url("/api/images/dev/m/evil.jpg", data_dir);
            assert!(
                matches!(res, Err(ImageStorageError::InvalidPathComponent(_))),
                "symlink escape must be rejected, got {res:?}"
            );
        }
        #[cfg(not(unix))]
        {
            let _ = (secret, link); // symlink test is unix-only
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_read_internal_image_url_rejects_dangling_symlink() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path();
        let metric_dir = data_dir.join("images").join("dev").join("m");
        std::fs::create_dir_all(&metric_dir).unwrap();
        let link = metric_dir.join("dangling.jpg");
        std::os::unix::fs::symlink(data_dir.join("does-not-exist.jpg"), &link).unwrap();

        let res = read_internal_image_url("/api/images/dev/m/dangling.jpg", data_dir);
        assert!(
            matches!(res, Err(ImageStorageError::InvalidPathComponent(_))),
            "dangling symlink must be rejected before S3 fallback, got {res:?}"
        );
    }

    #[test]
    fn test_resolve_internal_path_handles_relative_nonexistent_data_dir() {
        let cwd = std::env::current_dir().unwrap();
        let rel_data = Path::new("__nm_rel_nonexistent_data_for_s3_test");
        let abs_img = cwd
            .join(rel_data)
            .join("images")
            .join("cam1")
            .join("img")
            .join("1.png");
        let mapped = resolve_internal_path_to_api_url(&abs_img.to_string_lossy(), rel_data)
            .expect("should map cleanly");
        assert_eq!(mapped.as_deref(), Some("/api/images/cam1/img/1.png"));

        let traversal = cwd
            .join(rel_data)
            .join("images")
            .join("..")
            .join("secret.png");
        assert!(
            resolve_internal_path_to_api_url(&traversal.to_string_lossy(), rel_data).is_err(),
            "traversal touching relative non-existent images_dir must be rejected"
        );
    }

    #[test]
    fn test_save_image_binary_concurrent_safe() {
        let temp_dir = TempDir::new().unwrap();
        let data_dir = temp_dir.path().to_path_buf();

        let jpeg_bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];

        // Simulate concurrent writes to different devices/metrics
        let url1 =
            save_image_binary("device-001", "metric-a", 1000, &jpeg_bytes, &data_dir).unwrap();
        let url2 =
            save_image_binary("device-002", "metric-b", 1000, &jpeg_bytes, &data_dir).unwrap();
        let url3 =
            save_image_binary("device-001", "metric-c", 1001, &jpeg_bytes, &data_dir).unwrap();

        // All should succeed without conflicts. Same bytes → same content_id
        // segment; device/metric/ts differ so each URL is still distinct.
        let content_id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, &jpeg_bytes);
        let cid = content_id.simple();
        assert_eq!(
            url1,
            format!("/api/images/device-001/metric-a/1000_{cid}.jpg")
        );
        assert_eq!(
            url2,
            format!("/api/images/device-002/metric-b/1000_{cid}.jpg")
        );
        assert_eq!(
            url3,
            format!("/api/images/device-001/metric-c/1001_{cid}.jpg")
        );

        // Verify all files exist
        assert!(
            data_dir
                .join(format!("images/device-001/metric-a/1000_{cid}.jpg"))
                .exists()
        );
        assert!(
            data_dir
                .join(format!("images/device-002/metric-b/1000_{cid}.jpg"))
                .exists()
        );
        assert!(
            data_dir
                .join(format!("images/device-001/metric-c/1001_{cid}.jpg"))
                .exists()
        );
    }

    /// Regression: devices (e.g. NE301 cameras) emit standard-alphabet base64
    /// WITHOUT padding (len % 4 != 0, no `=`). The strict STANDARD engine
    /// rejects it ("Incorrect padding") and the URL_SAFE_NO_PAD fallback used
    /// the wrong alphabet — so the image was never converted to a URL and got
    /// stored as raw base64. Must now decode.
    #[test]
    fn test_try_decode_base64_image_unpadded_standard() {
        // FF D8 FF E0 = JPEG SOI + APP0 marker start.
        let bytes = [0xFF, 0xD8, 0xFF, 0xE0];
        use base64::Engine as _;
        let padded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let unpadded = padded.trim_end_matches('=');
        assert_ne!(
            unpadded.len() % 4,
            0,
            "test premise: unpadded length not a multiple of 4"
        );

        let data_url = format!("data:image/jpeg;base64,{}", unpadded);
        let decoded =
            try_decode_base64_image(&data_url).expect("unpadded standard base64 must decode");
        assert_eq!(decoded, bytes);
    }

    /// Regression: the magic-prefix fast-reject in try_decode_base64_image must
    /// whitelist EVERY format detect_extension accepts. The original gate listed
    /// only JPEG/PNG/GIF/WebP, so BMP ("BM" → base64 "Qk…") and TIFF ("II*\0" →
    /// "SUk…" / "MM\0*" → "TU0…") were rejected before detect_extension ever saw
    /// them — silently stored as raw base64 instead of a URL. No test fed
    /// BMP/TIFF base64 through this function, so the gap went unnoticed.
    #[test]
    fn test_try_decode_base64_image_bmp_tiff_prefixes() {
        use base64::Engine as _;
        // BMP magic "BM" + a few body bytes (len > 100 to clear the short-string gate).
        let bmp = {
            let mut v = vec![0x42, 0x4D];
            v.extend_from_slice(&[0u8; 120]);
            v
        };
        // TIFF little-endian "II*\0" + body.
        let tiff_le = {
            let mut v = vec![0x49, 0x49, 0x2A, 0x00];
            v.extend_from_slice(&[0u8; 120]);
            v
        };
        // TIFF big-endian "MM\0*" + body.
        let tiff_be = {
            let mut v = vec![0x4D, 0x4D, 0x00, 0x2A];
            v.extend_from_slice(&[0u8; 120]);
            v
        };
        for (label, bytes) in [("bmp", bmp), ("tiff-le", tiff_le), ("tiff-be", tiff_be)] {
            let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
            // Raw base64 (no data: prefix) — the path the prefix gate guards.
            let decoded = try_decode_base64_image(&encoded)
                .unwrap_or_else(|| panic!("{label}: prefix gate must not reject this format"));
            assert_eq!(decoded, bytes, "{label}: round-trip mismatch");
        }
    }

    /// Whitespace inside base64 (MIME folding) must not break decoding.
    #[test]
    fn test_try_decode_base64_image_whitespace_tolerant() {
        let bytes = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46];
        use base64::Engine as _;
        let folded = base64::engine::general_purpose::STANDARD
            .encode(bytes)
            .chars()
            .collect::<Vec<_>>()
            .chunks(4)
            .map(|c| c.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        let data_url = format!("data:image/jpeg;base64,{}", folded);
        let decoded = try_decode_base64_image(&data_url).expect("folded base64 must decode");
        assert_eq!(decoded, bytes);
    }

    /// Real-world regression: an NE301 camera payload whose `image_data` is an
    /// unpadded standard-alphabet data URL (1263 chars, len % 4 == 3). Before
    /// the fix this returned None and the image was stored as base64.
    #[test]
    fn test_try_decode_base64_image_ne301_unpadded_payload() {
        let ne301 = "data:image/jpeg;base64,/9j/2wBDAA0JCgsKCA0LCgsODg0PEyAVExISEyccHhcgLikxMC4pLSwzOko+MzZGNywtQFdBRkxOUlNSMj5aYVpQYEpRUk//2wBDAQ4ODhMREyYVFSZPNS01T09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT0//wAARCALQBQADASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDzmiiig6wooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiigAopKWkAUd6KKYGlCd0SkelSd+tQWrAxADtU2aDGS1FpKPTNHagQufWkopD6EmgBc80ZpKCaAFoyemaYzqByaia5RenJpDJ6CaptdEn5RUbTO3fFMfIy8ZFHVhUT3KDpzVIkk5JpKClAtNdk/dGKhaV2HJqOlpFKKQEk9TRRRQMSiloosAlLRRQAUUUUAFFFFAH//ZAAAA";
        // Sanity: this is the failing shape (unpadded, standard alphabet).
        let b64 = ne301.split(";base64,").nth(1).unwrap();
        assert_ne!(b64.len() % 4, 0, "premise: NE301 base64 is unpadded");
        let decoded = try_decode_base64_image(ne301).expect("NE301 payload must decode");
        assert_eq!(&decoded[..3], &[0xFF, 0xD8, 0xFF], "should be a JPEG");
    }

    #[test]
    fn test_materialize_internal_image_refs_rejects_external_paths_and_keeps_raw_jpeg_base64() {
        use base64::Engine as _;
        use serde_json::json;

        let dir = TempDir::new().unwrap();
        let data_dir = dir.path();
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let images = data_dir.join("images").join("9999").join("values.image");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("1.png"), png).unwrap();

        let err = materialize_internal_image_refs_in_value(
            &json!({ "image": "/Users/shenmingming/ocr-nameplate/test_plate.png" }),
            data_dir,
        )
        .expect_err("external local path must return actionable error");
        assert!(err.contains("/api/images/..."), "unexpected error: {err}");
        assert!(
            err.contains("NEOMIND_IMAGES_DIR"),
            "unexpected error: {err}"
        );

        let raw_jpeg_b64 = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAA";
        let kept =
            materialize_internal_image_refs_in_value(&json!({ "image": raw_jpeg_b64 }), data_dir)
                .expect("raw JPEG base64 must pass through untouched");
        assert_eq!(kept["image"], raw_jpeg_b64);

        let via_env = materialize_internal_image_refs_in_value(
            &json!({ "image": "$NEOMIND_IMAGES_DIR/9999/values.image/1.png" }),
            data_dir,
        )
        .expect("NEOMIND_IMAGES_DIR ref must resolve to raw base64");
        assert_eq!(
            via_env["image"].as_str().unwrap(),
            base64::engine::general_purpose::STANDARD.encode(png)
        );

        let via_data_env = materialize_internal_image_refs_in_value(
            &json!({ "image": "$NEOMIND_DATA_DIR/images/9999/values.image/1.png" }),
            data_dir,
        )
        .expect("NEOMIND_DATA_DIR/images ref must resolve to raw base64");
        assert_eq!(
            via_data_env["image"].as_str().unwrap(),
            base64::engine::general_purpose::STANDARD.encode(png)
        );

        let wrapped_jp2_b64 = "/0//UQABAQEAAAAAAAAAAAAAAAAAAAAA\nAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let kept_wrapped = materialize_internal_image_refs_in_value(
            &json!({ "image": wrapped_jp2_b64 }),
            data_dir,
        )
        .expect("wrapped raw base64 starting with '/' must pass through");
        assert_eq!(kept_wrapped["image"], wrapped_jp2_b64);

        for bad in [
            "file:///Users/alice/plate.png",
            "photos/test_plate.png",
            "test_plate.jpg",
            "$HOME/Desktop/plate.png",
        ] {
            let e = materialize_internal_image_refs_in_value(&json!({ "image": bad }), data_dir)
                .expect_err("external/relative path must return error");
            assert!(e.contains("external local file path"), "{bad}: {e}");
        }

        // Nested metadata keys like `filename: "plate.png"` inside `images` objects must NOT be treated as external image paths.
        let structured = materialize_internal_image_refs_in_value(
            &json!({
                "images": [{ "filename": "plate.png", "data": "/api/images/9999/values.image/1.png" }],
                "image": "HTTPS://example.com/a.jpg"
            }),
            data_dir,
        )
        .expect("nested metadata keys and uppercase HTTPS URLs must pass cleanly");
        assert_eq!(structured["images"][0]["filename"], "plate.png");
        assert_eq!(
            structured["images"][0]["data"].as_str().unwrap(),
            base64::engine::general_purpose::STANDARD.encode(png)
        );
        assert_eq!(structured["image"], "HTTPS://example.com/a.jpg");

        // Nested wrapper objects (`image_url.url`, `source.data`) materialize cleanly.
        let nested_wrapped = materialize_internal_image_refs_in_value(
            &json!({
                "images": [{ "image_url": { "url": "/api/images/9999/values.image/1.png" } }],
                "image": { "source": { "data": "/api/images/9999/values.image/1.png" } }
            }),
            data_dir,
        )
        .expect("nested image_url/source payloads must materialize");
        let b64_png = base64::engine::general_purpose::STANDARD.encode(png);
        assert_eq!(nested_wrapped["images"][0]["image_url"]["url"], b64_png);
        assert_eq!(nested_wrapped["image"]["source"]["data"], b64_png);

        // Nested `image.path` pointing outside internal images must still be rejected.
        let nested_ext_err = materialize_internal_image_refs_in_value(
            &json!({ "image": { "path": "/tmp/plate.png" } }),
            data_dir,
        )
        .expect_err("nested external image.path must be rejected");
        assert!(nested_ext_err.contains("external local file path"));

        // Non-ASCII UTF-8 hosts/paths immediately after http:// or file:// must not split a codepoint.
        let idn_http = materialize_internal_image_refs_in_value(
            &json!({ "image": "http://中文.com/a.jpg" }),
            data_dir,
        )
        .expect("UTF-8 HTTP URL must pass through");
        assert_eq!(idn_http["image"], "http://中文.com/a.jpg");

        let utf8_file_err = materialize_internal_image_refs_in_value(
            &json!({ "image": "file://中文/secret" }),
            data_dir,
        )
        .expect_err("UTF-8 file:// URL without image extension must be rejected");
        assert!(utf8_file_err.contains("external local file path"));

        assert!(!looks_like_base64_image(&format!(
            "{}Qk0=",
            " ".repeat(100)
        )));
        assert!(!looks_like_base64_image(
            "data:image/svg+xml,<svg>;base64,</svg>"
        ));
        assert!(looks_like_base64_image(" data:image/png;base64,AAAA"));
        assert!(!looks_like_base64_image("data:image/png;base64"));
        assert!(!looks_like_base64_image(&format!(
            "data:image/svg+xml;charset=utf-8,{}",
            "中".repeat(15)
        )));
        assert!(
            try_decode_base64_image("  data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==").is_some()
        );
        assert!(try_decode_base64_image("data:image/svg+xml,<svg>;base64,AAAA").is_none());
        assert!(looks_like_base64_image(&format!("_9j_{}", "A".repeat(100))));
    }
}

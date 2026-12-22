//! Static image file server for data/images/.
//!
//! Used by chat markdown rendering: the LLM writes `![alt](/api/images/...)`
//! and the browser fetches the image from this route.
//!
//! ## Path Formats
//!
//! Two layouts are stored and served under `<data_dir>/images/`:
//!
//! - Structured (device snapshot binary storage):
//!   ```text
//!   /api/images/<device_id>/<metric>/<timestamp>.<ext>
//!   ```
//!   e.g. `/api/images/camera-001/image/1634567890000.jpg`
//!
//! - Flat (tool outputs such as `image_edit` / image analyzers):
//!   ```text
//!   /api/images/<filename>
//!   ```
//!   e.g. `/api/images/550e8400-e29b-41d4-a716-446655440000.png`
//!
//!   The img-T1 rework regressed this layout (handler began requiring exactly
//!   three components); it is the original 201701d0 serving contract.

use axum::{
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

use crate::handlers::ServerState;

/// Allowed extensions (lowercase, no leading dot).
const ALLOWED_EXTS: &[&str] = &["png", "jpg", "jpeg", "webp", "gif", "bmp", "tiff", "bin"];

/// Handler for serving image files from the structured or flat path.
///
/// # Path Formats
///
/// ```text
/// /api/images/<filename>
/// /api/images/<device_id>/<metric>/<timestamp>.<ext>
/// ```
pub async fn get_image_handler(
    State(state): State<ServerState>,
    Path(path): Path<String>,
) -> Response {
    serve_image_request(&state.data_dir, &path).await
}

/// Validate raw HTTP `/api/images/<subpath>` layout and segment safety
/// without touching disk (shared by local and S3 fallback paths).
fn validate_served_image_subpath(
    subpath: &str,
) -> Result<(Vec<&str>, &str), (StatusCode, &'static str)> {
    // 1. Split path into components and validate structure. Both the flat
    //    tool-output layout (`<filename>`) and the structured snapshot layout
    //    (`<device_id>/<metric>/<filename>`) are accepted.
    let components: Vec<&str> = subpath.split('/').collect();

    match components.len() {
        1 | 3 => {}
        _ => {
            return Err((
                StatusCode::BAD_REQUEST,
                "invalid path format, expected: /api/images/<filename> or /api/images/device_id/metric/timestamp.ext",
            ));
        }
    }

    // 2. Validate path components to prevent traversal
    if components.len() == 3
        && (!is_safe_component(components[0]) || !is_safe_component(components[1]))
    {
        return Err((StatusCode::BAD_REQUEST, "invalid device_id or metric"));
    }

    let filename = components[components.len() - 1];
    if !is_safe_filename(filename) {
        return Err((StatusCode::BAD_REQUEST, "invalid filename"));
    }

    Ok((components, filename))
}

enum LocalImageLookup {
    Found(std::path::PathBuf),
    Missing(&'static str),
    Invalid(StatusCode, &'static str),
    Rejected,
}

fn is_bin_path(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bin"))
}

/// Resolve + validate a raw HTTP `/api/images/<subpath>` parameter (strict:
/// no whitespace trimming and no duplicate `/api/images/` prefix stripping),
/// distinguishing genuinely missing local files from security rejections so
/// rejected symlinks never fall through to S3.
fn lookup_served_image_subpath(data_dir: &std::path::Path, subpath: &str) -> LocalImageLookup {
    let (rel, _) = match validate_served_image_subpath(subpath) {
        Ok(v) => v,
        Err((status, msg)) => return LocalImageLookup::Invalid(status, msg),
    };

    // 3. Build file path: <images_dir>/[<device_id>/<metric>/]<filename>
    let images_dir = neomind_core::paths::images_dir_for(data_dir);
    let mut file_path = images_dir.clone();
    for component in rel {
        file_path = file_path.join(component);
    }

    // 4. Resolve canonical paths and verify the file is actually inside
    //    images_dir. This defeats symlinks: if `images_dir/...` is a
    //    symlink to `/etc/passwd`, canonicalize() resolves it and the
    //    starts_with check fails.
    let canon_images = match images_dir.canonicalize() {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return LocalImageLookup::Missing("images dir not present");
        }
        Err(_) => return LocalImageLookup::Rejected,
    };
    let canon_file = match file_path.canonicalize() {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A dangling symlink exists as a symlink entry and must be rejected
            // rather than falling through to S3.
            if std::fs::symlink_metadata(&file_path).is_ok_and(|m| m.file_type().is_symlink()) {
                tracing::warn!(
                    path = %subpath,
                    "rejected dangling symlink under images dir"
                );
                return LocalImageLookup::Rejected;
            }
            return LocalImageLookup::Missing("image not found");
        }
        Err(_) => return LocalImageLookup::Rejected,
    };
    if !canon_file.starts_with(&canon_images) {
        // Symlink escape attempt.
        tracing::warn!(
            path = %subpath,
            "rejected image path outside images dir"
        );
        return LocalImageLookup::Rejected;
    }
    if !canon_file.is_file() {
        return LocalImageLookup::Rejected;
    }
    if !canon_file
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(is_safe_filename)
    {
        tracing::warn!(
            path = %subpath,
            resolved = %canon_file.display(),
            "rejected image symlink target with disallowed filename or extension"
        );
        return LocalImageLookup::Rejected;
    }

    LocalImageLookup::Found(canon_file)
}

#[cfg(test)]
fn resolve_served_image_subpath(
    data_dir: &std::path::Path,
    subpath: &str,
) -> Result<std::path::PathBuf, (StatusCode, &'static str)> {
    match lookup_served_image_subpath(data_dir, subpath) {
        LocalImageLookup::Found(p) => Ok(p),
        LocalImageLookup::Missing(msg) => Err((StatusCode::NOT_FOUND, msg)),
        LocalImageLookup::Invalid(status, msg) => Err((status, msg)),
        LocalImageLookup::Rejected => Err((StatusCode::NOT_FOUND, "image not found")),
    }
}

/// Resolve + validate an `/api/images/` URL or sub-path to its canonical file path.
///
/// Accepts either a raw sub-path (`"abc.png"`, `"cam-001/image/123.jpg"`) or a
/// relative URL (`"/api/images/..."`). Verifies layout (1 or 3 segments),
/// safe path characters, allowed extensions, canonical directory containment,
/// and that the target exists on disk as a regular file.
#[cfg(test)]
pub(crate) fn resolve_served_image_path(
    data_dir: &std::path::Path,
    url_or_subpath: &str,
) -> Result<std::path::PathBuf, (StatusCode, &'static str)> {
    let trimmed = url_or_subpath.trim();
    let subpath = trimmed.strip_prefix("/api/images/").unwrap_or(trimmed);
    resolve_served_image_subpath(data_dir, subpath)
}

/// Return true if `url` is a safe `/api/images/...` renderable image URL whose
/// backing regular file exists under `<data_dir>/images/` (excluding `.bin`),
/// falling back to a synchronous S3 `HEAD` when genuinely missing locally.
#[cfg(test)]
pub(crate) fn is_served_image_present(data_dir: &std::path::Path, url: &str) -> bool {
    let trimmed = url.trim();
    let Some(subpath) = trimmed.strip_prefix("/api/images/") else {
        return false;
    };
    if trimmed.to_ascii_lowercase().ends_with(".bin") {
        return false;
    }
    match lookup_served_image_subpath(data_dir, subpath) {
        LocalImageLookup::Found(canon_file) => !is_bin_path(&canon_file),
        LocalImageLookup::Missing(_) => {
            validate_served_image_subpath(subpath).is_ok()
                && neomind_core::s3::head_object_sync_for_data_dir(data_dir, subpath)
        }
        LocalImageLookup::Invalid(_, _) | LocalImageLookup::Rejected => false,
    }
}

/// Async counterpart of `is_served_image_present` that never blocks Tokio
/// worker threads on local filesystem checks or S3 `HEAD` fallbacks.
pub(crate) async fn is_served_image_present_async(data_dir: &std::path::Path, url: &str) -> bool {
    let trimmed = url.trim();
    let Some(subpath) = trimmed.strip_prefix("/api/images/") else {
        return false;
    };
    if trimmed.to_ascii_lowercase().ends_with(".bin") {
        return false;
    }
    let data_dir_owned = data_dir.to_path_buf();
    let subpath_owned = subpath.to_string();
    let lookup = tokio::task::spawn_blocking(move || {
        lookup_served_image_subpath(&data_dir_owned, &subpath_owned)
    })
    .await;
    match lookup {
        Ok(LocalImageLookup::Found(canon_file)) => !is_bin_path(&canon_file),
        Ok(LocalImageLookup::Missing(_)) => {
            if validate_served_image_subpath(subpath).is_err() {
                return false;
            }
            let Some(client) = neomind_core::s3::active_client_for_data_dir(data_dir) else {
                return false;
            };
            matches!(client.head_object(subpath).await, Ok(true))
        }
        _ => false,
    }
}

/// Parse + validate an `/api/images/` sub-path, then serve the file (falling
/// back to S3 only when the local copy is genuinely missing, never on security
/// rejection).
///
/// Split from the HTTP handler so tests can exercise both path layouts
/// without constructing a full `ServerState`.
async fn serve_image_request(data_dir: &std::path::Path, path: &str) -> Response {
    enum ReadOutcome {
        Local(String, Vec<u8>),
        Missing(&'static str),
        Error(StatusCode, &'static str),
    }

    let data_dir_owned = data_dir.to_path_buf();
    let path_owned = path.to_string();
    let read_res = tokio::task::spawn_blocking(move || {
        match lookup_served_image_subpath(&data_dir_owned, &path_owned) {
            LocalImageLookup::Found(canon_file) => {
                let filename = canon_file
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                match std::fs::read(&canon_file) {
                    Ok(bytes) => ReadOutcome::Local(filename, bytes),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        ReadOutcome::Missing("image not found")
                    }
                    Err(_) => ReadOutcome::Error(StatusCode::NOT_FOUND, "image not found"),
                }
            }
            LocalImageLookup::Missing(msg) => ReadOutcome::Missing(msg),
            LocalImageLookup::Invalid(status, msg) => ReadOutcome::Error(status, msg),
            LocalImageLookup::Rejected => {
                ReadOutcome::Error(StatusCode::NOT_FOUND, "image not found")
            }
        }
    })
    .await;

    let (filename, bytes) = match read_res {
        Ok(ReadOutcome::Local(filename, bytes)) => (filename, bytes),
        Ok(ReadOutcome::Missing(msg)) => {
            let Ok((_, validated_name)) = validate_served_image_subpath(path) else {
                return (StatusCode::NOT_FOUND, msg).into_response();
            };
            let Some(client) = neomind_core::s3::active_client_for_data_dir(data_dir) else {
                return (StatusCode::NOT_FOUND, msg).into_response();
            };
            match client
                .get_object(
                    path,
                    neomind_devices::image_storage::MAX_INTERNAL_IMAGE_BYTES,
                )
                .await
            {
                Ok(Some((s3_bytes, _))) => (validated_name.to_string(), s3_bytes),
                Ok(None) => return (StatusCode::NOT_FOUND, "image not found").into_response(),
                Err(neomind_core::s3::S3Error::TooLarge(_)) => {
                    return (StatusCode::PAYLOAD_TOO_LARGE, "image too large").into_response();
                }
                Err(e) => {
                    tracing::warn!(
                        category = "storage",
                        path = %path,
                        error = %e,
                        "S3 image fetch failed"
                    );
                    return (StatusCode::BAD_GATEWAY, "upstream image fetch failed")
                        .into_response();
                }
            }
        }
        Ok(ReadOutcome::Error(status, msg)) => return (status, msg).into_response(),
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "read failed").into_response(),
    };

    // 6. Derive Content-Type from canonical file extension.
    let content_type = mime_from_ext(&filename);

    // 7. Build response with hardened cache and content headers.
    let mut resp = bytes.into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    resp.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=2592000, immutable"),
    );
    if content_type == "application/octet-stream" {
        resp.headers_mut().insert(
            header::CONTENT_DISPOSITION,
            HeaderValue::from_static("attachment"),
        );
    }
    resp
}

/// Validate that `component` is a safe path segment (device_id or metric).
fn is_safe_component(component: &str) -> bool {
    if component.is_empty() || component.starts_with('.') {
        return false;
    }
    // Reject any path separator or traversal token.
    if component.contains('/') || component.contains('\\') || component.contains("..") {
        return false;
    }
    if component.contains('\0') {
        return false;
    }
    // All chars must be in safe set: alphanumeric, dash, underscore, dot.
    if !component
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return false;
    }
    true
}

/// Validate that `name` is a safe single-segment filename.
fn is_safe_filename(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return false;
    }
    // Reject any path separator or traversal token.
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return false;
    }
    if name.contains('\0') {
        return false;
    }
    // Must have an allowed extension after a non-empty stem.
    let lower = name.to_ascii_lowercase();
    let Some((stem, ext)) = lower.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || !ALLOWED_EXTS.contains(&ext) {
        return false;
    }
    // All chars must be in safe set: alphanumeric, dash, underscore, dot.
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return false;
    }
    true
}

/// Map a filename extension to a MIME type. Falls back to JPEG.
fn mime_from_ext(name: &str) -> &'static str {
    let lower = name.to_ascii_lowercase();
    let ext = lower.rsplit('.').next().unwrap_or("");
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "tiff" => "image/tiff",
        "bin" => "application/octet-stream",
        _ => "image/jpeg",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_filenames_accepted() {
        assert!(is_safe_filename("abc123.png"));
        assert!(is_safe_filename("1634567890000.jpg"));
        assert!(is_safe_filename("image_edit_2026.webp"));
        assert!(is_safe_filename(
            "550e8400-e29b-41d4-a716-446655440000.jpeg"
        ));
    }

    #[test]
    fn path_traversal_rejected() {
        assert!(!is_safe_filename("../etc/passwd.png"));
        assert!(!is_safe_filename("a/b.png"));
        assert!(!is_safe_filename("a\\b.png"));
        assert!(!is_safe_filename(".hidden.png"));
        assert!(!is_safe_filename("foo..png")); // contains ".."
        assert!(!is_safe_filename("foo\x00.png")); // null byte
    }

    #[test]
    fn bad_extensions_rejected() {
        assert!(!is_safe_filename("foo.txt"));
        assert!(!is_safe_filename("foo")); // no extension
        assert!(!is_safe_filename("foo.exe"));
        assert!(!is_safe_filename("foo.PnG.exe"));
    }

    #[test]
    fn unsafe_chars_rejected() {
        assert!(!is_safe_filename("foo bar.png")); // space
        assert!(!is_safe_filename("foo+bar.png")); // plus
        assert!(!is_safe_filename("café.png")); // non-ascii
    }

    #[test]
    fn mime_mapping() {
        assert_eq!(mime_from_ext("x.png"), "image/png");
        assert_eq!(mime_from_ext("x.JPG"), "image/jpeg");
        assert_eq!(mime_from_ext("x.webp"), "image/webp");
        assert_eq!(mime_from_ext("x.unknown"), "image/jpeg");
    }

    #[test]
    fn safe_components_accepted() {
        assert!(is_safe_component("device-001"));
        assert!(is_safe_component("camera_01"));
        assert!(is_safe_component("temperature.sensor"));
        assert!(is_safe_component("metric-name"));
    }

    #[test]
    fn component_traversal_rejected() {
        assert!(!is_safe_component("../etc"));
        assert!(!is_safe_component("device/001"));
        assert!(!is_safe_component("device\\001"));
        assert!(!is_safe_component(".hidden"));
        assert!(!is_safe_component("foo..bar"));
        assert!(!is_safe_component("dev\x00ice"));
    }

    #[test]
    fn component_empty_rejected() {
        assert!(!is_safe_component(""));
    }

    #[test]
    fn component_unsafe_chars_rejected() {
        assert!(!is_safe_component("device 001")); // space
        assert!(!is_safe_component("device+001")); // plus
        assert!(!is_safe_component("caméra")); // non-ascii
    }

    /// Regression: `image_edit` returns `/api/images/<uuid>.<ext>` (flat,
    /// single segment) and embeds it in chat markdown — the img-T1 rework
    /// made the handler reject it with 400, breaking chat image rendering.
    #[tokio::test]
    async fn serves_flat_tool_output_layout() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("images")).unwrap();
        std::fs::write(dir.path().join("images").join("abc.png"), b"\x89PNG-fake").unwrap();

        let resp = serve_image_request(dir.path(), "abc.png").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        assert_eq!(&body[..], b"\x89PNG-fake");
    }

    #[tokio::test]
    async fn serves_structured_snapshot_layout() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("images").join("cam-001").join("image");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("123.jpg"), b"jpegdata").unwrap();

        let resp = serve_image_request(dir.path(), "cam-001/image/123.jpg").await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/jpeg"
        );
    }

    #[tokio::test]
    async fn rejects_two_segment_paths() {
        let dir = tempfile::tempdir().unwrap();
        let resp = serve_image_request(dir.path(), "a/b.png").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn rejects_traversal_component_in_structured_path() {
        let dir = tempfile::tempdir().unwrap();
        let resp = serve_image_request(dir.path(), "../secret/image/x.png").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let resp = serve_image_request(dir.path(), "cam-001/../x.png").await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn missing_flat_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("images")).unwrap();
        let resp = serve_image_request(dir.path(), "nope.png").await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn hardened_headers_and_bin_disposition() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("photo.png"), b"\x89PNG").unwrap();
        std::fs::write(images.join("raw.bin"), b"\x00\x01\x02").unwrap();

        let png_resp = serve_image_request(dir.path(), "photo.png").await;
        assert_eq!(png_resp.status(), StatusCode::OK);
        assert_eq!(
            png_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            png_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=2592000, immutable"
        );
        assert!(
            png_resp
                .headers()
                .get(header::CONTENT_DISPOSITION)
                .is_none()
        );

        let bin_resp = serve_image_request(dir.path(), "raw.bin").await;
        assert_eq!(bin_resp.status(), StatusCode::OK);
        assert_eq!(
            bin_resp.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/octet-stream"
        );
        assert_eq!(
            bin_resp.headers().get(header::CONTENT_DISPOSITION).unwrap(),
            "attachment"
        );
        assert_eq!(
            bin_resp
                .headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            bin_resp.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=2592000, immutable"
        );
    }

    #[test]
    fn resolve_and_is_served_image_present_validation() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        let structured = images.join("cam-001").join("image");
        std::fs::create_dir_all(&structured).unwrap();
        std::fs::write(images.join("flat.png"), b"png").unwrap();
        std::fs::write(structured.join("123.jpg"), b"jpg").unwrap();
        std::fs::write(images.join("frame.bin"), b"bin").unwrap();

        // Both flat and 3-segment paths resolve & pass presence checks
        assert!(resolve_served_image_path(dir.path(), "flat.png").is_ok());
        assert!(resolve_served_image_path(dir.path(), "/api/images/flat.png").is_ok());
        assert!(resolve_served_image_path(dir.path(), "/api/images/cam-001/image/123.jpg").is_ok());
        assert!(is_served_image_present(dir.path(), "/api/images/flat.png"));
        assert!(is_served_image_present(
            dir.path(),
            "/api/images/cam-001/image/123.jpg"
        ));

        // Missing file, 2-segment path, traversal, and .bin are rejected by is_served_image_present
        assert!(!is_served_image_present(dir.path(), "/api/images/nope.png"));
        assert!(!is_served_image_present(dir.path(), "/api/images/a/b.png"));
        assert!(!is_served_image_present(
            dir.path(),
            "/api/images/../secret.png"
        ));
        assert!(!is_served_image_present(
            dir.path(),
            "/api/images/frame.bin"
        ));
        assert!(!is_served_image_present(dir.path(), "flat.png"));

        // Extensionless "bin" must not pass is_safe_filename or is_served_image_present.
        std::fs::write(images.join("bin"), b"raw").unwrap();
        assert!(!is_served_image_present(dir.path(), "/api/images/bin"));

        // Internal symlink link.png -> frame.bin or secret.json must NOT pass checks or be served.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(images.join("frame.bin"), images.join("link.png")).unwrap();
            assert!(!is_served_image_present(dir.path(), "/api/images/link.png"));
            std::fs::write(images.join("secret.json"), b"{\"secret\":1}").unwrap();
            std::os::unix::fs::symlink(images.join("secret.json"), images.join("leak.png"))
                .unwrap();
            assert!(!is_served_image_present(dir.path(), "/api/images/leak.png"));
            assert!(resolve_served_image_path(dir.path(), "/api/images/leak.png").is_err());
        }
    }

    #[tokio::test]
    async fn serve_image_request_rejects_trailing_space_and_duplicate_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir_all(&images).unwrap();
        std::fs::write(images.join("raw.bin"), b"raw-bytes").unwrap();
        std::fs::write(images.join("photo.png"), b"png-bytes").unwrap();

        assert_eq!(
            serve_image_request(dir.path(), "raw.bin ").await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            serve_image_request(dir.path(), "photo.png ").await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            serve_image_request(dir.path(), "/api/images/photo.png")
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[cfg(unix)]
    #[test]
    fn lookup_separates_missing_files_from_rejected_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("images");
        std::fs::create_dir_all(&images).unwrap();

        let outside = dir.path().join("outside.png");
        std::fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, images.join("escape.png")).unwrap();

        std::fs::write(images.join("secret.json"), b"{}").unwrap();
        std::os::unix::fs::symlink(images.join("secret.json"), images.join("badext.png")).unwrap();

        std::os::unix::fs::symlink(dir.path().join("gone.png"), images.join("dangling.png"))
            .unwrap();

        assert!(matches!(
            lookup_served_image_subpath(dir.path(), "genuinely-missing.png"),
            LocalImageLookup::Missing(_)
        ));
        assert!(matches!(
            lookup_served_image_subpath(dir.path(), "escape.png"),
            LocalImageLookup::Rejected
        ));
        assert!(matches!(
            lookup_served_image_subpath(dir.path(), "badext.png"),
            LocalImageLookup::Rejected
        ));
        assert!(matches!(
            lookup_served_image_subpath(dir.path(), "dangling.png"),
            LocalImageLookup::Rejected
        ));
    }
}

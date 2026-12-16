//! Read-only workspace file preview and download endpoints for Chat attachments.
//!
//! Strictly reuses [`PathValidator`] (`data_dir` + `NEOMIND_ALLOWED_WRITE_DIRS`
//! allowlist and read-side secret denylist) PLUS an internal NeoMind database /
//! credential denylist (`*.redb`, `encryption_key`, `tls/`, `certs/`, `memory/`)
//! on both lexical and canonicalized paths.

use std::io::Read;
use std::path::{Component, Path, PathBuf};

use axum::{
    extract::{Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use neomind_agent::toolkit::error::ToolError;
use neomind_agent::toolkit::path_validator::PathValidator;
use serde::{Deserialize, Serialize};

use super::{
    ServerState,
    common::{HandlerResult, ok},
};
use crate::models::ErrorResponse;

/// Maximum bytes read into JSON preview responses (256 KB).
pub const MAX_PREVIEW_BYTES: usize = 256 * 1024;

/// Maximum bytes allowed for direct file downloads (10 MB).
pub const MAX_DOWNLOAD_BYTES: u64 = 10 * 1024 * 1024;

const FORBIDDEN_INTERNAL_EXTENSIONS: &[&str] = &[
    "redb", "db", "sqlite", "sqlite3", "wal", "shm", "der", "key", "pem", "p12", "pfx", "jks",
    "keystore", "kdbx",
];

const FORBIDDEN_INTERNAL_NAMES: &[&str] = &[
    ".jwt_secret",
    "encryption_key",
    "jwt_secret",
    "secret_key",
    "master_key",
];

const FORBIDDEN_INTERNAL_DIRS: &[&str] = &[
    "tls",
    "certs",
    "memory",
    "logs",
    "backups",
    "upgrade",
    "llama-server",
    "extensions",
];

#[derive(Debug, Clone)]
pub(crate) struct ResolvedWorkspaceFile {
    pub absolute_path: PathBuf,
    pub display_path: String,
    pub file_name: String,
    pub extension: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ChatFileQuery {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ChatFilePreviewResponse {
    pub path: String,
    pub file_name: String,
    pub extension: Option<String>,
    pub language: Option<String>,
    pub mime_type: String,
    pub size: u64,
    pub mtime_ms: i64,
    pub line_count: Option<usize>,
    pub is_binary: bool,
    pub truncated: bool,
    pub max_preview_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

fn map_tool_error(err: ToolError) -> ErrorResponse {
    match err {
        ToolError::InvalidArguments(msg) => ErrorResponse::bad_request(msg),
        ToolError::PermissionDenied(msg) => ErrorResponse::forbidden(msg),
        other => ErrorResponse::bad_request(other.to_string()),
    }
}

fn is_forbidden_internal_file(base_dir: &Path, candidate: &Path) -> bool {
    if let Some(name) = candidate.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_INTERNAL_NAMES.contains(&lower.as_str()) {
            return true;
        }
    }

    if let Some(ext) = candidate.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if FORBIDDEN_INTERNAL_EXTENSIONS.contains(&lower.as_str()) {
            return true;
        }
    }

    if let Ok(rel) = candidate.strip_prefix(base_dir)
        && let Some(Component::Normal(first)) =
            rel.components().find(|c| !matches!(c, Component::CurDir))
    {
        let dir_lower = first.to_string_lossy().to_ascii_lowercase();
        if FORBIDDEN_INTERNAL_DIRS.contains(&dir_lower.as_str()) {
            return true;
        }
    }

    false
}

/// Resolve and authorize a workspace file path for read-only preview or download.
pub(crate) fn resolve_safe_preview_path(
    data_dir: &Path,
    raw_path: &str,
) -> Result<ResolvedWorkspaceFile, ErrorResponse> {
    let validator = PathValidator::new(data_dir.to_path_buf());

    // 1. Strict workspace allowlist (data_dir + NEOMIND_ALLOWED_WRITE_DIRS),
    //    permitting existing workspace image files while still rejecting
    //    traversal, symlink escapes, binary executables, and secret names.
    let resolved = validator
        .resolve_workspace_read_path(raw_path)
        .map_err(map_tool_error)?;

    // 2. Read-side sensitive path/key/credential denylist (lexical + canonical).
    validator
        .validate_resolved_read_path(&resolved)
        .map_err(map_tool_error)?;

    // 3. Internal NeoMind database / secret denylist on lexical path.
    if is_forbidden_internal_file(data_dir, &resolved) {
        return Err(ErrorResponse::forbidden(
            "Access to internal platform data or secret files is not allowed",
        ));
    }

    // 4. Verify existence and regular file type.
    let meta = std::fs::metadata(&resolved).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ErrorResponse::not_found(format!("File '{}'", raw_path.trim()))
        } else {
            ErrorResponse::bad_request(format!("Unable to access file: {}", e))
        }
    })?;
    if !meta.is_file() {
        return Err(ErrorResponse::bad_request("Path is not a regular file"));
    }

    // 5. Canonicalize and re-check internal denylist against canonical data_dir
    //    (defeats symlink escapes inside data_dir).
    let canonical = std::fs::canonicalize(&resolved).map_err(|e| {
        ErrorResponse::bad_request(format!("Unable to resolve canonical path: {}", e))
    })?;
    let canonical_data_dir = std::fs::canonicalize(data_dir).ok();
    if is_forbidden_internal_file(data_dir, &canonical)
        || canonical_data_dir
            .as_deref()
            .is_some_and(|cdd| is_forbidden_internal_file(cdd, &canonical))
    {
        return Err(ErrorResponse::forbidden(
            "Access to internal platform data or secret files is not allowed",
        ));
    }

    // 6. Derive canonical display path (relative to data_dir when inside it).
    let rel_from_canon = canonical_data_dir
        .as_deref()
        .and_then(|cdd| canonical.strip_prefix(cdd).ok());
    let rel_from_lexical = resolved.strip_prefix(data_dir).ok();
    let display_path = if let Some(rel) = rel_from_canon.or(rel_from_lexical) {
        rel.to_string_lossy().replace('\\', "/")
    } else {
        canonical.display().to_string()
    };

    let file_name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| display_path.clone());

    let extension = canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());

    Ok(ResolvedWorkspaceFile {
        absolute_path: canonical,
        display_path,
        file_name,
        extension,
    })
}

pub(crate) fn detect_language(file_name: &str, ext: Option<&str>) -> Option<&'static str> {
    if file_name.eq_ignore_ascii_case("dockerfile") {
        return Some("dockerfile");
    }
    if file_name.eq_ignore_ascii_case("makefile") {
        return Some("makefile");
    }
    match ext? {
        "md" | "markdown" => Some("markdown"),
        "json" | "jsonc" => Some("json"),
        "toml" => Some("toml"),
        "yaml" | "yml" => Some("yaml"),
        "rs" => Some("rust"),
        "ts" | "tsx" => Some("typescript"),
        "js" | "jsx" | "mjs" | "cjs" => Some("javascript"),
        "py" => Some("python"),
        "sh" | "bash" | "zsh" => Some("bash"),
        "html" | "htm" => Some("html"),
        "css" | "scss" => Some("css"),
        "xml" | "svg" => Some("xml"),
        "sql" => Some("sql"),
        "csv" => Some("csv"),
        "ini" | "conf" | "cfg" => Some("ini"),
        "txt" | "log" => Some("plaintext"),
        _ => None,
    }
}

fn detect_mime_type(ext: Option<&str>, is_binary: bool) -> &'static str {
    if is_binary {
        return match ext {
            Some("png") => "image/png",
            Some("jpg") | Some("jpeg") => "image/jpeg",
            Some("gif") => "image/gif",
            Some("webp") => "image/webp",
            Some("pdf") => "application/pdf",
            Some("zip") => "application/zip",
            _ => "application/octet-stream",
        };
    }
    match ext {
        Some("md") | Some("markdown") => "text/markdown; charset=utf-8",
        Some("json") | Some("jsonc") => "application/json; charset=utf-8",
        Some("toml") => "application/toml; charset=utf-8",
        Some("yaml") | Some("yml") => "application/yaml; charset=utf-8",
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("css") | Some("scss") => "text/css; charset=utf-8",
        Some("js") | Some("mjs") | Some("cjs") => "text/javascript; charset=utf-8",
        Some("ts") | Some("tsx") => "text/typescript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("xml") => "application/xml; charset=utf-8",
        Some("csv") => "text/csv; charset=utf-8",
        _ => "text/plain; charset=utf-8",
    }
}

/// Decode preview bytes as UTF-8, trimming an incomplete trailing multi-byte
/// sequence when the 256 KB boundary cut through a character.
fn decode_preview_bytes(mut bytes: Vec<u8>, truncated: bool) -> (Option<String>, bool) {
    let probe_len = bytes.len().min(8192);
    if bytes[..probe_len].contains(&0) {
        return (None, true);
    }

    match std::str::from_utf8(&bytes) {
        Ok(s) => (Some(s.to_string()), false),
        Err(err) if truncated && err.error_len().is_none() => {
            bytes.truncate(err.valid_up_to());
            match String::from_utf8(bytes) {
                Ok(s) => (Some(s), false),
                Err(_) => (None, true),
            }
        }
        Err(_) => (None, true),
    }
}

pub(crate) fn metadata_mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn build_content_disposition(file_name: &str) -> String {
    let clean: String = file_name
        .chars()
        .filter(|c| !matches!(c, '\r' | '\n' | '"' | '\\'))
        .collect();
    let clean = if clean.trim().is_empty() {
        "file".to_string()
    } else {
        clean
    };
    let ascii_fallback: String = clean
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded: String = clean
        .as_bytes()
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
                (b as char).to_string()
            } else {
                format!("%{:02X}", b)
            }
        })
        .collect();
    format!(
        "attachment; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback, encoded
    )
}

/// Read-only preview of a workspace file touched by `file_write` / `file_edit`.
/// `GET /api/chat-files/preview?path=...`
#[utoipa::path(
    get,
    path = "/api/chat-files/preview",
    tag = "sessions",
    params(
        ("path" = String, Query, description = "Workspace file path relative to data_dir or inside NEOMIND_ALLOWED_WRITE_DIRS")
    ),
    responses(
        (status = 200, description = "Workspace file metadata and text preview"),
        (status = 403, description = "Admin role required or path is restricted"),
        (status = 404, description = "File not found"),
    )
)]
pub async fn preview_chat_file_handler(
    State(state): State<ServerState>,
    Query(query): Query<ChatFileQuery>,
) -> HandlerResult<ChatFilePreviewResponse> {
    let data_dir = state.data_dir.clone();
    let raw_path = query.path;

    let (resolved, size, mtime_ms, buf, truncated) = tokio::task::spawn_blocking(move || {
        let resolved = resolve_safe_preview_path(&data_dir, &raw_path)?;
        let file = std::fs::File::open(&resolved.absolute_path)
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to open file: {}", e)))?;
        let meta = file
            .metadata()
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to stat file: {}", e)))?;
        if !meta.is_file() {
            return Err(ErrorResponse::bad_request("Path is not a regular file"));
        }
        let size = meta.len();
        let mtime_ms = metadata_mtime_ms(&meta);

        let mut buf = Vec::with_capacity(size.min(MAX_PREVIEW_BYTES as u64 + 1) as usize);
        file.take((MAX_PREVIEW_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to read file: {}", e)))?;

        let truncated = buf.len() > MAX_PREVIEW_BYTES;
        if truncated {
            buf.truncate(MAX_PREVIEW_BYTES);
        }
        Ok::<_, ErrorResponse>((resolved, size, mtime_ms, buf, truncated))
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("File preview task failed: {}", e)))??;

    let (content, is_binary) = decode_preview_bytes(buf, truncated);
    let line_count = content
        .as_deref()
        .map(|s| if s.is_empty() { 0 } else { s.lines().count() });
    let language = if is_binary {
        None
    } else {
        detect_language(&resolved.file_name, resolved.extension.as_deref()).map(str::to_string)
    };
    let mime_type = detect_mime_type(resolved.extension.as_deref(), is_binary).to_string();

    ok(ChatFilePreviewResponse {
        path: resolved.display_path,
        file_name: resolved.file_name,
        extension: resolved.extension,
        language,
        mime_type,
        size,
        mtime_ms,
        line_count,
        is_binary,
        truncated,
        max_preview_bytes: MAX_PREVIEW_BYTES,
        content,
    })
}

/// Download a workspace file touched by `file_write` / `file_edit`.
/// `GET /api/chat-files/download?path=...`
#[utoipa::path(
    get,
    path = "/api/chat-files/download",
    tag = "sessions",
    params(
        ("path" = String, Query, description = "Workspace file path relative to data_dir or inside NEOMIND_ALLOWED_WRITE_DIRS")
    ),
    responses(
        (status = 200, description = "Workspace file binary stream"),
        (status = 403, description = "Admin role required or path is restricted"),
        (status = 404, description = "File not found"),
    )
)]
pub async fn download_chat_file_handler(
    State(state): State<ServerState>,
    Query(query): Query<ChatFileQuery>,
) -> Result<Response, ErrorResponse> {
    let data_dir = state.data_dir.clone();
    let raw_path = query.path;

    let (file_name, bytes) = tokio::task::spawn_blocking(move || {
        let resolved = resolve_safe_preview_path(&data_dir, &raw_path)?;
        let file = std::fs::File::open(&resolved.absolute_path)
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to open file: {}", e)))?;
        let meta = file
            .metadata()
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to stat file: {}", e)))?;
        if !meta.is_file() {
            return Err(ErrorResponse::bad_request("Path is not a regular file"));
        }
        if meta.len() > MAX_DOWNLOAD_BYTES {
            return Err(ErrorResponse::bad_request(
                "File exceeds maximum download size (10 MB)",
            ));
        }
        let mut bytes = Vec::with_capacity(meta.len().min(MAX_DOWNLOAD_BYTES) as usize);
        file.take(MAX_DOWNLOAD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| ErrorResponse::bad_request(format!("Failed to read file: {}", e)))?;
        if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
            return Err(ErrorResponse::bad_request(
                "File exceeds maximum download size (10 MB)",
            ));
        }
        Ok::<_, ErrorResponse>((resolved.file_name, bytes))
    })
    .await
    .map_err(|e| ErrorResponse::internal(format!("File download task failed: {}", e)))??;

    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (
                header::CONTENT_DISPOSITION,
                build_content_disposition(&file_name),
            ),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_reads_utf8_text_and_detects_language() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(data_dir.join("widgets")).unwrap();
        std::fs::write(
            data_dir.join("widgets/manifest.json"),
            "{\n  \"name\": \"clock\"\n}\n",
        )
        .unwrap();

        let mut state = ServerState::new_for_testing().await;
        state.data_dir = data_dir;
        let res = preview_chat_file_handler(
            State(state),
            Query(ChatFileQuery {
                path: "widgets/manifest.json".to_string(),
            }),
        )
        .await
        .unwrap();

        let body = res.0.data.unwrap();
        assert_eq!(body.path, "widgets/manifest.json");
        assert_eq!(body.file_name, "manifest.json");
        assert_eq!(body.extension.as_deref(), Some("json"));
        assert_eq!(body.language.as_deref(), Some("json"));
        assert!(!body.is_binary);
        assert!(!body.truncated);
        assert_eq!(body.line_count, Some(3));
        assert!(body.content.unwrap().contains("\"clock\""));
    }

    #[tokio::test]
    async fn preview_truncates_large_cjk_utf8_without_corrupting_boundary() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        // 3-byte UTF-8 char '中' repeated to straddle MAX_PREVIEW_BYTES cleanly:
        // prepend 1 ASCII byte so every 3-byte char starts at 1 mod 3, making
        // MAX_PREVIEW_BYTES (262144 = 1 mod 3) split right inside a char!
        let mut content = String::from("a");
        while content.len() <= MAX_PREVIEW_BYTES + 64 {
            content.push('中');
        }
        std::fs::write(data_dir.join("report.md"), &content).unwrap();

        let mut state = ServerState::new_for_testing().await;
        state.data_dir = data_dir;
        let res = preview_chat_file_handler(
            State(state),
            Query(ChatFileQuery {
                path: "report.md".to_string(),
            }),
        )
        .await
        .unwrap();

        let body = res.0.data.unwrap();
        assert!(body.truncated);
        assert!(!body.is_binary);
        assert_eq!(body.language.as_deref(), Some("markdown"));
        let preview = body.content.expect("UTF-8 preview must succeed");
        assert!(preview.len() <= MAX_PREVIEW_BYTES);
        assert!(preview.ends_with('中'));
    }

    #[tokio::test]
    async fn preview_marks_binary_files_without_returning_content() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::write(data_dir.join("blob.bin"), b"\x89PNG\r\n\x1a\n\x00\x01\x02").unwrap();

        let mut state = ServerState::new_for_testing().await;
        state.data_dir = data_dir;
        let res = preview_chat_file_handler(
            State(state),
            Query(ChatFileQuery {
                path: "blob.bin".to_string(),
            }),
        )
        .await
        .unwrap();

        let body = res.0.data.unwrap();
        assert!(body.is_binary);
        assert!(body.content.is_none());
        assert_eq!(body.line_count, None);
    }

    #[test]
    fn resolve_safe_preview_path_rejects_sensitive_and_escape_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(data_dir.join("memory")).unwrap();
        std::fs::create_dir_all(data_dir.join("tls")).unwrap();
        std::fs::create_dir_all(data_dir.join("logs")).unwrap();
        std::fs::write(data_dir.join("logs/neomind.log"), "secret log").unwrap();
        std::fs::write(data_dir.join("encryption_key"), "secret").unwrap();
        std::fs::write(data_dir.join(".jwt_secret"), "jwt").unwrap();
        std::fs::write(data_dir.join("users.redb"), "db").unwrap();
        std::fs::write(data_dir.join(".env"), "TOKEN=1").unwrap();
        std::fs::write(data_dir.join(".env.local"), "TOKEN=2").unwrap();
        std::fs::write(data_dir.join("memory/USER.md"), "mem").unwrap();
        std::fs::write(data_dir.join("tls/server.key"), "key").unwrap();

        for blocked in [
            "encryption_key",
            ".jwt_secret",
            "users.redb",
            ".env",
            ".env.local",
            "memory/USER.md",
            "tls/server.key",
            "./tls/missing.crt",
            "logs/neomind.log",
            "../outside.txt",
        ] {
            let err = resolve_safe_preview_path(&data_dir, blocked)
                .expect_err(&format!("must reject {blocked}"));
            assert_eq!(
                err.status,
                StatusCode::FORBIDDEN,
                "expected 403 for {blocked}, got {:?}",
                err
            );
        }

        #[cfg(unix)]
        {
            let outside = tempfile::NamedTempFile::new().unwrap();
            std::fs::write(outside.path(), "outside").unwrap();
            let link_path = data_dir.join("escape_link.txt");
            std::os::unix::fs::symlink(outside.path(), &link_path).unwrap();
            let err = resolve_safe_preview_path(&data_dir, "escape_link.txt")
                .expect_err("must reject symlink outside data_dir");
            assert_eq!(err.status, StatusCode::FORBIDDEN);
        }
    }

    #[test]
    fn resolve_safe_preview_path_handles_missing_and_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(data_dir.join("sub")).unwrap();

        let missing = resolve_safe_preview_path(&data_dir, "missing.txt").unwrap_err();
        assert_eq!(missing.status, StatusCode::NOT_FOUND);

        let dir_err = resolve_safe_preview_path(&data_dir, "sub").unwrap_err();
        assert_eq!(dir_err.status, StatusCode::BAD_REQUEST);
    }

    #[test]
    fn content_disposition_sanitizes_quotes_and_encodes_utf8() {
        let ascii = build_content_disposition("report-1.md");
        assert!(ascii.contains("filename=\"report-1.md\""));
        assert!(ascii.contains("filename*=UTF-8''report-1.md"));

        let quoted = build_content_disposition("a\"b\r\nc.txt");
        assert!(!quoted.contains('\r'));
        assert!(!quoted.contains('\n'));
        assert!(quoted.contains("filename=\"abc.txt\""));

        let zh = build_content_disposition("日报.md");
        assert!(zh.contains("filename=\"__.md\""));
        assert!(zh.contains("filename*=UTF-8''%E6%97%A5%E6%8A%A5.md"));
    }

    #[tokio::test]
    async fn download_streams_file_bytes_with_safe_headers() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::write(data_dir.join("hello.txt"), b"hello neomind").unwrap();

        let mut state = ServerState::new_for_testing().await;
        state.data_dir = data_dir;

        let resp = download_chat_file_handler(
            State(state),
            Query(ChatFileQuery {
                path: "hello.txt".to_string(),
            }),
        )
        .await
        .unwrap();

        assert_eq!(resp.status(), StatusCode::OK);
        let headers = resp.headers();
        assert_eq!(
            headers.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(),
            "nosniff"
        );
        assert!(
            headers
                .get(header::CONTENT_DISPOSITION)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("attachment; filename=\"hello.txt\"")
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(bytes.as_ref(), b"hello neomind");
    }
}

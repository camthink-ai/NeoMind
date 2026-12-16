//! File write tool for creating or overwriting files within allowed directories.

use async_trait::async_trait;
use serde_json::Value;
use std::path::PathBuf;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::path_validator::{MAX_CONTENT_SIZE, PathValidator};
use super::tool::{Tool, ToolOutput, object_schema};

/// File write tool — creates or overwrites files within allowed directories.
pub struct FileWriteTool {
    validator: PathValidator,
}

impl FileWriteTool {
    /// Create a new file write tool with the given data directory.
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            validator: PathValidator::new(data_dir),
        }
    }
}

#[async_trait]
impl Tool for FileWriteTool {
    fn name(&self) -> &str {
        "file_write"
    }

    fn description(&self) -> &str {
        "Create/overwrite a file (JSON/TOML validated). Prefer file_edit for edits, memory for cross-run notes."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "path": {
                    "type": "string",
                    "description": "File path."
                },
                "content": {
                    "type": "string",
                    "description": "Full file content."
                },
                "expected": {
                    "type": "object",
                    "description": "Optional {mtime_ms, size} from file_read.",
                    "properties": { "mtime_ms": {"type": "integer"}, "size": {"type": "integer"} }
                },
                "create_dirs": {
                    "type": "boolean",
                    "description": "Create parent dirs (default true)."
                }
            }),
            vec!["path".to_string(), "content".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("path is required".into()))?;

        let content = args["content"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("content is required".into()))?;

        let create_dirs = args["create_dirs"].as_bool().unwrap_or(true);

        // Check content size limit
        if content.len() > MAX_CONTENT_SIZE {
            return Err(ToolError::InvalidArguments(format!(
                "Content too large: {} bytes (max {} bytes / {} MB)",
                content.len(),
                MAX_CONTENT_SIZE,
                MAX_CONTENT_SIZE / 1024 / 1024
            )));
        }

        // Validate and resolve path
        let resolved = self.validator.resolve_path(path_str)?;

        // Create parent directories if needed
        if create_dirs && let Some(parent) = resolved.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                ToolError::Execution(format!(
                    "Failed to create directories '{}': {}",
                    parent.display(),
                    e
                ))
            })?;
        }

        // Opt-in freshness guard (see file_read): refuse to touch a file
        // that changed since the caller's last snapshot.
        if let Err(stale) = super::file_read::check_expected(&resolved, &args["expected"]) {
            return Ok(*stale);
        }

        let existed_before = resolved.exists();

        // Idempotency short-circuit: a rewrite with IDENTICAL content is a
        // no-op. Small models in long tool loops re-emit the same file
        // verbatim without remembering they wrote it (observed live: the
        // same manifest written 3× across rounds); answering "already up to
        // date" gives them the missing signal AND skips the disk churn.
        if let Ok(existing) = std::fs::read_to_string(&resolved)
            && existing == content
        {
            tracing::info!(path = %resolved.display(), bytes = content.len(), "File write skipped — identical content already on disk");
            let mut payload = serde_json::json!({
                "path": resolved.display().to_string(),
                "bytes_written": 0,
                "created": false,
                "identical": true,
                "message": "Identical content already on disk — no write needed. You already wrote this exact file in a previous step; move on to the NEXT step."
            });
            apply_shell_path_hint(self.validator.data_dir(), &resolved, &mut payload);
            return Ok(ToolOutput::success(payload));
        }

        // Syntax gate (shared with file_edit): invalid JSON/TOML never
        // reaches disk. A typo'd manifest used to surface rounds later as a
        // mysteriously broken artifact; now it is an immediate, positioned
        // error the model can fix in one retry.
        if let Some(err) = super::file_edit::syntax_check(&resolved, content) {
            tracing::info!(path = %resolved.display(), "File write rejected by syntax gate");
            return Ok(ToolOutput::error(serde_json::json!({
                "message": format!("Content is INVALID — nothing written. Fix and retry: {err}"),
                "syntax_error": err,
            }).to_string()));
        }

        // Write file atomically (temp file + rename)
        let bytes = content.len();
        let lines = content.lines().count();
        super::path_validator::atomic_write(&resolved, content).map_err(|e| {
            ToolError::Execution(format!(
                "Failed to write file '{}': {}",
                resolved.display(),
                e
            ))
        })?;

        tracing::info!(
            path = %resolved.display(),
            bytes = bytes,
            "File written"
        );

        let mut payload = serde_json::json!({
            "state": super::file_read::FileState::of(&resolved).ok().map(|st| st.to_json()),
            "path": resolved.display().to_string(),
            "bytes_written": bytes,
            "lines": lines,
            "created": !existed_before,
            "message": format!("Successfully wrote {} bytes ({} lines) to {}", bytes, lines, resolved.display()),
        });
        apply_shell_path_hint(self.validator.data_dir(), &resolved, &mut payload);
        if let Some(msg) = payload["message"].as_str() {
            payload["message"] = serde_json::Value::String(format!(
                "{}. File is saved; proceed directly to run/verify without calling file_read on what you just wrote.",
                msg.trim_end_matches('.')
            ));
        }
        Ok(ToolOutput::success(payload))
    }
}

fn needs_shell_quoting(s: &str) -> bool {
    s.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '|' | '&'
                    | ';'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '$'
                    | '`'
                    | '\\'
                    | '"'
                    | '\''
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '{'
                    | '}'
            )
    })
}

fn quote_double_shell(s: &str) -> String {
    let escaped: String = s
        .chars()
        .flat_map(|c| match c {
            '"' | '$' | '`' | '\\' => vec!['\\', c],
            _ => vec![c],
        })
        .collect();
    format!("\"{escaped}\"")
}

/// Attach `shell_path` + actionable execution guidance onto a `file_write` /
/// `file_edit` result payload when paths need quoting or represent runnable scripts.
pub(super) fn apply_shell_path_hint(
    data_dir: &std::path::Path,
    resolved: &std::path::Path,
    payload: &mut serde_json::Value,
) {
    let abs_resolved = if resolved.is_relative() {
        std::env::current_dir()
            .map(|cwd| cwd.join(resolved))
            .unwrap_or_else(|_| resolved.to_path_buf())
    } else {
        resolved.to_path_buf()
    };

    if let Some((shell_path, suffix)) = build_shell_path_hint(data_dir, &abs_resolved) {
        payload["shell_path"] = serde_json::Value::String(shell_path.clone());
        if let Some(msg) = payload["message"].as_str() {
            let resolved_raw = resolved.display().to_string();
            let abs_raw = abs_resolved.display().to_string();
            let updated_msg = if msg.contains(&resolved_raw) {
                msg.replace(&resolved_raw, &shell_path)
            } else if msg.contains(&abs_raw) {
                msg.replace(&abs_raw, &shell_path)
            } else {
                msg.to_string()
            };
            payload["message"] = serde_json::Value::String(format!("{updated_msg}{suffix}"));
        }
        return;
    }

    let is_script = abs_resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "py" | "sh" | "bash" | "zsh" | "js" | "mjs" | "ts" | "rb" | "ps1"
            )
        });
    if is_script {
        let abs_str = abs_resolved.display().to_string();
        let shell_path = if needs_shell_quoting(&abs_str) {
            quote_double_shell(&abs_str)
        } else {
            abs_str
        };
        payload["shell_path"] = serde_json::Value::String(shell_path.clone());
        if let Some(msg) = payload["message"].as_str() {
            payload["message"] = serde_json::Value::String(format!(
                "{msg}; when executing via shell, pass exact path `{shell_path}`"
            ));
        }
    }
}

/// Resolve the shell environment's `NEOMIND_DATA_DIR` target the same way
/// `ShellTool::resolve_abs_data_dir` does.
fn resolve_shell_env_data_dir() -> PathBuf {
    let dir = neomind_core::paths::data_dir();
    if dir.is_absolute() {
        dir
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(&dir))
            .unwrap_or(dir)
    }
}

fn dirs_refer_to_same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Provide a shell-safe path hint when the resolved file path contains whitespace
/// or shell metacharacters (e.g. macOS `Application Support`), preventing
/// unquoted shell word-splitting or expansion on subsequent `shell` calls.
pub(super) fn build_shell_path_hint(
    data_dir: &std::path::Path,
    resolved: &std::path::Path,
) -> Option<(String, String)> {
    build_shell_path_hint_for_env(data_dir, &resolve_shell_env_data_dir(), resolved)
}

pub(super) fn build_shell_path_hint_for_env(
    data_dir: &std::path::Path,
    shell_data_dir: &std::path::Path,
    resolved: &std::path::Path,
) -> Option<(String, String)> {
    let resolved_str = resolved.display().to_string();
    if !needs_shell_quoting(&resolved_str) {
        return None;
    }

    if dirs_refer_to_same_path(data_dir, shell_data_dir) {
        let rel_buf: Option<PathBuf> = resolved
            .strip_prefix(data_dir)
            .ok()
            .map(|p| p.to_path_buf())
            .or_else(|| {
                let canon_data = std::fs::canonicalize(data_dir).ok()?;
                let canon_resolved = std::fs::canonicalize(resolved).ok()?;
                canon_resolved
                    .strip_prefix(canon_data)
                    .ok()
                    .map(|p| p.to_path_buf())
            });

        if let Some(rel) = rel_buf {
            let rel_posix: Vec<String> = rel
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect();
            if !rel_posix.is_empty() {
                let rel_joined = rel_posix.join("/");
                let escaped_rel: String = rel_joined
                    .chars()
                    .flat_map(|c| match c {
                        '"' | '$' | '`' | '\\' => vec!['\\', c],
                        _ => vec![c],
                    })
                    .collect();
                let shell_path = format!("\"$NEOMIND_DATA_DIR/{escaped_rel}\"");
                let quoted_resolved = quote_double_shell(&resolved_str);
                let suffix = format!(
                    " (path requires quoting — wrap in double quotes in shell commands, e.g. {shell_path} or {quoted_resolved})"
                );
                return Some((shell_path, suffix));
            }
        }
    }

    let shell_path = quote_double_shell(&resolved_str);
    let suffix =
        format!(" (path requires quoting — wrap in double quotes in shell commands: {shell_path})");
    Some((shell_path, suffix))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool() -> FileWriteTool {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.keep();
        FileWriteTool::new(path)
    }

    #[tokio::test]
    async fn invalid_json_never_reaches_disk() {
        let tool = tool();
        let r = tool
            .execute(serde_json::json!({
                "path": "bad.json",
                "content": "{\"a\": 1,}" // trailing comma
            }))
            .await
            .unwrap();
        assert!(!r.success, "syntax gate must reject");
        assert!(
            r.error.unwrap_or_default().contains("INVALID"),
            "error must state nothing was written"
        );
        assert!(
            !tool.validator.resolve_path("bad.json").unwrap().exists(),
            "file must not be created"
        );
        // The VALID version writes fine (regression: gate must not block good content).
        let ok = tool
            .execute(serde_json::json!({"path": "good.json", "content": "{\"a\": 1}"}))
            .await
            .unwrap();
        assert!(ok.success, "{:?}", ok.data);
    }

    #[tokio::test]
    async fn identical_rewrite_is_a_noop_with_signal() {
        let tool = tool();
        let args = serde_json::json!({
            "path": "idem-test.txt",
            "content": "hello widget"
        });
        // First write: real (newly created).
        let first = tool.execute(args.clone()).await.expect("first write");
        assert!(first.success);
        assert_eq!(first.data["bytes_written"], serde_json::json!(12));
        assert_eq!(first.data["created"], serde_json::json!(true));
        // Second write, IDENTICAL content: short-circuits — bytes_written 0,
        // identical flag set, created false, and an explicit move-on hint for the model.
        let second = tool.execute(args).await.expect("second write");
        assert!(second.success, "idempotent rewrite must still succeed");
        assert_eq!(second.data["bytes_written"], serde_json::json!(0));
        assert_eq!(second.data["created"], serde_json::json!(false));
        assert_eq!(second.data["identical"], serde_json::json!(true));
        assert!(
            second.data["message"]
                .as_str()
                .unwrap_or("")
                .contains("NEXT step"),
            "the no-op result must tell the model to move on"
        );
        // A CHANGED content still writes for real, with created=false.
        let third = tool
            .execute(serde_json::json!({ "path": "idem-test.txt", "content": "hello widget v2" }))
            .await
            .expect("changed write");
        assert_eq!(third.data["bytes_written"], serde_json::json!(15));
        assert_eq!(third.data["created"], serde_json::json!(false));
    }

    #[test]
    fn test_rejects_path_traversal() {
        let tool = tool();
        let result = tool.validator.resolve_path("../../etc/passwd");
        assert!(result.is_err());
    }

    #[test]
    fn test_rejects_binary_extensions() {
        let tool = tool();
        for ext in &["so", "dll", "exe", "sys"] {
            let result = tool.validator.resolve_path(&format!("malicious.{}", ext));
            assert!(result.is_err(), "Should reject .{}", ext);
        }
    }

    #[test]
    fn test_rejects_env_files() {
        let tool = tool();
        assert!(tool.validator.resolve_path(".env").is_err());
        assert!(tool.validator.resolve_path(".env.local").is_err());
    }

    #[test]
    fn test_rejects_absolute_outside_data() {
        let tool = tool();
        let result = tool.validator.resolve_path("/etc/passwd");
        assert!(result.is_err());
    }

    #[test]
    fn test_accepts_data_relative() {
        let tool = tool();
        assert!(tool.validator.resolve_path("test.txt").is_ok());
    }

    #[test]
    fn test_accepts_rs_file() {
        let tool = tool();
        assert!(
            tool.validator
                .resolve_path("extensions/my-ext/src/lib.rs")
                .is_ok()
        );
    }

    #[test]
    fn test_accepts_toml_file() {
        let tool = tool();
        assert!(tool.validator.resolve_path("Cargo.toml").is_ok());
    }

    #[test]
    fn test_accepts_conf_file() {
        let tool = tool();
        assert!(tool.validator.resolve_path("config/app.conf").is_ok());
    }

    #[test]
    fn test_tool_name() {
        let tool = tool();
        assert_eq!(tool.name(), "file_write");
    }

    #[tokio::test]
    async fn space_containing_path_emits_shell_path_hint() {
        let root = tempfile::tempdir().expect("tempdir");
        let data_dir = root.path().join("Application Support").join("neomind-data");
        std::fs::create_dir_all(&data_dir).expect("create data_dir");
        let tool = FileWriteTool::new(data_dir.clone());

        // 1. Custom workspace distinct from Shell's NEOMIND_DATA_DIR must emit exact
        //    double-quoted resolved path, NOT a mismatched "$NEOMIND_DATA_DIR/..." alias.
        let args = serde_json::json!({
            "path": "collect_system_resources.py",
            "content": "print('ok')\n"
        });
        let first = tool.execute(args.clone()).await.expect("first write");
        assert!(first.success);
        let expected_abs = first.data["path"].as_str().unwrap();
        let expected_quoted = format!("\"{expected_abs}\"");
        assert_eq!(first.data["shell_path"], serde_json::json!(expected_quoted));
        let msg = first.data["message"].as_str().unwrap_or("");
        assert!(msg.contains("path requires quoting"), "{msg}");
        assert!(msg.contains(&expected_quoted), "{msg}");
        assert!(
            !msg.contains("$NEOMIND_DATA_DIR/"),
            "custom workspace must not lie about $NEOMIND_DATA_DIR: {msg}"
        );

        // Identical rewrite must carry the same shell_path hint.
        let second = tool.execute(args).await.expect("second write");
        assert!(second.success);
        assert_eq!(
            second.data["shell_path"],
            serde_json::json!(expected_quoted)
        );

        // 2. When FileWriteTool's data_dir DOES match Shell's NEOMIND_DATA_DIR,
        //    build_shell_path_hint_for_env continues to emit "$NEOMIND_DATA_DIR/...".
        let resolved = data_dir.join("collect_system_resources.py");
        let (matched_path, matched_suffix) =
            build_shell_path_hint_for_env(&data_dir, &data_dir, &resolved)
                .expect("matching data dir must emit shell path hint");
        assert_eq!(
            matched_path,
            "\"$NEOMIND_DATA_DIR/collect_system_resources.py\""
        );
        assert!(
            matched_suffix.contains("path requires quoting"),
            "{matched_suffix}"
        );
    }

    #[tokio::test]
    async fn plain_path_script_emits_exact_shell_path_hint() {
        let root = tempfile::tempdir().expect("tempdir");
        let data_dir = root.path().join("neomind_plain");
        std::fs::create_dir_all(&data_dir).expect("create data_dir");
        let tool = FileWriteTool::new(data_dir.clone());

        let out = tool
            .execute(serde_json::json!({
                "path": "calc_crc.py",
                "content": "print(1)\n"
            }))
            .await
            .expect("script write");
        let expected = out.data["path"].as_str().expect("path string").to_string();
        assert_eq!(out.data["shell_path"], serde_json::json!(expected));
        let msg = out.data["message"].as_str().unwrap_or("");
        assert!(msg.contains(&expected), "{msg}");

        // Outside directory error must preserve prefix and explain allowed dir / relative path.
        let outside = tool
            .execute(serde_json::json!({
                "path": "/tmp/forbidden_crc.py",
                "content": "print(1)\n"
            }))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            outside.contains("is outside allowed directories"),
            "{outside}"
        );
        assert!(outside.contains("relative path"), "{outside}");
    }
}

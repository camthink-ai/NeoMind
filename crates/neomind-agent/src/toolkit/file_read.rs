//! File read tool — the dedicated reader for the file tool family.
//!
//! Why a dedicated reader (vs `shell cat`): line-numbered output so the
//! model can construct precise `file_edit` old_strings against files it did
//! not create; windowed reads (offset/limit) so large files don't blow the
//! prompt budget; and a **freshness snapshot** (`state: {mtime_ms, size}`)
//! the model can pass back as `expected` to file_edit/file_write to
//! guarantee it is not editing a file that changed underneath it (the
//! platform process — extension installs, config API — writes the same
//! data dir concurrently). This is the Claude Code Read/Edit contract,
//! adapted to opt-in: omitting `expected` keeps legacy behavior.

use async_trait::async_trait;
use serde_json::Value;
use std::path::PathBuf;

use neomind_core::tools::ToolCategory;

use super::error::{Result, ToolError};
use super::path_validator::{MAX_FILE_SIZE, PathValidator};
use super::tool::{Tool, ToolOutput, object_schema};

enum BoundedRead {
    Text(String),
    TooLarge,
    Binary,
}

fn read_bounded_text(path: &std::path::Path, max_bytes: usize) -> std::io::Result<BoundedRead> {
    use std::io::Read as _;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take((max_bytes + 1) as u64).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Ok(BoundedRead::TooLarge);
    }
    if buf.contains(&0) {
        return Ok(BoundedRead::Binary);
    }
    match String::from_utf8(buf) {
        Ok(s) => Ok(BoundedRead::Text(s)),
        Err(_) => Ok(BoundedRead::Binary),
    }
}

/// Default window: enough for precise edits on any human-written file,
/// small enough that a stray whole-file read can't blow the prompt.
const DEFAULT_LIMIT: usize = 400;
/// Hard cap on returned text regardless of the requested window.
const MAX_OUTPUT_CHARS: usize = 96 * 1024;

pub struct FileReadTool {
    validator: PathValidator,
}

impl FileReadTool {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            validator: PathValidator::new(data_dir),
        }
    }

    pub fn data_dir(&self) -> &std::path::Path {
        self.validator.data_dir()
    }
}

/// The freshness snapshot shared by the file tool family: what the file
/// looked like when the tool last saw it. `(mtime_ms, size)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileState {
    pub mtime_ms: i64,
    pub size: u64,
}

impl FileState {
    pub fn of(path: &std::path::Path) -> std::io::Result<Self> {
        let md = std::fs::metadata(path)?;
        let mtime_ms = md
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        Ok(Self {
            mtime_ms,
            size: md.len(),
        })
    }

    pub fn to_json(&self) -> Value {
        serde_json::json!({ "mtime_ms": self.mtime_ms, "size": self.size })
    }

    /// Parse the model-supplied `expected` object; `None` when absent or
    /// malformed (malformed is the model's problem, not a hard error — the
    /// guard is opt-in).
    pub fn from_arg(v: &Value) -> Option<Self> {
        Some(Self {
            mtime_ms: v.get("mtime_ms")?.as_i64()?,
            size: v.get("size")?.as_u64()?,
        })
    }
}

/// Shared staleness guard for file_edit/file_write: when the model passes
/// `expected`, the file on disk must still match that snapshot or the
/// operation is refused (with the CURRENT state so one re-read fixes it).
/// Returns Ok(()) when the guard passes or wasn't supplied.
pub fn check_expected(
    path: &std::path::Path,
    expected: &Value,
) -> std::result::Result<(), Box<ToolOutput>> {
    let Some(want) = FileState::from_arg(expected) else {
        return Ok(());
    };
    match FileState::of(path) {
        Ok(have) if have == want => Ok(()),
        Ok(have) => Err(Box::new(ToolOutput::error(
            serde_json::json!({
                "message": "STALE FILE — the file changed since you last read/wrote it. Your `expected` snapshot does not match. Re-read with file_read and retry against the fresh content.",
                "expected": want.to_json(),
                "actual": have.to_json(),
            })
            .to_string(),
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Box::new(ToolOutput::error(format!(
            "Target file '{}' does not exist yet — omit `expected` when creating a new file (only pass `expected` when overwriting an existing file you previously read). Retry `file_write` with a relative path and without `expected`.",
            path.display()
        )))),
        Err(e) => Err(Box::new(ToolOutput::error(format!(
            "Could not stat '{}' for the freshness check: {}",
            path.display(),
            e
        )))),
    }
}

#[async_trait]
impl Tool for FileReadTool {
    fn name(&self) -> &str {
        "file_read"
    }

    /// Read-only — re-running after an interruption cannot double-apply.
    fn replay_safety(&self) -> crate::toolkit::tool::ReplaySafety {
        crate::toolkit::tool::ReplaySafety::Safe
    }

    fn description(&self) -> &str {
        "Read file/dir (line-numbered, state:{mtime_ms,size}) or $cached:… ref."
    }

    fn parameters(&self) -> Value {
        object_schema(
            serde_json::json!({
                "path": {
                    "type": "string",
                    "description": "Path or $cached:… ref."
                },
                "query": {
                    "type": "string",
                    "description": "Filter terms (| OR) for file or $cached."
                },
                "offset": {
                    "type": "integer",
                    "description": "Start line (1-based)."
                },
                "limit": {
                    "type": "integer",
                    "description": "Max lines/matches (400)."
                },
                "char_offset": {
                    "type": "integer",
                    "description": "$cached start char."
                },
                "char_length": {
                    "type": "integer",
                    "description": "$cached max chars (8000, cap 64000)."
                }
            }),
            vec!["path".to_string()],
        )
    }

    fn category(&self) -> ToolCategory {
        ToolCategory::System
    }

    fn try_as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }

    async fn execute(&self, args: Value) -> Result<ToolOutput> {
        let validator = self.validator.clone();
        tokio::task::spawn_blocking(move || Self::execute_sync(&validator, args))
            .await
            .map_err(|e| ToolError::Execution(format!("file_read task failed: {e}")))?
    }
}

impl FileReadTool {
    fn missing_file_hint(workspace_root: &std::path::Path, resolved: &std::path::Path) -> String {
        let base = format!("File not found: {}", resolved.display());
        let target_name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase());
        let Ok(entries) = std::fs::read_dir(workspace_root) else {
            return base;
        };
        let mut top_entries: Vec<String> = Vec::new();
        let mut exact_match: Option<String> = None;

        let mut items: Vec<std::fs::DirEntry> = entries.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for entry in items {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if fname.starts_with('.') || fname.ends_with(".redb") {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if top_entries.len() < 16 {
                top_entries.push(if ft.is_dir() {
                    format!("{fname}/")
                } else {
                    fname.clone()
                });
            }
            if exact_match.is_none()
                && let Some(ref want) = target_name
            {
                if ft.is_file() && fname.to_ascii_lowercase() == *want {
                    exact_match = Some(fname.clone());
                } else if ft.is_dir()
                    && let Ok(sub_entries) = std::fs::read_dir(entry.path())
                {
                    let mut subs: Vec<std::fs::DirEntry> = sub_entries.flatten().collect();
                    subs.sort_by_key(|e| e.file_name());
                    for sub in subs {
                        let sname = sub.file_name().to_string_lossy().into_owned();
                        if !sname.starts_with('.')
                            && !sname.ends_with(".redb")
                            && sname.to_ascii_lowercase() == *want
                            && sub.file_type().is_ok_and(|t| t.is_file())
                        {
                            exact_match = Some(format!("{fname}/{sname}"));
                            break;
                        }
                    }
                }
            }
        }

        if let Some(rel) = exact_match {
            format!(
                "{base}. Hint: Found '{rel}' in the workspace root — retry file_read(path=\"{rel}\") (use relative paths; do not run 'find /')."
            )
        } else if !top_entries.is_empty() {
            format!(
                "{base}. Workspace root contains: [{}]. Use relative paths with file_read (do not run 'find /').",
                top_entries.join(", ")
            )
        } else {
            base
        }
    }

    fn execute_sync(validator: &PathValidator, args: Value) -> Result<ToolOutput> {
        let path_str = args["path"]
            .as_str()
            .ok_or_else(|| ToolError::InvalidArguments("path is required".into()))?;
        let trimmed_path = path_str.trim();
        if trimmed_path.starts_with("$cached:") || trimmed_path.starts_with("/cached:") {
            return Err(ToolError::InvalidArguments(
                "Cached reference not found or expired. Use `$cached:<key>` (not `/cached:...`) returned by a tool in the current session, or pass a normal file path."
                    .into(),
            ));
        }
        let offset = args["offset"].as_u64().unwrap_or(1).max(1) as usize; // 1-based
        let limit = args["limit"]
            .as_u64()
            .map(|v| v as usize)
            .unwrap_or(DEFAULT_LIMIT)
            .clamp(1, 2000);
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|q| !q.is_empty());

        let resolved = validator.resolve_read_path(path_str)?;

        if !resolved.exists() {
            return Ok(ToolOutput::error(Self::missing_file_hint(
                validator.data_dir(),
                &resolved,
            )));
        }
        let md = std::fs::metadata(&resolved).map_err(|e| {
            ToolError::Execution(format!("Failed to stat '{}': {}", resolved.display(), e))
        })?;
        if md.is_dir() {
            return Self::execute_directory(validator, &resolved, query, &args);
        }
        if !md.is_file() {
            return Ok(ToolOutput::error(
                "Not a regular file (device node, FIFO, or socket) — file_read only reads regular text files and directories.",
            ));
        }
        if md.len() as usize > MAX_FILE_SIZE {
            return Err(ToolError::InvalidArguments(format!(
                "File too large: {} bytes (max {} MB). Use shell tools.",
                md.len(),
                MAX_FILE_SIZE / 1024 / 1024
            )));
        }
        let content = match read_bounded_text(&resolved, MAX_FILE_SIZE) {
            Ok(BoundedRead::Text(s)) => s,
            Ok(BoundedRead::TooLarge) => {
                return Err(ToolError::InvalidArguments(format!(
                    "File too large (exceeds max {} MB). Use shell tools.",
                    MAX_FILE_SIZE / 1024 / 1024
                )));
            }
            Ok(BoundedRead::Binary) => {
                return Ok(ToolOutput::error(
                    "Binary or non-UTF-8 file — file_read is for text. Use vision (for images) or shell tooling.",
                ));
            }
            Err(e) => {
                return Err(ToolError::Execution(format!(
                    "Failed to read '{}': {}",
                    resolved.display(),
                    e
                )));
            }
        };

        if let Some(q) = query {
            let match_cap = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| (v as usize).clamp(1, 200))
                .unwrap_or(50);
            let mut collector = FileQueryCollector::new(q, match_cap);
            for (idx, line) in content.lines().enumerate() {
                collector.observe_line(None, idx + 1, line);
            }
            let (match_count, returned_matches, text) = collector.finish();
            let state = FileState::of(&resolved).ok();
            let truncated = returned_matches < match_count;
            let mut payload = serde_json::json!({
                "path": resolved.display().to_string(),
                "query": q,
                "match_count": match_count,
                "returned_matches": returned_matches,
                "truncated": truncated,
                "content": text,
                "state": state.map(|s| s.to_json()),
                "message": format!(
                    "Matched {match_count} line(s) for `{q}` (returned {returned_matches})."
                ),
            });
            if let Some((shell_path, _)) =
                super::file_write::build_shell_path_hint(validator.data_dir(), &resolved)
            {
                payload["shell_path"] = serde_json::Value::String(shell_path);
            }
            return Ok(ToolOutput::success(payload));
        }

        let total_lines = content.lines().count();
        if total_lines == 0 {
            let state = FileState::of(&resolved).ok();
            let mut payload = serde_json::json!({
                "path": resolved.display().to_string(),
                "total_lines": 0,
                "content": "",
                "message": "File is empty.",
                "state": state.map(|s| s.to_json()),
            });
            if let Some((shell_path, _)) =
                super::file_write::build_shell_path_hint(validator.data_dir(), &resolved)
            {
                payload["shell_path"] = serde_json::Value::String(shell_path);
            }
            return Ok(ToolOutput::success(payload));
        }

        let start = offset.min(total_lines); // 1-based inclusive
        let end = (start + limit - 1).min(total_lines);
        let mut text = String::new();
        for (idx, line) in content.lines().enumerate() {
            let n = idx + 1;
            if n < start {
                continue;
            }
            if n > end {
                break;
            }
            text.push_str(&format!("{n}: {line}\n"));
        }
        let truncated_by_chars = text.chars().count() > MAX_OUTPUT_CHARS;
        if truncated_by_chars {
            text = text.chars().take(MAX_OUTPUT_CHARS).collect();
        }

        let state = FileState::of(&resolved).ok();
        let more_after = end < total_lines;
        let mut payload = serde_json::json!({
            "path": resolved.display().to_string(),
            "total_lines": total_lines,
            "returned": format!("{start}-{end}"),
            "content": text,
            "more_after_line": if more_after { Value::from(end) } else { Value::Null },
            "truncated": truncated_by_chars || more_after,
            "state": state.map(|s| s.to_json()),
            "message": if more_after {
                format!("Lines {start}-{end} of {total_lines}. More exist — continue with offset={} for the next window. Pass `state` as `expected` to file_edit/file_write to guard against stale edits.", end + 1)
            } else {
                format!("Lines {start}-{end} of {total_lines} (complete). Pass `state` as `expected` to file_edit/file_write to guard against stale edits.")
            },
        });
        if let Some((shell_path, _)) =
            super::file_write::build_shell_path_hint(validator.data_dir(), &resolved)
        {
            payload["shell_path"] = serde_json::Value::String(shell_path);
        }
        Ok(ToolOutput::success(payload))
    }
}

impl FileReadTool {
    fn execute_directory(
        validator: &PathValidator,
        resolved: &std::path::Path,
        query: Option<&str>,
        args: &Value,
    ) -> Result<ToolOutput> {
        if let Some(q) = query {
            return Self::search_directory(validator, resolved, q, args);
        }

        let entry_cap = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).clamp(1, 200))
            .unwrap_or(100);

        let read_dir = std::fs::read_dir(resolved).map_err(|e| {
            ToolError::Execution(format!(
                "Failed to read directory '{}': {}",
                resolved.display(),
                e
            ))
        })?;

        let mut entries: Vec<(bool, String, u64)> = Vec::new();
        for item in read_dir.flatten() {
            let p = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            if name == ".env" || name.starts_with(".env.") {
                continue;
            }
            if validator.validate_resolved_read_path(&p).is_err() {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&p) else {
                continue;
            };
            entries.push((meta.is_dir(), name, meta.len()));
        }

        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let total_entries = entries.len();
        let truncated = total_entries > entry_cap;

        let mut text = String::new();
        let mut json_entries = Vec::with_capacity(total_entries.min(entry_cap));
        for (is_dir, name, size) in entries.into_iter().take(entry_cap) {
            let line = if is_dir {
                json_entries.push(serde_json::json!({
                    "name": format!("{name}/"),
                    "kind": "dir",
                }));
                format!("{name}/  (dir)\n")
            } else {
                json_entries.push(serde_json::json!({
                    "name": name,
                    "kind": "file",
                    "size": size,
                }));
                format!("{name}  ({size} bytes)\n")
            };
            if text.chars().count() + line.chars().count() <= MAX_OUTPUT_CHARS {
                text.push_str(&line);
            }
        }

        Ok(ToolOutput::success(serde_json::json!({
            "path": resolved.display().to_string(),
            "is_directory": true,
            "total_entries": total_entries,
            "returned_entries": json_entries.len(),
            "truncated": truncated,
            "entries": json_entries,
            "content": text,
            "message": format!(
                "Listed {} of {} entries in directory '{}'. Pass a file path to read contents or `query` to search text files inside this directory.",
                json_entries.len(),
                total_entries,
                resolved.display()
            ),
        })))
    }

    fn search_directory(
        validator: &PathValidator,
        resolved: &std::path::Path,
        q: &str,
        args: &Value,
    ) -> Result<ToolOutput> {
        const MAX_DIR_SEARCH_DEPTH: usize = 4;
        const MAX_DIR_SCAN_FILES: usize = 200;
        const MAX_DIR_VISITED: usize = 2000;
        const MAX_SCAN_FILE_BYTES: u64 = 1024 * 1024;

        let match_cap = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|v| (v as usize).clamp(1, 200))
            .unwrap_or(50);

        let mut visited_dirs = std::collections::HashSet::from([resolved
            .canonicalize()
            .unwrap_or_else(|_| resolved.to_path_buf())]);
        let mut dirs_visited = 1usize;
        let mut queue = std::collections::VecDeque::from([(resolved.to_path_buf(), 0usize)]);
        let mut files_scanned = 0usize;
        let mut scan_capped = false;
        let mut collector = FileQueryCollector::new(q, match_cap);

        while let Some((dir, depth)) = queue.pop_front() {
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            children.sort();
            for child in children {
                let Some(name) = child.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name == ".env" || name.starts_with(".env.") {
                    continue;
                }
                if validator.validate_resolved_read_path(&child).is_err() {
                    continue;
                }
                let Ok(meta) = std::fs::metadata(&child) else {
                    continue;
                };
                if meta.is_dir() {
                    if depth < MAX_DIR_SEARCH_DEPTH {
                        let canon_dir = child.canonicalize().unwrap_or_else(|_| child.clone());
                        if !visited_dirs.contains(&canon_dir) {
                            if dirs_visited >= MAX_DIR_VISITED {
                                scan_capped = true;
                            } else {
                                visited_dirs.insert(canon_dir);
                                dirs_visited += 1;
                                queue.push_back((child, depth + 1));
                            }
                        }
                    }
                    continue;
                }
                if !meta.is_file() || meta.len() > MAX_SCAN_FILE_BYTES {
                    continue;
                }
                if files_scanned >= MAX_DIR_SCAN_FILES {
                    scan_capped = true;
                    break;
                }
                files_scanned += 1;
                let Ok(BoundedRead::Text(body)) =
                    read_bounded_text(&child, MAX_SCAN_FILE_BYTES as usize)
                else {
                    continue;
                };
                let rel = child
                    .strip_prefix(resolved)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| name.to_string());
                for (idx, line) in body.lines().enumerate() {
                    collector.observe_line(Some(&rel), idx + 1, line);
                }
            }
            if scan_capped {
                break;
            }
        }

        let (match_count, returned_matches, text) = collector.finish();
        let truncated = returned_matches < match_count || scan_capped;
        Ok(ToolOutput::success(serde_json::json!({
            "path": resolved.display().to_string(),
            "is_directory": true,
            "query": q,
            "files_scanned": files_scanned,
            "match_count": match_count,
            "returned_matches": returned_matches,
            "truncated": truncated,
            "content": text,
            "message": format!(
                "Searched {files_scanned} file(s) in '{}' for `{q}`: matched {match_count} line(s) (returned {returned_matches}).",
                resolved.display()
            ),
        })))
    }
}

struct QueryHitBucket {
    match_cap: usize,
    match_count: usize,
    returned_matches: usize,
    text: String,
    text_chars: usize,
}

impl QueryHitBucket {
    fn new(match_cap: usize) -> Self {
        Self {
            match_cap,
            match_count: 0,
            returned_matches: 0,
            text: String::new(),
            text_chars: 0,
        }
    }

    fn record(&mut self, rel: Option<&str>, line_no: usize, line: &str) {
        self.match_count += 1;
        if self.returned_matches < self.match_cap {
            let entry = match rel {
                Some(r) => format!("{r}:{line_no}: {line}\n"),
                None => format!("{line_no}: {line}\n"),
            };
            let entry_chars = entry.chars().count();
            if self.text_chars + entry_chars <= MAX_OUTPUT_CHARS {
                self.text.push_str(&entry);
                self.text_chars += entry_chars;
                self.returned_matches += 1;
            }
        }
    }
}

/// Three-tier query collector for `file_read`: prefers exact phrase or `|` OR-clauses
/// across all scanned lines, falls back to multi-term AND matching, and finally single-term
/// OR matching only when earlier passes yield zero matches.
struct FileQueryCollector {
    or_clauses: Option<Vec<String>>,
    phrase: String,
    terms: Vec<String>,
    primary: QueryHitBucket,
    and_bucket: QueryHitBucket,
    fallback: QueryHitBucket,
}

impl FileQueryCollector {
    fn new(query: &str, match_cap: usize) -> Self {
        let or_clauses = if query.contains('|') {
            Some(
                query
                    .split('|')
                    .map(|t| t.trim().to_lowercase())
                    .filter(|t| !t.is_empty())
                    .collect(),
            )
        } else {
            None
        };
        let phrase = query.trim().to_lowercase();
        let terms = if or_clauses.is_some() {
            Vec::new()
        } else {
            crate::agent::types::LargeDataCache::parse_search_terms(query)
        };
        Self {
            or_clauses,
            phrase,
            terms,
            primary: QueryHitBucket::new(match_cap),
            and_bucket: QueryHitBucket::new(match_cap),
            fallback: QueryHitBucket::new(match_cap),
        }
    }

    fn observe_line(&mut self, rel: Option<&str>, line_no: usize, line: &str) {
        let lower = line.to_lowercase();
        if let Some(ref clauses) = self.or_clauses {
            if clauses.iter().any(|c| lower.contains(c.as_str())) {
                self.primary.record(rel, line_no, line);
            }
            return;
        }
        if !self.phrase.is_empty() && lower.contains(self.phrase.as_str()) {
            self.primary.record(rel, line_no, line);
            return;
        }
        if self.primary.match_count == 0
            && self.terms.len() >= 2
            && self.terms.iter().all(|t| lower.contains(t.as_str()))
        {
            self.and_bucket.record(rel, line_no, line);
            return;
        }
        if self.primary.match_count == 0
            && self.and_bucket.match_count == 0
            && !self.terms.is_empty()
            && self.terms.iter().any(|t| lower.contains(t.as_str()))
        {
            self.fallback.record(rel, line_no, line);
        }
    }

    fn finish(self) -> (usize, usize, String) {
        let chosen = if self.primary.match_count > 0 || self.or_clauses.is_some() {
            self.primary
        } else if self.and_bucket.match_count > 0 {
            self.and_bucket
        } else {
            self.fallback
        };
        (chosen.match_count, chosen.returned_matches, chosen.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::toolkit::file_write::FileWriteTool;

    fn tool() -> FileReadTool {
        let dir = tempfile::tempdir().expect("tempdir");
        FileReadTool::new(dir.keep())
    }

    async fn seed(t: &FileReadTool, name: &str, content: &str) {
        let w = FileWriteTool::new(t.validator.data_dir().to_path_buf());
        w.execute(serde_json::json!({"path": name, "content": content}))
            .await
            .expect("seed");
    }

    #[tokio::test]
    async fn numbered_lines_and_state() {
        let t = tool();
        seed(&t, "r.txt", "one\ntwo\nthree\n").await;
        let r = t
            .execute(serde_json::json!({"path": "r.txt"}))
            .await
            .unwrap();
        assert!(r.success);
        let content = r.data["content"].as_str().unwrap();
        assert!(content.contains("1: one") && content.contains("3: three"));
        assert!(
            r.data["state"]["mtime_ms"].is_i64(),
            "state snapshot present"
        );
        assert_eq!(r.data["total_lines"], serde_json::json!(3));
    }

    #[tokio::test]
    async fn offset_limit_windowing_with_more_hint() {
        let t = tool();
        let body: String = (0..50)
            .map(|i| format!("l{i}\n"))
            .collect::<Vec<_>>()
            .join("");
        seed(&t, "w.txt", &body).await;
        let r = t
            .execute(serde_json::json!({"path": "w.txt", "offset": 10, "limit": 5}))
            .await
            .unwrap();
        let content = r.data["content"].as_str().unwrap();
        assert!(content.starts_with("10: l9"));
        assert!(content.contains("14: l13") && !content.contains("15: l14"));
        assert_eq!(r.data["more_after_line"], serde_json::json!(14));
        assert_eq!(r.data["truncated"], serde_json::json!(true));
    }

    #[tokio::test]
    async fn binary_rejected() {
        let t = tool();
        let p = t.validator.data_dir().join("bin.dat");
        std::fs::write(&p, [0u8, 1, 0, 2]).unwrap();
        let r = t
            .execute(serde_json::json!({"path": "bin.dat"}))
            .await
            .unwrap();
        assert!(!r.success);
    }

    #[tokio::test]
    async fn not_found() {
        let t = tool();
        let r = t
            .execute(serde_json::json!({"path": "nope.txt"}))
            .await
            .unwrap();
        assert!(!r.success);
    }

    #[tokio::test]
    async fn expected_guard_roundtrip() {
        let t = tool();
        seed(&t, "g.txt", "a\n").await;
        let read = t
            .execute(serde_json::json!({"path": "g.txt"}))
            .await
            .unwrap();
        let state = read.data["state"].clone();

        // External change invalidates the snapshot…
        let p = t.validator.data_dir().join("g.txt");
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(&p, "a\nchanged externally\n").unwrap();

        let w = FileWriteTool::new(t.validator.data_dir().to_path_buf());
        let stale = w
            .execute(serde_json::json!({
                "path": "g.txt",
                "content": "overwritten\n",
                "expected": state,
            }))
            .await
            .unwrap();
        assert!(!stale.success, "stale expected must refuse the write");
        assert!(
            stale.error.unwrap_or_default().contains("STALE"),
            "error must name the staleness"
        );
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "a\nchanged externally\n",
            "disk untouched on refusal"
        );

        // Without `expected` the legacy behavior holds.
        let blind = w
            .execute(serde_json::json!({"path": "g.txt", "content": "fresh\n"}))
            .await
            .unwrap();
        assert!(blind.success);
    }

    #[tokio::test]
    async fn file_read_query_filters_matching_lines() {
        let t = tool();
        seed(
            &t,
            "app.log",
            "info ok 1\nwarn latency 200ms\nerror timeout on valve-17\ninfo ok 2\n",
        )
        .await;
        let r = t
            .execute(serde_json::json!({"path": "app.log", "query": "warn|error"}))
            .await
            .unwrap();
        assert!(r.success);
        assert_eq!(r.data["match_count"], serde_json::json!(2));
        let content = r.data["content"].as_str().unwrap();
        assert!(content.contains("2: warn latency 200ms"));
        assert!(content.contains("3: error timeout on valve-17"));
        assert!(!content.contains("info ok"));
    }

    #[tokio::test]
    async fn directory_listing_and_query_search_work_and_open_read_respects_denylist() {
        let t = tool();
        let data_dir = t.validator.data_dir().to_path_buf();
        seed(&t, "sub/alpha.log", "ok start\nerror valve-9 offline\n").await;
        seed(&t, "sub/beta.txt", "normal text\nwarn battery low\n").await;
        std::fs::write(
            data_dir.join("sub").join(".env"),
            "SECRET=123\nerror hidden\n",
        )
        .unwrap();
        std::fs::write(
            data_dir.join("sub").join("server.key"),
            "PRIVATE KEY\nerror key\n",
        )
        .unwrap();
        std::fs::write(data_dir.join("sub").join("bin.dat"), b"error\0binary").unwrap();
        let mem_dir = data_dir.join("memory");
        std::fs::create_dir_all(&mem_dir).unwrap();
        std::fs::write(mem_dir.join("USER.md"), "error private memory").unwrap();

        let listed = t
            .execute(serde_json::json!({"path": "."}))
            .await
            .expect("directory list must succeed");
        assert!(listed.success);
        assert_eq!(listed.data["is_directory"], serde_json::json!(true));
        let listed_content = listed.data["content"].as_str().unwrap();
        assert!(listed_content.contains("sub/"));
        assert!(!listed_content.contains("memory/"));

        let searched = t
            .execute(serde_json::json!({"path": "sub", "query": "error|warn"}))
            .await
            .expect("directory search must succeed");
        assert!(searched.success);
        assert_eq!(searched.data["is_directory"], serde_json::json!(true));
        assert_eq!(searched.data["match_count"], serde_json::json!(2));
        let search_content = searched.data["content"].as_str().unwrap();
        assert!(search_content.contains("alpha.log:2: error valve-9 offline"));
        assert!(search_content.contains("beta.txt:2: warn battery low"));
        assert!(!search_content.contains("SECRET=123"));
        assert!(!search_content.contains("PRIVATE KEY"));
        assert!(!search_content.contains("binary"));

        // Memory store remains blocked even for file_read.
        let mem_err = t
            .execute(serde_json::json!({"path": "memory/USER.md"}))
            .await
            .expect_err("memory store must remain blocked");
        assert!(mem_err.to_string().contains("memory"));

        // Open host read outside data_dir succeeds for normal files & directories,
        // while keeping sensitive files (.env / *.key / .ssh/id_*) blocked.
        let host_dir = tempfile::tempdir().expect("host tempdir");
        let host_log = host_dir.path().join("host-service.log");
        std::fs::write(&host_log, "boot ok\nlisten 1883\n").unwrap();
        std::fs::write(host_dir.path().join(".env"), "DB_PASS=secret\n").unwrap();
        std::fs::write(host_dir.path().join("tls.key"), "SECRET_KEY\n").unwrap();
        std::fs::create_dir_all(host_dir.path().join(".ssh")).unwrap();
        std::fs::write(host_dir.path().join(".ssh/id_ed25519"), "SSH_KEY\n").unwrap();

        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(host_dir.path(), host_dir.path().join("loop"));
            let env_link = host_dir.path().join("alias.txt");
            std::os::unix::fs::symlink(host_dir.path().join(".env"), &env_link).unwrap();
            assert!(
                t.execute(serde_json::json!({"path": env_link.to_str().unwrap()}))
                    .await
                    .is_err(),
                "symlink pointing to .env must be denied"
            );

            // Reading character device like /dev/zero must fail fast without hanging.
            let dev_res = t
                .execute(serde_json::json!({"path": "/dev/zero"}))
                .await
                .expect("device node should return structured ToolOutput::error");
            assert!(!dev_res.success);
        }

        let host_read = t
            .execute(serde_json::json!({"path": host_log.to_str().unwrap()}))
            .await
            .expect("host file outside data_dir must be readable");
        assert!(host_read.success);
        assert!(
            host_read.data["content"]
                .as_str()
                .unwrap()
                .contains("2: listen 1883")
        );

        let host_dir_search = t
            .execute(serde_json::json!({
                "path": host_dir.path().to_str().unwrap(),
                "query": "1883|DB_PASS|SECRET_KEY|SSH_KEY"
            }))
            .await
            .expect("host directory search outside data_dir must succeed without symlink hang");
        assert!(host_dir_search.success);
        assert_eq!(host_dir_search.data["match_count"], serde_json::json!(1));
        assert!(
            host_dir_search.data["content"]
                .as_str()
                .unwrap()
                .contains("host-service.log:2: listen 1883")
        );

        for blocked in [
            host_dir.path().join(".env"),
            host_dir.path().join("tls.key"),
            host_dir.path().join(".ssh/id_ed25519"),
        ] {
            assert!(
                t.execute(serde_json::json!({"path": blocked.to_str().unwrap()}))
                    .await
                    .is_err(),
                "sensitive host file must stay denied: {}",
                blocked.display()
            );
        }

        // Internal secrets (.jwt_secret / encryption_key) must never leak via direct read, list, or search.
        std::fs::write(data_dir.join(".jwt_secret"), "jwt-secret-value\n").unwrap();
        std::fs::write(data_dir.join("encryption_key"), "enc-key-value\n").unwrap();
        for internal in [".jwt_secret", "encryption_key"] {
            assert!(
                t.execute(serde_json::json!({"path": internal}))
                    .await
                    .is_err(),
                "direct read of {internal} must be denied"
            );
        }
        let root_list = t.execute(serde_json::json!({"path": "."})).await.unwrap();
        let root_list_content = root_list.data["content"].as_str().unwrap();
        assert!(!root_list_content.contains(".jwt_secret"));
        assert!(!root_list_content.contains("encryption_key"));
        let root_search = t
            .execute(serde_json::json!({"path": ".", "query": "jwt-secret|enc-key|private memory"}))
            .await
            .unwrap();
        assert_eq!(root_search.data["match_count"], serde_json::json!(0));

        // Trailing-space symlink name must still be blocked by directory list & search.
        #[cfg(unix)]
        {
            let spaced_link = host_dir.path().join("note ");
            std::os::unix::fs::symlink(host_dir.path().join(".env"), &spaced_link).unwrap();
            let spaced_list = t
                .execute(serde_json::json!({"path": host_dir.path().to_str().unwrap()}))
                .await
                .unwrap();
            assert!(
                !spaced_list.data["content"]
                    .as_str()
                    .unwrap()
                    .contains("note ")
            );
            let spaced_search = t
                .execute(serde_json::json!({
                    "path": host_dir.path().to_str().unwrap(),
                    "query": "DB_PASS"
                }))
                .await
                .unwrap();
            assert_eq!(spaced_search.data["match_count"], serde_json::json!(0));
        }

        // Relative data_dir (default ServerState "data" deployment) must NOT double-join and bypass memory/ or symlink checks.
        {
            struct RelDirGuard(PathBuf);
            impl Drop for RelDirGuard {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let unique_rel = PathBuf::from(format!(
                "target/tmp_rel_file_read_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            let _cleanup = RelDirGuard(unique_rel.clone());
            std::fs::create_dir_all(unique_rel.join("memory")).unwrap();
            std::fs::write(unique_rel.join("memory/USER.md"), "SECRET_REL_MEM\n").unwrap();
            std::fs::write(unique_rel.join("ok.txt"), "PUBLIC_REL_OK\n").unwrap();
            #[cfg(unix)]
            std::os::unix::fs::symlink(
                host_dir.path().join(".env"),
                unique_rel.join("env_alias.txt"),
            )
            .unwrap();

            let rel_tool = FileReadTool::new(unique_rel);
            let rel_list = rel_tool
                .execute(serde_json::json!({"path": "."}))
                .await
                .unwrap();
            let rel_list_text = rel_list.data["content"].as_str().unwrap();
            assert!(rel_list_text.contains("ok.txt"));
            assert!(!rel_list_text.contains("memory/"));
            assert!(!rel_list_text.contains("env_alias.txt"));

            let rel_search = rel_tool
                .execute(serde_json::json!({"path": ".", "query": "PUBLIC_REL_OK|SECRET_REL_MEM|DB_PASS"}))
                .await
                .unwrap();
            assert_eq!(rel_search.data["match_count"], serde_json::json!(1));
            assert!(
                rel_search.data["content"]
                    .as_str()
                    .unwrap()
                    .contains("PUBLIC_REL_OK")
            );
        }
    }

    #[tokio::test]
    async fn file_read_query_prefers_exact_phrase_and_symbols_over_loose_term_bag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.rs");
        std::fs::write(
            &path,
            "fn alpha_only() {}\nfn beta_only() {}\n// target phrase: alpha beta\nfn find_me(x: i32) -> i32 { x }\n",
        )
        .unwrap();
        let tool = FileReadTool::new(dir.path().to_path_buf());

        // Exact multi-word phrase must match only line 3, not lines 1 & 2 via loose token bag.
        let phrase_res = tool
            .execute(serde_json::json!({
                "path": path.to_str().unwrap(),
                "query": "alpha beta"
            }))
            .await
            .unwrap();
        assert_eq!(phrase_res.data["match_count"], serde_json::json!(1));
        assert!(
            phrase_res.data["content"]
                .as_str()
                .unwrap()
                .contains("alpha beta")
        );

        // Symbol-bearing query (`.` / `(`) must match exact symbol in directory search too.
        let sym_res = tool
            .execute(serde_json::json!({
                "path": dir.path().to_str().unwrap(),
                "query": "find_me("
            }))
            .await
            .unwrap();
        assert_eq!(sym_res.data["match_count"], serde_json::json!(1));
        assert!(
            sym_res.data["content"]
                .as_str()
                .unwrap()
                .contains("fn find_me(x: i32)")
        );
    }

    #[tokio::test]
    async fn missing_file_suggests_workspace_match_or_lists_root() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("KNOWLEDGE.md"), "stale").unwrap();
        std::fs::write(
            dir.path().join("ops_policy.yaml"),
            "coldroom_max_temp_c: 4.0",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("Site Docs")).unwrap();
        std::fs::write(dir.path().join("Site Docs/shift notes.md"), "notes").unwrap();
        std::fs::write(dir.path().join("devices.redb"), "bin").unwrap();

        let tool = FileReadTool::new(dir.path().to_path_buf());

        let m1 = tool
            .execute(serde_json::json!({ "path": "knowledge/KNOWLEDGE.md" }))
            .await
            .unwrap();
        assert!(!m1.success);
        let e1 = m1.error.unwrap();
        assert!(e1.contains("Found 'KNOWLEDGE.md'"), "{e1}");
        assert!(e1.contains("do not run 'find /'"), "{e1}");

        let m2 = tool
            .execute(serde_json::json!({ "path": "wrong/shift notes.md" }))
            .await
            .unwrap();
        assert!(!m2.success);
        assert!(
            m2.error
                .unwrap()
                .contains("Found 'Site Docs/shift notes.md'")
        );

        let m3 = tool
            .execute(serde_json::json!({ "path": "totally_missing.txt" }))
            .await
            .unwrap();
        assert!(!m3.success);
        let e3 = m3.error.unwrap();
        assert!(e3.contains("KNOWLEDGE.md"), "{e3}");
        assert!(e3.contains("ops_policy.yaml"), "{e3}");
        assert!(!e3.contains("devices.redb"), "{e3}");
    }
}

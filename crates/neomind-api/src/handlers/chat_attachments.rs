//! Structured chat reply attachments (v1).
//!
//! Server-side extraction of verified reply attachments from successful tool
//! executions in a turn:
//! - `media` (`image`): fallback `/api/images/...` outputs not already inlined in
//!   the assistant's markdown content;
//! - `card` (`device` | `rule` | `transform` | `agent`): high-signal write /
//!   execution outcomes (`created`, `updated`, `executed`);
//! - `chip` (`device` | `rule` | `transform` | `agent`): lightweight clickable
//!   references for read-only lookups (`queried`, `deleted`).
//!
//! Guarantees:
//! - LLM prose is never parsed for structured entity facts;
//! - entity IDs are hydrated against `ServerState` (non-existent IDs are dropped
//!   unless `deleted`);
//! - `list` commands never explode into per-item cards;
//! - same entity touched multiple times in a turn merges into a single entry,
//!   upgrading `queried` -> `created`/`updated`/`executed`;
//! - image URLs already rendered in markdown `![...](url)` are deduped.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::handlers::ServerState;

pub const ATTACHMENT_VERSION_V1: u32 = 1;
const MAX_MEDIA_ATTACHMENTS: usize = 8;
const MAX_CARD_ATTACHMENTS: usize = 12;
const MAX_CHIP_ATTACHMENTS: usize = 16;
const MAX_FILE_EDIT_SNIPPETS: usize = 8;
const MAX_FILE_EDIT_SNIPPET_CHARS: usize = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAttachmentKind {
    Image,
    Device,
    Rule,
    Transform,
    Agent,
    Dashboard,
    Skill,
    File,
}

impl ChatAttachmentKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Device => "device",
            Self::Rule => "rule",
            Self::Transform => "transform",
            Self::Agent => "agent",
            Self::Dashboard => "dashboard",
            Self::Skill => "skill",
            Self::File => "file",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAttachmentAction {
    Queried,
    Created,
    Updated,
    Executed,
    Deleted,
}

impl ChatAttachmentAction {
    fn priority(&self) -> u8 {
        match self {
            Self::Queried => 1,
            Self::Executed => 3,
            Self::Updated => 3,
            Self::Created => 4,
            Self::Deleted => 5,
        }
    }

    fn default_display(&self, kind: ChatAttachmentKind) -> ChatAttachmentDisplay {
        if kind == ChatAttachmentKind::Image {
            return ChatAttachmentDisplay::Media;
        }
        match self {
            Self::Created | Self::Updated | Self::Executed => ChatAttachmentDisplay::Card,
            Self::Queried | Self::Deleted => ChatAttachmentDisplay::Chip,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatAttachmentDisplay {
    Media,
    Card,
    Chip,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachmentStatus {
    pub label: String,
    /// Visual tone: "ok" | "warn" | "error" | "muted" | "running"
    pub tone: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatAttachment {
    pub id: String,
    pub version: u32,
    pub kind: ChatAttachmentKind,
    pub action: ChatAttachmentAction,
    pub display: ChatAttachmentDisplay,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<ChatAttachmentStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deep_link: Option<String>,
    pub snapshot: Value,
}

#[derive(Debug, Clone)]
struct PendingToolCall {
    tool: String,
    call_id: Option<String>,
    arguments: Value,
}

#[derive(Debug, Clone)]
struct EntityCandidate {
    kind: ChatAttachmentKind,
    entity_id: String,
    action: ChatAttachmentAction,
    fallback_title: Option<String>,
    extra_subtitle: Option<String>,
    order: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageOrigin {
    Produced,
    Queried,
}

#[derive(Debug, Clone)]
struct ImageCandidate {
    url: String,
    source_label: Option<String>,
    origin: ImageOrigin,
    order: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEditSnippet {
    pub old_string: String,
    pub new_string: String,
}

#[derive(Debug, Clone)]
struct FileCandidate {
    raw_path: String,
    action: ChatAttachmentAction,
    bytes_written: Option<u64>,
    edit_count: usize,
    edits: Vec<FileEditSnippet>,
    order: usize,
}

/// Accumulates tool starts/ends during a single assistant turn and extracts
/// candidate entities, files & images without touching LLM prose.
#[derive(Debug, Default)]
pub struct TurnAttachmentCollector {
    in_flight: Vec<PendingToolCall>,
    entities: HashMap<String, EntityCandidate>,
    images: HashMap<String, ImageCandidate>,
    superseded_sources: HashSet<String>,
    edit_lineage: HashMap<String, String>,
    edit_latest_by_root: HashMap<String, String>,
    files: HashMap<String, FileCandidate>,
    seq: usize,
}

fn is_resumed_operation_result(parsed: Option<&Value>, raw_result: &str) -> bool {
    let Some(v) = parsed else {
        // Fallback when a large cached/resumed result was truncated before closing `}`.
        let compact: String = raw_result.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.contains("\"_operation_resume\":true")
            || compact.contains("\"_not_reexecuted\":true")
        {
            return true;
        }
        if let Some(pos) = compact.find("\"_reused\":") {
            let rest = &compact[pos + "\"_reused\":".len()..];
            return rest.starts_with("true")
                || rest.starts_with('{')
                || rest.starts_with('[')
                || (rest.starts_with('"') && !rest.starts_with("\"\""));
        }
        return false;
    };
    let flag_true = |obj: &Value, key: &str| obj.get(key).and_then(Value::as_bool) == Some(true);
    let reused_active = |obj: &Value| match obj.get("_reused") {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(Value::Number(n)) => n.as_f64().is_some_and(|x| x != 0.0),
        _ => false,
    };
    let data = v.get("data");
    flag_true(v, "_operation_resume")
        || flag_true(v, "_not_reexecuted")
        || reused_active(v)
        || data.is_some_and(|d| {
            flag_true(d, "_operation_resume") || flag_true(d, "_not_reexecuted") || reused_active(d)
        })
}

fn is_zero_pixel_image_edit(parsed: Option<&Value>) -> bool {
    let Some(v) = parsed else {
        return false;
    };
    let Some(details) = v
        .get("operations_detail")
        .or_else(|| v.get("data").and_then(|d| d.get("operations_detail")))
        .and_then(Value::as_array)
    else {
        return false;
    };
    !details.is_empty()
        && details
            .iter()
            .all(|d| d.get("pixels_changed").and_then(Value::as_u64) == Some(0))
}

impl TurnAttachmentCollector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_tool_start(&mut self, tool: &str, arguments: &Value) {
        self.record_tool_start_with_id(tool, None, arguments);
    }

    pub fn record_tool_start_with_id(
        &mut self,
        tool: &str,
        call_id: Option<&str>,
        arguments: &Value,
    ) {
        self.in_flight.push(PendingToolCall {
            tool: tool.to_string(),
            call_id: call_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            arguments: arguments.clone(),
        });
    }

    pub fn record_tool_end(&mut self, tool: &str, result: &str, success: bool) {
        self.record_tool_end_with_id(tool, None, result, success);
    }

    pub fn record_tool_end_with_id(
        &mut self,
        tool: &str,
        call_id: Option<&str>,
        result: &str,
        success: bool,
    ) {
        let normalized_id = call_id.map(str::trim).filter(|s| !s.is_empty());
        let matched_idx = normalized_id
            .and_then(|cid| {
                self.in_flight
                    .iter()
                    .position(|p| p.call_id.as_deref() == Some(cid))
            })
            .or_else(|| self.in_flight.iter().position(|p| p.tool == tool));
        let args = matched_idx
            .map(|idx| self.in_flight.remove(idx).arguments)
            .unwrap_or(Value::Null);

        if !success || !tool_result_succeeded(tool, result) {
            return;
        }

        let parsed = serde_json::from_str::<Value>(result).ok();
        if is_resumed_operation_result(parsed.as_ref(), result) {
            return;
        }

        // 1. Extract durable `/api/images/...` outputs from tool results,
        //    skipping non-visual tools, metadata/input echoes, bulk exploratory
        //    CLI queries, and pre-edit sources superseded by `image_edit`.
        fn normalize_image_lineage_key(raw: &str) -> String {
            let trimmed = raw.trim();
            if trimmed.starts_with("/api/images/") {
                return trimmed
                    .split(['?', '#'])
                    .next()
                    .unwrap_or(trimmed)
                    .to_string();
            }
            let no_query = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
            let normalized = no_query.replace('\\', "/");
            let normalize_rel = |rest: &str| -> Option<String> {
                let clean = rest.trim_matches('/');
                if clean.is_empty() {
                    return None;
                }
                let parts: Vec<&str> = clean.split('/').collect();
                if !(parts.len() == 1 || parts.len() == 3) {
                    return None;
                }
                if parts
                    .iter()
                    .any(|p| p.is_empty() || *p == "." || *p == ".." || p.starts_with('.'))
                {
                    return None;
                }
                Some(format!("/api/images/{clean}"))
            };
            let custom_images_prefix = neomind_core::paths::images_dir()
                .to_string_lossy()
                .replace('\\', "/");
            let custom_images_prefix = custom_images_prefix.trim_end_matches('/');
            if !custom_images_prefix.is_empty()
                && let Some(rest) = normalized
                    .strip_prefix(custom_images_prefix)
                    .and_then(|r| r.strip_prefix('/'))
                && let Some(url) = normalize_rel(rest)
            {
                return url;
            }
            if let Some(pos) = normalized.rfind("/images/")
                && let Some(url) = normalize_rel(&normalized[pos + "/images/".len()..])
            {
                return url;
            }
            if let Some(rest) = normalized
                .strip_prefix("$NEOMIND_IMAGES_DIR/")
                .or_else(|| normalized.strip_prefix("${NEOMIND_IMAGES_DIR}/"))
                && let Some(url) = normalize_rel(rest)
            {
                return url;
            }
            trimmed.to_string()
        }

        fn derive_image_edit_source_key(parsed: Option<&Value>, args: &Value) -> String {
            use sha2::{Digest, Sha256};

            if let Some(src) = parsed
                .and_then(|v| {
                    v.get("source_image")
                        .or_else(|| v.get("data").and_then(|d| d.get("source_image")))
                })
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.to_ascii_lowercase().starts_with("data:"))
            {
                return normalize_image_lineage_key(src);
            }

            if let Some(raw_arg) = args
                .get("image")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if raw_arg.to_ascii_lowercase().starts_with("data:") || raw_arg.len() > 256 {
                    let mut hasher = Sha256::new();
                    hasher.update(raw_arg.as_bytes());
                    return format!("data-sha256:{}", hex::encode(hasher.finalize()));
                }
                return normalize_image_lineage_key(raw_arg);
            }

            "__default_image_edit__".to_string()
        }
        let is_annotated_vision = tool == "vision"
            && parsed.as_ref().is_some_and(|v| {
                v.get("annotated").and_then(Value::as_bool) == Some(true)
                    || v.get("data")
                        .and_then(|d| d.get("annotated"))
                        .and_then(Value::as_bool)
                        == Some(true)
            });
        if tool == "image_edit" || is_annotated_vision {
            if is_zero_pixel_image_edit(parsed.as_ref()) {
                return;
            }
            let out_url = parsed
                .as_ref()
                .and_then(|v| {
                    v.get("url")
                        .or_else(|| v.get("data").and_then(|d| d.get("url")))
                })
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|u| is_valid_image_url(u))
                .map(str::to_string)
                .or_else(|| {
                    extract_image_urls_from_tool_result(result)
                        .into_iter()
                        .next()
                });
            if let Some(out_url) = out_url {
                let src_key = derive_image_edit_source_key(parsed.as_ref(), &args);
                let root_key = self
                    .edit_lineage
                    .get(&src_key)
                    .cloned()
                    .unwrap_or_else(|| src_key.clone());
                self.edit_lineage.insert(out_url.clone(), root_key.clone());
                if let Some(out_path) = parsed
                    .as_ref()
                    .and_then(|v| {
                        v.get("path")
                            .or_else(|| v.get("data").and_then(|d| d.get("path")))
                    })
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|p| !p.is_empty())
                {
                    let norm_path = normalize_image_lineage_key(out_path);
                    self.edit_lineage
                        .insert(out_path.to_string(), root_key.clone());
                    self.edit_lineage.insert(norm_path, root_key.clone());
                }
                if src_key != out_url {
                    self.images.remove(&src_key);
                    self.superseded_sources.insert(src_key);
                }
                if root_key != out_url {
                    self.images.remove(&root_key);
                    self.superseded_sources.insert(root_key.clone());
                }
                if let Some(prev_url) = self.edit_latest_by_root.insert(root_key, out_url.clone())
                    && prev_url != out_url
                {
                    self.images.remove(&prev_url);
                    self.superseded_sources.insert(prev_url);
                }
                self.upsert_image(
                    out_url,
                    derive_image_source_label(tool, &args),
                    ImageOrigin::Produced,
                );
            }
        } else if !tool_skips_image_extraction(tool) {
            let cmd_opt = if tool == "shell" {
                args.get("command").and_then(Value::as_str)
            } else {
                None
            };
            let skip_shell = cmd_opt.is_some_and(should_skip_shell_image_extraction);
            if !skip_shell {
                let input_urls: HashSet<String> = match cmd_opt {
                    Some(cmd) if shell_command_is_extension_invoke(cmd) => {
                        let mut urls: HashSet<String> =
                            extract_image_urls(cmd).into_iter().collect();
                        if let Some(params) = args.get("params") {
                            let serialized = params.to_string();
                            urls.extend(extract_image_urls(&serialized));
                            let mut raw_strings = Vec::new();
                            fn collect_param_strings(v: &Value, out: &mut Vec<String>) {
                                match v {
                                    Value::String(s) => out.push(s.clone()),
                                    Value::Array(arr) => {
                                        for item in arr {
                                            collect_param_strings(item, out);
                                        }
                                    }
                                    Value::Object(map) => {
                                        for val in map.values() {
                                            collect_param_strings(val, out);
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            collect_param_strings(params, &mut raw_strings);
                            for s in raw_strings {
                                let norm = normalize_image_lineage_key(&s);
                                if norm.starts_with("/api/images/") {
                                    urls.insert(norm);
                                }
                            }
                        }
                        urls
                    }
                    _ => HashSet::new(),
                };
                let source_label = derive_image_source_label(tool, &args);
                for url in extract_image_urls_from_tool_result(result) {
                    if input_urls.contains(&url) {
                        continue;
                    }
                    let origin = classify_image_origin(tool, &args, &url);
                    self.upsert_image(url, source_label.clone(), origin);
                }
            }
        }

        // 2. Extract file candidate from `file_write` / `file_edit` (never `file_read`).
        if tool == "file_write" {
            self.record_file_write(&args, result);
        } else if tool == "file_edit" {
            self.record_file_edit(&args, result);
        } else if tool == "shell" {
            // 3. Extract entity candidate from `shell` (neomind CLI) or direct domain tool.
            if let Some(cmd) = args.get("command").and_then(|v| v.as_str())
                && let Some((kind, action, entity_id, fallback_title, extra_subtitle)) =
                    extract_from_shell_command(cmd, result)
            {
                self.upsert_entity(kind, entity_id, action, fallback_title, extra_subtitle);
            }
        } else if let Some((kind, action, entity_id, fallback_title)) =
            extract_from_domain_tool(tool, &args, result)
        {
            self.upsert_entity(kind, entity_id, action, fallback_title, None);
        }
    }

    fn record_file_write(&mut self, args: &Value, result: &str) {
        let parsed = serde_json::from_str::<Value>(result).ok();
        if parsed
            .as_ref()
            .and_then(|v| v.get("identical"))
            .and_then(Value::as_bool)
            == Some(true)
        {
            return;
        }
        let Some(path) = extract_file_tool_path(args, parsed.as_ref()) else {
            return;
        };
        let created = parsed
            .as_ref()
            .and_then(|v| v.get("created"))
            .and_then(Value::as_bool)
            == Some(true);
        let action = if created {
            ChatAttachmentAction::Created
        } else {
            ChatAttachmentAction::Updated
        };
        let bytes_written = parsed
            .as_ref()
            .and_then(|v| v.get("bytes_written"))
            .and_then(Value::as_u64);
        self.upsert_file(path, action, bytes_written, 0, Vec::new());
    }

    fn record_file_edit(&mut self, args: &Value, result: &str) {
        let parsed = serde_json::from_str::<Value>(result).ok();
        let Some(path) = extract_file_tool_path(args, parsed.as_ref()) else {
            return;
        };
        let edits = extract_file_edit_snippets(args);
        let edit_count = parsed
            .as_ref()
            .and_then(|v| v.get("edits_applied"))
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(edits.len());
        self.upsert_file(path, ChatAttachmentAction::Updated, None, edit_count, edits);
    }

    fn upsert_file(
        &mut self,
        raw_path: String,
        action: ChatAttachmentAction,
        bytes_written: Option<u64>,
        edit_count: usize,
        edits: Vec<FileEditSnippet>,
    ) {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = trimmed
            .replace('\\', "/")
            .trim_start_matches("./")
            .to_string();
        if key.is_empty() {
            return;
        }
        // Temporary scratch scripts (e.g. `tmp/scan_lan.py` or `/tmp/probe.py`)
        // already appear in the execution timeline step and must not clutter the
        // reply's Changed files footer. `<data_dir>/tmp/...` is filtered after
        // path resolution in `finalize_turn_attachments` so nested `tmp` folders
        // inside legitimate project subdirectories (e.g. `scripts/tmp/foo.py`)
        // are preserved.
        let is_tmp_scratch = key == "tmp"
            || key.starts_with("tmp/")
            || ((key.starts_with("/tmp/") || key.starts_with("/private/tmp/"))
                && !key.contains("/.tmp")
                && !key.starts_with("/tmp/neomind-")
                && !key.starts_with("/private/tmp/neomind-"));
        if is_tmp_scratch {
            return;
        }
        self.seq += 1;
        let order = self.seq;
        match self.files.get_mut(&key) {
            Some(existing) => {
                if action.priority() >= existing.action.priority() {
                    existing.action = action;
                }
                if bytes_written.is_some() {
                    existing.bytes_written = bytes_written;
                }
                existing.edit_count = existing.edit_count.saturating_add(edit_count);
                append_capped_edits(&mut existing.edits, edits);
            }
            None => {
                let mut capped_edits = Vec::new();
                append_capped_edits(&mut capped_edits, edits);
                self.files.insert(
                    key,
                    FileCandidate {
                        raw_path: trimmed.to_string(),
                        action,
                        bytes_written,
                        edit_count,
                        edits: capped_edits,
                        order,
                    },
                );
            }
        }
    }

    fn upsert_entity(
        &mut self,
        kind: ChatAttachmentKind,
        entity_id: String,
        action: ChatAttachmentAction,
        fallback_title: Option<String>,
        extra_subtitle: Option<String>,
    ) {
        let trimmed = entity_id.trim();
        if trimmed.is_empty()
            || trimmed.len() > 160
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains("..")
            || trimmed.contains('?')
            || trimmed.contains('#')
            || trimmed.chars().any(char::is_whitespace)
        {
            return;
        }
        let key = format!("{}:{}", kind.as_str(), trimmed);
        self.seq += 1;
        let order = self.seq;
        match self.entities.get_mut(&key) {
            Some(existing) => {
                if action.priority() >= existing.action.priority() {
                    existing.action = action;
                    if extra_subtitle.is_some() {
                        existing.extra_subtitle = extra_subtitle;
                    }
                }
                if existing.fallback_title.is_none() {
                    existing.fallback_title = fallback_title;
                }
            }
            None => {
                self.entities.insert(
                    key,
                    EntityCandidate {
                        kind,
                        entity_id: trimmed.to_string(),
                        action,
                        fallback_title,
                        extra_subtitle,
                        order,
                    },
                );
            }
        }
    }

    fn upsert_image(&mut self, url: String, source_label: Option<String>, origin: ImageOrigin) {
        if self.superseded_sources.contains(&url) {
            return;
        }
        if let Some(existing) = self.images.get_mut(&url) {
            if origin == ImageOrigin::Produced {
                existing.origin = ImageOrigin::Produced;
                if source_label.is_some() {
                    existing.source_label = source_label;
                }
            } else if existing.source_label.is_none() {
                existing.source_label = source_label;
            }
            return;
        }
        self.seq += 1;
        self.images.insert(
            url.clone(),
            ImageCandidate {
                url,
                source_label,
                origin,
                order: self.seq,
            },
        );
    }

    pub fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.images.is_empty() && self.files.is_empty()
    }
}

/// Finalize collected candidates into verified, hydrated, deduped attachments.
pub async fn finalize_turn_attachments(
    state: &ServerState,
    collector: TurnAttachmentCollector,
    final_content: &str,
) -> Vec<ChatAttachment> {
    if collector.is_empty() {
        return Vec::new();
    }

    // 1. Media attachments — verify disk existence, dedupe against images
    //    already rendered in markdown, and when the model already selected valid
    //    markdown image(s) inline, keep only un-inlined `Produced` outputs so
    //    exploratory `Queried` thumbnails do not clutter the footer.
    let inlined_images = extract_markdown_image_urls(final_content);
    let mut has_valid_inlined_image = false;
    for u in &inlined_images {
        if super::images::is_served_image_present_async(&state.data_dir, u).await {
            has_valid_inlined_image = true;
            break;
        }
    }
    let mut image_candidates: Vec<ImageCandidate> = Vec::new();
    for img in collector.images.into_values() {
        if inlined_images.contains(&img.url) {
            continue;
        }
        if has_valid_inlined_image && img.origin != ImageOrigin::Produced {
            continue;
        }
        if super::images::is_served_image_present_async(&state.data_dir, &img.url).await {
            image_candidates.push(img);
        }
    }
    image_candidates.sort_by_key(|c| c.order);

    let mut media: Vec<ChatAttachment> = image_candidates
        .into_iter()
        .take(MAX_MEDIA_ATTACHMENTS)
        .map(|img| {
            let filename = img.url.rsplit('/').next().unwrap_or("image").to_string();
            let action = match img.origin {
                ImageOrigin::Produced => ChatAttachmentAction::Created,
                ImageOrigin::Queried => ChatAttachmentAction::Queried,
            };
            ChatAttachment {
                id: format!("image:{}", img.url),
                version: ATTACHMENT_VERSION_V1,
                kind: ChatAttachmentKind::Image,
                action,
                display: ChatAttachmentDisplay::Media,
                entity_id: None,
                title: img.source_label.clone().unwrap_or(filename),
                subtitle: Some(img.url.clone()),
                status: None,
                image_url: Some(img.url.clone()),
                deep_link: None,
                snapshot: json!({
                    "url": img.url,
                    "source": img.source_label,
                }),
            }
        })
        .collect();

    // 2. Entity & file candidates — hydrate authoritatively against ServerState.
    let mut entity_candidates: Vec<EntityCandidate> = collector.entities.into_values().collect();
    entity_candidates.sort_by_key(|c| c.order);

    let mut ordered_cards: Vec<(usize, ChatAttachment)> = Vec::new();
    let mut chips: Vec<ChatAttachment> = Vec::new();

    for cand in entity_candidates {
        let order = cand.order;
        if let Some(att) = hydrate_entity(state, cand).await {
            match att.display {
                ChatAttachmentDisplay::Card => ordered_cards.push((order, att)),
                ChatAttachmentDisplay::Chip => {
                    if chips.len() < MAX_CHIP_ATTACHMENTS {
                        chips.push(att);
                    }
                }
                ChatAttachmentDisplay::Media => {
                    if media.len() < MAX_MEDIA_ATTACHMENTS {
                        media.push(att);
                    }
                }
            }
        }
    }

    // 3. File candidates — validate against PathValidator + internal denylist,
    //    merge canonical duplicates (e.g. relative vs absolute path), and build cards.
    if !collector.files.is_empty() {
        let mut file_candidates: Vec<FileCandidate> = collector.files.into_values().collect();
        file_candidates.sort_by_key(|c| c.order);

        struct MergedFile {
            resolved: super::chat_files::ResolvedWorkspaceFile,
            action: ChatAttachmentAction,
            edit_count: usize,
            edits: Vec<FileEditSnippet>,
            order: usize,
        }

        let data_tmp = state.data_dir.join("tmp");
        let canonical_data_tmp = data_tmp.canonicalize().ok();
        let mut by_canonical: HashMap<String, MergedFile> = HashMap::new();
        for cand in file_candidates {
            let Ok(resolved) =
                super::chat_files::resolve_safe_preview_path(&state.data_dir, &cand.raw_path)
            else {
                continue;
            };
            if resolved.display_path == "tmp"
                || resolved.display_path.starts_with("tmp/")
                || resolved.absolute_path.starts_with(&data_tmp)
                || canonical_data_tmp
                    .as_ref()
                    .is_some_and(|ct| resolved.absolute_path.starts_with(ct))
            {
                continue;
            }
            let canonical_key = resolved.display_path.clone();
            match by_canonical.get_mut(&canonical_key) {
                Some(existing) => {
                    if cand.action.priority() >= existing.action.priority() {
                        existing.action = cand.action;
                    }
                    existing.edit_count = existing.edit_count.saturating_add(cand.edit_count);
                    append_capped_edits(&mut existing.edits, cand.edits);
                }
                None => {
                    by_canonical.insert(
                        canonical_key,
                        MergedFile {
                            resolved,
                            action: cand.action,
                            edit_count: cand.edit_count,
                            edits: cand.edits,
                            order: cand.order,
                        },
                    );
                }
            }
        }

        let mut merged_files: Vec<MergedFile> = by_canonical.into_values().collect();
        merged_files.sort_by_key(|f| f.order);

        for f in merged_files {
            let Ok(meta) = std::fs::metadata(&f.resolved.absolute_path) else {
                continue;
            };
            let size = meta.len();
            let mtime_ms = super::chat_files::metadata_mtime_ms(&meta);
            let size_label = format_file_size(size);
            let subtitle = match f.resolved.display_path.rsplit_once('/') {
                Some((dir, _)) if !dir.is_empty() => Some(format!("{dir} · {size_label}")),
                _ => Some(size_label),
            };
            let language = super::chat_files::detect_language(
                &f.resolved.file_name,
                f.resolved.extension.as_deref(),
            );
            let mut snapshot = json!({
                "path": f.resolved.display_path,
                "fileName": f.resolved.file_name,
                "extension": f.resolved.extension,
                "language": language,
                "size": size,
                "mtimeMs": mtime_ms,
                "editCount": f.edit_count,
            });
            if !f.edits.is_empty() {
                snapshot["edits"] = json!(f.edits);
            }

            ordered_cards.push((
                f.order,
                ChatAttachment {
                    id: format!("file:{}", f.resolved.display_path),
                    version: ATTACHMENT_VERSION_V1,
                    kind: ChatAttachmentKind::File,
                    action: f.action,
                    display: ChatAttachmentDisplay::Card,
                    entity_id: Some(f.resolved.display_path),
                    title: f.resolved.file_name,
                    subtitle,
                    status: None,
                    image_url: None,
                    deep_link: None,
                    snapshot,
                },
            ));
        }
    }

    ordered_cards.sort_by_key(|(order, _)| *order);
    let mut cards: Vec<ChatAttachment> = ordered_cards
        .into_iter()
        .take(MAX_CARD_ATTACHMENTS)
        .map(|(_, att)| att)
        .collect();

    let mut out = Vec::with_capacity(media.len() + cards.len() + chips.len());
    out.append(&mut media);
    out.append(&mut cards);
    out.append(&mut chips);
    out
}

async fn hydrate_entity(state: &ServerState, cand: EntityCandidate) -> Option<ChatAttachment> {
    let display = cand.action.default_display(cand.kind);
    let id = format!("{}:{}", cand.kind.as_str(), cand.entity_id);

    match cand.kind {
        ChatAttachmentKind::Device => {
            match state
                .devices
                .service
                .get_device_with_template(&cand.entity_id)
                .await
            {
                Ok((config, _template)) => {
                    let status = state
                        .devices
                        .service
                        .get_device_status(&cand.entity_id)
                        .await;
                    let is_online =
                        matches!(status.status, neomind_devices::ConnectionStatus::Connected);
                    let title = if config.name.trim().is_empty() {
                        cand.entity_id.clone()
                    } else {
                        config.name.clone()
                    };
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        let mut parts = Vec::new();
                        if !config.device_type.is_empty() {
                            parts.push(config.device_type.clone());
                        }
                        if !config.adapter_type.is_empty() {
                            parts.push(config.adapter_type.clone());
                        }
                        if parts.is_empty() {
                            None
                        } else {
                            Some(parts.join(" · "))
                        }
                    });
                    Some(ChatAttachment {
                        id,
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Device,
                        action: cand.action,
                        display,
                        entity_id: Some(cand.entity_id.clone()),
                        title,
                        subtitle,
                        status: Some(ChatAttachmentStatus {
                            label: if is_online {
                                "online".into()
                            } else {
                                "offline".into()
                            },
                            tone: if is_online {
                                "ok".into()
                            } else {
                                "muted".into()
                            },
                        }),
                        image_url: None,
                        deep_link: Some(format!("/devices/{}", cand.entity_id)),
                        snapshot: json!({
                            "deviceId": config.device_id,
                            "name": config.name,
                            "deviceType": config.device_type,
                            "adapterType": config.adapter_type,
                            "online": is_online,
                            "lastSeen": config.last_seen,
                        }),
                    })
                }
                Err(_) if cand.action == ChatAttachmentAction::Deleted => {
                    Some(deleted_attachment(id, cand, Some("/devices".to_string())))
                }
                Err(_) => None,
            }
        }
        ChatAttachmentKind::Rule => {
            let parsed_id = neomind_rules::RuleId::from_string(&cand.entity_id).ok();
            let rule = match parsed_id {
                Some(ref rid) => state.automation.rule_engine.get_rule(rid).await,
                None => None,
            };
            match rule {
                Some(rule) => {
                    let title = if rule.name.trim().is_empty() {
                        cand.entity_id.clone()
                    } else {
                        rule.name.clone()
                    };
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        if rule.state.trigger_count > 0 {
                            Some(format!("triggers: {}", rule.state.trigger_count))
                        } else {
                            None
                        }
                    });
                    Some(ChatAttachment {
                        id,
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Rule,
                        action: cand.action,
                        display,
                        entity_id: Some(cand.entity_id.clone()),
                        title,
                        subtitle,
                        status: Some(ChatAttachmentStatus {
                            label: if rule.enabled {
                                "enabled".into()
                            } else {
                                "disabled".into()
                            },
                            tone: if rule.enabled {
                                "ok".into()
                            } else {
                                "muted".into()
                            },
                        }),
                        image_url: None,
                        deep_link: Some("/automation".to_string()),
                        snapshot: json!({
                            "id": cand.entity_id,
                            "name": rule.name,
                            "enabled": rule.enabled,
                            "triggerCount": rule.state.trigger_count,
                            "lastTriggered": rule.state.last_triggered.map(|t| t.to_rfc3339()),
                        }),
                    })
                }
                None if cand.action == ChatAttachmentAction::Deleted => Some(deleted_attachment(
                    id,
                    cand,
                    Some("/automation".to_string()),
                )),
                None => None,
            }
        }
        ChatAttachmentKind::Transform => {
            let store = state.automation.automation_store.as_ref();
            let found = match store {
                Some(s) => s.get_automation(&cand.entity_id).await.ok().flatten(),
                None => None,
            };
            match found {
                Some(t) => {
                    let title = if t.metadata.name.trim().is_empty() {
                        cand.entity_id.clone()
                    } else {
                        t.metadata.name.clone()
                    };
                    let scope = t.scope.as_str().to_string();
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        if scope.is_empty() {
                            None
                        } else {
                            Some(scope.clone())
                        }
                    });
                    Some(ChatAttachment {
                        id,
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Transform,
                        action: cand.action,
                        display,
                        entity_id: Some(cand.entity_id.clone()),
                        title,
                        subtitle,
                        status: Some(ChatAttachmentStatus {
                            label: if t.metadata.enabled {
                                "enabled".into()
                            } else {
                                "disabled".into()
                            },
                            tone: if t.metadata.enabled {
                                "ok".into()
                            } else {
                                "muted".into()
                            },
                        }),
                        image_url: None,
                        deep_link: Some("/automation/transforms".to_string()),
                        snapshot: json!({
                            "id": t.metadata.id,
                            "name": t.metadata.name,
                            "enabled": t.metadata.enabled,
                            "scope": scope,
                            "description": truncate_chars(&t.metadata.description, 200),
                        }),
                    })
                }
                None if cand.action == ChatAttachmentAction::Deleted => Some(deleted_attachment(
                    id,
                    cand,
                    Some("/automation/transforms".to_string()),
                )),
                None => None,
            }
        }
        ChatAttachmentKind::Agent => {
            let rt = state.require_clean_slate().await.ok();
            let found = if let Some(ref r) = rt {
                let _ = r.ensure_loaded(&cand.entity_id);
                r.get(&cand.entity_id).ok()
            } else {
                None
            };
            match (rt, found) {
                (Some(rt), Some((spec, _plan))) => {
                    let raw_status = rt
                        .runtime_status(&spec.id)
                        .map(|s| format!("{s:?}").to_lowercase())
                        .unwrap_or_else(|| "idle".into());
                    let tone = match raw_status.as_str() {
                        "executing" | "running" => "running",
                        "active" | "idle" | "ready" => "ok",
                        "error" | "failed" => "error",
                        "paused" | "disabled" => "muted",
                        _ => "muted",
                    };
                    let title = if spec.name.trim().is_empty() {
                        cand.entity_id.clone()
                    } else {
                        spec.name.clone()
                    };
                    let desc = spec.description.as_deref().unwrap_or("").trim();
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        if desc.is_empty() {
                            None
                        } else {
                            Some(truncate_chars(desc, 72))
                        }
                    });
                    Some(ChatAttachment {
                        id,
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Agent,
                        action: cand.action,
                        display,
                        entity_id: Some(cand.entity_id.clone()),
                        title,
                        subtitle,
                        status: Some(ChatAttachmentStatus {
                            label: raw_status.clone(),
                            tone: tone.to_string(),
                        }),
                        image_url: None,
                        deep_link: Some("/agents".to_string()),
                        snapshot: json!({
                            "id": spec.id,
                            "name": spec.name,
                            "status": raw_status,
                            "description": truncate_chars(desc, 200),
                        }),
                    })
                }
                _ if cand.action == ChatAttachmentAction::Deleted => {
                    Some(deleted_attachment(id, cand, Some("/agents".to_string())))
                }
                _ => None,
            }
        }
        ChatAttachmentKind::Dashboard => {
            let loaded = match state.dashboard_store.load(&cand.entity_id) {
                Ok(Some(d)) => Some(d),
                Ok(None) => state
                    .dashboard_store
                    .list_all()
                    .ok()
                    .and_then(|all| all.into_iter().find(|d| d.name == cand.entity_id)),
                Err(_) => None,
            };
            match loaded {
                Some(d) => {
                    let canonical_id = d.id.clone();
                    let title = if d.name.trim().is_empty() {
                        canonical_id.clone()
                    } else {
                        d.name.clone()
                    };
                    let comp_count = d.components.len();
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        Some(format!(
                            "{} component{}",
                            comp_count,
                            if comp_count == 1 { "" } else { "s" }
                        ))
                    });
                    Some(ChatAttachment {
                        id: format!("dashboard:{}", canonical_id),
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Dashboard,
                        action: cand.action,
                        display,
                        entity_id: Some(canonical_id.clone()),
                        title,
                        subtitle,
                        status: None,
                        image_url: None,
                        deep_link: Some(format!("/visual-dashboard/{}", canonical_id)),
                        snapshot: json!({
                            "id": canonical_id,
                            "name": d.name,
                            "description": d.description,
                            "componentCount": comp_count,
                            "isDefault": d.is_default.unwrap_or(false),
                            "updatedAt": d.updated_at,
                        }),
                    })
                }
                None if cand.action == ChatAttachmentAction::Deleted => Some(deleted_attachment(
                    id,
                    cand,
                    Some("/visual-dashboard".to_string()),
                )),
                None => None,
            }
        }
        ChatAttachmentKind::Skill => {
            use neomind_agent::skills::types::{SkillCategory, SkillOrigin};
            let registry = state.agents.session_manager.skill_registry();
            let guard = registry.read().await;
            let loaded = guard
                .get(&cand.entity_id)
                .or_else(|| guard.resolve_alias(&cand.entity_id));
            match loaded {
                Some(skill) => {
                    // Builtin workflow guides are loaded internally on routine turns;
                    // only surface queried chips for custom user skills, while
                    // explicit create/update always render cards.
                    if cand.action == ChatAttachmentAction::Queried
                        && skill.metadata.origin == SkillOrigin::Builtin
                    {
                        return None;
                    }
                    let canonical_id = skill.metadata.id.clone();
                    let title = if skill.metadata.name.trim().is_empty() {
                        canonical_id.clone()
                    } else {
                        skill.metadata.name.clone()
                    };
                    let category = match skill.metadata.category {
                        SkillCategory::Device => "device",
                        SkillCategory::Rule => "rule",
                        SkillCategory::Agent => "agent",
                        SkillCategory::Message => "message",
                        SkillCategory::Extension => "extension",
                        SkillCategory::General => "general",
                    };
                    let desc_source = if !skill.metadata.summary.trim().is_empty() {
                        skill.metadata.summary.trim()
                    } else {
                        skill.metadata.description.trim()
                    };
                    let subtitle = cand.extra_subtitle.or_else(|| {
                        if !desc_source.is_empty() {
                            Some(truncate_chars(desc_source, 72))
                        } else {
                            Some(category.to_string())
                        }
                    });
                    let (label, tone) = match skill.metadata.origin {
                        SkillOrigin::Builtin => ("builtin", "muted"),
                        SkillOrigin::Extension => ("extension", "info"),
                        SkillOrigin::User => ("custom", "ok"),
                    };
                    Some(ChatAttachment {
                        id: format!("skill:{}", canonical_id),
                        version: ATTACHMENT_VERSION_V1,
                        kind: ChatAttachmentKind::Skill,
                        action: cand.action,
                        display,
                        entity_id: Some(canonical_id.clone()),
                        title,
                        subtitle,
                        status: Some(ChatAttachmentStatus {
                            label: label.into(),
                            tone: tone.into(),
                        }),
                        image_url: None,
                        deep_link: Some("/agents/skills".to_string()),
                        snapshot: json!({
                            "id": canonical_id,
                            "name": skill.metadata.name,
                            "category": category,
                            "origin": skill.metadata.origin.as_str(),
                            "priority": skill.metadata.priority,
                            "tokenBudget": skill.metadata.token_budget,
                            "keywords": skill.metadata.triggers.keywords,
                            "bodyLength": skill.body.len(),
                        }),
                    })
                }
                None if cand.action == ChatAttachmentAction::Deleted => Some(deleted_attachment(
                    id,
                    cand,
                    Some("/agents/skills".to_string()),
                )),
                None => None,
            }
        }
        ChatAttachmentKind::Image | ChatAttachmentKind::File => None,
    }
}

fn deleted_attachment(
    id: String,
    cand: EntityCandidate,
    deep_link: Option<String>,
) -> ChatAttachment {
    let title = cand
        .fallback_title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cand.entity_id.clone());
    ChatAttachment {
        id,
        version: ATTACHMENT_VERSION_V1,
        kind: cand.kind,
        action: ChatAttachmentAction::Deleted,
        display: ChatAttachmentDisplay::Chip,
        entity_id: Some(cand.entity_id.clone()),
        title,
        subtitle: None,
        status: Some(ChatAttachmentStatus {
            label: "deleted".into(),
            tone: "muted".into(),
        }),
        image_url: None,
        deep_link,
        snapshot: json!({
            "id": cand.entity_id,
            "deleted": true,
        }),
    }
}

// ============================================================================
// Parsing Helpers (pure, unit-testable)
// ============================================================================

fn tool_result_succeeded(tool: &str, result: &str) -> bool {
    let Ok(val) = serde_json::from_str::<Value>(result) else {
        return true;
    };
    let Some(obj) = val.as_object() else {
        return true;
    };
    if tool == "shell" || obj.contains_key("exit_code") || obj.contains_key("timed_out") {
        if obj.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
            return false;
        }
        if let Some(code) = obj.get("exit_code").and_then(|v| v.as_i64())
            && code != 0
        {
            return false;
        }
        // Check inner CLI JSON envelope in stdout if present.
        if let Some(stdout) = obj.get("stdout").and_then(|v| v.as_str())
            && let Ok(inner) = serde_json::from_str::<Value>(stdout.trim())
        {
            if inner.get("success").and_then(|v| v.as_bool()) == Some(false) {
                return false;
            }
            if json_reports_sent_false(&inner) {
                return false;
            }
        }
    }
    if obj.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return false;
    }
    if json_reports_sent_false(&val) {
        return false;
    }
    if let Some(err) = obj.get("error")
        && err.is_string()
        && !err.as_str().unwrap_or("").is_empty()
    {
        return false;
    }
    true
}

fn json_reports_sent_false(val: &Value) -> bool {
    if val.get("sent").and_then(|v| v.as_bool()) == Some(false) {
        return true;
    }
    val.get("data")
        .and_then(|d| d.get("sent"))
        .and_then(|v| v.as_bool())
        == Some(false)
}

/// Skip leading global CLI flags after `neomind` (e.g. `neomind --json device get ...`)
/// and return the index of `<domain>`.
fn neomind_domain_index(tokens: &[String]) -> Option<usize> {
    if tokens.first().map(String::as_str) != Some("neomind") {
        return None;
    }
    let mut i = 1;
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if matches!(tok, "--json" | "-j" | "--human" | "--quiet" | "-q") {
            i += 1;
        } else if matches!(tok, "--url" | "--token" | "--api-key" | "--format" | "-f") {
            i += 2;
        } else if tok.starts_with("--") && tok.contains('=') {
            i += 1;
        } else {
            return Some(i);
        }
    }
    None
}

fn tool_skips_image_extraction(tool: &str) -> bool {
    matches!(
        tool,
        "file_read"
            | "file_write"
            | "file_edit"
            | "memory"
            | "skill"
            | "vision"
            | "web_search"
            | "web_fetch"
            | "task"
    )
}

fn is_shell_formatting_wrapper(first_tok: &str) -> bool {
    let bin = first_tok.rsplit('/').next().unwrap_or(first_tok);
    matches!(
        bin,
        "echo"
            | "printf"
            | "head"
            | "tail"
            | "cat"
            | "jq"
            | "grep"
            | "rg"
            | "sed"
            | "awk"
            | "wc"
            | "sort"
            | "uniq"
            | "tr"
            | "cut"
            | "true"
            | "false"
            | ":"
    )
}

fn is_non_visual_neomind_verb(verb: &str) -> bool {
    matches!(
        verb,
        "list"
            | "types"
            | "virtual-metrics"
            | "data-sources"
            | "plan-preview"
            | "drafts"
            | "control"
            | "send-command"
            | "command"
            | "delete"
            | "remove"
            | "enable"
            | "disable"
            | "create"
            | "update"
            | "add"
            | "add-components"
            | "update-component"
            | "remove-components"
            | "executions"
            | "latest-execution"
            | "conversation"
            | "memory"
            | "explain"
            | "status"
            | "send-message"
            | "write-metric"
            | "share"
    )
}

fn should_skip_shell_image_extraction(cmd: &str) -> bool {
    let segments = split_shell_segments(cmd);
    if segments.is_empty() {
        return false;
    }
    let mut has_neomind = false;
    for seg in segments {
        let Some(tokens) = tokenize_simple_command(seg.trim()) else {
            return false;
        };
        let Some(first) = tokens.first().map(String::as_str) else {
            continue;
        };
        if let Some(dom_idx) = neomind_domain_index(&tokens) {
            has_neomind = true;
            let verb = tokens.get(dom_idx + 1).map(String::as_str).unwrap_or("");
            if !is_non_visual_neomind_verb(verb) {
                return false;
            }
        } else if !is_shell_formatting_wrapper(first) {
            return false;
        }
    }
    has_neomind
}

fn shell_command_is_extension_invoke(cmd: &str) -> bool {
    split_shell_segments(cmd).into_iter().any(|seg| {
        tokenize_simple_command(seg.trim()).is_some_and(|tokens| {
            neomind_domain_index(&tokens).is_some_and(|dom_idx| {
                tokens[dom_idx] == "extension"
                    && tokens.get(dom_idx + 1).map(String::as_str) == Some("invoke")
            })
        })
    })
}

fn classify_image_origin(tool: &str, args: &Value, url: &str) -> ImageOrigin {
    if tool == "image_edit" {
        return ImageOrigin::Produced;
    }
    let is_three_segment = url
        .strip_prefix("/api/images/")
        .is_some_and(|rest| rest.split('/').count() == 3);
    if tool == "vision"
        && args.get("annotate").and_then(Value::as_bool) == Some(true)
        && !is_three_segment
    {
        return ImageOrigin::Produced;
    }
    if tool == "device" {
        return ImageOrigin::Queried;
    }
    if tool == "shell"
        && let Some(cmd) = args.get("command").and_then(Value::as_str)
    {
        let mut saw_neomind = false;
        let mut saw_custom = false;
        let mut saw_device_capture_cmd = false;
        let mut saw_produced_neomind_cmd = false;
        for seg in split_shell_segments(cmd) {
            let Some(tokens) = tokenize_simple_command(seg.trim()) else {
                saw_custom = true;
                continue;
            };
            let Some(first) = tokens.first().map(String::as_str) else {
                continue;
            };
            if let Some(dom_idx) = neomind_domain_index(&tokens) {
                saw_neomind = true;
                let dom = tokens[dom_idx].as_str();
                let verb = tokens.get(dom_idx + 1).map(String::as_str).unwrap_or("");
                if (dom == "dashboard" && verb == "snapshot")
                    || (dom == "extension" && verb == "invoke")
                {
                    saw_produced_neomind_cmd = true;
                } else if dom == "device" {
                    saw_device_capture_cmd = true;
                }
            } else if !is_shell_formatting_wrapper(first) {
                saw_custom = true;
            }
        }
        if saw_produced_neomind_cmd {
            if saw_device_capture_cmd && is_three_segment {
                return ImageOrigin::Queried;
            }
            return ImageOrigin::Produced;
        }
        if saw_neomind && !saw_custom {
            return ImageOrigin::Queried;
        }
        // Custom shell command/script: 1-segment `/api/images/<file>` is produced,
        // 3-segment `/api/images/<dev>/<metric>/<file>` is a device capture.
        return if is_three_segment {
            ImageOrigin::Queried
        } else {
            ImageOrigin::Produced
        };
    }
    ImageOrigin::Produced
}

fn looks_like_failed_json_fragment(s: &str) -> bool {
    let mut search_from = 0usize;
    while let Some(rel) = s[search_from..].find("\"success\"") {
        let after_key = s[search_from + rel + "\"success\"".len()..].trim_start();
        if let Some(after_colon) = after_key.strip_prefix(':')
            && after_colon.trim_start().starts_with("false")
        {
            return true;
        }
        search_from += rel + "\"success\"".len();
    }
    let mut err_from = 0usize;
    while let Some(rel) = s[err_from..].find("\"error\"") {
        let after_key = s[err_from + rel + "\"error\"".len()..].trim_start();
        if let Some(after_colon) = after_key.strip_prefix(':') {
            let val_trimmed = after_colon.trim_start();
            if !(val_trimmed.starts_with("null")
                || val_trimmed.starts_with("false")
                || val_trimmed.starts_with('0')
                || val_trimmed.starts_with("\"\""))
            {
                return true;
            }
        }
        err_from += rel + "\"error\"".len();
    }
    false
}

fn push_extracted_urls(raw: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    for url in extract_image_urls(raw) {
        if seen.insert(url.clone()) {
            out.push(url);
        }
    }
}

fn collect_image_urls_from_json(val: &Value, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    match val {
        Value::String(s) => push_extracted_urls(s, out, seen),
        Value::Array(arr) => {
            for item in arr {
                collect_image_urls_from_json(item, out, seen);
            }
        }
        Value::Object(map) => {
            if map.get("success").and_then(Value::as_bool) == Some(false)
                || map.get("timed_out").and_then(Value::as_bool) == Some(true)
                || map
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .is_some_and(|c| c != 0)
            {
                return;
            }
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "command"
                        | "stderr"
                        | "error"
                        | "suggestion"
                        | "usage_hint"
                        | "_note"
                        | "note"
                        | "description"
                        | "domain_index"
                        | "working_dir"
                        | "full_output_path"
                        | "source_image"
                        | "original_source_image"
                        | "input_image"
                ) {
                    continue;
                }
                if k == "stdout"
                    && let Some(s) = v.as_str()
                {
                    let trimmed = s.trim();
                    if let Ok(inner) = serde_json::from_str::<Value>(trimmed) {
                        collect_image_urls_from_json(&inner, out, seen);
                        continue;
                    }
                    if s.contains("\n--- ; ---\n") || s.contains("\n--- && ---\n") {
                        for seg in s
                            .split("\n--- ; ---\n")
                            .flat_map(|p| p.split("\n--- && ---\n"))
                        {
                            let seg_t = seg.trim();
                            if let Ok(inner) = serde_json::from_str::<Value>(seg_t) {
                                collect_image_urls_from_json(&inner, out, seen);
                            } else if !looks_like_failed_json_fragment(seg_t) {
                                push_extracted_urls(seg_t, out, seen);
                            }
                        }
                        continue;
                    }
                    if !looks_like_failed_json_fragment(s) {
                        push_extracted_urls(s, out, seen);
                    }
                    continue;
                }
                collect_image_urls_from_json(v, out, seen);
            }
        }
        _ => {}
    }
}

fn extract_image_urls_from_tool_result(result: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Ok(val) = serde_json::from_str::<Value>(result) {
        collect_image_urls_from_json(&val, &mut out, &mut seen);
        return out;
    }
    if !looks_like_failed_json_fragment(result) {
        push_extracted_urls(result, &mut out, &mut seen);
    }
    out
}

fn derive_image_source_label(tool: &str, args: &Value) -> Option<String> {
    if tool == "image_edit" {
        return Some("Edited image".to_string());
    }
    if tool == "vision" && args.get("annotate").and_then(Value::as_bool) == Some(true) {
        return Some("Annotated image".to_string());
    }
    if tool == "shell"
        && let Some(cmd) = args.get("command").and_then(|v| v.as_str())
    {
        let tokens = tokenize_simple_command(cmd)?;
        let dom_idx = neomind_domain_index(&tokens)?;
        if tokens.len() >= dom_idx + 3
            && tokens[dom_idx] == "device"
            && let Some(dev_id) = first_positional_after(&tokens, dom_idx + 2)
        {
            return Some(dev_id);
        }
    }
    None
}

type ShellAttachmentCandidate = (
    ChatAttachmentKind,
    ChatAttachmentAction,
    String,
    Option<String>,
    Option<String>,
);

/// Extract a single entity candidate from a `neomind <domain> <verb> ...` shell
/// invocation. Skips pipelines (`|`), chained commands (`&&`, `;`), and `list`
/// commands so exploratory or ambiguous invocations never spam cards.
fn extract_from_shell_command(cmd: &str, result: &str) -> Option<ShellAttachmentCandidate> {
    let trimmed = cmd.trim();
    // Conservative guard: skip compound shell pipelines/chains (only outside quotes).
    if has_unquoted_shell_operator(trimmed) {
        return None;
    }

    let tokens = tokenize_simple_command(trimmed)?;
    let dom_idx = neomind_domain_index(&tokens)?;
    if tokens.len() < dom_idx + 2 {
        return None;
    }

    let kind = match tokens[dom_idx].as_str() {
        "device" => ChatAttachmentKind::Device,
        "rule" => ChatAttachmentKind::Rule,
        "transform" => ChatAttachmentKind::Transform,
        "agent" => ChatAttachmentKind::Agent,
        "dashboard" => ChatAttachmentKind::Dashboard,
        _ => return None,
    };

    let verb = tokens[dom_idx + 1].as_str();
    let args_start = dom_idx + 2;
    let action = match verb {
        // List queries never expand into individual entity cards.
        "list" | "types" | "virtual-metrics" | "data-sources" | "plan-preview" | "drafts" => {
            return None;
        }
        "get" | "latest" | "metrics" | "history" | "telemetry" | "latest-execution"
        | "executions" | "explain" | "memory" | "conversation" | "status" | "snapshot" => {
            ChatAttachmentAction::Queried
        }
        "create" | "add" => ChatAttachmentAction::Created,
        "update" | "enable" | "disable" | "add-components" | "update-component"
        | "remove-components" => ChatAttachmentAction::Updated,
        "control" => {
            if kind == ChatAttachmentKind::Device {
                ChatAttachmentAction::Executed
            } else {
                ChatAttachmentAction::Updated
            }
        }
        "send-command" | "command" | "invoke" | "test" | "execute" | "send-message"
        | "write-metric" | "share" => ChatAttachmentAction::Executed,
        "delete" | "remove" => ChatAttachmentAction::Deleted,
        _ => return None,
    };

    // Parse shell stdout (JSON or human key-value).
    let stdout = extract_shell_stdout(result);
    let parsed_json = stdout
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok());

    let id_from_json = parsed_json
        .as_ref()
        .and_then(|v| extract_entity_id_from_json(kind, v));
    let id_from_human = stdout
        .as_deref()
        .and_then(|s| extract_entity_id_from_human(kind, s));
    let id_from_args = first_positional_after(&tokens, args_start);

    let entity_id = match action {
        // For create/add, the new ID only exists in stdout.
        ChatAttachmentAction::Created => id_from_json.or(id_from_human)?,
        // Prefer canonical UUID from JSON response over CLI positional name/alias.
        _ => id_from_json.or(id_from_args).or(id_from_human)?,
    };

    let fallback_title = parsed_json.as_ref().and_then(extract_name_from_json);

    let extra_subtitle = if kind == ChatAttachmentKind::Device
        && matches!(verb, "control" | "send-command" | "command")
    {
        // Positional arg after device_id is the command name.
        nth_positional_after(&tokens, args_start, 1).map(|c| format!("command: {c}"))
    } else {
        None
    };

    Some((kind, action, entity_id, fallback_title, extra_subtitle))
}

fn extract_from_domain_tool(
    tool: &str,
    args: &Value,
    result: &str,
) -> Option<(
    ChatAttachmentKind,
    ChatAttachmentAction,
    String,
    Option<String>,
)> {
    let kind = match tool {
        "device" => ChatAttachmentKind::Device,
        "rule" => ChatAttachmentKind::Rule,
        "transform" => ChatAttachmentKind::Transform,
        "agent" => ChatAttachmentKind::Agent,
        "skill" => ChatAttachmentKind::Skill,
        _ => return None,
    };
    let verb = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    let parsed = serde_json::from_str::<Value>(result).ok();
    let action = match verb {
        "list" | "search" => return None,
        "load" if kind == ChatAttachmentKind::Skill => {
            if let Some(val) = parsed.as_ref()
                && (val.get("loaded").and_then(Value::as_bool) == Some(false)
                    || matches!(
                        val.get("status").and_then(Value::as_str),
                        Some("not_found" | "needs_selection")
                    ))
            {
                return None;
            }
            ChatAttachmentAction::Queried
        }
        "get" | "latest" | "history" | "status" => ChatAttachmentAction::Queried,
        "create" => ChatAttachmentAction::Created,
        "update" | "enable" | "disable" => ChatAttachmentAction::Updated,
        "control" | "send_command" | "invoke" | "test" | "execute" => {
            ChatAttachmentAction::Executed
        }
        "delete" => ChatAttachmentAction::Deleted,
        _ => return None,
    };
    let id_from_args = args
        .get("id")
        .or_else(|| args.get("device_id"))
        .or_else(|| args.get("rule_id"))
        .or_else(|| args.get("transform_id"))
        .or_else(|| args.get("agent_id"))
        .or_else(|| args.get("skill_id"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let id_from_res = parsed
        .as_ref()
        .and_then(|v| extract_entity_id_from_json(kind, v));
    let entity_id = id_from_res.or(id_from_args)?;
    let title = parsed.as_ref().and_then(extract_name_from_json);
    Some((kind, action, entity_id, title))
}

fn extract_shell_stdout(result: &str) -> Option<String> {
    if let Ok(val) = serde_json::from_str::<Value>(result)
        && let Some(s) = val.get("stdout").and_then(|v| v.as_str())
    {
        return Some(s.to_string());
    }
    Some(result.to_string())
}

fn extract_entity_id_from_json(kind: ChatAttachmentKind, val: &Value) -> Option<String> {
    let target = val.get("data").unwrap_or(val);
    let keys: &[&str] = match kind {
        ChatAttachmentKind::Device => &["device_id", "deviceId", "id"],
        ChatAttachmentKind::Rule => &["rule_id", "ruleId", "id"],
        ChatAttachmentKind::Transform => &["transform_id", "transformId", "id"],
        ChatAttachmentKind::Agent => &["agent_id", "agentId", "id"],
        ChatAttachmentKind::Dashboard => &["dashboard_id", "dashboardId", "id"],
        ChatAttachmentKind::Skill => &["skill_id", "skillId", "id"],
        ChatAttachmentKind::Image | ChatAttachmentKind::File => return None,
    };
    for k in keys {
        if let Some(s) = target.get(*k).and_then(|v| v.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    // Nested object e.g. { data: { device: { id: ... } } }, { data: { automation: { id: ... } } },
    // or { data: { execution: { agent_id: ... } } }.
    let nested_keys: &[&str] = match kind {
        ChatAttachmentKind::Transform => &["transform", "automation"],
        ChatAttachmentKind::Agent => &["agent", "execution"],
        _ => &[kind.as_str()],
    };
    for nk in nested_keys {
        if let Some(nested) = target.get(*nk) {
            for k in keys {
                if let Some(s) = nested.get(*k).and_then(|v| v.as_str()) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
            if let Some(meta_id) = nested
                .get("metadata")
                .and_then(|m| m.get("id"))
                .and_then(|v| v.as_str())
            {
                let t = meta_id.trim();
                if !t.is_empty() {
                    return Some(t.to_string());
                }
            }
        }
    }
    None
}

fn extract_name_from_json(val: &Value) -> Option<String> {
    let target = val.get("data").unwrap_or(val);
    target
        .get("name")
        .or_else(|| target.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_entity_id_from_human(kind: ChatAttachmentKind, stdout: &str) -> Option<String> {
    let prefixes: &[&str] = match kind {
        ChatAttachmentKind::Device => &["device_id:", "id:"],
        ChatAttachmentKind::Rule => &["rule_id:", "id:"],
        ChatAttachmentKind::Transform => &["transform_id:", "id:"],
        ChatAttachmentKind::Agent => &["agent_id:", "id:"],
        ChatAttachmentKind::Dashboard => &["dashboard_id:", "id:"],
        ChatAttachmentKind::Skill => &["skill_id:", "id:"],
        ChatAttachmentKind::Image | ChatAttachmentKind::File => return None,
    };
    for line in stdout.lines().take(24) {
        let trimmed = line.trim();
        for p in prefixes {
            if let Some(rest) = trimmed.strip_prefix(p) {
                let id = rest.trim().trim_matches('"').trim_matches('\'');
                if !id.is_empty() && !id.contains(' ') {
                    return Some(id.to_string());
                }
            }
        }
    }
    None
}

/// Returns true if `cmd` contains unquoted shell chaining/pipe operators (`|`, `&&`, `||`, `;`).
fn has_unquoted_shell_operator(cmd: &str) -> bool {
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == '\\' && q == '"' {
                    chars.next();
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    chars.next();
                }
                '|' | ';' => return true,
                '&' if matches!(chars.peek(), Some('&')) => return true,
                _ => {}
            },
        }
    }
    false
}

fn push_shell_segment(segments: &mut Vec<String>, cur: &mut String) {
    let t = cur.trim();
    if !t.is_empty() && !t.starts_with('#') {
        segments.push(t.to_string());
    }
    cur.clear();
}

/// Split `cmd` into top-level segments separated by unquoted shell chain/pipe
/// operators (`|`, `&&`, `||`, `;`, and `\n`).
fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                cur.push(c);
                if c == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        cur.push(next);
                    }
                } else if c == q {
                    quote = None;
                }
            }
            None => match c {
                '\'' | '"' => {
                    quote = Some(c);
                    cur.push(c);
                }
                '\\' => {
                    if let Some(next) = chars.next() {
                        if next == '\n' {
                            // POSIX line continuation outside quotes
                        } else if next == '\r' && matches!(chars.peek(), Some('\n')) {
                            chars.next();
                        } else {
                            cur.push(c);
                            cur.push(next);
                        }
                    } else {
                        cur.push(c);
                    }
                }
                ';' | '\n' => push_shell_segment(&mut segments, &mut cur),
                '\r' => {}
                '|' => {
                    if matches!(chars.peek(), Some('|')) {
                        chars.next();
                    }
                    push_shell_segment(&mut segments, &mut cur);
                }
                '&' if matches!(chars.peek(), Some('&')) => {
                    chars.next();
                    push_shell_segment(&mut segments, &mut cur);
                }
                _ => cur.push(c),
            },
        }
    }
    push_shell_segment(&mut segments, &mut cur);
    segments
}

/// Simple shell tokenizer handling single/double quotes and POSIX line
/// continuations (sufficient for `neomind <domain> <verb> <id> --flag val`).
fn tokenize_simple_command(cmd: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = cmd.chars().peekable();

    while let Some(c) = chars.next() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                } else if c == '\\' && q == '"' {
                    if let Some(next) = chars.next() {
                        if next == '\n' {
                            // POSIX line continuation inside double quotes
                        } else if next == '\r' && matches!(chars.peek(), Some('\n')) {
                            chars.next();
                        } else {
                            cur.push(next);
                        }
                    }
                } else {
                    cur.push(c);
                }
            }
            None => match c {
                '\'' | '"' => quote = Some(c),
                '\\' => {
                    if let Some(next) = chars.next() {
                        if next == '\n' {
                            // POSIX line continuation
                        } else if next == '\r' && matches!(chars.peek(), Some('\n')) {
                            chars.next();
                        } else {
                            cur.push(next);
                        }
                    }
                }
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        tokens.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(c),
            },
        }
    }
    if quote.is_some() {
        return None;
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    Some(tokens)
}

fn first_positional_after(tokens: &[String], start: usize) -> Option<String> {
    nth_positional_after(tokens, start, 0)
}

fn nth_positional_after(tokens: &[String], start: usize, target_idx: usize) -> Option<String> {
    let mut i = start;
    let mut pos_idx = 0;
    while i < tokens.len() {
        let tok = &tokens[i];
        if tok.starts_with("--") {
            // Flags with separate value vs boolean flags.
            let next_looks_like_json = tokens.get(i + 1).is_some_and(|n| {
                n.trim_start().starts_with('{') || n.trim_start().starts_with('[')
            });
            let is_bool = match tok.as_str() {
                "--json" => !next_looks_like_json,
                "--yes" | "--force" | "--human" | "--enabled" | "--disabled" | "--all"
                | "--dry-run" | "--no-tools" | "--no-auto-tools" | "--verbose" | "--quiet" => true,
                _ => false,
            };
            if !tok.contains('=') && !is_bool {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if tok.starts_with('-') && tok.len() == 2 {
            // Note: `-f` is `--format <fmt>` (value-taking), NOT boolean.
            let is_bool = matches!(tok.as_str(), "-y" | "-j" | "-a" | "-v");
            i += if is_bool { 1 } else { 2 };
            continue;
        }
        if pos_idx == target_idx {
            return Some(tok.clone());
        }
        pos_idx += 1;
        i += 1;
    }
    None
}

/// Extract safe `/api/images/...` paths from tool result text.
pub fn extract_image_urls(raw: &str) -> Vec<String> {
    let mut urls = Vec::new();
    let mut seen = HashSet::new();
    let needle = "/api/images/";
    let mut offset = 0;

    while let Some(rel_idx) = raw[offset..].find(needle) {
        let start = offset + rel_idx;
        let rest = &raw[start..];
        let end = rest
            .find(|c: char| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(
                        c,
                        '"' | '\''
                            | '`'
                            | ')'
                            | '('
                            | ']'
                            | '['
                            | '}'
                            | '{'
                            | '<'
                            | '>'
                            | ','
                            | ';'
                            | '\\'
                            | '?'
                            | '#'
                    )
            })
            .unwrap_or(rest.len());
        let candidate = rest[..end].trim_end_matches('.');
        if is_valid_image_url(candidate) && seen.insert(candidate.to_string()) {
            urls.push(candidate.to_string());
        }
        offset = start + end.max(needle.len());
    }
    urls
}

fn is_valid_image_url(url: &str) -> bool {
    let Some(tail) = url.strip_prefix("/api/images/") else {
        return false;
    };
    if tail.is_empty() || tail.contains("..") || tail.starts_with('.') {
        return false;
    }
    let lower = tail.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Extract `/api/images/...` URLs already referenced as markdown images
/// `![...](/api/images/...)` in the assistant's reply so we never show
/// duplicate media below the message.
pub fn extract_markdown_image_urls(markdown: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut offset = 0;
    while let Some(rel) = markdown[offset..].find("![") {
        let start = offset + rel;
        let rest = &markdown[start..];
        let Some(mid) = rest.find("](") else {
            break;
        };
        let after = &rest[mid + 2..];
        let Some(close) = after.find(')') else {
            break;
        };
        let raw_target = after[..close].trim();
        // Strip optional title or angle brackets
        let target = raw_target
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c| c == '<' || c == '>');
        if let Some(pos) = target.find("/api/images/") {
            let path_with_query = &target[pos..];
            let path = path_with_query
                .split(['?', '#'])
                .next()
                .unwrap_or(path_with_query);
            if is_valid_image_url(path) {
                out.insert(path.to_string());
            }
        }
        offset = start + mid + 2 + close + 1;
    }
    out
}

fn extract_file_tool_path(args: &Value, parsed_result: Option<&Value>) -> Option<String> {
    let from_result = parsed_result.and_then(|v| {
        v.get("path")
            .or_else(|| v.get("data").and_then(|d| d.get("path")))
            .and_then(Value::as_str)
    });
    let from_args = args.get("path").and_then(Value::as_str);
    from_result
        .or(from_args)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn extract_file_edit_snippets(args: &Value) -> Vec<FileEditSnippet> {
    let mut out = Vec::new();
    if let Some(list) = args.get("edits").and_then(Value::as_array) {
        for item in list.iter().take(MAX_FILE_EDIT_SNIPPETS) {
            let old = item.get("old_string").and_then(Value::as_str).unwrap_or("");
            let Some(new) = item.get("new_string").and_then(Value::as_str) else {
                continue;
            };
            out.push(FileEditSnippet {
                old_string: truncate_chars(old, MAX_FILE_EDIT_SNIPPET_CHARS),
                new_string: truncate_chars(new, MAX_FILE_EDIT_SNIPPET_CHARS),
            });
        }
        return out;
    }

    if let Some(new) = args.get("new_string").and_then(Value::as_str) {
        let old = args.get("old_string").and_then(Value::as_str).unwrap_or("");
        out.push(FileEditSnippet {
            old_string: truncate_chars(old, MAX_FILE_EDIT_SNIPPET_CHARS),
            new_string: truncate_chars(new, MAX_FILE_EDIT_SNIPPET_CHARS),
        });
    }
    out
}

fn append_capped_edits(target: &mut Vec<FileEditSnippet>, incoming: Vec<FileEditSnippet>) {
    for snippet in incoming {
        if target.len() >= MAX_FILE_EDIT_SNIPPETS {
            break;
        }
        target.push(snippet);
    }
}

fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collector_merges_same_entity_and_upgrades_queried_to_updated() {
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device get dev-01 --json"}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"device_id\":\"dev-01\",\"name\":\"Sensor\"}}"}).to_string(),
            true,
        );

        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device send-command dev-01 reboot --json"}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"sent\":true}}"})
                .to_string(),
            true,
        );

        assert_eq!(c.entities.len(), 1);
        let entry = c.entities.get("device:dev-01").unwrap();
        assert_eq!(entry.action, ChatAttachmentAction::Executed);
        assert_eq!(
            entry.action.default_display(entry.kind),
            ChatAttachmentDisplay::Card
        );
        assert_eq!(entry.extra_subtitle.as_deref(), Some("command: reboot"));
    }

    #[test]
    fn list_and_failed_commands_are_ignored() {
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start("shell", &json!({"command": "neomind device list --json"}));
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":[{\"id\":\"d1\",\"image\":\"/api/images/cam-1/image/1.jpg\"}]}"})
                .to_string(),
            true,
        );

        c.record_tool_start(
            "shell",
            &json!({"command": "neomind rule create --json '{}'" }),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 1, "stderr": "invalid"}).to_string(),
            true,
        );

        // Chained shell pipelines are conservatively skipped.
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device get dev-01 | jq ."}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{}"}).to_string(),
            true,
        );

        assert!(c.is_empty());
    }

    #[test]
    fn create_extracts_id_from_json_and_human_stdout() {
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind rule create --json '{}'"}),
        );
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "stdout": "{\"success\":true,\"data\":{\"id\":\"rule-99\",\"name\":\"High Temp\"}}"
            })
            .to_string(),
            true,
        );
        let rule = c.entities.get("rule:rule-99").unwrap();
        assert_eq!(rule.action, ChatAttachmentAction::Created);
        assert_eq!(rule.fallback_title.as_deref(), Some("High Temp"));

        c.record_tool_start(
            "shell",
            &json!({"command": "neomind transform create --name Parse"}),
        );
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "stdout": "✅ Created transform\n  id: tf-42\n  name: Parse\n"
            })
            .to_string(),
            true,
        );
        assert!(c.entities.contains_key("transform:tf-42"));
    }

    #[test]
    fn image_urls_extract_and_dedupe_against_markdown() {
        let raw = r#"{"url": "/api/images/cam-1/image/170000.jpg", "cjk": "/api/images/前门相机/image/170001.png", "bad": "/api/images/../secret.png"}"#;
        let found = extract_image_urls(raw);
        assert_eq!(
            found,
            vec![
                "/api/images/cam-1/image/170000.jpg",
                "/api/images/前门相机/image/170001.png"
            ]
        );

        let md = "Here is the snapshot:\n![front](/api/images/cam-1/image/170000.jpg)\nDone.";
        let inlined = extract_markdown_image_urls(md);
        assert!(inlined.contains("/api/images/cam-1/image/170000.jpg"));
    }

    #[test]
    fn leading_global_flags_and_sent_false_and_unsafe_ids() {
        let mut c = TurnAttachmentCollector::new();
        // Leading global `--json` flag before domain should still parse.
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind --json device get dev-07"}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"device_id\":\"dev-07\"}}"}).to_string(),
            true,
        );
        assert!(c.entities.contains_key("device:dev-07"));

        // `sent: false` must be treated as business failure (no executed card).
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device send-command dev-08 reboot"}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"sent\":false}}"})
                .to_string(),
            true,
        );
        assert!(!c.entities.contains_key("device:dev-08"));

        // Unsafe traversal IDs are rejected.
        c.record_tool_start("shell", &json!({"command": "neomind device get ../secret"}));
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true}"}).to_string(),
            true,
        );
        assert_eq!(c.entities.len(), 1);
    }

    #[test]
    fn dashboard_shell_commands_extract_cards_and_skip_list() {
        let mut dc = TurnAttachmentCollector::new();
        dc.record_tool_start(
            "shell",
            &json!({"command": r#"neomind dashboard create --name "温室监控""#}),
        );
        dc.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"id\":\"dashboard_abc\",\"name\":\"温室监控\"}}"}).to_string(),
            true,
        );
        let dash = dc
            .entities
            .get("dashboard:dashboard_abc")
            .expect("dashboard create");
        assert_eq!(dash.action, ChatAttachmentAction::Created);

        // add-components on same turn preserves higher Created priority
        dc.record_tool_start(
            "shell",
            &json!({"command": r#"neomind dashboard add-components dashboard_abc --components '[{"type":"value-card"}]'"#}),
        );
        dc.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"id\":\"dashboard_abc\",\"components\":[{\"id\":\"c1\"}]}}"}).to_string(),
            true,
        );
        assert_eq!(
            dc.entities.get("dashboard:dashboard_abc").unwrap().action,
            ChatAttachmentAction::Created
        );

        // dashboard list must stay ignored
        let mut lc = TurnAttachmentCollector::new();
        lc.record_tool_start("shell", &json!({"command": "neomind dashboard list"}));
        lc.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": "{\"success\":true,\"data\":{\"dashboards\":[{\"id\":\"d1\"}]}}"}).to_string(),
            true,
        );
        assert!(lc.is_empty());
    }

    #[test]
    fn skill_tool_extracts_cards_chips_and_filters_soft_failures() {
        // create -> Card, then update on same skill merges & preserves Created priority
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start(
            "skill",
            &json!({"action": "create", "content": "---\nid: my-guide\n---"}),
        );
        c.record_tool_end(
            "skill",
            &json!({"id": "my-guide", "name": "My Guide", "category": "general"}).to_string(),
            true,
        );
        let entry = c.entities.get("skill:my-guide").expect("skill create");
        assert_eq!(entry.action, ChatAttachmentAction::Created);
        assert_eq!(
            entry.action.default_display(entry.kind),
            ChatAttachmentDisplay::Card
        );
        assert_eq!(entry.fallback_title.as_deref(), Some("My Guide"));

        c.record_tool_start(
            "skill",
            &json!({"action": "update", "id": "my-guide", "content": "---\nid: my-guide\n---"}),
        );
        c.record_tool_end(
            "skill",
            &json!({"id": "my-guide", "name": "My Guide v2"}).to_string(),
            true,
        );
        assert_eq!(c.entities.len(), 1);
        assert_eq!(
            c.entities.get("skill:my-guide").unwrap().action,
            ChatAttachmentAction::Created
        );

        // update alone -> Card
        let mut u = TurnAttachmentCollector::new();
        u.record_tool_start("skill", &json!({"action": "update", "id": "edited-skill"}));
        u.record_tool_end(
            "skill",
            &json!({"id": "edited-skill", "name": "Edited Skill"}).to_string(),
            true,
        );
        let edited = u.entities.get("skill:edited-skill").expect("skill update");
        assert_eq!(edited.action, ChatAttachmentAction::Updated);
        assert_eq!(
            edited.action.default_display(edited.kind),
            ChatAttachmentDisplay::Card
        );

        // delete -> Chip (ID from args since delete JSON only returns message)
        let mut d = TurnAttachmentCollector::new();
        d.record_tool_start("skill", &json!({"action": "delete", "id": "old-skill"}));
        d.record_tool_end(
            "skill",
            &json!({"message": "Skill 'old-skill' deleted successfully"}).to_string(),
            true,
        );
        let deleted = d.entities.get("skill:old-skill").expect("skill delete");
        assert_eq!(deleted.action, ChatAttachmentAction::Deleted);
        assert_eq!(
            deleted.action.default_display(deleted.kind),
            ChatAttachmentDisplay::Chip
        );

        // load via alias resolves canonical ID from result JSON
        let mut l = TurnAttachmentCollector::new();
        l.record_tool_start("skill", &json!({"action": "load", "id": "guide-alias"}));
        l.record_tool_end(
            "skill",
            &json!({"id": "canonical-guide", "name": "Canonical Guide", "guide": "# Guide"})
                .to_string(),
            true,
        );
        assert!(l.entities.contains_key("skill:canonical-guide"));
        assert_eq!(
            l.entities.get("skill:canonical-guide").unwrap().action,
            ChatAttachmentAction::Queried
        );

        // search, soft-failed load, and failed create are ignored
        let mut ignored = TurnAttachmentCollector::new();
        ignored.record_tool_start("skill", &json!({"action": "search", "query": "guide"}));
        ignored.record_tool_end(
            "skill",
            &json!({"found": true, "matches": [{"id": "my-guide"}]}).to_string(),
            true,
        );
        ignored.record_tool_start("skill", &json!({"action": "load", "id": "missing"}));
        ignored.record_tool_end(
            "skill",
            &json!({"status": "not_found", "loaded": false, "requested_id": "missing"}).to_string(),
            true,
        );
        ignored.record_tool_start("skill", &json!({"action": "load", "id": "ambig"}));
        ignored.record_tool_end(
            "skill",
            &json!({"status": "needs_selection", "loaded": false, "requested_id": "ambig"})
                .to_string(),
            true,
        );
        ignored.record_tool_start("skill", &json!({"action": "create", "content": "bad"}));
        ignored.record_tool_end("skill", "Failed to create skill", false);
        assert!(ignored.is_empty());
    }

    #[test]
    fn file_tools_collect_created_updated_edits_and_ignore_read_and_identical() {
        let mut c = TurnAttachmentCollector::new();

        // 1. file_read must never produce attachments
        c.record_tool_start("file_read", &json!({"path": "notes.md"}));
        c.record_tool_end(
            "file_read",
            &json!({"path": "notes.md", "content": "hello"}).to_string(),
            true,
        );
        assert!(c.is_empty());

        // 2. identical file_write rewrite is a no-op -> ignored
        c.record_tool_start(
            "file_write",
            &json!({"path": "same.txt", "content": "hello"}),
        );
        c.record_tool_end(
            "file_write",
            &json!({"path": "same.txt", "bytes_written": 0, "created": false, "identical": true})
                .to_string(),
            true,
        );
        assert!(c.is_empty());

        // 3. failed file_write / file_edit are ignored
        c.record_tool_start("file_write", &json!({"path": "bad.json", "content": "{"}));
        c.record_tool_end("file_write", "syntax error", false);
        c.record_tool_start(
            "file_edit",
            &json!({"path": "bad.json", "edits": [{"old_string": "a", "new_string": "b"}]}),
        );
        c.record_tool_end(
            "file_edit",
            &json!({"error": "old_string not found"}).to_string(),
            true,
        );
        assert!(c.is_empty());

        // 4. file_write(created=true) + file_edit on same path merges & keeps Created
        c.record_tool_start(
            "file_write",
            &json!({"path": "./widgets/clock.js", "content": "console.log(1)"}),
        );
        c.record_tool_end(
            "file_write",
            &json!({"path": "widgets/clock.js", "bytes_written": 14, "created": true}).to_string(),
            true,
        );
        c.record_tool_start(
            "file_edit",
            &json!({
                "path": "widgets/clock.js",
                "edits": [{"old_string": "1", "new_string": "2"}]
            }),
        );
        c.record_tool_end(
            "file_edit",
            &json!({"path": "widgets/clock.js", "edits_applied": 1}).to_string(),
            true,
        );

        assert_eq!(c.files.len(), 1);
        let merged = c.files.get("widgets/clock.js").unwrap();
        assert_eq!(merged.action, ChatAttachmentAction::Created);
        assert_eq!(merged.edit_count, 1);
        assert_eq!(merged.edits.len(), 1);
        assert_eq!(merged.edits[0].old_string, "1");
        assert_eq!(merged.edits[0].new_string, "2");

        // 5. legacy single-pair file_edit + update-only file_write
        c.record_tool_start(
            "file_edit",
            &json!({"path": "legacy.txt", "old_string": "foo", "new_string": "bar"}),
        );
        c.record_tool_end(
            "file_edit",
            &json!({"path": "legacy.txt", "edits_applied": 1}).to_string(),
            true,
        );
        let legacy = c.files.get("legacy.txt").unwrap();
        assert_eq!(legacy.action, ChatAttachmentAction::Updated);
        assert_eq!(legacy.edits.len(), 1);
        assert_eq!(legacy.edits[0].old_string, "foo");
        assert_eq!(legacy.edits[0].new_string, "bar");
    }

    #[test]
    fn file_edit_snippets_are_capped_in_count_and_length() {
        let mut c = TurnAttachmentCollector::new();
        let big = "x".repeat(MAX_FILE_EDIT_SNIPPET_CHARS + 200);
        let edits: Vec<Value> = (0..(MAX_FILE_EDIT_SNIPPETS + 4))
            .map(|i| json!({"old_string": format!("{big}-{i}"), "new_string": format!("new-{i}")}))
            .collect();
        c.record_tool_start("file_edit", &json!({"path": "huge.txt", "edits": edits}));
        c.record_tool_end(
            "file_edit",
            &json!({"path": "huge.txt", "edits_applied": MAX_FILE_EDIT_SNIPPETS + 4}).to_string(),
            true,
        );
        let f = c.files.get("huge.txt").unwrap();
        assert_eq!(f.edits.len(), MAX_FILE_EDIT_SNIPPETS);
        assert_eq!(
            f.edits[0].old_string.chars().count(),
            MAX_FILE_EDIT_SNIPPET_CHARS
        );
    }

    #[tokio::test]
    async fn finalize_hydrates_files_dedupes_paths_and_drops_forbidden_or_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(data_dir.join("widgets")).unwrap();
        std::fs::write(
            data_dir.join("widgets/manifest.json"),
            "{\"id\": \"clock\"}\n",
        )
        .unwrap();
        std::fs::write(data_dir.join("users.redb"), "secret-db").unwrap();

        let mut state = ServerState::new_for_testing().await;
        state.data_dir = data_dir.clone();

        let mut c = TurnAttachmentCollector::new();
        // Relative write (created)
        c.record_tool_start(
            "file_write",
            &json!({"path": "widgets/manifest.json", "content": "{}"}),
        );
        c.record_tool_end(
            "file_write",
            &json!({"path": "widgets/manifest.json", "bytes_written": 16, "created": true})
                .to_string(),
            true,
        );
        // Absolute path edit on the same file -> must merge to 1 canonical attachment
        let abs_path = data_dir.join("widgets/manifest.json");
        c.record_tool_start(
            "file_edit",
            &json!({
                "path": abs_path.to_string_lossy(),
                "edits": [{"old_string": "clock", "new_string": "timer"}]
            }),
        );
        c.record_tool_end(
            "file_edit",
            &json!({"path": abs_path.to_string_lossy(), "edits_applied": 1}).to_string(),
            true,
        );

        // Missing file -> dropped on finalize
        c.record_tool_start(
            "file_write",
            &json!({"path": "deleted.txt", "content": "x"}),
        );
        c.record_tool_end(
            "file_write",
            &json!({"path": "deleted.txt", "bytes_written": 1, "created": true}).to_string(),
            true,
        );

        // Forbidden internal DB -> dropped on finalize
        c.record_tool_start("file_write", &json!({"path": "users.redb", "content": "x"}));
        c.record_tool_end(
            "file_write",
            &json!({"path": "users.redb", "bytes_written": 1, "created": false}).to_string(),
            true,
        );

        let attachments = finalize_turn_attachments(&state, c, "Done").await;
        assert_eq!(attachments.len(), 1);
        let att = &attachments[0];
        assert_eq!(att.kind, ChatAttachmentKind::File);
        assert_eq!(att.action, ChatAttachmentAction::Created);
        assert_eq!(att.display, ChatAttachmentDisplay::Card);
        assert_eq!(att.id, "file:widgets/manifest.json");
        assert_eq!(att.entity_id.as_deref(), Some("widgets/manifest.json"));
        assert_eq!(att.title, "manifest.json");
        assert!(att.subtitle.as_deref().unwrap().starts_with("widgets · "));
        assert_eq!(att.snapshot["language"], json!("json"));
        assert_eq!(att.snapshot["editCount"], json!(1));
        assert_eq!(att.snapshot["edits"].as_array().unwrap().len(), 1);
    }

    fn seed_served_images(data_dir: &std::path::Path, urls: &[&str]) {
        let images_dir = data_dir.join("images");
        for url in urls {
            let rel = url.strip_prefix("/api/images/").unwrap_or(url);
            let p = images_dir.join(rel);
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(p, b"img-bytes").unwrap();
        }
    }

    #[tokio::test]
    async fn annotated_vision_collapses_same_source_lineage_and_labels_output() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();
        let orig = "/api/images/chat-crane.jpg";
        let ann1 = "/api/images/aaaaaaaa-aaaa-aaaa-aaaa-aaaaaaaaaaaa.jpg";
        let ann2 = "/api/images/bbbbbbbb-bbbb-bbbb-bbbb-bbbbbbbbbbbb.jpg";
        seed_served_images(&state.data_dir, &[orig, ann1, ann2]);

        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start(
            "vision",
            &json!({"image": orig, "locate": "crane", "annotate": true}),
        );
        c.record_tool_end(
            "vision",
            &json!({"annotated": true, "url": ann1, "source_image": orig, "status": "success"})
                .to_string(),
            true,
        );
        c.record_tool_start(
            "vision",
            &json!({"image": orig, "locate": "yellow crane", "annotate": true}),
        );
        c.record_tool_end(
            "vision",
            &json!({"annotated": true, "url": ann2, "source_image": orig, "status": "success"})
                .to_string(),
            true,
        );

        let attachments = finalize_turn_attachments(&state, c, "Done").await;
        assert_eq!(
            attachments.len(),
            1,
            "annotated retries must dedup: {attachments:?}"
        );
        assert_eq!(attachments[0].image_url.as_deref(), Some(ann2));
        assert_eq!(attachments[0].title, "Annotated image");
    }

    #[tokio::test]
    async fn image_edit_collapses_same_source_and_chained_retries_but_keeps_distinct_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();
        let orig_a = "/api/images/2222222/image_data/orig_a.jpg";
        let orig_b = "/api/images/9999/image_data/orig_b.jpg";
        let edit_a1 = "/api/images/11111111-1111-1111-1111-111111111111.jpg";
        let edit_a2 = "/api/images/22222222-2222-2222-2222-222222222222.jpg";
        let edit_a3 = "/api/images/33333333-3333-3333-3333-333333333333.jpg";
        let edit_b1 = "/api/images/44444444-4444-4444-4444-444444444444.jpg";
        seed_served_images(
            &state.data_dir,
            &[orig_a, orig_b, edit_a1, edit_a2, edit_a3, edit_b1],
        );

        let mut c = TurnAttachmentCollector::new();
        // Edit 1 on orig_a
        c.record_tool_start("image_edit", &json!({"image": orig_a}));
        c.record_tool_end(
            "image_edit",
            &json!({"url": edit_a1, "source_image": orig_a, "status": "success"}).to_string(),
            true,
        );
        // Edit 2 retry on same orig_a (replaces edit_a1)
        c.record_tool_start("image_edit", &json!({"image": orig_a}));
        c.record_tool_end(
            "image_edit",
            &json!({"url": edit_a2, "source_image": orig_a, "status": "success"}).to_string(),
            true,
        );
        // Edit 3 chained from edit_a2 (replaces edit_a2 under same root lineage!)
        c.record_tool_start("image_edit", &json!({"image": edit_a2}));
        c.record_tool_end(
            "image_edit",
            &json!({"url": edit_a3, "source_image": edit_a2, "status": "success"}).to_string(),
            true,
        );

        let single_src_attachments = finalize_turn_attachments(&state, c, "Done").await;
        assert_eq!(
            single_src_attachments.len(),
            1,
            "same-turn retries/chains must collapse to final edit only: {single_src_attachments:?}"
        );
        assert_eq!(
            single_src_attachments[0].image_url.as_deref(),
            Some(edit_a3)
        );

        // Two distinct sources in one turn keep both final outputs.
        let mut c2 = TurnAttachmentCollector::new();
        c2.record_tool_start("image_edit", &json!({"image": orig_a}));
        c2.record_tool_end(
            "image_edit",
            &json!({"url": edit_a1, "source_image": orig_a, "status": "success"}).to_string(),
            true,
        );
        c2.record_tool_start("image_edit", &json!({"image": orig_a}));
        c2.record_tool_end(
            "image_edit",
            &json!({"url": edit_a2, "source_image": orig_a, "status": "success"}).to_string(),
            true,
        );
        c2.record_tool_start("image_edit", &json!({"image": orig_b}));
        c2.record_tool_end(
            "image_edit",
            &json!({"url": edit_b1, "source_image": orig_b, "status": "success"}).to_string(),
            true,
        );
        let multi_src = finalize_turn_attachments(&state, c2, "Done").await;
        let urls: Vec<&str> = multi_src
            .iter()
            .filter_map(|a| a.image_url.as_deref())
            .collect();
        assert_eq!(urls, vec![edit_a2, edit_b1]);

        // Two distinct data: URI uploads edited in one turn keep BOTH outputs,
        // while a path-chained follow-up edit collapses onto its intermediate edit.
        let mut c3 = TurnAttachmentCollector::new();
        let data_u1 = "data:image/png;base64,AAAA1111";
        let data_u2 = "data:image/png;base64,BBBB2222";
        c3.record_tool_start("image_edit", &json!({"image": data_u1}));
        c3.record_tool_end(
            "image_edit",
            &json!({"url": edit_a1, "path": "/tmp/data/images/edit-a1.jpg", "status": "success"})
                .to_string(),
            true,
        );
        c3.record_tool_start("image_edit", &json!({"image": data_u2}));
        c3.record_tool_end(
            "image_edit",
            &json!({"url": edit_b1, "path": "/tmp/data/images/edit-b1.jpg", "status": "success"})
                .to_string(),
            true,
        );
        c3.record_tool_start(
            "image_edit",
            &json!({"image": "/tmp/data/images/edit-a1.jpg"}),
        );
        c3.record_tool_end(
            "image_edit",
            &json!({"url": edit_a2, "status": "success"}).to_string(),
            true,
        );
        let upload_res = finalize_turn_attachments(&state, c3, "Done").await;
        let upload_urls: Vec<&str> = upload_res
            .iter()
            .filter_map(|a| a.image_url.as_deref())
            .collect();
        assert_eq!(upload_urls, vec![edit_b1, edit_a2]);
    }

    #[tokio::test]
    async fn collector_excludes_tmp_scratch_scripts_from_file_attachments() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().to_path_buf();
        std::fs::create_dir_all(data_dir.join("tmp")).unwrap();
        std::fs::create_dir_all(data_dir.join("scripts/tmp")).unwrap();
        std::fs::write(data_dir.join("tmp/scan_lan.py"), "print(1)\n").unwrap();
        std::fs::write(data_dir.join("tmp/abs_scratch.py"), "print(4)\n").unwrap();
        std::fs::write(data_dir.join("scripts/report.py"), "print(3)\n").unwrap();
        std::fs::write(data_dir.join("scripts/tmp/keep.py"), "print(5)\n").unwrap();
        let abs_scratch = data_dir
            .join("tmp/abs_scratch.py")
            .to_string_lossy()
            .to_string();
        let nested_keep = data_dir
            .join("scripts/tmp/keep.py")
            .to_string_lossy()
            .to_string();

        let mut state = crate::server::types::ServerState::new_for_testing().await;
        state.data_dir = data_dir;
        let mut c = TurnAttachmentCollector::new();
        for p in [
            "tmp/scan_lan.py",
            "/tmp/probe.py",
            abs_scratch.as_str(),
            "scripts/report.py",
            nested_keep.as_str(),
        ] {
            c.record_tool_start("file_write", &json!({"path": p, "content": "print(1)"}));
            c.record_tool_end(
                "file_write",
                &json!({"path": p, "created": true, "bytes_written": 8}).to_string(),
                true,
            );
        }

        let attachments = finalize_turn_attachments(&state, c, "Done").await;
        let titles: Vec<&str> = attachments.iter().map(|a| a.title.as_str()).collect();
        assert!(
            !titles.iter().any(|t| t.contains("scan_lan")
                || t.contains("probe")
                || t.contains("abs_scratch")),
            "tmp scratch scripts must not become file attachments: {titles:?}"
        );
        assert!(
            titles.iter().any(|t| t.contains("report.py"))
                && titles.iter().any(|t| t.contains("keep.py")),
            "non-root nested subdirectories named tmp must still be collected: {titles:?}"
        );
    }

    #[tokio::test]
    async fn shell_command_echo_and_non_visual_tools_do_not_attach_images() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let old_cam = "/api/images/cam1/image/old.jpg";
        let chat_img = "/api/images/chat-1.jpg";
        let annotated = "/api/images/annotated-1.jpg";
        seed_served_images(&state.data_dir, &[old_cam, chat_img, annotated]);

        let mut c = TurnAttachmentCollector::new();
        // 1. display_url command echoing prior image URL in `command` (even if stdout repeats command)
        let cmd1 = format!("neomind device control ek410 display_url --param url={old_cam}");
        c.record_tool_start("shell", &json!({"command": cmd1}));
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "command": cmd1,
                "stdout": json!({"success": true, "data": {"sent": true}}).to_string(),
                "note": format!("dispatched {old_cam}")
            })
            .to_string(),
            true,
        );

        // 2. extension invoke echoing its input URL in stdout only -> ignored
        let cmd2 = format!(
            "neomind extension invoke paddle-ocr-v6 ocr --params '{{\"image\":\"{chat_img}\"}}'"
        );
        c.record_tool_start("shell", &json!({"command": cmd2}));
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "command": cmd2,
                "stdout": json!({"success": true, "data": {"input": chat_img, "text": "hello"}}).to_string(),
            })
            .to_string(),
            true,
        );

        // 3. non-visual tools mentioning chat_img
        c.record_tool_start("file_read", &json!({"path": "notes.md"}));
        c.record_tool_end(
            "file_read",
            &json!({"path": "notes.md", "content": format!("see {chat_img}")}).to_string(),
            true,
        );
        c.record_tool_start("memory", &json!({"action": "read"}));
        c.record_tool_end("memory", &format!("remembered {chat_img}"), true);
        c.record_tool_start("skill", &json!({"action": "load", "id": "my-skill"}));
        c.record_tool_end(
            "skill",
            &json!({"id": "my-skill", "guide": format!("example {chat_img}")}).to_string(),
            true,
        );
        c.record_tool_start("vision", &json!({"image": chat_img, "prompt": "describe"}));
        c.record_tool_end(
            "vision",
            &json!({"analysis": format!("image {chat_img} shows a room")}).to_string(),
            true,
        );

        // 4. compound bulk discovery command
        c.record_tool_start(
            "shell",
            &json!({"command": "echo \"=== devices ===\"; neomind device list --json"}),
        );
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "stdout": format!("=== devices ===\n{{\"success\":true,\"data\":[{{\"image\":\"{old_cam}\"}}]}}\n")
            })
            .to_string(),
            true,
        );

        let none_attached = finalize_turn_attachments(&state, c, "Done").await;
        let none_media: Vec<_> = none_attached
            .iter()
            .filter(|a| a.kind == ChatAttachmentKind::Image)
            .collect();
        assert!(
            none_media.is_empty(),
            "echoed inputs / non-visual tools / compound list must attach 0 images: {none_media:?}"
        );

        // 5. extension invoke echoing input AND returning a NEW output image -> only new output attaches
        let mut c2 = TurnAttachmentCollector::new();
        c2.record_tool_start("shell", &json!({"command": cmd2}));
        c2.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "command": cmd2,
                "stdout": json!({"success": true, "data": {"input": chat_img, "output_image": annotated}}).to_string(),
            })
            .to_string(),
            true,
        );
        let produced = finalize_turn_attachments(&state, c2, "OCR complete.").await;
        assert_eq!(produced.len(), 1);
        assert_eq!(produced[0].kind, ChatAttachmentKind::Image);
        assert_eq!(produced[0].action, ChatAttachmentAction::Created);
        assert_eq!(produced[0].image_url.as_deref(), Some(annotated));
    }

    #[tokio::test]
    async fn image_edit_folds_same_turn_device_source_image() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let orig = "/api/images/cam1/image/orig.jpg";
        let edited = "/api/images/edited-999.jpg";
        seed_served_images(&state.data_dir, &[orig, edited]);

        // Forward order: device get -> image_edit
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": orig}}).to_string()})
                .to_string(),
            true,
        );
        c.record_tool_start("image_edit", &json!({"image": orig}));
        c.record_tool_end(
            "image_edit",
            &json!({"url": edited, "source_image": orig, "status": "success"}).to_string(),
            true,
        );

        let fallback = finalize_turn_attachments(&state, c, "已标注好。").await;
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].image_url.as_deref(), Some(edited));

        // When final prose already inlines edited image, orig must NOT leak into footer!
        let mut c_inlined = TurnAttachmentCollector::new();
        c_inlined.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c_inlined.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": orig}}).to_string()})
                .to_string(),
            true,
        );
        c_inlined.record_tool_start("image_edit", &json!({"image": orig}));
        c_inlined.record_tool_end(
            "image_edit",
            &json!({"url": edited, "source_image": orig, "status": "success"}).to_string(),
            true,
        );
        let inlined_res =
            finalize_turn_attachments(&state, c_inlined, &format!("结果：\n![result]({edited})"))
                .await;
        assert!(
            inlined_res.is_empty(),
            "superseded source image must not leak when edited output is inlined: {inlined_res:?}"
        );

        // Reverse order: image_edit -> device get on same orig
        let mut c_rev = TurnAttachmentCollector::new();
        c_rev.record_tool_start("image_edit", &json!({"image": orig}));
        c_rev.record_tool_end(
            "image_edit",
            &json!({"url": edited, "source_image": orig, "status": "success"}).to_string(),
            true,
        );
        c_rev.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c_rev.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": orig}}).to_string()})
                .to_string(),
            true,
        );
        let rev_res = finalize_turn_attachments(&state, c_rev, "Done").await;
        assert_eq!(rev_res.len(), 1);
        assert_eq!(rev_res[0].image_url.as_deref(), Some(edited));
    }

    #[tokio::test]
    async fn inlined_markdown_image_suppresses_queried_images_but_keeps_produced_and_empty_fallback()
     {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let cam1 = "/api/images/cam1/image/1.jpg";
        let cam2 = "/api/images/cam2/image/2.jpg";
        let dash = "/api/images/dashboard-snap.png";
        seed_served_images(&state.data_dir, &[cam1, cam2, dash]);

        // 1. Model queried 2 cameras and inlined cam1 -> cam2 (Queried) is suppressed
        let mut c1 = TurnAttachmentCollector::new();
        c1.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c1.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": cam1}}).to_string()})
                .to_string(),
            true,
        );
        c1.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam2 --json"}),
        );
        c1.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": cam2}}).to_string()})
                .to_string(),
            true,
        );
        let res1 =
            finalize_turn_attachments(&state, c1, &format!("目标在 cam1：\n![cam1]({cam1})")).await;
        assert!(
            res1.is_empty(),
            "unselected Queried cam2 must be suppressed once model inlined valid image: {res1:?}"
        );

        // 2. Queried cam1 + Produced dash.png; prose only inlines cam1 -> dash.png still attaches
        let mut c2 = TurnAttachmentCollector::new();
        c2.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c2.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": cam1}}).to_string()})
                .to_string(),
            true,
        );
        c2.record_tool_start(
            "shell",
            &json!({"command": "neomind dashboard snapshot main-dash"}),
        );
        c2.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image_url": dash}}).to_string()})
                .to_string(),
            true,
        );
        let res2 = finalize_turn_attachments(&state, c2, &format!("![cam1]({cam1})")).await;
        assert_eq!(res2.len(), 1);
        assert_eq!(res2[0].image_url.as_deref(), Some(dash));
        assert_eq!(res2[0].action, ChatAttachmentAction::Created);

        // 3. Single device get without inline markdown -> Queried fallback still appears
        let mut c3 = TurnAttachmentCollector::new();
        c3.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c3.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": json!({"success": true, "data": {"image": cam1}}).to_string()})
                .to_string(),
            true,
        );
        let res3 = finalize_turn_attachments(&state, c3, "No people detected.").await;
        assert_eq!(res3.len(), 1);
        assert_eq!(res3[0].image_url.as_deref(), Some(cam1));
        assert_eq!(res3[0].action, ChatAttachmentAction::Queried);
    }

    #[tokio::test]
    async fn finalize_drops_missing_and_invalid_image_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let real_flat = "/api/images/real-flat.png";
        let real_dev = "/api/images/cam1/image/real.jpg";
        let missing = "/api/images/ghost.png";
        let invalid_two_seg = "/api/images/a/b.png";
        seed_served_images(&state.data_dir, &[real_flat, real_dev]);

        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start("image_edit", &json!({"image": "x"}));
        c.record_tool_end(
            "image_edit",
            &json!({"url": real_flat, "status": "success"}).to_string(),
            true,
        );
        c.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "stdout": json!({
                    "success": true,
                    "data": {
                        "real": real_dev,
                        "missing": missing,
                        "invalid": invalid_two_seg
                    }
                })
                .to_string()
            })
            .to_string(),
            true,
        );

        let res = finalize_turn_attachments(&state, c, "Done").await;
        let urls: Vec<&str> = res.iter().filter_map(|a| a.image_url.as_deref()).collect();
        assert_eq!(urls, vec![real_flat, real_dev]);
    }

    #[tokio::test]
    async fn image_edit_ignores_prefer_known_resumes_and_zero_pixel_noops() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = ServerState::new_for_testing().await;
        state.data_dir = tmp.path().to_path_buf();

        let orig = "/api/images/orig.jpg";
        let good = "/api/images/good-boxed.jpg";
        let blank_resumed = "/api/images/blank-resumed.jpg";
        let blank_zero_px = "/api/images/blank-zero-px.jpg";
        let cropped = "/api/images/cropped.jpg";
        seed_served_images(
            &state.data_dir,
            &[orig, good, blank_resumed, blank_zero_px, cropped],
        );

        // Turn 4 regression: Round 3 draws visible boxes (`good`), Round 5 hits a
        // PreferKnown cross-turn cache resume (`blank_resumed`), and Round 6 produces
        // a 0-pixel no-op (`blank_zero_px`). Neither may evict `good`.
        let mut c = TurnAttachmentCollector::new();
        c.record_tool_start("image_edit", &json!({"image": orig}));
        c.record_tool_end(
            "image_edit",
            &json!({
                "url": good,
                "source_image": orig,
                "status": "success",
                "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 912}]
            })
            .to_string(),
            true,
        );
        c.record_tool_start("image_edit", &json!({"image": orig}));
        c.record_tool_end(
            "image_edit",
            &json!({
                "_operation_resume": true,
                "_not_reexecuted": true,
                "status": "success",
                "data": {
                    "url": blank_resumed,
                    "source_image": orig,
                    "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 0}]
                }
            })
            .to_string(),
            true,
        );
        c.record_tool_start("image_edit", &json!({"image": orig}));
        c.record_tool_end(
            "image_edit",
            &json!({
                "url": blank_zero_px,
                "source_image": orig,
                "status": "success",
                "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 0}]
            })
            .to_string(),
            true,
        );

        let res = finalize_turn_attachments(&state, c, "Done").await;
        let urls: Vec<&str> = res.iter().filter_map(|a| a.image_url.as_deref()).collect();
        assert_eq!(urls, vec![good]);

        // Standalone 0-pixel edit does not attach; `crop` (`pixels_changed: null`) still attaches.
        let mut c2 = TurnAttachmentCollector::new();
        c2.record_tool_start("image_edit", &json!({"image": orig}));
        c2.record_tool_end(
            "image_edit",
            &json!({
                "url": blank_zero_px,
                "source_image": orig,
                "status": "success",
                "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 0}]
            })
            .to_string(),
            true,
        );
        assert!(
            finalize_turn_attachments(&state, c2, "No-op")
                .await
                .is_empty()
        );

        let mut c3 = TurnAttachmentCollector::new();
        c3.record_tool_start("image_edit", &json!({"image": orig}));
        c3.record_tool_end(
            "image_edit",
            &json!({
                "url": cropped,
                "source_image": orig,
                "status": "success",
                "operations_detail": [{"index": 0, "type": "crop", "pixels_changed": null}]
            })
            .to_string(),
            true,
        );
        let res3 = finalize_turn_attachments(&state, c3, "Cropped").await;
        let urls3: Vec<&str> = res3.iter().filter_map(|a| a.image_url.as_deref()).collect();
        assert_eq!(urls3, vec![cropped]);

        // Layer 1a same-turn `_reused` cache hit on `image_edit` must not evict `good`.
        let mut c4 = TurnAttachmentCollector::new();
        c4.record_tool_start("image_edit", &json!({"image": orig}));
        c4.record_tool_end(
            "image_edit",
            &json!({
                "url": good,
                "source_image": orig,
                "status": "success",
                "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 912}]
            })
            .to_string(),
            true,
        );
        c4.record_tool_start("image_edit", &json!({"image": orig}));
        c4.record_tool_end(
            "image_edit",
            &json!({
                "url": blank_resumed,
                "source_image": orig,
                "status": "success",
                "_reused": "identical call already executed this turn",
                "operations_detail": [{"index": 0, "type": "draw_rect", "pixels_changed": 400}]
            })
            .to_string(),
            true,
        );
        let res4 = finalize_turn_attachments(&state, c4, "Done").await;
        let urls4: Vec<&str> = res4.iter().filter_map(|a| a.image_url.as_deref()).collect();
        assert_eq!(urls4, vec![good]);

        // Multiline device list is suppressed; structured args.params extension echo is skipped;
        // `"error": ""` / `"error": false` in mixed stdout still extracts images.
        let cam1 = "/api/images/cam1/image/100.jpg";
        seed_served_images(&state.data_dir, &[cam1]);
        let mut c5 = TurnAttachmentCollector::new();
        c5.record_tool_start(
            "shell",
            &json!({"command": "echo '=== devices ==='\nneomind device list --json"}),
        );
        c5.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": format!("{{\"image\":\"{cam1}\"}}")}).to_string(),
            true,
        );
        c5.record_tool_start(
            "shell",
            &json!({"command": "neomind extension invoke ocr run", "params": {"image": good}}),
        );
        c5.record_tool_end(
            "shell",
            &json!({"exit_code": 0, "stdout": format!("{{\"echo\":\"{good}\"}}")}).to_string(),
            true,
        );
        assert!(
            finalize_turn_attachments(&state, c5, "Done")
                .await
                .is_empty()
        );

        let mut c6 = TurnAttachmentCollector::new();
        c6.record_tool_start(
            "shell",
            &json!({"command": "neomind device get cam1 --json"}),
        );
        c6.record_tool_end(
            "shell",
            &json!({
                "exit_code": 0,
                "stdout": format!("=== snap ===\n{{\"error\":\"\",\"ok\":true,\"image\":\"{cam1}\"}}")
            })
            .to_string(),
            true,
        );
        let res6 = finalize_turn_attachments(&state, c6, "Found").await;
        assert_eq!(res6.len(), 1);
        assert_eq!(res6[0].image_url.as_deref(), Some(cam1));

        // 1. Out-of-order parallel tool completion pairs by call_id instead of FIFO by name.
        let cam2 = "/api/images/cam2/image/200.jpg";
        seed_served_images(&state.data_dir, &[cam2]);
        let mut parallel = TurnAttachmentCollector::new();
        parallel.record_tool_start_with_id(
            "shell",
            Some("tc-1"),
            &json!({"command": "neomind device list --json"}),
        );
        parallel.record_tool_start_with_id(
            "shell",
            Some("tc-2"),
            &json!({"command": "neomind device get cam2 --json"}),
        );
        // tc-2 finishes first; previously paired with `device list` args and got dropped!
        parallel.record_tool_end_with_id(
            "shell",
            Some("tc-2"),
            &json!({"exit_code": 0, "stdout": format!("{{\"image\":\"{cam2}\"}}")}).to_string(),
            true,
        );
        parallel.record_tool_end_with_id(
            "shell",
            Some("tc-1"),
            &json!({"exit_code": 0, "stdout": format!("{{\"devices\":[{{\"image\":\"{cam1}\"}}]}}" )}).to_string(),
            true,
        );
        let par_res = finalize_turn_attachments(&state, parallel, "Found cam2").await;
        let par_urls: Vec<&str> = par_res
            .iter()
            .filter_map(|a| a.image_url.as_deref())
            .collect();
        assert_eq!(par_urls, vec![cam2]);

        // 2. POSIX backslash-newline continuations preserve verb classification.
        assert_eq!(
            split_shell_segments("neomind device \\\n  list --json"),
            vec!["neomind device   list --json"]
        );
        assert!(should_skip_shell_image_extraction(
            "neomind device \\\r\n  list --json"
        ));
        assert!(!should_skip_shell_image_extraction(
            "neomind device \\\n  get cam1 --json"
        ));

        // 3. `_reused: false` / `_reused: ""` are not treated as resumed operations.
        assert!(!is_resumed_operation_result(
            Some(&json!({"_reused": false})),
            ""
        ));
        assert!(!is_resumed_operation_result(
            Some(&json!({"data": {"_reused": ""}})),
            ""
        ));
        assert!(!is_resumed_operation_result(
            None,
            "{\"_reused\": false, \"output\": "
        ));
        assert!(is_resumed_operation_result(
            None,
            "{\"_reused\": true, \"output\": "
        ));
    }
}

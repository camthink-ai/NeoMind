//! Session image album: durable `/api/images/…` handles + optional captions.
//!
//! History / LLM-visible context always stores relative paths (NM-314). Absolute
//! advertise URLs (`NEOMIND_SERVER_URL` + path) are outbound-boundary only.

use std::collections::HashMap;

use super::types::{AgentMessage, AgentMessageImage};

/// Default album rows kept in the prompt block (Spark-class windows).
/// Caps the entire block (paths + optional user text + captions), not captions alone.
pub const ALBUM_ENTRY_KEEP_DEFAULT: usize = 8;
/// Tighter album keep for ≤16K context windows.
pub const ALBUM_ENTRY_KEEP_SMALL: usize = 4;

/// Backward-compatible aliases for caption-window naming.
pub const ALBUM_CAPTION_KEEP_DEFAULT: usize = ALBUM_ENTRY_KEEP_DEFAULT;
/// See [`ALBUM_ENTRY_KEEP_SMALL`].
pub const ALBUM_CAPTION_KEEP_SMALL: usize = ALBUM_ENTRY_KEEP_SMALL;

/// One durable chat/session image, numbered in first-seen order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionImageEntry {
    /// 1-based session index (`img_1` …).
    pub index: u32,
    /// Relative handle `/api/images/…` only.
    pub path: String,
    pub caption: Option<String>,
    pub source_user_text: Option<String>,
    /// True when produced by `image_edit` / assistant image generation; false for
    /// clean user uploads and 3-segment device captures (`[ORIGINAL]`).
    pub is_edited: bool,
}

fn is_valid_album_image_ext(filename: &str) -> bool {
    let Some((_, ext)) = filename.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "tif" | "tiff"
    )
}

/// Return the durable relative path when `data` is a safe `/api/images/` ref.
///
/// Accepts:
/// - 1-segment chat/edited images: `/api/images/<file>.<ext>`
/// - 3-segment device images: `/api/images/<device_id>/<metric>/<file>.<ext>`
///
/// Rejects directory guesses (`/api/images/9999`), 2-segment paths, hidden files,
/// traversal (`..`), and non-image extensions.
pub fn durable_image_path(data: &str) -> Option<&str> {
    let trimmed = data.trim();
    let rest = trimmed.strip_prefix("/api/images/")?;
    if rest.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    let parts: Vec<&str> = rest.split('/').collect();
    if !(parts.len() == 1 || parts.len() == 3) {
        return None;
    }
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == ".." || p.starts_with('.'))
    {
        return None;
    }
    let filename = *parts.last()?;
    if !is_valid_album_image_ext(filename) {
        return None;
    }
    Some(trimmed)
}

fn device_source_label_for_path(path: &str, tool_name: Option<&str>) -> Option<String> {
    let rest = path.strip_prefix("/api/images/")?;
    let mut parts = rest.split('/');
    let p0 = parts.next();
    let p1 = parts.next();
    let p2 = parts.next();
    if let (Some(dev), Some(metric), Some(_file), None) = (p0, p1, p2, parts.next()) {
        Some(format!("device {dev} ({metric})"))
    } else {
        Some(format!("{} output", tool_name.unwrap_or("tool")))
    }
}

fn scan_durable_urls_in_text(text: &str, out: &mut Vec<String>) {
    let mut idx = 0;
    while let Some(pos) = text[idx..].find("/api/images/") {
        let start = idx + pos;
        let tail = &text[start..];
        let end = tail
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | ',' | ')' | ']' | '}' | '`')
            })
            .unwrap_or(tail.len());
        let cand = &tail[..end];
        if let Some(valid) = durable_image_path(cand) {
            out.push(valid.to_string());
        }
        idx = start + end.max(1);
    }
}

pub(crate) fn looks_like_failed_json_fragment(s: &str) -> bool {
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
        if let Some(after_colon) = after_key.strip_prefix(':')
            && !after_colon.trim_start().starts_with("null")
        {
            return true;
        }
        err_from += rel + "\"error\"".len();
    }
    false
}

fn collect_durable_urls_from_json(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => scan_durable_urls_in_text(s, out),
        serde_json::Value::Array(arr) => {
            for item in arr {
                collect_durable_urls_from_json(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if map.get("success").and_then(|v| v.as_bool()) == Some(false)
                || map
                    .get("exit_code")
                    .and_then(|v| v.as_i64())
                    .is_some_and(|c| c != 0)
            {
                return;
            }
            for (k, val) in map {
                if matches!(
                    k.as_str(),
                    "stderr"
                        | "error"
                        | "suggestion"
                        | "usage_hint"
                        | "_note"
                        | "command"
                        | "description"
                        | "note"
                        | "domain_index"
                        | "working_dir"
                ) {
                    continue;
                }
                if k == "stdout"
                    && let Some(s) = val.as_str()
                {
                    if let Ok(inner) = serde_json::from_str::<serde_json::Value>(s) {
                        collect_durable_urls_from_json(&inner, out);
                        continue;
                    }
                    if s.contains("\n--- ; ---\n") || s.contains("\n--- && ---\n") {
                        for seg in s
                            .split("\n--- ; ---\n")
                            .flat_map(|p| p.split("\n--- && ---\n"))
                        {
                            let seg_t = seg.trim();
                            if let Ok(inner) = serde_json::from_str::<serde_json::Value>(seg_t) {
                                collect_durable_urls_from_json(&inner, out);
                            } else if !looks_like_failed_json_fragment(seg_t) {
                                scan_durable_urls_in_text(seg_t, out);
                            }
                        }
                        continue;
                    }
                    if looks_like_failed_json_fragment(s) {
                        continue;
                    }
                }
                collect_durable_urls_from_json(val, out);
            }
        }
        _ => {}
    }
}

/// Format a single attached-handle line for history / strip injection.
pub fn format_attached_handle(index: Option<u32>, path: &str) -> String {
    match index {
        Some(i) => format!("[attached img_{i}: {path}]"),
        None => format!("[attached: {path}]"),
    }
}

/// True when `content` already mentions this path as an attached handle.
pub fn content_has_attached_path(content: &str, path: &str) -> bool {
    content.contains(path)
}

/// Append missing durable handles to user content (idempotent).
pub fn append_attached_handles(
    content: &str,
    paths: impl IntoIterator<Item = (Option<u32>, String)>,
) -> String {
    let mut out = content.to_string();
    for (index, path) in paths {
        if path.is_empty() || content_has_attached_path(&out, &path) {
            continue;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format_attached_handle(index, &path));
    }
    out
}

/// Build album from conversation memory (first-seen path order, deduped).
///
/// Includes both user-uploaded images and durable `/api/images/...` outputs
/// produced by assistant tool calls (e.g. `image_edit`) or persisted image
/// attachments, so follow-up turns ("圈出图片中的钢筋" after rotating) see
/// the newly edited image as the latest entry instead of only the original.
fn is_three_segment_device_path(path: &str) -> bool {
    path.strip_prefix("/api/images/")
        .is_some_and(|rest| rest.split('/').count() == 3)
}

pub fn build_session_album(messages: &[AgentMessage]) -> Vec<SessionImageEntry> {
    let mut by_path: HashMap<String, usize> = HashMap::new();
    let mut entries: Vec<SessionImageEntry> = Vec::new();

    let mut push_path =
        |raw_path: &str, caption: Option<String>, source_text: Option<String>, is_edited: bool| {
            let Some(path) = durable_image_path(raw_path) else {
                return;
            };
            if let Some(&idx) = by_path.get(path) {
                if entries[idx].caption.is_none()
                    && let Some(cap) = caption.filter(|c| !c.trim().is_empty())
                {
                    entries[idx].caption = Some(cap);
                }
                return;
            }
            let index = (entries.len() as u32) + 1;
            by_path.insert(path.to_string(), entries.len());
            entries.push(SessionImageEntry {
                index,
                path: path.to_string(),
                caption: caption.filter(|c| !c.trim().is_empty()),
                source_user_text: source_text,
                is_edited,
            });
        };

    for msg in messages {
        if msg.role == "user" {
            let Some(images) = msg.images.as_ref() else {
                continue;
            };
            let source = {
                let t = msg.content.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.chars().take(80).collect::<String>())
                }
            };
            for image in images {
                push_path(&image.data, image.caption.clone(), source.clone(), false);
            }
        } else if msg.role == "assistant" {
            // 1. Persisted `image` attachments on the assistant reply.
            if let Some(attachments) = msg.attachments.as_ref() {
                for att in attachments {
                    if att.get("kind").and_then(|v| v.as_str()) == Some("image")
                        && let Some(url) = att
                            .get("imageUrl")
                            .or_else(|| att.get("image_url"))
                            .and_then(|v| v.as_str())
                    {
                        let title = att
                            .get("title")
                            .and_then(|v| v.as_str())
                            .map(str::to_string);
                        push_path(
                            url,
                            None,
                            title.or_else(|| Some("generated image".into())),
                            true,
                        );
                    }
                }
            }
            // 2. Durable `/api/images/...` outputs from `image_edit` (and one-step
            //    annotated `vision(locate=..., annotate=true)`) tool calls
            //    (covers in-memory history before attachments are hydrated).
            if let Some(calls) = msg.tool_calls.as_ref() {
                for tc in calls {
                    if tc.name != "image_edit" && tc.name != "vision" {
                        continue;
                    }
                    if let Some(res) = tc.result.as_ref() {
                        let parsed = match res {
                            serde_json::Value::String(s) => {
                                serde_json::from_str::<serde_json::Value>(s).ok()
                            }
                            other => Some(other.clone()),
                        };
                        if let Some(val) = parsed {
                            let is_annotated_vision = tc.name == "vision"
                                && (val.get("annotated").and_then(|v| v.as_bool()) == Some(true)
                                    || val
                                        .get("data")
                                        .and_then(|d| d.get("annotated"))
                                        .and_then(|v| v.as_bool())
                                        == Some(true));
                            if tc.name == "vision" && !is_annotated_vision {
                                continue;
                            }
                            let url = val
                                .get("url")
                                .or_else(|| val.get("data").and_then(|d| d.get("url")))
                                .and_then(|v| v.as_str());
                            if let Some(url) = url {
                                let label = if is_annotated_vision {
                                    "annotated image"
                                } else {
                                    "edited image"
                                };
                                push_path(url, None, Some(label.into()), true);
                            }
                        }
                    }
                }
            }
        } else if msg.role == "tool" {
            // 3. Successful tool outputs (e.g. `shell` running `device get`,
            //    `vision` / `image_edit` outputs) carrying durable 1-segment or
            //    3-segment `/api/images/...` handles.
            let body = msg.content.as_ref();
            let trimmed_body = body.trim_start();
            if trimmed_body.starts_with("Tool execution failed:")
                || trimmed_body.starts_with("API error (")
                || trimmed_body.starts_with("Error:")
                || crate::agent::history_select::tool_outcome_honesty(body)
                    == crate::agent::history_select::ToolOutcomeHonesty::Failed
            {
                continue;
            }
            let tool_name = msg.tool_call_name.as_deref();
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
                let is_failed = val
                    .get("exit_code")
                    .and_then(|c| c.as_i64())
                    .is_some_and(|c| c != 0)
                    || val.get("success").and_then(|s| s.as_bool()) == Some(false);
                if is_failed {
                    continue;
                }
                let is_annotated_vision = tool_name == Some("vision")
                    && (val.get("annotated").and_then(|v| v.as_bool()) == Some(true)
                        || val
                            .get("data")
                            .and_then(|d| d.get("annotated"))
                            .and_then(|v| v.as_bool())
                            == Some(true));
                if tool_name == Some("image_edit") || is_annotated_vision {
                    if let Some(src) = val
                        .get("source_image")
                        .or_else(|| val.get("data").and_then(|d| d.get("source_image")))
                        .and_then(|v| v.as_str())
                    {
                        push_path(
                            src,
                            None,
                            device_source_label_for_path(src, tool_name),
                            false,
                        );
                    }
                    if let Some(url) = val
                        .get("url")
                        .or_else(|| val.get("data").and_then(|d| d.get("url")))
                        .and_then(|v| v.as_str())
                    {
                        let label = if is_annotated_vision {
                            "annotated image"
                        } else {
                            "edited image"
                        };
                        push_path(url, None, Some(label.into()), true);
                    }
                } else {
                    let mut found = Vec::new();
                    collect_durable_urls_from_json(&val, &mut found);
                    for url in found {
                        let src = device_source_label_for_path(&url, tool_name);
                        push_path(&url, None, src, false);
                    }
                }
            } else {
                let mut found = Vec::new();
                scan_durable_urls_in_text(body, &mut found);
                for url in found {
                    let is_edited =
                        tool_name == Some("image_edit") && !is_three_segment_device_path(&url);
                    let src = device_source_label_for_path(&url, tool_name);
                    push_path(&url, None, src, is_edited);
                }
            }
        }
    }
    entries
}

/// Look up album index for a durable path.
pub fn album_index_for_path(album: &[SessionImageEntry], path: &str) -> Option<u32> {
    album.iter().find(|e| e.path == path).map(|e| e.index)
}

/// Resolve `img_N` / bare path to a durable `/api/images/…` handle.
pub fn resolve_album_ref<'a>(
    album: &'a [SessionImageEntry],
    token: &str,
) -> Option<&'a SessionImageEntry> {
    let t = token.trim();
    if let Some(path) = durable_image_path(t) {
        return album.iter().find(|e| e.path == path);
    }
    let n = t
        .strip_prefix("img_")
        .or_else(|| t.strip_prefix("IMG_"))
        .and_then(|s| s.parse::<u32>().ok())?;
    album.iter().find(|e| e.index == n)
}

/// Most recent album entry (for "this image" defaults).
pub fn latest_album_entry(album: &[SessionImageEntry]) -> Option<&SessionImageEntry> {
    album.last()
}

fn album_entry_keep_for_context(max_context: Option<usize>) -> usize {
    match max_context {
        Some(m) if m <= 16_384 => ALBUM_ENTRY_KEEP_SMALL,
        _ => ALBUM_ENTRY_KEEP_DEFAULT,
    }
}

/// Prompt block injected into the system prompt (relative paths only).
///
/// Budgets the **entire** album block: only the most recent `keep` entries are
/// listed (path + optional ≤80-char user text + caption). Older images remain
/// addressable as `img_N` / path if the model already saw them earlier in the turn.
pub fn format_album_prompt_block(
    album: &[SessionImageEntry],
    max_context: Option<usize>,
) -> Option<String> {
    format_album_prompt_block_for_model(album, max_context, false)
}

/// Model-aware session album block: for multimodal primaries, explicitly tells
/// the model that current-turn pixels are already visible inline so it answers
/// visual QA directly without redundantly calling `vision(prompt=...)`.
pub fn format_album_prompt_block_for_model(
    album: &[SessionImageEntry],
    max_context: Option<usize>,
    supports_multimodal: bool,
) -> Option<String> {
    if album.is_empty() {
        return None;
    }
    let keep = album_entry_keep_for_context(max_context);
    let start = album.len().saturating_sub(keep);
    let omitted = start;
    let mut window: Vec<&SessionImageEntry> = album[start..].iter().collect();
    if omitted > 0
        && window.iter().all(|e| e.is_edited)
        && let Some(orig) = album[..start].iter().rfind(|e| !e.is_edited)
    {
        if !window.is_empty() {
            window.remove(0);
        }
        window.insert(0, orig);
    }
    let is_light_window = max_context.is_some_and(|m| m <= 16_384);
    let mut out = if supports_multimodal && !is_light_window {
        String::from(
            "## Session images (durable refs for locate / annotate / image_edit / older images)\n\
             Current-turn image pixels are already visible to you inline — answer visual questions directly WITHOUT calling `vision(prompt=...)`. To box or locate objects, NEVER guess coordinates for `image_edit` — call `vision(image=..., locate=\"<object>\", annotate=true)` in one step (or `vision(image=..., locate=\"<object>\")` first for exact pixel `boxes` before `image_edit` crop). Pass these `/api/images/…` paths for locate/annotate/image_edit or older images whose pixels are omitted. Do not invent absolute HTTP URLs. In shell, /api/images/<path> maps to $NEOMIND_IMAGES_DIR/<path>. For a NEW edit/annotation or redoing from scratch, start from an [ORIGINAL] image rather than stacking onto an [EDITED] output.\n",
        )
    } else if supports_multimodal {
        String::from(
            "## Session images (durable refs for image_edit / older images)\n\
             Current-turn image pixels are already visible to you inline — answer visual questions directly. Pass these `/api/images/…` paths for `image_edit` or older images whose pixels are omitted. Do not invent absolute HTTP URLs. In shell, /api/images/<path> maps to $NEOMIND_IMAGES_DIR/<path>. For a NEW edit/annotation or redoing from scratch, start from an [ORIGINAL] image rather than stacking onto an [EDITED] output.\n",
        )
    } else {
        String::from(
            "## Session images (durable refs — pass these paths to vision / OCR / image_edit)\n\
             Pixels may be omitted on text-only models; paths remain valid. Do not invent absolute HTTP URLs. In shell, /api/images/<path> maps to $NEOMIND_IMAGES_DIR/<path>. For a NEW edit/annotation or redoing from scratch, start from an [ORIGINAL] image rather than stacking onto an [EDITED] output.\n",
        )
    };
    if omitted > 0 {
        out.push_str(&format!(
            "({omitted} earlier image(s) omitted from this block; prefer [ORIGINAL] entries for new edits.)\n"
        ));
    }
    for entry in window {
        let tag = if entry.is_edited {
            "EDITED"
        } else {
            "ORIGINAL"
        };
        let src = entry
            .source_user_text
            .as_deref()
            .map(|s| format!(" — \"{s}\""))
            .unwrap_or_default();
        out.push_str(&format!(
            "- img_{}: {} [{}]{}\n",
            entry.index, entry.path, tag, src
        ));
        if let Some(cap) = entry.caption.as_ref().filter(|c| !c.trim().is_empty()) {
            let clipped: String = cap.chars().take(120).collect();
            out.push_str(&format!("  caption: {clipped}\n"));
        }
    }
    Some(out)
}

/// Collect durable paths from message images (skip unresolved data URLs).
pub fn durable_paths_from_images(images: &[AgentMessageImage]) -> Vec<String> {
    images
        .iter()
        .filter_map(|img| durable_image_path(&img.data).map(str::to_string))
        .collect()
}

/// Annotate user content with album-aware attached handles for the given images.
pub fn annotate_message_content_with_images(
    content: &str,
    images: &[AgentMessageImage],
    album: &[SessionImageEntry],
) -> String {
    let pairs = images.iter().filter_map(|img| {
        let path = durable_image_path(&img.data)?;
        let index = album_index_for_path(album, path);
        Some((index, path.to_string()))
    });
    append_attached_handles(content, pairs)
}

/// Text placeholder when every image part was stripped and no path survived.
pub fn stripped_images_placeholder(stripped_paths: &[String]) -> String {
    if stripped_paths.is_empty() {
        "[image content omitted — current model does not support image input; \
         use Session images /api/images/… paths with vision or OCR if listed]"
            .to_string()
    } else {
        let mut out = String::new();
        for path in stripped_paths {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format_attached_handle(None, path));
        }
        out.push_str(
            "\n[pixels omitted — text-only model; pass the path above to vision / OCR / image_edit]",
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg_with(path: &str, caption: Option<&str>, text: &str) -> AgentMessage {
        let mut m = AgentMessage::user(text);
        m.images = Some(vec![AgentMessageImage {
            data: path.to_string(),
            mime_type: Some("image/jpeg".to_string()),
            caption: caption.map(str::to_string),
        }]);
        m
    }

    #[test]
    fn album_dedupes_path_and_numbers_in_order() {
        let history = vec![
            msg_with("/api/images/chat-aaa.jpg", Some("meter"), "first"),
            AgentMessage::assistant("ok"),
            msg_with("/api/images/chat-bbb.jpg", None, "second"),
            msg_with("/api/images/chat-aaa.jpg", Some("ignored dup"), "again"),
        ];
        let album = build_session_album(&history);
        assert_eq!(album.len(), 2);
        assert_eq!(album[0].index, 1);
        assert_eq!(album[0].path, "/api/images/chat-aaa.jpg");
        assert_eq!(album[0].caption.as_deref(), Some("meter"));
        assert_eq!(album[1].index, 2);
        assert_eq!(album[1].path, "/api/images/chat-bbb.jpg");
    }

    #[test]
    fn format_block_includes_paths_not_absolute_urls() {
        let album = build_session_album(&[msg_with(
            "/api/images/chat-aaa.jpg",
            Some("a beige meter"),
            "ocr",
        )]);
        let block = format_album_prompt_block(&album, Some(131_072)).unwrap();
        assert!(block.contains("img_1: /api/images/chat-aaa.jpg"));
        assert!(block.contains("caption: a beige meter"));
        assert!(!block.contains("http://"));
        assert!(!block.contains("https://"));
    }

    #[test]
    fn format_block_budgets_entire_album_not_just_captions() {
        let history: Vec<_> = (1..=12)
            .map(|i| {
                msg_with(
                    &format!("/api/images/chat-{i:02}.jpg"),
                    Some("cap"),
                    &format!("user text for image {i}"),
                )
            })
            .collect();
        let album = build_session_album(&history);
        assert_eq!(album.len(), 12);
        let block = format_album_prompt_block(&album, Some(8_192)).unwrap();
        assert!(block.contains("earlier image(s) omitted"));
        assert!(!block.contains("img_1:"), "{block}");
        assert!(block.contains("img_12:"));
        // Small window keep = 4 → only img_9..img_12 entry lines.
        let entry_lines = block.lines().filter(|l| l.starts_with("- img_")).count();
        assert_eq!(entry_lines, 4, "{block}");
    }

    #[test]
    fn resolve_img_n_and_path() {
        let album = build_session_album(&[
            msg_with("/api/images/chat-aaa.jpg", None, "a"),
            msg_with("/api/images/chat-bbb.jpg", None, "b"),
        ]);
        assert_eq!(
            resolve_album_ref(&album, "img_2").map(|e| e.path.as_str()),
            Some("/api/images/chat-bbb.jpg")
        );
        assert_eq!(
            resolve_album_ref(&album, "/api/images/chat-aaa.jpg").map(|e| e.index),
            Some(1)
        );
    }

    #[test]
    fn album_includes_assistant_edited_images_as_latest() {
        let mut assistant = AgentMessage::assistant("Rotated.");
        assistant.attachments = Some(vec![serde_json::json!({
            "kind": "image",
            "title": "Edited image",
            "imageUrl": "/api/images/rotated-123.jpg"
        })]);
        let history = vec![
            msg_with("/api/images/chat-orig.jpg", None, "rotate this"),
            assistant,
        ];
        let album = build_session_album(&history);
        assert_eq!(album.len(), 2);
        assert_eq!(album[0].path, "/api/images/chat-orig.jpg");
        assert_eq!(album[1].path, "/api/images/rotated-123.jpg");
        assert_eq!(
            latest_album_entry(&album).map(|e| e.path.as_str()),
            Some("/api/images/rotated-123.jpg")
        );
    }

    #[test]
    fn append_handles_is_idempotent() {
        let once = append_attached_handles("hi", [(Some(1), "/api/images/chat-x.jpg".into())]);
        let twice = append_attached_handles(&once, [(Some(1), "/api/images/chat-x.jpg".into())]);
        assert_eq!(once.matches("/api/images/chat-x.jpg").count(), 1);
        assert_eq!(twice, once);
    }

    #[test]
    fn album_captures_device_three_segment_images_and_rejects_bad_paths() {
        let shell_out = serde_json::json!({
            "exit_code": 0,
            "stdout": serde_json::json!({
                "success": true,
                "data": {
                    "device": { "id": "9999" },
                    "metrics": {
                        "values.image": {
                            "value": "/api/images/9999/values.image/1740640441_abc.jpg"
                        }
                    }
                }
            }).to_string()
        })
        .to_string();
        let failed_shell_out = serde_json::json!({
            "exit_code": 1,
            "stderr": "failed reading /api/images/9999/values.image/stale_err.jpg"
        })
        .to_string();
        let failed_plain_tool_err =
            "Tool execution failed: Failed to read /api/images/9999/values.image/hallucinated.jpg";
        let failed_inner_stdout = serde_json::json!({
            "exit_code": 0,
            "stdout": r#"{"success":false,"error":"cannot open /api/images/9999/values.image/inner_err.jpg"}"#,
            "suggestion": "try /api/images/9999/values.image/hint_err.jpg"
        })
        .to_string();

        let history = vec![
            AgentMessage::user("9999上报的数据是什么？"),
            AgentMessage::tool_result("shell", &shell_out),
            AgentMessage::tool_result("shell", &failed_shell_out),
            AgentMessage::tool_result("vision", failed_plain_tool_err),
            AgentMessage::tool_result("shell", &failed_inner_stdout),
        ];
        let album = build_session_album(&history);
        assert_eq!(album.len(), 1);
        assert_eq!(
            album[0].path,
            "/api/images/9999/values.image/1740640441_abc.jpg"
        );
        assert_eq!(
            album[0].source_user_text.as_deref(),
            Some("device 9999 (values.image)")
        );
        let block = format_album_prompt_block(&album, Some(131_072)).unwrap();
        assert!(block.contains("/api/images/9999/values.image/1740640441_abc.jpg"));
        assert!(block.contains("device 9999 (values.image)"));

        // Validation guards
        assert!(durable_image_path("/api/images/chat-aaa.jpg").is_some());
        assert!(durable_image_path("/api/images/9999/values.image/frame.png").is_some());
        assert!(durable_image_path("/api/images/9999").is_none());
        assert!(durable_image_path("/api/images/a/b.png").is_none());
        assert!(durable_image_path("/api/images/../../etc/passwd.png").is_none());
        assert!(durable_image_path("/api/images/.hidden.jpg").is_none());

        // Echoed `command` / `description` / `domain_index` and failed segments in chained stdout must not poison the album.
        let poisoned_shell = serde_json::json!({
            "exit_code": 0,
            "command": "ls /api/images/9999/values.image/echoed_cmd.jpg || true",
            "description": "check /api/images/9999/values.image/echoed_desc.jpg",
            "note": "see /api/images/9999/values.image/echoed_note.jpg",
            "domain_index": "/api/images/9999/values.image/echoed_idx.jpg",
            "stdout": "{\"success\":false,\"error\":\"missing /api/images/9999/values.image/chain_fail.jpg\"}\n--- ; ---\n{\"success\":true,\"image\":\"/api/images/9999/values.image/chain_ok.jpg\"}"
        })
        .to_string();
        let chain_album =
            build_session_album(&[AgentMessage::tool_result("shell", &poisoned_shell)]);
        let chain_paths: Vec<&str> = chain_album.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(
            chain_paths,
            vec!["/api/images/9999/values.image/chain_ok.jpg"]
        );

        // Pretty-printed `"success": false` and truncated single-segment error stdout must not poison the album.
        let spaced_fail = serde_json::json!({
            "exit_code": 0,
            "stdout": "{\n  \"success\": false,\n  \"error\": \"bad /api/images/9999/values.image/spaced_fail.jpg\"\n"
        })
        .to_string();
        assert!(
            build_session_album(&[AgentMessage::tool_result("shell", &spaced_fail)]).is_empty()
        );
    }

    #[test]
    fn album_tags_original_vs_edited_and_retains_latest_original_under_small_window() {
        let orig_device = "/api/images/2222222/image_data/1796895385_abc.jpg";
        let mut history = vec![
            AgentMessage::user("draw flower"),
            AgentMessage::tool_result(
                "shell",
                serde_json::json!({
                    "exit_code": 0,
                    "stdout": serde_json::json!({
                        "success": true,
                        "data": { "metrics": { "image_data": { "value": orig_device } } }
                    }).to_string()
                })
                .to_string(),
            ),
        ];
        for i in 1..=5 {
            history.push(AgentMessage::tool_result(
                "image_edit",
                serde_json::json!({
                    "url": format!("/api/images/edit-{i}.jpg"),
                    "source_image": orig_device,
                    "status": "success"
                })
                .to_string(),
            ));
        }

        let album = build_session_album(&history);
        assert_eq!(album.len(), 6);
        assert_eq!(album[0].path, orig_device);
        assert!(!album[0].is_edited);
        for e in &album[1..] {
            assert!(e.is_edited, "expected EDITED for {}", e.path);
        }

        // With small window keep=4 and 5 edited images after the original,
        // the latest [ORIGINAL] must survive eviction alongside the 3 newest edits.
        let block = format_album_prompt_block(&album, Some(8_192)).unwrap();
        let entry_lines: Vec<&str> = block.lines().filter(|l| l.starts_with("- img_")).collect();
        assert_eq!(entry_lines.len(), 4, "{block}");
        assert!(
            block.contains(&format!("{orig_device} [ORIGINAL]")),
            "{block}"
        );
        assert!(block.contains("/api/images/edit-5.jpg [EDITED]"), "{block}");
    }

    #[test]
    fn album_marks_annotated_vision_output_as_edited_and_keeps_plain_vision_unmarked() {
        let orig = "/api/images/chat-orig.jpg";
        let ann = "/api/images/annotated-box.jpg";
        let history = vec![
            AgentMessage::user("box the crane"),
            AgentMessage::tool_result(
                "vision",
                serde_json::json!({
                    "analysis": "Located 1 crane and saved annotated image.",
                    "annotated": true,
                    "url": ann,
                    "source_image": orig,
                    "status": "success"
                })
                .to_string(),
            ),
            AgentMessage::tool_result(
                "vision",
                serde_json::json!({
                    "analysis": "Plain description mentioning /api/images/plain-ref.jpg"
                })
                .to_string(),
            ),
        ];

        let album = build_session_album(&history);
        let orig_entry = album.iter().find(|e| e.path == orig).expect("orig entry");
        let ann_entry = album
            .iter()
            .find(|e| e.path == ann)
            .expect("annotated entry");
        assert!(!orig_entry.is_edited);
        assert!(ann_entry.is_edited);
        assert_eq!(
            ann_entry.source_user_text.as_deref(),
            Some("annotated image")
        );
        assert!(
            album
                .iter()
                .find(|e| e.path == "/api/images/plain-ref.jpg")
                .is_none_or(|e| !e.is_edited)
        );
    }

    #[test]
    fn multimodal_album_block_tells_primary_to_answer_directly_without_vision_tool() {
        let history = vec![msg_with(
            "/api/images/chat-cat.jpg",
            None,
            "图里是什么动物？",
        )];
        let album = build_session_album(&history);
        let mm =
            format_album_prompt_block_for_model(&album, Some(65_536), true).expect("album block");
        assert!(mm.contains("WITHOUT calling `vision(prompt=...)`"));
        assert!(!mm.contains("Pixels may be omitted on text-only models"));

        let text_only =
            format_album_prompt_block_for_model(&album, Some(65_536), false).expect("album block");
        assert!(text_only.contains("Pixels may be omitted on text-only models"));
    }
}

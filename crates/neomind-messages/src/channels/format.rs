//! Shared message formatting, truncation, and Markdown conversion helpers
//! for external notification channels.

use chrono::{DateTime, Local, Utc};

use crate::Message;

/// Format a UTC timestamp in the host's local timezone (`YYYY-MM-DD HH:MM:SS +HH:MM`).
pub fn format_local_timestamp(ts: &DateTime<Utc>) -> String {
    ts.with_timezone(&Local)
        .format("%Y-%m-%d %H:%M:%S %:z")
        .to_string()
}

/// Resolve a human-friendly display source for notifications.
///
/// Prefers non-empty `metadata["agent_name"]` or `metadata["display_source"]`,
/// collapses internal `agent-exec:...` identifiers to `"Agent"`, and otherwise
/// falls back to `message.source`.
pub fn format_display_source(message: &Message) -> String {
    if let Some(meta) = message.metadata.as_ref() {
        for key in ["agent_name", "display_source"] {
            if let Some(val) = meta
                .get(key)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return val.to_string();
            }
        }
    }
    if message.source.starts_with("agent-exec:") {
        "Agent".to_string()
    } else {
        message.source.clone()
    }
}

/// Truncate a string to at most `max_chars` Unicode scalar values, appending `"…"`
/// when truncated (`max_chars >= 1`).
pub fn truncate_chars(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Truncate a string on a valid UTF-8 char boundary so the total byte length
/// (including `"…"`) is at most `max_bytes`.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes < ELLIPSIS.len() {
        let mut end = max_bytes.min(s.len());
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        return s[..end].to_string();
    }
    let limit = max_bytes - ELLIPSIS.len();
    let mut end = limit.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + ELLIPSIS.len());
    out.push_str(&s[..end]);
    out.push_str(ELLIPSIS);
    out
}

fn is_fence_line(line: &str) -> Option<&'static str> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("```") {
        Some("```")
    } else if trimmed.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn parse_pipe_row(line: &str) -> Option<Vec<String>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let inner = trimmed.strip_prefix('|').unwrap_or(trimmed);
    let inner = inner.strip_suffix('|').unwrap_or(inner);

    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'|') {
            current.push('|');
            chars.next();
        } else if ch == '|' {
            cells.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    cells.push(current.trim().to_string());
    Some(cells)
}

fn is_table_separator(line: &str) -> bool {
    let Some(cells) = parse_pipe_row(line) else {
        return false;
    };
    !cells.is_empty()
        && cells
            .iter()
            .all(|c| !c.is_empty() && c.contains('-') && c.chars().all(|ch| ch == '-' || ch == ':'))
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    rest.strip_prefix(' ')
        .or_else(|| rest.strip_prefix('\t'))
        .map(|content| (hashes, content.trim()))
}

fn html_escape_basic(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn html_escape_full(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn replace_bold_pairs(s: &str, open_tag: &str, close_tag: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("**") {
        let after_open = &rest[start + 2..];
        if let Some(end) = after_open.find("**") {
            if end > 0 {
                out.push_str(&rest[..start]);
                out.push_str(open_tag);
                out.push_str(&after_open[..end]);
                out.push_str(close_tag);
                rest = &after_open[end + 2..];
                continue;
            }
        }
        out.push_str(&rest[..start + 2]);
        rest = after_open;
    }
    out.push_str(rest);
    out
}

fn split_inline_code(s: &str) -> Vec<(bool, &str)> {
    let mut parts = Vec::new();
    let mut rest = s;
    while let Some(start) = rest.find('`') {
        let after_open = &rest[start + 1..];
        if let Some(end) = after_open.find('`') {
            if start > 0 {
                parts.push((false, &rest[..start]));
            }
            parts.push((true, &after_open[..end]));
            rest = &after_open[end + 1..];
            continue;
        }
        break;
    }
    if !rest.is_empty() {
        parts.push((false, rest));
    }
    parts
}

fn is_safe_link_url(url: &str) -> bool {
    !url.is_empty()
        && !url.chars().any(char::is_whitespace)
        && (url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:"))
}

fn find_markdown_link(s: &str) -> Option<(usize, usize, &str, &str)> {
    let mut search_from = 0;
    while let Some(rel_open) = s[search_from..].find('[') {
        let open = search_from + rel_open;
        let after_open = &s[open + 1..];
        if let Some(rel_close) = after_open.find("](") {
            let label = &after_open[..rel_close];
            let url_start = open + 1 + rel_close + 2;
            if let Some(rel_paren) = s[url_start..].find(')') {
                let url = &s[url_start..url_start + rel_paren];
                if !label.contains('\n')
                    && !label.contains('[')
                    && !label.contains(']')
                    && is_safe_link_url(url)
                {
                    return Some((open, url_start + rel_paren + 1, label, url));
                }
            }
        }
        search_from = open + 1;
    }
    None
}

/// Convert GFM pipe tables (`| H1 | H2 |\n|---|---|\n| v1 | v2 |`) into
/// readable bullet lines (`- **H1**: v1 · **H2**: v2`) while skipping fenced
/// code blocks.
pub fn markdown_tables_to_list(md: &str) -> String {
    let lines: Vec<&str> = md.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0;
    let mut active_fence: Option<&'static str> = None;

    while i < lines.len() {
        let line = lines[i];

        if let Some(fence) = is_fence_line(line) {
            match active_fence {
                Some(open) if open == fence => active_fence = None,
                None => active_fence = Some(fence),
                _ => {}
            }
            out.push(line.to_string());
            i += 1;
            continue;
        }

        if active_fence.is_some() {
            out.push(line.to_string());
            i += 1;
            continue;
        }

        if i + 1 < lines.len() {
            if let Some(headers) = parse_pipe_row(line) {
                if is_table_separator(lines[i + 1]) {
                    i += 2;
                    while i < lines.len() {
                        if is_fence_line(lines[i]).is_some() || lines[i].trim().is_empty() {
                            break;
                        }
                        let Some(cells) = parse_pipe_row(lines[i]) else {
                            break;
                        };
                        let mut pairs = Vec::new();
                        for (idx, cell) in cells.iter().enumerate() {
                            let header = headers.get(idx).map(String::as_str).unwrap_or("");
                            if !header.is_empty() && !cell.is_empty() {
                                pairs.push(format!("**{header}**: {cell}"));
                            } else if !header.is_empty() {
                                pairs.push(format!("**{header}**: -"));
                            } else if !cell.is_empty() {
                                pairs.push(cell.clone());
                            }
                        }
                        if !pairs.is_empty() {
                            out.push(format!("- {}", pairs.join(" · ")));
                        }
                        i += 1;
                    }
                    continue;
                }
            }
        }

        out.push(line.to_string());
        i += 1;
    }

    out.join("\n")
}

fn strip_inline_backticks(line: &str) -> String {
    let parts = split_inline_code(line);
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(line.len());
    for (_is_code, seg) in parts {
        out.push_str(seg);
    }
    out
}

/// Convert Markdown into Feishu Card 1.0 (`msg_type: "interactive"`) markdown
/// sections.
///
/// Feishu Card 1.0 `markdown` tags support `**bold**`, `*italic*`, `~~strike~~`,
/// `[text](url)`, and lists, but render ATX headings (`##`), horizontal rules
/// (`---`), GFM pipe tables, fenced ``` markers, and inline `` `code` ``
/// backticks as raw literal characters. This helper:
/// - converts GFM pipe tables via [`markdown_tables_to_list`]
/// - strips fenced code block delimiters while keeping the code lines intact
/// - splits horizontal rules (`---` / `***` / `___`) into separate sections so
///   the caller can emit native `{"tag": "hr"}` card dividers
/// - converts `#`..`######` headings into bold lines (`**Heading**`)
/// - strips inline `` `code` `` backticks cleanly outside fenced blocks
pub fn markdown_to_feishu_card_sections(md: &str) -> Vec<String> {
    let normalized = markdown_tables_to_list(md);
    let mut sections: Vec<String> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut active_fence: Option<&'static str> = None;

    for line in normalized.split('\n') {
        if let Some(fence) = is_fence_line(line) {
            match active_fence {
                Some(open) if open == fence => active_fence = None,
                None => active_fence = Some(fence),
                _ => current.push(line.to_string()),
            }
            continue;
        }

        if active_fence.is_some() {
            current.push(line.to_string());
            continue;
        }

        if is_horizontal_rule(line) {
            let block = current.join("\n").trim().to_string();
            if !block.is_empty() {
                sections.push(block);
            }
            current.clear();
            continue;
        }

        if let Some((_level, content)) = parse_heading(line) {
            let cleaned = strip_inline_backticks(content);
            let stripped = cleaned.trim_matches('*').trim();
            if !stripped.is_empty() {
                if current.last().is_some_and(|prev| !prev.trim().is_empty()) {
                    current.push(String::new());
                }
                current.push(format!("**{stripped}**"));
            }
            continue;
        }

        let cleaned = strip_inline_backticks(line);
        if cleaned.trim().is_empty() {
            if current.last().is_some_and(|prev| !prev.trim().is_empty()) {
                current.push(String::new());
            }
        } else {
            current.push(cleaned);
        }
    }

    let tail = current.join("\n").trim().to_string();
    if !tail.is_empty() {
        sections.push(tail);
    }

    if sections.is_empty() {
        vec!["(no details)".to_string()]
    } else {
        sections
    }
}

fn format_slack_plain_segment(seg: &str) -> String {
    let mut out = String::new();
    let mut rest = seg;
    while let Some((start, end, label, url)) = find_markdown_link(rest) {
        if start > 0 {
            let escaped = html_escape_basic(&rest[..start]);
            out.push_str(&replace_bold_pairs(&escaped, "*", "*"));
        }
        let escaped_url = html_escape_basic(url);
        let escaped_label = replace_bold_pairs(&html_escape_basic(label), "*", "*");
        out.push('<');
        out.push_str(&escaped_url);
        out.push('|');
        out.push_str(&escaped_label);
        out.push('>');
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        let escaped = html_escape_basic(rest);
        out.push_str(&replace_bold_pairs(&escaped, "*", "*"));
    }
    out
}

fn format_slack_inline(line: &str) -> String {
    let parts = split_inline_code(line);
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (is_code, seg) in parts {
        if is_code {
            out.push('`');
            out.push_str(&html_escape_basic(seg));
            out.push('`');
        } else {
            out.push_str(&format_slack_plain_segment(seg));
        }
    }
    out
}

/// Convert Markdown to Slack `mrkdwn`.
///
/// Converts GFM tables via [`markdown_tables_to_list`], `# Heading` -> `*Heading*`,
/// `**bold**` -> `*bold*`, `[label](url)` -> `<url|label>`, and escapes raw
/// `&`, `<`, `>` outside Slack `<url|label>` tokens.
pub fn markdown_to_slack_mrkdwn(md: &str) -> String {
    let normalized = markdown_tables_to_list(md);
    let mut out = Vec::new();
    let mut active_fence: Option<&'static str> = None;

    for line in normalized.split('\n') {
        if let Some(fence) = is_fence_line(line) {
            match active_fence {
                Some(open) if open == fence => active_fence = None,
                None => active_fence = Some(fence),
                _ => {}
            }
            out.push(line.to_string());
            continue;
        }

        if active_fence.is_some() {
            out.push(html_escape_basic(line));
            continue;
        }

        if let Some((_level, content)) = parse_heading(line) {
            let formatted = format_slack_inline(content);
            let stripped = formatted.trim_matches('*').trim();
            if stripped.is_empty() {
                out.push(String::new());
            } else {
                out.push(format!("*{stripped}*"));
            }
            continue;
        }

        out.push(format_slack_inline(line));
    }

    out.join("\n")
}

fn format_telegram_inline(line: &str) -> String {
    let parts = split_inline_code(line);
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (is_code, seg) in parts {
        if is_code {
            out.push_str("<code>");
            out.push_str(&html_escape_basic(seg));
            out.push_str("</code>");
        } else {
            let escaped = html_escape_basic(seg);
            out.push_str(&replace_bold_pairs(&escaped, "<b>", "</b>"));
        }
    }
    out
}

/// Convert Markdown to Telegram HTML parse-mode markup.
///
/// Converts GFM tables first via [`markdown_tables_to_list`], escapes `&`, `<`,
/// `>` before injecting formatting tags, renders fenced ```` ``` ```` blocks as
/// `<pre>...</pre>`, inline `` `code` `` as `<code>...</code>`, and `# Heading` /
/// `**bold**` as `<b>...</b>`.
pub fn markdown_to_telegram_html(md: &str) -> String {
    let normalized = markdown_tables_to_list(md);
    let mut out: Vec<String> = Vec::new();
    let mut active_fence: Option<&'static str> = None;
    let mut code_lines: Vec<String> = Vec::new();

    for line in normalized.split('\n') {
        if let Some(fence) = is_fence_line(line) {
            match active_fence {
                Some(open) if open == fence => {
                    active_fence = None;
                    let code = html_escape_basic(&code_lines.join("\n"));
                    out.push(format!("<pre>{code}</pre>"));
                    code_lines.clear();
                }
                None => {
                    active_fence = Some(fence);
                    code_lines.clear();
                }
                _ => {
                    code_lines.push(line.to_string());
                }
            }
            continue;
        }

        if active_fence.is_some() {
            code_lines.push(line.to_string());
            continue;
        }

        if let Some((_level, content)) = parse_heading(line) {
            let clean = content.replace("**", "");
            out.push(format!("<b>{}</b>", html_escape_basic(&clean)));
            continue;
        }

        out.push(format_telegram_inline(line));
    }

    if active_fence.is_some() {
        let code = html_escape_basic(&code_lines.join("\n"));
        out.push(format!("<pre>{code}</pre>"));
    }

    out.join("\n")
}

fn format_email_plain_segment(seg: &str) -> String {
    let mut out = String::new();
    let mut rest = seg;
    while let Some((start, end, label, url)) = find_markdown_link(rest) {
        if start > 0 {
            let escaped = html_escape_full(&rest[..start]);
            out.push_str(&replace_bold_pairs(&escaped, "<strong>", "</strong>"));
        }
        let escaped_url = html_escape_full(url);
        let escaped_label = replace_bold_pairs(&html_escape_full(label), "<strong>", "</strong>");
        out.push_str(&format!(
            "<a href=\"{escaped_url}\" style=\"color:#e67e22;text-decoration:underline;\">{escaped_label}</a>"
        ));
        rest = &rest[end..];
    }
    if !rest.is_empty() {
        let escaped = html_escape_full(rest);
        out.push_str(&replace_bold_pairs(&escaped, "<strong>", "</strong>"));
    }
    out
}

fn format_email_inline(line: &str) -> String {
    let parts = split_inline_code(line);
    if parts.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (is_code, seg) in parts {
        if is_code {
            out.push_str(
                "<code style=\"background-color:#f4f4f5;padding:2px 5px;border-radius:3px;font-family:monospace;font-size:0.9em;\">",
            );
            out.push_str(&html_escape_full(seg));
            out.push_str("</code>");
        } else {
            out.push_str(&format_email_plain_segment(seg));
        }
    }
    out
}

fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 3 {
        return false;
    }
    let no_spaces: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if no_spaces.len() < 3 {
        return false;
    }
    let first = no_spaces.chars().next().unwrap();
    matches!(first, '-' | '*' | '_') && no_spaces.chars().all(|c| c == first)
}

fn parse_bullet_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
}

fn parse_numbered_item(line: &str) -> Option<&str> {
    let trimmed = line.trim_start();
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    trimmed[digits..].strip_prefix(". ")
}

/// Convert Markdown to XSS-safe HTML suitable for email clients.
///
/// HTML-escapes untrusted text first, renders headings, horizontal rules,
/// `**bold**`, fenced & inline code, bullet/numbered lists, GFM `<table>` with
/// inline borders/padding, and preserves multi-line line breaks (`<br />` +
/// `white-space: pre-wrap`).
pub fn markdown_to_email_html(md: &str) -> String {
    let lines: Vec<&str> = md.split('\n').collect();
    let mut blocks: Vec<String> = Vec::new();
    let mut i = 0;

    while i < lines.len() {
        let line = lines[i];

        if let Some(fence) = is_fence_line(line) {
            i += 1;
            let mut code_lines = Vec::new();
            while i < lines.len() {
                if is_fence_line(lines[i]) == Some(fence) {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let escaped = html_escape_full(&code_lines.join("\n"));
            blocks.push(format!(
                "<pre style=\"background-color:#f4f4f5;padding:12px;border-radius:4px;overflow-x:auto;font-family:monospace;font-size:13px;line-height:1.5;white-space:pre-wrap;margin:8px 0;\"><code>{escaped}</code></pre>"
            ));
            continue;
        }

        if line.trim().is_empty() {
            i += 1;
            continue;
        }

        if is_horizontal_rule(line) {
            blocks.push(
                "<hr style=\"border:none;border-top:1px solid #dee2e6;margin:14px 0;\" />"
                    .to_string(),
            );
            i += 1;
            continue;
        }

        if let Some((level, content)) = parse_heading(line) {
            let tag_level = level.clamp(1, 6);
            let font_size = match tag_level {
                1 => "18px",
                2 => "16px",
                3 => "15px",
                _ => "14px",
            };
            let inline = format_email_inline(content);
            blocks.push(format!(
                "<h{tag_level} style=\"margin:14px 0 6px 0;font-size:{font_size};font-weight:bold;color:#1a1a1a;\">{inline}</h{tag_level}>"
            ));
            i += 1;
            continue;
        }

        if i + 1 < lines.len() {
            if let Some(headers) = parse_pipe_row(line) {
                if is_table_separator(lines[i + 1]) {
                    i += 2;
                    let mut table_html = String::from(
                        "<table style=\"border-collapse:collapse;width:100%;margin:12px 0;font-size:14px;\"><thead><tr>",
                    );
                    for h in &headers {
                        table_html.push_str(&format!(
                            "<th style=\"border:1px solid #dee2e6;padding:8px 12px;background-color:#f8f9fa;text-align:left;font-weight:bold;\">{}</th>",
                            format_email_inline(h)
                        ));
                    }
                    table_html.push_str("</tr></thead><tbody>");
                    while i < lines.len() {
                        if is_fence_line(lines[i]).is_some() || lines[i].trim().is_empty() {
                            break;
                        }
                        let Some(cells) = parse_pipe_row(lines[i]) else {
                            break;
                        };
                        table_html.push_str("<tr>");
                        for idx in 0..headers.len().max(cells.len()) {
                            let cell = cells.get(idx).map(String::as_str).unwrap_or("");
                            table_html.push_str(&format!(
                                "<td style=\"border:1px solid #dee2e6;padding:8px 12px;\">{}</td>",
                                format_email_inline(cell)
                            ));
                        }
                        table_html.push_str("</tr>");
                        i += 1;
                    }
                    table_html.push_str("</tbody></table>");
                    blocks.push(table_html);
                    continue;
                }
            }
        }

        if parse_bullet_item(line).is_some() {
            let mut list_html = String::from("<ul style=\"margin:8px 0;padding-left:20px;\">");
            while i < lines.len() {
                let Some(item) = parse_bullet_item(lines[i]) else {
                    break;
                };
                list_html.push_str(&format!(
                    "<li style=\"margin:4px 0;\">{}</li>",
                    format_email_inline(item)
                ));
                i += 1;
            }
            list_html.push_str("</ul>");
            blocks.push(list_html);
            continue;
        }

        if parse_numbered_item(line).is_some() {
            let mut list_html = String::from("<ol style=\"margin:8px 0;padding-left:20px;\">");
            while i < lines.len() {
                let Some(item) = parse_numbered_item(lines[i]) else {
                    break;
                };
                list_html.push_str(&format!(
                    "<li style=\"margin:4px 0;\">{}</li>",
                    format_email_inline(item)
                ));
                i += 1;
            }
            list_html.push_str("</ol>");
            blocks.push(list_html);
            continue;
        }

        // Paragraph: keep consecutive lines joined with <br /> + white-space: pre-wrap
        // so multi-line reports never collapse in any email client.
        let mut para_lines = Vec::new();
        while i < lines.len() {
            let cur = lines[i];
            if cur.trim().is_empty()
                || is_fence_line(cur).is_some()
                || is_horizontal_rule(cur)
                || parse_heading(cur).is_some()
                || parse_bullet_item(cur).is_some()
                || parse_numbered_item(cur).is_some()
                || (i + 1 < lines.len()
                    && parse_pipe_row(cur).is_some()
                    && is_table_separator(lines[i + 1]))
            {
                break;
            }
            para_lines.push(format_email_inline(cur));
            i += 1;
        }
        if !para_lines.is_empty() {
            blocks.push(format!(
                "<p style=\"margin:8px 0;white-space:pre-wrap;\">{}</p>",
                para_lines.join("<br />\n")
            ));
        }
    }

    blocks.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MessageSeverity;

    #[test]
    fn test_format_local_timestamp_contains_offset() {
        let ts = DateTime::parse_from_rfc3339("2026-01-15T12:34:56Z")
            .unwrap()
            .with_timezone(&Utc);
        let formatted = format_local_timestamp(&ts);
        // Must end with "+HH:MM" or "-HH:MM"
        assert!(formatted.len() >= 25, "unexpected format: {formatted}");
        assert!(
            formatted.contains('+') || formatted.rfind('-').is_some_and(|idx| idx > 10),
            "timezone offset missing: {formatted}"
        );
    }

    #[test]
    fn test_format_display_source_prefers_metadata_and_cleans_agent_exec() {
        let mut msg = Message::alert(
            MessageSeverity::Info,
            "t".into(),
            "b".into(),
            "agent-exec:123456".into(),
        );
        assert_eq!(format_display_source(&msg), "Agent");

        msg.metadata = Some(serde_json::json!({
            "display_source": "Fallback Display",
            "agent_name": "Temp Monitor Agent"
        }));
        assert_eq!(format_display_source(&msg), "Temp Monitor Agent");

        msg.metadata = Some(serde_json::json!({
            "agent_name": "   ",
            "display_source": "Line 2 Gateway"
        }));
        assert_eq!(format_display_source(&msg), "Line 2 Gateway");

        msg.source = "sensor_42".into();
        msg.metadata = None;
        assert_eq!(format_display_source(&msg), "sensor_42");
    }

    #[test]
    fn test_truncate_chars_multibyte_safe() {
        assert_eq!(truncate_chars("你好世界ABC", 10), "你好世界ABC");
        assert_eq!(truncate_chars("你好世界ABC", 5), "你好世界…");
        assert_eq!(truncate_chars("你好世界ABC", 1), "…");
        assert_eq!(truncate_chars("你好世界ABC", 0), "");
    }

    #[test]
    fn test_truncate_utf8_bytes_respects_boundaries_and_limit() {
        let s = "传感器温度过高🚨";
        assert_eq!(truncate_utf8_bytes(s, 100), s);
        let truncated = truncate_utf8_bytes(s, 12);
        assert!(truncated.len() <= 12, "byte len was {}", truncated.len());
        assert!(truncated.ends_with('…'));
        assert!(std::str::from_utf8(truncated.as_bytes()).is_ok());
        // Edge case smaller than ellipsis (3 bytes)
        let tiny = truncate_utf8_bytes("传感器", 2);
        assert!(tiny.len() <= 2);
    }

    #[test]
    fn test_markdown_tables_to_list_converts_and_skips_code_blocks() {
        let md = "\
Intro line
| Device | Temp |
| --- | :---: |
| sensor_1 | 85°C |
| sensor_2 | 42°C |

```markdown
| Not | A Table |
| --- | --- |
| raw | kept |
```";
        let converted = markdown_tables_to_list(md);
        assert!(converted.contains("- **Device**: sensor_1 · **Temp**: 85°C"));
        assert!(converted.contains("- **Device**: sensor_2 · **Temp**: 42°C"));
        assert!(converted.contains("| Not | A Table |"));
        assert!(converted.contains("| raw | kept |"));
    }

    #[test]
    fn test_markdown_to_slack_mrkdwn() {
        let md = "\
# Daily Report
Status: **OK** & x < 10 > 2
See [Dashboard](https://example.com/app?a=1&b=2) and `a & b`

| Node | State |
|---|---|
| n1 | up |";
        let out = markdown_to_slack_mrkdwn(md);
        assert!(out.contains("*Daily Report*"), "{out}");
        assert!(out.contains("Status: *OK* &amp; x &lt; 10 &gt; 2"), "{out}");
        assert!(
            out.contains("<https://example.com/app?a=1&amp;b=2|Dashboard>"),
            "{out}"
        );
        assert!(out.contains("`a &amp; b`"), "{out}");
        assert!(out.contains("- *Node*: n1 · *State*: up"), "{out}");
    }

    #[test]
    fn test_markdown_to_telegram_html_escapes_and_formats() {
        let md = "\
# Alert <Urgent>
Value **a & b** with `x < y`
```rust
let z = a < b && c > d;
```
| Metric | Value |
|---|---|
| temp | 90 < 100 |";
        let out = markdown_to_telegram_html(md);
        assert!(out.contains("<b>Alert &lt;Urgent&gt;</b>"), "{out}");
        assert!(out.contains("<b>a &amp; b</b>"), "{out}");
        assert!(out.contains("<code>x &lt; y</code>"), "{out}");
        assert!(
            out.contains("<pre>let z = a &lt; b &amp;&amp; c &gt; d;</pre>"),
            "{out}"
        );
        assert!(
            out.contains("- <b>Metric</b>: temp · <b>Value</b>: 90 &lt; 100"),
            "{out}"
        );
    }

    #[test]
    fn test_markdown_to_email_html_prevents_xss_and_preserves_structure() {
        let md = "\
## Summary <script>alert(\"xss\")</script>
Line one
Line two with **bold** and `code`

---

- Bullet 1
- Bullet 2

1. First
2. Second

| Host | Status |
| --- | --- |
| gw-1 | <img onerror=alert(1)> |

```
raw <tag>
```";
        let out = markdown_to_email_html(md);
        assert!(!out.contains("<script>"), "XSS leaked: {out}");
        assert!(!out.contains("<img"), "XSS leaked: {out}");
        assert!(out.contains("&lt;script&gt;alert(&quot;xss&quot;)&lt;/script&gt;"));
        assert!(out.contains("Line one<br />\nLine two with <strong>bold</strong>"));
        assert!(out.contains("white-space:pre-wrap;"));
        assert!(out.contains("<hr "));
        assert!(out.contains("<ul ") && out.contains("<li "));
        assert!(out.contains("<ol ") && out.contains("<li "));
        assert!(out.contains("<table ") && out.contains("<th ") && out.contains("<td "));
        assert!(out.contains("<pre ") && out.contains("raw &lt;tag&gt;"));
    }

    #[test]
    fn preceding_bracket_does_not_swallow_markdown_link() {
        let input = "[WARN] Sensor offline — see [Dashboard](https://example.com)";
        let slack = markdown_to_slack_mrkdwn(input);
        assert_eq!(
            slack,
            "[WARN] Sensor offline — see <https://example.com|Dashboard>"
        );
        let email = markdown_to_email_html(input);
        assert!(
            email.contains("[WARN] Sensor offline — see <a href=\"https://example.com\""),
            "email={email}"
        );
        assert!(email.contains(">Dashboard</a>"), "email={email}");
    }

    #[test]
    fn feishu_card_sections_convert_headings_hr_backticks_and_tables() {
        let md = "## AI Report\n\n### Section 1\nBody line\n### Section 2\nDetails\n\n| Metric | Value |\n| --- | --- |\n| Total | 10 |\n\n---\n\nReport: `/var/log/report.md`\n\n```sh\necho `ok`\n```";
        let sections = markdown_to_feishu_card_sections(md);
        assert_eq!(sections.len(), 2, "sections={sections:?}");

        assert!(!sections[0].contains("##"), "{}", sections[0]);
        assert!(!sections[0].contains("###"), "{}", sections[0]);
        assert!(sections[0].contains("**AI Report**"), "{}", sections[0]);
        assert!(
            sections[0].contains("\n\n**Section 1**\nBody line"),
            "{}",
            sections[0]
        );
        assert!(
            sections[0].contains("\n\n**Section 2**\nDetails"),
            "{}",
            sections[0]
        );
        assert!(
            sections[0].contains("- **Metric**: Total · **Value**: 10"),
            "{}",
            sections[0]
        );

        let non_code_prefix = sections[1].lines().next().expect("section 2 first line");
        assert!(
            !non_code_prefix.contains('`'),
            "inline backticks leaked: {non_code_prefix}"
        );
        assert_eq!(non_code_prefix, "Report: /var/log/report.md");
        assert!(!sections[1].contains("```"), "{}", sections[1]);
        assert!(sections[1].contains("echo `ok`"), "{}", sections[1]);
    }
}

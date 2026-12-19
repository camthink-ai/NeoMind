use std::collections::{HashMap, HashSet};

use super::policy::text_prefers_chinese as contains_cjk;

const MAX_SECTION_TAIL: usize = 64;
const MAX_PARAPHRASE_TAIL_PARAS: usize = 24;

/// Tracks fenced code blocks (` ``` ` and `~~~`), ignoring single-line inline
/// fences such as ```` ```foo``` ```` or `~~~foo~~~`.
#[derive(Default)]
struct FenceTracker {
    active_marker: Option<&'static str>,
}

impl FenceTracker {
    /// Returns `true` if `trimmed_line` is a fence delimiter (caller should skip
    /// the line). Otherwise returns `false` and caller checks [`Self::in_fence`].
    fn step(&mut self, trimmed_line: &str) -> bool {
        let marker = if trimmed_line.starts_with("```") {
            "```"
        } else if trimmed_line.starts_with("~~~") {
            "~~~"
        } else {
            return false;
        };
        let rest = &trimmed_line[marker.len()..];
        let is_single_line = rest.contains(marker);
        if !is_single_line {
            match self.active_marker {
                None => self.active_marker = Some(marker),
                Some(active) if active == marker => self.active_marker = None,
                Some(_) => {}
            }
        }
        true
    }

    fn in_fence(&self) -> bool {
        self.active_marker.is_some()
    }
}

fn is_divider_line(trimmed: &str) -> bool {
    !trimmed.is_empty() && trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | '='))
}

fn strip_enclosing_brackets(s: &str) -> Option<&str> {
    let mut chars = s.chars();
    let first = chars.next()?;
    let last = chars.next_back()?;
    let pair = match (first, last) {
        ('(', ')') => ('(', ')'),
        ('（', '）') => ('（', '）'),
        ('[', ']') => ('[', ']'),
        ('【', '】') => ('【', '】'),
        _ => return None,
    };
    let mut depth = 0usize;
    let total_chars = s.chars().count();
    for (idx, ch) in s.chars().enumerate() {
        if ch == pair.0 {
            depth += 1;
        } else if ch == pair.1 {
            depth = depth.saturating_sub(1);
            if depth == 0 && idx + 1 < total_chars {
                return None;
            }
        }
    }
    (depth == 0).then(|| &s[first.len_utf8()..s.len() - last.len_utf8()])
}

fn strip_list_or_heading_prefix(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim_start();
        if trimmed.starts_with('#') {
            let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
            if (1..=6).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
                s = &trimmed[hashes + 1..];
                continue;
            }
        }
        let mut stripped_bullet = None;
        for prefix in ["- ", "* ", "• "] {
            if let Some(rest) = trimmed.strip_prefix(prefix) {
                stripped_bullet = Some(rest);
                break;
            }
        }
        if let Some(rest) = stripped_bullet {
            s = rest;
            continue;
        }
        let digit_bytes = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (1..=2).contains(&digit_bytes) {
            let after_digits = &trimmed[digit_bytes..];
            if let Some(rest) = after_digits
                .strip_prefix(". ")
                .or_else(|| {
                    after_digits
                        .strip_prefix('.')
                        .filter(|r| !r.as_bytes().first().is_some_and(u8::is_ascii_digit))
                })
                .or_else(|| after_digits.strip_prefix('、'))
                .or_else(|| after_digits.strip_prefix(") "))
            {
                s = rest;
                continue;
            }
        }
        return trimmed;
    }
}

fn normalize_for_loop(raw: &str, strip_markdown_chars: bool) -> String {
    let mut current = if strip_markdown_chars {
        strip_list_or_heading_prefix(raw.trim())
    } else {
        raw.trim()
    };
    if !strip_markdown_chars {
        loop {
            let mut next = current.trim();
            for prefix in ["- ", "* ", "• "] {
                if let Some(stripped) = next.strip_prefix(prefix) {
                    next = stripped.trim_start();
                }
            }
            next = next
                .trim_end_matches([
                    '.', '!', '?', '。', '！', '？', ':', '：', '；', ';', '，', ',',
                ])
                .trim();
            for marker in ["**", "__", "*"] {
                if next.len() > marker.len() * 2
                    && next.starts_with(marker)
                    && next.ends_with(marker)
                {
                    next = next[marker.len()..next.len() - marker.len()].trim();
                }
            }
            if let Some(inner) = strip_enclosing_brackets(next) {
                next = inner.trim();
            }
            if next == current {
                break;
            }
            current = next;
        }
    }
    let mut out = String::with_capacity(current.len());
    let mut prev_ws = false;
    for ch in current.chars() {
        if strip_markdown_chars && matches!(ch, '*' | '_' | '`') {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.extend(ch.to_lowercase());
            prev_ws = false;
        }
    }
    if strip_markdown_chars {
        out.trim()
            .trim_end_matches([
                '.', '!', '?', '。', '！', '？', ':', '：', '；', ';', '，', ',',
            ])
            .trim()
            .to_string()
    } else {
        out
    }
}

fn normalize_clause_for_loop_check(raw: &str) -> String {
    normalize_for_loop(raw, false)
}

fn normalize_section_line(raw_line: &str) -> String {
    normalize_for_loop(raw_line, true)
}

fn count_ascii_numeric_runs(s: &str) -> usize {
    let mut runs = 0usize;
    let mut in_digits = false;
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            if !in_digits {
                runs += 1;
                in_digits = true;
            }
        } else {
            in_digits = false;
        }
    }
    runs
}

/// Normalize a short line into its compact lowercase alphanumeric+CJK key,
/// returning `None` if outside `1..=48` chars or containing `> 1` numeric run.
fn compact_short_line_key(trimmed_line: &str) -> Option<String> {
    if count_ascii_numeric_runs(trimmed_line) > 1 {
        return None;
    }
    let key: String = trimmed_line
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let len = key.chars().count();
    (1..=48).contains(&len).then_some(key)
}

/// Sorted, deduplicated 2-char alphanumeric+CJK shingles packed into `u64`.
fn build_2char_shingles(s: &str) -> Vec<u64> {
    let chars: Vec<char> = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if chars.len() < 2 {
        return Vec::new();
    }
    let mut out: Vec<u64> = chars
        .windows(2)
        .map(|w| ((w[0] as u64) << 32) | (w[1] as u64))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Fast O(|a| + |b|) intersection count on sorted, deduplicated shingle slices.
fn sorted_shingle_intersection(a: &[u64], b: &[u64]) -> usize {
    let (mut i, mut j, mut hits) = (0usize, 0usize, 0usize);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                hits += 1;
                i += 1;
                j += 1;
            }
        }
    }
    hits
}

fn sorted_shingle_union_overlap(target: &[u64], others: &[&[u64]]) -> (usize, f64) {
    if target.is_empty() {
        return (0, 0.0);
    }
    let hits = target
        .iter()
        .filter(|sh| others.iter().any(|o| o.binary_search(sh).is_ok()))
        .count();
    (hits, hits as f64 / target.len() as f64)
}

fn split_prose_sentences(line: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < line.len() {
        let ch = line[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();
        let is_cjk_end = matches!(ch, '。' | '！' | '？');
        let is_ascii_end = if matches!(ch, '.' | '!' | '?') {
            let is_list_number_dot = ch == '.'
                && (1..=2).contains(&(i - start))
                && line[start..i].bytes().all(|b| b.is_ascii_digit())
                && line[i + ch_len..].starts_with(' ');
            if is_list_number_dot {
                false
            } else {
                let mut probe = i + ch_len;
                while probe < line.len() {
                    let next_ch = line[probe..].chars().next().unwrap();
                    if matches!(next_ch, ')' | ']' | '"' | '\'' | '*' | '_') {
                        probe += next_ch.len_utf8();
                    } else {
                        break;
                    }
                }
                probe == line.len()
                    || line[probe..]
                        .chars()
                        .next()
                        .is_some_and(char::is_whitespace)
            }
        } else {
            false
        };
        if is_cjk_end || is_ascii_end {
            let mut end = i + ch_len;
            while end < line.len() {
                let next_ch = line[end..].chars().next().unwrap();
                if matches!(
                    next_ch,
                    '）' | ')' | '】' | ']' | '”' | '"' | '\'' | '*' | '_'
                ) {
                    end += next_ch.len_utf8();
                } else {
                    break;
                }
            }
            parts.push(&line[start..end]);
            start = end;
            while start < line.len() && line[start..].starts_with(' ') {
                start += 1;
            }
            i = start;
            continue;
        }
        i += ch_len;
    }
    if start < line.len() {
        parts.push(&line[start..]);
    }
    parts
}

fn line_normalized_prose_clauses(trimmed_line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in split_prose_sentences(trimmed_line) {
        let orig = seg.trim();
        if orig.is_empty() {
            continue;
        }
        let norm = normalize_clause_for_loop_check(orig);
        if !norm.is_empty() && !is_divider_line(&norm) {
            out.push(norm);
        }
    }
    out
}

fn extract_normalized_prose_clauses(text: &str) -> Vec<(String, String)> {
    let mut clauses = Vec::new();
    let mut fence = FenceTracker::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || fence.step(line) || fence.in_fence() || line.starts_with('|') {
            continue;
        }
        for seg in split_prose_sentences(line) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            let norm_non_ws = norm.chars().filter(|c| !c.is_whitespace()).count();
            let divider = is_divider_line(&norm);
            let has_alnum = norm.chars().any(|c| c.is_ascii_alphanumeric());
            let is_structured_data_clause = !divider
                && has_alnum
                && norm_non_ws >= 3
                && (orig.starts_with("- ")
                    || orig.starts_with("* ")
                    || norm.chars().any(|c| c.is_ascii_digit()));
            if !divider
                && ((contains_cjk(&norm) && norm_non_ws >= 2)
                    || norm_non_ws >= 12
                    || is_structured_data_clause)
            {
                clauses.push((orig.to_string(), norm));
            }
        }
    }
    clauses
}

fn max_consecutive<'a>(norms: impl Iterator<Item = &'a str>) -> usize {
    let mut max_consec = 0usize;
    let mut cur_consec = 0usize;
    let mut prev: Option<&str> = None;
    for norm in norms {
        if prev == Some(norm) {
            cur_consec += 1;
        } else {
            cur_consec = 1;
            prev = Some(norm);
        }
        max_consec = max_consec.max(cur_consec);
    }
    max_consec
}

fn window_has_short_loop(window: &[(String, String)]) -> bool {
    if window.len() < 8 {
        return false;
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut non_bullet_counts: HashMap<&str, usize> = HashMap::new();
    let mut non_bullet_max_count = 0usize;
    let mut non_bullet_non_trivial_max_count = 0usize;
    for (orig, norm) in window {
        *counts.entry(norm.as_str()).or_insert(0) += 1;
        let trimmed_orig = orig.trim_start();
        if !trimmed_orig.starts_with("- ") && !trimmed_orig.starts_with("* ") {
            let nb = non_bullet_counts.entry(norm.as_str()).or_insert(0);
            *nb += 1;
            non_bullet_max_count = non_bullet_max_count.max(*nb);
            if *nb > non_bullet_non_trivial_max_count
                && norm.chars().filter(|ch| !ch.is_whitespace()).count() >= 4
            {
                non_bullet_non_trivial_max_count = *nb;
            }
        }
    }
    let max_consec = max_consecutive(window.iter().map(|(_, n)| n.as_str()));
    let unique_ratio = counts.len() as f64 / window.len() as f64;

    let tail = &window[window.len().saturating_sub(10)..];
    let mut tail_counts: HashMap<&str, usize> = HashMap::new();
    let mut tail_max = 0usize;
    for (_, norm) in tail {
        let c = tail_counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        tail_max = tail_max.max(*c);
    }
    let tail_unique_ratio = tail_counts.len() as f64 / tail.len() as f64;

    let tail12 = &window[window.len().saturating_sub(12)..];
    let mut tail12_short_counts: HashMap<&str, usize> = HashMap::new();
    let mut tail12_short_total = 0usize;
    let mut tail12_short_max = 0usize;
    for (orig, norm) in tail12 {
        let t = orig.trim_start();
        if !t.starts_with("- ")
            && !t.starts_with("* ")
            && !t.contains('|')
            && !t.contains(':')
            && !t.contains('：')
            && norm.chars().filter(|ch| !ch.is_whitespace()).count() <= 18
        {
            tail12_short_total += 1;
            let sc = tail12_short_counts.entry(norm.as_str()).or_insert(0);
            *sc += 1;
            tail12_short_max = tail12_short_max.max(*sc);
        }
    }
    let tail12_short_unique_ratio = if tail12_short_total == 0 {
        1.0
    } else {
        tail12_short_counts.len() as f64 / tail12_short_total as f64
    };

    max_consec >= 4
        || (tail.len() >= 8 && tail_max >= 4 && tail_unique_ratio <= 0.50)
        || (non_bullet_max_count >= 5 && unique_ratio <= 0.50)
        || (window.len() >= 12 && non_bullet_max_count >= 3 && unique_ratio <= 0.40)
        || (window.len() >= 8 && non_bullet_non_trivial_max_count >= 4 && unique_ratio <= 0.50)
        || (tail12.len() >= 10
            && tail12_short_total >= 6
            && tail12_short_max >= 3
            && tail12_short_unique_ratio <= 0.75)
}

struct BlockFingerprint {
    start_line: usize,
    compact_text: String,
    shingles: Vec<u64>,
    numeric_tokens: HashSet<String>,
}

fn normalize_heading_candidate(trimmed: &str) -> Option<String> {
    let raw = if trimmed.starts_with('#') {
        let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
        if (1..=4).contains(&hashes) && trimmed.as_bytes().get(hashes) == Some(&b' ') {
            trimmed[hashes + 1..].trim()
        } else {
            return None;
        }
    } else if trimmed.len() > 4 && trimmed.starts_with("**") && trimmed.ends_with("**") {
        let inner = trimmed[2..trimmed.len() - 2].trim();
        if inner.contains("**") || inner.chars().count() > 40 {
            return None;
        }
        inner
    } else {
        return None;
    };
    let norm = normalize_section_line(raw);
    (norm.chars().filter(|c| !c.is_whitespace()).count() >= 2).then_some(norm)
}

fn build_section_fingerprint(
    lines: &[&str],
    start_line: usize,
    end_line: usize,
    min_compact_chars: usize,
) -> Option<BlockFingerprint> {
    let mut compact = String::new();
    let mut numeric_tokens = HashSet::new();
    let mut fence = FenceTracker::default();

    for raw_line in &lines[start_line..end_line] {
        let trimmed = raw_line.trim();
        if fence.step(trimmed)
            || fence.in_fence()
            || trimmed.is_empty()
            || trimmed.starts_with('|')
            || is_divider_line(trimmed)
        {
            continue;
        }
        let norm = normalize_section_line(trimmed);
        if norm.is_empty() {
            continue;
        }
        for tok in norm.split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '(' | ')'
                        | '（'
                        | '）'
                        | '['
                        | ']'
                        | '【'
                        | '】'
                        | ','
                        | '，'
                        | '；'
                        | ';'
                        | '：'
                        | ':'
                        | '。'
                        | '！'
                        | '？'
                        | '"'
                        | '\''
                        | '/'
                        | '='
                )
        }) {
            if !tok.is_empty() && tok.chars().any(|c| c.is_ascii_digit()) {
                numeric_tokens.insert(tok.to_string());
            }
        }
        for ch in norm.chars().filter(|c| !c.is_whitespace()) {
            compact.push(ch);
        }
    }

    if compact.chars().count() < min_compact_chars {
        return None;
    }
    let shingles = build_2char_shingles(&compact);
    Some(BlockFingerprint {
        start_line,
        compact_text: compact,
        shingles,
        numeric_tokens,
    })
}

fn blocks_numeric_compatible(a: &BlockFingerprint, b: &BlockFingerprint) -> bool {
    if a.numeric_tokens.len() >= 2 && b.numeric_tokens.len() >= 2 {
        let overlap_num = a.numeric_tokens.intersection(&b.numeric_tokens).count();
        let max_num = a.numeric_tokens.len().max(b.numeric_tokens.len());
        return (overlap_num as f64 / max_num as f64) >= 0.60;
    }
    true
}

fn sections_are_near_duplicates(a: &BlockFingerprint, b: &BlockFingerprint) -> bool {
    let min_sh = a.shingles.len().min(b.shingles.len());
    let max_sh = a.shingles.len().max(b.shingles.len());
    if min_sh < 15 || (min_sh as f64 / max_sh as f64) < 0.25 {
        return false;
    }
    let overlap_sh = sorted_shingle_intersection(&a.shingles, &b.shingles);
    (overlap_sh as f64 / min_sh as f64) >= 0.62 && blocks_numeric_compatible(a, b)
}

fn short_divider_sections_similar(a: &BlockFingerprint, b: &BlockFingerprint) -> bool {
    if a.compact_text == b.compact_text {
        return true;
    }
    let min_sh = a.shingles.len().min(b.shingles.len());
    if min_sh < 3 {
        return false;
    }
    let overlap_sh = sorted_shingle_intersection(&a.shingles, &b.shingles);
    (overlap_sh as f64 / min_sh as f64) >= 0.35
}

fn first_loop_cut_in_sections(sections: &[BlockFingerprint]) -> Option<usize> {
    let sections = &sections[sections.len().saturating_sub(MAX_SECTION_TAIL)..];
    if sections.len() < 3 {
        return None;
    }
    for i in 0..sections.len() {
        let mut first_match: Option<usize> = None;
        for j in (i + 1)..sections.len() {
            if sections_are_near_duplicates(&sections[i], &sections[j]) {
                if let Some(cut) = first_match {
                    return Some(cut);
                }
                first_match = Some(sections[j].start_line);
            }
        }
    }
    None
}

fn find_short_divider_closing_loop_cut_line(
    lines: &[&str],
    divider_ranges: &[(usize, usize)],
) -> Option<usize> {
    if divider_ranges.len() < 5 {
        return None;
    }
    let tail_ranges = &divider_ranges[1..];
    let tail_ranges = &tail_ranges[tail_ranges.len().saturating_sub(MAX_SECTION_TAIL)..];
    let short_secs: Vec<BlockFingerprint> = tail_ranges
        .iter()
        .filter_map(|&(s, e)| {
            let raw_alnum: usize = lines[s..e]
                .iter()
                .flat_map(|l| l.chars())
                .filter(|c| c.is_alphanumeric())
                .count();
            if raw_alnum > 140 {
                return None;
            }
            let fp = build_section_fingerprint(lines, s, e, 2)?;
            (fp.compact_text.chars().count() <= 110 && fp.numeric_tokens.len() <= 1).then_some(fp)
        })
        .collect();
    if short_secs.len() < 3 {
        return None;
    }
    for i in 0..short_secs.len() {
        let mut match_count = 0usize;
        for j in (i + 1)..short_secs.len() {
            if short_divider_sections_similar(&short_secs[i], &short_secs[j]) {
                match_count += 1;
                if match_count >= 2 {
                    return Some(short_secs[i].start_line);
                }
            }
        }
    }
    None
}

fn find_repetitive_section_loop_cut_line(lines: &[&str]) -> Option<usize> {
    if lines.len() < 6 {
        return None;
    }

    // Primary segmentation: horizontal dividers outside code fences.
    let mut divider_ranges = Vec::new();
    let mut sec_start = 0usize;
    let mut fence = FenceTracker::default();
    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if fence.step(trimmed) || fence.in_fence() {
            continue;
        }
        if is_divider_line(trimmed) {
            if idx > sec_start {
                divider_ranges.push((sec_start, idx));
            }
            sec_start = idx + 1;
        }
    }
    if sec_start < lines.len() {
        divider_ranges.push((sec_start, lines.len()));
    }
    let divider_sections: Vec<BlockFingerprint> = divider_ranges
        .iter()
        .filter_map(|&(s, e)| build_section_fingerprint(lines, s, e, 24))
        .collect();
    if let Some(cut) = first_loop_cut_in_sections(&divider_sections) {
        return Some(cut);
    }
    if let Some(cut) = find_short_divider_closing_loop_cut_line(lines, &divider_ranges) {
        return Some(cut);
    }

    // Fallback segmentation: repeated headings occurring >= 3 times outside code fences.
    let mut heading_positions = Vec::new();
    let mut heading_counts: HashMap<String, usize> = HashMap::new();
    let mut fence = FenceTracker::default();
    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if fence.step(trimmed) || fence.in_fence() {
            continue;
        }
        if let Some(norm_heading) = normalize_heading_candidate(trimmed) {
            *heading_counts.entry(norm_heading.clone()).or_insert(0) += 1;
            heading_positions.push((idx, norm_heading));
        }
    }
    let split_starts: Vec<usize> = heading_positions
        .into_iter()
        .filter_map(|(idx, norm)| {
            (heading_counts.get(&norm).copied().unwrap_or(0) >= 3).then_some(idx)
        })
        .collect();
    if split_starts.len() >= 3 {
        let heading_sections: Vec<BlockFingerprint> = split_starts
            .iter()
            .enumerate()
            .filter_map(|(i, &start)| {
                let end = split_starts.get(i + 1).copied().unwrap_or(lines.len());
                build_section_fingerprint(lines, start, end, 24)
            })
            .collect();
        if let Some(cut) = first_loop_cut_in_sections(&heading_sections) {
            return Some(cut);
        }
    }

    None
}

/// Detect contiguous trailing short-line/short-paragraph repetition loops outside
/// code fences, tables, and headings (`>= 80%` repeating lines in the suffix).
fn find_short_line_repetition_loop_cut_line(lines: &[&str]) -> Option<usize> {
    if lines.len() < 5 {
        return None;
    }
    let mut fence = FenceTracker::default();
    let mut tail_entries: Vec<(usize, String)> = Vec::new();

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if fence.step(trimmed) || fence.in_fence() {
            tail_entries.clear();
            continue;
        }
        if trimmed.is_empty() || is_divider_line(trimmed) {
            continue;
        }
        if trimmed.starts_with('|') || trimmed.starts_with('#') {
            tail_entries.clear();
            continue;
        }
        let Some(key) = compact_short_line_key(trimmed) else {
            tail_entries.clear();
            continue;
        };
        tail_entries.push((idx, key));
    }

    if tail_entries.len() < 5 {
        return None;
    }

    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut repeated_lines = 0usize;
    let mut keys_5plus = 0usize;
    let mut keys_3plus_count = 0usize;
    let mut keys_3plus_sum = 0usize;
    let mut earliest_cut: Option<usize> = None;

    for start in (0..tail_entries.len()).rev() {
        let k = tail_entries[start].1.as_str();
        let entry = counts.entry(k).or_insert(0);
        *entry += 1;
        let new_c = *entry;

        if new_c == 2 {
            repeated_lines += 2;
        } else if new_c > 2 {
            repeated_lines += 1;
        }
        if new_c == 3 {
            keys_3plus_count += 1;
            keys_3plus_sum += 3;
        } else if new_c > 3 {
            keys_3plus_sum += 1;
        }
        if new_c == 5 {
            keys_5plus += 1;
        }

        let total = tail_entries.len() - start;
        let single_5plus = keys_5plus > 0;
        let multi_3plus = keys_3plus_count >= 2 && keys_3plus_sum >= 6;
        if total >= 5
            && repeated_lines * 5 >= total * 4
            && new_c >= 2
            && (single_5plus || multi_3plus)
        {
            let cut_line = tail_entries[start].0;
            earliest_cut = Some(if cut_line == 0 {
                tail_entries[start + 1].0
            } else {
                cut_line
            });
        }
    }
    earliest_cut
}

/// Detect contiguous trailing paraphrased closing-paragraph loops outside code
/// fences, markdown tables, and headings — keeping the first paragraph intact.
fn find_paraphrased_closing_paragraph_loop_cut_line(lines: &[&str]) -> Option<usize> {
    struct ParaInfo {
        start_line: usize,
        is_paren_meta: bool,
        shingles: Vec<u64>,
    }

    if lines.len() < 5 {
        return None;
    }

    let mut fence = FenceTracker::default();
    let mut cur_start: Option<usize> = None;
    let mut cur_buf = String::new();
    let mut tail_paras: Vec<ParaInfo> = Vec::new();

    let flush_para = |cur_start: &mut Option<usize>,
                      cur_buf: &mut String,
                      out: &mut Vec<ParaInfo>| {
        if let Some(start_line) = cur_start.take() {
            let trimmed = cur_buf.trim();
            if !trimmed.is_empty() {
                let compact_len = trimmed.chars().filter(|c| c.is_alphanumeric()).count();
                let numeric_runs = count_ascii_numeric_runs(trimmed);
                if !(6..=80).contains(&compact_len) || numeric_runs > 1 {
                    out.clear();
                } else {
                    let shingles = build_2char_shingles(trimmed);
                    if shingles.len() < 5 {
                        out.clear();
                    } else {
                        let is_paren_meta = (trimmed.starts_with('（') && trimmed.ends_with('）'))
                            || (trimmed.starts_with('(') && trimmed.ends_with(')'));
                        out.push(ParaInfo {
                            start_line,
                            is_paren_meta,
                            shingles,
                        });
                    }
                }
            }
            cur_buf.clear();
        }
    };

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        let is_bold_heading = trimmed.starts_with("**")
            && trimmed.ends_with("**")
            && trimmed.len() > 4
            && !trimmed[2..trimmed.len() - 2].contains("**");
        if fence.step(trimmed)
            || fence.in_fence()
            || trimmed.starts_with('|')
            || trimmed.starts_with('#')
            || is_bold_heading
        {
            flush_para(&mut cur_start, &mut cur_buf, &mut tail_paras);
            tail_paras.clear();
            continue;
        }
        if trimmed.is_empty() || is_divider_line(trimmed) {
            flush_para(&mut cur_start, &mut cur_buf, &mut tail_paras);
            continue;
        }
        if cur_start.is_none() {
            cur_start = Some(idx);
        } else {
            cur_buf.push('\n');
        }
        cur_buf.push_str(trimmed);
    }
    flush_para(&mut cur_start, &mut cur_buf, &mut tail_paras);

    if tail_paras.len() < 5 {
        return None;
    }

    let is_paraphrased =
        |(hits, ov): (usize, f64)| (hits >= 4 && ov >= 0.16) || (hits >= 3 && ov >= 0.25);

    let window_start = tail_paras.len().saturating_sub(MAX_PARAPHRASE_TAIL_PARAS);
    let tail = &tail_paras[window_start..];
    let max_start = tail.len().saturating_sub(5);
    for start in 0..=max_start {
        let slice = &tail[start..];
        let total = slice.len();

        let others0: Vec<&[u64]> = slice[1..].iter().map(|p| p.shingles.as_slice()).collect();
        if !is_paraphrased(sorted_shingle_union_overlap(&slice[0].shingles, &others0)) {
            continue;
        }

        let mut paraphrased_count = 1usize;
        let mut max_pair_ov = vec![0.0f64; total];
        max_pair_ov[0] = others0
            .iter()
            .map(|o| {
                sorted_shingle_intersection(&slice[0].shingles, o) as f64
                    / slice[0].shingles.len() as f64
            })
            .fold(0.0f64, f64::max);
        for i in 1..total {
            let others: Vec<&[u64]> = slice
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, p)| p.shingles.as_slice())
                .collect();
            if is_paraphrased(sorted_shingle_union_overlap(&slice[i].shingles, &others)) {
                paraphrased_count += 1;
            }
            max_pair_ov[i] = others
                .iter()
                .map(|o| {
                    sorted_shingle_intersection(&slice[i].shingles, o) as f64
                        / slice[i].shingles.len() as f64
                })
                .fold(0.0f64, f64::max);
        }

        let paren_meta_count = slice.iter().filter(|p| p.is_paren_meta).count();
        let near_dup_count = max_pair_ov.iter().filter(|&&ov| ov >= 0.45).count();
        if paraphrased_count >= 4
            && paraphrased_count * 10 >= total * 7
            && (paren_meta_count >= 2 || near_dup_count >= 3)
        {
            let mut abs_start = window_start + start;
            while abs_start > 0 {
                let win_end = (abs_start + 8).min(tail_paras.len());
                let others: Vec<&[u64]> = tail_paras[abs_start..win_end]
                    .iter()
                    .map(|p| p.shingles.as_slice())
                    .collect();
                if is_paraphrased(sorted_shingle_union_overlap(
                    &tail_paras[abs_start - 1].shingles,
                    &others,
                )) {
                    abs_start -= 1;
                } else {
                    break;
                }
            }
            return Some(tail_paras[abs_start + 1].start_line);
        }
    }
    None
}

fn clauses_have_loop(clauses: &[(String, String)]) -> bool {
    if clauses.is_empty() {
        return false;
    }
    if max_consecutive(clauses.iter().map(|(_, n)| n.as_str())) >= 4 {
        return true;
    }
    let all_unique_ratio = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .collect::<HashSet<_>>()
        .len() as f64
        / clauses.len() as f64;

    let long_clauses: Vec<&str> = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .filter(|norm| norm.chars().filter(|c| !c.is_whitespace()).count() >= 12)
        .collect();
    if long_clauses.len() >= 6 {
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut max_count = 0usize;
        for norm in &long_clauses {
            let c = counts.entry(*norm).or_insert(0);
            *c += 1;
            max_count = max_count.max(*c);
        }
        let max_consec = max_consecutive(long_clauses.iter().copied());
        let long_unique_ratio = counts.len() as f64 / long_clauses.len() as f64;
        if max_consec >= 3
            || (max_count >= 4 && all_unique_ratio <= 0.55)
            || (max_count >= 3 && all_unique_ratio <= 0.50)
            || (long_unique_ratio <= 0.45 && all_unique_ratio <= 0.50)
        {
            return true;
        }
    }

    if clauses.len() >= 8 {
        let tail24 = &clauses[clauses.len().saturating_sub(24)..];
        let tail16 = &clauses[clauses.len().saturating_sub(16)..];
        return window_has_short_loop(clauses)
            || window_has_short_loop(tail24)
            || window_has_short_loop(tail16);
    }
    false
}

fn find_block_loop_cuts(lines: &[&str]) -> [Option<usize>; 3] {
    [
        find_repetitive_section_loop_cut_line(lines),
        find_short_line_repetition_loop_cut_line(lines),
        find_paraphrased_closing_paragraph_loop_cut_line(lines),
    ]
}

/// Detect degenerate prose outputs stuck repeating the same sentence/clause or
/// closing block many times.
pub fn is_repetitive_output_loop(text: &str) -> bool {
    let clauses = extract_normalized_prose_clauses(text);
    if clauses_have_loop(&clauses) {
        return true;
    }
    let lines: Vec<&str> = text.lines().collect();
    find_repetitive_section_loop_cut_line(&lines).is_some()
        || find_short_line_repetition_loop_cut_line(&lines).is_some()
        || find_paraphrased_closing_paragraph_loop_cut_line(&lines).is_some()
}

/// Truncate detected repetition loops before feeding them back into retry
/// contexts or persisting them into session history (skipping code fences and
/// markdown tables so structured blocks never leak).
pub fn sanitize_repetitive_loop_for_history(text: &str) -> String {
    if !is_repetitive_output_loop(text) {
        return text.to_string();
    }
    sanitize_repetitive_loop_unchecked(text)
}

fn sanitize_repetitive_loop_unchecked(text: &str) -> String {
    let mut kept = Vec::new();
    let mut seen = HashSet::new();
    let mut chars_used = 0usize;
    let mut fence = FenceTracker::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || fence.step(line) || fence.in_fence() || line.starts_with('|') {
            continue;
        }
        let norm = normalize_clause_for_loop_check(line);
        if norm.is_empty() || !seen.insert(norm) {
            continue;
        }
        let remaining = 240usize.saturating_sub(chars_used);
        if remaining == 0 {
            break;
        }
        let clipped: String = line.chars().take(remaining).collect();
        chars_used += clipped.chars().count();
        kept.push(clipped);
        if kept.len() >= 2 || chars_used >= 240 {
            break;
        }
    }
    kept.join("\n")
}

/// Remove only the trailing repetitive loop (and any duplicated long prose
/// blocks such as a draft re-emitted before the final answer) from a
/// user-facing reply while keeping substantive Markdown reports, tables, and
/// code fences intact.
pub fn trim_repetitive_loop_tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let block_cuts = find_block_loop_cuts(&lines);
    let clauses = extract_normalized_prose_clauses(text);
    let base = if !clauses_have_loop(&clauses) && block_cuts.iter().all(Option::is_none) {
        text.to_string()
    } else {
        trim_repetitive_loop_tail_with_parsed(text, &lines, &clauses, block_cuts)
    };
    dedupe_duplicate_prose_blocks(&base)
}

/// Force-trim a trailing repetition loop after a mid-stream abort, even if the
/// aborted buffer landed near a clause-ratio threshold boundary.
pub fn trim_repetitive_loop_tail_aborted(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let block_cuts = find_block_loop_cuts(&lines);
    let clauses = extract_normalized_prose_clauses(text);
    let trimmed = trim_repetitive_loop_tail_with_parsed(text, &lines, &clauses, block_cuts);
    if trimmed != text {
        return dedupe_duplicate_prose_blocks(&trimmed);
    }
    // Fence- and table-aware sentence dedup fallback for near-threshold aborted buffers.
    let mut kept_lines = Vec::new();
    let mut seen = HashSet::new();
    let mut dropped = false;
    let mut fence = FenceTracker::default();
    for raw_line in &lines {
        let t = raw_line.trim();
        if fence.step(t) || fence.in_fence() || t.starts_with('|') {
            kept_lines.push(*raw_line);
            continue;
        }
        if t.is_empty() {
            kept_lines.push(*raw_line);
            continue;
        }
        let mut line_kept = Vec::new();
        let mut line_dropped = false;
        for seg in split_prose_sentences(t) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            if norm.is_empty() || seen.insert(norm) {
                line_kept.push(orig);
            } else {
                line_dropped = true;
                dropped = true;
            }
        }
        if !line_kept.is_empty() {
            if !line_dropped {
                kept_lines.push(*raw_line);
            } else {
                kept_lines.extend(line_kept);
            }
        }
    }
    if dropped && !kept_lines.is_empty() {
        dedupe_duplicate_prose_blocks(&kept_lines.join("\n"))
    } else {
        dedupe_duplicate_prose_blocks(&trimmed)
    }
}

struct ProseBlock {
    start_line: usize,
    end_line: usize,
    heading_line: Option<usize>,
    heading_norm: Option<String>,
    fp: BlockFingerprint,
    compact_len: usize,
}

fn prose_blocks_match(a: &ProseBlock, b: &ProseBlock, allow_near: bool) -> bool {
    if a.fp.compact_text == b.fp.compact_text {
        return true;
    }
    if !allow_near {
        return false;
    }
    let min_len = a.compact_len.min(b.compact_len);
    let max_len = a.compact_len.max(b.compact_len);
    if max_len == 0 || (min_len as f64 / max_len as f64) < 0.85 {
        return false;
    }
    let min_sh = a.fp.shingles.len().min(b.fp.shingles.len());
    if min_sh < 15 {
        return false;
    }
    let overlap_sh = sorted_shingle_intersection(&a.fp.shingles, &b.fp.shingles);
    (overlap_sh as f64 / min_sh as f64) >= 0.88 && blocks_numeric_compatible(&a.fp, &b.fp)
}

fn collect_substantial_prose_blocks(lines: &[&str]) -> Vec<ProseBlock> {
    const MIN_BLOCK_COMPACT_CHARS: usize = 40;
    let mut blocks = Vec::new();
    let mut fence = FenceTracker::default();
    let mut pending_heading: Option<(usize, String)> = None;
    let mut cur_start: Option<usize> = None;

    let flush = |start: usize,
                 end: usize,
                 pending_heading: &mut Option<(usize, String)>,
                 out: &mut Vec<ProseBlock>| {
        if let Some(fp) = build_section_fingerprint(lines, start, end, MIN_BLOCK_COMPACT_CHARS) {
            let compact_len = fp.compact_text.chars().count();
            let (heading_line, heading_norm) = match pending_heading.take() {
                Some((hl, hn)) => (Some(hl), Some(hn)),
                None => (None, None),
            };
            out.push(ProseBlock {
                start_line: start,
                end_line: end,
                heading_line,
                heading_norm,
                fp,
                compact_len,
            });
        }
    };

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if fence.step(trimmed) || fence.in_fence() {
            if let Some(start) = cur_start.take() {
                flush(start, idx, &mut pending_heading, &mut blocks);
            }
            pending_heading = None;
            continue;
        }
        if trimmed.is_empty() {
            if let Some(start) = cur_start.take() {
                flush(start, idx, &mut pending_heading, &mut blocks);
            }
            continue;
        }
        if is_divider_line(trimmed) || trimmed.starts_with('|') {
            if let Some(start) = cur_start.take() {
                flush(start, idx, &mut pending_heading, &mut blocks);
            }
            pending_heading = None;
            continue;
        }
        if let Some(h_norm) = normalize_heading_candidate(trimmed) {
            if let Some(start) = cur_start.take() {
                flush(start, idx, &mut pending_heading, &mut blocks);
            }
            pending_heading = Some((idx, h_norm));
            continue;
        }
        if cur_start.is_none() {
            cur_start = Some(idx);
        }
    }
    if let Some(start) = cur_start.take() {
        flush(start, lines.len(), &mut pending_heading, &mut blocks);
    }
    blocks
}

fn slice_has_code_fence_or_table(lines: &[&str], start: usize, end: usize) -> bool {
    let mut fence = FenceTracker::default();
    for raw_line in &lines[start.min(lines.len())..end.min(lines.len())] {
        let t = raw_line.trim();
        if fence.step(t) || fence.in_fence() || t.starts_with('|') {
            return true;
        }
    }
    false
}

fn find_duplicate_prose_block_removal(lines: &[&str]) -> Option<(usize, usize)> {
    const MIN_RUN_COMPACT_CHARS: usize = 120;
    const MIN_SINGLE_BLOCK_COMPACT_CHARS: usize = 200;

    let blocks = collect_substantial_prose_blocks(lines);
    if blocks.len() < 2 {
        return None;
    }

    // Prefer the longest matching run of >= 2 consecutive substantial paragraphs;
    // fall back to a single >= 200-char exact normalized duplicate block.
    let mut best: Option<(usize, usize, usize, usize)> = None; // (i, j, run_len, total_chars)
    for i in 0..blocks.len() {
        for j in (i + 1)..blocks.len() {
            if prose_blocks_match(&blocks[i], &blocks[j], true) {
                let mut run = 0usize;
                let mut chars = 0usize;
                while i + run < j
                    && j + run < blocks.len()
                    && prose_blocks_match(&blocks[i + run], &blocks[j + run], true)
                {
                    chars += blocks[i + run].compact_len;
                    run += 1;
                }
                if run >= 2 && chars >= MIN_RUN_COMPACT_CHARS {
                    let is_better =
                        best.is_none_or(|(_, _, br, bc)| run > br || (run == br && chars > bc));
                    if is_better {
                        best = Some((i, j, run, chars));
                    }
                }
            }
        }
    }

    if best.is_none() {
        for i in 0..blocks.len() {
            if blocks[i].compact_len < MIN_SINGLE_BLOCK_COMPACT_CHARS {
                continue;
            }
            for j in (i + 1)..blocks.len() {
                if prose_blocks_match(&blocks[i], &blocks[j], false) {
                    best = Some((i, j, 1, blocks[i].compact_len));
                    break;
                }
            }
            if best.is_some() {
                break;
            }
        }
    }

    let (i, j, run, _) = best?;
    let first = &blocks[i];
    let first_end = blocks[i + run - 1].end_line;
    let second = &blocks[j];
    let second_end = blocks[j + run - 1].end_line;
    if second.start_line < first_end {
        return None;
    }

    let matched_headings =
        first.heading_norm.is_some() && first.heading_norm == second.heading_norm;
    let copy1_start = if matched_headings {
        first.heading_line.unwrap_or(first.start_line)
    } else {
        first.start_line
    };
    let copy2_start = if matched_headings {
        second.heading_line.unwrap_or(second.start_line)
    } else {
        second.start_line
    };

    let len1: usize = blocks[i..i + run].iter().map(|b| b.compact_len).sum();
    let len2: usize = blocks[j..j + run].iter().map(|b| b.compact_len).sum();
    let gap_has_structured = slice_has_code_fence_or_table(lines, first_end, copy2_start);
    let gap_only_blanks_or_dividers = lines[first_end..copy2_start]
        .iter()
        .all(|l| l.trim().is_empty() || is_divider_line(l.trim()));

    if len2 < len1 {
        // Second copy looks truncated relative to the first; drop the second copy.
        let mut end = second_end;
        while end < lines.len() && lines[end].trim().is_empty() {
            end += 1;
        }
        return Some((copy2_start, end));
    }

    if (matched_headings || gap_only_blanks_or_dividers) && !gap_has_structured {
        // Drop the first copy plus any intervening draft/transition text up to
        // the start of the final matching copy.
        return Some((copy1_start, copy2_start));
    }

    if gap_has_structured {
        return None;
    }

    // Unrelated prose sits between the two copies: drop only the duplicate slice.
    let mut end = second_end;
    while end < lines.len() && lines[end].trim().is_empty() {
        end += 1;
    }
    Some((copy2_start, end))
}

/// Remove duplicated long prose blocks (2+ consecutive matching paragraphs
/// totaling ≥120 compact chars, or a single ≥200-char exact duplicate
/// paragraph) outside code fences and markdown tables.
pub fn dedupe_duplicate_prose_blocks(text: &str) -> String {
    let mut current = text.to_string();
    for _ in 0..4 {
        let lines: Vec<&str> = current.lines().collect();
        let Some((rm_start, rm_end)) = find_duplicate_prose_block_removal(&lines) else {
            break;
        };
        if rm_start >= rm_end || rm_end > lines.len() {
            break;
        }
        let mut kept: Vec<&str> = Vec::with_capacity(lines.len() - (rm_end - rm_start));
        kept.extend_from_slice(&lines[..rm_start]);
        if rm_start > 0
            && rm_end < lines.len()
            && kept.last().is_some_and(|l| l.trim().is_empty())
            && lines[rm_end].trim().is_empty()
        {
            let mut next_idx = rm_end;
            while next_idx < lines.len() && lines[next_idx].trim().is_empty() {
                next_idx += 1;
            }
            kept.extend_from_slice(&lines[next_idx..]);
        } else {
            kept.extend_from_slice(&lines[rm_end..]);
        }
        let next = kept.join("\n");
        if next.trim().is_empty() || next == current {
            break;
        }
        current = next;
    }
    current
}

fn trim_trailing_blank_or_divider(lines: &[&str], mut cut: usize) -> usize {
    cut = cut.min(lines.len());
    while cut > 0 && (lines[cut - 1].trim().is_empty() || is_divider_line(lines[cut - 1].trim())) {
        cut -= 1;
    }
    cut
}

fn trim_repetitive_loop_tail_with_parsed(
    text: &str,
    lines: &[&str],
    clauses: &[(String, String)],
    block_cuts: [Option<usize>; 3],
) -> String {
    for cut in block_cuts.into_iter().flatten() {
        let cut = trim_trailing_blank_or_divider(lines, cut);
        if cut < lines.len() {
            let candidate = lines[..cut].join("\n");
            if !candidate.trim().is_empty() && !is_repetitive_output_loop(&candidate) {
                return candidate;
            }
        }
    }

    // Pass A: strip trailing lines composed solely of loop clauses.
    for tail_win in [10usize, 16usize] {
        let tail = &clauses[clauses.len().saturating_sub(tail_win)..];
        let mut tail_counts: HashMap<&str, usize> = HashMap::new();
        for (_, norm) in tail {
            *tail_counts.entry(norm.as_str()).or_insert(0) += 1;
        }
        let mut tail_keys: HashSet<&str> = tail_counts
            .into_iter()
            .filter_map(|(k, c)| (c >= 3).then_some(k))
            .collect();
        if let Some((_, last_norm)) = clauses.last()
            && clauses.len() >= 2
            && clauses[clauses.len() - 2].1 == *last_norm
        {
            tail_keys.insert(last_norm.as_str());
        }
        if tail_keys.is_empty() {
            continue;
        }
        let mut cut = lines.len();
        let mut skipped_trailing_orphan = false;
        while cut > 0 {
            let trimmed = lines[cut - 1].trim();
            if trimmed.is_empty() || is_divider_line(trimmed) {
                cut -= 1;
                continue;
            }
            if trimmed.starts_with("```") || trimmed.starts_with("~~~") || trimmed.starts_with('|')
            {
                break;
            }
            let line_clauses = line_normalized_prose_clauses(trimmed);
            if !line_clauses.is_empty()
                && line_clauses.iter().all(|c| tail_keys.contains(c.as_str()))
            {
                cut -= 1;
                continue;
            }
            if !skipped_trailing_orphan && cut == lines.len() && cut >= 2 {
                let probe = trim_trailing_blank_or_divider(lines, cut - 1);
                if probe > 0 {
                    let prev_trimmed = lines[probe - 1].trim();
                    let prev_clauses = line_normalized_prose_clauses(prev_trimmed);
                    if !prev_trimmed.starts_with("```")
                        && !prev_trimmed.starts_with("~~~")
                        && !prev_trimmed.starts_with('|')
                        && !prev_clauses.is_empty()
                        && prev_clauses.iter().all(|c| tail_keys.contains(c.as_str()))
                    {
                        skipped_trailing_orphan = true;
                        cut = probe - 1;
                        continue;
                    }
                }
            }
            break;
        }
        let cut = trim_trailing_blank_or_divider(lines, cut);
        if cut < lines.len() {
            let candidate = lines[..cut].join("\n");
            if !candidate.trim().is_empty() && !is_repetitive_output_loop(&candidate) {
                return candidate;
            }
        }
    }

    // Pass B: forward cut restricted to clauses looping in the trailing 24 clauses.
    let tail24 = &clauses[clauses.len().saturating_sub(24)..];
    let mut tail24_counts: HashMap<&str, usize> = HashMap::new();
    for (_, norm) in tail24 {
        *tail24_counts.entry(norm.as_str()).or_insert(0) += 1;
    }
    let loop_keys: HashSet<&str> = tail24_counts
        .into_iter()
        .filter_map(|(k, c)| {
            let non_ws = k.chars().filter(|ch| !ch.is_whitespace()).count();
            ((c >= 3 && (non_ws >= 4 || contains_cjk(k))) || c >= 4).then_some(k)
        })
        .collect();

    let mut kept_lines: Vec<&str> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    let mut fence = FenceTracker::default();

    'outer: for raw_line in lines {
        let trimmed = raw_line.trim();
        if fence.step(trimmed) || fence.in_fence() || trimmed.is_empty() || trimmed.starts_with('|')
        {
            kept_lines.push(raw_line);
            continue;
        }
        for norm in line_normalized_prose_clauses(trimmed) {
            if loop_keys.contains(norm.as_str()) {
                let entry = counts.entry(norm).or_insert(0);
                *entry += 1;
                if *entry >= 3 {
                    break 'outer;
                }
            }
        }
        kept_lines.push(raw_line);
    }

    let final_len = trim_trailing_blank_or_divider(&kept_lines, kept_lines.len());
    kept_lines.truncate(final_len);

    let trimmed = kept_lines.join("\n");
    if trimmed.trim().is_empty() || is_repetitive_output_loop(&trimmed) {
        sanitize_repetitive_loop_unchecked(text)
    } else {
        trimmed
    }
}

use super::policy::text_prefers_chinese as contains_cjk;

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
    if depth == 0 {
        Some(&s[first.len_utf8()..s.len() - last.len_utf8()])
    } else {
        None
    }
}

fn normalize_clause_for_loop_check(raw: &str) -> String {
    let mut current = raw.trim();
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
            if next.len() > marker.len() * 2 && next.starts_with(marker) && next.ends_with(marker) {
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
    let mut out = String::with_capacity(current.len());
    let mut prev_ws = false;
    for ch in current.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out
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

fn is_multiline_fence_delimiter(trimmed_line: &str) -> bool {
    trimmed_line
        .strip_prefix("```")
        .is_some_and(|rest| !rest.contains("```"))
}

fn extract_normalized_prose_clauses(text: &str) -> Vec<(String, String)> {
    let mut clauses = Vec::new();
    let mut in_fence = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("```") {
            if is_multiline_fence_delimiter(line) {
                in_fence = !in_fence;
            }
            continue;
        }
        if in_fence || line.starts_with('|') {
            continue;
        }
        for seg in split_prose_sentences(line) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            let norm_non_ws = norm.chars().filter(|c| !c.is_whitespace()).count();
            let is_divider =
                !norm.is_empty() && norm.chars().all(|c| matches!(c, '-' | '*' | '_' | '='));
            let has_alnum = norm.chars().any(|c| c.is_ascii_alphanumeric());
            let is_structured_data_clause = !is_divider
                && has_alnum
                && norm_non_ws >= 3
                && (orig.starts_with("- ")
                    || orig.starts_with("* ")
                    || norm.chars().any(|c| c.is_ascii_digit()));
            if !is_divider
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

fn window_has_short_loop(window: &[(String, String)]) -> bool {
    if window.len() < 8 {
        return false;
    }
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut non_bullet_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let mut non_bullet_max_count = 0usize;
    let mut non_bullet_non_trivial_max_count = 0usize;
    let mut max_consec = 0usize;
    let mut cur_consec = 0usize;
    let mut prev_norm: Option<&str> = None;
    for (orig, norm) in window {
        let c = counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        let trimmed_orig = orig.trim_start();
        if !trimmed_orig.starts_with("- ") && !trimmed_orig.starts_with("* ") {
            let nb = non_bullet_counts.entry(norm.as_str()).or_insert(0);
            *nb += 1;
            if *nb > non_bullet_max_count {
                non_bullet_max_count = *nb;
            }
            if *nb > non_bullet_non_trivial_max_count
                && norm.chars().filter(|ch| !ch.is_whitespace()).count() >= 4
            {
                non_bullet_non_trivial_max_count = *nb;
            }
        }
        if prev_norm == Some(norm.as_str()) {
            cur_consec += 1;
        } else {
            cur_consec = 1;
            prev_norm = Some(norm.as_str());
        }
        if cur_consec > max_consec {
            max_consec = cur_consec;
        }
    }
    let unique_count = counts.len();
    let unique_ratio = unique_count as f64 / window.len() as f64;
    let tail = &window[window.len().saturating_sub(10)..];
    let mut tail_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut tail_max = 0usize;
    for (_, norm) in tail {
        let c = tail_counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        if *c > tail_max {
            tail_max = *c;
        }
    }
    let tail_unique_ratio = tail_counts.len() as f64 / tail.len() as f64;

    let tail12 = &window[window.len().saturating_sub(12)..];
    let mut tail12_short_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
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
            if *sc > tail12_short_max {
                tail12_short_max = *sc;
            }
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

struct SectionFingerprint {
    start_line: usize,
    compact_text: String,
    shingles: std::collections::HashSet<[char; 2]>,
    numeric_tokens: std::collections::HashSet<String>,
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
    if norm.chars().filter(|c| !c.is_whitespace()).count() < 2 {
        None
    } else {
        Some(norm)
    }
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
                .or_else(|| after_digits.strip_prefix('.'))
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

fn normalize_section_line(raw_line: &str) -> String {
    let stripped = strip_list_or_heading_prefix(raw_line.trim());
    let mut out = String::with_capacity(stripped.len());
    let mut prev_ws = false;
    for ch in stripped.chars() {
        if matches!(ch, '*' | '_' | '`') {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out.trim()
        .trim_end_matches([
            '.', '!', '?', '。', '！', '？', ':', '：', '；', ';', '，', ',',
        ])
        .trim()
        .to_string()
}

fn build_section_fingerprint_with_min(
    lines: &[&str],
    start_line: usize,
    end_line: usize,
    min_compact_chars: usize,
) -> Option<SectionFingerprint> {
    let mut compact_chars: Vec<char> = Vec::new();
    let mut numeric_tokens: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut in_fence = false;

    for raw_line in &lines[start_line..end_line] {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if is_multiline_fence_delimiter(trimmed) {
                in_fence = !in_fence;
            }
            continue;
        }
        if in_fence || trimmed.is_empty() || trimmed.starts_with('|') || is_divider_line(trimmed) {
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
        for ch in norm.chars() {
            if !ch.is_whitespace() {
                compact_chars.push(ch);
            }
        }
    }

    if compact_chars.len() < min_compact_chars {
        return None;
    }

    let mut shingles = std::collections::HashSet::with_capacity(compact_chars.len());
    for w in compact_chars.windows(2) {
        shingles.insert([w[0], w[1]]);
    }

    Some(SectionFingerprint {
        start_line,
        compact_text: compact_chars.into_iter().collect(),
        shingles,
        numeric_tokens,
    })
}

fn build_section_fingerprint(
    lines: &[&str],
    start_line: usize,
    end_line: usize,
) -> Option<SectionFingerprint> {
    build_section_fingerprint_with_min(lines, start_line, end_line, 24)
}

fn sections_are_near_duplicates(a: &SectionFingerprint, b: &SectionFingerprint) -> bool {
    let min_sh = a.shingles.len().min(b.shingles.len());
    let max_sh = a.shingles.len().max(b.shingles.len());
    if min_sh < 15 || (min_sh as f64 / max_sh as f64) < 0.25 {
        return false;
    }
    let overlap_sh = a.shingles.intersection(&b.shingles).count();
    if (overlap_sh as f64 / min_sh as f64) < 0.62 {
        return false;
    }
    if a.numeric_tokens.len() >= 2 && b.numeric_tokens.len() >= 2 {
        let overlap_num = a.numeric_tokens.intersection(&b.numeric_tokens).count();
        let max_num = a.numeric_tokens.len().max(b.numeric_tokens.len());
        if (overlap_num as f64 / max_num as f64) < 0.60 {
            return false;
        }
    }
    true
}

fn short_divider_sections_similar(a: &SectionFingerprint, b: &SectionFingerprint) -> bool {
    if a.numeric_tokens.len() >= 2 && b.numeric_tokens.len() >= 2 {
        let overlap_num = a.numeric_tokens.intersection(&b.numeric_tokens).count();
        let max_num = a.numeric_tokens.len().max(b.numeric_tokens.len());
        if (overlap_num as f64 / max_num as f64) < 0.60 {
            return false;
        }
    }
    if a.compact_text == b.compact_text {
        return true;
    }
    let min_sh = a.shingles.len().min(b.shingles.len());
    if min_sh < 3 {
        return false;
    }
    let overlap_sh = a.shingles.intersection(&b.shingles).count();
    (overlap_sh as f64 / min_sh as f64) >= 0.35
}

const MAX_SECTION_TAIL: usize = 64;
const MAX_PARAPHRASE_TAIL_PARAS: usize = 24;

fn find_short_divider_closing_loop_cut_line(
    lines: &[&str],
    divider_ranges: &[(usize, usize)],
) -> Option<usize> {
    if divider_ranges.len() < 5 {
        return None;
    }
    let tail_ranges = &divider_ranges[1..];
    let tail_ranges = &tail_ranges[tail_ranges.len().saturating_sub(MAX_SECTION_TAIL)..];
    let short_secs: Vec<SectionFingerprint> = tail_ranges
        .iter()
        .filter_map(|&(s, e)| {
            // Skip obviously oversized sections before allocating normalized text and shingles.
            let raw_alnum: usize = lines[s..e]
                .iter()
                .flat_map(|l| l.chars())
                .filter(|c| c.is_alphanumeric())
                .count();
            if raw_alnum > 140 {
                return None;
            }
            let fp = build_section_fingerprint_with_min(lines, s, e, 2)?;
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

fn first_loop_cut_in_sections(sections: &[SectionFingerprint]) -> Option<usize> {
    let sections = &sections[sections.len().saturating_sub(MAX_SECTION_TAIL)..];
    if sections.len() < 3 {
        return None;
    }
    for i in 0..sections.len() {
        let mut first_match: Option<usize> = None;
        for j in (i + 1)..sections.len() {
            if sections_are_near_duplicates(&sections[i], &sections[j]) {
                if let Some(first_line) = first_match {
                    let _ = first_line;
                    return Some(first_line);
                }
                first_match = Some(sections[j].start_line);
            }
        }
    }
    None
}

fn find_repetitive_section_loop_cut_line(text: &str) -> Option<usize> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 6 {
        return None;
    }

    // Primary segmentation: horizontal dividers (`---`, `***`, `___`, `===`) outside code fences.
    let mut divider_ranges: Vec<(usize, usize)> = Vec::new();
    let mut sec_start = 0usize;
    let mut in_fence = false;
    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if is_multiline_fence_delimiter(trimmed) {
                in_fence = !in_fence;
            }
            continue;
        }
        if !in_fence && is_divider_line(trimmed) {
            if idx > sec_start {
                divider_ranges.push((sec_start, idx));
            }
            sec_start = idx + 1;
        }
    }
    if sec_start < lines.len() {
        divider_ranges.push((sec_start, lines.len()));
    }
    let divider_sections: Vec<SectionFingerprint> = divider_ranges
        .iter()
        .filter_map(|&(s, e)| build_section_fingerprint(&lines, s, e))
        .collect();
    if let Some(cut) = first_loop_cut_in_sections(&divider_sections) {
        return Some(cut);
    }
    if let Some(cut) = find_short_divider_closing_loop_cut_line(&lines, &divider_ranges) {
        return Some(cut);
    }

    // Fallback segmentation: repeated headings occurring >= 3 times outside code fences.
    let mut heading_positions: Vec<(usize, String)> = Vec::new();
    let mut heading_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    in_fence = false;
    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if is_multiline_fence_delimiter(trimmed) {
                in_fence = !in_fence;
            }
            continue;
        }
        if !in_fence && let Some(norm_heading) = normalize_heading_candidate(trimmed) {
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
        let mut heading_sections = Vec::with_capacity(split_starts.len());
        for (i, &start) in split_starts.iter().enumerate() {
            let end = split_starts.get(i + 1).copied().unwrap_or(lines.len());
            if let Some(fp) = build_section_fingerprint(&lines, start, end) {
                heading_sections.push(fp);
            }
        }
        if let Some(cut) = first_loop_cut_in_sections(&heading_sections) {
            return Some(cut);
        }
    }

    None
}

/// Count contiguous ASCII digit runs in a line (used to guard numbered lists
/// and multi-device telemetry lines from repetition false positives).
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
/// returning `None` if it is outside `1..=48` chars or has `> 1` numeric token.
fn compact_short_line_key(trimmed_line: &str) -> Option<String> {
    if count_ascii_numeric_runs(trimmed_line) > 1 {
        return None;
    }
    let key: String = trimmed_line
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let len = key.chars().count();
    (1..=48).contains(&len).then_some(key)
}

/// Detect contiguous trailing short-line/short-paragraph repetition loops outside
/// code fences, tables, and headings — even without `---` dividers (e.g.,
/// `现在执行。` / `执行。` / `好。` or `Let me execute.` repeated at the tail).
///
/// Scanning only contiguous trailing candidates (requiring `>= 75%` of tail
/// lines to belong to repeating keys in that suffix) prevents false positives on
/// interleaved multi-device key-value or bullet reports.
fn find_short_line_repetition_loop_cut_line(text: &str) -> Option<usize> {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 5 {
        return None;
    }
    let mut in_fence = false;
    let mut tail_entries: Vec<(usize, String)> = Vec::new();

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let single_line_fence =
                trimmed.starts_with("```") && !is_multiline_fence_delimiter(trimmed);
            if !single_line_fence {
                in_fence = !in_fence;
            }
            tail_entries.clear();
            continue;
        }
        if in_fence {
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
        // Any non-candidate line acts as a hard barrier for every suffix starting at or before it.
        let Some(key) = compact_short_line_key(trimmed) else {
            tail_entries.clear();
            continue;
        };
        tail_entries.push((idx, key));
    }

    if tail_entries.len() < 5 {
        return None;
    }

    // Single O(L) right-to-left suffix scan; overwriting `earliest_cut` on match
    // yields the exact smallest matching `start` without quadratic re-counting.
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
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
        // Require a contiguous repeating tail (>= 80% repeating lines, zero
        // multi-numeric/oversize separator lines inside the slice) AND ensure
        // the slice starts on a repeating line.
        if total >= 5
            && repeated_lines * 5 >= total * 4
            && new_c >= 2
            && (single_5plus || multi_3plus)
        {
            let cut_line = tail_entries[start].0;
            // If the entire text from the very first non-empty line was a loop,
            // leave the 1st line intact so trimming never yields an empty string.
            earliest_cut = Some(if cut_line == 0 {
                tail_entries[start + 1].0
            } else {
                cut_line
            });
        }
    }
    earliest_cut
}

fn build_2char_shingles(s: &str) -> Vec<u64> {
    let chars: Vec<char> = s
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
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

/// Detect contiguous trailing paraphrased closing-paragraph loops outside code
/// fences, markdown tables, and headings — even without `---` dividers.
/// Returns `slice[1].start_line` so the first closing paragraph stays intact
/// while subsequent paraphrased handoff/disclaimer repeats are stripped.
fn find_paraphrased_closing_paragraph_loop_cut_line(text: &str) -> Option<usize> {
    struct ParaInfo {
        start_line: usize,
        is_paren_meta: bool,
        shingles: Vec<u64>,
    }

    let lines: Vec<&str> = text.lines().collect();
    if lines.len() < 5 {
        return None;
    }

    let mut in_fence = false;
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
                // Non-candidate paragraphs act as hard barriers for every suffix
                // starting at or before them; clear early before building shingles.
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
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let single_line_fence =
                trimmed.starts_with("```") && !is_multiline_fence_delimiter(trimmed);
            if !single_line_fence {
                in_fence = !in_fence;
            }
            flush_para(&mut cur_start, &mut cur_buf, &mut tail_paras);
            tail_paras.clear();
            continue;
        }
        let is_bold_heading = trimmed.starts_with("**")
            && trimmed.ends_with("**")
            && trimmed.len() > 4
            && !trimmed[2..trimmed.len() - 2].contains("**");
        if in_fence || trimmed.starts_with('|') || trimmed.starts_with('#') || is_bold_heading {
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

    // Search only the bounded trailing window to avoid O(P^3 * K log K) blowups
    // on long non-repetitive outputs, then walk backwards in O(P) if a loop is found.
    let window_start = tail_paras.len().saturating_sub(MAX_PARAPHRASE_TAIL_PARAS);
    let tail = &tail_paras[window_start..];
    let max_start = tail.len().saturating_sub(5);
    for start in 0..=max_start {
        let slice = &tail[start..];
        let total = slice.len();

        let others0: Vec<&[u64]> = slice[1..].iter().map(|p| p.shingles.as_slice()).collect();
        let stats0 = sorted_shingle_union_overlap(&slice[0].shingles, &others0);
        if !is_paraphrased(stats0) {
            continue;
        }

        let mut paraphrased_count = 1usize;
        let mut max_pair_ov = vec![0.0f64; total];
        max_pair_ov[0] = others0
            .iter()
            .map(|o| sorted_shingle_union_overlap(&slice[0].shingles, &[*o]).1)
            .fold(0.0f64, f64::max);
        for i in 1..total {
            let others: Vec<&[u64]> = slice
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != i)
                .map(|(_, p)| p.shingles.as_slice())
                .collect();
            let stat = sorted_shingle_union_overlap(&slice[i].shingles, &others);
            if is_paraphrased(stat) {
                paraphrased_count += 1;
            }
            max_pair_ov[i] = others
                .iter()
                .map(|o| sorted_shingle_union_overlap(&slice[i].shingles, &[*o]).1)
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

/// Detect degenerate prose outputs stuck repeating the same sentence/clause many
/// times (observed on small edge models spilling repetitive monologues after
/// thinking budget exhaustion or in-context imitation of prior loops).
pub fn is_repetitive_output_loop(text: &str) -> bool {
    let clauses = extract_normalized_prose_clauses(text);
    let mut max_consec_any = 0usize;
    let mut cur_consec_any = 0usize;
    let mut prev_any: Option<&str> = None;
    for (_, norm) in &clauses {
        if prev_any == Some(norm.as_str()) {
            cur_consec_any += 1;
        } else {
            cur_consec_any = 1;
            prev_any = Some(norm.as_str());
        }
        if cur_consec_any > max_consec_any {
            max_consec_any = cur_consec_any;
        }
    }
    if max_consec_any >= 4 {
        return true;
    }
    let all_unique_count = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .collect::<std::collections::HashSet<_>>()
        .len();
    let all_unique_ratio = if clauses.is_empty() {
        1.0
    } else {
        all_unique_count as f64 / clauses.len() as f64
    };
    // Pass 1: standard long clauses (norm_non_ws >= 12)
    let long_clauses: Vec<&str> = clauses
        .iter()
        .map(|(_, norm)| norm.as_str())
        .filter(|norm| norm.chars().filter(|c| !c.is_whitespace()).count() >= 12)
        .collect();
    if long_clauses.len() >= 6 {
        let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        let mut max_count = 0usize;
        let mut max_consec = 0usize;
        let mut cur_consec = 0usize;
        let mut prev: Option<&str> = None;
        for norm in &long_clauses {
            let c = counts.entry(*norm).or_insert(0);
            *c += 1;
            if *c > max_count {
                max_count = *c;
            }
            if prev == Some(*norm) {
                cur_consec += 1;
            } else {
                cur_consec = 1;
                prev = Some(*norm);
            }
            if cur_consec > max_consec {
                max_consec = cur_consec;
            }
        }
        let long_unique_ratio = counts.len() as f64 / long_clauses.len() as f64;
        if max_consec >= 3
            || (max_count >= 4 && all_unique_ratio <= 0.55)
            || (max_count >= 3 && all_unique_ratio <= 0.50)
            || (long_unique_ratio <= 0.45 && all_unique_ratio <= 0.50)
        {
            return true;
        }
    }
    // Pass 2: all clauses including short CJK phrases, checked on full stream and trailing windows
    if clauses.len() >= 8 {
        if window_has_short_loop(&clauses) {
            return true;
        }
        let tail24 = &clauses[clauses.len().saturating_sub(24)..];
        if window_has_short_loop(tail24) {
            return true;
        }
        let tail16 = &clauses[clauses.len().saturating_sub(16)..];
        if window_has_short_loop(tail16) {
            return true;
        }
    }
    find_repetitive_section_loop_cut_line(text).is_some()
        || find_short_line_repetition_loop_cut_line(text).is_some()
        || find_paraphrased_closing_paragraph_loop_cut_line(text).is_some()
}

/// Truncate detected repetition loops before feeding them back into retry
/// contexts or persisting them into session history so small models cannot
/// imitate their own prior loop on subsequent turns.
pub fn sanitize_repetitive_loop_for_history(text: &str) -> String {
    if !is_repetitive_output_loop(text) {
        return text.to_string();
    }
    let mut kept = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut chars_used = 0usize;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('|') || line.starts_with("```") {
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

fn line_normalized_prose_clauses(trimmed_line: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in split_prose_sentences(trimmed_line) {
        let orig = seg.trim();
        if orig.is_empty() {
            continue;
        }
        let norm = normalize_clause_for_loop_check(orig);
        let is_divider =
            !norm.is_empty() && norm.chars().all(|c| matches!(c, '-' | '*' | '_' | '='));
        if !is_divider && !norm.is_empty() {
            out.push(norm);
        }
    }
    out
}

fn is_divider_line(trimmed: &str) -> bool {
    !trimmed.is_empty() && trimmed.chars().all(|c| matches!(c, '-' | '*' | '_' | '='))
}

/// Remove only the trailing repetitive loop from a user-facing reply while
/// keeping any substantive Markdown report, tables, and code fences intact.
/// Falls back to [`sanitize_repetitive_loop_for_history`] if the whole output
/// was repetitive from the start or the trimmed prefix still trips the detector.
pub fn trim_repetitive_loop_tail(text: &str) -> String {
    if !is_repetitive_output_loop(text) {
        return text.to_string();
    }
    trim_repetitive_loop_tail_impl(text)
}

/// Force-trim a trailing repetition loop after a mid-stream abort, even if the
/// aborted buffer landed near a clause-ratio threshold boundary.
pub fn trim_repetitive_loop_tail_aborted(text: &str) -> String {
    let trimmed = trim_repetitive_loop_tail_impl(text);
    if trimmed == text {
        // Fallback for aborted single-line / near-threshold loops where whole-line
        // sanitize_repetitive_loop_for_history skipped below `is_repetitive_output_loop`.
        let mut kept_clauses = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut dropped = false;
        for seg in split_prose_sentences(text) {
            let orig = seg.trim();
            if orig.is_empty() {
                continue;
            }
            let norm = normalize_clause_for_loop_check(orig);
            if norm.is_empty() || seen.insert(norm) {
                kept_clauses.push(orig);
            } else {
                dropped = true;
            }
        }
        if dropped && !kept_clauses.is_empty() {
            return kept_clauses.join("\n");
        }
    }
    trimmed
}

fn trim_repetitive_loop_tail_impl(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();

    for mut cut in [
        find_repetitive_section_loop_cut_line(text),
        find_short_line_repetition_loop_cut_line(text),
        find_paraphrased_closing_paragraph_loop_cut_line(text),
    ]
    .into_iter()
    .flatten()
    {
        cut = cut.min(lines.len());
        while cut > 0
            && (lines[cut - 1].trim().is_empty() || is_divider_line(lines[cut - 1].trim()))
        {
            cut -= 1;
        }
        if cut < lines.len() {
            let candidate = lines[..cut].join("\n");
            if !candidate.trim().is_empty() && !is_repetitive_output_loop(&candidate) {
                return candidate;
            }
        }
    }

    let clauses = extract_normalized_prose_clauses(text);

    // Pass A: Identify loop clauses directly at the very tail (last <=10 clauses)
    // and walk backward from the bottom of `lines`, stripping lines whose clauses
    // all belong to the trailing loop (leaving earlier valid multi-device items intact).
    for tail_win in [10usize, 16usize] {
        let tail = &clauses[clauses.len().saturating_sub(tail_win)..];
        let mut tail_counts: std::collections::HashMap<&str, usize> =
            std::collections::HashMap::new();
        for (_, norm) in tail {
            *tail_counts.entry(norm.as_str()).or_insert(0) += 1;
        }
        let tail_keys: std::collections::HashSet<&str> = {
            let mut keys: std::collections::HashSet<&str> = tail_counts
                .into_iter()
                .filter_map(|(k, c)| (c >= 3).then_some(k))
                .collect();
            if let Some((_, last_norm)) = clauses.last()
                && clauses.len() >= 2
                && clauses[clauses.len() - 2].1 == *last_norm
            {
                keys.insert(last_norm.as_str());
            }
            keys
        };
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
            if trimmed.starts_with("```") || trimmed.starts_with('|') {
                break;
            }
            let line_clauses = line_normalized_prose_clauses(trimmed);
            if !line_clauses.is_empty()
                && line_clauses.iter().all(|c| tail_keys.contains(c.as_str()))
            {
                cut -= 1;
                continue;
            }
            // Allow stripping one truncated non-loop line at the very bottom if
            // the line immediately above it belongs to the trailing loop.
            if !skipped_trailing_orphan && cut == lines.len() && cut >= 2 {
                let mut probe = cut - 1;
                while probe > 0
                    && (lines[probe - 1].trim().is_empty()
                        || is_divider_line(lines[probe - 1].trim()))
                {
                    probe -= 1;
                }
                if probe > 0 {
                    let prev_trimmed = lines[probe - 1].trim();
                    let prev_clauses = line_normalized_prose_clauses(prev_trimmed);
                    if !prev_trimmed.starts_with("```")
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
        while cut > 0
            && (lines[cut - 1].trim().is_empty() || is_divider_line(lines[cut - 1].trim()))
        {
            cut -= 1;
        }
        if cut < lines.len() {
            let candidate = lines[..cut].join("\n");
            if !candidate.trim().is_empty() && !is_repetitive_output_loop(&candidate) {
                return candidate;
            }
        }
    }

    // Pass B: Forward cut restricted strictly to clauses that actually loop in
    // the trailing 24 clauses (covering CJK 2-3 char phrases too without chopping
    // earlier multi-device report bullets).
    let tail24 = &clauses[clauses.len().saturating_sub(24)..];
    let mut tail24_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    for (_, norm) in tail24 {
        *tail24_counts.entry(norm.as_str()).or_insert(0) += 1;
    }
    let loop_keys: std::collections::HashSet<&str> = tail24_counts
        .into_iter()
        .filter_map(|(k, c)| {
            let non_ws = k.chars().filter(|ch| !ch.is_whitespace()).count();
            ((c >= 3 && (non_ws >= 4 || contains_cjk(k))) || c >= 4).then_some(k)
        })
        .collect();

    let mut kept_lines: Vec<&str> = Vec::new();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut in_fence = false;

    'outer: for raw_line in &lines {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            if is_multiline_fence_delimiter(trimmed) {
                in_fence = !in_fence;
            }
            kept_lines.push(raw_line);
            continue;
        }
        if in_fence || trimmed.is_empty() || trimmed.starts_with('|') {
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

    while let Some(last) = kept_lines.last() {
        let t = last.trim();
        if t.is_empty() || is_divider_line(t) {
            kept_lines.pop();
        } else {
            break;
        }
    }

    let trimmed = kept_lines.join("\n");
    if trimmed.trim().is_empty() || is_repetitive_output_loop(&trimmed) {
        sanitize_repetitive_loop_for_history(text)
    } else {
        trimmed
    }
}

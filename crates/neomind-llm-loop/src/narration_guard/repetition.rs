use super::promise::{
    chinese_promise_pattern_hits, contains_cjk, english_promise_pattern_hits,
    has_structural_chinese_action_promise, has_structural_english_action_promise,
    ACTION_PROMISE_PATTERNS, PROMISE_HEAD_CHARS,
};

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

fn is_hesitation_filler_clause(norm: &str) -> bool {
    if is_standalone_chinese_hesitation_loop_key(norm)
        || matches!(
            norm,
            "好" | "好的"
                | "调用 shell"
                | "调用shell"
                | "调用工具"
                | "我现在调用"
                | "我现在调用工具"
                | "我现在调用 shell"
                | "我现在调用shell"
                | "我调用 shell"
                | "我调用shell"
                | "我会调用 shell"
                | "我会调用shell"
                | "我将调用 shell"
                | "我将调用shell"
                | "我现在真正调用"
                | "我现在真正调用工具"
                | "现在真正调用"
                | "现在真正调用工具"
                | "现在开始调用"
                | "我执行"
                | "我来执行"
                | "我将执行"
                | "我会执行"
                | "执行调用"
                | "完成调用准备"
                | "结束思考，执行调用"
                | "开始调用"
                | "execute"
                | "executing"
                | "calling shell"
                | "calling tool"
                | "run now"
                | "running now"
        )
    {
        return true;
    }
    let char_count = norm.chars().count();
    char_count <= 18
        && (norm.starts_with('我')
            || norm.starts_with("现在")
            || norm.starts_with("好，我")
            || norm.starts_with("好的，我")
            || norm.starts_with("调用")
            || norm.starts_with("执行"))
        && (norm.contains("调用 shell")
            || norm.contains("调用shell")
            || norm.contains("调用工具")
            || norm.contains("执行脚本")
            || norm.contains("运行脚本")
            || norm.contains("运行 python")
            || norm.contains("运行python")
            || norm.contains("执行 python")
            || norm.contains("执行python"))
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
    let mut window_hesitation = 0usize;
    let mut window_hesitation_max = 0usize;
    for (orig, norm) in window {
        let c = counts.entry(norm.as_str()).or_insert(0);
        *c += 1;
        if is_hesitation_filler_clause(norm.as_str()) {
            window_hesitation += 1;
            if *c > window_hesitation_max {
                window_hesitation_max = *c;
            }
        }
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
    let mut tail12_hesitation = 0usize;
    let mut hesitation_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    let mut hesitation_max = 0usize;
    for (_, norm) in tail12 {
        if is_hesitation_filler_clause(norm.as_str()) {
            tail12_hesitation += 1;
            let hc = hesitation_counts.entry(norm.as_str()).or_insert(0);
            *hc += 1;
            if *hc > hesitation_max {
                hesitation_max = *hc;
            }
        }
    }

    max_consec >= 4
        || (tail.len() >= 8 && tail_max >= 4 && tail_unique_ratio <= 0.50)
        || (non_bullet_max_count >= 5 && unique_ratio <= 0.50)
        || (non_bullet_max_count >= 5 && unique_ratio <= 0.40)
        || (window.len() >= 12 && non_bullet_max_count >= 3 && unique_ratio <= 0.40)
        || (window.len() >= 8 && non_bullet_non_trivial_max_count >= 4 && unique_ratio <= 0.50)
        || (tail12.len() >= 10 && tail12_hesitation >= 6 && hesitation_max >= 2)
        || (window.len() >= 8
            && window_hesitation * 2 >= window.len()
            && window_hesitation >= 5
            && window_hesitation_max >= 2)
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
    if clauses.len() < 8 {
        return false;
    }
    if window_has_short_loop(&clauses) {
        return true;
    }
    let tail24 = &clauses[clauses.len().saturating_sub(24)..];
    if window_has_short_loop(tail24) {
        return true;
    }
    let tail16 = &clauses[clauses.len().saturating_sub(16)..];
    window_has_short_loop(tail16)
}

fn is_standalone_chinese_hesitation_loop_key(norm: &str) -> bool {
    matches!(
        norm,
        "执行"
            | "执行中"
            | "开始执行"
            | "现在执行"
            | "好，执行"
            | "好的，执行"
            | "我直接执行"
            | "调用"
            | "开始调用"
            | "现在调用"
            | "我直接调用"
            | "我将直接调用"
            | "我现在直接调用"
            | "尝试执行"
            | "执行尝试"
            | "开始"
    )
}

/// True when a degenerate repetition loop is repeating unexecuted action /
/// tool-call promises (so `TurnPolicy` can recover via a forced tool round even
/// though total response length exceeded `NARRATION_MAX_CHARS`).
pub fn is_repetitive_narration_loop(text: &str) -> bool {
    if !is_repetitive_output_loop(text) {
        return false;
    }
    let trimmed = text.trim();
    let head: String = trimmed.chars().take(PROMISE_HEAD_CHARS).collect();
    let head_lower = head.to_lowercase();
    if ACTION_PROMISE_PATTERNS.iter().any(|p| {
        if p.is_ascii() {
            english_promise_pattern_hits(&head_lower, p)
        } else {
            chinese_promise_pattern_hits(&head, p)
        }
    }) || has_structural_english_action_promise(&head_lower)
        || has_structural_chinese_action_promise(&head)
    {
        return true;
    }
    let clauses = extract_normalized_prose_clauses(text);
    let mut counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for (_, norm) in &clauses {
        *counts.entry(norm.as_str()).or_insert(0) += 1;
    }
    for (orig, norm) in &clauses {
        if counts.get(norm.as_str()).copied().unwrap_or(0) < 2 {
            continue;
        }
        let orig_lower = orig.to_lowercase();
        if has_structural_english_action_promise(norm)
            || has_structural_chinese_action_promise(orig)
            || ACTION_PROMISE_PATTERNS.iter().any(|p| {
                if p.is_ascii() {
                    english_promise_pattern_hits(&orig_lower, p)
                } else {
                    chinese_promise_pattern_hits(orig, p)
                }
            })
            || norm.contains("call the shell tool")
            || norm.contains("call the tool")
            || norm.contains("invoke the tool")
            || orig.contains("调用工具")
            || orig.contains("调用 shell")
            || orig.contains("调用shell")
            || is_hesitation_filler_clause(norm)
        {
            return true;
        }
    }
    false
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
    let clauses = extract_normalized_prose_clauses(text);
    let lines: Vec<&str> = text.lines().collect();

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
        let mut tail_keys: std::collections::HashSet<&str> = tail_counts
            .into_iter()
            .filter_map(|(k, c)| {
                (c >= 3 || (c >= 2 && is_hesitation_filler_clause(k))).then_some(k)
            })
            .collect();
        // Also capture consecutive trailing pairs (e.g. `A\nA`)
        if let Some((_, last_norm)) = clauses.last() {
            if clauses.len() >= 2 && clauses[clauses.len() - 2].1 == *last_norm {
                tail_keys.insert(last_norm.as_str());
            }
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
            if trimmed.starts_with("```") || trimmed.starts_with('|') {
                break;
            }
            let line_clauses = line_normalized_prose_clauses(trimmed);
            if !line_clauses.is_empty()
                && line_clauses.iter().all(|c| {
                    tail_keys.contains(c.as_str()) || is_hesitation_filler_clause(c.as_str())
                })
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
                        && prev_clauses.iter().all(|c| {
                            tail_keys.contains(c.as_str())
                                || is_hesitation_filler_clause(c.as_str())
                        })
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
            let cand_clauses = extract_normalized_prose_clauses(&candidate);
            let tail8_hesitation = cand_clauses[cand_clauses.len().saturating_sub(8)..]
                .iter()
                .filter(|(_, norm)| is_hesitation_filler_clause(norm.as_str()))
                .count();
            if !candidate.trim().is_empty()
                && !is_repetitive_output_loop(&candidate)
                && tail8_hesitation < 4
            {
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
            ((c >= 3 && (non_ws >= 4 || contains_cjk(k)))
                || c >= 4
                || (c >= 2 && is_hesitation_filler_clause(k)))
            .then_some(k)
        })
        .collect();

    let mut kept_lines: Vec<&str> = Vec::new();
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut total_hesitation_seen = 0usize;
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
            if is_hesitation_filler_clause(norm.as_str()) {
                total_hesitation_seen += 1;
                if total_hesitation_seen >= 4 {
                    break 'outer;
                }
            }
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

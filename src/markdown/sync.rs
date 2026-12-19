//! Cross-pane selection range mapping between raw Markdown and rendered output.

use std::ops::Range;

/// Convert a character index range (such as `egui::TextEdit`'s `CCursor` indices)
/// into a valid non-empty UTF-8 byte range inside `text`.
pub fn char_range_to_byte_range(
    text: &str,
    start_char: usize,
    end_char: usize,
) -> Option<Range<usize>> {
    if start_char >= end_char {
        return None;
    }
    let mut start_byte = None;
    let mut end_byte = None;
    for (ci, (bi, ch)) in text.char_indices().enumerate() {
        if ci == start_char {
            start_byte = Some(bi);
        }
        if ci + 1 == end_char {
            end_byte = Some(bi + ch.len_utf8());
            break;
        }
    }
    let s = start_byte?;
    let e = end_byte.unwrap_or(text.len());
    (s < e).then_some(s..e)
}

/// Map a selected UTF-8 byte range in raw editor Markdown (`raw`) to the best
/// corresponding byte range in `rendered` (`preprocess_markdown` output).
pub fn map_editor_selection_to_rendered(
    raw: &str,
    raw_range: Range<usize>,
    rendered: &str,
) -> Option<Range<usize>> {
    if raw_range.start >= raw_range.end
        || raw_range.end > raw.len()
        || !raw.is_char_boundary(raw_range.start)
        || !raw.is_char_boundary(raw_range.end)
    {
        return None;
    }

    let selected = &raw[raw_range.clone()];
    if selected.trim().is_empty() {
        return None;
    }

    let approx_ratio = raw_range.start as f64 / raw.len().max(1) as f64;
    let left_ctx = tail_chars_normalized(&raw[..raw_range.start], 36);
    let right_ctx = head_chars_normalized(&raw[raw_range.end..], 36);

    let normalized = selected.replace("\r\n", "\n");
    let trimmed_nl = normalized.trim_end_matches('\n');
    let trimmed = trimmed_nl.trim();

    if let Some(found) = find_best_match(rendered, &normalized, &left_ctx, &right_ctx, approx_ratio)
    {
        return Some(found);
    }
    if trimmed_nl != normalized
        && !trimmed_nl.is_empty()
        && let Some(found) =
            find_best_match(rendered, trimmed_nl, &left_ctx, &right_ctx, approx_ratio)
    {
        return Some(found);
    }
    if trimmed != trimmed_nl
        && !trimmed.is_empty()
        && let Some(found) = find_best_match(rendered, trimmed, &left_ctx, &right_ctx, approx_ratio)
    {
        return Some(found);
    }

    // Handle multi-line selections spanning preprocessed boundaries (such as `{#slug}` anchors
    // appended to headings) by anchoring the first and last non-empty lines.
    if normalized.contains('\n') {
        let mut non_empty = normalized
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        if let Some(first) = non_empty.next() {
            let last = non_empty.next_back().unwrap_or(first);
            if let Some(first_range) = find_best_match(rendered, first, &left_ctx, "", approx_ratio)
            {
                if first == last {
                    return Some(first_range);
                }
                let window_end = (first_range.end + normalized.len() + 512).min(rendered.len());
                let window_end = ceil_char_boundary(rendered, window_end);
                if let Some(rel_last) = rendered[first_range.end..window_end].find(last) {
                    return Some(first_range.start..(first_range.end + rel_last + last.len()));
                }
            }
        }
    }

    // Handle selections of pure inline syntax or leading heading hashes by trimming common
    // leading syntax tokens (`#`, `>`, list bullets).
    let stripped = strip_leading_block_marker(trimmed);
    if stripped != trimmed && !stripped.is_empty() {
        return find_best_match(rendered, stripped, &left_ctx, &right_ctx, approx_ratio);
    }

    None
}

/// Map plain text copied or selected in the rendered reader pane (`selected_plain`)
/// back to its byte range in raw editor Markdown (`raw`).
pub fn map_reader_selection_to_editor(
    raw: &str,
    selected_plain: &str,
    approx_ratio_hint: Option<f32>,
) -> Option<Range<usize>> {
    let trimmed = selected_plain.trim();
    if trimmed.is_empty() || raw.is_empty() {
        return None;
    }

    let approx_ratio = approx_ratio_hint.unwrap_or(0.0).clamp(0.0, 1.0) as f64;
    let normalized = trimmed.replace("\r\n", "\n");

    // 1. Direct match when selection is unmodified raw text.
    if let Some(found) = find_closest_to_ratio(raw, &normalized, approx_ratio) {
        return Some(found);
    }

    // 2. Projection matching across Markdown delimiters (`**`, `*`, `` ` ``, `[label](url)`,
    // headings, blockquotes, and soft-break whitespace), plus rendered bullet/number stripping.
    let projection = build_plain_projection(raw);
    let cleaned_query = strip_rendered_list_markers(&normalized);
    let collapsed_query = collapse_whitespace(&cleaned_query);
    if collapsed_query.is_empty() {
        return None;
    }

    if let Some(found) = match_projection(&projection, &collapsed_query, raw.len(), approx_ratio) {
        return Some(found);
    }

    // 3. Punctuation-space normalized fallback: `egui`'s LabelSelectionState inserts spaces
    // between adjacent Labels when punctuation like `(`, `/`, `+`, or `-` precedes non-punctuation
    // (e.g. `toolchain (cargo)` copied as `toolchain ( cargo`).
    let compact_proj = strip_punct_adjacent_spaces(&projection);
    let compact_query = collapse_punct_adjacent_spaces(&collapsed_query);
    match_projection(&compact_proj, &compact_query, raw.len(), approx_ratio)
}

fn match_projection(
    projection: &PlainProjection,
    query: &str,
    raw_len: usize,
    approx_ratio: f64,
) -> Option<Range<usize>> {
    if query.is_empty() {
        return None;
    }
    let mut best: Option<(f64, Range<usize>)> = None;
    for (p_start, _) in projection.text.match_indices(query) {
        let p_end = p_start + query.len();
        let Some(mapped) = projection.raw_span_for(p_start..p_end) else {
            continue;
        };
        let ratio = mapped.start as f64 / raw_len.max(1) as f64;
        let dist = (ratio - approx_ratio).abs();
        if best.as_ref().is_none_or(|(b_dist, _)| dist < *b_dist) {
            best = Some((dist, mapped));
        }
    }
    best.map(|(_, range)| range)
}

fn find_best_match(
    haystack: &str,
    needle: &str,
    left_ctx: &str,
    right_ctx: &str,
    approx_ratio: f64,
) -> Option<Range<usize>> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }

    let hay_len = haystack.len().max(1) as f64;
    let mut best: Option<(usize, f64, Range<usize>)> = None;

    for (idx, _) in haystack.match_indices(needle) {
        let end = idx + needle.len();
        let left_score = common_suffix_chars(&haystack[..idx], left_ctx);
        let right_score = common_prefix_chars(&haystack[end..], right_ctx);
        let score = left_score + right_score;
        let dist = ((idx as f64 / hay_len) - approx_ratio).abs();

        let better = match &best {
            None => true,
            Some((b_score, b_dist, _)) => score > *b_score || (score == *b_score && dist < *b_dist),
        };
        if better {
            best = Some((score, dist, idx..end));
        }
    }

    best.map(|(_, _, range)| range)
}

fn find_closest_to_ratio(haystack: &str, needle: &str, approx_ratio: f64) -> Option<Range<usize>> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let hay_len = haystack.len().max(1) as f64;
    let mut best: Option<(f64, Range<usize>)> = None;
    for (idx, _) in haystack.match_indices(needle) {
        let dist = ((idx as f64 / hay_len) - approx_ratio).abs();
        if best.as_ref().is_none_or(|(b_dist, _)| dist < *b_dist) {
            best = Some((dist, idx..(idx + needle.len())));
        }
    }
    best.map(|(_, range)| range)
}

fn common_suffix_chars(a: &str, b: &str) -> usize {
    a.chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(ca, cb)| ca == cb)
        .count()
}

fn common_prefix_chars(a: &str, b: &str) -> usize {
    a.chars()
        .zip(b.chars())
        .take_while(|(ca, cb)| ca == cb)
        .count()
}

fn tail_chars_normalized(slice: &str, max_chars: usize) -> String {
    let mut buf: Vec<char> = slice.chars().rev().take(max_chars + 8).collect();
    buf.reverse();
    let s: String = buf.into_iter().collect();
    let norm = s.replace("\r\n", "\n");
    norm.chars()
        .rev()
        .take(max_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn head_chars_normalized(slice: &str, max_chars: usize) -> String {
    let s: String = slice.chars().take(max_chars + 8).collect();
    s.replace("\r\n", "\n").chars().take(max_chars).collect()
}

fn strip_leading_block_marker(line: &str) -> &str {
    let s = line.trim_start_matches(['#', '>', ' ', '\t']);
    if let Some(rest) = s
        .strip_prefix("- [x] ")
        .or_else(|| s.strip_prefix("- [X] "))
        .or_else(|| s.strip_prefix("- [ ] "))
        .or_else(|| s.strip_prefix("- "))
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        return rest.trim_start();
    }
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0
        && s.as_bytes()
            .get(digits)
            .is_some_and(|b| *b == b'.' || *b == b')')
        && s.as_bytes().get(digits + 1) == Some(&b' ')
    {
        return s[digits + 2..].trim_start();
    }
    s
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn strip_rendered_list_markers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (idx, line) in input.lines().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let mut s = line.trim_start();
        for prefix in ["• ", "◦ ", "▪ ", "☐ ", "☑ ", "✓ "] {
            if let Some(rest) = s.strip_prefix(prefix) {
                s = rest.trim_start();
            }
        }
        let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits > 0
            && s.as_bytes()
                .get(digits)
                .is_some_and(|b| *b == b'.' || *b == b')')
            && s.as_bytes().get(digits + 1) == Some(&b' ')
        {
            s = &s[digits + 2..];
        }
        out.push_str(s);
    }
    out
}

fn is_space_elidable_punct(ch: char) -> bool {
    matches!(
        ch,
        '(' | ')' | '[' | ']' | '{' | '}' | '"' | '\'' | '/' | '-' | '+' | ':' | ',' | '.'
    )
}

fn collapse_punct_adjacent_spaces(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' ' {
            let prev_punct = i > 0 && is_space_elidable_punct(chars[i - 1]);
            let next_punct = i + 1 < chars.len() && is_space_elidable_punct(chars[i + 1]);
            if prev_punct || next_punct {
                continue;
            }
        }
        out.push(ch);
    }
    out
}

fn strip_punct_adjacent_spaces(proj: &PlainProjection) -> PlainProjection {
    let mut out = PlainProjection {
        text: String::with_capacity(proj.text.len()),
        byte_starts: Vec::with_capacity(proj.byte_starts.len()),
        byte_ends: Vec::with_capacity(proj.byte_ends.len()),
    };
    let mut prev_ch: Option<char> = None;
    let mut pending_space: Option<(usize, usize)> = None;

    for (idx, ch) in proj.text.char_indices() {
        let (Some(&rs), Some(&re)) = (proj.byte_starts.get(idx), proj.byte_ends.get(idx)) else {
            continue;
        };
        if let Some((ps, pe)) = pending_space.take() {
            let prev_punct = prev_ch.is_some_and(is_space_elidable_punct);
            let next_punct = is_space_elidable_punct(ch);
            if !prev_punct && !next_punct {
                out.push_char(' ', ps, pe);
                prev_ch = Some(' ');
            }
        }
        if ch == ' ' {
            pending_space = Some((rs, re));
        } else {
            out.push_char(ch, rs, re);
            prev_ch = Some(ch);
        }
    }

    if let Some((ps, pe)) = pending_space
        && !prev_ch.is_some_and(is_space_elidable_punct)
    {
        out.push_char(' ', ps, pe);
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_ws = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Stripped plain-text view of Markdown source where every byte of `text` tracks
/// the starting/ending byte offsets of the source characters it originated from.
struct PlainProjection {
    text: String,
    byte_starts: Vec<usize>,
    byte_ends: Vec<usize>,
}

impl PlainProjection {
    fn push_char(&mut self, ch: char, raw_start: usize, raw_end: usize) {
        let mut buf = [0u8; 4];
        let encoded = ch.encode_utf8(&mut buf);
        for _ in encoded.as_bytes() {
            self.byte_starts.push(raw_start);
            self.byte_ends.push(raw_end);
        }
        self.text.push_str(encoded);
    }

    fn raw_span_for(&self, plain_range: Range<usize>) -> Option<Range<usize>> {
        if plain_range.start >= plain_range.end || plain_range.end > self.text.len() {
            return None;
        }
        let raw_start = *self.byte_starts.get(plain_range.start)?;
        let raw_end = *self.byte_ends.get(plain_range.end - 1)?;
        (raw_start < raw_end).then_some(raw_start..raw_end)
    }
}

fn fence_marker_at_line_start(line: &str) -> Option<(char, usize)> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 || line.starts_with('\t') {
        return None;
    }
    let trimmed = &line[leading_spaces..];
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    (count >= 3).then_some((ch, count))
}

fn find_balanced_close_paren(s: &str) -> Option<usize> {
    let mut depth = 0_usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '\n' => return None,
            '(' => depth += 1,
            ')' => {
                if depth == 0 {
                    return Some(idx);
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn build_plain_projection(raw: &str) -> PlainProjection {
    let mut proj = PlainProjection {
        text: String::with_capacity(raw.len()),
        byte_starts: Vec::with_capacity(raw.len()),
        byte_ends: Vec::with_capacity(raw.len()),
    };
    let bytes = raw.as_bytes();
    let mut i = 0;
    let mut at_line_start = true;
    let mut prev_ws = true;
    let mut fence: Option<(char, usize)> = None;
    let mut in_highlight = false;
    let mut current_line_end = 0;

    while i < bytes.len() {
        if at_line_start {
            in_highlight = false;
            let line_end = raw[i..].find('\n').map_or(raw.len(), |rel| i + rel);
            current_line_end = line_end;
            let line = raw[i..line_end].trim_end_matches('\r');
            if let Some((fch, flen)) = fence {
                if let Some((ch, count)) = fence_marker_at_line_start(line)
                    && ch == fch
                    && count >= flen
                    && line
                        .trim_start_matches(' ')
                        .trim_start_matches(fch)
                        .trim()
                        .is_empty()
                {
                    fence = None;
                    i = (line_end + 1).min(raw.len());
                    continue;
                }
            } else if let Some(opening) = fence_marker_at_line_start(line) {
                let is_valid = if opening.0 == '`' {
                    let trimmed = line.trim_start_matches(' ');
                    !trimmed[opening.1..].contains('`')
                } else {
                    true
                };
                if is_valid {
                    fence = Some(opening);
                    i = (line_end + 1).min(raw.len());
                    continue;
                }
            }

            // Skip indentation and (outside code blocks) block-level Markdown markers (`#`, `>`, `- `, `1. `).
            while i < bytes.len() && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
            if fence.is_none() {
                if i < bytes.len() && bytes[i] == b'#' {
                    while i < bytes.len() && bytes[i] == b'#' {
                        i += 1;
                    }
                    while i < bytes.len() && bytes[i] == b' ' {
                        i += 1;
                    }
                } else if i < bytes.len() && bytes[i] == b'>' {
                    while i < bytes.len() && (bytes[i] == b'>' || bytes[i] == b' ') {
                        i += 1;
                    }
                } else if raw[i..].starts_with("- [x] ")
                    || raw[i..].starts_with("- [X] ")
                    || raw[i..].starts_with("- [ ] ")
                {
                    i += 6;
                } else if raw[i..].starts_with("- ")
                    || raw[i..].starts_with("* ")
                    || raw[i..].starts_with("+ ")
                {
                    i += 2;
                } else {
                    let mut k = i;
                    while k < bytes.len() && bytes[k].is_ascii_digit() {
                        k += 1;
                    }
                    if k > i
                        && k + 1 < bytes.len()
                        && (bytes[k] == b'.' || bytes[k] == b')')
                        && bytes[k + 1] == b' '
                    {
                        i = k + 2;
                    }
                }
            }
            at_line_start = false;
            continue;
        }

        if fence.is_none() {
            // Unescape `\*`, `\_`, etc. to literal escaped character.
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                let next_str = &raw[i + 1..];
                if let Some(ch) = next_str.chars().next()
                    && !ch.is_whitespace()
                {
                    let end = i + 1 + ch.len_utf8();
                    proj.push_char(ch, i, end);
                    prev_ws = false;
                    i = end;
                    continue;
                }
            }

            // Handle `[label](dest)` and `[label][ref]` links by keeping only `label`.
            if bytes[i] == b']' && i + 1 < bytes.len() {
                if bytes[i + 1] == b'('
                    && let Some(close) = find_balanced_close_paren(&raw[i + 2..])
                {
                    i = i + 2 + close + 1;
                    continue;
                }
                if bytes[i + 1] == b'['
                    && let Some(close) = raw[i + 2..].find(']')
                    && !raw[i + 2..i + 2 + close].contains('\n')
                {
                    i = i + 2 + close + 1;
                    continue;
                }
            }

            // Skip paired `==highlight==` delimiters on the current line.
            if bytes[i..].starts_with(b"==") {
                if in_highlight {
                    in_highlight = false;
                    i += 2;
                    continue;
                }
                if i + 2 < current_line_end
                    && raw[i + 2..current_line_end]
                        .find("==")
                        .is_some_and(|pos| pos > 0)
                {
                    in_highlight = true;
                    i += 2;
                    continue;
                }
            }

            // Skip image `!` immediately before `[`.
            if bytes[i] == b'!' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
                i += 2;
                continue;
            }

            if matches!(bytes[i], b'*' | b'_' | b'`' | b'~' | b'[' | b']' | b'|') {
                // Preserve intra-word underscores like `foo_bar`.
                if bytes[i] == b'_'
                    && i > 0
                    && i + 1 < bytes.len()
                    && bytes[i - 1].is_ascii_alphanumeric()
                    && bytes[i + 1].is_ascii_alphanumeric()
                {
                    proj.push_char('_', i, i + 1);
                    prev_ws = false;
                }
                i += 1;
                continue;
            }
        }

        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        let next_i = i + ch.len_utf8();
        if ch == '\n' {
            at_line_start = true;
            if !prev_ws {
                proj.push_char(' ', i, next_i);
                prev_ws = true;
            }
        } else if ch.is_whitespace() {
            if !prev_ws {
                proj.push_char(' ', i, next_i);
                prev_ws = true;
            }
        } else {
            proj.push_char(ch, i, next_i);
            prev_ws = false;
        }
        i = next_i;
    }

    if proj.text.ends_with(' ') {
        proj.text.pop();
        proj.byte_starts.pop();
        proj.byte_ends.pop();
    }
    proj
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_char_range_to_utf8_bytes() {
        let text = "aé🚀z";
        assert_eq!(char_range_to_byte_range(text, 1, 3), Some(1..7));
        assert_eq!(char_range_to_byte_range(text, 2, 2), None);
    }

    #[test]
    fn maps_editor_selection_with_context_disambiguation() {
        let raw = "# Heading\n\nThe first word and the second word.\n";
        let rendered = "# Heading {#heading}\n\nThe first word and the second word.\n";
        let start = raw.rfind("the").unwrap();
        let range = map_editor_selection_to_rendered(raw, start..(start + 3), rendered).unwrap();
        assert_eq!(
            range,
            rendered.rfind("the").unwrap()..(rendered.rfind("the").unwrap() + 3)
        );
    }

    #[test]
    fn maps_multiline_selection_across_heading_anchor() {
        let raw = "# Heading\nParagraph text here.";
        let rendered = "# Heading {#heading}\n\nParagraph text here.\n";
        let range = map_editor_selection_to_rendered(raw, 0..raw.len(), rendered).unwrap();
        assert_eq!(
            &rendered[range],
            "# Heading {#heading}\n\nParagraph text here."
        );
    }

    #[test]
    fn maps_plain_reader_selection_back_to_markdown_source() {
        let raw = "## Title\n\nThis shows **bold text**, *italic*, and [a link](https://example.com) in `foo_bar`.";
        let span1 = map_reader_selection_to_editor(raw, "bold text, italic", None).unwrap();
        assert_eq!(&raw[span1], "bold text**, *italic");
        let span2 = map_reader_selection_to_editor(raw, "a link in foo_bar", None).unwrap();
        assert!(raw[span2.clone()].contains("a link") && raw[span2].contains("foo_bar"));
    }

    #[test]
    fn maps_reader_selection_across_egui_label_gaps_and_bullets() {
        let raw =
            "Requires a Rust toolchain (`cargo`):\n\n- **No Title Bar**: Clean UI\n1. First step";
        let span1 =
            map_reader_selection_to_editor(raw, "Requires a Rust toolchain ( cargo):", None)
                .unwrap();
        assert_eq!(&raw[span1], "Requires a Rust toolchain (`cargo`):");
        let span2 = map_reader_selection_to_editor(raw, "• No Title Bar: Clean UI", None).unwrap();
        assert_eq!(&raw[span2], "No Title Bar**: Clean UI");
        let span3 = map_reader_selection_to_editor(raw, "1. First step", None).unwrap();
        assert_eq!(&raw[span3], "1. First step");
    }

    #[test]
    fn preserves_fenced_code_symbols_when_mapping_back() {
        let raw = "```python\r\n# comment\r\nfor item in arr[0]:\r\n    print(item * 2)\r\n```\r\n";
        let span = map_reader_selection_to_editor(
            raw,
            "# comment\nfor item in arr[0]:\n    print(item * 2)",
            None,
        )
        .unwrap();
        assert!(raw[span].contains("for item in arr[0]:"));
    }

    #[test]
    fn handles_balanced_paren_links_ordered_markers_and_highlights() {
        let raw = "1. See [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) and ==important text==.";
        let span = map_reader_selection_to_editor(raw, "1. See Rust and important text.", None)
            .expect("maps selection");
        assert_eq!(
            &raw[span],
            "See [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)) and ==important text==."
        );
        assert_eq!(strip_leading_block_marker("12. Item"), "Item");
    }
}

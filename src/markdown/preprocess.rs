//! Markdown preprocessing for frontmatter, heading anchors, relative/data URIs, math, and inline HTML.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use super::html::{extract_attr, replace_paired_tag, rewrite_html_img_srcs};
use super::register_data_svg;

/// Preprocess Markdown for features outside `egui_commonmark`'s core pulldown options
/// (YAML frontmatter, relative local image paths, inline SVG data URIs, heading anchors,
/// LaTeX-to-Unicode math, and safe inline HTML formatting), preserving code blocks untouched.
#[cfg(test)]
pub fn preprocess_markdown(raw: &str, doc_dir: Option<&Path>) -> String {
    preprocess_markdown_tracked(raw, doc_dir).0
}

/// Same as [`preprocess_markdown`], also returning all active `mdpeek-data://` SVG URIs
/// referenced by the document so the caller can prune stale entries from the loader store.
pub fn preprocess_markdown_tracked(raw: &str, doc_dir: Option<&Path>) -> (String, HashSet<String>) {
    let normalized = if raw.contains('\r') {
        Cow::Owned(raw.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(raw)
    };
    let (frontmatter_md, body) = extract_yaml_frontmatter(&normalized);
    let anchors = collect_anchor_targets(body);

    let mut out = String::with_capacity(normalized.len() + 256);
    if let Some(banner) = frontmatter_md {
        out.push_str(&banner);
    }

    let lines: Vec<&str> = body.lines().collect();
    let mut i = 0;
    let mut fence_char: Option<(char, usize)> = None;
    let mut used_ids = HashSet::new();
    let mut active_data_svgs = HashSet::new();

    while i < lines.len() {
        let line = lines[i];

        if let Some((fch, flen)) = fence_char {
            out.push_str(line);
            out.push('\n');
            if is_closing_fence(line, fch, flen) {
                fence_char = None;
            }
            i += 1;
            continue;
        }

        if let Some((fch, flen)) = parse_opening_fence(line) {
            fence_char = Some((fch, flen));
            out.push_str(line);
            out.push('\n');
            i += 1;
            continue;
        }

        if line.starts_with("    ") || line.starts_with('\t') {
            out.push_str(line);
            out.push('\n');
            i += 1;
            continue;
        }

        let trimmed = line.trim();
        if trimmed == "$$" {
            if let Some(end) = lines[i + 1..]
                .iter()
                .position(|l| l.trim() == "$$")
                .map(|rel| i + 1 + rel)
            {
                let expr = lines[i + 1..end].join("\n");
                out.push_str(&format_display_math(&expr));
                out.push('\n');
                i = end + 1;
                continue;
            }
        } else if trimmed.starts_with("$$") && trimmed.ends_with("$$") && trimmed.len() > 4 {
            let expr = &trimmed[2..trimmed.len() - 2];
            out.push_str(&format_display_math(expr));
            out.push('\n');
            i += 1;
            continue;
        }

        // Preserve HTML blocks intact while keeping blank lines inside <details> from splitting HtmlBlock.
        if let Some(tag_name) = html_block_end_tag(trimmed) {
            let self_contained = is_single_line_html_block(trimmed, tag_name);
            let has_closing = self_contained || lines[i..].iter().any(|l| l.contains(tag_name));
            if has_closing {
                let mut block = String::new();
                let mut k = i;
                let is_details = tag_name == "</details>";
                while k < lines.len() {
                    if is_details && lines[k].trim().is_empty() {
                        block.push_str("<!--mdpeek-blank-->\n");
                    } else {
                        block.push_str(lines[k]);
                        block.push('\n');
                    }
                    if self_contained || lines[k].contains(tag_name) {
                        k += 1;
                        break;
                    }
                    k += 1;
                }
                out.push_str(&rewrite_html_img_srcs(
                    &block,
                    doc_dir,
                    &mut active_data_svgs,
                ));
                out.push('\n');
                i = k;
                continue;
            }
        }

        if let Some(rewritten) = rewrite_reference_definition(line, doc_dir, &mut active_data_svgs)
        {
            out.push_str(&rewritten);
            out.push('\n');
            i += 1;
            continue;
        }

        if let Some((hashes, next_skip)) = detect_setext_heading(&lines, i, trimmed) {
            let processed_title = process_prose_line(trimmed, doc_dir, &mut active_data_svgs);
            let id = assign_heading_id(trimmed, &anchors, &mut used_ids);
            out.push_str(&format!("{hashes} {processed_title} {{#{id}}}\n"));
            i += next_skip;
            continue;
        }

        if let Some((hashes, title)) = parse_atx_heading(line) {
            let processed_title = process_prose_line(title, doc_dir, &mut active_data_svgs);
            if title.contains("{#") {
                out.push_str(&format!("{hashes} {processed_title}\n"));
            } else {
                let id = assign_heading_id(title, &anchors, &mut used_ids);
                out.push_str(&format!("{hashes} {processed_title} {{#{id}}}\n"));
            }
            i += 1;
            continue;
        }

        let processed = process_prose_line(line, doc_dir, &mut active_data_svgs);
        out.push_str(&processed);
        out.push('\n');
        i += 1;
    }

    (out, active_data_svgs)
}

fn starts_with_html_tag(trimmed: &str, tag: &str) -> bool {
    let Some(rest) = trimmed.strip_prefix(tag) else {
        return false;
    };
    rest.is_empty()
        || rest
            .chars()
            .next()
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/')
}

fn html_block_end_tag(trimmed: &str) -> Option<&'static str> {
    if starts_with_html_tag(trimmed, "<figure") {
        Some("</figure>")
    } else if starts_with_html_tag(trimmed, "<details") {
        Some("</details>")
    } else if starts_with_html_tag(trimmed, "<svg") {
        Some("</svg>")
    } else {
        None
    }
}

fn is_single_line_html_block(trimmed: &str, end_tag: &str) -> bool {
    if trimmed.contains(end_tag) {
        return true;
    }
    if end_tag == "</svg>"
        && let Some(gt) = trimmed.find('>')
    {
        return trimmed[..gt].trim_end().ends_with('/');
    }
    false
}

fn detect_setext_heading(
    lines: &[&str],
    idx: usize,
    trimmed: &str,
) -> Option<(&'static str, usize)> {
    if idx + 1 >= lines.len()
        || trimmed.is_empty()
        || matches!(trimmed.as_bytes()[0], b'#' | b'>' | b'-' | b'*' | b'+')
    {
        return None;
    }
    let next_trim = lines[idx + 1].trim();
    if next_trim.len() < 3 {
        return None;
    }
    if next_trim.chars().all(|c| c == '=') {
        Some(("#", 2))
    } else if next_trim.chars().all(|c| c == '-') {
        Some(("##", 2))
    } else {
        None
    }
}

fn strip_up_to_three_spaces(line: &str) -> Option<&str> {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    if leading_spaces > 3 || line.starts_with('\t') {
        return None;
    }
    Some(&line[leading_spaces..])
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = strip_up_to_three_spaces(line)?;
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count < 3 {
        return None;
    }
    let info = &trimmed[count * ch.len_utf8()..];
    if ch == '`' && info.contains('`') {
        return None;
    }
    Some((ch, count))
}

fn is_closing_fence(line: &str, fch: char, flen: usize) -> bool {
    let Some(trimmed) = strip_up_to_three_spaces(line) else {
        return false;
    };
    let count = trimmed.chars().take_while(|&c| c == fch).count();
    count >= flen && trimmed[count * fch.len_utf8()..].trim().is_empty()
}

fn extract_yaml_frontmatter(text: &str) -> (Option<String>, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (None, text);
    };
    let mut offset = 0;
    let mut pairs = Vec::new();
    for line in rest.lines() {
        offset += line.len() + 1;
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            if pairs.is_empty() {
                return (None, text);
            }
            let summary = pairs
                .into_iter()
                .map(|(k, v)| format!("**{k}:** {v}"))
                .collect::<Vec<_>>()
                .join("  |  ");
            let banner = format!("> {summary}\n\n---\n\n");
            let remaining = &rest[offset.min(rest.len())..];
            return (Some(banner), remaining);
        }
        if offset > 2048 {
            return (None, text);
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty()
                && !val.is_empty()
                && key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                pairs.push((key.to_owned(), val.to_owned()));
            }
        }
    }
    (None, text)
}

fn collect_anchor_targets(text: &str) -> Vec<String> {
    let mut anchors = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        if let Some((fch, flen)) = fence {
            if is_closing_fence(line, fch, flen) {
                fence = None;
            }
            continue;
        }
        if let Some(f) = parse_opening_fence(line) {
            fence = Some(f);
            continue;
        }
        let mut rest = line;
        while let Some(pos) = rest.find("](#") {
            let after = &rest[pos + 3..];
            if let Some(end) = after.find(|c: char| c == ')' || c.is_whitespace()) {
                let slug = &after[..end];
                if !slug.is_empty() {
                    anchors.push(slug.to_owned());
                }
                rest = &after[end..];
            } else {
                break;
            }
        }
    }
    anchors
}

fn parse_atx_heading(line: &str) -> Option<(&str, &str)> {
    let trimmed = strip_up_to_three_spaces(line)?;
    let hashes_len = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes_len) {
        return None;
    }
    let after = &trimmed[hashes_len..];
    if !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let inner = after.trim();
    // Per CommonMark, only strip trailing `#` when separated by whitespace (preserving `## C#`).
    let without_closing = inner.trim_end_matches('#');
    let title = if without_closing.len() < inner.len()
        && (without_closing.is_empty() || without_closing.ends_with([' ', '\t']))
    {
        without_closing.trim_end()
    } else {
        inner
    };
    Some((&trimmed[..hashes_len], title))
}

fn github_slug(title: &str) -> String {
    let mut slug = String::new();
    for ch in title.to_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch);
        } else if ch == ' ' {
            slug.push('-');
        }
    }
    slug
}

fn assign_heading_id(title: &str, anchors: &[String], used: &mut HashSet<String>) -> String {
    let gh = github_slug(title);
    let alt_and = github_slug(&title.replace('&', "and"));

    let chosen = anchors
        .iter()
        .find(|a| {
            *a == &gh
                || *a == &alt_and
                || (a.len() >= 4 && (gh.ends_with(a.as_str()) || alt_and.ends_with(a.as_str())))
        })
        .cloned()
        .unwrap_or_else(|| {
            if !gh.is_empty() {
                gh
            } else {
                "section".to_owned()
            }
        });

    if used.insert(chosen.clone()) {
        chosen
    } else {
        let mut idx = 1;
        loop {
            let cand = format!("{chosen}-{idx}");
            if used.insert(cand.clone()) {
                return cand;
            }
            idx += 1;
        }
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve relative local paths against `doc_dir` and register inline UTF-8 SVG data URIs.
pub fn resolve_uri(uri: &str, doc_dir: Option<&Path>) -> String {
    let raw = uri.trim();
    let trimmed = raw
        .strip_prefix('<')
        .and_then(|s| s.strip_suffix('>'))
        .unwrap_or(raw);
    if let Some(rest) = trimmed.strip_prefix("data:") {
        if let Some(payload) = rest.strip_prefix("image/svg+xml;utf8,") {
            return register_data_svg(payload);
        }
        return trimmed.to_owned();
    }

    if trimmed.contains("://") || trimmed.starts_with('#') || trimmed.starts_with("mailto:") {
        return trimmed.to_owned();
    }

    let abs = if Path::new(trimmed).is_absolute() {
        normalize_path(Path::new(trimmed))
    } else if let Some(dir) = doc_dir {
        normalize_path(&dir.join(trimmed))
    } else {
        return trimmed.to_owned();
    };
    format!("file://{}", abs.display())
}

fn track_data_uri(resolved: &str, active: &mut HashSet<String>) {
    if resolved.starts_with("mdpeek-data://") {
        active.insert(resolved.to_owned());
    }
}

fn rewrite_reference_definition(
    line: &str,
    doc_dir: Option<&Path>,
    active_data_svgs: &mut HashSet<String>,
) -> Option<String> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with('[') {
        return None;
    }
    let close = trimmed.find("]:")?;
    let label_part = &trimmed[..close + 2];
    let after = trimmed[close + 2..].trim_start();
    if after.is_empty() {
        return None;
    }
    let (target, rest) = if let Some(stripped) = after.strip_prefix('<') {
        let end = stripped.find('>')?;
        (&stripped[..end], &stripped[end + 1..])
    } else {
        match after.find(char::is_whitespace) {
            Some(idx) => (&after[..idx], &after[idx..]),
            None => (after, ""),
        }
    };
    let resolved = resolve_uri(target, doc_dir);
    track_data_uri(&resolved, active_data_svgs);
    if resolved == target {
        return None;
    }
    if resolved.contains(' ') {
        Some(format!("{label_part} <{resolved}>{rest}"))
    } else {
        Some(format!("{label_part} {resolved}{rest}"))
    }
}

/// Process inline prose outside backtick code spans.
fn process_prose_line(
    line: &str,
    doc_dir: Option<&Path>,
    active_data_svgs: &mut HashSet<String>,
) -> String {
    if !line.contains('`') {
        return transform_prose_segment(line, doc_dir, active_data_svgs);
    }

    let mut out = String::with_capacity(line.len() + 16);
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut segment_start = 0;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            let bs_count = bytes[..i].iter().rev().take_while(|&&b| b == b'\\').count();
            if bs_count % 2 == 1 {
                i += 1;
                continue;
            }
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(end_rel) = find_closing_ticks(&line[i + tick_count..], tick_count) {
                let seg = &line[segment_start..i];
                out.push_str(&transform_prose_segment(seg, doc_dir, active_data_svgs));
                let code_end = i + tick_count + end_rel + tick_count;
                out.push_str(&line[i..code_end]);
                i = code_end;
                segment_start = i;
                continue;
            }
        }
        i += 1;
    }

    out.push_str(&transform_prose_segment(
        &line[segment_start..],
        doc_dir,
        active_data_svgs,
    ));
    out
}

fn find_closing_ticks(s: &str, count: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let len = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if len == count {
                return Some(i);
            }
            i += len;
        } else {
            i += 1;
        }
    }
    None
}

fn transform_prose_segment(
    seg: &str,
    doc_dir: Option<&Path>,
    active_data_svgs: &mut HashSet<String>,
) -> String {
    // Fast-path plain prose without special markers.
    if !seg.contains("![")
        && !seg.contains('$')
        && !seg.contains('<')
        && !seg.contains('~')
        && !seg.contains('^')
        && !seg.contains("==")
    {
        return seg.to_owned();
    }

    let mut s = if seg.contains("![") {
        rewrite_markdown_images(seg, doc_dir, active_data_svgs)
    } else {
        seg.to_owned()
    };
    if s.contains('$') {
        s = rewrite_inline_math(&s);
    }
    if s.contains('<') {
        s = rewrite_inline_tags(&s);
    }
    if s.contains("==") || s.contains('~') || s.contains('^') {
        s = replace_sub_sup_and_highlight(&s);
    }
    s
}

fn find_image_alt_end(after_bang: &str) -> Option<usize> {
    let bytes = after_bang.as_bytes();
    let mut i = 0;
    let mut depth = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'[' => depth += 1,
            b']' => {
                if depth == 0 {
                    return (bytes.get(i + 1) == Some(&b'(')).then_some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn rewrite_markdown_images(
    seg: &str,
    doc_dir: Option<&Path>,
    active_data_svgs: &mut HashSet<String>,
) -> String {
    let mut out = String::with_capacity(seg.len());
    let mut rest = seg;

    while let Some(img_start) = rest.find("![") {
        out.push_str(&rest[..img_start]);
        let after_bang = &rest[img_start + 2..];
        let Some(alt_end) = find_image_alt_end(after_bang) else {
            out.push_str("![");
            rest = after_bang;
            continue;
        };
        let alt = &after_bang[..alt_end];
        let after_paren = &after_bang[alt_end + 2..];

        let Some((dest_inner, tail)) = split_image_paren_args(after_paren) else {
            out.push_str("![");
            rest = after_bang;
            continue;
        };

        let (raw_uri, title_part) = split_uri_and_title(dest_inner.trim());
        let resolved = resolve_uri(raw_uri, doc_dir);
        track_data_uri(&resolved, active_data_svgs);
        let formatted_uri = if resolved.contains(' ') {
            format!("<{resolved}>")
        } else {
            resolved
        };
        if title_part.is_empty() {
            out.push_str(&format!("![{alt}]({formatted_uri})"));
        } else {
            out.push_str(&format!("![{alt}]({formatted_uri} {title_part})"));
        }
        rest = tail;
    }

    out.push_str(rest);
    out
}

fn split_image_paren_args(s: &str) -> Option<(&str, &str)> {
    let mut in_single = false;
    let mut in_double = false;
    let mut depth = 0_usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '(' if !in_single && !in_double => depth += 1,
            ')' if !in_single && !in_double => {
                if depth == 0 {
                    return Some((&s[..idx], &s[idx + 1..]));
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    None
}

fn split_uri_and_title(s: &str) -> (&str, &str) {
    if let Some(rest) = s.strip_prefix('<')
        && let Some(end) = rest.find('>')
    {
        return (&rest[..end], rest[end + 1..].trim());
    }
    if s.starts_with("data:image/svg+xml")
        && let Some(end_svg) = s.find("</svg>")
    {
        let end = end_svg + "</svg>".len();
        return (&s[..end], s[end..].trim());
    }
    if (s.ends_with('"') || s.ends_with('\''))
        && let Some(quote) = s.chars().last()
    {
        let body = &s[..s.len() - 1];
        if let Some(start_q) = body.rfind(quote)
            && start_q > 0
            && body[..start_q].ends_with(char::is_whitespace)
        {
            return (body[..start_q].trim_end(), &s[start_q..]);
        }
    }
    (s, "")
}

fn rewrite_inline_tags(s: &str) -> String {
    let mut out = s
        .replace("<br />", "  \n")
        .replace("<br/>", "  \n")
        .replace("<br>", "  \n");
    out = replace_paired_tag(&out, "<kbd>", "</kbd>", "`", "`");
    out = replace_paired_tag(&out, "<mark>", "</mark>", "**", "**");
    out = replace_progress_tags(&out);
    out = replace_abbr_tags(&out);
    out
}

fn replace_abbr_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<abbr") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(tag_end) = after.find('>')
            && let Some(close_pos) = after[tag_end + 1..].find("</abbr>")
        {
            let inner = &after[tag_end + 1..tag_end + 1 + close_pos];
            if let Some(title) = extract_attr(&after[..tag_end + 1], "title") {
                out.push_str(&format!("{inner} ({title})"));
            } else {
                out.push_str(inner);
            }
            rest = &after[tag_end + 1 + close_pos + "</abbr>".len()..];
            continue;
        }
        out.push_str("<abbr");
        rest = &rest[start + 5..];
    }
    out.push_str(rest);
    out
}

fn replace_progress_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("<progress") {
        out.push_str(&rest[..start]);
        let after = &rest[start..];
        if let Some(tag_end) = after.find('>')
            && let Some(close_pos) = after[tag_end + 1..].find("</progress>")
        {
            let tag_header = &after[..tag_end + 1];
            let val: f32 = extract_attr(tag_header, "value")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0.0);
            let raw_max: f32 = extract_attr(tag_header, "max")
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(100.0);
            let max = if !raw_max.is_finite() || raw_max <= 0.0 {
                100.0
            } else {
                raw_max
            };
            let frac = (val / max).clamp(0.0, 1.0);
            let filled = (frac * 10.0).round() as usize;
            let bar: String = (0..10)
                .map(|i| if i < filled { '#' } else { '-' })
                .collect();
            let pct = (frac * 100.0).round() as u32;
            out.push_str(&format!("`[{bar}] {pct}%`"));
            rest = &after[tag_end + 1 + close_pos + "</progress>".len()..];
            continue;
        }
        out.push_str("<progress");
        rest = &rest[start + 9..];
    }
    out.push_str(rest);
    out
}

fn replace_sub_sup_and_highlight(s: &str) -> String {
    let s = replace_symmetric_marker(s, "==", "**", "**");
    let s = replace_script_tokens(&s, '~', to_subscript);
    replace_script_tokens(&s, '^', to_superscript)
}

fn replace_symmetric_marker(s: &str, marker: &str, pre: &str, post: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(marker) {
        let after = &rest[start + marker.len()..];
        if let Some(end) = after.find(marker) {
            if !after[..end].is_empty() {
                out.push_str(&rest[..start]);
                out.push_str(pre);
                out.push_str(&after[..end]);
                out.push_str(post);
                rest = &after[end + marker.len()..];
                continue;
            }
            out.push_str(&rest[..start]);
            out.push_str(marker);
            out.push_str(marker);
            rest = &after[marker.len()..];
            continue;
        }
        break;
    }
    out.push_str(rest);
    out
}

fn replace_script_tokens(s: &str, delim: char, mapper: fn(char) -> Option<char>) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut idx = 0;
    while idx < chars.len() {
        let (byte_pos, ch) = chars[idx];
        if ch == delim {
            if idx + 1 < chars.len() && chars[idx + 1].1 == delim {
                out.push(delim);
                out.push(delim);
                idx += 2;
                continue;
            }
            if let Some(end_idx) = chars[idx + 1..].iter().position(|&(_, c)| c == delim) {
                let end_pos = idx + 1 + end_idx;
                let inner = &s[byte_pos + delim.len_utf8()..chars[end_pos].0];
                if !inner.is_empty()
                    && inner.len() <= 16
                    && !inner.contains(char::is_whitespace)
                    && inner.chars().all(|c| mapper(c).is_some())
                {
                    for c in inner.chars() {
                        if let Some(mapped) = mapper(c) {
                            out.push(mapped);
                        }
                    }
                    idx = end_pos + 1;
                    continue;
                }
            }
        }
        out.push(ch);
        idx += 1;
    }
    out
}

fn to_subscript(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'i' => 'ᵢ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'x' => 'ₓ',
        _ => return None,
    })
}

fn to_superscript(ch: char) -> Option<char> {
    Some(match ch {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'i' => 'ⁱ',
        'n' => 'ⁿ',
        _ => return None,
    })
}

fn rewrite_inline_math(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let chars: Vec<(usize, char)> = s.char_indices().collect();
    let mut i = 0;
    while i < chars.len() {
        let (pos, ch) = chars[i];
        if ch == '$' {
            if pos > 0 && s.as_bytes()[pos - 1] == b'\\' {
                out.push('$');
                i += 1;
                continue;
            }
            if i + 1 < chars.len() && chars[i + 1].1 == '$' {
                out.push_str("$$");
                i += 2;
                continue;
            }
            if let Some(end_rel) = chars[i + 1..].iter().position(|&(_, c)| c == '$') {
                let end_idx = i + 1 + end_rel;
                let expr = &s[pos + 1..chars[end_idx].0];
                if !expr.is_empty() && !expr.starts_with(' ') && !expr.ends_with(' ') {
                    let rendered = latex_to_unicode(expr);
                    out.push('`');
                    out.push_str(&rendered);
                    out.push('`');
                    i = end_idx + 1;
                    continue;
                }
            }
        }
        out.push(ch);
        i += 1;
    }
    out
}

fn format_display_math(expr: &str) -> String {
    let trimmed = expr.trim();
    if let Some(rendered_matrix) = format_pmatrix(trimmed) {
        return format!("```text\n{rendered_matrix}\n```\n");
    }
    let converted = latex_to_unicode(trimmed);
    format!("```text\n{converted}\n```\n")
}

fn format_pmatrix(expr: &str) -> Option<String> {
    let begin_tag = r"\begin{pmatrix}";
    let end_tag = r"\end{pmatrix}";
    let start = expr.find(begin_tag)?;
    let end = expr.find(end_tag)?;
    let prefix = latex_to_unicode(expr[..start].trim());
    let body = &expr[start + begin_tag.len()..end];
    let suffix = latex_to_unicode(expr[end + end_tag.len()..].trim());

    let rows: Vec<Vec<String>> = body
        .split(r"\\")
        .map(|row| {
            row.split('&')
                .map(|cell| latex_to_unicode(cell.trim()))
                .collect::<Vec<_>>()
        })
        .filter(|r| !r.is_empty() && r.iter().any(|c| !c.is_empty()))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut col_widths = vec![0_usize; ncols];
    for row in &rows {
        for (c, cell) in row.iter().enumerate() {
            col_widths[c] = col_widths[c].max(cell.chars().count());
        }
    }

    let mid = rows.len() / 2;
    let mut lines = Vec::new();
    let prefix_pad = " ".repeat(if prefix.is_empty() {
        0
    } else {
        prefix.chars().count() + 1
    });
    for (r_idx, row) in rows.iter().enumerate() {
        let cells: Vec<String> = (0..ncols)
            .map(|c| {
                let val = row.get(c).map(String::as_str).unwrap_or("");
                let w = col_widths[c];
                format!("{val:>w$}")
            })
            .collect();
        let lead = if r_idx == mid && !prefix.is_empty() {
            format!("{prefix} ")
        } else {
            prefix_pad.clone()
        };
        let trail = if r_idx == mid && !suffix.is_empty() {
            format!(" {suffix}")
        } else {
            String::new()
        };
        lines.push(format!("{lead}( {} ){trail}", cells.join("  ")));
    }
    Some(lines.join("\n"))
}

fn tex_command_replacement(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "infty" => "∞",
        "int" => "∫",
        "sum" => "∑",
        "prod" => "∏",
        "theta" => "θ",
        "alpha" => "α",
        "beta" => "β",
        "gamma" => "γ",
        "delta" => "δ",
        "lambda" => "λ",
        "sigma" => "σ",
        "omega" => "ω",
        "xi" => "ξ",
        "pi" => "π",
        "phi" => "φ",
        "psi" => "ψ",
        "pm" => "±",
        "times" => "×",
        "cdot" => "·",
        "leq" => "≤",
        "geq" => "≥",
        "neq" => "≠",
        "approx" => "≈",
        "to" | "rightarrow" => "→",
        "cos" => "cos",
        "sin" => "sin",
        "tan" => "tan",
        "log" => "log",
        "," | ";" => " ",
        _ => return None,
    })
}

/// Convert common LaTeX math commands/superscripts into crisp Unicode math notation in one pass.
pub fn latex_to_unicode(expr: &str) -> String {
    let pre = expr
        .replace(r"\int_{-\infty}^{\infty}", "∫[-∞..∞]")
        .replace(r"\int_{-\infty}^\infty", "∫[-∞..∞]");

    let mut replaced = String::with_capacity(pre.len());
    let mut rest = pre.as_str();
    while let Some(slash) = rest.find('\\') {
        replaced.push_str(&rest[..slash]);
        let after = &rest[slash + 1..];
        if let Some(first) = after.chars().next()
            && !first.is_ascii_alphabetic()
        {
            let tok = &after[..first.len_utf8()];
            if let Some(rep) = tex_command_replacement(tok) {
                replaced.push_str(rep);
            } else {
                replaced.push('\\');
                replaced.push(first);
            }
            rest = &after[first.len_utf8()..];
            continue;
        }

        let cmd_len = after
            .bytes()
            .take_while(|b| b.is_ascii_alphabetic())
            .count();
        let cmd = &after[..cmd_len];
        if let Some(rep) = tex_command_replacement(cmd) {
            replaced.push_str(rep);
            rest = &after[cmd_len..];
        } else {
            replaced.push('\\');
            replaced.push_str(cmd);
            rest = &after[cmd_len..];
        }
    }
    replaced.push_str(rest);

    let mut s = unwrap_tex_command(&replaced, r"\hat", |inner| format!("{inner}\u{0302}"));
    s = unwrap_tex_command(&s, r"\bar", |inner| format!("{inner}\u{0304}"));
    for cmd in [r"\mathbf", r"\mathrm", r"\text"] {
        s = unwrap_tex_command(&s, cmd, str::to_owned);
    }

    s = convert_braced_scripts(&s, '^', to_superscript);
    convert_braced_scripts(&s, '_', to_subscript)
}

fn unwrap_tex_command(s: &str, cmd: &str, f: impl Fn(&str) -> String) -> String {
    let prefix = format!("{cmd}{{");
    if !s.contains(&prefix) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find(&prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        if let Some(end) = after.find('}') {
            out.push_str(&f(&after[..end]));
            rest = &after[end + 1..];
        } else {
            out.push_str(&prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn convert_braced_scripts(s: &str, marker: char, mapper: fn(char) -> Option<char>) -> String {
    if !s.contains(marker) {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find(marker) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + marker.len_utf8()..];
        if let Some(inner_rest) = after.strip_prefix('{')
            && let Some(end) = inner_rest.find('}')
        {
            let inner = &inner_rest[..end];
            if !inner.is_empty() && inner.len() <= 8 && inner.chars().all(|c| mapper(c).is_some()) {
                for c in inner.chars() {
                    if let Some(mapped) = mapper(c) {
                        out.push(mapped);
                    }
                }
            } else {
                out.push(marker);
                out.push('(');
                out.push_str(inner);
                out.push(')');
            }
            rest = &inner_rest[end + 1..];
            continue;
        }
        if let Some(ch) = after.chars().next()
            && let Some(mapped) = mapper(ch)
        {
            out.push(mapped);
            rest = &after[ch.len_utf8()..];
            continue;
        }
        out.push(marker);
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_paths_and_data_svg_uris() {
        let dir = Path::new("/tmp/docs");
        assert_eq!(
            resolve_uri("./assets/pic.png", Some(dir)),
            "file:///tmp/docs/assets/pic.png"
        );
        assert_eq!(resolve_uri("../img.svg", Some(dir)), "file:///tmp/img.svg");
        let data = resolve_uri("data:image/svg+xml;utf8,<svg width='10'></svg>", Some(dir));
        assert!(data.starts_with("mdpeek-data://svg_") && data.ends_with(".svg"));
    }

    #[test]
    fn converts_frontmatter_and_preserves_code_fences() {
        let md =
            "---\ntitle: Hello\nauthor: Dev\n---\n\n# Intro\n\n```bash\n$x^2$ <kbd>A</kbd>\n```\n";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("> **title:** Hello"));
        assert!(out.contains("# Intro {#intro}"));
        assert!(out.contains("$x^2$ <kbd>A</kbd>"));
    }

    #[test]
    fn converts_inline_math_and_scripts() {
        let md = "Water is H~2~O and $a^2 + b^2 = c^2$ with ==mark== and <kbd>Ctrl</kbd>.";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("H₂O"));
        assert!(out.contains("`a² + b² = c²`"));
        assert!(out.contains("**mark**"));
        assert!(out.contains("`Ctrl`"));
    }

    #[test]
    fn matches_anchor_targets_with_and_alias() {
        let md = "See [Text & Typography](#text-and-typography)\n\n## Text & Typography\n";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("## Text & Typography {#text-and-typography}"));
    }

    #[test]
    fn converts_integral_and_rotation_matrix() {
        let unicode =
            latex_to_unicode(r"f(x) = \int_{-\infty}^{\infty} \hat{f}(\xi)\, e^{2\pi i \xi x}");
        assert!(unicode.contains("∫[-∞..∞]"));
        assert!(unicode.contains("e^(2π i ξ x)"));
    }

    #[test]
    fn preserves_heading_hash_and_indented_fences() {
        let md = "## C#\n\n## Title ##\n\n    ```bash\n    not a fence\n\n==keep==\n";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("## C# {#c}"));
        assert!(out.contains("## Title {#title}"));
        assert!(out.contains("**keep**"));
    }

    #[test]
    fn handles_self_closing_svg_and_unclosed_html_tags() {
        let md = "<svg width='10' height='10' />\n\n==after==\n\n<details>\nunclosed line\n==still prose==\n";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("**after**"));
        assert!(out.contains("**still prose**"));
    }

    #[test]
    fn avoids_rewriting_link_after_unclosed_image_bracket() {
        let md = "![not an image] and [link](./doc.md)";
        let out = preprocess_markdown(md, Some(Path::new("/tmp/docs")));
        assert!(out.contains("[link](./doc.md)"));
    }

    #[test]
    fn handles_empty_highlight_fractional_progress_and_escaped_backticks() {
        let md = "==== and ==ok== <progress value=\"0.25\" max=\"0.5\"></progress> \\`==yes==\\`";
        let out = preprocess_markdown(md, None);
        assert!(out.contains("**ok**"));
        assert!(out.contains("50%"));
        assert!(out.contains("\\`**yes**\\`"));
    }

    #[test]
    fn tracks_single_quoted_data_svg_in_html_block() {
        let md = "<figure><img src='data:image/svg+xml;utf8,<svg></svg>' /></figure>";
        let (out, svgs) = preprocess_markdown_tracked(md, None);
        assert!(out.contains("mdpeek-data://svg_"));
        assert_eq!(svgs.len(), 1);
    }
}

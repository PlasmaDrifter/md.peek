//! Markdown preprocessing, HTML block rendering, and native Mermaid diagrams for mdpeek.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::load::{Bytes, BytesLoadResult, BytesLoader, BytesPoll, LoadError};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use crate::themes::Theme;

fn data_svg_store() -> &'static Mutex<HashMap<String, Arc<[u8]>>> {
    static STORE: OnceLock<Mutex<HashMap<String, Arc<[u8]>>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

struct DataSvgBytesLoader;

impl DataSvgBytesLoader {
    const ID: &'static str = "mdpeek::DataSvgBytesLoader";
}

impl BytesLoader for DataSvgBytesLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, _ctx: &egui::Context, uri: &str) -> BytesLoadResult {
        if !uri.starts_with("mdpeek-data://") {
            return Err(LoadError::NotSupported);
        }
        let guard = data_svg_store()
            .lock()
            .map_err(|_| LoadError::Loading("Data SVG store lock poisoned".to_owned()))?;
        if let Some(bytes) = guard.get(uri) {
            Ok(BytesPoll::Ready {
                size: None,
                bytes: Bytes::Shared(Arc::clone(bytes)),
                mime: Some("image/svg+xml".to_owned()),
            })
        } else {
            Err(LoadError::Loading("Missing inline SVG payload".to_owned()))
        }
    }

    fn forget(&self, _uri: &str) {}
    fn forget_all(&self) {}

    fn byte_size(&self) -> usize {
        data_svg_store()
            .lock()
            .map(|guard| guard.values().map(|b| b.len()).sum())
            .unwrap_or(0)
    }
}

/// Register the `mdpeek-data://*.svg` loader so inline UTF-8 SVG data URIs render via `SvgLoader`.
pub fn install_data_svg_loader(ctx: &egui::Context) {
    if !ctx.is_loader_installed(DataSvgBytesLoader::ID) {
        ctx.add_bytes_loader(Arc::new(DataSvgBytesLoader));
    }
}

fn decode_percent_utf8(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex_str, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn register_data_svg(payload: &str) -> String {
    let decoded = decode_percent_utf8(payload);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    decoded.hash(&mut hasher);
    let uri = format!("mdpeek-data://svg_{:x}.svg", hasher.finish());
    if let Ok(mut guard) = data_svg_store().lock() {
        guard.insert(uri.clone(), Arc::from(decoded));
    }
    uri
}

/// Preprocess Markdown for features outside `egui_commonmark`'s core pulldown options
/// (YAML frontmatter, relative local image paths, inline SVG data URIs, heading anchors,
/// LaTeX-to-Unicode math, and safe inline HTML formatting), preserving code blocks untouched.
pub fn preprocess_markdown(raw: &str, doc_dir: Option<&Path>) -> String {
    let normalized = raw.replace("\r\n", "\n");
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

        // Preserve 4-space / tab indented code blocks untouched.
        if line.starts_with("    ") || line.starts_with('\t') {
            out.push_str(line);
            out.push('\n');
            i += 1;
            continue;
        }

        // Display math block starting with `$$` on its own line.
        let trimmed = line.trim();
        if trimmed == "$$" {
            let mut end_idx = None;
            let mut j = i + 1;
            while j < lines.len() {
                if lines[j].trim() == "$$" {
                    end_idx = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = end_idx {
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

        // Keep raw HTML blocks (<figure>, <details>, <svg>) intact except resolving <img src>.
        if trimmed.starts_with("<figure")
            || trimmed.starts_with("<details")
            || trimmed.starts_with("<svg")
        {
            let tag_name = if trimmed.starts_with("<figure") {
                "</figure>"
            } else if trimmed.starts_with("<details") {
                "</details>"
            } else {
                "</svg>"
            };
            let mut block = String::new();
            let mut k = i;
            let is_details = trimmed.starts_with("<details");
            while k < lines.len() {
                if is_details && lines[k].trim().is_empty() {
                    block.push_str("<!--mdpeek-blank-->\n");
                } else {
                    block.push_str(lines[k]);
                    block.push('\n');
                }
                if lines[k].contains(tag_name) {
                    k += 1;
                    break;
                }
                k += 1;
            }
            out.push_str(&rewrite_html_img_srcs(&block, doc_dir));
            out.push('\n');
            i = k;
            continue;
        }

        // Reference link/image definitions: `[id]: ./path "title"`
        if let Some(rewritten) = rewrite_reference_definition(line, doc_dir) {
            out.push_str(&rewritten);
            out.push('\n');
            i += 1;
            continue;
        }

        // Setext heading detection (`Title\n===` or `Title\n---`) -> preserve anchor ID too.
        if i + 1 < lines.len()
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with('>')
            && !trimmed.starts_with('-')
            && !trimmed.starts_with('*')
            && !trimmed.starts_with('+')
        {
            let next_trim = lines[i + 1].trim();
            let is_h1 =
                next_trim.len() >= 3 && next_trim.chars().all(|c| c == '=') && !trimmed.is_empty();
            let is_h2 =
                next_trim.len() >= 3 && next_trim.chars().all(|c| c == '-') && !trimmed.is_empty();
            if is_h1 || is_h2 {
                let hashes = if is_h1 { "#" } else { "##" };
                let processed_title = process_prose_line(trimmed, doc_dir);
                let id = assign_heading_id(trimmed, &anchors, &mut used_ids);
                out.push_str(&format!("{hashes} {processed_title} {{#{id}}}\n"));
                i += 2;
                continue;
            }
        }

        // ATX headings (`# ...` .. `###### ...`): attach anchor ID if missing.
        if let Some((hashes, title)) = parse_atx_heading(line) {
            let processed_title = process_prose_line(title, doc_dir);
            if title.contains("{#") {
                out.push_str(&format!("{hashes} {processed_title}\n"));
            } else {
                let id = assign_heading_id(title, &anchors, &mut used_ids);
                out.push_str(&format!("{hashes} {processed_title} {{#{id}}}\n"));
            }
            i += 1;
            continue;
        }

        let processed = process_prose_line(line, doc_dir);
        out.push_str(&processed);
        out.push('\n');
        i += 1;
    }

    out
}

fn parse_opening_fence(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let ch = trimmed.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == ch).count();
    if count >= 3 { Some((ch, count)) } else { None }
}

fn is_closing_fence(line: &str, fch: char, flen: usize) -> bool {
    let trimmed = line.trim();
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
    let trimmed = line.trim_start();
    let hashes_len = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes_len) {
        return None;
    }
    let after = &trimmed[hashes_len..];
    if !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let title = after.trim().trim_end_matches('#').trim();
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

/// Resolve relative local paths against `doc_dir` and percent-encode inline SVG data URIs.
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

fn rewrite_reference_definition(line: &str, doc_dir: Option<&Path>) -> Option<String> {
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
    if resolved == target {
        return None;
    }
    if resolved.contains(' ') {
        Some(format!("{label_part} <{resolved}>{rest}"))
    } else {
        Some(format!("{label_part} {resolved}{rest}"))
    }
}

fn rewrite_html_img_srcs(html: &str, doc_dir: Option<&Path>) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(pos) = rest.find("src=\"") {
        out.push_str(&rest[..pos + 5]);
        let after = &rest[pos + 5..];
        if let Some(end) = after.find('"') {
            let src = &after[..end];
            out.push_str(&resolve_uri(src, doc_dir));
            out.push('"');
            rest = &after[end + 1..];
        } else {
            out.push_str(after);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Process inline prose outside backtick code spans.
fn process_prose_line(line: &str, doc_dir: Option<&Path>) -> String {
    let mut out = String::with_capacity(line.len() + 16);
    let mut i = 0;
    let bytes = line.as_bytes();
    let mut segment_start = 0;

    while i < bytes.len() {
        if bytes[i] == b'`' {
            let tick_count = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            if let Some(end_rel) = find_closing_ticks(&line[i + tick_count..], tick_count) {
                let seg = &line[segment_start..i];
                out.push_str(&transform_prose_segment(seg, doc_dir));
                let code_end = i + tick_count + end_rel + tick_count;
                out.push_str(&line[i..code_end]);
                i = code_end;
                segment_start = i;
                continue;
            }
        }
        i += 1;
    }

    out.push_str(&transform_prose_segment(&line[segment_start..], doc_dir));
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

fn transform_prose_segment(seg: &str, doc_dir: Option<&Path>) -> String {
    let mut s = rewrite_markdown_images(seg, doc_dir);
    s = rewrite_inline_math(&s);
    s = rewrite_inline_tags(&s);
    s = replace_sub_sup_and_highlight(&s);
    s
}

fn rewrite_markdown_images(seg: &str, doc_dir: Option<&Path>) -> String {
    let mut out = String::with_capacity(seg.len());
    let mut rest = seg;

    while let Some(img_start) = rest.find("![") {
        out.push_str(&rest[..img_start]);
        let after_bang = &rest[img_start + 2..];
        let Some(alt_end) = after_bang.find("](") else {
            out.push_str("![");
            rest = after_bang;
            continue;
        };
        let alt = &after_bang[..alt_end];
        let after_paren = &after_bang[alt_end + 2..];

        // Find closing ')' matching the image destination + optional title.
        let Some((dest_inner, tail)) = split_image_paren_args(after_paren) else {
            out.push_str("![");
            rest = after_bang;
            continue;
        };

        let (raw_uri, title_part) = split_uri_and_title(dest_inner.trim());
        let resolved = resolve_uri(raw_uri, doc_dir);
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
    // For data:image/svg+xml;utf8,<svg ...>...</svg> keep through closing tag
    if s.starts_with("data:image/svg+xml")
        && let Some(end_svg) = s.find("</svg>")
    {
        let end = end_svg + "</svg>".len();
        return (&s[..end], s[end..].trim());
    }
    // Check for trailing "title" or 'title'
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

fn replace_paired_tag(s: &str, open: &str, close: &str, pre: &str, post: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find(open) {
        out.push_str(&rest[..start]);
        let after = &rest[start + open.len()..];
        if let Some(end) = after.find(close) {
            out.push_str(pre);
            out.push_str(&after[..end]);
            out.push_str(post);
            rest = &after[end + close.len()..];
        } else {
            out.push_str(open);
            rest = after;
        }
    }
    out.push_str(rest);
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
            let max: f32 = extract_attr(tag_header, "max")
                .and_then(|v| v.parse::<f32>().ok())
                .unwrap_or(100.0)
                .max(1.0);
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
        if let Some(end) = after.find(marker)
            && !after[..end].is_empty()
        {
            out.push_str(&rest[..start]);
            out.push_str(pre);
            out.push_str(&after[..end]);
            out.push_str(post);
            rest = &after[end + marker.len()..];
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
            // Skip doubled ~~ (strikethrough) or ^^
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
            // Skip escaped \$ or $$ display delimiters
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

/// Convert common LaTeX math commands/superscripts into crisp Unicode math notation.
pub fn latex_to_unicode(expr: &str) -> String {
    let mut s = expr
        .replace(r"\int_{-\infty}^{\infty}", "∫[-∞..∞]")
        .replace(r"\int_{-\infty}^\infty", "∫[-∞..∞]");
    for (pat, rep) in [
        (r"\infty", "∞"),
        (r"\int", "∫"),
        (r"\sum", "∑"),
        (r"\prod", "∏"),
        (r"\theta", "θ"),
        (r"\alpha", "α"),
        (r"\beta", "β"),
        (r"\gamma", "γ"),
        (r"\delta", "δ"),
        (r"\lambda", "λ"),
        (r"\sigma", "σ"),
        (r"\omega", "ω"),
        (r"\xi", "ξ"),
        (r"\pi", "π"),
        (r"\phi", "φ"),
        (r"\psi", "ψ"),
        (r"\pm", "±"),
        (r"\times", "×"),
        (r"\cdot", "·"),
        (r"\leq", "≤"),
        (r"\geq", "≥"),
        (r"\neq", "≠"),
        (r"\approx", "≈"),
        (r"\to", "→"),
        (r"\rightarrow", "→"),
        (r"\cos", "cos"),
        (r"\sin", "sin"),
        (r"\tan", "tan"),
        (r"\log", "log"),
        (r"\,", " "),
        (r"\;", " "),
    ] {
        s = s.replace(pat, rep);
    }

    s = unwrap_tex_command(&s, r"\hat", |inner| format!("{inner}\u{0302}"));
    s = unwrap_tex_command(&s, r"\bar", |inner| format!("{inner}\u{0304}"));
    s = unwrap_tex_command(&s, r"\mathbf", |inner| inner.to_owned());
    s = unwrap_tex_command(&s, r"\mathrm", |inner| inner.to_owned());
    s = unwrap_tex_command(&s, r"\text", |inner| inner.to_owned());

    // Convert `^{...}` and `^x` to superscripts cleanly when all chars map, else parenthesize.
    s = convert_braced_scripts(&s, '^', to_superscript);
    s = convert_braced_scripts(&s, '_', to_subscript);
    s
}

fn unwrap_tex_command(s: &str, cmd: &str, f: impl Fn(&str) -> String) -> String {
    let prefix = format!("{cmd}{{");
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

fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(pos) = tag.find(&needle) {
            let after = &tag[pos + needle.len()..];
            if let Some(end) = after.find(quote) {
                return Some(&after[..end]);
            }
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}

/// Render safe HTML blocks (`<figure>`, `<details>`, inline `<svg>`) via `egui_commonmark`'s `render_html_fn`.
pub fn render_html_block(
    ui: &mut egui::Ui,
    html: &str,
    doc_dir: Option<&Path>,
    cache: &mut CommonMarkCache,
    theme: Theme,
) {
    let trimmed = html.trim();
    if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
        return;
    }

    if trimmed.starts_with("<figure") {
        render_figure_html(ui, trimmed, doc_dir, theme);
        return;
    }

    if trimmed.starts_with("<details") {
        render_details_html(ui, trimmed, cache, theme);
        return;
    }

    if trimmed.starts_with("<svg") {
        render_svg_html(ui, trimmed);
        return;
    }

    ui.label(egui::RichText::new(trimmed).color(theme.muted));
}

fn render_figure_html(ui: &mut egui::Ui, html: &str, doc_dir: Option<&Path>, theme: Theme) {
    ui.vertical(|ui| {
        if let Some(img_start) = html.find("<img")
            && let Some(img_end) = html[img_start..].find('>')
        {
            let img_tag = &html[img_start..img_start + img_end + 1];
            if let Some(src) = extract_attr(img_tag, "src") {
                let uri = resolve_uri(src, doc_dir);
                let width = extract_attr(img_tag, "width").and_then(|w| w.parse::<f32>().ok());
                let mut image = egui::Image::from_uri(&uri).fit_to_original_size(1.0);
                if let Some(w) = width {
                    image = image.max_width(w);
                } else {
                    image = image.max_width(ui.available_width());
                }
                let resp = ui.add(image);
                if let Some(alt) = extract_attr(img_tag, "alt")
                    && !alt.is_empty()
                {
                    resp.on_hover_text(alt);
                }
            }
        }

        if let Some(cap_start) = html.find("<figcaption>")
            && let Some(cap_end) = html[cap_start + 12..].find("</figcaption>")
        {
            let raw_cap = &html[cap_start + 12..cap_start + 12 + cap_end];
            let clean = decode_html_entities(&replace_paired_tag(
                &replace_paired_tag(raw_cap, "<code>", "</code>", "", ""),
                "<em>",
                "</em>",
                "",
                "",
            ));
            ui.label(
                egui::RichText::new(clean.trim())
                    .italics()
                    .color(theme.muted),
            );
        }
    });
}

fn render_details_html(ui: &mut egui::Ui, html: &str, cache: &mut CommonMarkCache, theme: Theme) {
    let restored = html.replace("<!--mdpeek-blank-->", "");
    let summary = if let Some(s_start) = restored.find("<summary>")
        && let Some(s_end) = restored[s_start + 9..].find("</summary>")
    {
        restored[s_start + 9..s_start + 9 + s_end].trim()
    } else {
        "Details"
    };

    let after_summary = restored
        .find("</summary>")
        .map(|pos| &restored[pos + "</summary>".len()..])
        .unwrap_or(&restored);
    let body = after_summary
        .rsplit_once("</details>")
        .map(|(b, _)| b)
        .unwrap_or(after_summary)
        .trim();

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    restored.hash(&mut hasher);
    let salt = hasher.finish();

    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            egui::CollapsingHeader::new(egui::RichText::new(summary).strong().color(theme.text))
                .id_salt(salt)
                .default_open(false)
                .show(ui, |ui| {
                    if !body.is_empty() {
                        CommonMarkViewer::new().show(ui, cache, body);
                    }
                });
        });
}

fn render_svg_html(ui: &mut egui::Ui, svg: &str) {
    // resvg's default fontdb maps generic "monospace" to Courier New, which may be absent on Linux.
    let patched = svg
        .replace(
            "font-family=\"monospace\"",
            "font-family=\"Noto Sans Mono, DejaVu Sans Mono, Liberation Mono, monospace\"",
        )
        .replace(
            "font-family='monospace'",
            "font-family='Noto Sans Mono, DejaVu Sans Mono, Liberation Mono, monospace'",
        );
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    patched.hash(&mut hasher);
    let uri = format!("bytes://inline_svg_{:x}.svg", hasher.finish());
    let bytes: std::sync::Arc<[u8]> = patched.as_bytes().to_vec().into();
    ui.add(
        egui::Image::new(egui::ImageSource::Bytes {
            uri: uri.into(),
            bytes: egui::load::Bytes::Shared(bytes),
        })
        .fit_to_original_size(1.0)
        .max_width(ui.available_width()),
    );
}

#[derive(Clone)]
struct FlowNode {
    id: String,
    label: String,
    is_diamond: bool,
    layer: usize,
    row: usize,
}

#[derive(Clone)]
struct FlowEdge {
    from: String,
    to: String,
    label: Option<String>,
}

/// Render `mermaid` flowchart and sequence diagram blocks natively via `egui::Painter`.
pub fn render_mermaid_block(ui: &mut egui::Ui, src: &str, theme: Theme) {
    let trimmed = src.trim();
    let first = trimmed.lines().next().unwrap_or("").trim();

    if first.starts_with("flowchart") || first.starts_with("graph") {
        let top_down = first.contains("TD") || first.contains("TB");
        if let Some((nodes, edges)) = parse_mermaid_flowchart(trimmed) {
            paint_flowchart(ui, &nodes, &edges, top_down, theme);
            return;
        }
    } else if first.starts_with("sequenceDiagram")
        && let Some((participants, msgs)) = parse_mermaid_sequence(trimmed)
    {
        paint_sequence_diagram(ui, &participants, &msgs, theme);
        return;
    }

    // Graceful fallback if diagram type is unsupported.
    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.monospace(trimmed);
        });
}

fn parse_node_token(tok: &str) -> (String, Option<(String, bool)>) {
    let tok = tok.trim();
    for (open, close, diamond) in [('[', ']', false), ('{', '}', true), ('(', ')', false)] {
        if let Some(op) = tok.find(open)
            && tok.ends_with(close)
            && op > 0
        {
            let id = tok[..op].trim().to_owned();
            let label = tok[op + 1..tok.len() - 1].trim().to_owned();
            return (id, Some((label, diamond)));
        }
    }
    (tok.to_owned(), None)
}

fn parse_mermaid_flowchart(src: &str) -> Option<(Vec<FlowNode>, Vec<FlowEdge>)> {
    let mut order = Vec::<String>::new();
    let mut node_map: HashMap<String, FlowNode> = HashMap::new();
    let mut edges = Vec::new();

    for line in src.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if let Some(arrow_pos) = t.find("-->") {
            let left = t[..arrow_pos].trim();
            let mut right = t[arrow_pos + 3..].trim();
            let mut edge_label = None;
            if let Some(rest) = right.strip_prefix('|')
                && let Some(end_bar) = rest.find('|')
            {
                edge_label = Some(rest[..end_bar].trim().to_owned());
                right = rest[end_bar + 1..].trim();
            }

            let (from_id, from_meta) = parse_node_token(left);
            let (to_id, to_meta) = parse_node_token(right);
            for (id, meta) in [(&from_id, from_meta), (&to_id, to_meta)] {
                if !order.contains(id) {
                    order.push(id.clone());
                }
                let entry = node_map.entry(id.clone()).or_insert_with(|| FlowNode {
                    id: id.clone(),
                    label: id.clone(),
                    is_diamond: false,
                    layer: 0,
                    row: 0,
                });
                if let Some((lbl, diamond)) = meta {
                    entry.label = lbl;
                    entry.is_diamond = diamond;
                }
            }
            edges.push(FlowEdge {
                from: from_id,
                to: to_id,
                label: edge_label,
            });
        }
    }

    if order.is_empty() {
        return None;
    }

    // Simple longest-path layering for DAG flowcharts.
    for _ in 0..order.len() {
        for edge in &edges {
            let from_layer = node_map.get(&edge.from).map(|n| n.layer).unwrap_or(0);
            if let Some(target) = node_map.get_mut(&edge.to) {
                target.layer = target.layer.max(from_layer + 1);
            }
        }
    }

    let mut layer_counts: HashMap<usize, usize> = HashMap::new();
    let mut nodes = Vec::with_capacity(order.len());
    for id in order {
        if let Some(mut node) = node_map.remove(&id) {
            let count = layer_counts.entry(node.layer).or_insert(0);
            node.row = *count;
            *count += 1;
            nodes.push(node);
        }
    }
    Some((nodes, edges))
}

fn paint_flowchart(
    ui: &mut egui::Ui,
    nodes: &[FlowNode],
    edges: &[FlowEdge],
    top_down: bool,
    theme: Theme,
) {
    let max_layer = nodes.iter().map(|n| n.layer).max().unwrap_or(0) + 1;
    let max_row = nodes.iter().map(|n| n.row).max().unwrap_or(0) + 1;

    let box_w = 138.0_f32;
    let box_h = 40.0_f32;
    let gap_x = 104.0_f32;
    let gap_y = 26.0_f32;
    let pad = 20.0_f32;

    let content_w = if top_down {
        max_row as f32 * (box_w + 32.0) - 32.0 + pad * 2.0
    } else {
        max_layer as f32 * (box_w + gap_x) - gap_x + pad * 2.0
    };
    let content_h = if top_down {
        max_layer as f32 * (box_h + gap_y + 18.0) - gap_y + pad * 2.0
    } else {
        max_row as f32 * (box_h + gap_y) - gap_y + pad * 2.0
    };

    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(ui.next_auto_id())
                .show(ui, |ui| {
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(content_w.max(320.0), content_h.max(110.0)),
                        egui::Sense::hover(),
                    );
                    let painter = ui.painter_at(rect);

                    let mut rects: HashMap<&str, Rect> = HashMap::new();
                    for node in nodes {
                        let pos = if top_down {
                            Pos2::new(
                                rect.left() + pad + node.row as f32 * (box_w + 32.0),
                                rect.top() + pad + node.layer as f32 * (box_h + gap_y + 18.0),
                            )
                        } else {
                            Pos2::new(
                                rect.left() + pad + node.layer as f32 * (box_w + gap_x),
                                rect.top() + pad + node.row as f32 * (box_h + gap_y),
                            )
                        };
                        rects.insert(&node.id, Rect::from_min_size(pos, Vec2::new(box_w, box_h)));
                    }

                    let edge_stroke = Stroke::new(1.5, theme.muted);
                    let ui_family = FontFamily::Name("Ui".into());
                    let font = FontId::new(12.0, ui_family.clone());
                    for edge in edges {
                        if let (Some(&r_from), Some(&r_to)) =
                            (rects.get(edge.from.as_str()), rects.get(edge.to.as_str()))
                        {
                            let (p1, p2) = if top_down {
                                (r_from.center_bottom(), r_to.center_top())
                            } else {
                                (r_from.right_center(), r_to.left_center())
                            };
                            painter.line_segment([p1, p2], edge_stroke);
                            draw_arrow_head(&painter, p1, p2, theme.muted);
                            if let Some(lbl) = &edge.label {
                                let mid = Pos2::new((p1.x + p2.x) * 0.5, (p1.y + p2.y) * 0.5 - 8.0);
                                painter.text(
                                    mid,
                                    Align2::CENTER_CENTER,
                                    lbl,
                                    FontId::new(10.5, ui_family.clone()),
                                    theme.accent,
                                );
                            }
                        }
                    }

                    for node in nodes {
                        if let Some(&nrect) = rects.get(node.id.as_str()) {
                            let stroke_col = if node.is_diamond {
                                theme.accent
                            } else {
                                theme.border
                            };
                            painter.rect(
                                nrect,
                                CornerRadius::same(if node.is_diamond { 16 } else { 6 }),
                                theme.surface_alt,
                                Stroke::new(1.5, stroke_col),
                                StrokeKind::Inside,
                            );
                            painter.text(
                                nrect.center(),
                                Align2::CENTER_CENTER,
                                &node.label,
                                font.clone(),
                                theme.text,
                            );
                        }
                    }
                });
        });
}

#[derive(Clone)]
struct SeqMsg {
    from: String,
    to: String,
    text: String,
    dashed: bool,
}

fn parse_mermaid_sequence(src: &str) -> Option<(Vec<String>, Vec<SeqMsg>)> {
    let mut participants = Vec::<String>::new();
    let mut msgs = Vec::new();

    for line in src.lines().skip(1) {
        let t = line.trim();
        if t.is_empty() || t.starts_with("%%") {
            continue;
        }
        if let Some(p) = t.strip_prefix("participant ") {
            let name = p.trim().to_owned();
            if !name.is_empty() && !participants.contains(&name) {
                participants.push(name);
            }
            continue;
        }
        if let Some((lhs, msg_text)) = t.split_once(':') {
            let (arrow, dashed) = if lhs.contains("-->>") {
                ("-->>", true)
            } else if lhs.contains("->>") {
                ("->>", false)
            } else {
                continue;
            };
            if let Some((from, to)) = lhs.split_once(arrow) {
                let from = from.trim().to_owned();
                let to = to.trim().to_owned();
                for p in [&from, &to] {
                    if !participants.contains(p) {
                        participants.push(p.clone());
                    }
                }
                msgs.push(SeqMsg {
                    from,
                    to,
                    text: msg_text.trim().to_owned(),
                    dashed,
                });
            }
        }
    }

    if participants.is_empty() || msgs.is_empty() {
        None
    } else {
        Some((participants, msgs))
    }
}

fn paint_sequence_diagram(
    ui: &mut egui::Ui,
    participants: &[String],
    msgs: &[SeqMsg],
    theme: Theme,
) {
    let col_step = 175.0_f32;
    let box_w = 104.0_f32;
    let box_h = 30.0_f32;
    let row_step = 42.0_f32;
    let pad = 20.0_f32;

    let total_w = (participants.len() as f32 * col_step).max(360.0) + pad * 2.0;
    let total_h = pad * 2.0 + box_h + msgs.len() as f32 * row_step + 24.0;

    egui::Frame::new()
        .fill(theme.surface)
        .stroke(Stroke::new(1.0, theme.border))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::same(4))
        .show(ui, |ui| {
            egui::ScrollArea::horizontal()
                .id_salt(ui.next_auto_id())
                .show(ui, |ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(Vec2::new(total_w, total_h), egui::Sense::hover());
                    let painter = ui.painter_at(rect);

                    let mut col_x: HashMap<&str, f32> = HashMap::new();
                    for (idx, p) in participants.iter().enumerate() {
                        let cx = rect.left() + pad + box_w * 0.5 + idx as f32 * col_step;
                        col_x.insert(p.as_str(), cx);
                        let p_rect = Rect::from_center_size(
                            Pos2::new(cx, rect.top() + pad + box_h * 0.5),
                            Vec2::new(box_w, box_h),
                        );
                        painter.rect(
                            p_rect,
                            CornerRadius::same(5),
                            theme.surface_alt,
                            Stroke::new(1.2, theme.accent),
                            StrokeKind::Inside,
                        );
                        painter.text(
                            p_rect.center(),
                            Align2::CENTER_CENTER,
                            p,
                            FontId::new(12.0, FontFamily::Name("Ui".into())),
                            theme.text,
                        );
                        painter.line_segment(
                            [
                                Pos2::new(cx, p_rect.bottom()),
                                Pos2::new(cx, rect.bottom() - pad),
                            ],
                            Stroke::new(1.0, theme.border),
                        );
                    }

                    for (idx, msg) in msgs.iter().enumerate() {
                        if let (Some(&x1), Some(&x2)) =
                            (col_x.get(msg.from.as_str()), col_x.get(msg.to.as_str()))
                        {
                            let y = rect.top() + pad + box_h + 28.0 + idx as f32 * row_step;
                            let p1 = Pos2::new(x1, y);
                            let p2 = Pos2::new(x2, y);
                            let col = if msg.dashed {
                                theme.muted
                            } else {
                                theme.accent
                            };
                            painter.line_segment([p1, p2], Stroke::new(1.5, col));
                            draw_arrow_head(&painter, p1, p2, col);
                            painter.text(
                                Pos2::new((x1 + x2) * 0.5, y - 10.0),
                                Align2::CENTER_CENTER,
                                &msg.text,
                                FontId::new(11.0, FontFamily::Name("Ui".into())),
                                theme.text,
                            );
                        }
                    }
                });
        });
}

fn draw_arrow_head(painter: &egui::Painter, from: Pos2, to: Pos2, color: Color32) {
    let dir = (to - from).normalized();
    if dir == Vec2::ZERO {
        return;
    }
    let perp = Vec2::new(-dir.y, dir.x);
    let tip = to;
    let left = tip - dir * 7.0 + perp * 4.0;
    let right = tip - dir * 7.0 - perp * 4.0;
    painter.line_segment([left, tip], Stroke::new(1.5, color));
    painter.line_segment([right, tip], Stroke::new(1.5, color));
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
    fn parses_mermaid_flowchart_and_sequence() {
        let fc = "flowchart LR\nA[Start] --> B{Check}\nB -->|Yes| C[Done]";
        let (nodes, edges) = parse_mermaid_flowchart(fc).expect("flowchart parses");
        assert_eq!(nodes.len(), 3);
        assert_eq!(edges.len(), 2);

        let seq = "sequenceDiagram\nUser->>Viewer: Open\nViewer-->>User: Show";
        let (parts, msgs) = parse_mermaid_sequence(seq).expect("sequence parses");
        assert_eq!(parts.len(), 2);
        assert_eq!(msgs.len(), 2);
    }
}

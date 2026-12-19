//! Safe HTML block renderers (`<figure>`, `<details>`, and inline `<svg>`) for mdpeek.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use eframe::egui::{self, Color32, CornerRadius, Stroke};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::mermaid::render_mermaid_block;
use super::preprocess::resolve_uri;
use crate::themes::Theme;

const MAX_DETAILS_DEPTH: usize = 4;

/// Cached patched inline `<svg>` payloads keyed by raw SVG hash to avoid per-frame allocations.
pub type InlineSvgCache = HashMap<u64, (String, egui::load::Bytes)>;

/// Rendering options shared by HTML block renderers (`<figure>`, `<details>`, inline `<svg>`).
#[derive(Clone)]
pub struct HtmlRenderContext {
    pub doc_dir: Option<PathBuf>,
    pub theme: Theme,
    pub zoom_factor: f32,
    pub svg_cache: Rc<RefCell<InlineSvgCache>>,
    pub highlight_bg: Option<Color32>,
}

pub(super) fn extract_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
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

pub(super) fn replace_paired_tag(
    s: &str,
    open: &str,
    close: &str,
    pre: &str,
    post: &str,
) -> String {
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

pub(super) fn rewrite_html_img_srcs(
    html: &str,
    doc_dir: Option<&Path>,
    active_data_svgs: &mut HashSet<String>,
) -> String {
    let mut out = String::with_capacity(html.len());
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut copy_from = 0;

    while i + 5 <= bytes.len() {
        if bytes[i..].starts_with(b"src")
            && (i == 0
                || !(bytes[i - 1].is_ascii_alphanumeric()
                    || bytes[i - 1] == b'-'
                    || bytes[i - 1] == b'_'))
        {
            let mut j = i + 3;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let quote = bytes[j];
                    let val_start = j + 1;
                    if let Some(rel_end) = html[val_start..].find(quote as char) {
                        let val_end = val_start + rel_end;
                        let src = &html[val_start..val_end];
                        let resolved = resolve_uri(src, doc_dir);
                        if resolved.starts_with("mdpeek-data://") {
                            active_data_svgs.insert(resolved.clone());
                        }
                        out.push_str(&html[copy_from..val_start]);
                        out.push_str(&resolved);
                        copy_from = val_end;
                        i = val_end + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    out.push_str(&html[copy_from..]);
    out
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
    cache: &mut CommonMarkCache,
    ctx: &HtmlRenderContext,
) {
    render_html_block_depth(ui, html, Some(cache), ctx, 0);
}

fn render_html_block_depth(
    ui: &mut egui::Ui,
    html: &str,
    cache: Option<&mut CommonMarkCache>,
    ctx: &HtmlRenderContext,
    depth: usize,
) {
    let trimmed = html.trim();
    if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
        return;
    }

    if trimmed.starts_with("<figure") {
        render_figure_html(
            ui,
            trimmed,
            ctx.doc_dir.as_deref(),
            ctx.theme,
            ctx.zoom_factor,
        );
        return;
    }

    if trimmed.starts_with("<details")
        && depth < MAX_DETAILS_DEPTH
        && let Some(cache) = cache
    {
        render_details_html(ui, trimmed, cache, ctx, depth);
        return;
    }

    if trimmed.starts_with("<svg") {
        render_svg_html(ui, trimmed, ctx.zoom_factor, &ctx.svg_cache);
        return;
    }

    ui.label(egui::RichText::new(trimmed).color(ctx.theme.muted));
}

fn render_figure_html(
    ui: &mut egui::Ui,
    html: &str,
    doc_dir: Option<&Path>,
    theme: Theme,
    zoom_factor: f32,
) {
    let scale = zoom_factor.clamp(0.5, 3.0);
    ui.vertical(|ui| {
        if let Some(img_start) = html.find("<img")
            && let Some(img_end) = html[img_start..].find('>')
        {
            let img_tag = &html[img_start..img_start + img_end + 1];
            if let Some(src) = extract_attr(img_tag, "src") {
                let uri = resolve_uri(src, doc_dir);
                let width = extract_attr(img_tag, "width").and_then(|w| w.parse::<f32>().ok());
                let mut image = egui::Image::from_uri(&uri).fit_to_original_size(scale);
                let max_w = width.map_or(ui.available_width(), |w| {
                    (w * scale).min(ui.available_width())
                });
                image = image.max_width(max_w);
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

fn dedent_block(text: &str) -> String {
    let min_indent = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    text.lines()
        .map(|l| {
            if l.len() >= min_indent {
                &l[min_indent..]
            } else {
                l.trim_start()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn render_details_html(
    ui: &mut egui::Ui,
    html: &str,
    cache: &mut CommonMarkCache,
    ctx: &HtmlRenderContext,
    depth: usize,
) {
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
    let raw_body = after_summary
        .rsplit_once("</details>")
        .map(|(b, _)| b)
        .unwrap_or(after_summary)
        .trim();
    let body = dedent_block(raw_body);

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    restored.hash(&mut hasher);
    let salt = hasher.finish();
    let theme = ctx.theme;
    let zoom = ctx.zoom_factor;
    let child_ctx = ctx.clone();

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
                        let nested_cache: Rc<RefCell<Option<CommonMarkCache>>> =
                            Rc::new(RefCell::new(None));
                        let html_cb = move |ui: &mut egui::Ui, nested_html: &str| {
                            let nested_trim = nested_html.trim();
                            if nested_trim.starts_with("<details") && depth + 1 < MAX_DETAILS_DEPTH
                            {
                                let mut nc = nested_cache.borrow_mut();
                                let nc_mut = nc.get_or_insert_with(CommonMarkCache::default);
                                render_html_block_depth(
                                    ui,
                                    nested_html,
                                    Some(nc_mut),
                                    &child_ctx,
                                    depth + 1,
                                );
                            } else {
                                render_html_block_depth(
                                    ui,
                                    nested_html,
                                    None,
                                    &child_ctx,
                                    depth + 1,
                                );
                            }
                        };
                        let mermaid_cb = move |ui: &mut egui::Ui, code: String| {
                            render_mermaid_block(ui, &code, theme, zoom);
                        };
                        let mut viewer = CommonMarkViewer::new()
                            .syntax_theme_dark("base16-eighties.dark")
                            .syntax_theme_light("InspiredGitHub")
                            .enable_scroll_to_heading(true)
                            .render_html_fn(Some(&html_cb))
                            .render_codeblock_fn("mermaid", Some(&mermaid_cb));
                        if let Some(hl_bg) = ctx.highlight_bg {
                            viewer = viewer
                                .search_match_color(hl_bg)
                                .search_active_match_color(hl_bg);
                        }
                        viewer.show(ui, cache, &body);
                    }
                });
        });
}

fn render_svg_html(
    ui: &mut egui::Ui,
    svg: &str,
    zoom_factor: f32,
    svg_cache: &RefCell<InlineSvgCache>,
) {
    let mut raw_hasher = std::collections::hash_map::DefaultHasher::new();
    svg.hash(&mut raw_hasher);
    let key = raw_hasher.finish();

    let (uri, bytes) = {
        let existing = svg_cache.borrow().get(&key).cloned();
        if let Some(hit) = existing {
            hit
        } else {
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
            let uri = format!("bytes://inline_svg_{key:x}.svg");
            let bytes = egui::load::Bytes::Shared(patched.into_bytes().into());
            svg_cache
                .borrow_mut()
                .insert(key, (uri.clone(), bytes.clone()));
            (uri, bytes)
        }
    };

    let scale = zoom_factor.clamp(0.5, 3.0);
    ui.add(
        egui::Image::new(egui::ImageSource::Bytes {
            uri: uri.into(),
            bytes,
        })
        .fit_to_original_size(scale)
        .max_width(ui.available_width()),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_double_and_single_quoted_srcs_and_tracks_svg() {
        let mut active = HashSet::new();
        let html = r#"<figure><img data-src="ignore.png" src='data:image/svg+xml;utf8,<svg></svg>' /><img src = "./pic.png" /></figure>"#;
        let out = rewrite_html_img_srcs(html, Some(Path::new("/tmp/docs")), &mut active);
        assert!(out.contains("data-src=\"ignore.png\""));
        assert!(out.contains("src='mdpeek-data://svg_"));
        assert!(out.contains("src = \"file:///tmp/docs/pic.png\""));
        assert_eq!(active.len(), 1);
    }
}

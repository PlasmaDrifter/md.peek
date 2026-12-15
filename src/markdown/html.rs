//! Safe HTML block renderers (`<figure>`, `<details>`, and inline `<svg>`) for mdpeek.

use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::Arc;

use eframe::egui::{self, CornerRadius, Stroke};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};

use super::preprocess::resolve_uri;
use crate::themes::Theme;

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

pub(super) fn rewrite_html_img_srcs(html: &str, doc_dir: Option<&Path>) -> String {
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
    let raw_body = after_summary
        .rsplit_once("</details>")
        .map(|(b, _)| b)
        .unwrap_or(after_summary)
        .trim();
    let body = dedent_block(raw_body);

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
                        CommonMarkViewer::new()
                            .syntax_theme_dark("base16-eighties.dark")
                            .syntax_theme_light("InspiredGitHub")
                            .enable_scroll_to_heading(true)
                            .show(ui, cache, &body);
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
    let bytes: Arc<[u8]> = patched.as_bytes().to_vec().into();
    ui.add(
        egui::Image::new(egui::ImageSource::Bytes {
            uri: uri.into(),
            bytes: egui::load::Bytes::Shared(bytes),
        })
        .fit_to_original_size(1.0)
        .max_width(ui.available_width()),
    );
}

//! Markdown preprocessing, inline SVG data-URI loading, HTML block rendering, and Mermaid diagrams.

mod html;
mod mermaid;
mod preprocess;
mod sync;

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui;
use eframe::egui::load::{
    Bytes, BytesLoadResult, BytesLoader, BytesPoll, ImageLoadResult, ImageLoader, LoadError,
    SizeHint,
};
use egui_extras::loaders::svg_loader::SvgLoader;

pub use html::{HtmlRenderContext, InlineSvgCache, render_html_block};
pub use mermaid::render_mermaid_block;
pub use preprocess::preprocess_markdown_tracked;
pub use sync::{
    char_range_to_byte_range, map_editor_selection_to_rendered, map_reader_selection_to_editor,
};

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

    fn forget(&self, uri: &str) {
        if let Ok(mut guard) = data_svg_store().lock() {
            guard.remove(uri);
        }
    }

    fn forget_all(&self) {
        if let Ok(mut guard) = data_svg_store().lock() {
            guard.clear();
        }
    }

    fn byte_size(&self) -> usize {
        data_svg_store()
            .lock()
            .map(|guard| guard.values().map(|b| b.len()).sum())
            .unwrap_or(0)
    }
}

/// Register the `mdpeek-data://*.svg` loader and a lazy `SvgLoader` wrapper so
/// `egui_extras::install_image_loaders` avoids eagerly scanning every system font on startup.
pub fn install_data_svg_loader(ctx: &egui::Context) {
    if !ctx.is_loader_installed(LazySvgLoader::ID) {
        ctx.add_image_loader(Arc::new(LazySvgLoader::default()));
    }
    if !ctx.is_loader_installed(DataSvgBytesLoader::ID) {
        ctx.add_bytes_loader(Arc::new(DataSvgBytesLoader));
    }
}

#[derive(Default)]
struct LazySvgLoader {
    inner: OnceLock<SvgLoader>,
}

impl LazySvgLoader {
    const ID: &'static str = SvgLoader::ID;
}

impl ImageLoader for LazySvgLoader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &egui::Context, uri: &str, size_hint: SizeHint) -> ImageLoadResult {
        if !egui::load::has_extension(uri, "svg") {
            return Err(LoadError::NotSupported);
        }
        self.inner
            .get_or_init(SvgLoader::default)
            .load(ctx, uri, size_hint)
    }

    fn forget(&self, uri: &str) {
        if let Some(inner) = self.inner.get() {
            inner.forget(uri);
        }
    }

    fn forget_all(&self) {
        if let Some(inner) = self.inner.get() {
            inner.forget_all();
        }
    }

    fn byte_size(&self) -> usize {
        self.inner.get().map_or(0, ImageLoader::byte_size)
    }

    fn end_pass(&self, pass_index: u64) {
        if let Some(inner) = self.inner.get() {
            inner.end_pass(pass_index);
        }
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

pub(crate) fn register_data_svg(payload: &str) -> String {
    let decoded = decode_percent_utf8(payload);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    decoded.hash(&mut hasher);
    let uri = format!("mdpeek-data://svg_{:x}.svg", hasher.finish());
    if let Ok(mut guard) = data_svg_store().lock() {
        guard.insert(uri.clone(), Arc::from(decoded));
    }
    uri
}

/// Retain only SVG payloads referenced by the current document to prevent unbounded cache growth.
pub fn prune_data_svgs(active: &HashSet<String>) {
    if let Ok(mut guard) = data_svg_store().lock() {
        guard.retain(|k, _| active.contains(k));
    }
}

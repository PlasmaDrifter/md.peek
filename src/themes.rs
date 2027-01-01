//! Built-in color themes, system font loading, and typography presets for mdpeek.

use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::style::CodeVisuals;
use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, Stroke, Vec2, Visuals,
};

use crate::settings::FontStyle;

pub const MIN_EFFECTIVE_FONT_SIZE: f32 = 8.0;
pub const MAX_EFFECTIVE_FONT_SIZE: f32 = 72.0;

/// Compute clamped document/editor font size from base font size and zoom factor.
pub fn effective_font_size(font_size: f32, zoom_factor: f32) -> f32 {
    (font_size * zoom_factor).clamp(MIN_EFFECTIVE_FONT_SIZE, MAX_EFFECTIVE_FONT_SIZE)
}

/// Color palette for the native UI and rendered Markdown.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub key: &'static str,
    pub label: &'static str,
    pub is_dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub surface_alt: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub border: Color32,
    pub accent: Color32,
    pub selection: Color32,
}

fn blend_rgb(base: Color32, accent: Color32, factor: f32) -> Color32 {
    let inv = 1.0 - factor;
    let r = (f32::from(base.r()) * inv + f32::from(accent.r()) * factor).round() as u8;
    let g = (f32::from(base.g()) * inv + f32::from(accent.g()) * factor).round() as u8;
    let b = (f32::from(base.b()) * inv + f32::from(accent.b()) * factor).round() as u8;
    Color32::from_rgb(r, g, b)
}

fn srgb_luminance(c: Color32) -> f32 {
    fn channel(v: u8) -> f32 {
        let s = f32::from(v) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    }
    0.2126 * channel(c.r()) + 0.7152 * channel(c.g()) + 0.0722 * channel(c.b())
}

fn wcag_contrast(a: Color32, b: Color32) -> f32 {
    let la = srgb_luminance(a);
    let lb = srgb_luminance(b);
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

impl Theme {
    /// Minimum readable contrast ratio preserved when deriving highlight backgrounds.
    fn min_highlight_contrast(self, base: Color32) -> f32 {
        (wcag_contrast(self.text, base) * 0.78).clamp(3.0, 4.5)
    }

    /// Background color for cross-pane selection highlights in Split mode, tuned per theme
    /// to stand apart from surrounding panels while preserving legible text contrast.
    pub fn cross_highlight_bg(self, base: Color32) -> Color32 {
        let min_contrast = self.min_highlight_contrast(base);
        let tint = if self.is_dark && srgb_luminance(self.accent) > 0.20 {
            blend_rgb(self.accent, Color32::BLACK, 0.28)
        } else {
            self.accent
        };
        let mut factor = if self.is_dark { 0.50_f32 } else { 0.36_f32 };
        while factor >= 0.12 {
            let candidate = blend_rgb(base, tint, factor);
            if wcag_contrast(self.text, candidate) >= min_contrast {
                return candidate;
            }
            factor -= 0.04;
        }
        blend_rgb(base, tint, 0.12)
    }

    /// Background color pair `(passive_match, active_match)` for in-document search,
    /// tuned per theme to distinguish the active match while keeping text legible.
    pub fn search_match_colors(self, base: Color32) -> (Color32, Color32) {
        let passive = self.cross_highlight_bg(base);
        let active_tint = if self.is_dark {
            Color32::from_rgb(0xd9, 0x77, 0x06)
        } else {
            Color32::from_rgb(0xf5, 0x9e, 0x0b)
        };
        let min_contrast = self.min_highlight_contrast(base);
        let mut factor = if self.is_dark { 0.62_f32 } else { 0.48_f32 };
        while factor >= 0.24 {
            let candidate = blend_rgb(base, active_tint, factor);
            if wcag_contrast(self.text, candidate) >= min_contrast {
                return (passive, candidate);
            }
            factor -= 0.04;
        }
        (passive, blend_rgb(base, active_tint, 0.24))
    }

    /// Convert this theme into an `egui::Visuals` configuration.
    pub fn to_visuals(self) -> Visuals {
        let mut visuals = if self.is_dark {
            Visuals::dark()
        } else {
            Visuals::light()
        };

        visuals.dark_mode = self.is_dark;
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.surface;
        visuals.faint_bg_color = self.surface;
        visuals.extreme_bg_color = self.surface;
        visuals.hyperlink_color = self.accent;
        visuals.weak_text_color = Some(self.muted);
        visuals.text_options.font_hinting = true;

        visuals.code = CodeVisuals {
            bg_color: self.surface_alt,
            stroke: Stroke::NONE,
            text_color: Some(self.text),
            corner_radius: CornerRadius::same(4),
            ..visuals.code
        };

        // egui_commonmark uses `strong_text_color()` (active.fg_stroke) for headings,
        // bold text, and list markers. Keep it slightly higher contrast than body text
        // so **bold** stands out without turning list markers accent-colored.
        let strong_color = if self.is_dark {
            Color32::from_rgb(0xf8, 0xfa, 0xfc)
        } else {
            Color32::from_rgb(0x0b, 0x0e, 0x14)
        };

        visuals.selection.bg_fill = self.selection;
        // Button::CLASS_SELECTED paints text using selection.stroke.color, so use high-contrast
        // primary text color rather than accent color on top of selection.bg_fill.
        visuals.selection.stroke = Stroke::new(1.0, strong_color);

        visuals.widgets.noninteractive.bg_fill = self.surface;
        visuals.widgets.noninteractive.weak_bg_fill = self.surface;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);

        visuals.widgets.inactive.bg_fill = self.surface_alt;
        visuals.widgets.inactive.weak_bg_fill = self.surface_alt;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, self.border);
        visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, self.text);

        visuals.widgets.hovered.bg_fill = self.surface_alt;
        visuals.widgets.hovered.weak_bg_fill = self.surface_alt;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.hovered.fg_stroke = Stroke::new(1.5, strong_color);

        visuals.widgets.active.bg_fill = self.surface_alt;
        visuals.widgets.active.weak_bg_fill = self.surface_alt;
        visuals.widgets.active.bg_stroke = Stroke::new(1.5, self.accent);
        visuals.widgets.active.fg_stroke = Stroke::new(1.5, strong_color);

        visuals.widgets.open.bg_fill = self.surface_alt;
        visuals.widgets.open.weak_bg_fill = self.surface_alt;
        visuals.widgets.open.bg_stroke = Stroke::new(1.0, self.accent);
        visuals.widgets.open.fg_stroke = Stroke::new(1.5, strong_color);

        visuals.window_stroke = Stroke::new(1.0, self.border);
        visuals
    }
}

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied_const(r, g, b, a)
}

/// All built-in themes.
pub const THEMES: &[Theme] = &[
    Theme {
        key: "dark",
        label: "Dark",
        is_dark: true,
        bg: rgb(0x14, 0x16, 0x1a),
        surface: rgb(0x1c, 0x20, 0x26),
        surface_alt: rgb(0x23, 0x28, 0x30),
        text: rgb(0xe6, 0xe9, 0xef),
        muted: rgb(0x9a, 0xa4, 0xb2),
        border: rgb(0x2c, 0x32, 0x3c),
        accent: rgb(0x6c, 0xb6, 0xff),
        selection: rgba(0x30, 0x52, 0x73, 0x90),
    },
    Theme {
        key: "midnight",
        label: "Midnight",
        is_dark: true,
        bg: rgb(0x0a, 0x0b, 0x0e),
        surface: rgb(0x12, 0x14, 0x1a),
        surface_alt: rgb(0x1a, 0x1d, 0x26),
        text: rgb(0xe4, 0xe7, 0xec),
        muted: rgb(0x8b, 0x93, 0xa5),
        border: rgb(0x22, 0x26, 0x32),
        accent: rgb(0x7a, 0xa2, 0xf7),
        selection: rgba(0x36, 0x48, 0x70, 0x90),
    },
    Theme {
        key: "nord",
        label: "Nord",
        is_dark: true,
        bg: rgb(0x2e, 0x34, 0x40),
        surface: rgb(0x3b, 0x42, 0x52),
        surface_alt: rgb(0x43, 0x4c, 0x5e),
        text: rgb(0xec, 0xef, 0xf4),
        muted: rgb(0xd8, 0xde, 0xe9),
        border: rgb(0x4c, 0x56, 0x6a),
        accent: rgb(0x88, 0xc0, 0xd0),
        selection: rgba(0x40, 0x60, 0x68, 0x90),
    },
    Theme {
        key: "dracula",
        label: "Dracula",
        is_dark: true,
        bg: rgb(0x28, 0x2a, 0x36),
        surface: rgb(0x31, 0x34, 0x42),
        surface_alt: rgb(0x3b, 0x3f, 0x51),
        text: rgb(0xf8, 0xf8, 0xf2),
        muted: rgb(0xbd, 0x93, 0xf9),
        border: rgb(0x44, 0x47, 0x5a),
        accent: rgb(0x8b, 0xe9, 0xfd),
        selection: rgba(0x52, 0x40, 0x70, 0x90),
    },
    Theme {
        key: "tokyo_night",
        label: "Tokyo Night",
        is_dark: true,
        bg: rgb(0x1a, 0x1b, 0x26),
        surface: rgb(0x22, 0x24, 0x36),
        surface_alt: rgb(0x29, 0x2e, 0x42),
        text: rgb(0xc0, 0xca, 0xf5),
        muted: rgb(0x73, 0x7a, 0xa2),
        border: rgb(0x3b, 0x42, 0x61),
        accent: rgb(0x7a, 0xa2, 0xf7),
        selection: rgba(0x38, 0x4b, 0x73, 0x90),
    },
    Theme {
        key: "catppuccin_mocha",
        label: "Catppuccin Mocha",
        is_dark: true,
        bg: rgb(0x1e, 0x1e, 0x2e),
        surface: rgb(0x26, 0x26, 0x37),
        surface_alt: rgb(0x31, 0x32, 0x44),
        text: rgb(0xcd, 0xd6, 0xf4),
        muted: rgb(0xa6, 0xad, 0xc8),
        border: rgb(0x45, 0x47, 0x5a),
        accent: rgb(0x89, 0xb4, 0xfa),
        selection: rgba(0x40, 0x54, 0x78, 0x90),
    },
    Theme {
        key: "gruvbox_dark",
        label: "Gruvbox Dark",
        is_dark: true,
        bg: rgb(0x1d, 0x20, 0x21),
        surface: rgb(0x28, 0x28, 0x28),
        surface_alt: rgb(0x32, 0x30, 0x2f),
        text: rgb(0xeb, 0xdb, 0xb2),
        muted: rgb(0xa8, 0x99, 0x84),
        border: rgb(0x3c, 0x38, 0x36),
        accent: rgb(0xfe, 0x80, 0x19),
        selection: rgba(0x70, 0x3a, 0x12, 0x90),
    },
    Theme {
        key: "solarized_dark",
        label: "Solarized Dark",
        is_dark: true,
        bg: rgb(0x00, 0x2b, 0x36),
        surface: rgb(0x07, 0x36, 0x42),
        surface_alt: rgb(0x0d, 0x43, 0x52),
        text: rgb(0x93, 0xa1, 0xa1),
        muted: rgb(0x65, 0x7b, 0x83),
        border: rgb(0x17, 0x4c, 0x5a),
        accent: rgb(0x26, 0x8b, 0xd2),
        selection: rgba(0x16, 0x50, 0x76, 0x90),
    },
    Theme {
        key: "light",
        label: "Light",
        is_dark: false,
        bg: rgb(0xfc, 0xfc, 0xfd),
        surface: rgb(0xf3, 0xf4, 0xf6),
        surface_alt: rgb(0xea, 0xec, 0xf0),
        text: rgb(0x1f, 0x23, 0x28),
        muted: rgb(0x59, 0x63, 0x6e),
        border: rgb(0xd0, 0xd7, 0xde),
        accent: rgb(0x09, 0x69, 0xda),
        selection: rgba(0x68, 0xa2, 0xe8, 0x60),
    },
    Theme {
        key: "sepia",
        label: "Sepia",
        is_dark: false,
        bg: rgb(0xf5, 0xef, 0xe2),
        surface: rgb(0xeb, 0xe3, 0xd1),
        surface_alt: rgb(0xe3, 0xd8, 0xc2),
        text: rgb(0x3b, 0x2f, 0x23),
        muted: rgb(0x6e, 0x5c, 0x49),
        border: rgb(0xd2, 0xc4, 0xaa),
        accent: rgb(0x8c, 0x4a, 0x1c),
        selection: rgba(0xb4, 0x8a, 0x64, 0x60),
    },
];

/// Look up a theme by key, falling back to `dark`.
pub fn get_theme(key: &str) -> &'static Theme {
    THEMES.iter().find(|t| t.key == key).unwrap_or(&THEMES[0])
}

/// Return the next theme key after `current_key`.
pub fn next_theme_key(current_key: &str) -> &'static str {
    let idx = THEMES
        .iter()
        .position(|t| t.key == current_key)
        .unwrap_or(0);
    THEMES[(idx + 1) % THEMES.len()].key
}

fn find_sfnt_table(data: &[u8], tag: &[u8; 4]) -> Option<(usize, usize)> {
    if data.len() < 12 {
        return None;
    }
    let num_tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    let dir_end = 12 + num_tables * 16;
    if data.len() < dir_end {
        return None;
    }
    for i in 0..num_tables {
        let entry = 12 + i * 16;
        if &data[entry..entry + 4] == tag {
            let offset = u32::from_be_bytes([
                data[entry + 8],
                data[entry + 9],
                data[entry + 10],
                data[entry + 11],
            ]) as usize;
            let len = u32::from_be_bytes([
                data[entry + 12],
                data[entry + 13],
                data[entry + 14],
                data[entry + 15],
            ]) as usize;
            if offset.checked_add(len).is_some_and(|end| end <= data.len()) {
                return Some((offset, len));
            }
        }
    }
    None
}

fn read_i16_be(data: &[u8], offset: usize) -> Option<i16> {
    data.get(offset..offset + 2)
        .map(|b| i16::from_be_bytes([b[0], b[1]]))
}

fn read_u16_be(data: &[u8], offset: usize) -> Option<u16> {
    data.get(offset..offset + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
}

fn write_i16_be(data: &mut [u8], offset: usize, value: i16) {
    if let Some(slot) = data.get_mut(offset..offset + 2) {
        slot.copy_from_slice(&value.to_be_bytes());
    }
}

fn adjust_vertical_metrics(
    data: &mut [u8],
    asc_off: usize,
    desc_off: usize,
    gap_off: usize,
    target_total: i32,
) {
    let Some(asc) = read_i16_be(data, asc_off) else {
        return;
    };
    let Some(desc) = read_i16_be(data, desc_off) else {
        return;
    };
    let current = i32::from(asc) - i32::from(desc);
    let extra = (target_total - current).max(0);
    let top_pad = extra / 2;
    let bot_pad = extra - top_pad;
    let new_asc = (i32::from(asc) + top_pad).min(i32::from(i16::MAX)) as i16;
    let new_desc = (i32::from(desc) - bot_pad).max(i32::from(i16::MIN)) as i16;
    write_i16_be(data, asc_off, new_asc);
    write_i16_be(data, desc_off, new_desc);
    write_i16_be(data, gap_off, 0);
}

/// Adjust SFNT vertical metrics in memory so epaint renders text at `target_ratio`
/// (e.g. `1.62` matching CSS `line-height`), splitting extra space symmetrically
/// between ascender and descender so centered markers (bullets, numbers) align.
pub fn apply_line_height_to_ttf(data: &mut [u8], target_ratio: f32) {
    let Some((head_off, head_len)) = find_sfnt_table(data, b"head") else {
        return;
    };
    if head_len < 20 {
        return;
    }
    let Some(units_per_em) = read_u16_be(data, head_off + 18) else {
        return;
    };
    if units_per_em == 0 {
        return;
    }
    let target_total = (f32::from(units_per_em) * target_ratio).round() as i32;

    if let Some((os2_off, os2_len)) = find_sfnt_table(data, b"OS/2")
        && os2_len >= 74
        && read_u16_be(data, os2_off + 62).is_some_and(|fs_sel| (fs_sel & 0x0080) != 0)
    {
        adjust_vertical_metrics(data, os2_off + 68, os2_off + 70, os2_off + 72, target_total);
    }

    if let Some((hhea_off, hhea_len)) = find_sfnt_table(data, b"hhea")
        && hhea_len >= 10
    {
        adjust_vertical_metrics(data, hhea_off + 4, hhea_off + 6, hhea_off + 8, target_total);
    }
}

/// Load a system font cleanly by checking common distro paths first to avoid slow `fc-match`
/// subprocesses on startup, falling back to `fc-match` only when none match.
fn resolve_system_font(pattern: &str, fast_paths: &[&str]) -> Option<Vec<u8>> {
    for path in fast_paths {
        if let Ok(bytes) = fs::read(path) {
            return Some(bytes);
        }
    }
    if let Ok(output) = Command::new("fc-match")
        .args(["-f", "%{file}", pattern])
        .output()
        && output.status.success()
    {
        let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if !path.is_empty()
            && let Ok(bytes) = fs::read(&path)
        {
            return Some(bytes);
        }
    }
    None
}

fn register_named_family(
    fonts: &mut FontDefinitions,
    font_key: &str,
    family_name: &str,
    bytes: Vec<u8>,
) {
    fonts
        .font_data
        .insert(font_key.to_owned(), Arc::new(FontData::from_owned(bytes)));
    let mut chain = vec![font_key.to_owned()];
    if let Some(prop) = fonts.families.get(&FontFamily::Proportional) {
        chain.extend(prop.iter().cloned());
    }
    fonts
        .families
        .insert(FontFamily::Name(family_name.into()), chain);
}

/// Remove redundant bundled fonts (`Ubuntu-Light`, `Hack`, `NotoEmoji-Regular`) once matching
/// system fonts are loaded, keeping `egui-icons` and `emoji-icon-font` for UI/copy glyphs.
fn drop_unused_builtins(fonts: &mut FontDefinitions, names: &[&str]) {
    for &name in names {
        fonts.font_data.remove(name);
    }
    for chain in fonts.families.values_mut() {
        chain.retain(|entry| !names.contains(&entry.as_str()));
    }
}

static SERIF_FONT_TRIED: AtomicBool = AtomicBool::new(false);
static SERIF_FONT_LOADED: AtomicBool = AtomicBool::new(false);

fn base_fonts_cache() -> &'static Mutex<Option<FontDefinitions>> {
    static CACHE: OnceLock<Mutex<Option<FontDefinitions>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn load_serif_into_definitions(fonts: &mut FontDefinitions) -> bool {
    SERIF_FONT_TRIED.store(true, Ordering::Relaxed);
    if let Some(mut bytes) = resolve_system_font(
        "serif",
        &[
            "/usr/share/fonts/google-noto/NotoSerif-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSerif-Regular.ttf",
            "/usr/share/fonts/noto/NotoSerif-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSerif.ttf",
        ],
    ) {
        apply_line_height_to_ttf(&mut bytes, 1.62);
        register_named_family(fonts, "sys_serif", "Serif", bytes);
        SERIF_FONT_LOADED.store(true, Ordering::Relaxed);
        true
    } else {
        SERIF_FONT_LOADED.store(false, Ordering::Relaxed);
        false
    }
}

fn lazy_load_serif_font(ctx: &egui::Context) {
    let cached = base_fonts_cache().lock().ok().and_then(|g| g.clone());
    let Some(mut fonts) = cached else {
        return;
    };
    if load_serif_into_definitions(&mut fonts) {
        if let Ok(mut guard) = base_fonts_cache().lock() {
            *guard = Some(fonts.clone());
        }
        ctx.set_fonts(fonts);
    }
}

/// Install crisp system sans, bold heading, monospace, and (when active) serif fonts into `egui`.
pub fn install_system_fonts(ctx: &egui::Context, font_style: FontStyle) {
    let mut fonts = FontDefinitions::default();
    let mut loaded_sans = false;
    let mut loaded_mono = false;

    if let Some(bytes) = resolve_system_font(
        "sans",
        &[
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
        ],
    ) {
        loaded_sans = true;
        let ui_bytes = bytes.clone();
        let mut body_bytes = bytes;
        apply_line_height_to_ttf(&mut body_bytes, 1.62);
        fonts.font_data.insert(
            "sys_sans".to_owned(),
            Arc::new(FontData::from_owned(body_bytes)),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "sys_sans".to_owned());

        // Register UI font after Proportional fallbacks (sans emoji icons) so buttons keep normal line height.
        register_named_family(&mut fonts, "sys_ui", "Ui", ui_bytes);
    } else if let Some(prop) = fonts.families.get(&FontFamily::Proportional).cloned() {
        fonts.families.insert(FontFamily::Name("Ui".into()), prop);
    }

    if let Some(mut bytes) = resolve_system_font(
        "sans:bold",
        &[
            "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        ],
    ) {
        apply_line_height_to_ttf(&mut bytes, 1.45);
        register_named_family(&mut fonts, "sys_heading", "Heading", bytes);
    }

    if font_style == FontStyle::Serif {
        load_serif_into_definitions(&mut fonts);
    } else {
        SERIF_FONT_TRIED.store(false, Ordering::Relaxed);
        SERIF_FONT_LOADED.store(false, Ordering::Relaxed);
    }

    if let Some(mut bytes) = resolve_system_font(
        "monospace",
        &[
            "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
            "/usr/share/fonts/TTF/JetBrainsMono-Regular.ttf",
        ],
    ) {
        loaded_mono = true;
        apply_line_height_to_ttf(&mut bytes, 1.48);
        fonts
            .font_data
            .insert("sys_mono".to_owned(), Arc::new(FontData::from_owned(bytes)));
        fonts
            .families
            .entry(FontFamily::Monospace)
            .or_default()
            .insert(0, "sys_mono".to_owned());
    }

    drop_unused_builtins(&mut fonts, &["NotoEmoji-Regular"]);
    if loaded_sans && loaded_mono {
        drop_unused_builtins(&mut fonts, &["Ubuntu-Light", "Hack"]);
    }

    if let Ok(mut guard) = base_fonts_cache().lock() {
        *guard = Some(fonts.clone());
    }
    ctx.set_fonts(fonts);
}

/// Apply font size, zoom-scaled spacing, family, and reading metrics to `egui::Context`.
pub fn apply_typography(
    ctx: &egui::Context,
    egui_theme: egui::Theme,
    font_size: f32,
    zoom_factor: f32,
    font_style: FontStyle,
) {
    if font_style == FontStyle::Serif && !SERIF_FONT_TRIED.load(Ordering::Relaxed) {
        lazy_load_serif_font(ctx);
    }
    let use_serif = font_style == FontStyle::Serif && SERIF_FONT_LOADED.load(Ordering::Relaxed);
    let mut style = (*ctx.style_of(egui_theme)).clone();
    let body_family = if use_serif {
        FontFamily::Name("Serif".into())
    } else if font_style == FontStyle::Mono {
        FontFamily::Monospace
    } else {
        FontFamily::Proportional
    };
    let heading_family = if use_serif {
        FontFamily::Name("Serif".into())
    } else if font_style == FontStyle::Mono {
        FontFamily::Monospace
    } else {
        FontFamily::Name("Heading".into())
    };

    let scaled_font = effective_font_size(font_size, zoom_factor);
    let spacing_scale = zoom_factor.clamp(0.6, 2.5);

    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(scaled_font, body_family),
    );
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new((scaled_font * 1.95).round(), heading_family),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new((scaled_font * 0.88).round(), FontFamily::Monospace),
    );
    let ui_family = FontFamily::Name("Ui".into());
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(13.0, ui_family.clone()),
    );
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::new(11.5, ui_family));

    style.spacing.item_spacing = Vec2::new(6.0, 11.0) * spacing_scale;
    style.spacing.indent = 22.0 * spacing_scale;

    ctx.set_style_of(egui_theme, style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_theme_falls_back_to_dark() {
        assert_eq!(get_theme("unknown").key, "dark");
        assert_eq!(get_theme("dracula").label, "Dracula");
    }

    #[test]
    fn next_theme_wraps_around() {
        let last = THEMES.last().map(|t| t.key).unwrap_or("dark");
        assert_eq!(next_theme_key(last), THEMES[0].key);
    }

    #[test]
    fn apply_line_height_updates_hhea_gap() {
        let mut ttf = vec![0_u8; 64];
        // SFNT header: 2 tables (head, hhea)
        ttf[5] = 2;
        // head entry at 12: offset=44, len=20 (fits? extend buf)
        ttf.resize(128, 0);
        ttf[12..16].copy_from_slice(b"head");
        ttf[20..24].copy_from_slice(&44_u32.to_be_bytes());
        ttf[24..28].copy_from_slice(&20_u32.to_be_bytes());
        // unitsPerEm = 1000 at head + 18 = 62
        ttf[62..64].copy_from_slice(&1000_u16.to_be_bytes());

        // hhea entry at 28: offset=70, len=16
        ttf[28..32].copy_from_slice(b"hhea");
        ttf[36..40].copy_from_slice(&70_u32.to_be_bytes());
        ttf[40..44].copy_from_slice(&16_u32.to_be_bytes());
        // ascender=800, descender=-200, lineGap=0 -> total=1000
        ttf[74..76].copy_from_slice(&800_i16.to_be_bytes());
        ttf[76..78].copy_from_slice(&(-200_i16).to_be_bytes());

        apply_line_height_to_ttf(&mut ttf, 1.65);
        assert_eq!(read_i16_be(&ttf, 74), Some(1125));
        assert_eq!(read_i16_be(&ttf, 76), Some(-525));
        assert_eq!(read_i16_be(&ttf, 78), Some(0));
    }

    #[test]
    fn find_sfnt_table_rejects_overflowing_bounds() {
        let mut ttf = vec![0_u8; 32];
        ttf[5] = 1;
        ttf[12..16].copy_from_slice(b"head");
        ttf[20..24].copy_from_slice(&u32::MAX.to_be_bytes());
        ttf[24..28].copy_from_slice(&16_u32.to_be_bytes());
        assert_eq!(find_sfnt_table(&ttf, b"head"), None);
    }

    #[test]
    fn effective_font_size_clamps_extremes() {
        assert_eq!(effective_font_size(10.0, 0.5), MIN_EFFECTIVE_FONT_SIZE);
        assert_eq!(effective_font_size(36.0, 3.0), MAX_EFFECTIVE_FONT_SIZE);
        assert_eq!(effective_font_size(16.0, 1.25), 20.0);
    }

    #[test]
    fn cross_highlight_maintains_legible_contrast_on_all_themes() {
        for theme in THEMES {
            let on_bg = theme.cross_highlight_bg(theme.bg);
            let on_surface = theme.cross_highlight_bg(theme.surface);
            assert!(
                wcag_contrast(theme.text, on_bg) >= theme.min_highlight_contrast(theme.bg) - 0.15,
                "theme {} bg highlight contrast too low",
                theme.key
            );
            assert!(
                wcag_contrast(theme.text, on_surface)
                    >= theme.min_highlight_contrast(theme.surface) - 0.15,
                "theme {} surface highlight contrast too low",
                theme.key
            );
            assert_ne!(on_bg, theme.bg);
            assert_ne!(on_surface, theme.surface);
        }
    }

    #[test]
    fn search_match_colors_stay_legible_and_distinct() {
        for theme in THEMES {
            let (passive, active) = theme.search_match_colors(theme.bg);
            assert_ne!(passive, theme.bg);
            assert_ne!(active, theme.bg);
            assert_ne!(passive, active);
            assert!(
                wcag_contrast(theme.text, active) >= theme.min_highlight_contrast(theme.bg) - 0.15,
                "theme {} active search contrast too low",
                theme.key
            );
        }
    }
}

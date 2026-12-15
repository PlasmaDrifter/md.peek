//! Frameless native Rust Markdown reader and split-pane editor.

use std::cell::RefCell;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, CornerRadius, FontFamily, FontId, Key, Layout, Modifiers, Pos2, Rect,
    ResizeDirection, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Vec2,
    ViewportCommand,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::markdown::{
    install_data_svg_loader, preprocess_markdown, render_html_block, render_mermaid_block,
};

use crate::settings::{
    DEFAULT_SCROLL_LINES, FontStyle, MAX_FONT_SIZE, MAX_SCROLL_LINES, MAX_ZOOM, MIN_FONT_SIZE,
    MIN_SCROLL_LINES, MIN_ZOOM, Settings, save_settings,
};
use crate::themes::{THEMES, apply_typography, get_theme, install_system_fonts, next_theme_key};

const RESIZE_MARGIN: f32 = 8.0;

fn edge_resize_direction(rect: Rect, pos: Pos2) -> Option<ResizeDirection> {
    let left = pos.x <= rect.left() + RESIZE_MARGIN;
    let right = pos.x >= rect.right() - RESIZE_MARGIN;
    let top = pos.y <= rect.top() + RESIZE_MARGIN;
    let bottom = pos.y >= rect.bottom() - RESIZE_MARGIN;

    match (left, right, top, bottom) {
        (true, _, true, _) => Some(ResizeDirection::NorthWest),
        (_, true, true, _) => Some(ResizeDirection::NorthEast),
        (true, _, _, true) => Some(ResizeDirection::SouthWest),
        (_, true, _, true) => Some(ResizeDirection::SouthEast),
        (true, _, _, _) => Some(ResizeDirection::West),
        (_, true, _, _) => Some(ResizeDirection::East),
        (_, _, true, _) => Some(ResizeDirection::North),
        (_, _, _, true) => Some(ResizeDirection::South),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum WindowControlKind {
    Minimize,
    Maximize,
    Close,
}

fn window_control_button(
    ui: &mut egui::Ui,
    kind: WindowControlKind,
    text_color: Color32,
    accent: Color32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(26.0, 24.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        let fill = visuals.bg_fill;
        let stroke = if response.hovered() {
            Stroke::new(1.0, accent)
        } else {
            visuals.bg_stroke
        };
        ui.painter().rect(
            rect,
            CornerRadius::same(4),
            fill,
            stroke,
            StrokeKind::Inside,
        );

        let c = rect.center();
        let icon_stroke = Stroke::new(1.4, text_color);
        match kind {
            WindowControlKind::Minimize => {
                ui.painter().line_segment(
                    [
                        Pos2::new(c.x - 4.5, c.y + 2.5),
                        Pos2::new(c.x + 4.5, c.y + 2.5),
                    ],
                    icon_stroke,
                );
            }
            WindowControlKind::Maximize => {
                let box_rect = Rect::from_center_size(c, Vec2::splat(8.5));
                ui.painter().rect_stroke(
                    box_rect,
                    CornerRadius::same(1),
                    icon_stroke,
                    StrokeKind::Inside,
                );
            }
            WindowControlKind::Close => {
                ui.painter().line_segment(
                    [
                        Pos2::new(c.x - 4.0, c.y - 4.0),
                        Pos2::new(c.x + 4.0, c.y + 4.0),
                    ],
                    icon_stroke,
                );
                ui.painter().line_segment(
                    [
                        Pos2::new(c.x + 4.0, c.y - 4.0),
                        Pos2::new(c.x - 4.0, c.y + 4.0),
                    ],
                    icon_stroke,
                );
            }
        }
    }
    response
}

const WELCOME_MARKDOWN: &str = r#"# mdpeek (Native Rust)

Open any `.md` file to begin reading, or toggle the editor (`Ctrl+E`) to write.

- **Open File**: `Ctrl+O` or drag and drop a `.md` file onto this window
- **New / Edit / Save**: `Ctrl+N`, `Ctrl+E`, `Ctrl+S`, `Ctrl+Shift+S`
- **Copy Selection**: Highlight text and press `Ctrl+C`
- **Copy Raw Markdown**: `Ctrl+Alt+C` or `Ctrl+Shift+C`
- **Zoom**: `Ctrl++`, `Ctrl+-`, `Ctrl+0`, or `Ctrl + Mouse Wheel`
- **Font Size**: `Ctrl+]` / `Ctrl+[`
- **Cycle Theme**: `Ctrl+T`
- **Toggle Top Bar**: `Ctrl+B`
- **Move Window**: Drag the top bar or `Alt + Left-Drag` anywhere
- **Fullscreen**: `F11`
- **Quit**: `Ctrl+Q` or `Ctrl+W`
"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Read,
    Split,
    Edit,
}

/// Main `eframe::App` state for `mdpeek`.
pub struct MdPeekApp {
    settings: Settings,
    mode: ViewMode,
    current_file: Option<PathBuf>,
    markdown: String,
    rendered_markdown: String,
    dirty: bool,
    cache: CommonMarkCache,
    details_cache: Rc<RefCell<CommonMarkCache>>,
    status_msg: Option<(String, Instant)>,
    watcher: Option<RecommendedWatcher>,
    watch_rx: Option<Receiver<PathBuf>>,
    last_save_at: Option<Instant>,
    maximized: bool,
    fullscreen: bool,
    style_dirty: bool,
    did_show: bool,
}

impl MdPeekApp {
    /// Construct the application, optionally opening an initial `.md` file.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: Settings,
        initial_file: Option<PathBuf>,
    ) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);
        install_data_svg_loader(&cc.egui_ctx);
        install_system_fonts(&cc.egui_ctx);

        let initial_rendered = preprocess_markdown(WELCOME_MARKDOWN, None);
        let mut app = Self {
            settings,
            mode: ViewMode::Read,
            current_file: None,
            markdown: WELCOME_MARKDOWN.to_owned(),
            rendered_markdown: initial_rendered,
            dirty: false,
            cache: CommonMarkCache::default(),
            details_cache: Rc::new(RefCell::new(CommonMarkCache::default())),
            status_msg: None,
            watcher: None,
            watch_rx: None,
            last_save_at: None,
            maximized: false,
            fullscreen: false,
            style_dirty: true,
            did_show: false,
        };

        app.apply_visuals_and_typography(&cc.egui_ctx);
        if let Some(path) = initial_file {
            app.open_file(&path);
        }
        app
    }

    fn refresh_rendered_markdown(&mut self) {
        let doc_dir = self.current_file.as_deref().and_then(Path::parent);
        self.rendered_markdown = preprocess_markdown(&self.markdown, doc_dir);
    }

    fn apply_visuals_and_typography(&mut self, ctx: &egui::Context) {
        let theme = get_theme(&self.settings.theme);
        let egui_theme = if theme.is_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        };
        ctx.set_theme(egui_theme);
        ctx.set_visuals_of(egui_theme, theme.to_visuals());
        apply_typography(
            ctx,
            egui_theme,
            self.settings.font_size,
            self.settings.font_style,
        );
        ctx.set_pixels_per_point(self.settings.zoom_factor);
        let base_line_px = self.settings.font_size * 1.62;
        ctx.options_mut(|o| {
            // 3 lines as baseline when wheel_scroll_multiplier = scroll_lines / 3.0
            o.input_options.line_scroll_speed = base_line_px * 3.0;
        });
        self.style_dirty = false;
    }

    fn flash_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some((msg.into(), Instant::now()));
    }

    fn format_display_path(&self) -> String {
        let base = match &self.current_file {
            Some(path) => {
                if let Some(home) = env::var_os("HOME").map(PathBuf::from)
                    && let Ok(rel) = path.strip_prefix(&home)
                {
                    format!("~/{}", rel.display())
                } else {
                    path.display().to_string()
                }
            }
            None => "mdpeek".to_owned(),
        };
        if self.dirty {
            format!("* {base}")
        } else {
            base
        }
    }

    fn start_watching(&mut self, path: &Path) {
        let target = path.to_path_buf();
        let (tx, rx) = mpsc::channel();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res
                && matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
                && event.paths.iter().any(|p| p == &target)
            {
                let _ = tx.send(target.clone());
            }
        });
        if let Ok(mut w) = watcher {
            if let Some(parent) = path.parent() {
                let _ = w.watch(parent, RecursiveMode::NonRecursive);
            }
            self.watcher = Some(w);
            self.watch_rx = Some(rx);
        }
    }

    fn poll_file_watcher(&mut self) {
        let Some(rx) = &self.watch_rx else {
            return;
        };
        let mut changed_path = None;
        while let Ok(path) = rx.try_recv() {
            changed_path = Some(path);
        }
        let Some(path) = changed_path else {
            return;
        };
        if let Some(saved_at) = self.last_save_at
            && saved_at.elapsed() < Duration::from_millis(350)
        {
            return;
        }
        if self.dirty {
            self.flash_status("Changed on disk (unsaved edits kept)");
            return;
        }
        if let Ok(text) = fs::read_to_string(&path) {
            self.markdown = text;
            self.dirty = false;
            self.refresh_rendered_markdown();
        }
    }

    fn open_file(&mut self, path: &Path) {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match fs::read_to_string(&resolved) {
            Ok(text) => {
                self.markdown = text;
                self.dirty = false;
                self.settings.last_dir = resolved.parent().map(Path::to_path_buf);
                self.current_file = Some(resolved.clone());
                self.refresh_rendered_markdown();
                self.start_watching(&resolved);
                let _ = save_settings(&self.settings, None);
            }
            Err(err) => {
                self.flash_status(format!("Open failed: {err}"));
            }
        }
    }

    fn open_file_dialog(&mut self) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Markdown", &["md", "markdown", "txt"])
            .add_filter("All Files", &["*"]);
        if let Some(dir) = &self.settings.last_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.open_file(&path);
        }
    }

    fn new_file(&mut self) {
        self.watcher = None;
        self.watch_rx = None;
        self.current_file = None;
        self.markdown.clear();
        self.rendered_markdown.clear();
        self.dirty = false;
        if self.mode == ViewMode::Read {
            self.mode = ViewMode::Split;
        }
    }

    fn save_file(&mut self, save_as: bool) {
        let target = if !save_as && let Some(path) = &self.current_file {
            path.clone()
        } else {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("Markdown", &["md", "markdown", "txt"])
                .set_file_name("untitled.md");
            if let Some(dir) = &self.settings.last_dir {
                dialog = dialog.set_directory(dir);
            }
            let Some(chosen) = dialog.save_file() else {
                return;
            };
            chosen
        };

        self.last_save_at = Some(Instant::now());
        match fs::write(&target, &self.markdown) {
            Ok(()) => {
                let resolved = fs::canonicalize(&target).unwrap_or(target);
                self.dirty = false;
                self.settings.last_dir = resolved.parent().map(Path::to_path_buf);
                self.current_file = Some(resolved.clone());
                self.refresh_rendered_markdown();
                self.start_watching(&resolved);
                let _ = save_settings(&self.settings, None);
                let name = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                self.flash_status(format!("Saved {name}"));
            }
            Err(err) => {
                self.flash_status(format!("Save error: {err}"));
            }
        }
    }

    fn adjust_zoom(&mut self, delta: f32) {
        self.settings.zoom_factor = (self.settings.zoom_factor + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        self.settings.normalize();
        self.style_dirty = true;
        let _ = save_settings(&self.settings, None);
        self.flash_status(format!(
            "Zoom {}%",
            (self.settings.zoom_factor * 100.0).round()
        ));
    }

    fn reset_zoom(&mut self) {
        self.settings.zoom_factor = 1.0;
        self.style_dirty = true;
        let _ = save_settings(&self.settings, None);
        self.flash_status("Zoom 100%");
    }

    fn adjust_font_size(&mut self, delta: f32) {
        self.settings.font_size =
            (self.settings.font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self.settings.normalize();
        self.style_dirty = true;
        let _ = save_settings(&self.settings, None);
        self.flash_status(format!("Font {}px", self.settings.font_size.round()));
    }

    fn set_scroll_lines(&mut self, lines: u32) {
        self.settings.scroll_lines = lines.clamp(MIN_SCROLL_LINES, MAX_SCROLL_LINES);
        self.style_dirty = true;
        let _ = save_settings(&self.settings, None);
        self.flash_status(format!("Scroll {} lines", self.settings.scroll_lines));
    }

    fn set_theme(&mut self, key: &str) {
        self.settings.theme = key.to_owned();
        self.settings.normalize();
        self.style_dirty = true;
        let _ = save_settings(&self.settings, None);
    }

    fn cycle_theme(&mut self) {
        let next = next_theme_key(&self.settings.theme);
        self.set_theme(next);
        self.flash_status(format!("Theme: {}", get_theme(next).label));
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) {
        // Dropped files
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(file) = dropped
            .into_iter()
            .map(|f| f.path().to_path_buf())
            .find(|p| p.is_file())
        {
            self.open_file(&file);
        }

        // Ctrl + Wheel zoom & Alt + Left-Drag window move
        let (ctrl_scroll, alt_drag_start) = ctx.input(|i| {
            let zoom_delta = if i.modifiers.ctrl {
                i.smooth_scroll_delta.y
            } else {
                0.0
            };
            let alt_drag = i.modifiers.alt && i.pointer.primary_pressed();
            (zoom_delta, alt_drag)
        });
        if ctrl_scroll > 0.0 {
            self.adjust_zoom(0.1);
        } else if ctrl_scroll < 0.0 {
            self.adjust_zoom(-0.1);
        }
        if alt_drag_start {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        // Keyboard shortcuts
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let cmd_alt = Modifiers::COMMAND | Modifiers::ALT;

        if ctx.input_mut(|i| i.consume_key(cmd, Key::O)) {
            self.open_file_dialog();
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::N)) {
            self.new_file();
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::S)) {
            self.save_file(true);
        } else if ctx.input_mut(|i| i.consume_key(cmd, Key::S)) {
            self.save_file(false);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::E)) {
            self.mode = match self.mode {
                ViewMode::Read => ViewMode::Split,
                ViewMode::Split | ViewMode::Edit => ViewMode::Read,
            };
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::C) || i.consume_key(cmd_alt, Key::C)) {
            ctx.copy_text(self.markdown.clone());
            self.flash_status("Copied raw Markdown");
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::Plus) || i.consume_key(cmd, Key::Equals)) {
            self.adjust_zoom(0.1);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::Minus)) {
            self.adjust_zoom(-0.1);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::Num0)) {
            self.reset_zoom();
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::CloseBracket)) {
            self.adjust_font_size(1.0);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::OpenBracket)) {
            self.adjust_font_size(-1.0);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::T)) {
            self.cycle_theme();
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::B)) {
            self.settings.show_toolbar = !self.settings.show_toolbar;
            let _ = save_settings(&self.settings, None);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11)) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.fullscreen));
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::Q) || i.consume_key(cmd, Key::W)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn handle_edge_resize(&self, ctx: &egui::Context) -> bool {
        if self.maximized || self.fullscreen {
            return false;
        }
        let rect = ctx.content_rect();
        if rect.width() <= RESIZE_MARGIN * 2.0 || rect.height() <= RESIZE_MARGIN * 2.0 {
            return false;
        }
        let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
            return false;
        };
        let Some(dir) = edge_resize_direction(rect, pos) else {
            return false;
        };

        let icon = match dir {
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => egui::CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => egui::CursorIcon::ResizeNeSw,
            ResizeDirection::West | ResizeDirection::East => egui::CursorIcon::ResizeHorizontal,
            ResizeDirection::North | ResizeDirection::South => egui::CursorIcon::ResizeVertical,
        };
        ctx.set_cursor_icon(icon);
        if ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
        true
    }

    fn draw_options_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if ui.button("Copy Markdown\tCtrl+Shift+C").clicked() {
            ctx.copy_text(self.markdown.clone());
            self.flash_status("Copied raw Markdown");
            ui.close();
        }
        ui.separator();

        ui.menu_button("Mode", |ui| {
            if ui
                .selectable_label(self.mode == ViewMode::Read, "Read Mode")
                .clicked()
            {
                self.mode = ViewMode::Read;
                ui.close();
            }
            if ui
                .selectable_label(self.mode == ViewMode::Split, "Split (Editor + Preview)")
                .clicked()
            {
                self.mode = ViewMode::Split;
                ui.close();
            }
            if ui
                .selectable_label(self.mode == ViewMode::Edit, "Edit Only")
                .clicked()
            {
                self.mode = ViewMode::Edit;
                ui.close();
            }
        });

        if ui.button("New File\tCtrl+N").clicked() {
            self.new_file();
            ui.close();
        }
        if (self.mode != ViewMode::Read || self.dirty) && ui.button("Save\tCtrl+S").clicked() {
            self.save_file(false);
            ui.close();
        }
        if ui.button("Save As...\tCtrl+Shift+S").clicked() {
            self.save_file(true);
            ui.close();
        }

        ui.separator();

        let zoom_pct = (self.settings.zoom_factor * 100.0).round();
        ui.menu_button(format!("Zoom ({zoom_pct}%)"), |ui| {
            if ui.button("Zoom In\tCtrl++").clicked() {
                self.adjust_zoom(0.1);
                ui.close();
            }
            if ui.button("Zoom Out\tCtrl+-").clicked() {
                self.adjust_zoom(-0.1);
                ui.close();
            }
            if ui.button("Reset Zoom\tCtrl+0").clicked() {
                self.reset_zoom();
                ui.close();
            }
        });

        ui.menu_button(
            format!("Font Size ({}px)", self.settings.font_size.round()),
            |ui| {
                if ui.button("Increase\tCtrl+]").clicked() {
                    self.adjust_font_size(1.0);
                    ui.close();
                }
                if ui.button("Decrease\tCtrl+[").clicked() {
                    self.adjust_font_size(-1.0);
                    ui.close();
                }
                if ui.button("Reset (16px)").clicked() {
                    self.settings.font_size = 16.0;
                    self.style_dirty = true;
                    let _ = save_settings(&self.settings, None);
                    ui.close();
                }
            },
        );

        ui.menu_button("Font Style", |ui| {
            if ui
                .selectable_label(self.settings.font_style == FontStyle::Sans, "Sans-serif")
                .clicked()
            {
                self.settings.font_style = FontStyle::Sans;
                self.style_dirty = true;
                let _ = save_settings(&self.settings, None);
                ui.close();
            }
            if ui
                .selectable_label(self.settings.font_style == FontStyle::Serif, "Serif")
                .clicked()
            {
                self.settings.font_style = FontStyle::Serif;
                self.style_dirty = true;
                let _ = save_settings(&self.settings, None);
                ui.close();
            }
            if ui
                .selectable_label(self.settings.font_style == FontStyle::Mono, "Monospace")
                .clicked()
            {
                self.settings.font_style = FontStyle::Mono;
                self.style_dirty = true;
                let _ = save_settings(&self.settings, None);
                ui.close();
            }
        });

        ui.menu_button(
            format!("Scroll Lines ({})", self.settings.scroll_lines),
            |ui| {
                if ui.button("Increase (+1 line)").clicked() {
                    self.set_scroll_lines(self.settings.scroll_lines + 1);
                    ui.close();
                }
                if ui.button("Decrease (-1 line)").clicked() {
                    self.set_scroll_lines(self.settings.scroll_lines.saturating_sub(1));
                    ui.close();
                }
                ui.separator();
                for preset in [3_u32, DEFAULT_SCROLL_LINES, 9, 12, 15] {
                    let suffix = if preset == DEFAULT_SCROLL_LINES {
                        " (Default)"
                    } else {
                        ""
                    };
                    if ui
                        .selectable_label(
                            self.settings.scroll_lines == preset,
                            format!("{preset} lines{suffix}"),
                        )
                        .clicked()
                    {
                        self.set_scroll_lines(preset);
                        ui.close();
                    }
                }
            },
        );

        let current_label = get_theme(&self.settings.theme).label;
        ui.menu_button(format!("Theme ({current_label})"), |ui| {
            for theme in THEMES {
                if ui
                    .selectable_label(self.settings.theme == theme.key, theme.label)
                    .clicked()
                {
                    self.set_theme(theme.key);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Cycle Theme\tCtrl+T").clicked() {
                self.cycle_theme();
                ui.close();
            }
        });

        ui.separator();
        let bar_label = if self.settings.show_toolbar {
            "Hide Top Bar\tCtrl+B"
        } else {
            "Show Top Bar\tCtrl+B"
        };
        if ui.button(bar_label).clicked() {
            self.settings.show_toolbar = !self.settings.show_toolbar;
            let _ = save_settings(&self.settings, None);
            ui.close();
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui, edge_resizing: bool) {
        let ctx = ui.ctx().clone();
        let theme = *get_theme(&self.settings.theme);
        egui::Panel::top("top_bar")
            .min_size(34.0)
            .frame(
                egui::Frame::new()
                    .fill(theme.surface)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .stroke(Stroke::new(1.0, theme.border)),
            )
            .show(ui, |ui| {
                // Dragging empty space in the top bar moves the frameless window
                let bar_rect = ui.max_rect();
                let drag_resp = ui.interact(
                    bar_rect,
                    ui.scope_id().with("top_bar_drag"),
                    Sense::click_and_drag(),
                );
                if !edge_resizing && drag_resp.drag_started() {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
                if drag_resp.double_clicked() {
                    self.maximized = !self.maximized;
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(self.maximized));
                }

                // egui 0.38 ButtonStyle uses TextStyle::Body, so scope UI-metrics font to top_bar
                let ui_font = FontId::new(13.0, FontFamily::Name("Ui".into()));
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, ui_font.clone());
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, ui_font);

                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                ui.spacing_mut().button_padding = Vec2::new(10.0, 3.0);
                ui.spacing_mut().interact_size.y = 24.0;

                let row_size = Vec2::new(ui.available_width(), 24.0);
                ui.allocate_ui_with_layout(row_size, Layout::left_to_right(Align::Center), |ui| {
                    if ui.button("Open").clicked() {
                        self.open_file_dialog();
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if window_control_button(
                            ui,
                            WindowControlKind::Close,
                            theme.text,
                            theme.accent,
                        )
                        .on_hover_text("Close (Ctrl+Q)")
                        .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                        if window_control_button(
                            ui,
                            WindowControlKind::Maximize,
                            theme.text,
                            theme.accent,
                        )
                        .on_hover_text("Maximize / Restore")
                        .clicked()
                        {
                            self.maximized = !self.maximized;
                            ctx.send_viewport_cmd(ViewportCommand::Maximized(self.maximized));
                        }
                        if window_control_button(
                            ui,
                            WindowControlKind::Minimize,
                            theme.text,
                            theme.accent,
                        )
                        .on_hover_text("Minimize")
                        .clicked()
                        {
                            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                        }

                        ui.menu_button("Options v", |ui| {
                            self.draw_options_menu(ui, &ctx);
                        });

                        let editing = self.mode != ViewMode::Read;
                        let edit_text = if editing {
                            RichText::new("Edit").color(theme.accent).strong()
                        } else {
                            RichText::new("Edit").color(theme.text)
                        };
                        if ui
                            .selectable_label(editing, edit_text)
                            .on_hover_text("Toggle editor (Ctrl+E)")
                            .clicked()
                        {
                            self.mode = if editing {
                                ViewMode::Read
                            } else {
                                ViewMode::Split
                            };
                        }

                        if editing {
                            let save_label = if self.dirty { "Save *" } else { "Save" };
                            if ui
                                .button(RichText::new(save_label).color(theme.accent).strong())
                                .on_hover_text("Save (Ctrl+S)")
                                .clicked()
                            {
                                self.save_file(false);
                            }
                        }

                        if let Some((msg, at)) = &self.status_msg {
                            if at.elapsed() < Duration::from_secs(2) {
                                ui.label(RichText::new(msg).color(theme.accent).strong());
                            } else {
                                self.status_msg = None;
                            }
                        }

                        let display_path = self.format_display_path();
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(display_path)
                                        .color(theme.text)
                                        .text_style(egui::TextStyle::Button)
                                        .strong(),
                                )
                                .truncate(),
                            );
                        });
                    });
                });
            });
    }

    fn draw_reader_pane(&mut self, ui: &mut egui::Ui, theme_bg: Color32) {
        let avail_w = ui.available_width();
        let side_pad = (avail_w * 0.06).clamp(28.0, 80.0);
        let scroll_scale = self.settings.scroll_lines as f32 / 3.0;

        ScrollArea::vertical()
            .id_salt("mdpeek_reader_scroll")
            .auto_shrink([false, false])
            .wheel_scroll_multiplier(Vec2::new(1.0, scroll_scale))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 12.0);
                // Match horizontal_wrapped initial row height to body row height so list
                // numbers/bullets align horizontally with item text.
                ui.spacing_mut().interact_size.y = ui.text_style_height(&egui::TextStyle::Body);
                egui::Frame::new()
                    .fill(theme_bg)
                    .inner_margin(egui::Margin {
                        left: side_pad as i8,
                        right: side_pad as i8,
                        top: 28,
                        bottom: 48,
                    })
                    .show(ui, |ui| {
                        let doc_dir = self
                            .current_file
                            .as_deref()
                            .and_then(Path::parent)
                            .map(Path::to_path_buf);
                        let theme = *get_theme(&self.settings.theme);
                        let details_cache = Rc::clone(&self.details_cache);
                        let html_cb = move |ui: &mut egui::Ui, html: &str| {
                            let mut dc = details_cache.borrow_mut();
                            render_html_block(ui, html, doc_dir.as_deref(), &mut dc, theme);
                        };
                        let mermaid_cb = move |ui: &mut egui::Ui, code: String| {
                            render_mermaid_block(ui, &code, theme);
                        };
                        CommonMarkViewer::new()
                            .syntax_theme_dark("base16-eighties.dark")
                            .syntax_theme_light("InspiredGitHub")
                            .enable_scroll_to_heading(true)
                            .render_html_fn(Some(&html_cb))
                            .render_codeblock_fn("mermaid", Some(&mermaid_cb))
                            .show(ui, &mut self.cache, &self.rendered_markdown);
                    });
            });
    }

    fn draw_editor_pane(&mut self, ui: &mut egui::Ui, theme_surface: Color32, theme_text: Color32) {
        let font_size = (self.settings.font_size * 0.92).round();
        let font_id = FontId::monospace(font_size);
        let avail_h = ui.available_height();
        let line_h = (font_size * 1.48).max(14.0);
        let min_rows = ((avail_h - 32.0) / line_h).floor().max(12.0) as usize;
        let scroll_scale = self.settings.scroll_lines as f32 / 3.0;

        ScrollArea::vertical()
            .id_salt("mdpeek_editor_scroll")
            .auto_shrink([false, false])
            .wheel_scroll_multiplier(Vec2::new(1.0, scroll_scale))
            .show(ui, |ui| {
                let edit = TextEdit::multiline(&mut self.markdown)
                    .id_salt("mdpeek_editor_input")
                    .font(font_id)
                    .text_color(theme_text)
                    .background_color(theme_surface)
                    .desired_width(f32::INFINITY)
                    .desired_rows(min_rows)
                    .margin(Vec2::new(14.0, 14.0));
                if ui.add(edit).changed() {
                    self.dirty = true;
                    self.refresh_rendered_markdown();
                }
            });
    }
}

impl eframe::App for MdPeekApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.did_show {
            self.did_show = true;
            // Work around eframe 0.38 Wayland deadlock where the window starts
            // hidden and skips painting until visible.
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.style_dirty {
            self.apply_visuals_and_typography(&ctx);
        }
        self.poll_file_watcher();
        self.handle_shortcuts_and_drops(&ctx);
        let edge_resizing = self.handle_edge_resize(&ctx);

        if self.settings.show_toolbar {
            self.draw_top_bar(ui, edge_resizing);
        }

        let theme = *get_theme(&self.settings.theme);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme.bg)
                    .stroke(Stroke::new(1.0, theme.border)),
            )
            .show(ui, |ui| {
                let rect = ui.max_rect();
                if rect.width() > 480.0 && rect.height() > 360.0 && !self.maximized {
                    self.settings.window_width = rect.width();
                    self.settings.window_height = rect.height();
                }

                match self.mode {
                    ViewMode::Read => {
                        self.draw_reader_pane(ui, theme.bg);
                    }
                    ViewMode::Edit => {
                        self.draw_editor_pane(ui, theme.surface, theme.text);
                    }
                    ViewMode::Split => {
                        let default_w = (ui.available_width() * 0.5).max(240.0);
                        egui::Panel::left("mdpeek_split_editor")
                            .resizable(true)
                            .default_size(default_w)
                            .size_range(220.0..=(ui.available_width() - 220.0).max(240.0))
                            .frame(
                                egui::Frame::new()
                                    .fill(theme.surface)
                                    .stroke(Stroke::new(1.0, theme.border)),
                            )
                            .show(ui, |ui| {
                                self.draw_editor_pane(ui, theme.surface, theme.text);
                            });
                        self.draw_reader_pane(ui, theme.bg);
                    }
                }
            });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = save_settings(&self.settings, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_resize_detects_edges_and_corners() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 760.0));
        assert_eq!(
            edge_resize_direction(rect, Pos2::new(2.0, 2.0)),
            Some(ResizeDirection::NorthWest)
        );
        assert_eq!(
            edge_resize_direction(rect, Pos2::new(958.0, 758.0)),
            Some(ResizeDirection::SouthEast)
        );
        assert_eq!(
            edge_resize_direction(rect, Pos2::new(956.0, 300.0)),
            Some(ResizeDirection::East)
        );
        assert_eq!(
            edge_resize_direction(rect, Pos2::new(400.0, 755.0)),
            Some(ResizeDirection::South)
        );
        assert_eq!(edge_resize_direction(rect, Pos2::new(400.0, 300.0)), None);
    }
}

//! Frameless native Rust Markdown reader and split-pane editor.

use std::cell::RefCell;
use std::env;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::text::{CCursor, CCursorRange, CharIndex, LayoutJob};
use eframe::egui::text_selection::LabelSelectionState;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Event, FontFamily, FontId, Key, Layout, Modifiers,
    MouseWheelUnit, OutputCommand, Pos2, Rect, ResizeDirection, RichText, ScrollArea, Sense,
    Stroke, StrokeKind, TextEdit, TextFormat, Vec2, ViewportCommand,
};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer, SearchOptions};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::file_icons::{
    FILE_ICON_MATCH, FILE_ICON_SYSTEM, apply_file_icon_async, file_icon_label,
};
use crate::markdown::{
    HtmlRenderContext, InlineSvgCache, char_range_to_byte_range, install_data_svg_loader,
    map_editor_selection_to_rendered, map_reader_selection_to_editor, preprocess_markdown_tracked,
    prune_data_svgs, render_html_block, render_mermaid_block,
};
use crate::search::SearchState;

use crate::settings::{
    DEFAULT_SCROLL_LINES, FontStyle, MAX_FONT_SIZE, MAX_SCROLL_LINES, MAX_ZOOM, MIN_FONT_SIZE,
    MIN_SCROLL_LINES, MIN_ZOOM, Settings, atomic_write_file, save_settings,
};
use crate::themes::{
    THEMES, apply_typography, effective_font_size, get_theme, install_system_fonts, next_theme_key,
};

const RESIZE_MARGIN: f32 = 8.0;
const SETTINGS_SAVE_DEBOUNCE: Duration = Duration::from_millis(400);

fn reader_viewer_id() -> egui::Id {
    egui::Id::unique("mdpeek_reader_viewer")
}

#[derive(Default)]
struct ReaderSelectionBridge {
    editor_widget_id: Option<egui::Id>,
    settled_selection: Option<(String, bool)>,
    suppressed_copy_text: Option<String>,
    wheel_zoom_accum: f32,
    pending_zoom_steps: i32,
}

struct ReaderSelectionPlugin {
    bridge: Arc<Mutex<ReaderSelectionBridge>>,
}

impl ReaderSelectionPlugin {
    fn new(bridge: Arc<Mutex<ReaderSelectionBridge>>) -> Self {
        Self { bridge }
    }
}

impl egui::Plugin for ReaderSelectionPlugin {
    fn debug_name(&self) -> &'static str {
        "mdpeek::ReaderSelectionPlugin"
    }

    fn input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let mut steps = 0_i32;
        let mut point_delta = 0.0_f32;
        input.events.retain(|ev| {
            if let Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = ev
                && (modifiers.ctrl || modifiers.command)
                && delta.y != 0.0
            {
                match unit {
                    MouseWheelUnit::Line | MouseWheelUnit::Page => {
                        steps += if delta.y > 0.0 { 1 } else { -1 };
                    }
                    MouseWheelUnit::Point => {
                        point_delta += delta.y;
                    }
                }
                return false;
            }
            true
        });

        if (steps != 0 || point_delta != 0.0)
            && let Ok(mut bridge) = self.bridge.lock()
        {
            bridge.pending_zoom_steps += steps;
            if point_delta != 0.0 {
                bridge.wheel_zoom_accum += point_delta / 40.0;
                let whole = bridge.wheel_zoom_accum.trunc() as i32;
                if whole != 0 {
                    bridge.pending_zoom_steps += whole;
                    bridge.wheel_zoom_accum -= whole as f32;
                }
            }
        }
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut egui::FullOutput) {
        let focused_id = ctx.memory(|m| m.focused());
        let has_label_sel = ctx.plugin::<LabelSelectionState>().lock().has_selection();
        let (editor_focused, suppressed_copy) = self
            .bridge
            .lock()
            .ok()
            .map(|mut b| {
                let ef = b
                    .editor_widget_id
                    .is_some_and(|eid| focused_id == Some(eid));
                let sup = b.suppressed_copy_text.take();
                (ef, sup)
            })
            .unwrap_or((false, None));

        if editor_focused && !has_label_sel && suppressed_copy.is_none() {
            return;
        }

        let mut selected = None;
        for cmd in &output.platform_output.commands {
            match cmd {
                OutputCommand::TextSelectionSettled(text) => {
                    if !editor_focused || has_label_sel {
                        selected = Some(text.clone());
                    }
                }
                OutputCommand::CopyText(text) => {
                    if suppressed_copy.as_deref() == Some(text.as_str()) {
                        continue;
                    }
                    if !editor_focused || has_label_sel {
                        selected = Some(text.clone());
                    }
                }
                _ => {}
            }
        }
        if let Some(text) = selected
            && let Ok(mut bridge) = self.bridge.lock()
        {
            bridge.settled_selection = Some((text, has_label_sel));
            ctx.request_repaint();
        }
    }
}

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
- **Find in Document**: `Ctrl+F` (`Enter` / `F3` next, `Shift+Enter` / `Shift+F3` prev, `Esc` close)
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

#[derive(Debug, Clone)]
enum PendingDiscardAction {
    Open(PathBuf),
    OpenDialog,
    NewFile,
    Close,
}

/// Main `eframe::App` state for `mdpeek`.
pub struct MdPeekApp {
    settings: Settings,
    settings_save_due: Option<Instant>,
    mode: ViewMode,
    current_file: Option<PathBuf>,
    watched_file: Option<PathBuf>,
    markdown: String,
    rendered_markdown: String,
    rendered_dirty: bool,
    dirty: bool,
    allow_close: bool,
    pending_discard: Option<PendingDiscardAction>,
    cache: CommonMarkCache,
    details_cache: Rc<RefCell<Option<CommonMarkCache>>>,
    inline_svg_cache: Rc<RefCell<InlineSvgCache>>,
    status_msg: Option<(String, Instant)>,
    watcher: Option<RecommendedWatcher>,
    watch_rx: Option<Receiver<PathBuf>>,
    last_save_at: Option<Instant>,
    maximized: bool,
    fullscreen: bool,
    style_dirty: bool,
    did_show: bool,
    reader_selection_bridge: Arc<Mutex<ReaderSelectionBridge>>,
    cached_editor_widget_id: Option<egui::Id>,
    prev_label_has_selection: bool,
    reader_highlight_from_label: bool,
    editor_selection_raw: Option<Range<usize>>,
    editor_to_reader_highlight: Option<Range<usize>>,
    pending_scroll_reader_to_highlight: bool,
    reader_to_editor_highlight: Option<Range<usize>>,
    pending_scroll_editor_to_highlight: bool,
    reader_scroll_ratio: f32,
    search: SearchState,
}

impl MdPeekApp {
    /// Construct the application, optionally opening an initial `.md` file.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        settings: Settings,
        initial_file: Option<PathBuf>,
    ) -> Self {
        install_data_svg_loader(&cc.egui_ctx);
        egui_extras::install_image_loaders(&cc.egui_ctx);
        install_system_fonts(&cc.egui_ctx, settings.font_style);

        let reader_selection_bridge = Arc::new(Mutex::new(ReaderSelectionBridge::default()));
        cc.egui_ctx
            .add_plugin(ReaderSelectionPlugin::new(Arc::clone(
                &reader_selection_bridge,
            )));

        let (initial_md, initial_rendered) = if initial_file.is_some() {
            (String::new(), String::new())
        } else {
            let (rendered, active_svgs) = preprocess_markdown_tracked(WELCOME_MARKDOWN, None);
            prune_data_svgs(&active_svgs);
            (WELCOME_MARKDOWN.to_owned(), rendered)
        };
        let mut app = Self {
            settings,
            settings_save_due: None,
            mode: ViewMode::Read,
            current_file: None,
            watched_file: None,
            markdown: initial_md,
            rendered_markdown: initial_rendered,
            rendered_dirty: false,
            dirty: false,
            allow_close: false,
            pending_discard: None,
            cache: CommonMarkCache::default(),
            details_cache: Rc::new(RefCell::new(None)),
            inline_svg_cache: Rc::new(RefCell::new(InlineSvgCache::new())),
            status_msg: None,
            watcher: None,
            watch_rx: None,
            last_save_at: None,
            maximized: false,
            fullscreen: false,
            style_dirty: true,
            did_show: false,
            reader_selection_bridge,
            cached_editor_widget_id: None,
            prev_label_has_selection: false,
            reader_highlight_from_label: false,
            editor_selection_raw: None,
            editor_to_reader_highlight: None,
            pending_scroll_reader_to_highlight: false,
            reader_to_editor_highlight: None,
            pending_scroll_editor_to_highlight: false,
            reader_scroll_ratio: 0.0,
            search: SearchState::default(),
        };

        app.apply_visuals_and_typography(&cc.egui_ctx);
        if let Some(path) = initial_file {
            app.open_file(&path, &cc.egui_ctx);
        }
        app
    }

    fn refresh_rendered_markdown(&mut self) {
        let doc_dir = self.current_file.as_deref().and_then(Path::parent);
        let (rendered, active_svgs) = preprocess_markdown_tracked(&self.markdown, doc_dir);
        prune_data_svgs(&active_svgs);
        self.rendered_markdown = rendered;
        self.rendered_dirty = false;
        if self.search.is_active() {
            self.refresh_search_matches(false);
        }
    }

    fn open_search(&mut self) {
        self.search.open = true;
        self.search.focus_requested = true;
        if !self.search.query.is_empty() {
            self.refresh_search_matches(false);
        }
    }

    fn close_search(&mut self) {
        self.search.open = false;
        self.search.focus_requested = false;
        self.clear_search_results();
    }

    fn clear_search_results(&mut self) {
        self.search.clear_results();
        let reader_id = reader_viewer_id();
        let sc = self.cache.search_cache_mut(&reader_id);
        sc.search_query.clear();
        sc.search_ranges.clear();
        sc.active_search_range = None;
        sc.active_match = None;
    }

    fn refresh_search_matches(&mut self, scroll_to_match: bool) {
        if !self.search.is_active() {
            self.clear_search_results();
            return;
        }
        let reader_id = reader_viewer_id();
        {
            let sc = self.cache.search_cache_mut(&reader_id);
            sc.search_query = self.search.query.clone();
            sc.search_options = if self.search.case_sensitive {
                SearchOptions::CASE_SENSITIVE
            } else {
                SearchOptions::empty()
            };
        }
        self.cache
            .update_search_matches(&reader_id, &self.rendered_markdown);
        if scroll_to_match {
            let sc = self.cache.search_cache_mut(&reader_id);
            if !sc.search_ranges.is_empty() {
                if sc.active_match.is_none() {
                    sc.active_match = Some(0);
                    sc.sync_active_search_range();
                }
                sc.scroll_to_active_search_match();
            }
        }
        self.search.refresh_editor_matches(&self.markdown);
        if scroll_to_match && self.search.active_editor_match.is_some() {
            self.search.pending_scroll_editor = true;
        }
    }

    fn step_search(&mut self, delta: isize, ctx: &egui::Context) {
        if self.search.query.is_empty() {
            return;
        }
        if !self.search.open {
            self.search.open = true;
            self.refresh_search_matches(false);
        }
        let reader_id = reader_viewer_id();
        self.cache.go_to_match(&reader_id, delta);
        self.search.step_editor_match(delta);
        ctx.request_repaint();
    }

    fn set_mode(&mut self, mode: ViewMode) {
        self.mode = mode;
        if mode != ViewMode::Edit && self.rendered_dirty {
            self.refresh_rendered_markdown();
        }
    }

    fn copy_raw_markdown(&mut self, ctx: &egui::Context) {
        if let Ok(mut bridge) = self.reader_selection_bridge.lock() {
            bridge.suppressed_copy_text = Some(self.markdown.clone());
        }
        ctx.copy_text(self.markdown.clone());
        self.flash_status("Copied raw Markdown");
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
            self.settings.zoom_factor,
            self.settings.font_style,
        );
        let zoomed_font_size =
            effective_font_size(self.settings.font_size, self.settings.zoom_factor);
        let base_line_px = zoomed_font_size * 1.62;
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

    fn start_watching(&mut self, path: &Path, ctx: &egui::Context) {
        if self.watched_file.as_deref() == Some(path) {
            return;
        }
        let target = path.to_path_buf();
        let repaint_ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res
                && matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
                && event.paths.iter().any(|p| p == &target)
                && tx.send(target.clone()).is_ok()
            {
                repaint_ctx.request_repaint();
            }
        });
        if let Ok(mut w) = watcher {
            if let Some(parent) = path.parent() {
                let _ = w.watch(parent, RecursiveMode::NonRecursive);
            }
            self.watcher = Some(w);
            self.watch_rx = Some(rx);
            self.watched_file = Some(path.to_path_buf());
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
            self.clear_cross_highlights();
            if let Some(dc) = self.details_cache.borrow_mut().as_mut() {
                dc.clear_viewers();
            }
            self.inline_svg_cache.borrow_mut().clear();
            self.refresh_rendered_markdown();
        }
    }

    fn reset_doc_caches(&mut self) {
        self.cache.clear_viewers();
        if let Some(dc) = self.details_cache.borrow_mut().as_mut() {
            dc.clear_viewers();
        }
        self.inline_svg_cache.borrow_mut().clear();
        self.clear_cross_highlights();
    }

    fn clear_cross_highlights(&mut self) {
        self.editor_selection_raw = None;
        self.editor_to_reader_highlight = None;
        self.pending_scroll_reader_to_highlight = false;
        self.reader_to_editor_highlight = None;
        self.pending_scroll_editor_to_highlight = false;
        if !self.search.is_active() {
            let reader_id = reader_viewer_id();
            let sc = self.cache.search_cache_mut(&reader_id);
            sc.search_ranges.clear();
            sc.active_search_range = None;
            sc.active_match = None;
        }
    }

    fn sync_reader_selection_highlights(&mut self, ctx: &egui::Context) {
        let settled = self
            .reader_selection_bridge
            .lock()
            .ok()
            .and_then(|mut b| b.settled_selection.take());

        if self.mode != ViewMode::Split {
            if self.editor_to_reader_highlight.is_some()
                || self.reader_to_editor_highlight.is_some()
            {
                self.clear_cross_highlights();
            }
            self.prev_label_has_selection = false;
            self.reader_highlight_from_label = false;
            return;
        }

        let label_has_sel = ctx.plugin::<LabelSelectionState>().lock().has_selection();

        if label_has_sel {
            self.editor_to_reader_highlight = None;
            self.pending_scroll_reader_to_highlight = false;
        }

        if let Some((selected_plain, from_label)) = settled {
            self.editor_to_reader_highlight = None;
            self.editor_selection_raw = None;
            self.pending_scroll_reader_to_highlight = false;
            let mapped = map_reader_selection_to_editor(
                &self.markdown,
                &selected_plain,
                Some(self.reader_scroll_ratio),
            );
            self.reader_to_editor_highlight = mapped;
            self.reader_highlight_from_label = from_label;
            self.pending_scroll_editor_to_highlight = self.reader_to_editor_highlight.is_some();
        } else if self.reader_highlight_from_label
            && self.prev_label_has_selection
            && !label_has_sel
        {
            self.reader_to_editor_highlight = None;
            self.reader_highlight_from_label = false;
            self.pending_scroll_editor_to_highlight = false;
        }

        self.prev_label_has_selection = label_has_sel;
    }

    fn apply_and_save_style(&mut self) {
        self.settings.normalize();
        self.style_dirty = true;
        self.settings_save_due = None;
        let _ = save_settings(&self.settings, None);
    }

    fn apply_and_schedule_style_save(&mut self) {
        self.settings.normalize();
        self.style_dirty = true;
        self.settings_save_due = Some(Instant::now() + SETTINGS_SAVE_DEBOUNCE);
    }

    fn flush_pending_settings_save(&mut self, ctx: &egui::Context) {
        let Some(due) = self.settings_save_due else {
            return;
        };
        if Instant::now() >= due {
            self.settings_save_due = None;
            let _ = save_settings(&self.settings, None);
        } else {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
        }
    }

    fn request_open_file(&mut self, path: PathBuf, ctx: &egui::Context) {
        if self.dirty {
            self.pending_discard = Some(PendingDiscardAction::Open(path));
        } else {
            self.open_file(&path, ctx);
        }
    }

    fn request_open_dialog(&mut self, ctx: &egui::Context) {
        if self.dirty {
            self.pending_discard = Some(PendingDiscardAction::OpenDialog);
        } else {
            self.open_file_dialog(ctx);
        }
    }

    fn request_new_file(&mut self) {
        if self.dirty {
            self.pending_discard = Some(PendingDiscardAction::NewFile);
        } else {
            self.new_file();
        }
    }

    fn request_close(&mut self, ctx: &egui::Context) {
        if self.dirty {
            self.pending_discard = Some(PendingDiscardAction::Close);
        } else {
            self.allow_close = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn execute_discard_action(&mut self, action: PendingDiscardAction, ctx: &egui::Context) {
        match action {
            PendingDiscardAction::Open(path) => self.open_file(&path, ctx),
            PendingDiscardAction::OpenDialog => self.open_file_dialog(ctx),
            PendingDiscardAction::NewFile => self.new_file(),
            PendingDiscardAction::Close => {
                self.allow_close = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
    }

    fn open_file(&mut self, path: &Path, ctx: &egui::Context) {
        let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        match fs::read_to_string(&resolved) {
            Ok(text) => {
                self.markdown = text;
                self.dirty = false;
                self.settings.last_dir = resolved.parent().map(Path::to_path_buf);
                self.current_file = Some(resolved.clone());
                self.reset_doc_caches();
                self.refresh_rendered_markdown();
                self.start_watching(&resolved, ctx);
                self.settings_save_due = None;
                let _ = save_settings(&self.settings, None);
            }
            Err(err) => {
                self.flash_status(format!("Open failed: {err}"));
            }
        }
    }

    fn open_file_dialog(&mut self, ctx: &egui::Context) {
        let mut dialog = rfd::FileDialog::new()
            .add_filter("Markdown", &["md", "markdown", "txt"])
            .add_filter("All Files", &["*"]);
        if let Some(dir) = &self.settings.last_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.open_file(&path, ctx);
        }
    }

    fn new_file(&mut self) {
        self.watcher = None;
        self.watch_rx = None;
        self.watched_file = None;
        self.current_file = None;
        self.markdown.clear();
        self.rendered_markdown.clear();
        self.rendered_dirty = false;
        self.dirty = false;
        self.reset_doc_caches();
        if self.search.is_active() {
            self.clear_search_results();
        }
        if self.mode == ViewMode::Read {
            self.set_mode(ViewMode::Split);
        }
    }

    fn save_file(&mut self, save_as: bool, ctx: &egui::Context) -> bool {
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
                return false;
            };
            chosen
        };

        self.last_save_at = Some(Instant::now());
        match atomic_write_file(&target, self.markdown.as_bytes()) {
            Ok(()) => {
                let resolved = fs::canonicalize(&target).unwrap_or(target);
                self.dirty = false;
                self.settings.last_dir = resolved.parent().map(Path::to_path_buf);
                self.current_file = Some(resolved.clone());
                if self.mode != ViewMode::Edit {
                    self.refresh_rendered_markdown();
                } else {
                    self.rendered_dirty = true;
                }
                self.start_watching(&resolved, ctx);
                self.settings_save_due = None;
                let _ = save_settings(&self.settings, None);
                let name = resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                self.flash_status(format!("Saved {name}"));
                true
            }
            Err(err) => {
                self.flash_status(format!("Save error: {err}"));
                false
            }
        }
    }

    fn adjust_zoom(&mut self, delta: f32) {
        self.settings.zoom_factor = (self.settings.zoom_factor + delta).clamp(MIN_ZOOM, MAX_ZOOM);
        self.apply_and_schedule_style_save();
        self.flash_status(format!(
            "Zoom {}%",
            (self.settings.zoom_factor * 100.0).round()
        ));
    }

    fn reset_zoom(&mut self) {
        self.settings.zoom_factor = 1.0;
        self.apply_and_schedule_style_save();
        self.flash_status("Zoom 100%");
    }

    fn adjust_font_size(&mut self, delta: f32) {
        self.settings.font_size =
            (self.settings.font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        self.apply_and_schedule_style_save();
        self.flash_status(format!("Font {}px", self.settings.font_size.round()));
    }

    fn set_scroll_lines(&mut self, lines: u32) {
        self.settings.scroll_lines = lines.clamp(MIN_SCROLL_LINES, MAX_SCROLL_LINES);
        self.apply_and_save_style();
        self.flash_status(format!("Scroll {} lines", self.settings.scroll_lines));
    }

    fn set_theme(&mut self, key: &str) {
        self.settings.theme = key.to_owned();
        self.apply_and_save_style();
        if self.settings.file_icon_theme == FILE_ICON_MATCH {
            apply_file_icon_async(FILE_ICON_MATCH.to_owned(), self.settings.theme.clone());
        }
    }

    fn set_file_icon_theme(&mut self, value: &str) {
        self.settings.file_icon_theme = value.to_owned();
        self.settings.normalize();
        self.settings_save_due = None;
        let _ = save_settings(&self.settings, None);
        apply_file_icon_async(
            self.settings.file_icon_theme.clone(),
            self.settings.theme.clone(),
        );
        self.flash_status(format!(
            ".md icon: {}",
            file_icon_label(&self.settings.file_icon_theme)
        ));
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
            self.request_open_file(file, ctx);
        }

        // Ctrl + Wheel zoom captured in `ReaderSelectionPlugin::input_hook`
        let zoom_steps = self
            .reader_selection_bridge
            .lock()
            .ok()
            .map(|mut b| std::mem::take(&mut b.pending_zoom_steps))
            .unwrap_or(0);
        if zoom_steps != 0 {
            self.adjust_zoom(zoom_steps as f32 * 0.1);
        }

        // Alt + Left-Drag window move
        let alt_drag_start = ctx.input(|i| i.modifiers.alt && i.pointer.primary_pressed());
        if alt_drag_start {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        // Keyboard shortcuts
        let cmd = Modifiers::COMMAND;
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let cmd_alt = Modifiers::COMMAND | Modifiers::ALT;

        if self.pending_discard.is_some() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.pending_discard = None;
            }
            return;
        }

        if ctx.input_mut(|i| i.consume_key(cmd, Key::O)) {
            self.request_open_dialog(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::F)) {
            self.open_search();
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F3)) {
            self.step_search(-1, ctx);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F3)) {
            self.step_search(1, ctx);
        }
        if self.search.open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.close_search();
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::N)) {
            self.request_new_file();
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::S)) {
            self.save_file(true, ctx);
        } else if ctx.input_mut(|i| i.consume_key(cmd, Key::S)) {
            self.save_file(false, ctx);
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::E)) {
            let next_mode = match self.mode {
                ViewMode::Read => ViewMode::Split,
                ViewMode::Split | ViewMode::Edit => ViewMode::Read,
            };
            self.set_mode(next_mode);
        }
        if ctx.input_mut(|i| i.consume_key(cmd_shift, Key::C) || i.consume_key(cmd_alt, Key::C)) {
            self.copy_raw_markdown(ctx);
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
            self.settings_save_due = None;
            let _ = save_settings(&self.settings, None);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11)) {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.fullscreen));
        }
        if ctx.input_mut(|i| i.consume_key(cmd, Key::Q) || i.consume_key(cmd, Key::W)) {
            self.request_close(ctx);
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
        if ui.button("Find...\tCtrl+F").clicked() {
            self.open_search();
            ui.close();
        }
        if ui.button("Copy Markdown\tCtrl+Shift+C").clicked() {
            self.copy_raw_markdown(ctx);
            ui.close();
        }
        ui.separator();

        ui.menu_button("Mode", |ui| {
            for (mode, label) in [
                (ViewMode::Read, "Read Mode"),
                (ViewMode::Split, "Split (Editor + Preview)"),
                (ViewMode::Edit, "Edit Only"),
            ] {
                if ui.selectable_label(self.mode == mode, label).clicked() {
                    self.set_mode(mode);
                    ui.close();
                }
            }
        });

        if ui.button("New File\tCtrl+N").clicked() {
            self.request_new_file();
            ui.close();
        }
        if (self.mode != ViewMode::Read || self.dirty) && ui.button("Save\tCtrl+S").clicked() {
            self.save_file(false, ctx);
            ui.close();
        }
        if ui.button("Save As...\tCtrl+Shift+S").clicked() {
            self.save_file(true, ctx);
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
                    self.apply_and_save_style();
                    ui.close();
                }
            },
        );

        ui.menu_button("Font Style", |ui| {
            for (style, label) in [
                (FontStyle::Sans, "Sans-serif"),
                (FontStyle::Serif, "Serif"),
                (FontStyle::Mono, "Monospace"),
            ] {
                if ui
                    .selectable_label(self.settings.font_style == style, label)
                    .clicked()
                {
                    self.settings.font_style = style;
                    self.apply_and_save_style();
                    ui.close();
                }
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

        let icon_label = file_icon_label(&self.settings.file_icon_theme);
        ui.menu_button(format!(".md File Icon ({icon_label})"), |ui| {
            if ui
                .selectable_label(
                    self.settings.file_icon_theme == FILE_ICON_SYSTEM,
                    "System Default",
                )
                .clicked()
            {
                self.set_file_icon_theme(FILE_ICON_SYSTEM);
                ui.close();
            }
            if ui
                .selectable_label(
                    self.settings.file_icon_theme == FILE_ICON_MATCH,
                    "Match App Theme",
                )
                .clicked()
            {
                self.set_file_icon_theme(FILE_ICON_MATCH);
                ui.close();
            }
            ui.separator();
            for theme in THEMES {
                if ui
                    .selectable_label(self.settings.file_icon_theme == theme.key, theme.label)
                    .clicked()
                {
                    self.set_file_icon_theme(theme.key);
                    ui.close();
                }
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
                        self.request_open_dialog(&ctx);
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
                            self.request_close(&ctx);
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
                            let next = if editing {
                                ViewMode::Read
                            } else {
                                ViewMode::Split
                            };
                            self.set_mode(next);
                        }

                        if editing {
                            let save_label = if self.dirty { "Save *" } else { "Save" };
                            if ui
                                .button(RichText::new(save_label).color(theme.accent).strong())
                                .on_hover_text("Save (Ctrl+S)")
                                .clicked()
                            {
                                self.save_file(false, &ctx);
                            }
                        }

                        if let Some((msg, at)) = &self.status_msg {
                            let elapsed = at.elapsed();
                            let ttl = Duration::from_secs(2);
                            if elapsed < ttl {
                                ui.label(RichText::new(msg).color(theme.accent).strong());
                                ctx.request_repaint_after(ttl.saturating_sub(elapsed));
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

    fn draw_search_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let theme = *get_theme(&self.settings.theme);
        let reader_id = reader_viewer_id();
        let (match_count, active_idx) = if self.mode == ViewMode::Edit {
            (
                self.search.editor_matches.len(),
                self.search.active_editor_match,
            )
        } else {
            let sc = self.cache.search_cache_mut(&reader_id);
            (sc.search_ranges.len(), sc.active_match)
        };

        let mut query_changed = false;
        let mut case_changed = false;
        let mut nav_delta = 0_isize;
        let mut close_clicked = false;

        egui::Panel::top("search_bar")
            .min_size(34.0)
            .frame(
                egui::Frame::new()
                    .fill(theme.surface)
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .stroke(Stroke::new(1.0, theme.border)),
            )
            .show(ui, |ui| {
                let ui_font = FontId::new(13.0, FontFamily::Name("Ui".into()));
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, ui_font.clone());
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, ui_font);

                ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);
                ui.spacing_mut().button_padding = Vec2::new(8.0, 3.0);
                ui.spacing_mut().interact_size.y = 24.0;

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Find:").color(theme.muted));

                    let search_id = egui::Id::unique("mdpeek_search_input");
                    let output = TextEdit::singleline(&mut self.search.query)
                        .id(search_id)
                        .hint_text("Search document...")
                        .desired_width(220.0)
                        .show(ui);
                    query_changed = output.response.changed();

                    if self.search.focus_requested {
                        self.search.focus_requested = false;
                        output.response.request_focus();
                        let len = self.search.query.chars().count();
                        if len > 0 {
                            let mut state =
                                TextEdit::load_state(ctx, search_id).unwrap_or_default();
                            state.cursor.set_char_range(Some(CCursorRange::two(
                                CCursor::new(CharIndex::from(0)),
                                CCursor::new(CharIndex::from(len)),
                            )));
                            state.store(ctx, search_id);
                        }
                    }

                    if output.response.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        let shift = ui.input(|i| i.modifiers.shift);
                        nav_delta = if shift { -1 } else { 1 };
                        output.response.request_focus();
                    }

                    if !self.search.query.is_empty() {
                        let (count_text, count_color) = if match_count == 0 {
                            ("0 / 0".to_owned(), theme.muted)
                        } else {
                            let pos = active_idx.map_or(1, |i| i + 1).min(match_count);
                            (format!("{pos} / {match_count}"), theme.text)
                        };
                        ui.label(RichText::new(count_text).color(count_color));
                    }

                    let has_matches = match_count > 0;
                    if ui
                        .add_enabled(has_matches, egui::Button::new("<"))
                        .on_hover_text("Previous match (Shift+Enter / Shift+F3)")
                        .clicked()
                    {
                        nav_delta = -1;
                    }
                    if ui
                        .add_enabled(has_matches, egui::Button::new(">"))
                        .on_hover_text("Next match (Enter / F3)")
                        .clicked()
                    {
                        nav_delta = 1;
                    }

                    let aa_label = if self.search.case_sensitive {
                        RichText::new("Aa").color(theme.accent).strong()
                    } else {
                        RichText::new("Aa").color(theme.text)
                    };
                    if ui
                        .selectable_label(self.search.case_sensitive, aa_label)
                        .on_hover_text("Case sensitive")
                        .clicked()
                    {
                        self.search.case_sensitive = !self.search.case_sensitive;
                        case_changed = true;
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.button("x").on_hover_text("Close (Esc)").clicked() {
                            close_clicked = true;
                        }
                    });
                });
            });

        if close_clicked {
            self.close_search();
            return;
        }
        if query_changed || case_changed {
            self.refresh_search_matches(true);
            ctx.request_repaint();
        }
        if nav_delta != 0 {
            self.step_search(nav_delta, ctx);
        }
    }

    fn draw_reader_pane(&mut self, ui: &mut egui::Ui, theme_bg: Color32) {
        let zoom_factor = self.settings.zoom_factor;
        let avail_w = ui.available_width();
        let side_pad = (avail_w * 0.06).clamp(28.0, 80.0);
        let scroll_scale = self.settings.scroll_lines as f32 / 3.0;
        let reader_id = reader_viewer_id();
        let theme = *get_theme(&self.settings.theme);
        let search_active = self.search.is_active();
        let (passive_bg, active_bg) = if search_active {
            theme.search_match_colors(theme_bg)
        } else {
            let hl = theme.cross_highlight_bg(theme_bg);
            (hl, hl)
        };
        let active_range = if !search_active && self.mode == ViewMode::Split {
            self.editor_to_reader_highlight.clone()
        } else {
            None
        };

        if !search_active {
            let sc = self.cache.search_cache_mut(&reader_id);
            if let Some(ref range) = active_range {
                if sc.active_search_range.as_ref() != Some(range) {
                    sc.search_ranges = vec![range.clone()];
                    sc.active_search_range = Some(range.clone());
                    sc.active_match = Some(0);
                }
            } else if !sc.search_ranges.is_empty() || sc.active_search_range.is_some() {
                sc.search_ranges.clear();
                sc.active_search_range = None;
                sc.active_match = None;
            }
        }

        let scroll_out = ScrollArea::vertical()
            .id_salt("mdpeek_reader_scroll")
            .auto_shrink([false, false])
            .wheel_scroll_multiplier(Vec2::new(1.0, scroll_scale))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(6.0, 12.0) * zoom_factor.clamp(0.6, 2.5);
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
                        let details_cache = Rc::clone(&self.details_cache);
                        let svg_cache = Rc::clone(&self.inline_svg_cache);
                        let html_hl_bg = active_range.as_ref().map(|_| passive_bg);
                        let html_cb = move |ui: &mut egui::Ui, html: &str| {
                            let mut dc = details_cache.borrow_mut();
                            let cache_mut = dc.get_or_insert_with(CommonMarkCache::default);
                            let render_ctx = HtmlRenderContext {
                                doc_dir: doc_dir.clone(),
                                theme,
                                zoom_factor,
                                svg_cache: Rc::clone(&svg_cache),
                                highlight_bg: html_hl_bg,
                            };
                            render_html_block(ui, html, cache_mut, &render_ctx);
                        };
                        let mermaid_cb = move |ui: &mut egui::Ui, code: String| {
                            render_mermaid_block(ui, &code, theme, zoom_factor);
                        };
                        CommonMarkViewer::new()
                            .syntax_theme_dark("base16-eighties.dark")
                            .syntax_theme_light("InspiredGitHub")
                            .enable_scroll_to_heading(true)
                            .search_match_color(passive_bg)
                            .search_active_match_color(active_bg)
                            .render_html_fn(Some(&html_cb))
                            .render_codeblock_fn("mermaid", Some(&mermaid_cb))
                            .show_with_id(reader_id, ui, &mut self.cache, &self.rendered_markdown);
                    });
            });

        if !search_active
            && self.pending_scroll_reader_to_highlight
            && active_range.is_some()
            && !ui.input(|i| i.pointer.any_down())
        {
            self.pending_scroll_reader_to_highlight = false;
            let sc = self.cache.search_cache_mut(&reader_id);
            if let Some(&match_y) = sc.search_match_virtual_ys.first()
                && match_y.is_finite()
            {
                let vis_top = sc.last_viewport_top_y;
                let vis_bottom = vis_top + sc.last_viewport_height;
                if match_y < vis_top + 8.0 || match_y > vis_bottom - 24.0 {
                    sc.scroll_to_active_search_match();
                    ui.ctx().request_repaint();
                }
            } else {
                sc.scroll_to_active_search_match();
                ui.ctx().request_repaint();
            }
        }

        let max_scroll = (scroll_out.content_size.y - scroll_out.inner_rect.height()).max(1.0);
        self.reader_scroll_ratio =
            (scroll_out.state.clamped_offset().y / max_scroll).clamp(0.0, 1.0);
    }

    fn draw_editor_pane(&mut self, ui: &mut egui::Ui, theme_surface: Color32, theme_text: Color32) {
        let zoomed_font = effective_font_size(self.settings.font_size, self.settings.zoom_factor);
        let font_size = (zoomed_font * 0.88).round();
        let font_id = FontId::monospace(font_size);
        let avail_h = ui.available_height();
        let line_h = (font_size * 1.48).max(14.0);
        let min_rows = ((avail_h - 32.0) / line_h).floor().max(12.0) as usize;
        let scroll_scale = self.settings.scroll_lines as f32 / 3.0;
        let theme = *get_theme(&self.settings.theme);
        let search_active = self.search.is_active();
        let (passive_bg, active_bg) = theme.search_match_colors(theme_surface);
        let hl_bg = passive_bg;
        let search_matches = if search_active {
            self.search.editor_matches.clone()
        } else {
            Vec::new()
        };
        let active_search_idx = if search_active {
            self.search.active_editor_match
        } else {
            None
        };
        let split_mode = self.mode == ViewMode::Split;
        let reader_hl = if !search_active && split_mode {
            self.reader_to_editor_highlight.clone().filter(|r| {
                r.start < r.end
                    && r.end <= self.markdown.len()
                    && self.markdown.is_char_boundary(r.start)
                    && self.markdown.is_char_boundary(r.end)
            })
        } else {
            None
        };
        let scroll_search = std::mem::take(&mut self.search.pending_scroll_editor);
        let scroll_to_hl = std::mem::take(&mut self.pending_scroll_editor_to_highlight);
        let mut new_editor_sel: Option<Option<Range<usize>>> = None;
        let mut text_changed = false;

        ScrollArea::vertical()
            .id_salt("mdpeek_editor_scroll")
            .auto_shrink([false, false])
            .wheel_scroll_multiplier(Vec2::new(1.0, scroll_scale))
            .show(ui, |ui| {
                let mut layouter = |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                    let raw_text = text.as_str();
                    let row_height = ui.fonts_mut(|f| f.row_height(&font_id));
                    let computed_line_h = row_height + ui.spacing().extra_text_line_spacing;
                    let mut job = LayoutJob::default();
                    job.wrap.max_width = wrap_width;
                    job.keep_trailing_whitespace = true;

                    let base_format = TextFormat {
                        font_id: font_id.clone(),
                        color: theme_text,
                        line_height: Some(computed_line_h),
                        ..Default::default()
                    };

                    if !search_matches.is_empty() {
                        let mut cursor = 0;
                        for (idx, m) in search_matches.iter().enumerate() {
                            if m.start >= cursor
                                && m.start < m.end
                                && m.end <= raw_text.len()
                                && raw_text.is_char_boundary(m.start)
                                && raw_text.is_char_boundary(m.end)
                            {
                                if m.start > cursor {
                                    job.append(
                                        &raw_text[cursor..m.start],
                                        0.0,
                                        base_format.clone(),
                                    );
                                }
                                let mut m_format = base_format.clone();
                                m_format.background = if active_search_idx == Some(idx) {
                                    active_bg
                                } else {
                                    passive_bg
                                };
                                job.append(&raw_text[m.start..m.end], 0.0, m_format);
                                cursor = m.end;
                            }
                        }
                        if cursor < raw_text.len() {
                            job.append(&raw_text[cursor..], 0.0, base_format);
                        }
                    } else if let Some(ref hl) = reader_hl
                        && hl.end <= raw_text.len()
                        && raw_text.is_char_boundary(hl.start)
                        && raw_text.is_char_boundary(hl.end)
                    {
                        if hl.start > 0 {
                            job.append(&raw_text[..hl.start], 0.0, base_format.clone());
                        }
                        let mut hl_format = base_format.clone();
                        hl_format.background = hl_bg;
                        job.append(&raw_text[hl.start..hl.end], 0.0, hl_format);
                        if hl.end < raw_text.len() {
                            job.append(&raw_text[hl.end..], 0.0, base_format);
                        }
                    } else {
                        job.append(raw_text, 0.0, base_format);
                    }

                    ui.fonts_mut(|f| f.layout_job(job))
                };

                let edit = TextEdit::multiline(&mut self.markdown)
                    .id_salt("mdpeek_editor_input")
                    .font(font_id.clone())
                    .text_color(theme_text)
                    .background_color(theme_surface)
                    .desired_width(f32::INFINITY)
                    .desired_rows(min_rows)
                    .margin(Vec2::new(14.0, 14.0))
                    .layouter(&mut layouter);

                let output = edit.show(ui);
                text_changed = output.response.changed();
                if self.cached_editor_widget_id != Some(output.response.id) {
                    self.cached_editor_widget_id = Some(output.response.id);
                    if let Ok(mut bridge) = self.reader_selection_bridge.lock() {
                        bridge.editor_widget_id = Some(output.response.id);
                    }
                }

                let scroll_target = if scroll_search {
                    active_search_idx
                        .and_then(|idx| search_matches.get(idx))
                        .filter(|r| {
                            r.start < r.end
                                && r.end <= self.markdown.len()
                                && self.markdown.is_char_boundary(r.start)
                                && self.markdown.is_char_boundary(r.end)
                        })
                } else if scroll_to_hl {
                    reader_hl.as_ref()
                } else {
                    None
                };

                if let Some(hl) = scroll_target {
                    let start_char = self.markdown[..hl.start].chars().count();
                    let end_char = start_char + self.markdown[hl.start..hl.end].chars().count();
                    let start_rect = output
                        .galley
                        .pos_from_cursor(CCursor::new(CharIndex::from(start_char)));
                    let end_rect = output
                        .galley
                        .pos_from_cursor(CCursor::new(CharIndex::from(end_char)));
                    let hl_rect = start_rect
                        .union(end_rect)
                        .translate(output.galley_pos.to_vec2());
                    if !ui.clip_rect().contains_rect(hl_rect) {
                        ui.scroll_to_rect(hl_rect, Some(Align::Center));
                        ui.ctx().request_repaint();
                    }
                }

                if split_mode && !search_active && output.response.has_focus() {
                    let selected_range = output.cursor_range.and_then(|cr| {
                        let [min, max] = cr.sorted_cursors();
                        char_range_to_byte_range(&self.markdown, min.index.into(), max.index.into())
                    });
                    new_editor_sel = Some(selected_range);
                }
            });

        if text_changed {
            self.dirty = true;
            if self.mode == ViewMode::Split {
                self.refresh_rendered_markdown();
            } else {
                self.rendered_dirty = true;
                if self.search.is_active() {
                    self.search.refresh_editor_matches(&self.markdown);
                }
            }
            self.reader_to_editor_highlight = None;
            self.reader_highlight_from_label = false;
        }

        if let Some(sel_range) = new_editor_sel {
            if sel_range.is_some() {
                self.reader_to_editor_highlight = None;
                self.reader_highlight_from_label = false;
            }
            if text_changed || sel_range != self.editor_selection_raw {
                self.editor_selection_raw = sel_range.clone();
                self.editor_to_reader_highlight = sel_range.and_then(|range| {
                    map_editor_selection_to_rendered(&self.markdown, range, &self.rendered_markdown)
                });
                self.pending_scroll_reader_to_highlight = self.editor_to_reader_highlight.is_some();
            }
        }
    }

    fn draw_discard_dialog(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending_discard.clone() else {
            return;
        };
        let theme = *get_theme(&self.settings.theme);
        let mut choice: Option<u8> = None;

        egui::Window::new("Unsaved Changes")
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .frame(
                egui::Frame::new()
                    .fill(theme.surface)
                    .stroke(Stroke::new(1.0, theme.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                let ui_font = FontId::new(13.0, FontFamily::Name("Ui".into()));
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, ui_font.clone());
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Button, ui_font);
                ui.label(
                    RichText::new("You have unsaved edits. What would you like to do?")
                        .color(theme.text),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui
                        .button(RichText::new("Save").color(theme.accent).strong())
                        .clicked()
                    {
                        choice = Some(1);
                    }
                    if ui.button("Discard").clicked() {
                        choice = Some(2);
                    }
                    if ui.button("Cancel").clicked() {
                        choice = Some(3);
                    }
                });
            });

        match choice {
            Some(1) => {
                if self.save_file(false, ctx) {
                    self.pending_discard = None;
                    self.execute_discard_action(action, ctx);
                }
            }
            Some(2) => {
                self.dirty = false;
                self.pending_discard = None;
                self.execute_discard_action(action, ctx);
            }
            Some(3) => {
                self.pending_discard = None;
            }
            _ => {}
        }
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

        let (vp_max, vp_full, close_req) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.maximized, vp.fullscreen, vp.close_requested())
        });
        if let Some(m) = vp_max {
            self.maximized = m;
        }
        if let Some(f) = vp_full {
            self.fullscreen = f;
        }
        if close_req && self.dirty && !self.allow_close {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.pending_discard = Some(PendingDiscardAction::Close);
        }
        self.flush_pending_settings_save(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.style_dirty {
            self.apply_visuals_and_typography(&ctx);
        }
        self.poll_file_watcher();
        self.handle_shortcuts_and_drops(&ctx);
        self.sync_reader_selection_highlights(&ctx);
        let edge_resizing = self.handle_edge_resize(&ctx);

        if self.settings.show_toolbar {
            self.draw_top_bar(ui, edge_resizing);
        }
        if self.search.open {
            self.draw_search_bar(ui, &ctx);
        }

        let content_rect = ctx.content_rect();
        if content_rect.width() > 480.0
            && content_rect.height() > 360.0
            && !self.maximized
            && !self.fullscreen
        {
            self.settings.window_width = content_rect.width();
            self.settings.window_height = content_rect.height();
        }

        let theme = *get_theme(&self.settings.theme);
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme.bg)
                    .stroke(Stroke::new(1.0, theme.border)),
            )
            .show(ui, |ui| match self.mode {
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
            });

        self.draw_discard_dialog(&ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.settings_save_due = None;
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

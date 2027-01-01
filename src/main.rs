//! Entry point for mdpeek, a fast native Rust Markdown reader.

mod app;
mod file_icons;
mod markdown;
mod search;
mod settings;
mod themes;

use std::env;
use std::path::PathBuf;

use anyhow::Context;
use eframe::egui;

use crate::app::MdPeekApp;
use crate::settings::load_settings;

fn app_icon() -> egui::IconData {
    egui::IconData {
        rgba: include_bytes!("../assets/icon-128.rgba").to_vec(),
        width: 128,
        height: 128,
    }
}

fn main() -> anyhow::Result<()> {
    // winit 0.30's Wayland backend does not implement file drag-and-drop (`DroppedFile`).
    // When XWayland/X11 (`DISPLAY`) is present and `MDPEEK_WAYLAND` is not set, clear
    // WAYLAND_DISPLAY/WAYLAND_SOCKET before creating the event loop so winit uses X11/XWayland
    // and supports dragging `.md` files onto the window.
    let display_available = env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    if display_available && env::var_os("MDPEEK_WAYLAND").is_none() {
        // SAFETY: Called at the start of `main` before any threads are spawned.
        unsafe {
            env::remove_var("WAYLAND_DISPLAY");
            env::remove_var("WAYLAND_SOCKET");
        }
    }

    let initial_file = env::args_os().nth(1).map(PathBuf::from);
    let settings = load_settings(None);

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("mdpeek")
            .with_app_id("mdpeek")
            .with_icon(app_icon())
            .with_decorations(false)
            .with_inner_size([settings.window_width, settings.window_height])
            .with_min_inner_size([480.0, 360.0]),
        ..Default::default()
    };

    eframe::run_native(
        "mdpeek",
        native_options,
        Box::new(move |cc| Ok(Box::new(MdPeekApp::new(cc, settings, initial_file)))),
    )
    .map_err(|err| anyhow::anyhow!("eframe error: {err}"))
    .context("Failed to start mdpeek")
}

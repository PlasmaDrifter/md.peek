//! XDG-compliant JSON settings persistence for mdpeek.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::themes::THEMES;

pub const MIN_FONT_SIZE: f32 = 10.0;
pub const MAX_FONT_SIZE: f32 = 36.0;
pub const MIN_ZOOM: f32 = 0.5;
pub const MAX_ZOOM: f32 = 3.0;
pub const MIN_SCROLL_LINES: u32 = 1;
pub const MAX_SCROLL_LINES: u32 = 25;
pub const DEFAULT_SCROLL_LINES: u32 = 6;

/// Body font family preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FontStyle {
    #[default]
    Sans,
    Serif,
    Mono,
}

/// Persisted user preferences.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: String,
    pub font_style: FontStyle,
    pub font_size: f32,
    pub zoom_factor: f32,
    pub scroll_lines: u32,
    pub show_toolbar: bool,
    pub window_width: f32,
    pub window_height: f32,
    pub last_dir: Option<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "dark".to_owned(),
            font_style: FontStyle::Sans,
            font_size: 16.0,
            zoom_factor: 1.0,
            scroll_lines: DEFAULT_SCROLL_LINES,
            show_toolbar: true,
            window_width: 960.0,
            window_height: 760.0,
            last_dir: None,
        }
    }
}

impl Settings {
    /// Clamp all numeric settings and validate theme keys.
    pub fn normalize(&mut self) {
        if !THEMES.iter().any(|t| t.key == self.theme) {
            self.theme = "dark".to_owned();
        }
        if !self.font_size.is_finite() {
            self.font_size = 16.0;
        }
        self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);

        if !self.zoom_factor.is_finite() {
            self.zoom_factor = 1.0;
        }
        self.zoom_factor = (self.zoom_factor.clamp(MIN_ZOOM, MAX_ZOOM) * 100.0).round() / 100.0;

        self.scroll_lines = self.scroll_lines.clamp(MIN_SCROLL_LINES, MAX_SCROLL_LINES);

        if !self.window_width.is_finite() {
            self.window_width = 960.0;
        }
        self.window_width = self.window_width.max(480.0);

        if !self.window_height.is_finite() {
            self.window_height = 760.0;
        }
        self.window_height = self.window_height.max(360.0);
    }
}

/// Resolve the XDG configuration directory without hardcoded user paths.
pub fn config_dir() -> PathBuf {
    let base = env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("mdpeek")
}

/// Default settings file path.
pub fn default_settings_path() -> PathBuf {
    config_dir().join("settings.json")
}

/// Load settings from disk, returning defaults if missing or invalid.
pub fn load_settings(path: Option<&Path>) -> Settings {
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_settings_path);
    let Ok(raw) = fs::read_to_string(&target) else {
        return Settings::default();
    };
    let Ok(mut parsed) = serde_json::from_str::<Settings>(&raw) else {
        return Settings::default();
    };
    parsed.normalize();
    parsed
}

/// Save settings to disk, creating parent directories if needed.
pub fn save_settings(settings: &Settings, path: Option<&Path>) -> anyhow::Result<()> {
    let mut normalized = settings.clone();
    normalized.normalize();
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_settings_path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&normalized)?;
    fs::write(&target, format!("{json}\n"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_missing_returns_defaults() {
        let missing = env::temp_dir().join("mdpeek_nonexistent_test_settings.json");
        let s = load_settings(Some(&missing));
        assert_eq!(s.theme, "dark");
        assert_eq!(s.font_size, 16.0);
        assert_eq!(s.scroll_lines, DEFAULT_SCROLL_LINES);
    }

    #[test]
    fn save_and_load_roundtrip() -> anyhow::Result<()> {
        let dir = env::temp_dir().join(format!("mdpeek_test_{}", std::process::id()));
        let file = dir.join("settings.json");
        let original = Settings {
            theme: "gruvbox_dark".to_owned(),
            font_style: FontStyle::Mono,
            font_size: 20.0,
            zoom_factor: 1.3,
            scroll_lines: 12,
            show_toolbar: false,
            window_width: 1100.0,
            window_height: 820.0,
            last_dir: Some(PathBuf::from("/tmp")),
        };
        save_settings(&original, Some(&file))?;
        let loaded = load_settings(Some(&file));
        assert_eq!(loaded, original);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn normalize_clamps_bounds() {
        let mut s = Settings {
            theme: "nonexistent".to_owned(),
            font_size: 200.0,
            zoom_factor: 0.1,
            scroll_lines: 99,
            window_width: 100.0,
            window_height: 100.0,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.theme, "dark");
        assert_eq!(s.font_size, MAX_FONT_SIZE);
        assert_eq!(s.zoom_factor, MIN_ZOOM);
        assert_eq!(s.scroll_lines, MAX_SCROLL_LINES);
        assert_eq!(s.window_width, 480.0);
        assert_eq!(s.window_height, 360.0);
    }
}

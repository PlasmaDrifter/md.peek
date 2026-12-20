//! XDG-compliant JSON settings persistence for mdpeek.

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::file_icons::{FILE_ICON_SYSTEM, is_valid_file_icon_setting};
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
    pub file_icon_theme: String,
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
            file_icon_theme: FILE_ICON_SYSTEM.to_owned(),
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
        if !is_valid_file_icon_setting(&self.file_icon_theme) {
            self.file_icon_theme = FILE_ICON_SYSTEM.to_owned();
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

static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically write `bytes` to `target` using a same-directory temporary file and rename.
pub fn atomic_write_file(target: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dest = if target.is_symlink() {
        fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf())
    } else {
        target.to_path_buf()
    };
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .with_context(|| format!("Failed to create directory {}", parent.display()))?;

    let existing_perms = fs::metadata(&dest).ok().map(|m| m.permissions());
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("mdpeek");
    let seq = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let write_res = (|| -> anyhow::Result<()> {
        let mut file = File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        file.write_all(bytes)
            .with_context(|| format!("Failed to write temp file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("Failed to sync temp file {}", tmp_path.display()))?;
        drop(file);
        if let Some(perms) = existing_perms {
            let _ = fs::set_permissions(&tmp_path, perms);
        }
        fs::rename(&tmp_path, &dest).with_context(|| {
            format!(
                "Failed to replace {} with {}",
                dest.display(),
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Save settings to disk atomically, creating parent directories if needed.
pub fn save_settings(settings: &Settings, path: Option<&Path>) -> anyhow::Result<()> {
    let mut normalized = settings.clone();
    normalized.normalize();
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_settings_path);
    let json = serde_json::to_string_pretty(&normalized)?;
    atomic_write_file(&target, format!("{json}\n").as_bytes())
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
            file_icon_theme: "match".to_owned(),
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
        // Ensure atomic write leaves no temporary sibling files behind.
        let entries: Vec<_> = fs::read_dir(&dir)?.filter_map(Result::ok).collect();
        assert_eq!(entries.len(), 1);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn atomic_write_overwrites_existing_file() -> anyhow::Result<()> {
        let dir = env::temp_dir().join(format!("mdpeek_atomic_test_{}", std::process::id()));
        let file = dir.join("doc.md");
        atomic_write_file(&file, b"first version")?;
        atomic_write_file(&file, b"second version")?;
        assert_eq!(fs::read_to_string(&file)?, "second version");
        let entries: Vec<_> = fs::read_dir(&dir)?.filter_map(Result::ok).collect();
        assert_eq!(entries.len(), 1);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn normalize_clamps_bounds() {
        let mut s = Settings {
            theme: "nonexistent".to_owned(),
            file_icon_theme: "invalid".to_owned(),
            font_size: 200.0,
            zoom_factor: 0.1,
            scroll_lines: 99,
            window_width: 100.0,
            window_height: 100.0,
            ..Settings::default()
        };
        s.normalize();
        assert_eq!(s.theme, "dark");
        assert_eq!(s.file_icon_theme, FILE_ICON_SYSTEM);
        assert_eq!(s.font_size, MAX_FONT_SIZE);
        assert_eq!(s.zoom_factor, MIN_ZOOM);
        assert_eq!(s.scroll_lines, MAX_SCROLL_LINES);
        assert_eq!(s.window_width, 480.0);
        assert_eq!(s.window_height, 360.0);
    }
}

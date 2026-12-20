//! Optional XDG MIME icon override for `.md` files using theme-matched SVG icons.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use anyhow::Context;

use crate::settings::atomic_write_file;
use crate::themes::{THEMES, get_theme};

pub const FILE_ICON_SYSTEM: &str = "system";
pub const FILE_ICON_MATCH: &str = "match";

const ICON_PREFIX: &str = "mdpeek-markdown";
const MIME_XML_NAME: &str = "mdpeek-markdown.xml";

/// Return the embedded SVG icon source for a built-in theme key.
pub fn theme_icon_svg(theme_key: &str) -> Option<&'static str> {
    Some(match theme_key {
        "dark" => include_str!("../assets/mimetypes/dark.svg"),
        "midnight" => include_str!("../assets/mimetypes/midnight.svg"),
        "nord" => include_str!("../assets/mimetypes/nord.svg"),
        "dracula" => include_str!("../assets/mimetypes/dracula.svg"),
        "tokyo_night" => include_str!("../assets/mimetypes/tokyo_night.svg"),
        "catppuccin_mocha" => include_str!("../assets/mimetypes/catppuccin_mocha.svg"),
        "gruvbox_dark" => include_str!("../assets/mimetypes/gruvbox_dark.svg"),
        "solarized_dark" => include_str!("../assets/mimetypes/solarized_dark.svg"),
        "light" => include_str!("../assets/mimetypes/light.svg"),
        "sepia" => include_str!("../assets/mimetypes/sepia.svg"),
        _ => return None,
    })
}

/// Validate a persisted `file_icon_theme` setting value.
pub fn is_valid_file_icon_setting(value: &str) -> bool {
    value == FILE_ICON_SYSTEM || value == FILE_ICON_MATCH || THEMES.iter().any(|t| t.key == value)
}

/// Resolve the concrete theme key to apply for `.md` icons, or `None` for the system default.
pub fn resolve_icon_theme_key<'a>(setting: &'a str, app_theme: &'a str) -> Option<&'a str> {
    match setting {
        FILE_ICON_SYSTEM => None,
        FILE_ICON_MATCH => Some(app_theme).filter(|k| theme_icon_svg(k).is_some()),
        other => Some(other).filter(|k| theme_icon_svg(k).is_some()),
    }
}

/// Short display label for the `Options -> .md File Icon` submenu header.
pub fn file_icon_label(setting: &str) -> &'static str {
    match setting {
        FILE_ICON_SYSTEM => "System",
        FILE_ICON_MATCH => "Match Theme",
        other => get_theme(other).label,
    }
}

fn data_home_dir() -> PathBuf {
    env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(|| PathBuf::from(".local/share"))
}

fn apply_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn remove_old_icon_svgs(icons_dir: &Path, keep_name: Option<&str>) {
    let Ok(entries) = fs::read_dir(icons_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if name.starts_with(ICON_PREFIX) && name.ends_with(".svg") && keep_name != Some(name) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn mime_override_xml(icon_name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="text/markdown">
    <comment>Markdown document</comment>
    <sub-class-of type="text/plain"/>
    <generic-icon name="x-office-document"/>
    <icon name="{icon_name}"/>
    <glob pattern="*.md"/>
    <glob pattern="*.mkd"/>
    <glob pattern="*.markdown"/>
    <alias type="text/x-markdown"/>
  </mime-type>
</mime-info>
"#
    )
}

fn refresh_desktop_icon_caches(data_home: &Path) {
    let mime_dir = data_home.join("mime");
    let hicolor_dir = data_home.join("icons/hicolor");

    let _ = Command::new("update-mime-database").arg(&mime_dir).status();
    let _ = Command::new("gtk-update-icon-cache")
        .args(["-f", "-t"])
        .arg(&hicolor_dir)
        .status();
    if Command::new("kbuildsycoca6").status().is_err() {
        let _ = Command::new("kbuildsycoca5").status();
    }
}

/// Write or remove the user MIME icon override under `data_home` and optionally refresh caches.
pub fn apply_file_icon_to_dirs(
    setting: &str,
    app_theme: &str,
    data_home: &Path,
    run_tools: bool,
) -> anyhow::Result<()> {
    let mime_pkg_path = data_home.join("mime/packages").join(MIME_XML_NAME);
    let icons_dir = data_home.join("icons/hicolor/scalable/mimetypes");

    if let Some(theme_key) = resolve_icon_theme_key(setting, app_theme) {
        let svg = theme_icon_svg(theme_key)
            .with_context(|| format!("Missing embedded SVG for theme {theme_key}"))?;
        // Include theme key in icon name so desktop caches never reuse a stale pixmap.
        let icon_name = format!("{ICON_PREFIX}-{theme_key}");
        let svg_filename = format!("{icon_name}.svg");
        let svg_path = icons_dir.join(&svg_filename);

        atomic_write_file(&svg_path, svg.as_bytes())?;
        remove_old_icon_svgs(&icons_dir, Some(&svg_filename));

        let xml = mime_override_xml(&icon_name);
        atomic_write_file(&mime_pkg_path, xml.as_bytes())?;
    } else {
        if mime_pkg_path.exists() {
            fs::remove_file(&mime_pkg_path)
                .with_context(|| format!("Failed to remove {}", mime_pkg_path.display()))?;
        }
        remove_old_icon_svgs(&icons_dir, None);
    }

    if run_tools {
        refresh_desktop_icon_caches(data_home);
    }
    Ok(())
}

/// Apply the selected `.md` file icon theme on a background thread so the UI never blocks.
pub fn apply_file_icon_async(setting: String, app_theme: String) {
    let data_home = data_home_dir();
    std::thread::spawn(move || {
        let _guard = apply_lock().lock().unwrap_or_else(|e| e.into_inner());
        let _ = apply_file_icon_to_dirs(&setting, &app_theme, &data_home, true);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_and_resolves_settings() {
        assert!(is_valid_file_icon_setting(FILE_ICON_SYSTEM));
        assert!(is_valid_file_icon_setting(FILE_ICON_MATCH));
        assert!(is_valid_file_icon_setting("gruvbox_dark"));
        assert!(!is_valid_file_icon_setting("unknown_theme"));

        assert_eq!(resolve_icon_theme_key(FILE_ICON_SYSTEM, "nord"), None);
        assert_eq!(
            resolve_icon_theme_key(FILE_ICON_MATCH, "nord"),
            Some("nord")
        );
        assert_eq!(resolve_icon_theme_key("dracula", "nord"), Some("dracula"));
    }

    #[test]
    fn every_builtin_theme_has_embedded_svg() {
        for theme in THEMES {
            let svg = theme_icon_svg(theme.key).expect("missing theme svg");
            assert!(svg.starts_with("<svg") && svg.contains("</svg>"));
        }
    }

    #[test]
    fn applies_swaps_and_clears_override_files() -> anyhow::Result<()> {
        let dir = env::temp_dir().join(format!("mdpeek_icon_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        apply_file_icon_to_dirs("gruvbox_dark", "dark", &dir, false)?;
        let xml_path = dir.join("mime/packages").join(MIME_XML_NAME);
        let icons_dir = dir.join("icons/hicolor/scalable/mimetypes");
        assert!(icons_dir.join("mdpeek-markdown-gruvbox_dark.svg").exists());
        let xml = fs::read_to_string(&xml_path)?;
        assert!(xml.contains(r#"<icon name="mdpeek-markdown-gruvbox_dark"/>"#));
        assert!(xml.contains(r#"<glob pattern="*.md"/>"#));

        apply_file_icon_to_dirs(FILE_ICON_MATCH, "nord", &dir, false)?;
        assert!(!icons_dir.join("mdpeek-markdown-gruvbox_dark.svg").exists());
        assert!(icons_dir.join("mdpeek-markdown-nord.svg").exists());
        assert!(fs::read_to_string(&xml_path)?.contains("mdpeek-markdown-nord"));

        apply_file_icon_to_dirs(FILE_ICON_SYSTEM, "nord", &dir, false)?;
        assert!(!xml_path.exists());
        assert!(!icons_dir.join("mdpeek-markdown-nord.svg").exists());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}

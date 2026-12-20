#!/usr/bin/env bash
set -euo pipefail

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APPS_DIR="$DATA_HOME/applications"
ICONS_DIR="$DATA_HOME/icons/hicolor/scalable/apps"

PURGE=0
for arg in "$@"; do
    case "$arg" in
        --purge)
            PURGE=1
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./uninstall.sh [--purge]

Removes the mdpeek binary, desktop entry, and icon.

Options:
  --purge     Also remove saved user settings (~/.config/mdpeek)
  -h, --help  Show this help message
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

echo "Removing mdpeek..."
rm -f "$BIN_DIR/mdpeek"
rm -f "$APPS_DIR/mdpeek.desktop"
rm -f "$ICONS_DIR/mdpeek.svg"
rm -f "$DATA_HOME/mime/packages/mdpeek-markdown.xml"
rm -f "$DATA_HOME/icons/hicolor/scalable/mimetypes"/mdpeek-markdown*.svg

MIMEAPPS="$CONFIG_HOME/mimeapps.list"
if [ -f "$MIMEAPPS" ] && grep -q "mdpeek.desktop" "$MIMEAPPS"; then
    tmp_mime="$(mktemp)"
    grep -v "mdpeek\.desktop" "$MIMEAPPS" > "$tmp_mime" || true
    mv "$tmp_mime" "$MIMEAPPS"
fi

if command -v update-mime-database >/dev/null 2>&1 && [ -d "$DATA_HOME/mime" ]; then
    update-mime-database "$DATA_HOME/mime" >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true
fi
if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 >/dev/null 2>&1 || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 >/dev/null 2>&1 || true
fi

if [ "$PURGE" -eq 1 ]; then
    echo "Removing user configuration at $CONFIG_HOME/mdpeek..."
    rm -rf "$CONFIG_HOME/mdpeek"
fi

echo "Uninstallation complete."

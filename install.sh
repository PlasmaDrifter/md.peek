#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
APPS_DIR="$DATA_HOME/applications"
ICONS_DIR="$DATA_HOME/icons/hicolor/scalable/apps"

SET_DEFAULT=1
for arg in "$@"; do
    case "$arg" in
        --no-default)
            SET_DEFAULT=0
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./install.sh [--no-default]

Builds mdpeek in release mode, installs the binary to ~/.local/bin, and
installs the desktop entry and icon.

Options:
  --no-default   Skip setting mdpeek as the default handler for .md files
  -h, --help     Show this help message
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $arg" >&2
            exit 1
            ;;
    esac
done

if ! command -v cargo >/dev/null 2>&1; then
    echo "Error: cargo (Rust toolchain) is required to build mdpeek." >&2
    exit 1
fi

echo "Building mdpeek (release)..."
cargo build --release --manifest-path "$SCRIPT_DIR/Cargo.toml"

echo "Installing binary, icon, and desktop entry..."
mkdir -p "$BIN_DIR" "$APPS_DIR" "$ICONS_DIR"
install -m 755 "$SCRIPT_DIR/target/release/mdpeek" "$BIN_DIR/mdpeek"
cp "$SCRIPT_DIR/assets/mdpeek.svg" "$ICONS_DIR/mdpeek.svg"
sed "s|^Exec=.*|Exec=$BIN_DIR/mdpeek %F|" \
    "$SCRIPT_DIR/mdpeek.desktop" > "$APPS_DIR/mdpeek.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APPS_DIR" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true
fi

if [ "$SET_DEFAULT" -eq 1 ] && command -v xdg-mime >/dev/null 2>&1; then
    echo "Setting mdpeek as default handler for Markdown files..."
    xdg-mime default mdpeek.desktop text/markdown
    xdg-mime default mdpeek.desktop text/x-markdown
fi

echo "Installation complete."
echo "Run 'mdpeek' or launch it from Utilities in your application menu."

# mdpeek (`md.peek`)

A fast, frameless native Rust Markdown reader and split-pane editor built with [`eframe`](https://crates.io/crates/eframe) (`egui` + `glow`) and [`egui_commonmark`](https://crates.io/crates/egui_commonmark).

`mdpeek` was written to eliminate WebEngine/Chromium startup latency when quickly opening `.md` files from the terminal, file manager, or app launcher.

## Instant Opening Speed

Because `mdpeek` compiles to a single native binary and renders directly via OpenGL (`glow`) without spawning a browser engine subprocess, opening files feels instantaneous.

## Features

- **Bidirectional Selection Sync (`Split` Mode)**: Selecting raw Markdown in the Editor highlights the exact corresponding span live in the Reader, and selecting or copying text in the Reader (including paragraphs, lists, links, tables, and fenced code blocks) highlights the matching Markdown source span in the Editor. Automatically scrolls off-screen matches into view with theme-matched, WCAG-checked highlight contrast.
- **Drag-and-Drop & Live Reload**: Drop `.md` files onto the window to open them, with automatic file watching (`notify`) when modified externally.
- **Fast Native Rendering & Syntax Highlighting**: Renders headings, tables, blockquotes, GFM alerts, task lists, nested lists, inline/fenced code blocks (`better_syntax_highlighting`), inline/block LaTeX math, Mermaid flowcharts and sequence diagrams, collapsible `<details>` sections, YAML frontmatter summary banners, and local/data-URI images & SVGs with responsive centered margins.
- **Standard Copy Workflows**: Highlight and copy rendered text (`Ctrl+C`), copy full raw Markdown (`Ctrl+Shift+C` or `Ctrl+Alt+C`), or use the context/options menu.
- **In-Document Search**: Press `Ctrl+F` (or `Options -> Find...`) to search live across rendered Reader and Editor panes with match counts, case-sensitivity toggle (`Aa`), and wrap-around navigation (`Enter`/`F3` next, `Shift+Enter`/`Shift+F3` previous, `Esc` close).
- **Typography & Zoom**: Document and editor zoom (`Ctrl++`, `Ctrl+-`, `Ctrl+0`, `Ctrl + Mouse Wheel`) that scales text, spacing, Mermaid diagrams, and HTML figures/SVGs while keeping window chrome at OS scale, independent base font size (`Ctrl+]` / `Ctrl+[`), and `Sans` / `Serif` / `Mono` system font presets (`Noto` / `Liberation` / `DejaVu` resolved via `fc-match`).
- **Configurable Scroll Speed**: Adjustable mouse-wheel scroll speed (`1–25` lines, default `6`) under `Options -> Scroll Lines`.
- **10 Built-In Themes**: 8 dark themes (`Dark`, `Midnight`, `Nord`, `Dracula`, `Tokyo Night`, `Catppuccin Mocha`, `Gruvbox Dark`, `Solarized Dark`) plus `Light` and `Sepia`.
- **Configurable `.md` File Icon**: Switch desktop/file-manager icons for `.md` files right from `Options -> .md File Icon` (`System Default`, `Match App Theme`, or any of the 10 built-in theme icons), with embedded SVGs and XDG MIME override cleanup in `uninstall.sh`.
- **Toggleable Built-in Editor**: Switch between `Read`, `Split` (live side-by-side preview), and `Edit Only` (`Ctrl+E`), with a conditional `Save` button that appears in editing modes (`Ctrl+S` / `Ctrl+Shift+S`).
- **Persistent Settings**: Saved automatically to `$XDG_CONFIG_HOME/mdpeek/settings.json` (defaults to `~/.config/mdpeek/settings.json`).

## Screenshots

### Gruvbox Dark — Frontmatter, Headings & Typography

![mdpeek Gruvbox Dark Typography](assets/screenshots/gruvbox-typography.jpg)

### Gruvbox Dark — Links, Nested Lists & Task Lists

![mdpeek Gruvbox Dark Lists](assets/screenshots/gruvbox-lists.jpg)

### Nord — Alerts & Syntax-Highlighted Code Blocks

![mdpeek Nord Code and Alerts](assets/screenshots/nord-code-alerts.jpg)

### Dracula — Tables, LaTeX Math & Mermaid Diagrams

![mdpeek Dracula Tables Math Mermaid](assets/screenshots/dracula-tables-math-mermaid.jpg)

### Gruvbox Dark — Split Editor + Live Preview

![mdpeek Gruvbox Dark Split Editor](assets/screenshots/gruvbox-split-editor.jpg)

### Theme-Matched `.md` File Icons

Choose `System Default`, `Match App Theme`, or any of the 10 theme icons under `Options -> .md File Icon`:

![mdpeek Theme-Matched .md File Icons](assets/screenshots/theme-file-icons.png)

## Display Backend Note (XWayland vs. Native Wayland)

Both `wayland` and `x11` backends are compiled in. By default, when an X11/XWayland `DISPLAY` is available, `mdpeek` starts on XWayland so file drag-and-drop works (`winit 0.30.13` does not yet implement `DroppedFile` on its Wayland backend).

To run on native Wayland instead:

```bash
MDPEEK_WAYLAND=1 mdpeek path/to/file.md
```

## Installation (Linux)

### Quick Install Script

Builds the optimized release binary, installs `mdpeek` to `~/.local/bin/mdpeek`, installs the icon and `.desktop` menu entry (`Utilities`), and optionally registers it as the default `.md` file handler:

```bash
git clone https://github.com/PlasmaDrifter/md.peek.git
cd md.peek
./install.sh
```

Pass `--no-default` if you want it in your application menu without changing your default `.md` association:

```bash
./install.sh --no-default
```

### Build Manually

Requires a Rust toolchain (`cargo`):

```bash
cargo build --release
./target/release/mdpeek README.md
```

## Uninstallation

```bash
./uninstall.sh
```

To also remove saved configuration (`~/.config/mdpeek`):

```bash
./uninstall.sh --purge
```

## Keyboard Shortcuts

| Shortcut | Action |
| :--- | :--- |
| `Ctrl+O` | Open file |
| `Ctrl+F` | Find in document |
| `Enter` / `F3` | Next search match |
| `Shift+Enter` / `Shift+F3` | Previous search match |
| `Esc` | Close search bar |
| `Ctrl+N` | New Markdown document (opens Split mode) |
| `Ctrl+E` | Toggle Read / Split editor mode |
| `Ctrl+S` / `Ctrl+Shift+S` | Save / Save As |
| `Ctrl+Shift+C` / `Ctrl+Alt+C` | Copy raw Markdown |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |
| `Ctrl + Wheel` | Zoom in / out |
| `Ctrl+]` / `Ctrl+[` | Increase / decrease base font size |
| `Ctrl+T` | Cycle themes |
| `Ctrl+B` | Toggle top bar visibility |
| `Alt + Left-Drag` | Move window anywhere |
| `F11` | Toggle fullscreen |
| `Ctrl+Q` / `Ctrl+W` | Close window |

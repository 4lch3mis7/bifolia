# Bifolia

A local-first, privacy-first, native 3D PDF book reader written in Rust (`wgpu`, `winit`, `egui`, `pdfium-render`, `cosmic-text`, and bundled SQLite).

## Build & Run

```bash
cargo build --release -p book-app
./target/release/bifolia "/path/to/book.pdf"
```

## Features

- Realistic curved resting pages, hardcover leather overhang, Turkish/Ebru comb-marbled endpapers, customizable *Ex libris* bookplate (with full OpenType shaping for Latin and देवनागरी via `cosmic-text`), silk bookmark ribbon, and headband/tailband.
- Archive.org-style layered fanned fore-edges with clickable proportional page jumping.
- Optical FOV zoom (no parallax eclipse of outer edges), cursor-anchored smooth zoom/pan, and two-finger Wayland touchpad swipe page turning + pinch-to-zoom.
- GPU-rendered per-page annotation overlays (`Highlight`, `Pen`, `Eraser`, `Undo`/`Redo`), bookmarks, pinned reference page peek (`F`/`Q`), and JSON/Markdown export.
- 100% offline storage under standard XDG directories:
  - Config: `$XDG_CONFIG_HOME/bifolia/config.json`
  - Data / SQLite DB: `$XDG_DATA_HOME/bifolia/reader.db` (auto-migrated from legacy `3d_book_reader` path on first launch)

## Linux Desktop Integration

Install the `bifolia` binary and desktop entry so PDFs can be opened directly from your launcher or file manager:

```bash
cargo build --release -p book-app
install -Dm755 target/release/bifolia "$HOME/.local/bin/bifolia"
install -Dm644 assets/bifolia-icon.png "$HOME/.local/share/icons/hicolor/512x512/apps/bifolia.png"
install -Dm644 assets/bifolia.desktop "$HOME/.local/share/applications/bifolia.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
```

## Key Shortcuts

- `←` / `→` / `Space` — Turn spread
- `↑` / `↓` — Adjust camera tilt
- `V` / `H` / `P` / `E` — Hand, Highlight, Pen, Eraser
- `Ctrl+Z` / `Ctrl+Shift+Z` (`Ctrl+Y`) — Undo / Redo
- `Wheel` / `Pinch` / `+` / `-` / `0` — Optical zoom & reset
- `B` — Quick bookmark · `F` / hold `Q` — Pin & peek
- `L` / `[` / `]` — Lamp preset & angle · `T` — Paper stock · `F1` — Toggle HUD

## Fonts & Third-Party Licenses

- **Noto Serif Devanagari** (`assets/fonts/NotoSerifDevanagari-Regular.ttf`, Copyright 2022 The Noto Project Authors) is bundled for offline Devanagari shaping and UI rendering under the **SIL Open Font License 1.1** — see [assets/fonts/OFL.txt](assets/fonts/OFL.txt).

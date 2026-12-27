# Bifolia

Bifolia — A local-only, privacy-first 3D PDF book reader written in Rust (`wgpu` + `egui` + `pdfium-render`).

![Open 3D spread with warm desk lighting and fanned fore-edges](docs/screenshots/spread.png)

![Inside-cover marbled endpaper and customizable Devanagari bookplate](docs/screenshots/bookplate.png)

## Features

- **Realistic 3D book anatomy:** Curved resting pages, dual-sided page-curl physics with soft PCF shadows, beveled leather hardcover overhang, silk bookmark ribbon, woven headband/tailband, and Archive.org-style fanned fore-edges with proportional click-to-jump.
- **Offline-first, zero telemetry:** Zero networking crates, no cloud sync, no analytics. Everything stays on your machine.
- **Warm & cool desk lighting:** Cook-Torrance PBR shading over a seamless CPU-generated dark walnut desk with switchable lamp presets, movable lamp angle/elevation, paper stock tones, and ACES Filmic tone mapping with 4× MSAA.
- **GPU-accelerated annotations:** Curved-mesh Möller–Trumbore raycasting, GPU vector overlays for crisp highlights (`multiply`) and smooth freehand pen ink, swipe-to-erase, full Undo/Redo (`Ctrl+Z` / `Ctrl+Shift+Z`), bookmarks, pinned reference page peek (`F`/`Q`), and JSON/Markdown export.
- **Wayland touchpad gestures:** Axis-locked two-finger horizontal page scrubbing with inertia guard, native pinch-to-zoom, and optical FOV zoom (zero parallax clipping of outer page edges).
- **Customizable Unicode / देवनागरी bookplate:** Marbled Turkish/Ebru endpapers with an embedded letterpress emblem and OpenType-shaped bookplate (`cosmic-text` + bundled `Noto Serif Devanagari`).
- **Local SQLite persistence:** Reading progress, bookmarks, and annotations are keyed by each PDF's SHA-256 fingerprint under standard XDG directories.

## Build & Run

### 1. Install `libpdfium.so`

Bifolia dynamically loads a full `libpdfium.so` at runtime. Download a release for your platform from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases) (or install your distro's full `pdfium` package), then either place `libpdfium.so` on your system library path or point `PDFIUM_LIB_PATH` to it:

```bash
export PDFIUM_LIB_PATH=/path/to/libpdfium.so
```

### 2. Build & Install (Linux)

```bash
cargo build --release -p book-app

# Run directly
./target/release/bifolia "/path/to/book.pdf"

# Optional: install binary, icon, and desktop entry into ~/.local/
install -Dm755 target/release/bifolia "$HOME/.local/bin/bifolia"
install -Dm644 assets/bifolia-icon.png "$HOME/.local/share/icons/hicolor/512x512/apps/bifolia.png"
install -Dm644 assets/bifolia.desktop "$HOME/.local/share/applications/bifolia.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
```

## Shortcuts & Gestures

| Input | Action |
| --- | --- |
| `←` / `→` / `Space` / `PageUp` / `PageDown` | Turn spread |
| Two-finger horizontal swipe (touchpad) | Scrub & turn 3D page (pans when zoomed in) |
| Click left/right fanned fore-edge | Jump proportionally into the book |
| `Pinch` / `Mouse wheel` / `+` / `-` / `0` | Optical FOV zoom toward cursor & reset |
| Right/Middle drag (or `Shift` + drag) | Pan across zoomed spread |
| `↑` / `↓` | Adjust camera tilt angle |
| `V` / `H` / `P` / `E` | Hand, Highlight, Pen, Eraser tools |
| `Ctrl+Z` / `Ctrl+Shift+Z` (`Ctrl+Y`) | Undo / Redo annotation |
| `B` | Quick bookmark current page |
| `F` / hold `Q` | Pin reference page / peek |
| `L` / `[` / `]` | Cycle lamp preset / rotate lamp angle |
| `T` | Cycle paper stock tone |
| `O` | Open PDF |
| `F1` | Toggle HUD |
| `Esc` | Cancel drag / Hand mode / close drawer / reset / quit |

## Security & Privacy Guarantee

- **Zero networking crates** in the dependency graph (`Cargo.lock`).
- **100% local XDG storage:**
  - Config: `$XDG_CONFIG_HOME/bifolia/config.json`
  - SQLite database: `$XDG_DATA_HOME/bifolia/reader.db` (automatically migrated from legacy `3d_book_reader/reader.db` on first launch)
- Bookplate text shaping and fallback Devanagari rendering are bundled offline (`assets/fonts/NotoSerifDevanagari-Regular.ttf`).

## Licenses

- Bifolia source code: [MIT License](LICENSE)
- Third-party notices (`Noto Serif Devanagari` SIL OFL 1.1, `PDFium` BSD-3-Clause): [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)

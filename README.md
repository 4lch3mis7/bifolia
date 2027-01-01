# Bifolia

A local-only, privacy-first 3D PDF book reader written in Rust (`wgpu` + `egui` + `pdfium-render`).

<p align="center">
  <img src="docs/preview.gif" alt="Bifolia 3D PDF reader preview showing botanical endpaper, 3D page curl, and multiply-blended highlighting" width="840" />
</p>

## Features

- **Tactile 3D book anatomy:** Curved resting pages, shader-driven dual-sided page curl with soft PCF shadows, beveled leather hardcover overhang, tucked headband/tailband, and Archive.org-style fanned fore-edges with proportional click-to-jump.
- **Distraction-free auto-hiding HUD:** Top and bottom controls fade away automatically after brief inactivity while reading, with direct one-click `ToC`, `Bookmarks`, `Highlights`, and `Find` popovers and a non-destructive `Esc` key.
- **Curated lighting moods:** Cook-Torrance PBR shading over a dark walnut desk with ACES Filmic tone mapping, 4× MSAA, and three switchable `ReadingMood` presets (`WarmStudy`, `EveningLamp`, `Daylight`).
- **Live 3D search, text selection, highlighting & navigation:** Press `Ctrl+F` (`Cmd+F`) to search across the book (including cached OCR'd pages) with match highlights rendered directly on the active 3D spread; switch between **Hand** (`V`), **Select** (`S`), and **Highlight** (`H`) modes for cross-page curved-mesh selection, clipboard copy (`Ctrl+C`/`Cmd+C`), and multiply-blended archival ink highlights (`Ochre` / `Sage` / `Rosewood` / `Slate` / `Lavender` / `Apricot`) with a dedicated **Highlights** panel, click-to-recolor/copy/delete popover, and session undo/redo. Includes nested Table of Contents and persistent bookmarks (`B`).
- **Optional offline OCR for scanned PDFs:** If `tesseract` is installed locally (zero FFI, zero network), Bifolia automatically falls back to open-spread OCR when using **Select** or **Highlight** on scanned/image-only pages and caches results in SQLite (`Settings → OCR Languages`).
- **Natural touchpad & optical zoom:** Axis-locked two-finger horizontal page turns (including when zoomed in at full-width fit or at page edges), native pinch-to-zoom, and optical FOV zoom that keeps outer page edges free of parallax clipping.
- **Botanical endpaper & Unicode / देवनागरी bookplate:** Embedded William Morris botanical endpaper paired with a beveled, customizable OpenType-shaped bookplate (`सा विद्या या विमुक्तये`, powered by `cosmic-text` and bundled `Noto Serif Devanagari`).
- **Offline-first, zero telemetry:** Zero networking crates, no accounts, no analytics. Reading progress, recent books, bookmarks, highlights, and cached OCR pages stay strictly local in SQLite, keyed by each PDF's SHA-256 fingerprint.

## Install

Prebuilt **Linux**, **Windows**, and **macOS** releases (with `libpdfium.so` / `pdfium.dll` / `libpdfium.dylib` bundled—no environment variables required) are available on the [Releases page](https://github.com/4lch3mis7/bifolia/releases/latest).

### Linux — AppImage (Universal)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.4.0/bifolia-v0.4.0-x86_64.AppImage
chmod +x bifolia-v0.4.0-x86_64.AppImage
./bifolia-v0.4.0-x86_64.AppImage
```

### Linux — Debian / Ubuntu (`.deb`)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.4.0/bifolia_0.4.0-1_amd64.deb
sudo apt install ./bifolia_0.4.0-1_amd64.deb
```

### Linux — Fedora / RHEL (`.rpm`)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.4.0/bifolia-0.4.0-1.x86_64.rpm
sudo dnf install ./bifolia-0.4.0-1.x86_64.rpm
```

### Linux — Portable Archive (`.tar.gz`)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.4.0/bifolia-v0.4.0-x86_64-linux.tar.gz
tar -xzf bifolia-v0.4.0-x86_64-linux.tar.gz
cd bifolia-v0.4.0-x86_64-linux
./install.sh
```

Set Bifolia as your default Linux PDF viewer (optional):

```bash
xdg-mime default bifolia.desktop application/pdf
```

### Windows (`x86_64`)

- **Installer (recommended):** Download and run `bifolia-v0.4.0-x86_64-setup.exe` for Start Menu integration and optional `.pdf` "Open with" registration (supports per-user installation without admin privileges).
- **Portable:** Download and extract `bifolia-v0.4.0-x86_64-windows.zip`, then launch `bifolia.exe` (keep `pdfium.dll` in the same folder).

> **SmartScreen note:** Unsigned Windows releases may trigger a Defender SmartScreen warning on first launch (*More info → Run anyway*). You can verify any download against `SHA256SUMS.txt` on the Releases page.

### macOS (Universal: Apple Silicon & Intel)

- Download `bifolia-v0.4.0-universal-macos.dmg`, open it, and drag **Bifolia.app** into **Applications**.
- Launch Bifolia and open a PDF via **Open PDF...** (or pressing `O`), drag-and-drop onto the window, or run `/Applications/Bifolia.app/Contents/MacOS/bifolia "/path/to/book.pdf"` from Terminal.

> **Gatekeeper note:** Ad-hoc signed macOS releases are not notarized by Apple and may trigger a "damaged" or "unverified developer" prompt on first launch. After moving `Bifolia.app` to `/Applications`, clear the quarantine attribute once:
> ```bash
> xattr -dr com.apple.quarantine /Applications/Bifolia.app
> ```
> You can verify any download against `SHA256SUMS.txt` on the Releases page.

## Usage

- Launch `bifolia` with no arguments to open the **Recent Books** screen, drag and drop any `.pdf` onto the window, or pass a file from the terminal:
  ```bash
  bifolia "/path/to/book.pdf" --page 42
  ```
- Supports DRM-free PDFs on Linux (Wayland/X11, Vulkan), Windows (DirectX 12 / Vulkan), and macOS (Metal).

## Shortcuts & Gestures

| Input | Action |
| --- | --- |
| `←` / `→` / `Space` / `Shift+Space` / `PageUp` / `PageDown` | Turn spread |
| Two-finger horizontal swipe (touchpad) | Scrub & turn 3D page (always, even when zoomed in) |
| Two-finger vertical swipe (touchpad) | Pan vertically when zoomed in (no-op at 100%) |
| Click left / right fanned fore-edge | Jump proportionally into the book |
| `Pinch` / `Ctrl+Wheel` (`Cmd+Wheel`) / `+` / `-` / `0` | Optical FOV zoom toward cursor & reset |
| Drag / Right or Middle drag (when zoomed) | Pan across zoomed spread |
| `V` / `S` / `H` | Switch **Hand** / **Select** / **Highlight** mode (or press `H` with text selected to highlight it) |
| `Ctrl+C` (`Cmd+C`) | Copy selected text |
| `Ctrl+Z` / `Ctrl+Shift+Z` (`Cmd+Z` / `Cmd+Shift+Z`) | Undo / Redo highlight edit |
| `Ctrl+F` (`Cmd+F`) (`Enter` / `Shift+Enter`) | Find text in book & step through matches |
| `Ctrl+G` (`Cmd+G`) | Go to page number |
| `B` | Toggle bookmark for current spread |
| `L` | Cycle `ReadingMood` (`WarmStudy` / `EveningLamp` / `Daylight`) |
| `O` | Open PDF |
| `F1` | Pin / toggle HUD visibility |
| `Esc` | Cancel drag / dismiss popover or selection / return to Hand / reset zoom (never quits) |
| `Ctrl+Q` (`Cmd+Q`) | Quit Bifolia |

## Build from Source

Bifolia dynamically loads PDFium at runtime and checks these locations in order:
1. `PDFIUM_LIB_PATH` environment variable (if set)
2. Same directory as the `bifolia` executable (`libpdfium.so` / `pdfium.dll` / `libpdfium.dylib`)
3. Sibling `Frameworks` directory on macOS (`../Frameworks/libpdfium.dylib`, standard `.app` bundle layout)
4. Sibling package lib directory on Linux/Unix (`../lib/bifolia/libpdfium.so` or `libpdfium.dylib`)
5. System default library search paths

Download the matching release from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases) (`lib/libpdfium.so` on Linux, `bin/pdfium.dll` on Windows, `lib/libpdfium.dylib` on macOS), then build:

```bash
cargo build --release -p book-app

# Run with PDFIUM_LIB_PATH (or place libpdfium.so / pdfium.dll next to the binary)
PDFIUM_LIB_PATH=/path/to/libpdfium.so ./target/release/bifolia "/path/to/book.pdf"
```

Optional Linux manual install into `~/.local/`:

```bash
install -Dm755 target/release/bifolia "$HOME/.local/bin/bifolia"
install -Dm755 /path/to/libpdfium.so "$HOME/.local/lib/bifolia/libpdfium.so"
install -Dm644 assets/bifolia-icon.png "$HOME/.local/share/icons/hicolor/512x512/apps/bifolia.png"
install -Dm644 assets/bifolia.desktop "$HOME/.local/share/applications/bifolia.desktop"
update-desktop-database "$HOME/.local/share/applications" 2>/dev/null || true
```

## Security & Privacy Guarantee

- **Zero networking crates** in the dependency graph (`Cargo.lock`).
- **100% local storage:**
  - **Linux:** `$XDG_CONFIG_HOME/bifolia/config.json` and `$XDG_DATA_HOME/bifolia/reader.db`
  - **Windows:** `%APPDATA%\bifolia\config.json` and `%LOCALAPPDATA%\bifolia\reader.db`
  - **macOS:** `~/Library/Application Support/bifolia/config.json` and `~/Library/Application Support/bifolia/reader.db`
- All UI assets, endpaper textures, and fallback देवनागरी fonts (`assets/fonts/NotoSerifDevanagari-Regular.ttf`) are embedded offline in the binary.

## Licenses

- Bifolia source code: [MIT License](LICENSE)
- Third-party notices (`Noto Serif Devanagari` SIL OFL 1.1, `PDFium` BSD-3-Clause): [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)

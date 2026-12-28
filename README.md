# Bifolia

A local-only, privacy-first 3D PDF book reader written in Rust (`wgpu` + `egui` + `pdfium-render`).

## Features

- **Realistic 3D book anatomy:** Curved resting pages, shader-driven dual-sided page curl with soft PCF shadows, beveled leather hardcover overhang, silk bookmark ribbon, woven headband/tailband, and Archive.org-style fanned fore-edges with proportional click-to-jump.
- **Offline-first, zero telemetry:** Zero networking crates, no cloud sync, no analytics. Everything stays on your machine.
- **Warm & cool reading moods:** Cook-Torrance PBR shading on a seamless CPU-generated dark walnut desk, ACES Filmic tone mapping, 4× MSAA, and three coordinated `ReadingMood` presets (`Warm Study`, `Evening Lamp`, `Daylight`).
- **Auto-hiding distraction-free HUD:** Smoothly fades out after 2.2 seconds of pointer inactivity so only the 3D book and desk remain visible; reveals cleanly on mouse movement or pressing `F1`.
- **Instant full-PDF search (`Ctrl+F`):** Background multi-page text search with live match counter (`3 / 14`), `Enter` / `Shift+Enter` stepping, and warm translucent match highlights rendered directly on the curved 3D pages.
- **Direct ToC & Bookmarks popovers:** Dedicated `ToC` (highlighting the active chapter) and `Bookmarks` (double-click to edit short labels) panels alongside a persistent Recent Books launcher and one-click vector bookmark ribbon toggle (`B`).
- **Wayland touchpad gestures:** Axis-locked two-finger horizontal page scrubbing with inertia guard, native pinch-to-zoom, and optical FOV zoom (zero parallax clipping of outer page edges).
- **Customizable Unicode / देवनागरी bookplate:** Antique stone/shell marbled endpapers with an embedded letterpress emblem and OpenType-shaped bookplate (`cosmic-text` + bundled `Noto Serif Devanagari`).
- **Local SQLite persistence:** Reading progress, bookmarks, and recent books history are keyed by each PDF's SHA-256 fingerprint under standard OS user data directories.

## Install

Prebuilt Linux packages (with `libpdfium.so` bundled) are available on the [Releases page](https://github.com/4lch3mis7/bifolia/releases/latest).

### AppImage (Universal Linux)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.1.0/bifolia-v0.1.0-x86_64.AppImage
chmod +x bifolia-v0.1.0-x86_64.AppImage
./bifolia-v0.1.0-x86_64.AppImage
```

### Debian / Ubuntu (`.deb`)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.1.0/bifolia_0.1.0-1_amd64.deb
sudo apt install ./bifolia_0.1.0-1_amd64.deb
```

### Fedora / RHEL (`.rpm`)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.1.0/bifolia-0.1.0-1.x86_64.rpm
sudo dnf install ./bifolia-0.1.0-1.x86_64.rpm
```

### Portable Tarball (Any Linux Distro)

```bash
curl -LO https://github.com/4lch3mis7/bifolia/releases/download/v0.1.0/bifolia-v0.1.0-x86_64-linux.tar.gz
tar -xzf bifolia-v0.1.0-x86_64-linux.tar.gz
cd bifolia-v0.1.0-x86_64-linux
./install.sh
```

### Set as Default PDF Viewer (Optional)

```bash
xdg-mime default bifolia.desktop application/pdf
```

## Build & Run

Tested on Linux (Wayland) with a Vulkan-capable GPU. Supports DRM-free PDFs.

### 1. Provide `libpdfium.so`

At runtime, Bifolia searches for `libpdfium.so` automatically in the following order:

1. `PDFIUM_LIB_PATH` environment variable (if set)
2. Same directory as the `bifolia` binary (`<exe_dir>/libpdfium.so`)
3. Sibling package lib directory (`<exe_dir>/../lib/bifolia/libpdfium.so`)
4. System dynamic linker paths (`/usr/lib`, `/usr/local/lib`, etc.)

Download a full release from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases) and extract `lib/libpdfium.so` into `~/.local/lib/bifolia/libpdfium.so` (when installing to `~/.local/`) or `/usr/local/lib/libpdfium.so`:

```bash
install -Dm644 lib/libpdfium.so "$HOME/.local/lib/bifolia/libpdfium.so"
# Or system-wide:
sudo install -Dm755 lib/libpdfium.so /usr/local/lib/libpdfium.so && sudo ldconfig
```

### 2. Build & Install (Linux)

```bash
cargo build --release -p book-app

# Run directly (accepts optional [--page N])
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
| `Ctrl+F` | Find in book (`Enter` / `Shift+Enter` to step matches) |
| `B` | Toggle bookmark on current spread |
| `L` | Cycle `ReadingMood` (`Warm Study` / `Evening Lamp` / `Daylight`) |
| `O` | Open PDF |
| `F1` | Lock / unlock auto-hiding HUD |
| `Esc` | Cancel drag/turn, close overlay, or reset zoom |
| `Ctrl+Q` | Quit |

## Security & Privacy Guarantee

- **Zero networking crates** in the dependency graph (`Cargo.lock`).
- **100% local XDG storage:**
  - Config: `$XDG_CONFIG_HOME/bifolia/config.json`
  - SQLite database: `$XDG_DATA_HOME/bifolia/reader.db`
- Bookplate text shaping and fallback देवनागरी rendering are bundled offline (`assets/fonts/NotoSerifDevanagari-Regular.ttf`).

## Licenses

- Bifolia source code: [MIT License](LICENSE)
- Third-party notices (`Noto Serif Devanagari` SIL OFL 1.1, `PDFium` BSD-3-Clause): [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)

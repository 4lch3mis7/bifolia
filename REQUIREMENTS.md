You are a senior Rust systems and graphics engineer. Build a local-only, privacy-first, native 3D PDF book reader in idiomatic Rust inspired by physical desk reading (3D open book, realistic bending page turns, adjustable warm/cool desk lighting, and local bookmarks/annotations).

## Hard Constraints
- **100% Offline & Zero Telemetry:** Do NOT add any networking, HTTP, cloud sync, or analytics crates. No outbound network calls of any kind.
- **Linux / Wayland / Vulkan First:** Target native Wayland and Vulkan via `wgpu` and `winit` (while keeping standard cross-platform compatibility).
- **Idiomatic Rust:** Use a clean Cargo workspace, `thiserror` for library errors, `anyhow` for binary errors, strict clippy cleanliness (`cargo clippy -- -D warnings`), and no `.unwrap()` in non-test runtime paths.
- **Version Alignment:** Before writing code, check and pin mutually compatible latest stable versions of `wgpu`, `winit`, `egui`, `egui-wgpu`, and `egui-winit` in `Cargo.toml` so there are no API mismatches. Run `cargo check` after creating `Cargo.toml` to verify resolution.

## Architecture & Tech Stack
Structure the project as a Cargo workspace with two crates:
1. `crates/book-core` (headless, testable, zero GPU/windowing deps):
   - **PDF Engine:** `pdfium-render` (dynamically binding to system `libpdfium.so` or a configurable path via `PDFIUM_LIB_PATH`, with a clear error message if missing).
   - **Document Trait:** Abstract `Document` trait (`page_count()`, `render_page(index, width, height) -> RgbaImage`, `extract_text_boxes(index)`, `toc()`) so EPUB/CBZ can be added later without touching the renderer.
   - **Async/Threaded Page Cache:** Background worker thread (`std::thread` + `std::sync::mpsc` or `crossbeam-channel`) with an LRU cache pre-rendering `current_spread ± 2` pages into RGBA buffers. The render thread must never block on PDF rasterization.
   - **Local Persistence:** `rusqlite` (bundled) + `serde` + `sha2`. Store reading position, bookmarks, margin notes, and vector annotation strokes in an XDG data directory SQLite DB keyed by the PDF's SHA-256 fingerprint.
2. `crates/book-app` (GPU renderer & UI):
   - **Rendering:** `wgpu` + `winit` + `glam` + `bytemuck`.
   - **HUD / Controls:** `egui` (`egui-wgpu`, `egui-winit`) for a minimal, toggleable overlay (open file via `rfd`, lighting/lamp warmth & angle sliders, paper tint, chapter list, bookmarks, JSON export/import of annotations).
   - **3D Book Geometry & Page-Curl Shader (WGSL):**
     - Render a wooden desk plane, left/right stacked page blocks (thickness shifts dynamically as you progress through the book), and a subdivided turning-page mesh (at least 40x40 vertices).
     - Implement conical/cylindrical page-curl deformation in the WGSL vertex shader driven by drag/animation progress `t ∈ [0.0, 1.0]`.
     - Recompute deformed surface normals in the vertex shader so lighting reacts realistically to the curl.
     - Sample the front page texture on `front_facing` fragments and the next page texture on the back face.
     - Include a subtle ambient occlusion / gutter shadow along the center spine and adjustable desk lamp lighting (warm/cool toggle + angle).
   - **Crisp Text & Interaction:**
     - Use anisotropic filtering + mipmaps for page textures; re-rasterize the visible spread at higher DPI when zoomed in.
     - Support keyboard shortcuts: `←`/`→` (turn page), `+`/`-`/`0` (zoom/reset), `B` (bookmark), `F` (pin current page as a reference) / hold `Q` (peek pinned page), `H` (toggle HUD), `Esc` (reset zoom / close panels).
     - Support mouse corner drag to turn pages and smooth camera zoom/pan.

## Execution Protocol (Build Incrementally)
Do NOT attempt to write the entire application in one pass. Follow these exact milestones in order. After EACH milestone, run `cargo check`, `cargo test`, and `cargo clippy`, report what works and how to test it, and WAIT for my confirmation before starting the next milestone:

- **Milestone 1 — Workspace & Flat 2-Page Viewer:** Set up the Cargo workspace, `book-core` PDFium wrapper + background page cache, and a working `wgpu` + `winit` window that opens a PDF (via CLI arg or file picker) and renders a crisp, flat 2-page spread with `←`/`→` page turning.
- **Milestone 2 — 3D Book & WGSL Page-Curl Shader:** Add the 3D perspective camera, desk surface, dynamic page-stack thickness, subdivided turning-page mesh, and smooth WGSL page-curl animation triggered by both keys and mouse corner drags.
- **Milestone 3 — Lighting, Paper Tone & Zoom:** Add adjustable desk lamp shading (warm/cool presets + angle), spine gutter shadow, paper tint options, smooth zoom/pan, and high-DPI re-rasterization on zoom.
- **Milestone 4 — `egui` HUD & SQLite Persistence:** Integrate `egui` toolbar/sidebars (TOC, bookmarks, settings), SHA-256-keyed SQLite persistence for progress/bookmarks, and the `F`/`Q` pinned-page peek feature.
- **Milestone 5 — Annotations & Export:** Add raycasted `(u, v)` page coordinate mapping for PDFium text-box highlights, freehand pen strokes composited onto a per-page overlay texture, and local JSON/Markdown annotation export.

Start now with **Milestone 1**. First, propose the exact crate versions for `Cargo.toml` and scaffold the workspace.
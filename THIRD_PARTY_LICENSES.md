# Third-Party Licenses

Bifolia bundles or dynamically loads the following third-party components in addition to its Cargo dependencies.

## Noto Serif Devanagari (Bundled)

- **File:** `assets/fonts/NotoSerifDevanagari-Regular.ttf`
- **Copyright:** Copyright 2022 The Noto Project Authors (https://github.com/notofonts/devanagari)
- **License:** SIL Open Font License, Version 1.1 (`SIL OFL 1.1`)
- **Full license text:** [assets/fonts/OFL.txt](assets/fonts/OFL.txt)

## PDFium (Dynamically Loaded at Runtime)

- **Library:** `libpdfium.so` / `pdfium.dll` / `libpdfium.dylib` (not bundled in this repository)
- **Upstream:** https://pdfium.googlesource.com/pdfium/ (prebuilt binaries: https://github.com/bblanchon/pdfium-binaries/releases)
- **License:** BSD-3-Clause

> Note: LibreOffice's stripped `libpdfiumlo.so` is missing required symbols (`FPDF_ImportPagesByIndex`) and is not compatible with Bifolia.

## Key Rust Dependencies

Bifolia depends on open-source crates including `wgpu`, `winit`, `egui`, `cosmic-text`, `pdfium-render`, `rusqlite`, `glam`, and `image` (all permissively licensed under MIT / Apache-2.0 / BSD / Zlib). See `Cargo.lock` for exact versions.

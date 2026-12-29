use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use image::RgbaImage;
use pdfium_render::prelude::{
    PdfBookmark, PdfDocument as PdfiumDocument, PdfPageRenderRotation, PdfRenderConfig, Pdfium,
    PdfiumError,
};
use sha2::{Digest, Sha256};

use crate::document::{
    CharBox, Document, NormalizedRect, PageSize, PageTextLayer, TextBox, TocEntry,
};
use crate::error::{CoreError, Result};

/// Compute the lowercase hex SHA-256 fingerprint of a local file.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Build ordered PDFium library candidate `(label, path)` pairs:
/// 1. `PDFIUM_LIB_PATH` (if non-empty)
/// 2. `<exe_dir>/<platform_lib>` (`libpdfium.so` on Linux, `pdfium.dll` on Windows, `libpdfium.dylib` on macOS)
/// 3. `<exe_dir>/../Frameworks/<platform_lib>` (macOS `.app` bundle layout)
/// 4. `<exe_dir>/../lib/bifolia/<platform_lib>` (non-Windows sibling package lib directory)
pub fn pdfium_candidate_paths(
    env_path: Option<&str>,
    exe_path: Option<&Path>,
) -> Vec<(String, PathBuf)> {
    let lib_filename = Pdfium::pdfium_platform_library_name();
    let mut candidates = Vec::new();

    if let Some(raw) = env_path
        && !raw.trim().is_empty()
    {
        let p = Path::new(raw);
        let resolved = if p.is_dir() {
            Pdfium::pdfium_platform_library_name_at_path(p)
        } else {
            p.to_path_buf()
        };
        candidates.push((format!("PDFIUM_LIB_PATH={raw}"), resolved));
    }

    if let Some(exe_dir) = exe_path.and_then(Path::parent) {
        let same_dir = exe_dir.join(&lib_filename);
        candidates.push((same_dir.display().to_string(), same_dir));

        #[cfg(target_os = "macos")]
        if let Some(contents_dir) = exe_dir.parent() {
            let frameworks_lib = contents_dir.join("Frameworks").join(&lib_filename);
            candidates.push((frameworks_lib.display().to_string(), frameworks_lib));
        }

        #[cfg(not(target_os = "windows"))]
        if let Some(prefix_dir) = exe_dir.parent() {
            let pkg_lib = prefix_dir.join("lib").join("bifolia").join(&lib_filename);
            candidates.push((pkg_lib.display().to_string(), pkg_lib));
        }
    }

    candidates
}

/// Bind to PDFium dynamically, trying in order:
/// 1. `PDFIUM_LIB_PATH` environment variable
/// 2. `<exe_dir>/<platform_lib>` (`libpdfium.so` / `pdfium.dll` / `libpdfium.dylib`)
/// 3. `<exe_dir>/../Frameworks/libpdfium.dylib` (macOS `.app` bundle)
/// 4. `<exe_dir>/../lib/bifolia/<platform_lib>` (Linux/non-Windows package layout)
/// 5. System default dynamic linker paths (`Pdfium::bind_to_system_library`)
pub fn load_pdfium() -> Result<Pdfium> {
    let env_val = std::env::var("PDFIUM_LIB_PATH").ok();
    let exe_val = std::env::current_exe().ok();
    let candidates = pdfium_candidate_paths(env_val.as_deref(), exe_val.as_deref());
    let mut tried = Vec::with_capacity(candidates.len() + 1);

    for (label, path) in candidates {
        tried.push(label.clone());
        // Skip nonexistent filesystem paths before calling dlopen so explicit `PDFIUM_LIB_PATH`
        // overrides or missing install locations log cleanly and fall through fast.
        if !path.is_file() && !label.starts_with("PDFIUM_LIB_PATH=") {
            continue;
        }
        match Pdfium::bind_to_library(&path) {
            Ok(b) => {
                log::info!("loaded PDFium from {label}");
                return Ok(Pdfium::new(b));
            }
            Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => {
                log::debug!("reusing already-initialized PDFium bindings");
                return Ok(Pdfium::default());
            }
            Err(err) => {
                log::warn!("failed to load {label}: {err}");
            }
        }
    }

    tried.push("system library path".to_string());
    let last_detail = match Pdfium::bind_to_system_library() {
        Ok(b) => {
            log::info!("loaded PDFium from system library path");
            return Ok(Pdfium::new(b));
        }
        Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => {
            log::debug!("reusing already-initialized PDFium bindings");
            return Ok(Pdfium::default());
        }
        Err(err) => err.to_string(),
    };

    Err(CoreError::PdfiumNotFound {
        tried,
        detail: last_detail,
    })
}

/// PDF-backed implementation of [`Document`] borrowing an initialized [`Pdfium`] instance.
///
/// Constructing this directly inside the background worker thread avoids any `unsafe`
/// self-referential lifetimes while keeping rasterization strictly off the render thread.
pub struct PdfDocument<'a> {
    doc: PdfiumDocument<'a>,
    #[allow(dead_code)]
    path: PathBuf,
    sha256: String,
    title: Option<String>,
    toc: Vec<TocEntry>,
}

impl<'a> PdfDocument<'a> {
    pub fn open(pdfium: &'a Pdfium, path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let sha256 = compute_file_sha256(&path)?;
        let doc =
            pdfium
                .load_pdf_from_file(&path, None)
                .map_err(|err| CoreError::OpenDocument {
                    path: path.clone(),
                    detail: err.to_string(),
                })?;

        let title = doc
            .metadata()
            .get(pdfium_render::prelude::PdfDocumentMetadataTagType::Title)
            .map(|tag| tag.value().to_string())
            .filter(|s| !s.trim().is_empty());

        let toc = extract_toc(&doc);

        Ok(Self {
            doc,
            path,
            sha256,
            title,
            toc,
        })
    }
}

impl Document for PdfDocument<'_> {
    fn page_count(&self) -> usize {
        self.doc.pages().len().max(0) as usize
    }

    fn page_size(&self, index: usize) -> Result<PageSize> {
        let count = self.page_count();
        let page_idx = i32::try_from(index).map_err(|_| CoreError::PageOutOfRange {
            index,
            page_count: count,
        })?;
        let page = self
            .doc
            .pages()
            .get(page_idx)
            .map_err(|_| CoreError::PageOutOfRange {
                index,
                page_count: count,
            })?;
        Ok(PageSize {
            width: page.width().value,
            height: page.height().value,
        })
    }

    fn render_page(&self, index: usize, width: u32, height: u32) -> Result<RgbaImage> {
        let count = self.page_count();
        let page_idx = i32::try_from(index).map_err(|_| CoreError::PageOutOfRange {
            index,
            page_count: count,
        })?;
        let page = self
            .doc
            .pages()
            .get(page_idx)
            .map_err(|_| CoreError::PageOutOfRange {
                index,
                page_count: count,
            })?;

        let target_w = width.max(1) as i32;
        let target_h = height.max(1) as i32;
        let config = PdfRenderConfig::new()
            .set_target_width(target_w)
            .set_maximum_height(target_h)
            .render_form_data(true)
            .render_annotations(true);

        let bitmap = page
            .render_with_config(&config)
            .map_err(|err| CoreError::RenderPage {
                index,
                detail: err.to_string(),
            })?;

        let image = bitmap.as_image().map_err(|err| CoreError::RenderPage {
            index,
            detail: err.to_string(),
        })?;
        Ok(image.into_rgba8())
    }

    fn extract_text_boxes(&self, index: usize) -> Result<Vec<TextBox>> {
        let count = self.page_count();
        let page_idx = i32::try_from(index).map_err(|_| CoreError::PageOutOfRange {
            index,
            page_count: count,
        })?;
        let page = self
            .doc
            .pages()
            .get(page_idx)
            .map_err(|_| CoreError::PageOutOfRange {
                index,
                page_count: count,
            })?;

        let page_w = page.width().value.max(1.0);
        let page_h = page.height().value.max(1.0);
        let text = page.text().map_err(|err| CoreError::ExtractText {
            index,
            detail: err.to_string(),
        })?;

        let mut boxes = Vec::new();
        for segment in text.segments().iter() {
            let content = segment.text();
            if content.trim().is_empty() {
                continue;
            }
            let bounds = segment.bounds();
            // PDFium page origin is bottom-left; normalize to top-left [0, 1].
            let x0 = (bounds.left().value / page_w).clamp(0.0, 1.0);
            let x1 = (bounds.right().value / page_w).clamp(0.0, 1.0);
            let y0 = (1.0 - bounds.top().value / page_h).clamp(0.0, 1.0);
            let y1 = (1.0 - bounds.bottom().value / page_h).clamp(0.0, 1.0);
            boxes.push(TextBox {
                text: content,
                rect: NormalizedRect { x0, y0, x1, y1 },
            });
        }
        Ok(boxes)
    }

    fn extract_text_layer(&self, index: usize) -> Result<PageTextLayer> {
        let count = self.page_count();
        let page_idx = i32::try_from(index).map_err(|_| CoreError::PageOutOfRange {
            index,
            page_count: count,
        })?;
        let page = self
            .doc
            .pages()
            .get(page_idx)
            .map_err(|_| CoreError::PageOutOfRange {
                index,
                page_count: count,
            })?;

        let page_w = page.width().value.max(1.0);
        let page_h = page.height().value.max(1.0);
        let rotation = page.rotation().unwrap_or(PdfPageRenderRotation::None);
        let text = page.text().map_err(|err| CoreError::ExtractText {
            index,
            detail: err.to_string(),
        })?;

        let mut chars = Vec::new();
        for ch_obj in text.chars().iter() {
            let Some(ch) = ch_obj.unicode_char() else {
                continue;
            };
            let bounds = ch_obj.loose_bounds().or_else(|_| ch_obj.tight_bounds());
            let Ok(b) = bounds else {
                continue;
            };
            // PDFium coordinates have bottom-left origin; flip to top-left then apply page rotation.
            let x0 = (b.left().value / page_w).clamp(0.0, 1.0);
            let x1 = (b.right().value / page_w).clamp(0.0, 1.0);
            let y0 = (1.0 - b.top().value / page_h).clamp(0.0, 1.0);
            let y1 = (1.0 - b.bottom().value / page_h).clamp(0.0, 1.0);
            let raw_rect = NormalizedRect {
                x0: x0.min(x1),
                y0: y0.min(y1),
                x1: x0.max(x1),
                y1: y0.max(y1),
            };
            chars.push(CharBox {
                ch,
                rect: rotate_rect_for_page(raw_rect, rotation),
            });
        }

        Ok(PageTextLayer::from_chars(chars))
    }

    fn toc(&self) -> Vec<TocEntry> {
        self.toc.clone()
    }

    fn sha256_hex(&self) -> &str {
        &self.sha256
    }

    fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
}

fn extract_toc(doc: &PdfiumDocument<'_>) -> Vec<TocEntry> {
    let mut entries = Vec::new();
    let mut current = doc.bookmarks().root();
    while let Some(bookmark) = current {
        entries.push(bookmark_to_toc(&bookmark));
        current = bookmark.next_sibling();
    }
    entries
}

fn bookmark_to_toc(bookmark: &PdfBookmark<'_>) -> TocEntry {
    let title = bookmark.title().unwrap_or_default();
    let page_index = bookmark
        .destination()
        .and_then(|dest| dest.page_index().ok())
        .map(|i| i.max(0) as usize)
        .unwrap_or(0);

    let mut children = Vec::new();
    let mut child = bookmark.first_child();
    while let Some(c) = child {
        children.push(bookmark_to_toc(&c));
        child = c.next_sibling();
    }

    TocEntry {
        title,
        page_index,
        children,
    }
}

fn rotate_rect_for_page(r: NormalizedRect, rotation: PdfPageRenderRotation) -> NormalizedRect {
    let rotate_pt = |x: f32, y: f32| -> (f32, f32) {
        match rotation {
            PdfPageRenderRotation::None => (x, y),
            PdfPageRenderRotation::Degrees90 => (1.0 - y, x),
            PdfPageRenderRotation::Degrees180 => (1.0 - x, 1.0 - y),
            PdfPageRenderRotation::Degrees270 => (y, 1.0 - x),
        }
    };
    let (ax, ay) = rotate_pt(r.x0, r.y0);
    let (bx, by) = rotate_pt(r.x1, r.y1);
    NormalizedRect {
        x0: ax.min(bx).clamp(0.0, 1.0),
        y0: ay.min(by).clamp(0.0, 1.0),
        x1: ax.max(bx).clamp(0.0, 1.0),
        y1: ay.max(by).clamp(0.0, 1.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn sha256_matches_known_vector() {
        let mut path = std::env::temp_dir();
        path.push(format!("book_core_sha256_test_{}.tmp", std::process::id()));
        {
            let mut file = File::create(&path).unwrap();
            file.write_all(b"abc").unwrap();
        }
        let hex = compute_file_sha256(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(
            hex,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn pdfium_candidate_paths_follow_expected_precedence() {
        let exe = if cfg!(target_os = "windows") {
            Path::new(r"C:\Program Files\Bifolia\bifolia.exe")
        } else if cfg!(target_os = "macos") {
            Path::new("/Applications/Bifolia.app/Contents/MacOS/bifolia")
        } else {
            Path::new("/usr/bin/bifolia")
        };
        let env_custom = if cfg!(target_os = "windows") {
            r"C:\custom\pdfium.dll"
        } else if cfg!(target_os = "macos") {
            "/custom/libpdfium.dylib"
        } else {
            "/custom/libpdfium.so"
        };
        let candidates = pdfium_candidate_paths(Some(env_custom), Some(exe));
        let lib_name = Pdfium::pdfium_platform_library_name();

        assert_eq!(candidates[0].1, PathBuf::from(env_custom));
        if cfg!(target_os = "windows") {
            assert_eq!(candidates.len(), 2);
            assert_eq!(
                candidates[1].1,
                PathBuf::from(r"C:\Program Files\Bifolia").join(&lib_name)
            );
        } else if cfg!(target_os = "macos") {
            assert_eq!(candidates.len(), 4);
            assert_eq!(
                candidates[1].1,
                PathBuf::from("/Applications/Bifolia.app/Contents/MacOS").join(&lib_name)
            );
            assert_eq!(
                candidates[2].1,
                PathBuf::from("/Applications/Bifolia.app/Contents/Frameworks").join(&lib_name)
            );
            assert_eq!(
                candidates[3].1,
                PathBuf::from("/Applications/Bifolia.app/Contents/lib/bifolia").join(&lib_name)
            );
        } else {
            assert_eq!(candidates.len(), 3);
            assert_eq!(candidates[1].1, PathBuf::from("/usr/bin").join(&lib_name));
            assert_eq!(
                candidates[2].1,
                PathBuf::from("/usr/lib/bifolia").join(&lib_name)
            );
        }
    }
}

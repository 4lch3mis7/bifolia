//! Headless core library for Bifolia (local-first 3D PDF book reader).
//!
//! Contains zero GPU or windowing dependencies so document parsing,
//! caching, search, and persistence logic stay easy to test.

pub mod cache;
pub mod document;
pub mod error;
pub mod highlight;
pub mod ocr;
pub mod pdf;
pub mod store;
pub mod text;

pub use cache::{
    DocumentMetadata, MipChain, MipLevel, PageCache, PageKey, PendingSwitch, Priority,
    RenderedPage, SearchUpdate, build_mip_chain_box,
};
pub use document::{
    CharBox, Document, NormalizedRect, PageSize, SearchMatch, SpreadLayout, TextBox, TocEntry,
};
pub use error::{CoreError, Result};
pub use highlight::{
    HighlightAction, HighlightColor, HighlightUndoStack, TextHighlight, hit_test_highlight,
};
pub use ocr::{
    OCR_MAX_DIM_PX, OCR_MIN_CONF, OCR_TARGET_DPI, OcrCapabilities, PREFERRED_OCR_LANGS,
    detect_ocr_capabilities, encode_grayscale_png, ocr_render_dimensions, parse_tesseract_tsv,
    probe_tesseract, run_tesseract_tsv,
};
pub use pdf::{PdfDocument, compute_file_sha256, load_pdfium, pdfium_candidate_paths};
pub use store::{
    AppConfig, Bookmark, ReaderStore, ReadingMood, ReadingProgress, RecentBook, default_config_dir,
    default_config_path, default_data_dir, default_db_path, legacy_db_path,
    migrate_legacy_db_if_needed,
};
pub use text::{PageTextLayer, TextPos, TextRect, TextSource, TextWord, normalize_pdf_bounds};

//! Headless core library for Bifolia (local-first 3D PDF book reader).
//!
//! Contains zero GPU or windowing dependencies so document parsing,
//! caching, and persistence logic stay easy to test.

pub mod annotations;
pub mod cache;
pub mod document;
pub mod error;
pub mod pdf;
pub mod store;

pub use annotations::{
    AnnotationAction, AnnotationHistory, AnnotationKind, AnnotationRecord, ExportBundle,
    composite_annotations,
};
pub use cache::{
    DocumentMetadata, MipChain, MipLevel, PageCache, PageKey, Priority, RenderedPage,
    build_mip_chain_box,
};
pub use document::{
    CharBox, Document, NormalizedRect, PageSize, PageTextLayer, SpreadLayout, TextBox, TocEntry,
    WordBox,
};
pub use error::{CoreError, Result};
pub use pdf::{PdfDocument, compute_file_sha256, load_pdfium, pdfium_candidate_paths};
pub use store::{
    AppConfig, Bookmark, ReaderStore, ReadingProgress, RecentBook, default_config_dir,
    default_config_path, default_data_dir, default_db_path, legacy_db_path,
    migrate_legacy_db_if_needed,
};

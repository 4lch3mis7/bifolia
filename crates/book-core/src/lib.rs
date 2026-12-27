//! Headless core library for the 3D PDF book reader.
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
pub use pdf::{PdfDocument, compute_file_sha256, load_pdfium};
pub use store::{Bookmark, ReaderStore, ReadingProgress, default_db_path};

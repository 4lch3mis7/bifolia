//! Headless core library for the 3D PDF book reader.
//!
//! Contains zero GPU or windowing dependencies so document parsing,
//! caching, and persistence logic stay easy to test.

pub mod cache;
pub mod document;
pub mod error;
pub mod pdf;
pub mod store;

pub use cache::{DocumentMetadata, PageCache, PageKey, Priority, RenderedPage};
pub use document::{Document, NormalizedRect, PageSize, SpreadLayout, TextBox, TocEntry};
pub use error::{CoreError, Result};
pub use pdf::{PdfDocument, compute_file_sha256, load_pdfium};
pub use store::{Bookmark, ReadingProgress, ReaderStore, default_db_path};

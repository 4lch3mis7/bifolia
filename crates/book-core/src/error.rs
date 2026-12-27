use std::path::PathBuf;
use thiserror::Error;

/// Errors produced by `book-core`.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error(
        "failed to load PDFium library (tried: {tried_list}). \
         Download a full libpdfium.so from https://github.com/bblanchon/pdfium-binaries/releases \
         (or install your distro's pdfium package) and set PDFIUM_LIB_PATH=/path/to/libpdfium.so \
         (note: LibreOffice's libpdfiumlo.so is a stripped build missing FPDF_ImportPagesByIndex). \
         Detail: {detail}",
        tried_list = .tried.join(", ")
    )]
    PdfiumNotFound { tried: Vec<String>, detail: String },

    #[error("failed to open document '{path}': {detail}")]
    OpenDocument { path: PathBuf, detail: String },

    #[error("page index {index} is out of range (document has {page_count} pages)")]
    PageOutOfRange { index: usize, page_count: usize },

    #[error("failed to render page {index}: {detail}")]
    RenderPage { index: usize, detail: String },

    #[error("failed to extract text boxes from page {index}: {detail}")]
    ExtractText { index: usize, detail: String },

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("background page cache worker thread disconnected unexpectedly")]
    CacheChannelClosed,

    #[error("local database error: {0}")]
    Storage(String),
}

pub type Result<T> = std::result::Result<T, CoreError>;

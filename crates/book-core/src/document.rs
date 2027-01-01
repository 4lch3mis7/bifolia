use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::error::Result;
pub use crate::text::{PageTextLayer, TextPos, TextRect, TextSource, TextWord};

/// Normalized rectangle in `[0.0, 1.0]` page coordinates with top-left origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

/// Extracted text run and its normalized bounding box on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextBox {
    pub text: String,
    pub rect: NormalizedRect,
}

/// Single extracted glyph and its normalized top-left `[0.0, 1.0]` bounding box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CharBox {
    pub ch: char,
    pub rect: NormalizedRect,
}

/// A single search match on a page with per-line highlight quads in normalized UV coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    pub page_index: usize,
    pub rects: Vec<NormalizedRect>,
}

/// Table-of-contents entry (nested tree).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TocEntry {
    pub title: String,
    pub page_index: usize,
    pub children: Vec<TocEntry>,
}

/// Intrinsic page dimensions (in points for PDFs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageSize {
    pub width: f32,
    pub height: f32,
}

impl PageSize {
    /// Width-to-height aspect ratio, falling back to US Letter (~0.7727) if invalid.
    pub fn aspect_ratio(&self) -> f32 {
        if self.height > 0.0 && self.width > 0.0 {
            self.width / self.height
        } else {
            8.5 / 11.0
        }
    }
}

/// Abstraction over a paginated document format (PDF now; EPUB/CBZ later).
pub trait Document {
    /// Total number of pages in the document.
    fn page_count(&self) -> usize;

    /// Intrinsic page dimensions in format-native units (points for PDF).
    fn page_size(&self, index: usize) -> Result<PageSize>;

    /// Rasterize the page at `index` into an RGBA image of at most `width` × `height`.
    fn render_page(&self, index: usize, width: u32, height: u32) -> Result<RgbaImage>;

    /// Extract text boxes in normalized top-left `[0.0, 1.0]` coordinates.
    fn extract_text_boxes(&self, index: usize) -> Result<Vec<TextBox>>;

    /// Extract reading-order character and word boxes for precise highlighting.
    fn extract_text_layer(&self, _index: usize) -> Result<PageTextLayer> {
        Ok(PageTextLayer::default())
    }

    /// Hierarchical table of contents / bookmarks embedded in the document.
    fn toc(&self) -> Vec<TocEntry>;

    /// Lowercase hex SHA-256 fingerprint of the document file.
    fn sha256_hex(&self) -> &str;

    /// Optional document title metadata.
    fn title(&self) -> Option<&str>;
}

/// Book-style two-page spread pairing helper.
///
/// Spread 0 displays the front cover on the right: `(None, Some(0))`.
/// Subsequent spreads pair facing pages: `(Some(1), Some(2))`, `(Some(3), Some(4))`, ...
/// If the total page count is even, the final spread displays `(Some(last), None)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpreadLayout {
    page_count: usize,
}

impl SpreadLayout {
    pub fn new(page_count: usize) -> Self {
        Self { page_count }
    }

    pub fn page_count(&self) -> usize {
        self.page_count
    }

    /// Total number of spreads for this document.
    pub fn spread_count(&self) -> usize {
        if self.page_count == 0 {
            return 0;
        }
        // Spread 0 holds page 0 on the right. Remaining pages pair into twos.
        1 + (self.page_count - 1).div_ceil(2)
    }

    /// Returns `(left_page, right_page)` indices for `spread_index`.
    pub fn pages_for_spread(&self, spread_index: usize) -> (Option<usize>, Option<usize>) {
        if self.page_count == 0 || spread_index >= self.spread_count() {
            return (None, None);
        }
        if spread_index == 0 {
            return (None, Some(0));
        }
        let left = 2 * spread_index - 1;
        let right = left + 1;
        (
            (left < self.page_count).then_some(left),
            (right < self.page_count).then_some(right),
        )
    }

    /// Returns the spread index that displays `page_index`.
    pub fn spread_for_page(&self, page_index: usize) -> usize {
        if page_index == 0 || self.page_count == 0 {
            0
        } else {
            let clamped = page_index.min(self.page_count.saturating_sub(1));
            clamped.div_ceil(2)
        }
    }

    /// Clamp any spread index into the valid range.
    pub fn clamp_spread(&self, spread_index: usize) -> usize {
        let count = self.spread_count();
        if count == 0 {
            0
        } else {
            spread_index.min(count - 1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_layout_empty() {
        let layout = SpreadLayout::new(0);
        assert_eq!(layout.spread_count(), 0);
        assert_eq!(layout.pages_for_spread(0), (None, None));
    }

    #[test]
    fn spread_layout_single_page() {
        let layout = SpreadLayout::new(1);
        assert_eq!(layout.spread_count(), 1);
        assert_eq!(layout.pages_for_spread(0), (None, Some(0)));
        assert_eq!(layout.spread_for_page(0), 0);
    }

    #[test]
    fn spread_layout_even_pages() {
        let layout = SpreadLayout::new(4);
        assert_eq!(layout.spread_count(), 3);
        assert_eq!(layout.pages_for_spread(0), (None, Some(0)));
        assert_eq!(layout.pages_for_spread(1), (Some(1), Some(2)));
        assert_eq!(layout.pages_for_spread(2), (Some(3), None));
        assert_eq!(layout.spread_for_page(1), 1);
        assert_eq!(layout.spread_for_page(2), 1);
        assert_eq!(layout.spread_for_page(3), 2);
    }

    #[test]
    fn spread_layout_odd_pages() {
        let layout = SpreadLayout::new(5);
        assert_eq!(layout.spread_count(), 3);
        assert_eq!(layout.pages_for_spread(0), (None, Some(0)));
        assert_eq!(layout.pages_for_spread(1), (Some(1), Some(2)));
        assert_eq!(layout.pages_for_spread(2), (Some(3), Some(4)));
        assert_eq!(layout.spread_for_page(4), 2);
    }
}

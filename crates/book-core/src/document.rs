use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::error::Result;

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

/// Grouped word box referencing its `[char_start, char_end)` slice in [`PageTextLayer::chars`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WordBox {
    pub text: String,
    pub rect: NormalizedRect,
    pub char_start: usize,
    pub char_end: usize,
}

/// A single search match on a page with per-line highlight quads in normalized UV coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    pub page_index: usize,
    pub rects: Vec<NormalizedRect>,
}

/// Cached per-page character/word text geometry in reading order (visual top-left UV space).
#[derive(Debug, Clone, Default)]
pub struct PageTextLayer {
    pub chars: Vec<CharBox>,
    pub words: Vec<WordBox>,
}

impl PageTextLayer {
    /// Build a [`PageTextLayer`] by grouping contiguous non-whitespace characters into words.
    pub fn from_chars(chars: Vec<CharBox>) -> Self {
        let mut words = Vec::new();
        let mut start: Option<usize> = None;
        let mut word_text = String::new();
        let mut word_rect: Option<NormalizedRect> = None;

        for (i, cb) in chars.iter().enumerate() {
            let is_break = cb.ch.is_whitespace() || cb.ch == '\0';
            if is_break {
                if let (Some(s), Some(r)) = (start.take(), word_rect.take()) {
                    words.push(WordBox {
                        text: std::mem::take(&mut word_text),
                        rect: r,
                        char_start: s,
                        char_end: i,
                    });
                }
                continue;
            }

            // Break word if a line wrap or large horizontal jump occurred between consecutive glyphs.
            if let Some(prev_r) = word_rect {
                let prev_mid_y = (prev_r.y0 + prev_r.y1) * 0.5;
                let curr_mid_y = (cb.rect.y0 + cb.rect.y1) * 0.5;
                let line_h = (prev_r.y1 - prev_r.y0)
                    .max(cb.rect.y1 - cb.rect.y0)
                    .max(0.008);
                let line_jump = (curr_mid_y - prev_mid_y).abs() > line_h * 0.75;
                let horiz_gap = cb.rect.x0 - prev_r.x1 > line_h * 0.9;
                if (line_jump || horiz_gap)
                    && let Some(s) = start.take()
                {
                    words.push(WordBox {
                        text: std::mem::take(&mut word_text),
                        rect: prev_r,
                        char_start: s,
                        char_end: i,
                    });
                    word_rect = None;
                }
            }

            if start.is_none() {
                start = Some(i);
            }
            word_text.push(cb.ch);
            word_rect = Some(match word_rect {
                Some(r) => union_rect(r, cb.rect),
                None => cb.rect,
            });
        }

        if let (Some(s), Some(r)) = (start, word_rect) {
            words.push(WordBox {
                text: word_text,
                rect: r,
                char_start: s,
                char_end: chars.len(),
            });
        }

        Self { chars, words }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Find the word under `(u, v)` with slight comfortable hit padding.
    pub fn word_at(&self, u: f32, v: f32) -> Option<&WordBox> {
        let pad_x = 0.004;
        let pad_y = 0.003;
        self.words.iter().find(|w| {
            u >= w.rect.x0 - pad_x
                && u <= w.rect.x1 + pad_x
                && v >= w.rect.y0 - pad_y
                && v <= w.rect.y1 + pad_y
        })
    }

    /// Find the character index nearest to `(u, v)` for reading-order drag selection.
    pub fn char_index_at(&self, u: f32, v: f32) -> Option<usize> {
        if self.chars.is_empty() {
            return None;
        }
        let mut best: Option<(f32, usize)> = None;
        for (i, cb) in self.chars.iter().enumerate() {
            if cb.ch.is_whitespace() {
                continue;
            }
            let r = cb.rect;
            let cx = (r.x0 + r.x1) * 0.5;
            let cy = (r.y0 + r.y1) * 0.5;
            // Strongly prefer matching the right vertical line before horizontal proximity.
            let dy = (v - cy).abs();
            let dx = (u - cx).abs();
            let dist = dy * 4.5 + dx;
            if best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, i));
            }
        }
        best.map(|(_, idx)| idx)
    }

    /// Merge characters in reading order `[min(a, b)..=max(a, b)]` into clean per-line rectangles.
    pub fn selection_between(&self, a: usize, b: usize) -> (Vec<NormalizedRect>, String) {
        if self.chars.is_empty() {
            return (Vec::new(), String::new());
        }
        let start = a.min(b).min(self.chars.len() - 1);
        let end = a.max(b).min(self.chars.len() - 1);

        let mut rects: Vec<NormalizedRect> = Vec::new();
        let mut text = String::new();
        let mut current_line: Option<NormalizedRect> = None;

        for cb in &self.chars[start..=end] {
            if cb.ch == '\r' {
                continue;
            }
            if cb.ch == '\n' {
                if let Some(line) = current_line.take() {
                    rects.push(line);
                }
                if !text.ends_with(' ') && !text.is_empty() {
                    text.push(' ');
                }
                continue;
            }
            text.push(cb.ch);
            if cb.ch.is_whitespace() {
                continue;
            }
            let r = cb.rect;
            if let Some(line) = current_line {
                let line_mid_y = (line.y0 + line.y1) * 0.5;
                let char_mid_y = (r.y0 + r.y1) * 0.5;
                let line_h = (line.y1 - line.y0).max(r.y1 - r.y0).max(0.008);
                let same_line = (char_mid_y - line_mid_y).abs() <= line_h * 0.72;
                let gap_ok = (r.x0 - line.x1) <= line_h * 2.2;
                if same_line && gap_ok {
                    current_line = Some(union_rect(line, r));
                } else {
                    rects.push(line);
                    current_line = Some(r);
                }
            } else {
                current_line = Some(r);
            }
        }
        if let Some(line) = current_line {
            rects.push(line);
        }

        (rects, text.trim().to_string())
    }

    /// Find all case-insensitive substring matches of `query` on this page, returning clean
    /// per-line normalized UV rectangles for each match.
    pub fn find_matches(&self, query: &str) -> Vec<Vec<NormalizedRect>> {
        let needle: String = query
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if needle.is_empty() || self.chars.is_empty() {
            return Vec::new();
        }

        // Build normalized haystack string alongside a byte-offset -> char_index table.
        let mut haystack = String::with_capacity(self.chars.len());
        let mut byte_to_char: Vec<usize> = Vec::with_capacity(self.chars.len());
        let mut pending_space = false;

        for (idx, cb) in self.chars.iter().enumerate() {
            if cb.ch == '\r' || cb.ch == '\0' {
                continue;
            }
            if cb.ch.is_whitespace() {
                if !haystack.is_empty() {
                    pending_space = true;
                }
                continue;
            }
            if pending_space {
                haystack.push(' ');
                byte_to_char.push(idx);
                pending_space = false;
            }
            for lc in cb.ch.to_lowercase() {
                let len = lc.len_utf8();
                haystack.push(lc);
                for _ in 0..len {
                    byte_to_char.push(idx);
                }
            }
        }

        if haystack.is_empty() || needle.len() > haystack.len() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        let mut offset = 0usize;
        while let Some(rel) = haystack[offset..].find(&needle) {
            let start_b = offset + rel;
            let end_b = start_b + needle.len();
            if let (Some(&c_start), Some(&c_end)) = (
                byte_to_char.get(start_b),
                byte_to_char.get(end_b.saturating_sub(1)),
            ) {
                let (rects, _) = self.selection_between(c_start, c_end);
                if !rects.is_empty() {
                    matches.push(rects);
                }
            }
            // Advance past this match without overlapping on identical substring start.
            offset = end_b;
        }

        matches
    }
}

#[inline]
fn union_rect(a: NormalizedRect, b: NormalizedRect) -> NormalizedRect {
    NormalizedRect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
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

    #[test]
    fn text_layer_groups_words_and_merges_per_line_selection() {
        let make = |ch, x0, y0, x1, y1| CharBox {
            ch,
            rect: NormalizedRect { x0, y0, x1, y1 },
        };
        let chars = vec![
            make('H', 0.10, 0.10, 0.12, 0.12),
            make('i', 0.12, 0.10, 0.14, 0.12),
            make(' ', 0.14, 0.10, 0.15, 0.12),
            make('a', 0.15, 0.10, 0.17, 0.12),
            make('b', 0.17, 0.10, 0.19, 0.12),
            make('\n', 0.19, 0.10, 0.20, 0.12),
            make('z', 0.10, 0.15, 0.12, 0.17),
        ];
        let layer = PageTextLayer::from_chars(chars);
        assert_eq!(layer.words.len(), 3);
        assert_eq!(layer.words[0].text, "Hi");
        assert_eq!(
            layer.word_at(0.11, 0.11).map(|w| w.text.as_str()),
            Some("Hi")
        );

        let (rects, text) = layer.selection_between(0, 6);
        assert_eq!(rects.len(), 2); // two clean per-line rects, never merged vertically
        assert_eq!(text, "Hi ab z");

        // Case-insensitive search across whitespace/newlines yields clean per-line rects.
        let found = layer.find_matches("ab z");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].len(), 2);
        assert!(layer.find_matches("missing").is_empty());
        assert!(layer.find_matches("   ").is_empty());
    }
}

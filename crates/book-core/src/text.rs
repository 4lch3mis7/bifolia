use serde::{Deserialize, Serialize};

use crate::document::{CharBox, NormalizedRect};

/// Normalized rectangle in top-left `[0.0, 1.0]` page UV coordinates (`u0 <= u1`, `v0 <= v1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextRect {
    pub u0: f32,
    pub v0: f32,
    pub u1: f32,
    pub v1: f32,
}

impl TextRect {
    /// Construct a clamped, ordered UV rectangle in `[0.0, 1.0]`.
    pub fn new(u0: f32, v0: f32, u1: f32, v1: f32) -> Self {
        let cu0 = sanitize_unit(u0);
        let cv0 = sanitize_unit(v0);
        let cu1 = sanitize_unit(u1);
        let cv1 = sanitize_unit(v1);
        Self {
            u0: cu0.min(cu1),
            v0: cv0.min(cv1),
            u1: cu0.max(cu1),
            v1: cv0.max(cv1),
        }
    }

    pub fn from_normalized(r: NormalizedRect) -> Self {
        Self::new(r.x0, r.y0, r.x1, r.y1)
    }

    pub fn to_normalized(self) -> NormalizedRect {
        NormalizedRect {
            x0: self.u0,
            y0: self.v0,
            x1: self.u1,
            y1: self.v1,
        }
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            u0: self.u0.min(other.u0),
            v0: self.v0.min(other.v0),
            u1: self.u1.max(other.u1),
            v1: self.v1.max(other.v1),
        }
    }

    #[inline]
    pub fn width(self) -> f32 {
        (self.u1 - self.u0).max(0.0)
    }

    #[inline]
    pub fn height(self) -> f32 {
        (self.v1 - self.v0).max(0.0)
    }

    #[inline]
    pub fn center_u(self) -> f32 {
        (self.u0 + self.u1) * 0.5
    }

    #[inline]
    pub fn center_v(self) -> f32 {
        (self.v0 + self.v1) * 0.5
    }

    #[inline]
    fn contains_padded(self, u: f32, v: f32, pad_u: f32, pad_v: f32) -> bool {
        u >= self.u0 - pad_u && u <= self.u1 + pad_u && v >= self.v0 - pad_v && v <= self.v1 + pad_v
    }
}

#[inline]
fn sanitize_unit(val: f32) -> f32 {
    if val.is_finite() {
        val.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Origin of extracted page text geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextSource {
    #[default]
    Native,
    Ocr,
}

/// Reading-order word with line/block grouping and optional per-character UV bounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextWord {
    pub rect: TextRect,
    pub text: String,
    pub line_id: u32,
    pub block_id: u32,
    /// Per-character UV bounds aligned with `text.chars()` when available (native PDF text);
    /// empty for word-level sources (e.g., OCR fallback).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub char_rects: Vec<TextRect>,
}

/// Reading-order cursor position within a [`PageTextLayer`].
///
/// `char_idx` is a Unicode scalar (`char`) index within `words[word_idx].text`,
/// never a UTF-8 byte offset. `None` represents a whole word (for word-level OCR sources).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextPos {
    pub word_idx: usize,
    pub char_idx: Option<usize>,
}

impl PartialOrd for TextPos {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TextPos {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.word_idx
            .cmp(&other.word_idx)
            .then_with(|| self.char_idx.unwrap_or(0).cmp(&other.char_idx.unwrap_or(0)))
    }
}

/// Canonical per-page reading-order text geometry in top-left normalized `[0.0, 1.0]` UV space.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PageTextLayer {
    pub page_index: usize,
    pub words: Vec<TextWord>,
    #[serde(default)]
    pub source: TextSource,
}

impl PageTextLayer {
    /// Minimum non-whitespace character count required for a page to be considered native text.
    pub const USABLE_TEXT_MIN_CHARS: usize = 10;

    pub fn empty(page_index: usize) -> Self {
        Self {
            page_index,
            words: Vec::new(),
            source: TextSource::Native,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Build a [`PageTextLayer`] by grouping reading-order characters into words, lines, and blocks.
    pub fn from_chars(page_index: usize, chars: Vec<CharBox>) -> Self {
        let mut words: Vec<TextWord> = Vec::new();
        let mut word_text = String::new();
        let mut word_char_rects: Vec<TextRect> = Vec::new();
        let mut word_rect: Option<TextRect> = None;

        let mut block_id: u32 = 0;
        let mut line_id: u32 = 0;
        let mut has_emitted_word = false;
        let mut last_line_rect: Option<TextRect> = None;
        let mut pending_newlines: u32 = 0;

        let flush_word = |words: &mut Vec<TextWord>,
                          word_text: &mut String,
                          word_char_rects: &mut Vec<TextRect>,
                          word_rect: &mut Option<TextRect>,
                          last_line_rect: &mut Option<TextRect>,
                          has_emitted_word: &mut bool,
                          block_id: &mut u32,
                          line_id: &mut u32,
                          pending_newlines: &mut u32| {
            let Some(rect) = word_rect.take() else {
                return;
            };
            if *has_emitted_word {
                let prev_line = *last_line_rect;
                let (line_break, block_break) = classify_break(prev_line, rect, *pending_newlines);
                if block_break {
                    *block_id = block_id.saturating_add(1);
                    *line_id = line_id.saturating_add(1);
                } else if line_break {
                    *line_id = line_id.saturating_add(1);
                }
            }

            words.push(TextWord {
                rect,
                text: std::mem::take(word_text),
                line_id: *line_id,
                block_id: *block_id,
                char_rects: std::mem::take(word_char_rects),
            });
            *last_line_rect = Some(match *last_line_rect {
                Some(prev) if *pending_newlines == 0 && !is_new_line_geom(prev, rect) => {
                    prev.union(rect)
                }
                _ => rect,
            });
            *pending_newlines = 0;
            *has_emitted_word = true;
        };

        for cb in chars {
            if cb.ch == '\r' || cb.ch == '\0' {
                continue;
            }
            if cb.ch == '\n' {
                flush_word(
                    &mut words,
                    &mut word_text,
                    &mut word_char_rects,
                    &mut word_rect,
                    &mut last_line_rect,
                    &mut has_emitted_word,
                    &mut block_id,
                    &mut line_id,
                    &mut pending_newlines,
                );
                pending_newlines = pending_newlines.saturating_add(1);
                continue;
            }
            if cb.ch.is_whitespace() {
                flush_word(
                    &mut words,
                    &mut word_text,
                    &mut word_char_rects,
                    &mut word_rect,
                    &mut last_line_rect,
                    &mut has_emitted_word,
                    &mut block_id,
                    &mut line_id,
                    &mut pending_newlines,
                );
                continue;
            }

            let rect = TextRect::from_normalized(cb.rect);
            if let Some(prev_r) = word_rect {
                let line_h = prev_r.height().max(rect.height()).max(0.008);
                let line_jump = (rect.center_v() - prev_r.center_v()).abs() > line_h * 0.72;
                let horiz_gap = rect.u0 - prev_r.u1 > line_h * 0.85;
                let carriage_return = rect.u0 < prev_r.u0 - line_h * 1.5;
                if line_jump || horiz_gap || carriage_return {
                    flush_word(
                        &mut words,
                        &mut word_text,
                        &mut word_char_rects,
                        &mut word_rect,
                        &mut last_line_rect,
                        &mut has_emitted_word,
                        &mut block_id,
                        &mut line_id,
                        &mut pending_newlines,
                    );
                }
            }

            word_text.push(cb.ch);
            word_char_rects.push(rect);
            word_rect = Some(match word_rect {
                Some(r) => r.union(rect),
                None => rect,
            });
        }

        flush_word(
            &mut words,
            &mut word_text,
            &mut word_char_rects,
            &mut word_rect,
            &mut last_line_rect,
            &mut has_emitted_word,
            &mut block_id,
            &mut line_id,
            &mut pending_newlines,
        );

        Self {
            page_index,
            words,
            source: TextSource::Native,
        }
    }

    /// Returns `true` when the page contains at least 10 non-whitespace characters.
    pub fn has_usable_text(&self) -> bool {
        let mut count = 0usize;
        for w in &self.words {
            count += w.text.chars().filter(|c| !c.is_whitespace()).count();
            if count >= Self::USABLE_TEXT_MIN_CHARS {
                return true;
            }
        }
        false
    }

    /// First reading-order position on this page, if non-empty.
    pub fn first_pos(&self) -> Option<TextPos> {
        let w = self.words.first()?;
        let char_idx = if w.char_rects.is_empty() {
            None
        } else {
            Some(0)
        };
        Some(TextPos {
            word_idx: 0,
            char_idx,
        })
    }

    /// Last reading-order position on this page, if non-empty.
    pub fn last_pos(&self) -> Option<TextPos> {
        let last_idx = self.words.len().checked_sub(1)?;
        let w = &self.words[last_idx];
        let char_idx = if w.char_rects.is_empty() {
            None
        } else {
            w.text.chars().count().checked_sub(1)
        };
        Some(TextPos {
            word_idx: last_idx,
            char_idx,
        })
    }

    /// Hit-test normalized top-left page UV coordinates `(u, v)` in reading order.
    ///
    /// Prefers exact (slightly padded) word hits and snaps gracefully to the nearest line
    /// and word/character when the pointer drifts into line spacing or margins.
    pub fn hit_test(&self, u: f32, v: f32) -> Option<TextPos> {
        if self.words.is_empty() || !u.is_finite() || !v.is_finite() {
            return None;
        }
        let pu = u.clamp(0.0, 1.0);
        let pv = v.clamp(0.0, 1.0);

        let pad_u = 0.004;
        let pad_v = 0.003;
        let word_idx = self
            .words
            .iter()
            .position(|w| w.rect.contains_padded(pu, pv, pad_u, pad_v))
            .unwrap_or_else(|| {
                let mut best: (f32, usize) = (f32::INFINITY, 0);
                for (i, w) in self.words.iter().enumerate() {
                    let du = (w.rect.u0 - pu).max(pu - w.rect.u1).max(0.0);
                    let dv = (w.rect.v0 - pv).max(pv - w.rect.v1).max(0.0);
                    // Strongly favor matching the line vertically before horizontal proximity.
                    let dist = dv * 4.5 + du;
                    if dist < best.0 {
                        best = (dist, i);
                    }
                }
                best.1
            });

        let word = &self.words[word_idx];
        if word.char_rects.is_empty() {
            return Some(TextPos {
                word_idx,
                char_idx: None,
            });
        }

        let char_count = word.text.chars().count();
        let usable = word.char_rects.len().min(char_count);
        if usable == 0 {
            return Some(TextPos {
                word_idx,
                char_idx: None,
            });
        }

        let mut best_char: (f32, usize) = (f32::INFINITY, 0);
        for (ci, r) in word.char_rects.iter().take(usable).enumerate() {
            let du = (pu - r.center_u()).abs();
            let dv = (pv - r.center_v()).abs();
            let dist = dv * 2.0 + du;
            if dist < best_char.0 {
                best_char = (dist, ci);
            }
        }

        Some(TextPos {
            word_idx,
            char_idx: Some(best_char.1),
        })
    }

    /// Return `(start, end)` covering the entire word containing `pos`.
    pub fn word_range(&self, pos: TextPos) -> Option<(TextPos, TextPos)> {
        let word = self.words.get(pos.word_idx)?;
        if word.char_rects.is_empty() {
            let p = TextPos {
                word_idx: pos.word_idx,
                char_idx: None,
            };
            return Some((p, p));
        }
        let last_char = word.text.chars().count().saturating_sub(1);
        Some((
            TextPos {
                word_idx: pos.word_idx,
                char_idx: Some(0),
            },
            TextPos {
                word_idx: pos.word_idx,
                char_idx: Some(last_char),
            },
        ))
    }

    /// Return `(start, end)` covering all contiguous words on the same `(block_id, line_id)`.
    pub fn line_range(&self, pos: TextPos) -> Option<(TextPos, TextPos)> {
        let anchor = self.words.get(pos.word_idx)?;
        let key = (anchor.block_id, anchor.line_id);

        let mut first = pos.word_idx;
        while first > 0 {
            let prev = &self.words[first - 1];
            if (prev.block_id, prev.line_id) == key {
                first -= 1;
            } else {
                break;
            }
        }

        let mut last = pos.word_idx;
        while last + 1 < self.words.len() {
            let next = &self.words[last + 1];
            if (next.block_id, next.line_id) == key {
                last += 1;
            } else {
                break;
            }
        }

        let start = if self.words[first].char_rects.is_empty() {
            TextPos {
                word_idx: first,
                char_idx: None,
            }
        } else {
            TextPos {
                word_idx: first,
                char_idx: Some(0),
            }
        };
        let end = if self.words[last].char_rects.is_empty() {
            TextPos {
                word_idx: last,
                char_idx: None,
            }
        } else {
            let last_char = self.words[last].text.chars().count().saturating_sub(1);
            TextPos {
                word_idx: last,
                char_idx: Some(last_char),
            }
        };
        Some((start, end))
    }

    /// Return merged per-line selection rectangles for all selected spans between `start` and `end`.
    ///
    /// Spans sharing the same `(block_id, line_id)` are unioned into a single continuous band.
    pub fn range_rects(&self, start: TextPos, end: TextPos) -> Vec<TextRect> {
        let Some((s, e)) = self.normalize_span(start, end) else {
            return Vec::new();
        };

        let mut rects: Vec<TextRect> = Vec::new();
        let mut active_line: Option<((u32, u32), TextRect)> = None;

        for (wi, word) in self
            .words
            .iter()
            .enumerate()
            .skip(s.word_idx)
            .take(e.word_idx - s.word_idx + 1)
        {
            let span_rect = word_span_rect(word, wi, s, e);
            let line_key = (word.block_id, word.line_id);
            if let Some((cur_key, cur_rect)) = active_line {
                if cur_key == line_key {
                    active_line = Some((cur_key, cur_rect.union(span_rect)));
                } else {
                    rects.push(cur_rect);
                    active_line = Some((line_key, span_rect));
                }
            } else {
                active_line = Some((line_key, span_rect));
            }
        }

        if let Some((_, cur_rect)) = active_line {
            rects.push(cur_rect);
        }
        rects
    }

    /// Reconstruct clean UTF-8 text between `start` and `end` in reading order,
    /// inserting spaces between words on the same line and `\n` between lines/blocks.
    pub fn extract_text(&self, start: TextPos, end: TextPos) -> String {
        let Some((s, e)) = self.normalize_span(start, end) else {
            return String::new();
        };

        let mut out = String::new();
        let mut prev_line: Option<(u32, u32)> = None;

        for (wi, word) in self
            .words
            .iter()
            .enumerate()
            .skip(s.word_idx)
            .take(e.word_idx - s.word_idx + 1)
        {
            let line_key = (word.block_id, word.line_id);
            if let Some(prev) = prev_line {
                if prev != line_key {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            prev_line = Some(line_key);

            let char_count = word.text.chars().count();
            if char_count == 0 {
                continue;
            }
            let (c_start, c_end) = word_char_bounds(word, wi, s, e, char_count);
            if c_start <= c_end {
                for ch in word.text.chars().skip(c_start).take(c_end - c_start + 1) {
                    out.push(ch);
                }
            }
        }

        out
    }

    /// Find all case-insensitive substring matches of `query` on this page, returning clean
    /// per-line normalized UV rectangles for each match.
    pub fn find_matches(&self, query: &str) -> Vec<Vec<NormalizedRect>> {
        let needle: String = query
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        if needle.is_empty() || self.words.is_empty() {
            return Vec::new();
        }

        let mut haystack = String::new();
        let mut byte_to_pos: Vec<TextPos> = Vec::new();

        for (wi, word) in self.words.iter().enumerate() {
            if wi > 0 && !haystack.is_empty() {
                haystack.push(' ');
                byte_to_pos.push(TextPos {
                    word_idx: wi,
                    char_idx: (!word.char_rects.is_empty()).then_some(0),
                });
            }
            for (ci, ch) in word.text.chars().enumerate() {
                let pos = TextPos {
                    word_idx: wi,
                    char_idx: (!word.char_rects.is_empty()).then_some(ci),
                };
                for lc in ch.to_lowercase() {
                    let len = lc.len_utf8();
                    haystack.push(lc);
                    for _ in 0..len {
                        byte_to_pos.push(pos);
                    }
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
            if let (Some(&p_start), Some(&p_end)) = (
                byte_to_pos.get(start_b),
                byte_to_pos.get(end_b.saturating_sub(1)),
            ) {
                let rects: Vec<NormalizedRect> = self
                    .range_rects(p_start, p_end)
                    .into_iter()
                    .map(TextRect::to_normalized)
                    .collect();
                if !rects.is_empty() {
                    matches.push(rects);
                }
            }
            offset = end_b;
        }

        matches
    }

    fn normalize_span(&self, a: TextPos, b: TextPos) -> Option<(TextPos, TextPos)> {
        if self.words.is_empty() {
            return None;
        }
        let max_w = self.words.len() - 1;
        let clamp = |p: TextPos| -> TextPos {
            let wi = p.word_idx.min(max_w);
            let word = &self.words[wi];
            let ci = if word.char_rects.is_empty() {
                None
            } else {
                let max_c = word.text.chars().count().saturating_sub(1);
                p.char_idx.map(|c| c.min(max_c))
            };
            TextPos {
                word_idx: wi,
                char_idx: ci,
            }
        };
        let ca = clamp(a);
        let cb = clamp(b);
        if ca <= cb {
            Some((ca, cb))
        } else {
            Some((cb, ca))
        }
    }
}

fn is_new_line_geom(prev: TextRect, curr: TextRect) -> bool {
    let line_h = prev.height().max(curr.height()).max(0.008);
    let vertical_jump = (curr.center_v() - prev.center_v()).abs() > line_h * 0.72;
    let wrapped_left = curr.u0 < prev.u0 - line_h * 1.5;
    vertical_jump || wrapped_left
}

fn classify_break(
    prev_line: Option<TextRect>,
    curr: TextRect,
    pending_newlines: u32,
) -> (bool, bool) {
    let Some(prev) = prev_line else {
        return (false, false);
    };
    if pending_newlines >= 2 {
        return (true, true);
    }
    let line_h = prev.height().max(curr.height()).max(0.008);
    let vert_gap = (curr.v0 - prev.v1).max(prev.v0 - curr.v1);
    let block_break = vert_gap > line_h * 1.65;
    let line_break = pending_newlines > 0 || block_break || is_new_line_geom(prev, curr);
    (line_break, block_break)
}

fn word_char_bounds(
    word: &TextWord,
    wi: usize,
    start: TextPos,
    end: TextPos,
    char_count: usize,
) -> (usize, usize) {
    let last = char_count.saturating_sub(1);
    if word.char_rects.is_empty() {
        return (0, last);
    }
    let c_start = if wi == start.word_idx {
        start.char_idx.unwrap_or(0).min(last)
    } else {
        0
    };
    let c_end = if wi == end.word_idx {
        end.char_idx.unwrap_or(last).min(last)
    } else {
        last
    };
    (c_start, c_end)
}

fn word_span_rect(word: &TextWord, wi: usize, start: TextPos, end: TextPos) -> TextRect {
    let char_count = word.text.chars().count();
    let usable = word.char_rects.len().min(char_count);
    if usable == 0 {
        return word.rect;
    }
    let (c_start, c_end) = word_char_bounds(word, wi, start, end, usable);
    let mut acc: Option<TextRect> = None;
    for &r in &word.char_rects[c_start..=c_end] {
        acc = Some(match acc {
            Some(prev) => prev.union(r),
            None => r,
        });
    }
    acc.unwrap_or(word.rect)
}

/// Convert bottom-left PDF coordinates into clamped top-left `[0.0, 1.0]` UV space.
pub fn normalize_pdf_bounds(
    left: f32,
    bottom: f32,
    right: f32,
    top: f32,
    page_w: f32,
    page_h: f32,
) -> TextRect {
    let pw = if page_w.is_finite() && page_w > 0.0 {
        page_w
    } else {
        1.0
    };
    let ph = if page_h.is_finite() && page_h > 0.0 {
        page_h
    } else {
        1.0
    };
    let u0 = left / pw;
    let u1 = right / pw;
    // PDF origin is bottom-left; flip Y to top-left UV space.
    let v0 = 1.0 - top / ph;
    let v1 = 1.0 - bottom / ph;
    TextRect::new(u0, v0, u1, v1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn char_box(ch: char, u0: f32, v0: f32, u1: f32, v1: f32) -> CharBox {
        CharBox {
            ch,
            rect: TextRect::new(u0, v0, u1, v1).to_normalized(),
        }
    }

    #[test]
    fn pdf_bottom_left_normalizes_to_top_left_uv() {
        // US Letter 612 x 792 pt; glyph near top-left (y=720..740 -> small v near 0.07..0.09).
        let top_rect = normalize_pdf_bounds(72.0, 720.0, 120.0, 740.0, 612.0, 792.0);
        assert!(top_rect.u0 < top_rect.u1);
        assert!(top_rect.v0 < top_rect.v1);
        assert!((top_rect.u0 - 72.0 / 612.0).abs() < 1e-5);
        assert!((top_rect.v0 - (1.0 - 740.0 / 792.0)).abs() < 1e-5);
        assert!((top_rect.v1 - (1.0 - 720.0 / 792.0)).abs() < 1e-5);

        // Out-of-bounds and inverted inputs clamp and reorder cleanly.
        let clamped = normalize_pdf_bounds(900.0, 900.0, -50.0, -20.0, 600.0, 800.0);
        assert_eq!(clamped, TextRect::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn merges_same_line_words_and_splits_multiline_and_blocks() {
        let chars = vec![
            char_box('H', 0.10, 0.10, 0.12, 0.12),
            char_box('i', 0.12, 0.10, 0.14, 0.12),
            char_box(' ', 0.14, 0.10, 0.16, 0.12),
            char_box('t', 0.16, 0.10, 0.18, 0.12),
            char_box('h', 0.18, 0.10, 0.20, 0.12),
            char_box('e', 0.20, 0.10, 0.22, 0.12),
            char_box('\n', 0.22, 0.10, 0.23, 0.12),
            char_box('L', 0.10, 0.14, 0.12, 0.16),
            char_box('2', 0.12, 0.14, 0.14, 0.16),
            char_box('\n', 0.14, 0.14, 0.15, 0.16),
            char_box('\n', 0.14, 0.14, 0.15, 0.16),
            char_box('B', 0.10, 0.24, 0.12, 0.26),
            char_box('2', 0.12, 0.24, 0.14, 0.26),
        ];
        let layer = PageTextLayer::from_chars(3, chars);
        assert_eq!(layer.page_index, 3);
        assert_eq!(layer.words.len(), 4);
        assert_eq!(layer.words[0].line_id, layer.words[1].line_id);
        assert_eq!(layer.words[0].block_id, layer.words[1].block_id);
        assert_ne!(layer.words[1].line_id, layer.words[2].line_id);
        assert_eq!(layer.words[1].block_id, layer.words[2].block_id);
        assert_ne!(layer.words[2].block_id, layer.words[3].block_id);

        let rects = layer.range_rects(layer.first_pos().unwrap(), layer.last_pos().unwrap());
        assert_eq!(rects.len(), 3); // one continuous band per (block_id, line_id)
        assert!((rects[0].u0 - 0.10).abs() < 1e-5);
        assert!((rects[0].u1 - 0.22).abs() < 1e-5);

        let extracted = layer.extract_text(layer.first_pos().unwrap(), layer.last_pos().unwrap());
        assert_eq!(extracted, "Hi the\nL2\nB2");

        // Hit-test snaps gracefully in line spacing and margin.
        let hit_margin = layer.hit_test(0.02, 0.11).unwrap();
        assert_eq!(hit_margin.word_idx, 0);
        let hit_line2 = layer.hit_test(0.11, 0.155).unwrap();
        assert_eq!(hit_line2.word_idx, 2);

        // Search across line break produces 2 per-line rects.
        let found = layer.find_matches("the l2");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].len(), 2);
        assert!(layer.find_matches("absent").is_empty());
        assert!(layer.find_matches("   ").is_empty());
    }

    #[test]
    fn unicode_devanagari_extract_and_partial_char_slice_are_safe() {
        let phrase = "सा विद्या या विमुक्तये";
        let mut chars = Vec::new();
        let mut u = 0.10_f32;
        for ch in phrase.chars() {
            if ch == ' ' {
                chars.push(char_box(ch, u, 0.20, u + 0.015, 0.24));
                u += 0.02;
            } else {
                chars.push(char_box(ch, u, 0.20, u + 0.018, 0.24));
                u += 0.019;
            }
        }
        let layer = PageTextLayer::from_chars(0, chars);
        assert!(layer.has_usable_text());
        assert_eq!(layer.words.len(), 4);
        assert_eq!(layer.words[1].text, "विद्या");

        // Partial slice across multi-byte Devanagari chars (never panics on UTF-8 boundaries).
        let start = TextPos {
            word_idx: 1,
            char_idx: Some(1),
        };
        let end = TextPos {
            word_idx: 2,
            char_idx: Some(0),
        };
        let expected_w1: String = layer.words[1].text.chars().skip(1).collect();
        let expected_w2: String = layer.words[2].text.chars().take(1).collect();
        assert_eq!(
            layer.extract_text(end, start),
            format!("{expected_w1} {expected_w2}")
        );

        let (ls, le) = layer.line_range(start).unwrap();
        assert_eq!(layer.extract_text(ls, le), phrase);

        let (ws, we) = layer.word_range(start).unwrap();
        assert_eq!(layer.extract_text(ws, we), "विद्या");
    }

    #[test]
    fn ocr_word_level_fallback_without_char_rects() {
        let layer = PageTextLayer {
            page_index: 0,
            source: TextSource::Ocr,
            words: vec![
                TextWord {
                    rect: TextRect::new(0.1, 0.1, 0.25, 0.14),
                    text: "Scanned".to_string(),
                    line_id: 0,
                    block_id: 0,
                    char_rects: Vec::new(),
                },
                TextWord {
                    rect: TextRect::new(0.27, 0.1, 0.40, 0.14),
                    text: "page".to_string(),
                    line_id: 0,
                    block_id: 0,
                    char_rects: Vec::new(),
                },
            ],
        };
        assert!(layer.has_usable_text()); // 7 + 4 = 11 >= 10
        let hit = layer.hit_test(0.18, 0.12).unwrap();
        assert_eq!(
            hit,
            TextPos {
                word_idx: 0,
                char_idx: None
            }
        );
        let rects = layer.range_rects(layer.first_pos().unwrap(), layer.last_pos().unwrap());
        assert_eq!(rects.len(), 1);
        assert_eq!(
            layer.extract_text(layer.first_pos().unwrap(), layer.last_pos().unwrap()),
            "Scanned page"
        );
    }

    #[test]
    fn usable_text_threshold_distinguishes_scanned_vs_native() {
        let make_chars = |s: &str| {
            s.chars()
                .enumerate()
                .map(|(i, ch)| {
                    let u0 = 0.1 + (i as f32) * 0.02;
                    char_box(ch, u0, 0.1, u0 + 0.015, 0.13)
                })
                .collect::<Vec<_>>()
        };

        let empty = PageTextLayer::empty(0);
        assert!(!empty.has_usable_text());

        let nine = PageTextLayer::from_chars(0, make_chars("12345 6789")); // 9 non-whitespace chars
        assert!(!nine.has_usable_text());

        let ten = PageTextLayer::from_chars(0, make_chars("12345 67890")); // 10 non-whitespace chars
        assert!(ten.has_usable_text());
    }
}

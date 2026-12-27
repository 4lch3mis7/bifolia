use std::collections::BTreeMap;

use image::RgbaImage;
use serde::{Deserialize, Serialize};

use crate::document::NormalizedRect;
use crate::store::Bookmark;

/// Kind of annotation anchored to a page in normalized top-left `[0.0, 1.0]` UV space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AnnotationKind {
    Highlight {
        rect: NormalizedRect,
        #[serde(default)]
        extra_rects: Vec<NormalizedRect>,
        color: [u8; 4],
        #[serde(default)]
        text: String,
    },
    Stroke {
        points: Vec<[f32; 2]>,
        color: [u8; 4],
        width: f32,
    },
}

impl AnnotationKind {
    /// Construct a single- or multi-line highlight from one or more normalized rectangles.
    pub fn highlight_multi(
        rects: Vec<NormalizedRect>,
        color: [u8; 4],
        text: String,
    ) -> Option<Self> {
        let mut iter = rects.into_iter();
        let rect = iter.next()?;
        let extra_rects: Vec<NormalizedRect> = iter.collect();
        Some(Self::Highlight {
            rect,
            extra_rects,
            color,
            text,
        })
    }

    /// All normalized rectangles belonging to this highlight (empty for strokes).
    pub fn highlight_rects(&self) -> Vec<NormalizedRect> {
        match self {
            Self::Highlight {
                rect, extra_rects, ..
            } => {
                let mut out = Vec::with_capacity(1 + extra_rects.len());
                out.push(*rect);
                out.extend_from_slice(extra_rects);
                out
            }
            Self::Stroke { .. } => Vec::new(),
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Highlight { .. } => "highlight",
            Self::Stroke { .. } => "stroke",
        }
    }
}

/// Reversible annotation command for full Undo/Redo history.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationAction {
    Add(AnnotationRecord),
    Remove(AnnotationRecord),
    Batch(Vec<AnnotationAction>),
}

impl AnnotationAction {
    /// Collect all page indices touched by this action (deduplicated).
    pub fn affected_pages(&self) -> Vec<usize> {
        let mut pages = Vec::new();
        self.collect_pages(&mut pages);
        pages.sort_unstable();
        pages.dedup();
        pages
    }

    fn collect_pages(&self, out: &mut Vec<usize>) {
        match self {
            Self::Add(r) | Self::Remove(r) => out.push(r.page_index),
            Self::Batch(list) => {
                for a in list {
                    a.collect_pages(out);
                }
            }
        }
    }
}

/// Per-book annotation undo/redo command history.
#[derive(Debug, Default, Clone)]
pub struct AnnotationHistory {
    undo_stack: Vec<AnnotationAction>,
    redo_stack: Vec<AnnotationAction>,
}

impl AnnotationHistory {
    pub fn push(&mut self, action: AnnotationAction) {
        self.undo_stack.push(action);
        self.redo_stack.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn pop_undo(&mut self) -> Option<AnnotationAction> {
        let action = self.undo_stack.pop()?;
        self.redo_stack.push(action.clone());
        Some(action)
    }

    pub fn pop_redo(&mut self) -> Option<AnnotationAction> {
        let action = self.redo_stack.pop()?;
        self.undo_stack.push(action.clone());
        Some(action)
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

/// Persisted annotation record linked to a PDF SHA-256 fingerprint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationRecord {
    pub id: i64,
    pub sha256: String,
    pub page_index: usize,
    pub kind: AnnotationKind,
    pub created_at: String,
}

/// Portable local JSON bundle containing bookmarks and annotations for one PDF.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportBundle {
    pub sha256: String,
    pub title: String,
    pub bookmarks: Vec<Bookmark>,
    pub annotations: Vec<AnnotationRecord>,
}

impl ExportBundle {
    pub fn to_json_pretty(&self) -> std::result::Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(json: &str) -> std::result::Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    /// Render a clean, human-readable Markdown summary grouped by page number.
    pub fn to_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!("# {}\n\n", self.title));
        out.push_str(&format!("SHA-256: `{}`\n\n", self.sha256));

        let mut pages: BTreeMap<usize, (Vec<&Bookmark>, Vec<&AnnotationRecord>)> = BTreeMap::new();
        for bm in &self.bookmarks {
            pages.entry(bm.page_index).or_default().0.push(bm);
        }
        for ann in &self.annotations {
            pages.entry(ann.page_index).or_default().1.push(ann);
        }

        if pages.is_empty() {
            out.push_str("_No bookmarks or annotations yet._\n");
            return out;
        }

        for (page_idx, (bms, anns)) in pages {
            out.push_str(&format!("## Page {}\n\n", page_idx + 1));
            for bm in bms {
                let heading = if bm.label.trim().is_empty() {
                    "Bookmark"
                } else {
                    bm.label.trim()
                };
                out.push_str(&format!("- **{}**", heading));
                if !bm.note.trim().is_empty() {
                    out.push_str(&format!(": {}", bm.note.trim()));
                }
                out.push('\n');
            }
            for ann in anns {
                match &ann.kind {
                    AnnotationKind::Highlight { text, .. } => {
                        if text.trim().is_empty() {
                            out.push_str("- _Highlight_\n");
                        } else {
                            out.push_str(&format!("> {}\n", text.trim()));
                        }
                    }
                    AnnotationKind::Stroke { points, .. } => {
                        out.push_str(&format!("- _Pen stroke ({} points)_\n", points.len()));
                    }
                }
            }
            out.push('\n');
        }
        out
    }
}

/// Composite highlights and freehand pen strokes onto a copy of a page RGBA image.
///
/// Baking annotations directly into the per-page texture guarantees they curl,
/// shade, and occlude accurately with the 3D mesh without z-fighting.
pub fn composite_annotations(base: &RgbaImage, annotations: &[AnnotationRecord]) -> RgbaImage {
    let mut img = base.clone();
    if annotations.is_empty() {
        return img;
    }
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return img;
    }

    for ann in annotations {
        match &ann.kind {
            AnnotationKind::Highlight {
                rect,
                extra_rects,
                color,
                ..
            } => {
                blend_rect(&mut img, *rect, *color);
                for extra in extra_rects {
                    blend_rect(&mut img, *extra, *color);
                }
            }
            AnnotationKind::Stroke {
                points,
                color,
                width,
            } => {
                let radius = (*width * w.min(h) as f32).clamp(1.0, 14.0);
                for pair in points.windows(2) {
                    draw_segment(&mut img, pair[0], pair[1], *color, radius);
                }
                if points.len() == 1 {
                    let p = points[0];
                    draw_disc(&mut img, p[0] * w as f32, p[1] * h as f32, radius, *color);
                }
            }
        }
    }

    img
}

fn blend_rect(img: &mut RgbaImage, rect: NormalizedRect, color: [u8; 4]) {
    let (w, h) = img.dimensions();
    let x0 = (rect.x0.min(rect.x1).clamp(0.0, 1.0) * w as f32) as u32;
    let x1 = (rect.x0.max(rect.x1).clamp(0.0, 1.0) * w as f32).ceil() as u32;
    let y0 = (rect.y0.min(rect.y1).clamp(0.0, 1.0) * h as f32) as u32;
    let y1 = (rect.y0.max(rect.y1).clamp(0.0, 1.0) * h as f32).ceil() as u32;

    let alpha = color[3] as f32 / 255.0;
    let inv = 1.0 - alpha;
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            let px = img.get_pixel_mut(x, y);
            // Multiply-tinted alpha blend keeps dark PDF text crisp beneath highlighter ink.
            for c in 0..3 {
                let src = px[c] as f32;
                let ink = (src * color[c] as f32) / 255.0;
                px[c] = (src * inv + ink * alpha).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

fn draw_segment(img: &mut RgbaImage, a: [f32; 2], b: [f32; 2], color: [u8; 4], radius: f32) {
    let (w, h) = img.dimensions();
    let ax = a[0].clamp(0.0, 1.0) * w as f32;
    let ay = a[1].clamp(0.0, 1.0) * h as f32;
    let bx = b[0].clamp(0.0, 1.0) * w as f32;
    let by = b[1].clamp(0.0, 1.0) * h as f32;

    let dx = bx - ax;
    let dy = by - ay;
    let dist = (dx * dx + dy * dy).sqrt();
    let step = (radius * 0.45).max(0.75);
    let steps = (dist / step).ceil().max(1.0) as u32;

    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        draw_disc(img, ax + dx * t, ay + dy * t, radius, color);
    }
}

fn draw_disc(img: &mut RgbaImage, cx: f32, cy: f32, radius: f32, color: [u8; 4]) {
    let (w, h) = img.dimensions();
    let x0 = (cx - radius).floor().max(0.0) as u32;
    let x1 = (cx + radius).ceil().min((w - 1) as f32) as u32;
    let y0 = (cy - radius).floor().max(0.0) as u32;
    let y1 = (cy + radius).ceil().min((h - 1) as f32) as u32;
    let r2 = radius * radius;
    let base_alpha = color[3] as f32 / 255.0;

    for y in y0..=y1 {
        let dy = y as f32 - cy;
        for x in x0..=x1 {
            let dx = x as f32 - cx;
            if dx * dx + dy * dy <= r2 {
                let px = img.get_pixel_mut(x, y);
                let inv = 1.0 - base_alpha;
                for c in 0..3 {
                    px[c] = (px[c] as f32 * inv + color[c] as f32 * base_alpha)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn export_bundle_json_and_markdown_round_trip() {
        let bundle = ExportBundle {
            sha256: "abc123".to_string(),
            title: "Test Book".to_string(),
            bookmarks: vec![Bookmark {
                id: 1,
                sha256: "abc123".to_string(),
                page_index: 2,
                label: "Intro".to_string(),
                note: "Important".to_string(),
                created_at: "2026-12-27".to_string(),
            }],
            annotations: vec![AnnotationRecord {
                id: 1,
                sha256: "abc123".to_string(),
                page_index: 2,
                kind: AnnotationKind::Highlight {
                    rect: NormalizedRect {
                        x0: 0.1,
                        y0: 0.2,
                        x1: 0.6,
                        y1: 0.25,
                    },
                    extra_rects: Vec::new(),
                    color: [255, 224, 96, 120],
                    text: "Security is everyone's responsibility".to_string(),
                },
                created_at: "2026-12-27".to_string(),
            }],
        };

        let json = bundle.to_json_pretty().unwrap();
        let parsed = ExportBundle::from_json(&json).unwrap();
        assert_eq!(parsed.bookmarks.len(), 1);
        assert_eq!(parsed.annotations.len(), 1);

        let md = bundle.to_markdown();
        assert!(md.contains("# Test Book"));
        assert!(md.contains("## Page 3"));
        assert!(md.contains("> Security is everyone's responsibility"));
    }

    #[test]
    fn composite_annotations_modifies_highlight_region() {
        let base = RgbaImage::from_pixel(100, 100, image::Rgba([255, 255, 255, 255]));
        let anns = vec![AnnotationRecord {
            id: 1,
            sha256: "x".to_string(),
            page_index: 0,
            kind: AnnotationKind::Highlight {
                rect: NormalizedRect {
                    x0: 0.2,
                    y0: 0.2,
                    x1: 0.5,
                    y1: 0.5,
                },
                extra_rects: Vec::new(),
                color: [255, 220, 60, 140],
                text: String::new(),
            },
            created_at: String::new(),
        }];
        let out = composite_annotations(&base, &anns);
        assert_eq!(*out.get_pixel(5, 5), image::Rgba([255, 255, 255, 255]));
        assert_ne!(*out.get_pixel(30, 30), image::Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn annotation_history_undo_redo_and_clears_redo_on_new() {
        let rec = |id| AnnotationRecord {
            id,
            sha256: "s".to_string(),
            page_index: id as usize,
            kind: AnnotationKind::Stroke {
                points: vec![[0.1, 0.1], [0.2, 0.2]],
                color: [0, 0, 0, 255],
                width: 0.004,
            },
            created_at: String::new(),
        };
        let mut hist = AnnotationHistory::default();
        hist.push(AnnotationAction::Add(rec(1)));
        hist.push(AnnotationAction::Batch(vec![
            AnnotationAction::Remove(rec(2)),
            AnnotationAction::Remove(rec(3)),
        ]));
        assert!(hist.can_undo());
        assert!(!hist.can_redo());

        let undone = hist.pop_undo().unwrap();
        assert_eq!(undone.affected_pages(), vec![2, 3]);
        assert!(hist.can_redo());

        // New commit clears redo stack.
        hist.push(AnnotationAction::Add(rec(4)));
        assert!(!hist.can_redo());
    }
}

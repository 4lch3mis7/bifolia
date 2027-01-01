use serde::{Deserialize, Serialize};

use crate::text::TextRect;

/// Muted archival ink tint tuned for linear multiply blending under Bifolia's lighting moods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HighlightColor {
    #[default]
    Ochre,
    Sage,
    Rosewood,
    Slate,
    Lavender,
    Apricot,
}

impl HighlightColor {
    pub const ALL: [HighlightColor; 6] = [
        Self::Ochre,
        Self::Sage,
        Self::Rosewood,
        Self::Slate,
        Self::Lavender,
        Self::Apricot,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ochre => "ochre",
            Self::Sage => "sage",
            Self::Rosewood => "rosewood",
            Self::Slate => "slate",
            Self::Lavender => "lavender",
            Self::Apricot => "apricot",
        }
    }

    pub fn from_db_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sage" => Self::Sage,
            "rosewood" => Self::Rosewood,
            "slate" => Self::Slate,
            "lavender" => Self::Lavender,
            "apricot" => Self::Apricot,
            _ => Self::Ochre,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ochre => "Ochre",
            Self::Sage => "Sage",
            Self::Rosewood => "Rosewood",
            Self::Slate => "Slate",
            Self::Lavender => "Lavender",
            Self::Apricot => "Apricot",
        }
    }

    /// Desaturated fine-press sRGB swatch values:
    /// - `Ochre`: `#F2D888`
    /// - `Sage`: `#B8D4AD`
    /// - `Rosewood`: `#E6B3B6`
    /// - `Slate`: `#ADC6DF`
    /// - `Lavender`: `#CFC0DE`
    /// - `Apricot`: `#EDC1A2`
    pub fn srgb_u8(self) -> [u8; 3] {
        match self {
            Self::Ochre => [0xF2, 0xD8, 0x88],
            Self::Sage => [0xB8, 0xD4, 0xAD],
            Self::Rosewood => [0xE6, 0xB3, 0xB6],
            Self::Slate => [0xAD, 0xC6, 0xDF],
            Self::Lavender => [0xCF, 0xC0, 0xDE],
            Self::Apricot => [0xED, 0xC1, 0xA2],
        }
    }

    /// Linear-light RGB triple corresponding to [`Self::srgb_u8`] for shader multiply blending.
    pub fn linear_rgb(self) -> [f32; 3] {
        let [r, g, b] = self.srgb_u8();
        [
            srgb_u8_to_linear(r),
            srgb_u8_to_linear(g),
            srgb_u8_to_linear(b),
        ]
    }
}

#[inline]
fn srgb_u8_to_linear(v: u8) -> f32 {
    let s = f32::from(v) / 255.0;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

/// Persisted text highlight anchored to a document's SHA-256 fingerprint in top-left UV space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextHighlight {
    pub id: i64,
    pub book_hash: String,
    pub page_index: usize,
    pub color: HighlightColor,
    pub rects: Vec<TextRect>,
    pub quote_text: String,
    pub created_at: i64,
}

/// Hit-test normalized top-left page UV `(u, v)` against existing highlights on a page.
///
/// Iterates in reverse order so the topmost (most recently created) highlight wins on overlap.
pub fn hit_test_highlight(highlights: &[TextHighlight], u: f32, v: f32) -> Option<&TextHighlight> {
    if !u.is_finite() || !v.is_finite() {
        return None;
    }
    let pad_u = 0.002;
    let pad_v = 0.002;
    highlights.iter().rev().find(|hl| {
        hl.rects.iter().any(|r| {
            u >= r.u0 - pad_u && u <= r.u1 + pad_u && v >= r.v0 - pad_v && v <= r.v1 + pad_v
        })
    })
}

/// Reversible highlight mutation recorded in the per-book session undo/redo stack.
#[derive(Debug, Clone, PartialEq)]
pub enum HighlightAction {
    Create(Vec<TextHighlight>),
    Delete(TextHighlight),
    Recolor {
        id: i64,
        before: HighlightColor,
        after: HighlightColor,
    },
}

/// Bounded in-memory undo/redo history for highlight edits within the currently open book.
#[derive(Debug, Clone, Default)]
pub struct HighlightUndoStack {
    undo: Vec<HighlightAction>,
    redo: Vec<HighlightAction>,
}

impl HighlightUndoStack {
    pub const MAX_ENTRIES: usize = 128;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, action: HighlightAction) {
        self.redo.clear();
        if self.undo.len() >= Self::MAX_ENTRIES {
            self.undo.remove(0);
        }
        self.undo.push(action);
    }

    pub fn pop_undo(&mut self) -> Option<HighlightAction> {
        let action = self.undo.pop()?;
        self.redo.push(action.clone());
        Some(action)
    }

    pub fn pop_redo(&mut self) -> Option<HighlightAction> {
        let action = self.redo.pop()?;
        self.undo.push(action.clone());
        Some(action)
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_hl(
        id: i64,
        color: HighlightColor,
        u0: f32,
        v0: f32,
        u1: f32,
        v1: f32,
    ) -> TextHighlight {
        TextHighlight {
            id,
            book_hash: "sha_test".to_string(),
            page_index: 0,
            color,
            rects: vec![TextRect::new(u0, v0, u1, v1)],
            quote_text: format!("Quote {id}"),
            created_at: 100 + id,
        }
    }

    #[test]
    fn color_strings_and_linear_values_round_trip() {
        for c in HighlightColor::ALL {
            assert_eq!(HighlightColor::from_db_str(c.as_str()), c);
            let lin = c.linear_rgb();
            assert!(lin.iter().all(|v| (0.0..=1.0).contains(v)));
        }
        assert_eq!(
            HighlightColor::from_db_str("unknown"),
            HighlightColor::Ochre
        );
        assert_eq!(HighlightColor::Ochre.srgb_u8(), [0xF2, 0xD8, 0x88]);
        assert_eq!(HighlightColor::Sage.srgb_u8(), [0xB8, 0xD4, 0xAD]);
        assert_eq!(HighlightColor::Rosewood.srgb_u8(), [0xE6, 0xB3, 0xB6]);
        assert_eq!(HighlightColor::Slate.srgb_u8(), [0xAD, 0xC6, 0xDF]);
        assert_eq!(HighlightColor::Lavender.srgb_u8(), [0xCF, 0xC0, 0xDE]);
        assert_eq!(HighlightColor::Apricot.srgb_u8(), [0xED, 0xC1, 0xA2]);
    }

    #[test]
    fn hit_test_prefers_topmost_overlapping_highlight() {
        let older = sample_hl(1, HighlightColor::Ochre, 0.10, 0.10, 0.40, 0.15);
        let newer = sample_hl(2, HighlightColor::Sage, 0.25, 0.10, 0.50, 0.15);
        let list = vec![older, newer];

        assert_eq!(hit_test_highlight(&list, 0.15, 0.12).map(|h| h.id), Some(1));
        assert_eq!(hit_test_highlight(&list, 0.30, 0.12).map(|h| h.id), Some(2));
        assert!(hit_test_highlight(&list, 0.80, 0.80).is_none());
        assert!(hit_test_highlight(&list, f32::NAN, 0.12).is_none());
    }

    #[test]
    fn undo_redo_stack_transitions_and_clears_redo_on_new_push() {
        let mut stack = HighlightUndoStack::new();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());

        let create = HighlightAction::Create(vec![sample_hl(
            1,
            HighlightColor::Ochre,
            0.1,
            0.1,
            0.2,
            0.2,
        )]);
        let recolor = HighlightAction::Recolor {
            id: 1,
            before: HighlightColor::Ochre,
            after: HighlightColor::Rosewood,
        };
        let delete =
            HighlightAction::Delete(sample_hl(1, HighlightColor::Rosewood, 0.1, 0.1, 0.2, 0.2));

        stack.push(create.clone());
        stack.push(recolor.clone());
        assert_eq!(stack.pop_undo(), Some(recolor.clone()));
        assert!(stack.can_redo());
        assert_eq!(stack.pop_redo(), Some(recolor.clone()));
        assert!(!stack.can_redo());

        assert_eq!(stack.pop_undo(), Some(recolor));
        // Pushing a new mutation clears the redo branch.
        stack.push(delete.clone());
        assert!(!stack.can_redo());
        assert_eq!(stack.pop_undo(), Some(delete));
        assert_eq!(stack.pop_undo(), Some(create));
        assert!(stack.pop_undo().is_none());

        stack.clear();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());
    }
}

use std::path::PathBuf;
use std::time::{Duration, Instant};

use book_core::{
    AppConfig, Bookmark, HighlightColor, ReadingMood, RecentBook, TextHighlight, TocEntry,
};
use egui::{
    Align2, Color32, Context, CornerRadius, FontId, Key, Pos2, Rect, RichText, Sense, Shape,
    Stroke, TextStyle, Ui, Vec2,
};

use crate::settings::{CameraState, ReadingSettings};

const MOD_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

/// Pointer interaction tool for the reading viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorMode {
    #[default]
    Hand,
    Select,
    Highlight,
}

impl CursorMode {
    pub fn uses_text_layer(self) -> bool {
        matches!(self, Self::Select | Self::Highlight)
    }
}

/// Anchored popover state for editing an existing persisted highlight.
#[derive(Debug, Clone, PartialEq)]
pub struct HighlightPopover {
    pub highlight_id: i64,
    pub page_index: usize,
    pub color: HighlightColor,
    pub pos: Pos2,
    pub quote_text: String,
}

/// Mutually exclusive floating overlays controlled from the top bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveOverlay {
    Recent,
    Toc,
    Bookmarks,
    Highlights,
    Find,
    Settings,
}

/// UI actions emitted during an `egui` pass and processed by `BookApp`.
#[derive(Debug, Clone)]
pub enum HudAction {
    OpenPdf,
    OpenBook(PathBuf),
    RemoveRecent(PathBuf),
    PrevPage,
    NextPage,
    JumpToPage(usize),
    ToggleBookmark,
    UpdateBookmarkLabel { id: i64, label: String },
    RemoveBookmark(i64),
    CycleMood,
    SearchQueryChanged,
    SearchStep(isize),
    SearchClose,
    ResetZoom,
    SetCursorMode(CursorMode),
    CopySelection,
    HighlightSelection,
    SetHighlightColor(HighlightColor),
    RecolorHighlight { id: i64, color: HighlightColor },
    CopyHighlight(i64),
    DeleteHighlight(i64),
    ApplyOcrLanguages(String),
}

/// Minimal auto-hiding floating HUD state.
pub struct HudState {
    /// When `true` (toggled via `F1`), HUD pills stay visible permanently.
    pub locked_visible: bool,
    /// Current smoothly interpolated opacity `[0.0, 1.0]`.
    pub opacity: f32,
    pub last_pointer_activity: Instant,
    pub active_overlay: Option<ActiveOverlay>,
    pub focus_find: bool,
    pub search_query: String,
    pub goto_page_open: bool,
    pub focus_goto: bool,
    pub goto_input: String,
    pub editing_bookmark_id: Option<i64>,
    pub editing_bookmark_text: String,
    pub focus_bookmark_edit: bool,
    /// Non-blocking toast message with expiry timestamp (e.g. missing recent PDF).
    pub status_message: Option<(String, Instant)>,
    /// Active book-switching loader label (renders a centered rotating spinner pill).
    pub loading_label: Option<String>,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            locked_visible: false,
            opacity: 1.0,
            last_pointer_activity: Instant::now(),
            active_overlay: None,
            focus_find: false,
            search_query: String::new(),
            goto_page_open: false,
            focus_goto: false,
            goto_input: String::new(),
            editing_bookmark_id: None,
            editing_bookmark_text: String::new(),
            focus_bookmark_edit: false,
            status_message: None,
            loading_label: None,
        }
    }
}

impl HudState {
    pub const IDLE_HIDE_AFTER: Duration = Duration::from_millis(2200);
    pub const FADE_DURATION_SECS: f32 = 0.25;
    pub const STATUS_DURATION: Duration = Duration::from_secs(4);

    pub fn set_status(&mut self, message: impl Into<String>, now: Instant) {
        self.set_status_for(message, Self::STATUS_DURATION, now);
    }

    pub fn set_status_for(&mut self, message: impl Into<String>, duration: Duration, now: Instant) {
        self.status_message = Some((message.into(), now + duration));
        self.note_pointer_activity(now);
    }

    pub fn active_status(&mut self, now: Instant) -> Option<&str> {
        if let Some((_, expires)) = &self.status_message
            && now >= *expires
        {
            self.status_message = None;
        }
        self.status_message.as_ref().map(|(msg, _)| msg.as_str())
    }

    pub fn note_pointer_activity(&mut self, now: Instant) {
        self.last_pointer_activity = now;
    }

    pub fn is_overlay_open(&self, overlay: ActiveOverlay) -> bool {
        self.active_overlay == Some(overlay)
    }

    pub fn has_any_overlay(&self) -> bool {
        self.active_overlay.is_some() || self.goto_page_open || self.editing_bookmark_id.is_some()
    }

    /// Toggle an overlay mutually exclusively (opening one closes any other).
    /// Returns `Some(HudAction::SearchClose)` if closing Find via this transition.
    pub fn toggle_overlay(&mut self, overlay: ActiveOverlay) -> Option<HudAction> {
        if self.active_overlay == Some(overlay) {
            return self.close_overlay(overlay);
        }
        let closed_find = if self.active_overlay == Some(ActiveOverlay::Find) {
            self.clear_find_state();
            Some(HudAction::SearchClose)
        } else {
            None
        };
        self.goto_page_open = false;
        self.editing_bookmark_id = None;
        self.active_overlay = Some(overlay);
        if overlay == ActiveOverlay::Find {
            self.focus_find = true;
        }
        self.note_pointer_activity(Instant::now());
        closed_find
    }

    pub fn open_find(&mut self) {
        self.goto_page_open = false;
        self.editing_bookmark_id = None;
        self.active_overlay = Some(ActiveOverlay::Find);
        self.focus_find = true;
        self.note_pointer_activity(Instant::now());
    }

    /// Open the inline "Go to page" numeric input, closing any other open overlay.
    /// Returns `Some(HudAction::SearchClose)` if Find was dismissed.
    pub fn open_goto_page(&mut self, current_page: Option<usize>) -> Option<HudAction> {
        let closed_find = self.close_overlay(ActiveOverlay::Find);
        self.active_overlay = None;
        self.editing_bookmark_id = None;
        self.goto_page_open = true;
        self.focus_goto = true;
        self.goto_input = current_page
            .map(|p| (p + 1).to_string())
            .unwrap_or_default();
        self.note_pointer_activity(Instant::now());
        closed_find
    }

    pub fn close_overlay(&mut self, overlay: ActiveOverlay) -> Option<HudAction> {
        if self.active_overlay == Some(overlay) {
            self.active_overlay = None;
            if overlay == ActiveOverlay::Find {
                self.clear_find_state();
                return Some(HudAction::SearchClose);
            }
        }
        None
    }

    pub fn close_find(&mut self) {
        if self.active_overlay == Some(ActiveOverlay::Find) {
            self.active_overlay = None;
        }
        self.clear_find_state();
    }

    fn clear_find_state(&mut self) {
        self.focus_find = false;
        self.search_query.clear();
    }

    /// Close the topmost open overlay/input.
    pub fn close_top_overlay(&mut self) -> Option<HudAction> {
        if self.editing_bookmark_id.is_some() {
            self.editing_bookmark_id = None;
            return None;
        }
        if self.goto_page_open {
            self.goto_page_open = false;
            return None;
        }
        if let Some(active) = self.active_overlay.take()
            && active == ActiveOverlay::Find
        {
            self.clear_find_state();
            return Some(HudAction::SearchClose);
        }
        None
    }

    pub fn should_show(
        &self,
        now: Instant,
        cursor_y_logical: f32,
        viewport_h_logical: f32,
        has_document: bool,
        pointer_hovering_hud: bool,
    ) -> bool {
        let in_edge_strip =
            cursor_y_logical <= 64.0 || cursor_y_logical >= (viewport_h_logical - 64.0).max(0.0);
        self.locked_visible
            || !has_document
            || self.active_overlay.is_some()
            || self.goto_page_open
            || pointer_hovering_hud
            || in_edge_strip
            || now.duration_since(self.last_pointer_activity) < Self::IDLE_HIDE_AFTER
    }

    /// Advance smooth fade animation (~250ms); returns `true` if still transitioning.
    pub fn tick_opacity(&mut self, dt: f32, want_visible: bool) -> bool {
        let target = if want_visible { 1.0 } else { 0.0 };
        let step = dt.clamp(0.0, 0.05) / Self::FADE_DURATION_SECS;
        if self.opacity < target {
            self.opacity = (self.opacity + step).min(target);
        } else if self.opacity > target {
            self.opacity = (self.opacity - step).max(target);
        }
        (self.opacity - target).abs() > 0.005
    }

    pub fn next_hide_deadline(&self, now: Instant, pointer_hovering_hud: bool) -> Option<Instant> {
        if self.locked_visible
            || self.active_overlay.is_some()
            || self.goto_page_open
            || pointer_hovering_hud
            || self.opacity <= 0.01
        {
            return None;
        }
        let deadline = self.last_pointer_activity + Self::IDLE_HIDE_AFTER;
        (now < deadline).then_some(deadline)
    }
}

/// Draw a crisp 5-vertex bookmark ribbon icon (top-left -> top-right -> bottom-right ->
/// inner bottom-center V-notch -> bottom-left).
pub fn draw_bookmark_icon(painter: &egui::Painter, rect: Rect, filled: bool, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let tl = Pos2::new(rect.left() + w * 0.20, rect.top() + h * 0.12);
    let tr = Pos2::new(rect.right() - w * 0.20, rect.top() + h * 0.12);
    let tc = Pos2::new(rect.center().x, tl.y);
    let bl = Pos2::new(tl.x, rect.bottom() - h * 0.10);
    let br = Pos2::new(tr.x, rect.bottom() - h * 0.10);
    let notch = Pos2::new(rect.center().x, rect.bottom() - h * 0.34);

    if filled {
        // Split the concave ribbon into two convex halves sharing the center spine.
        painter.add(Shape::convex_polygon(
            vec![tl, tc, notch, bl],
            color,
            Stroke::NONE,
        ));
        painter.add(Shape::convex_polygon(
            vec![tc, tr, br, notch],
            color,
            Stroke::NONE,
        ));
    } else {
        painter.add(egui::epaint::PathShape::closed_line(
            vec![tl, tr, br, notch, bl],
            Stroke::new(1.5, color),
        ));
    }
}

/// Draw a crisp left (`forward = false`) or right (`forward = true`) chevron icon.
fn draw_chevron_icon(painter: &egui::Painter, rect: Rect, forward: bool, color: Color32) {
    let c = rect.center();
    let dx = rect.width() * 0.18;
    let dy = rect.height() * 0.28;
    let pts = if forward {
        vec![
            Pos2::new(c.x - dx, c.y - dy),
            Pos2::new(c.x + dx, c.y),
            Pos2::new(c.x - dx, c.y + dy),
        ]
    } else {
        vec![
            Pos2::new(c.x + dx, c.y - dy),
            Pos2::new(c.x - dx, c.y),
            Pos2::new(c.x + dx, c.y + dy),
        ]
    };
    painter.add(egui::epaint::PathShape::line(pts, Stroke::new(1.75, color)));
}

/// Draw a crisp vector pointer icon for `CursorMode::Hand` (no font/glyph dependency).
fn draw_hand_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let pts = vec![
        Pos2::new(rect.left() + w * 0.30, rect.top() + h * 0.17),
        Pos2::new(rect.left() + w * 0.30, rect.top() + h * 0.78),
        Pos2::new(rect.left() + w * 0.45, rect.top() + h * 0.63),
        Pos2::new(rect.left() + w * 0.56, rect.top() + h * 0.84),
        Pos2::new(rect.left() + w * 0.66, rect.top() + h * 0.79),
        Pos2::new(rect.left() + w * 0.55, rect.top() + h * 0.58),
        Pos2::new(rect.left() + w * 0.75, rect.top() + h * 0.58),
    ];
    painter.add(egui::epaint::PathShape::closed_line(
        pts,
        Stroke::new(1.5, color),
    ));
}

/// Draw a crisp vector I-beam icon for `CursorMode::Select` (no font/glyph dependency).
fn draw_ibeam_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let cx = rect.center().x;
    let top = rect.top() + rect.height() * 0.20;
    let bot = rect.bottom() - rect.height() * 0.20;
    let serif = rect.width() * 0.18;
    let stroke = Stroke::new(1.6, color);
    painter.line_segment([Pos2::new(cx, top), Pos2::new(cx, bot)], stroke);
    painter.line_segment(
        [Pos2::new(cx - serif, top), Pos2::new(cx + serif, top)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(cx - serif, bot), Pos2::new(cx + serif, bot)],
        stroke,
    );
    let mid = (top + bot) * 0.5;
    let tick = rect.width() * 0.11;
    painter.line_segment(
        [Pos2::new(cx - tick, mid), Pos2::new(cx + tick, mid)],
        Stroke::new(1.3, color),
    );
}

/// Draw a crisp angled highlighter nib icon for `CursorMode::Highlight` (no glyph dependency).
fn draw_highlighter_icon(
    painter: &egui::Painter,
    rect: Rect,
    stroke_color: Color32,
    accent_color: Color32,
) {
    let w = rect.width();
    let h = rect.height();
    let l = rect.left();
    let t = rect.top();
    // Angled barrel polygon (upper-right to lower-left).
    let pts = vec![
        Pos2::new(l + w * 0.64, t + h * 0.16),
        Pos2::new(l + w * 0.82, t + h * 0.34),
        Pos2::new(l + w * 0.44, t + h * 0.72),
        Pos2::new(l + w * 0.26, t + h * 0.54),
    ];
    painter.add(egui::epaint::PathShape::closed_line(
        pts,
        Stroke::new(1.45, stroke_color),
    ));
    // Chisel nib tip angled toward the baseline.
    let tip = vec![
        Pos2::new(l + w * 0.26, t + h * 0.54),
        Pos2::new(l + w * 0.44, t + h * 0.72),
        Pos2::new(l + w * 0.28, t + h * 0.80),
        Pos2::new(l + w * 0.18, t + h * 0.72),
    ];
    painter.add(Shape::convex_polygon(tip, accent_color, Stroke::NONE));
    // Subtle underline ink stroke beneath the nib.
    painter.line_segment(
        [
            Pos2::new(l + w * 0.18, t + h * 0.84),
            Pos2::new(l + w * 0.80, t + h * 0.84),
        ],
        Stroke::new(1.8, accent_color),
    );
}

/// Draw a minimalist vector trash-can icon for deleting highlights (no glyph dependency).
fn draw_trash_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let w = rect.width();
    let h = rect.height();
    let l = rect.left();
    let t = rect.top();
    let stroke = Stroke::new(1.4, color);
    // Lid and tiny handle.
    painter.line_segment(
        [
            Pos2::new(l + w * 0.22, t + h * 0.28),
            Pos2::new(l + w * 0.78, t + h * 0.28),
        ],
        stroke,
    );
    painter.line_segment(
        [
            Pos2::new(l + w * 0.40, t + h * 0.20),
            Pos2::new(l + w * 0.60, t + h * 0.20),
        ],
        stroke,
    );
    // Tapered body.
    let body = vec![
        Pos2::new(l + w * 0.28, t + h * 0.28),
        Pos2::new(l + w * 0.72, t + h * 0.28),
        Pos2::new(l + w * 0.66, t + h * 0.80),
        Pos2::new(l + w * 0.34, t + h * 0.80),
    ];
    painter.add(egui::epaint::PathShape::closed_line(body, stroke));
    // Inner slats.
    painter.line_segment(
        [
            Pos2::new(l + w * 0.43, t + h * 0.41),
            Pos2::new(l + w * 0.44, t + h * 0.69),
        ],
        Stroke::new(1.15, color),
    );
    painter.line_segment(
        [
            Pos2::new(l + w * 0.57, t + h * 0.41),
            Pos2::new(l + w * 0.56, t + h * 0.69),
        ],
        Stroke::new(1.15, color),
    );
}

#[inline]
fn highlight_swatch_color32(color: HighlightColor) -> Color32 {
    let [r, g, b] = color.srgb_u8();
    Color32::from_rgb(r, g, b)
}

/// Compact circular archival ink-tint swatch with a subtle cream ring when selected.
fn swatch_button(ui: &mut Ui, color: HighlightColor, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(20.0, 20.0), Sense::click());
    let center = rect.center();
    let swatch = highlight_swatch_color32(color);
    if selected {
        ui.painter().circle_stroke(
            center,
            8.2,
            Stroke::new(1.6, Color32::from_rgb(248, 238, 218)),
        );
    } else if resp.hovered() {
        ui.painter().circle_stroke(
            center,
            8.0,
            Stroke::new(1.2, Color32::from_rgba_unmultiplied(240, 228, 206, 150)),
        );
    }
    ui.painter().circle_filled(center, 6.0, swatch);
    resp.on_hover_text(color.label())
}

/// Draw a compact segmented icon button inside the `Hand` | `Select` | `Highlight` toggle.
fn mode_segment_button(
    ui: &mut Ui,
    size: Vec2,
    selected: bool,
    tooltip: &str,
    draw_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let bg = if selected {
        Color32::from_rgba_unmultiplied(136, 98, 60, 220)
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(68, 56, 46, 210)
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    }
    let color = if selected {
        Color32::from_rgb(252, 244, 228)
    } else if resp.hovered() {
        Color32::from_rgb(246, 236, 220)
    } else {
        Color32::from_rgba_unmultiplied(220, 208, 190, 205)
    };
    draw_fn(ui.painter(), rect, color);
    resp.on_hover_text(tooltip)
}

/// Draw a crisp close/delete `X` vector icon.
fn draw_close_icon(painter: &egui::Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let d = rect.width().min(rect.height()) * 0.24;
    let stroke = Stroke::new(1.6, color);
    painter.line_segment(
        [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
        stroke,
    );
    painter.line_segment(
        [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
        stroke,
    );
}

/// Draw a smooth rotating antique-brass arc spinner.
fn draw_spinner(painter: &egui::Painter, center: Pos2, radius: f32, time_s: f64, color: Color32) {
    painter.circle_stroke(
        center,
        radius,
        Stroke::new(2.0, Color32::from_rgba_unmultiplied(235, 218, 188, 44)),
    );
    let start_angle = (time_s * 5.2) as f32;
    let arc_len = std::f32::consts::PI * 0.65;
    let segs = 18usize;
    let mut pts = Vec::with_capacity(segs + 1);
    for i in 0..=segs {
        let a = start_angle + arc_len * (i as f32 / segs as f32);
        pts.push(Pos2::new(
            center.x + a.cos() * radius,
            center.y + a.sin() * radius,
        ));
    }
    painter.add(egui::epaint::PathShape::line(pts, Stroke::new(2.2, color)));
}

fn icon_button(
    ui: &mut Ui,
    size: Vec2,
    enabled: bool,
    tooltip: &str,
    draw_fn: impl FnOnce(&egui::Painter, Rect, Color32),
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let bg = if !enabled {
        Color32::TRANSPARENT
    } else if resp.is_pointer_button_down_on() {
        Color32::from_rgba_unmultiplied(136, 98, 60, 210)
    } else if resp.hovered() {
        Color32::from_rgba_unmultiplied(68, 56, 46, 220)
    } else {
        Color32::TRANSPARENT
    };
    if bg != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    }
    let color = if !enabled {
        Color32::from_rgba_unmultiplied(170, 158, 144, 95)
    } else if resp.hovered() {
        Color32::from_rgb(248, 238, 222)
    } else {
        Color32::from_rgba_unmultiplied(235, 224, 206, 228)
    };
    draw_fn(ui.painter(), rect, color);
    resp.on_hover_text(tooltip)
}

/// Register the bundled Noto Serif Devanagari fallback font directly into `egui` so
/// Devanagari titles and bookmarks always render out of the box, with optional system
/// fallbacks for other Unicode scripts.
pub fn configure_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();

    fonts.font_data.insert(
        "noto-serif-devanagari".to_string(),
        egui::FontData::from_static(crate::textures::DEVANAGARI_FONT_BYTES).into(),
    );
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        list.push("noto-serif-devanagari".to_string());
    }
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
        list.push("noto-serif-devanagari".to_string());
    }

    let extra_candidates = [
        (
            "noto-sans",
            &[
                "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            ][..],
        ),
        (
            "free-sans",
            &[
                "/usr/share/fonts/gnu-free/FreeSans.otf",
                "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
            ][..],
        ),
    ];

    let mut extra_loaded = 0usize;
    for (name, paths) in extra_candidates {
        let Some(bytes) = paths.iter().find_map(|p| std::fs::read(p).ok()) else {
            continue;
        };
        fonts
            .font_data
            .insert(name.to_string(), egui::FontData::from_owned(bytes).into());
        if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
            list.push(name.to_string());
        }
        if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
            list.push(name.to_string());
        }
        extra_loaded += 1;
    }

    log::info!(
        "registered bundled Noto Serif Devanagari font (+{extra_loaded} optional system fallback(s)) in egui"
    );
    ctx.set_fonts(fonts);
}

/// Apply a minimal dark-glass theme with comfortable high-DPI typography and click targets.
pub fn configure_theme(ctx: &Context) {
    let mut style = (*ctx.global_style()).clone();
    style
        .text_styles
        .insert(TextStyle::Body, FontId::proportional(15.0));
    style
        .text_styles
        .insert(TextStyle::Button, FontId::proportional(14.5));
    style
        .text_styles
        .insert(TextStyle::Small, FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Heading, FontId::proportional(19.0));
    style.spacing.button_padding = Vec2::new(10.0, 5.0);
    style.spacing.item_spacing = Vec2::new(7.0, 5.0);

    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgba_unmultiplied(18, 16, 15, 237);
    visuals.window_fill = Color32::from_rgba_unmultiplied(18, 16, 15, 237);
    visuals.extreme_bg_color = Color32::from_rgba_unmultiplied(36, 32, 29, 242);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 232, 200, 36));
    visuals.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 232, 200, 28));
    visuals.widgets.noninteractive.fg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(238, 228, 214, 240));
    visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(36, 32, 29, 242);
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 232, 200, 26));
    visuals.widgets.inactive.fg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(240, 230, 216, 245));
    visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(68, 56, 46, 240);
    visuals.widgets.hovered.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 232, 200, 64));
    visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(136, 98, 60, 245);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(146, 102, 56, 235);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(9);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(9);
    visuals.widgets.active.corner_radius = CornerRadius::same(9);
    style.visuals = visuals;

    ctx.set_global_style(style);
}

fn glass_pill_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 222))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 232, 200, 36),
        ))
        .corner_radius(CornerRadius::same(20))
        .inner_margin(egui::Margin::symmetric(13, 8))
}

fn glass_drawer_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(18, 16, 15, 237))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 232, 200, 36),
        ))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(14))
}

fn list_card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(30, 26, 24, 224))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 232, 200, 24),
        ))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::symmetric(10, 7))
}

#[allow(clippy::too_many_arguments)]
pub fn build_hud(
    ui: &mut Ui,
    hud: &mut HudState,
    settings: &mut ReadingSettings,
    config: &mut AppConfig,
    camera: &mut CameraState,
    doc_title: &str,
    page_label: &str,
    page_count: usize,
    current_page: Option<usize>,
    is_bookmarked: bool,
    toc: &[TocEntry],
    bookmarks: &[Bookmark],
    highlights: &[TextHighlight],
    search_match_count: usize,
    active_search_idx: Option<usize>,
    search_in_flight: bool,
    fore_edge_tooltip: Option<(usize, egui::Pos2)>,
    has_document: bool,
    recent_books: &[RecentBook],
    hovered_drop_label: Option<&str>,
    cursor_mode: CursorMode,
    active_highlight_color: HighlightColor,
    copy_pill_pos: Option<Pos2>,
    highlight_popover: Option<&HighlightPopover>,
    ocr_active: bool,
    ocr_lang_draft: &mut String,
    ocr_status_text: &str,
) -> Vec<HudAction> {
    let mut actions = Vec::new();
    let ctx = ui.ctx().clone();

    if let Some(drop_name) = hovered_drop_label {
        egui::Area::new(egui::Id::unique("drop_file_overlay"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 68.0))
            .interactable(false)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(32, 25, 20, 240))
                    .stroke(Stroke::new(
                        1.5,
                        Color32::from_rgba_unmultiplied(235, 190, 118, 200),
                    ))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(18, 10))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Drop PDF to open: {drop_name}"))
                                .font(FontId::proportional(15.0))
                                .color(Color32::from_rgb(248, 238, 218))
                                .strong(),
                        );
                    });
            });
    }

    if let Some((target_page, pos)) = fore_edge_tooltip {
        egui::Area::new(egui::Id::unique("fore_edge_tooltip"))
            .fixed_pos(egui::pos2(pos.x + 14.0, (pos.y - 28.0).max(8.0)))
            .interactable(false)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 232))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(255, 232, 200, 56),
                    ))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Jump to p. {}", target_page + 1))
                                .font(FontId::proportional(13.0))
                                .color(Color32::from_rgb(246, 236, 218))
                                .strong(),
                        );
                    });
            });
    }

    if let Some(msg) = hud.active_status(Instant::now()) {
        let is_positive = matches!(
            msg,
            "Copied" | "Highlighted" | "Undone" | "Redone" | "Deleted"
        );
        let (fill, stroke_col, text_col) = if is_positive {
            (
                Color32::from_rgba_unmultiplied(24, 22, 20, 238),
                Color32::from_rgba_unmultiplied(224, 192, 136, 130),
                Color32::from_rgb(246, 238, 224),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(48, 28, 24, 240),
                Color32::from_rgba_unmultiplied(235, 168, 130, 145),
                Color32::from_rgb(248, 232, 218),
            )
        };
        egui::Area::new(egui::Id::unique("hud_status_toast"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 62.0))
            .interactable(false)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(fill)
                    .stroke(Stroke::new(1.0, stroke_col))
                    .corner_radius(CornerRadius::same(12))
                    .inner_margin(egui::Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(msg)
                                .font(FontId::proportional(13.5))
                                .color(text_col),
                        );
                    });
            });
    }

    if let Some(raw_pos) = copy_pill_pos {
        let content = ctx.content_rect();
        let x = (raw_pos.x + 8.0).clamp(content.left() + 12.0, (content.right() - 78.0).max(12.0));
        let y = (raw_pos.y - 36.0).clamp(content.top() + 12.0, (content.bottom() - 42.0).max(12.0));
        egui::Area::new(egui::Id::unique("selection_copy_pill"))
            .fixed_pos(Pos2::new(x, y))
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(22, 20, 18, 242))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(226, 194, 140, 118),
                    ))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(8, 4))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Copy")
                                            .font(FontId::proportional(13.0))
                                            .color(Color32::from_rgb(246, 236, 218)),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(format!("Copy selected text ({MOD_KEY}+C)"))
                                .clicked()
                            {
                                actions.push(HudAction::CopySelection);
                            }
                            ui.separator();
                            let (dot_rect, dot_resp) =
                                ui.allocate_exact_size(Vec2::new(12.0, 12.0), Sense::click());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                4.5,
                                highlight_swatch_color32(active_highlight_color),
                            );
                            let btn_resp = ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Highlight")
                                            .font(FontId::proportional(13.0))
                                            .color(Color32::from_rgb(246, 236, 218)),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text(format!(
                                    "Highlight with {} (H)",
                                    active_highlight_color.label()
                                ));
                            if btn_resp.clicked() || dot_resp.clicked() {
                                actions.push(HudAction::HighlightSelection);
                            }
                        });
                    });
            });
    }

    if let Some(pop) = highlight_popover {
        let content = ctx.content_rect();
        let x =
            (pop.pos.x - 125.0).clamp(content.left() + 12.0, (content.right() - 295.0).max(12.0));
        let y = (pop.pos.y - 44.0).clamp(content.top() + 12.0, (content.bottom() - 48.0).max(12.0));
        egui::Area::new(egui::Id::unique("highlight_edit_popover"))
            .fixed_pos(Pos2::new(x, y))
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(22, 20, 18, 244))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(226, 194, 140, 118),
                    ))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(8, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            for color in HighlightColor::ALL {
                                if swatch_button(ui, color, pop.color == color).clicked()
                                    && pop.color != color
                                {
                                    actions.push(HudAction::RecolorHighlight {
                                        id: pop.highlight_id,
                                        color,
                                    });
                                }
                            }
                            ui.separator();
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Copy")
                                            .font(FontId::proportional(13.0))
                                            .color(Color32::from_rgb(246, 236, 218)),
                                    )
                                    .frame(false),
                                )
                                .on_hover_text("Copy highlighted text")
                                .clicked()
                            {
                                actions.push(HudAction::CopyHighlight(pop.highlight_id));
                            }
                            if icon_button(
                                ui,
                                Vec2::new(24.0, 24.0),
                                true,
                                "Delete highlight",
                                draw_trash_icon,
                            )
                            .clicked()
                            {
                                actions.push(HudAction::DeleteHighlight(pop.highlight_id));
                            }
                        });
                    });
            });
    }

    if ocr_active {
        let time_s = ctx.input(|i| i.time);
        ctx.request_repaint();
        egui::Area::new(egui::Id::unique("hud_ocr_pill"))
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -18.0))
            .interactable(false)
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 224))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(228, 192, 136, 86),
                    ))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(egui::Margin::symmetric(11, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(13.0, 13.0), Sense::hover());
                            draw_spinner(
                                ui.painter(),
                                rect.center(),
                                5.5,
                                time_s,
                                Color32::from_rgb(220, 184, 128),
                            );
                            ui.label(
                                RichText::new("OCR...")
                                    .font(FontId::proportional(12.5))
                                    .color(Color32::from_rgba_unmultiplied(240, 228, 206, 228)),
                            );
                        });
                    });
            });
    }

    if let Some(ref loading_name) = hud.loading_label {
        let time_s = ctx.input(|i| i.time);
        ctx.request_repaint();
        egui::Area::new(egui::Id::unique("hud_loading_pill"))
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .interactable(false)
            .order(egui::Order::Foreground)
            .show(&ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(20, 17, 15, 238))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(228, 192, 136, 115),
                    ))
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(egui::Margin::symmetric(18, 11))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 11.0;
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(20.0, 20.0), Sense::hover());
                            draw_spinner(
                                ui.painter(),
                                rect.center(),
                                8.0,
                                time_s,
                                Color32::from_rgb(220, 184, 128),
                            );
                            ui.label(
                                RichText::new(format!(
                                    "Opening {}...",
                                    truncate_label(loading_name, 34)
                                ))
                                .font(FontId::proportional(14.5))
                                .color(Color32::from_rgb(246, 236, 218)),
                            );
                        });
                    });
            });
    }

    if !has_document {
        draw_recent_books_modal(&ctx, config, recent_books, &mut actions);
        return actions;
    }

    // Skip rendering entirely once faded out so invisible widgets never intercept clicks.
    if hud.opacity <= 0.01 {
        return actions;
    }
    let opacity = hud.opacity.clamp(0.0, 1.0);

    // 1. Top-left compact floating pill: Open, Recent, ToC, Bookmarks, Highlights, Find.
    egui::Area::new(egui::Id::unique("hud_top_left"))
        .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 12.0))
        .show(&ctx, |ui| {
            ui.set_opacity(opacity);
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ui.button("Open").on_hover_text("Open PDF (O)").clicked() {
                        actions.push(HudAction::OpenPdf);
                    }
                    if ui
                        .selectable_label(hud.is_overlay_open(ActiveOverlay::Recent), "Recent")
                        .on_hover_text("Recently opened books")
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Recent)
                    {
                        actions.push(action);
                    }
                    if ui
                        .selectable_label(hud.is_overlay_open(ActiveOverlay::Toc), "ToC")
                        .on_hover_text("Table of Contents")
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Toc)
                    {
                        actions.push(action);
                    }
                    let bm_btn_label = if bookmarks.is_empty() {
                        "Bookmarks".to_string()
                    } else {
                        format!("Bookmarks ({})", bookmarks.len())
                    };
                    if ui
                        .selectable_label(
                            hud.is_overlay_open(ActiveOverlay::Bookmarks),
                            bm_btn_label,
                        )
                        .on_hover_text("Saved bookmarks")
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Bookmarks)
                    {
                        actions.push(action);
                    }
                    let hl_btn_label = if highlights.is_empty() {
                        "Highlights".to_string()
                    } else {
                        format!("Highlights ({})", highlights.len())
                    };
                    if ui
                        .selectable_label(
                            hud.is_overlay_open(ActiveOverlay::Highlights),
                            hl_btn_label,
                        )
                        .on_hover_text("Saved highlights")
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Highlights)
                    {
                        actions.push(action);
                    }
                    if ui
                        .selectable_label(hud.is_overlay_open(ActiveOverlay::Find), "Find")
                        .on_hover_text(format!("Search document ({MOD_KEY}+F)"))
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Find)
                    {
                        actions.push(action);
                    }
                });
            });
        });

    // 2. Top-center slim title + page pill (click to open inline "Go to page" numeric input).
    egui::Area::new(egui::Id::unique("hud_top_center"))
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 12.0))
        .show(&ctx, |ui| {
            ui.set_opacity(opacity);
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if hud.goto_page_open && page_count > 0 {
                        ui.label(
                            RichText::new("Go to p.")
                                .font(FontId::proportional(14.0))
                                .color(Color32::from_rgb(232, 220, 200)),
                        );
                        let output = egui::TextEdit::singleline(&mut hud.goto_input)
                            .desired_width(60.0)
                            .hint_text(format!("1-{page_count}"))
                            .show(ui);
                        let resp = output.response;
                        if hud.focus_goto {
                            resp.request_focus();
                            let mut state = output.state;
                            state
                                .cursor
                                .set_char_range(Some(egui::text::CCursorRange::two(
                                    egui::text::CCursor::new(0),
                                    egui::text::CCursor::new(hud.goto_input.chars().count()),
                                )));
                            state.store(&ctx, resp.id);
                            hud.focus_goto = false;
                        }
                        let submit = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                        if submit {
                            if let Ok(p) = hud.goto_input.trim().parse::<usize>()
                                && p >= 1
                            {
                                actions.push(HudAction::JumpToPage(
                                    (p - 1).min(page_count.saturating_sub(1)),
                                ));
                            }
                            hud.goto_page_open = false;
                        } else if ui.input(|i| i.key_pressed(Key::Escape)) {
                            hud.goto_page_open = false;
                        }
                        ui.label(
                            RichText::new(format!("/ {page_count}"))
                                .font(FontId::proportional(14.0))
                                .color(Color32::from_rgba_unmultiplied(210, 195, 172, 195)),
                        );
                    } else {
                        let short_title = truncate_label(doc_title, 32);
                        let resp = ui
                            .add(
                                egui::Button::new(
                                    RichText::new(format!("{short_title}  |  {page_label}"))
                                        .font(FontId::proportional(14.5))
                                        .color(Color32::from_rgb(240, 228, 208)),
                                )
                                .frame(false),
                            )
                            .on_hover_text(format!("Click to jump to page ({MOD_KEY}+G)"));
                        if resp.clicked()
                            && page_count > 0
                            && let Some(action) = hud.open_goto_page(current_page)
                        {
                            actions.push(action);
                        }
                    }
                });
            });
        });

    // 3. Top-right compact floating pill: vector Bookmark ribbon toggle, Mood cycle, Settings.
    egui::Area::new(egui::Id::unique("hud_top_right"))
        .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 12.0))
        .show(&ctx, |ui| {
            ui.set_opacity(opacity);
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let bm_color = if is_bookmarked {
                        Color32::from_rgb(196, 72, 62)
                    } else {
                        Color32::from_rgba_unmultiplied(235, 224, 206, 228)
                    };
                    let bm_tip = if is_bookmarked {
                        "Remove bookmark from current spread (B)"
                    } else {
                        "Bookmark current spread (B)"
                    };
                    if icon_button(ui, Vec2::new(28.0, 28.0), true, bm_tip, |p, r, _| {
                        draw_bookmark_icon(p, r.shrink(2.0), is_bookmarked, bm_color);
                    })
                    .clicked()
                    {
                        actions.push(HudAction::ToggleBookmark);
                    }
                    if ui
                        .button(settings.mood.label())
                        .on_hover_text("Cycle reading mood (L)")
                        .clicked()
                    {
                        actions.push(HudAction::CycleMood);
                    }
                    if ui
                        .selectable_label(hud.is_overlay_open(ActiveOverlay::Settings), "Settings")
                        .on_hover_text("Bookplate, mood, recent books & view")
                        .clicked()
                        && let Some(action) = hud.toggle_overlay(ActiveOverlay::Settings)
                    {
                        actions.push(action);
                    }
                });
            });
        });

    // 4. Bottom-center slim page scrubber + zoom pill.
    egui::Area::new(egui::Id::unique("hud_bottom_center"))
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -16.0))
        .show(&ctx, |ui| {
            ui.set_opacity(opacity);
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;

                    if icon_button(
                        ui,
                        Vec2::new(26.0, 26.0),
                        true,
                        "Previous spread (Left)",
                        |p, r, c| draw_chevron_icon(p, r, false, c),
                    )
                    .clicked()
                    {
                        actions.push(HudAction::PrevPage);
                    }

                    if page_count > 1 {
                        let mut page_num = current_page.unwrap_or(0) + 1;
                        let slider = egui::Slider::new(&mut page_num, 1..=page_count)
                            .show_value(false)
                            .trailing_fill(true);
                        let resp = ui.add_sized([190.0, 20.0], slider);
                        if resp.changed() {
                            actions.push(HudAction::JumpToPage(page_num.saturating_sub(1)));
                        }
                        ui.label(
                            RichText::new(format!("{page_num} / {page_count}"))
                                .font(FontId::proportional(13.5))
                                .color(Color32::from_rgba_unmultiplied(234, 222, 200, 230)),
                        );
                    }

                    if icon_button(
                        ui,
                        Vec2::new(26.0, 26.0),
                        true,
                        "Next spread (Right)",
                        |p, r, c| draw_chevron_icon(p, r, true, c),
                    )
                    .clicked()
                    {
                        actions.push(HudAction::NextPage);
                    }

                    ui.separator();
                    egui::Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(32, 28, 25, 220))
                        .stroke(Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(255, 232, 200, 26),
                        ))
                        .corner_radius(CornerRadius::same(9))
                        .inner_margin(egui::Margin::same(2))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 2.0;
                                if mode_segment_button(
                                    ui,
                                    Vec2::new(26.0, 24.0),
                                    cursor_mode == CursorMode::Hand,
                                    "Hand / Turn pages (V)",
                                    draw_hand_icon,
                                )
                                .clicked()
                                {
                                    actions.push(HudAction::SetCursorMode(CursorMode::Hand));
                                }
                                if mode_segment_button(
                                    ui,
                                    Vec2::new(26.0, 24.0),
                                    cursor_mode == CursorMode::Select,
                                    "Select text (S)",
                                    draw_ibeam_icon,
                                )
                                .clicked()
                                {
                                    actions.push(HudAction::SetCursorMode(CursorMode::Select));
                                }
                                let hl_accent = highlight_swatch_color32(active_highlight_color);
                                if mode_segment_button(
                                    ui,
                                    Vec2::new(26.0, 24.0),
                                    cursor_mode == CursorMode::Highlight,
                                    "Highlight text (H)",
                                    |p, r, c| draw_highlighter_icon(p, r, c, hl_accent),
                                )
                                .clicked()
                                {
                                    actions.push(HudAction::SetCursorMode(CursorMode::Highlight));
                                }
                            });
                        });

                    if cursor_mode == CursorMode::Highlight {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            for color in HighlightColor::ALL {
                                if swatch_button(ui, color, active_highlight_color == color)
                                    .clicked()
                                {
                                    actions.push(HudAction::SetHighlightColor(color));
                                }
                            }
                        });
                    }

                    ui.separator();
                    if ui
                        .button(format!("{:.0}%", camera.target_zoom * 100.0))
                        .on_hover_text("Reset zoom, pan & tilt (0)")
                        .clicked()
                    {
                        actions.push(HudAction::ResetZoom);
                    }
                });
            });
        });

    // 5. Mutually exclusive active overlay.
    match hud.active_overlay {
        Some(ActiveOverlay::Find) => {
            egui::Area::new(egui::Id::unique("hud_find_bar"))
                .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_pill_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut hud.search_query)
                                    .desired_width(190.0)
                                    .hint_text("Find in book..."),
                            );
                            if hud.focus_find {
                                resp.request_focus();
                                hud.focus_find = false;
                            }
                            if resp.changed() {
                                actions.push(HudAction::SearchQueryChanged);
                            }

                            if ui.input(|i| i.key_pressed(Key::Enter)) && resp.has_focus() {
                                let shift = ui.input(|i| i.modifiers.shift);
                                actions.push(HudAction::SearchStep(if shift { -1 } else { 1 }));
                                resp.request_focus();
                            }

                            let count_label = if hud.search_query.trim().is_empty() {
                                String::new()
                            } else if search_in_flight {
                                "...".to_string()
                            } else if search_match_count == 0 {
                                "0".to_string()
                            } else {
                                let cur = active_search_idx.map(|i| i + 1).unwrap_or(1);
                                format!("{cur} / {search_match_count}")
                            };
                            if !count_label.is_empty() {
                                ui.label(
                                    RichText::new(count_label)
                                        .font(FontId::proportional(13.5))
                                        .color(Color32::from_rgba_unmultiplied(228, 212, 186, 220)),
                                );
                            }

                            if icon_button(
                                ui,
                                Vec2::new(26.0, 26.0),
                                search_match_count > 0,
                                "Previous match (Shift+Enter)",
                                |p, r, c| draw_chevron_icon(p, r, false, c),
                            )
                            .clicked()
                            {
                                actions.push(HudAction::SearchStep(-1));
                            }
                            if icon_button(
                                ui,
                                Vec2::new(26.0, 26.0),
                                search_match_count > 0,
                                "Next match (Enter)",
                                |p, r, c| draw_chevron_icon(p, r, true, c),
                            )
                            .clicked()
                            {
                                actions.push(HudAction::SearchStep(1));
                            }
                            if icon_button(
                                ui,
                                Vec2::new(26.0, 26.0),
                                true,
                                "Close Find (Esc)",
                                draw_close_icon,
                            )
                            .clicked()
                            {
                                hud.close_find();
                                actions.push(HudAction::SearchClose);
                            }
                        });
                    });
                });
        }
        Some(ActiveOverlay::Recent) => {
            let max_drawer_h = (ctx.content_rect().height() - 130.0).max(220.0);
            egui::Area::new(egui::Id::unique("hud_recent_panel"))
                .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_drawer_frame().show(ui, |ui| {
                        ui.set_width(320.0);
                        ui.set_max_height(max_drawer_h);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Recent Books")
                                    .font(FontId::proportional(16.0))
                                    .color(Color32::from_rgb(246, 236, 220))
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Vec2::new(24.0, 24.0),
                                        true,
                                        "Close (Esc)",
                                        draw_close_icon,
                                    )
                                    .clicked()
                                    {
                                        hud.close_overlay(ActiveOverlay::Recent);
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        draw_recent_popover_list(ui, recent_books, &mut actions);
                    });
                });
        }
        Some(ActiveOverlay::Toc) => {
            let max_drawer_h = (ctx.content_rect().height() - 130.0).max(220.0);
            egui::Area::new(egui::Id::unique("hud_toc_panel"))
                .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_drawer_frame().show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.set_max_height(max_drawer_h);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Table of Contents")
                                    .font(FontId::proportional(16.0))
                                    .color(Color32::from_rgb(246, 236, 220))
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Vec2::new(24.0, 24.0),
                                        true,
                                        "Close (Esc)",
                                        draw_close_icon,
                                    )
                                    .clicked()
                                    {
                                        hud.close_overlay(ActiveOverlay::Toc);
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        draw_toc_panel(ui, toc, current_page, &mut actions);
                    });
                });
        }
        Some(ActiveOverlay::Bookmarks) => {
            let max_drawer_h = (ctx.content_rect().height() - 130.0).max(220.0);
            egui::Area::new(egui::Id::unique("hud_bookmarks_panel"))
                .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_drawer_frame().show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.set_max_height(max_drawer_h);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Bookmarks")
                                    .font(FontId::proportional(16.0))
                                    .color(Color32::from_rgb(246, 236, 220))
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Vec2::new(24.0, 24.0),
                                        true,
                                        "Close (Esc)",
                                        draw_close_icon,
                                    )
                                    .clicked()
                                    {
                                        hud.close_overlay(ActiveOverlay::Bookmarks);
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);
                        let toggle_label = if is_bookmarked {
                            "Remove current bookmark"
                        } else {
                            "Add bookmark for current spread"
                        };
                        if ui.button(toggle_label).clicked() {
                            actions.push(HudAction::ToggleBookmark);
                        }
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        draw_bookmarks_panel(ui, hud, bookmarks, &mut actions);
                    });
                });
        }
        Some(ActiveOverlay::Highlights) => {
            let max_drawer_h = (ctx.content_rect().height() - 130.0).max(220.0);
            egui::Area::new(egui::Id::unique("hud_highlights_panel"))
                .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_drawer_frame().show(ui, |ui| {
                        ui.set_width(320.0);
                        ui.set_max_height(max_drawer_h);

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("Highlights")
                                    .font(FontId::proportional(16.0))
                                    .color(Color32::from_rgb(246, 236, 220))
                                    .strong(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if icon_button(
                                        ui,
                                        Vec2::new(24.0, 24.0),
                                        true,
                                        "Close (Esc)",
                                        draw_close_icon,
                                    )
                                    .clicked()
                                    {
                                        hud.close_overlay(ActiveOverlay::Highlights);
                                    }
                                },
                            );
                        });
                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        draw_highlights_panel(ui, highlights, &mut actions);
                    });
                });
        }
        Some(ActiveOverlay::Settings) => {
            let max_drawer_h = (ctx.content_rect().height() - 130.0).max(220.0);
            egui::Area::new(egui::Id::unique("hud_settings_popover"))
                .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 62.0))
                .show(&ctx, |ui| {
                    ui.set_opacity(opacity);
                    glass_drawer_frame().show(ui, |ui| {
                        ui.set_width(300.0);
                        ui.set_max_height(max_drawer_h);
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            draw_settings_panel(
                                ui,
                                camera,
                                settings,
                                config,
                                ocr_lang_draft,
                                ocr_status_text,
                                &mut actions,
                            );
                        });
                    });
                });
        }
        None => {}
    }

    actions
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars.saturating_sub(3)).collect();
        format!("{prefix}...")
    }
}

fn flatten_toc_pages(entries: &[TocEntry], out: &mut Vec<usize>) {
    for e in entries {
        out.push(e.page_index);
        flatten_toc_pages(&e.children, out);
    }
}

fn active_chapter_page(toc: &[TocEntry], current_page: Option<usize>) -> Option<usize> {
    let cur = current_page?;
    let mut pages = Vec::new();
    flatten_toc_pages(toc, &mut pages);
    pages.into_iter().filter(|&p| p <= cur).max()
}

fn draw_toc_panel(
    ui: &mut Ui,
    toc: &[TocEntry],
    current_page: Option<usize>,
    actions: &mut Vec<HudAction>,
) {
    if toc.is_empty() {
        ui.weak("This PDF has no embedded table of contents.");
        return;
    }
    let active_p = active_chapter_page(toc, current_page);
    egui::ScrollArea::vertical().show(ui, |ui| {
        for entry in toc {
            draw_toc_entry(ui, entry, 0, active_p, actions);
        }
    });
}

fn draw_toc_entry(
    ui: &mut Ui,
    entry: &TocEntry,
    depth: usize,
    active_chapter_page: Option<usize>,
    actions: &mut Vec<HudAction>,
) {
    let indent = (depth as f32 * 14.0).min(70.0);
    let label = if entry.title.trim().is_empty() {
        format!("Page {}", entry.page_index + 1)
    } else {
        entry.title.clone()
    };
    let is_active = active_chapter_page == Some(entry.page_index);
    let text_col = if is_active {
        Color32::from_rgb(245, 206, 138)
    } else {
        Color32::from_rgb(232, 222, 208)
    };
    ui.horizontal(|ui| {
        ui.add_space(indent);
        let mut rich =
            RichText::new(format!("{label}  ({})", entry.page_index + 1)).color(text_col);
        if is_active {
            rich = rich.strong();
        }
        if ui.add(egui::Button::new(rich).frame(false)).clicked() {
            actions.push(HudAction::JumpToPage(entry.page_index));
        }
    });
    for child in &entry.children {
        draw_toc_entry(ui, child, depth + 1, active_chapter_page, actions);
    }
}

fn draw_bookmarks_panel(
    ui: &mut Ui,
    hud: &mut HudState,
    bookmarks: &[Bookmark],
    actions: &mut Vec<HudAction>,
) {
    if bookmarks.is_empty() {
        ui.weak("No bookmarks yet. Press B or click the ribbon icon to save a page.");
        return;
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        for bm in bookmarks {
            let is_editing = hud.editing_bookmark_id == Some(bm.id);
            let card_resp = list_card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                if is_editing {
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut hud.editing_bookmark_text)
                            .desired_width(ui.available_width())
                            .hint_text("Short label (optional)"),
                    );
                    if hud.focus_bookmark_edit {
                        resp.request_focus();
                        hud.focus_bookmark_edit = false;
                    }
                    let enter = ui.input(|i| i.key_pressed(Key::Enter));
                    let esc = ui.input(|i| i.key_pressed(Key::Escape));
                    if esc {
                        hud.editing_bookmark_id = None;
                    } else if enter || resp.lost_focus() {
                        actions.push(HudAction::UpdateBookmarkLabel {
                            id: bm.id,
                            label: hud.editing_bookmark_text.trim().to_string(),
                        });
                        hud.editing_bookmark_id = None;
                    }
                } else {
                    ui.horizontal(|ui| {
                        let title = if bm.label.trim().is_empty() {
                            format!("Page {}", bm.page_index + 1)
                        } else {
                            format!("{} - p. {}", bm.label.trim(), bm.page_index + 1)
                        };
                        let link_resp = ui.add(
                            egui::Button::new(
                                RichText::new(title)
                                    .color(Color32::from_rgb(246, 236, 220))
                                    .strong(),
                            )
                            .frame(false),
                        );
                        if link_resp.double_clicked() {
                            hud.editing_bookmark_id = Some(bm.id);
                            hud.editing_bookmark_text = bm.label.clone();
                            hud.focus_bookmark_edit = true;
                        } else if link_resp.clicked() {
                            actions.push(HudAction::JumpToPage(bm.page_index));
                        }

                        let hovered =
                            ui.rect_contains_pointer(ui.max_rect()) || link_resp.hovered();
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if hovered
                                && icon_button(
                                    ui,
                                    Vec2::new(22.0, 22.0),
                                    true,
                                    "Remove bookmark",
                                    draw_close_icon,
                                )
                                .clicked()
                            {
                                actions.push(HudAction::RemoveBookmark(bm.id));
                            }
                        });
                    });
                }
            });
            if !is_editing && card_resp.response.double_clicked() {
                hud.editing_bookmark_id = Some(bm.id);
                hud.editing_bookmark_text = bm.label.clone();
                hud.focus_bookmark_edit = true;
            }
            ui.add_space(4.0);
        }
        ui.add_space(4.0);
        ui.small("Tip: double-click a bookmark to edit its label.");
    });
}

fn draw_highlights_panel(ui: &mut Ui, highlights: &[TextHighlight], actions: &mut Vec<HudAction>) {
    if highlights.is_empty() {
        ui.weak("No highlights yet. Select text and press H, or switch to Highlight mode (H).");
        return;
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        for hl in highlights {
            list_card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let (dot_rect, _) =
                        ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                    ui.painter().circle_filled(
                        dot_rect.center(),
                        4.5,
                        highlight_swatch_color32(hl.color),
                    );
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(format!("p. {}", hl.page_index + 1))
                                    .font(FontId::proportional(13.0))
                                    .color(Color32::from_rgb(232, 206, 168))
                                    .strong(),
                            )
                            .frame(false),
                        )
                        .on_hover_text("Jump to highlighted page")
                        .clicked()
                    {
                        actions.push(HudAction::JumpToPage(hl.page_index));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(
                            ui,
                            Vec2::new(22.0, 22.0),
                            true,
                            "Delete highlight",
                            draw_trash_icon,
                        )
                        .clicked()
                        {
                            actions.push(HudAction::DeleteHighlight(hl.id));
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Copy")
                                        .font(FontId::proportional(12.0))
                                        .color(Color32::from_rgba_unmultiplied(232, 220, 202, 215)),
                                )
                                .frame(false),
                            )
                            .on_hover_text("Copy highlighted text")
                            .clicked()
                        {
                            actions.push(HudAction::CopyHighlight(hl.id));
                        }
                    });
                });

                let quote = hl.quote_text.trim();
                if !quote.is_empty() {
                    let preview = truncate_label(quote, 140);
                    let resp = ui
                        .add(
                            egui::Label::new(
                                RichText::new(preview)
                                    .font(FontId::proportional(13.0))
                                    .color(Color32::from_rgb(242, 232, 216)),
                            )
                            .wrap()
                            .sense(Sense::click()),
                        )
                        .on_hover_text("Jump to highlighted page");
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if resp.clicked() {
                        actions.push(HudAction::JumpToPage(hl.page_index));
                    }
                }
            });
            ui.add_space(5.0);
        }
    });
}

fn draw_recent_popover_list(
    ui: &mut Ui,
    recent_books: &[RecentBook],
    actions: &mut Vec<HudAction>,
) {
    if recent_books.is_empty() {
        ui.weak("No recent books yet. Click Open to choose a PDF.");
        return;
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        for book in recent_books {
            let exists = std::path::Path::new(&book.path).is_file();
            let raw_title = if book.title.trim().is_empty() {
                std::path::Path::new(&book.path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&book.path)
                    .to_string()
            } else {
                book.title.clone()
            };
            let title = crate::textures::clean_bookplate_title(&raw_title);
            let progress_str = if !exists {
                "Missing file".to_string()
            } else if book.page_count > 0 {
                format!(
                    "p. {} / {}",
                    (book.last_page + 1).min(book.page_count),
                    book.page_count
                )
            } else {
                "Ready".to_string()
            };

            let row_w = ui.available_width();
            let row_h = 48.0;
            let (row_rect, row_resp) =
                ui.allocate_exact_size(Vec2::new(row_w, row_h), Sense::click());
            let remove_rect = Rect::from_center_size(
                Pos2::new(row_rect.right() - 18.0, row_rect.center().y),
                Vec2::new(22.0, 22.0),
            );
            let remove_resp = ui
                .interact(
                    remove_rect,
                    ui.scope_id().with(("recent_remove", &book.path)),
                    Sense::click(),
                )
                .on_hover_text("Remove from recent");

            let row_hovered = row_resp.hovered() || remove_resp.hovered();
            if row_hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let bg = if row_hovered {
                Color32::from_rgba_unmultiplied(56, 46, 38, 238)
            } else {
                Color32::from_rgba_unmultiplied(30, 26, 24, 224)
            };
            let border = if row_hovered {
                Color32::from_rgba_unmultiplied(255, 232, 200, 68)
            } else {
                Color32::from_rgba_unmultiplied(255, 232, 200, 24)
            };
            ui.painter().rect(
                row_rect,
                CornerRadius::same(8),
                bg,
                Stroke::new(1.0, border),
                egui::StrokeKind::Inside,
            );

            let title_col = if exists {
                Color32::from_rgb(246, 236, 220)
            } else {
                Color32::from_rgba_unmultiplied(208, 168, 148, 210)
            };
            let sub_col = if exists {
                Color32::from_rgba_unmultiplied(214, 194, 164, 205)
            } else {
                Color32::from_rgba_unmultiplied(216, 138, 118, 200)
            };
            let text_left = row_rect.left() + 11.0;
            ui.painter().text(
                Pos2::new(text_left, row_rect.top() + 15.0),
                Align2::LEFT_CENTER,
                truncate_label(&title, 30),
                FontId::proportional(14.0),
                title_col,
            );
            ui.painter().text(
                Pos2::new(text_left, row_rect.top() + 33.0),
                Align2::LEFT_CENTER,
                progress_str,
                FontId::proportional(12.0),
                sub_col,
            );

            if row_hovered {
                if remove_resp.hovered() {
                    ui.painter().rect_filled(
                        remove_rect,
                        CornerRadius::same(6),
                        Color32::from_rgba_unmultiplied(120, 56, 48, 220),
                    );
                }
                let x_col = if remove_resp.hovered() {
                    Color32::from_rgb(252, 234, 224)
                } else {
                    Color32::from_rgba_unmultiplied(222, 208, 190, 210)
                };
                draw_close_icon(ui.painter(), remove_rect, x_col);
            }

            if remove_resp.clicked() {
                actions.push(HudAction::RemoveRecent(PathBuf::from(&book.path)));
            } else if row_resp.clicked() {
                actions.push(HudAction::OpenBook(PathBuf::from(&book.path)));
            }

            ui.add_space(5.0);
        }
    });
}

fn draw_settings_panel(
    ui: &mut Ui,
    camera: &mut CameraState,
    settings: &mut ReadingSettings,
    config: &mut AppConfig,
    ocr_lang_draft: &mut String,
    ocr_status_text: &str,
    actions: &mut Vec<HudAction>,
) {
    ui.label(RichText::new("Reading Mood (L)").strong());
    ui.horizontal_wrapped(|ui| {
        for mood in ReadingMood::ALL {
            if ui
                .selectable_label(settings.mood == mood, mood.label())
                .clicked()
            {
                settings.mood = mood;
            }
        }
    });

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("Camera").strong());
    ui.add(
        egui::Slider::new(
            &mut camera.target_tilt_deg,
            CameraState::MIN_TILT_DEG..=CameraState::MAX_TILT_DEG,
        )
        .text("Tilt (Up/Down)")
        .suffix(" deg"),
    );
    ui.add(
        egui::Slider::new(
            &mut camera.target_zoom,
            CameraState::MIN_ZOOM..=CameraState::MAX_ZOOM,
        )
        .text("Zoom (+/-)")
        .suffix("x"),
    );
    ui.checkbox(&mut settings.invert_touchpad_swipe, "Invert touchpad swipe")
        .on_hover_text("Flip two-finger horizontal swipe direction");
    ui.checkbox(
        &mut config.auto_reopen_last_book,
        "Auto-reopen last book on launch",
    );

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("Bookplate").strong());
    let placeholder_col = Color32::from_rgba_unmultiplied(215, 202, 185, 140);
    ui.add(
        egui::TextEdit::singleline(&mut config.bookplate_heading)
            .background_color(Color32::from_rgba_unmultiplied(36, 32, 29, 242))
            .text_color(Color32::from_rgb(245, 236, 222))
            .hint_text(RichText::new("Motto heading").color(placeholder_col)),
    );
    ui.add(
        egui::TextEdit::singleline(&mut config.bookplate_subheading)
            .background_color(Color32::from_rgba_unmultiplied(36, 32, 29, 242))
            .text_color(Color32::from_rgb(245, 236, 222))
            .hint_text(RichText::new("Translation / subtitle").color(placeholder_col)),
    );
    ui.checkbox(&mut config.ex_libris_show_book_title, "Show book title");

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("OCR").strong());
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(ocr_lang_draft)
                .desired_width(175.0)
                .background_color(Color32::from_rgba_unmultiplied(36, 32, 29, 242))
                .text_color(Color32::from_rgb(245, 236, 222))
                .hint_text(RichText::new("eng+nep+san+hin").color(placeholder_col)),
        );
        let commit_enter = resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let commit_btn = ui
            .button("Apply")
            .on_hover_text("Apply Tesseract language codes (e.g. eng+nep+san+hin)")
            .clicked();
        if commit_enter || commit_btn {
            actions.push(HudAction::ApplyOcrLanguages(ocr_lang_draft.clone()));
        }
    });
    ui.label(
        RichText::new(ocr_status_text)
            .small()
            .color(Color32::from_rgba_unmultiplied(214, 198, 174, 185)),
    );

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("Shortcuts").strong());
    ui.small("Left / Right / Space / Shift+Space : Turn spread");
    ui.small("Up / Down : Camera tilt");
    ui.small("V / S / H : Hand / Select / Highlight mode");
    ui.small(format!("{MOD_KEY}+C : Copy selected text"));
    ui.small(format!(
        "{MOD_KEY}+Z / {MOD_KEY}+Shift+Z : Undo / Redo highlight"
    ));
    ui.small(format!("{MOD_KEY}+F : Find in book"));
    ui.small(format!("{MOD_KEY}+G : Go to page"));
    ui.small("B : Toggle bookmark");
    ui.small("L : Cycle reading mood");
    ui.small(format!("Pinch / {MOD_KEY}+Wheel / + / - / 0 : Zoom"));
    ui.small("F1 : Lock / unlock HUD");
    ui.small("Esc : Cancel / close / reset zoom");
    ui.small(format!("{MOD_KEY}+Q : Quit"));
}

fn draw_recent_books_modal(
    ctx: &Context,
    config: &mut AppConfig,
    recent_books: &[RecentBook],
    actions: &mut Vec<HudAction>,
) {
    let max_h = (ctx.content_rect().height() - 140.0).max(260.0);

    egui::Area::new(egui::Id::unique("recent_books_modal"))
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            glass_drawer_frame()
                .fill(Color32::from_rgba_unmultiplied(18, 16, 15, 242))
                .corner_radius(CornerRadius::same(16))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(460.0);
                    ui.set_max_height(max_h);

                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("Bifolia")
                                    .size(20.0)
                                    .color(Color32::from_rgb(246, 236, 218))
                                    .strong(),
                            );
                            ui.label(
                                RichText::new("Recent Books - drop a PDF anywhere to read")
                                    .size(13.0)
                                    .color(Color32::from_rgba_unmultiplied(212, 198, 178, 195)),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let open_btn = egui::Button::new(
                                RichText::new("Open PDF...")
                                    .color(Color32::from_rgb(28, 22, 16))
                                    .strong(),
                            )
                            .fill(Color32::from_rgb(220, 184, 128))
                            .corner_radius(CornerRadius::same(9));
                            if ui.add(open_btn).clicked() {
                                actions.push(HudAction::OpenPdf);
                            }
                        });
                    });

                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);

                    if recent_books.is_empty() {
                        ui.label(
                            RichText::new(
                                "No recent books yet. Click Open PDF... or drag a .pdf file onto the window.",
                            )
                            .color(Color32::from_rgba_unmultiplied(214, 200, 182, 200)),
                        );
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height((max_h - 125.0).max(120.0))
                            .show(ui, |ui| {
                                for book in recent_books {
                                    let exists = std::path::Path::new(&book.path).is_file();
                                    let title = if book.title.trim().is_empty() {
                                        std::path::Path::new(&book.path)
                                            .file_name()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or(&book.path)
                                            .to_string()
                                    } else {
                                        book.title.clone()
                                    };
                                    let pct = if book.page_count > 0 {
                                        (((book.last_page + 1) as f32 / book.page_count as f32)
                                            * 100.0)
                                            .round()
                                            .clamp(0.0, 100.0) as u32
                                    } else {
                                        0
                                    };
                                    let progress_str = if book.page_count > 0 {
                                        format!(
                                            "p. {} / {} ({}%)",
                                            (book.last_page + 1).min(book.page_count),
                                            book.page_count,
                                            pct
                                        )
                                    } else {
                                        "Ready".to_string()
                                    };

                                    list_card_frame().show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.vertical(|ui| {
                                                let title_col = if exists {
                                                    Color32::from_rgb(246, 236, 220)
                                                } else {
                                                    Color32::from_rgba_unmultiplied(
                                                        208, 168, 148, 210,
                                                    )
                                                };
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            RichText::new(truncate_label(
                                                                &title, 40,
                                                            ))
                                                            .color(title_col)
                                                            .strong(),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(HudAction::OpenBook(
                                                        PathBuf::from(&book.path),
                                                    ));
                                                }
                                                let sub = if exists {
                                                    truncate_label(&book.path, 48)
                                                } else {
                                                    format!(
                                                        "Missing: {}",
                                                        truncate_label(&book.path, 38)
                                                    )
                                                };
                                                ui.label(
                                                    RichText::new(sub)
                                                        .small()
                                                        .color(Color32::from_rgba_unmultiplied(
                                                            192, 178, 160, 165,
                                                        )),
                                                );
                                            });
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(progress_str)
                                                            .small()
                                                            .color(Color32::from_rgba_unmultiplied(
                                                                224, 200, 164, 215,
                                                            )),
                                                    );
                                                },
                                            );
                                        });
                                    });
                                    ui.add_space(5.0);
                                }
                            });
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(4.0);
                    ui.checkbox(
                        &mut config.auto_reopen_last_book,
                        "Auto-reopen last book on launch",
                    );
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlays_are_mutually_exclusive() {
        let mut hud = HudState::default();
        assert!(hud.toggle_overlay(ActiveOverlay::Toc).is_none());
        assert!(hud.is_overlay_open(ActiveOverlay::Toc));

        assert!(hud.toggle_overlay(ActiveOverlay::Bookmarks).is_none());
        assert!(!hud.is_overlay_open(ActiveOverlay::Toc));
        assert!(hud.is_overlay_open(ActiveOverlay::Bookmarks));

        assert!(hud.toggle_overlay(ActiveOverlay::Find).is_none());
        assert!(hud.is_overlay_open(ActiveOverlay::Find));
        assert!(!hud.is_overlay_open(ActiveOverlay::Bookmarks));

        hud.search_query = "rust".to_string();
        let act = hud.toggle_overlay(ActiveOverlay::Settings);
        assert!(matches!(act, Some(HudAction::SearchClose)));
        assert!(hud.search_query.is_empty());
        assert!(hud.is_overlay_open(ActiveOverlay::Settings));
    }

    #[test]
    fn auto_hide_waits_for_inactivity_and_respects_hover_and_lock() {
        let start = Instant::now();
        let mut hud = HudState::default();
        hud.note_pointer_activity(start);

        // Visible during the 2.2s inactivity window.
        assert!(hud.should_show(
            start + Duration::from_millis(2000),
            400.0,
            800.0,
            true,
            false
        ));
        // Hides after 2.2s when not hovering HUD/edges.
        assert!(!hud.should_show(
            start + Duration::from_millis(2300),
            400.0,
            800.0,
            true,
            false
        ));
        // Stays visible when hovering HUD pill, in edge strip, or locked via F1.
        assert!(hud.should_show(
            start + Duration::from_millis(5000),
            400.0,
            800.0,
            true,
            true
        ));
        assert!(hud.should_show(
            start + Duration::from_millis(5000),
            32.0,
            800.0,
            true,
            false
        ));
        assert!(hud.should_show(
            start + Duration::from_millis(5000),
            770.0,
            800.0,
            true,
            false
        ));
        hud.locked_visible = true;
        assert!(hud.should_show(
            start + Duration::from_millis(5000),
            400.0,
            800.0,
            true,
            false
        ));
    }

    #[test]
    fn fade_opacity_settles_in_roughly_250ms() {
        let mut hud = HudState::default();
        let mut still = true;
        for _ in 0..10 {
            still = hud.tick_opacity(0.03, false);
        }
        assert!(!still);
        assert_eq!(hud.opacity, 0.0);

        for _ in 0..10 {
            still = hud.tick_opacity(0.03, true);
        }
        assert!(!still);
        assert_eq!(hud.opacity, 1.0);
    }
}

use std::path::PathBuf;

use book_core::{AnnotationKind, AnnotationRecord, AppConfig, Bookmark, RecentBook, TocEntry};
use egui::{Align2, Color32, Context, CornerRadius, FontId, RichText, Stroke, Ui, Vec2};

use crate::settings::{CameraState, LampPreset, PaperTone, ReadingSettings};

/// Active interaction tool for mouse clicks/drags on the open book pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolMode {
    #[default]
    Read,
    Highlight,
    Pen,
    Eraser,
}

/// Curated annotation ink colors.
pub const INK_PALETTE: [(&str, [u8; 4]); 4] = [
    ("Amber", [255, 224, 96, 155]),
    ("Mint", [112, 224, 154, 145]),
    ("Sky", [110, 186, 255, 145]),
    ("Coral", [255, 132, 132, 145]),
];

/// Available pen stroke widths in normalized UV height units.
pub const PEN_WIDTHS: [(&str, f32); 3] = [("Fine", 0.0028), ("Med", 0.0048), ("Bold", 0.0080)];

/// Active collapsible drawer in the floating HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudPanel {
    Toc,
    Search,
    Bookmarks,
    Desk,
    Settings,
}

/// UI actions emitted during an `egui` pass and processed by `BookApp`.
#[derive(Debug, Clone)]
pub enum HudAction {
    OpenPdf,
    OpenRecent(PathBuf),
    PrevPage,
    NextPage,
    JumpToPage(usize),
    QuickBookmark,
    AddBookmark {
        page_index: usize,
        label: String,
        note: String,
    },
    RemoveBookmark(i64),
    RemoveAnnotation {
        id: i64,
        page_index: usize,
    },
    Undo,
    Redo,
    ExportJson,
    ExportMarkdown,
    ImportJson,
    TogglePin,
    ResetZoom,
    ToggleHud,
}

/// Minimal floating HUD overlay state.
pub struct HudState {
    pub visible: bool,
    pub active_panel: Option<HudPanel>,
    pub tool_mode: ToolMode,
    pub ink_index: usize,
    pub pen_width_index: usize,
    pub search_query: String,
    pub new_bookmark_label: String,
    pub new_bookmark_note: String,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            visible: true,
            active_panel: None,
            tool_mode: ToolMode::Read,
            ink_index: 0,
            pen_width_index: 1,
            search_query: String::new(),
            new_bookmark_label: String::new(),
            new_bookmark_note: String::new(),
        }
    }
}

impl HudState {
    pub fn ink_color(&self) -> [u8; 4] {
        INK_PALETTE
            .get(self.ink_index)
            .map(|(_, c)| *c)
            .unwrap_or(INK_PALETTE[0].1)
    }

    pub fn pen_width(&self) -> f32 {
        PEN_WIDTHS
            .get(self.pen_width_index)
            .map(|(_, w)| *w)
            .unwrap_or(PEN_WIDTHS[1].1)
    }

    pub fn toggle_panel(&mut self, panel: HudPanel) {
        if self.active_panel == Some(panel) {
            self.active_panel = None;
        } else {
            self.active_panel = Some(panel);
            self.visible = true;
        }
    }

    pub fn close_panel(&mut self) -> bool {
        if self.active_panel.is_some() {
            self.active_panel = None;
            true
        } else {
            false
        }
    }
}

/// Register the bundled Noto Serif Devanagari fallback font directly into `egui` so
/// Devanagari titles, bookmarks, and TOC entries always render out of the box, with
/// optional system fallbacks for other Unicode scripts (CJK, Arabic, etc.).
pub fn configure_fonts(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();

    // Bundled Devanagari serif fallback (always available offline on every system).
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

    // Optional extra system fallbacks for other scripts (never required or fatal if absent).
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

/// Apply a minimal dark-glass theme with crisp contrast for drawers and text inputs.
pub fn configure_theme(ctx: &Context) {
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
    ctx.set_visuals(visuals);
}

fn glass_pill_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 219))
        .stroke(Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 232, 200, 36),
        ))
        .corner_radius(CornerRadius::same(18))
        .inner_margin(egui::Margin::symmetric(11, 6))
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
    pinned_page: Option<usize>,
    peeking: bool,
    toc: &[TocEntry],
    bookmarks: &[Bookmark],
    annotations: &[AnnotationRecord],
    can_undo: bool,
    can_redo: bool,
    fore_edge_tooltip: Option<(usize, egui::Pos2)>,
    has_document: bool,
    recent_books: &[RecentBook],
    hovered_drop_label: Option<&str>,
) -> Vec<HudAction> {
    let mut actions = Vec::new();
    let ctx = ui.ctx();

    if let Some(drop_name) = hovered_drop_label {
        egui::Area::new(egui::Id::unique("drop_file_overlay"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 62.0))
            .interactable(false)
            .show(ctx, |ui| {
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
                                .font(FontId::proportional(14.0))
                                .color(Color32::from_rgb(248, 238, 218))
                                .strong(),
                        );
                    });
            });
    }

    if !has_document {
        draw_recent_books_modal(ctx, config, recent_books, &mut actions);
    }

    if let Some((target_page, pos)) = fore_edge_tooltip {
        egui::Area::new(egui::Id::unique("fore_edge_tooltip"))
            .fixed_pos(egui::pos2(pos.x + 14.0, (pos.y - 26.0).max(8.0)))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 232))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(255, 232, 200, 56),
                    ))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(9, 4))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Jump to p. {}", target_page + 1))
                                .font(FontId::proportional(11.5))
                                .color(Color32::from_rgb(246, 236, 218))
                                .strong(),
                        );
                    });
            });
    }

    if peeking && let Some(pin_idx) = pinned_page {
        egui::Area::new(egui::Id::unique("peek_badge"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 52.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgba_unmultiplied(120, 82, 42, 225))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!(
                                "Peeking pinned p. {} (release Q to return)",
                                pin_idx + 1
                            ))
                            .color(Color32::from_rgb(255, 245, 224))
                            .strong(),
                        );
                    });
            });
    }

    if !hud.visible {
        egui::Area::new(egui::Id::unique("hud_hidden_hint"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 12.0))
            .show(ctx, |ui| {
                glass_pill_frame().show(ui, |ui| {
                    if ui
                        .small_button(
                            RichText::new("H · HUD")
                                .color(Color32::from_rgba_unmultiplied(235, 225, 205, 190)),
                        )
                        .clicked()
                    {
                        actions.push(HudAction::ToggleHud);
                    }
                });
            });
        return actions;
    }

    // 1. Top-left compact floating pill: Open, TOC, Search, Desk/Lamp
    egui::Area::new(egui::Id::unique("hud_top_left"))
        .anchor(Align2::LEFT_TOP, Vec2::new(14.0, 12.0))
        .show(ctx, |ui| {
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ui.button("Open").on_hover_text("Open PDF (O)").clicked() {
                        actions.push(HudAction::OpenPdf);
                    }
                    if ui
                        .selectable_label(hud.active_panel == Some(HudPanel::Toc), "TOC")
                        .on_hover_text("Table of Contents")
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Toc);
                    }
                    if ui
                        .selectable_label(hud.active_panel == Some(HudPanel::Search), "Find")
                        .on_hover_text("Filter chapters, bookmarks & notes")
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Search);
                    }
                    if ui
                        .selectable_label(hud.active_panel == Some(HudPanel::Desk), "Lamp")
                        .on_hover_text("Desk lamp & paper tone")
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Desk);
                    }
                });
            });
        });

    // 2. Top-center slim title pill
    egui::Area::new(egui::Id::unique("hud_top_center"))
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 12.0))
        .interactable(false)
        .show(ctx, |ui| {
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    let short_title = truncate_label(doc_title, 34);
                    ui.label(
                        RichText::new(short_title)
                            .font(FontId::proportional(12.5))
                            .color(Color32::from_rgb(240, 228, 208))
                            .strong(),
                    );
                    ui.label(
                        RichText::new(format!("· {page_label}"))
                            .font(FontId::proportional(12.0))
                            .color(Color32::from_rgba_unmultiplied(218, 202, 178, 190)),
                    );
                });
            });
        });

    // 3. Top-right compact floating pill: Bookmark, Notes, Pin, Settings
    egui::Area::new(egui::Id::unique("hud_top_right"))
        .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 12.0))
        .show(ctx, |ui| {
            glass_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if ui
                        .button("Mark")
                        .on_hover_text("Quick bookmark current page (B)")
                        .clicked()
                    {
                        actions.push(HudAction::QuickBookmark);
                    }
                    let notes_count = bookmarks.len() + annotations.len();
                    let notes_label = if notes_count > 0 {
                        format!("Notes {notes_count}")
                    } else {
                        "Notes".to_string()
                    };
                    if ui
                        .selectable_label(
                            hud.active_panel == Some(HudPanel::Bookmarks),
                            notes_label,
                        )
                        .on_hover_text("Bookmarks, annotations & export")
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Bookmarks);
                    }
                    let pin_label = match pinned_page {
                        Some(p) => format!("Pin {}", p + 1),
                        None => "Pin".to_string(),
                    };
                    if ui
                        .selectable_label(pinned_page.is_some(), pin_label)
                        .on_hover_text("Pin reference page (F) · hold Q to peek")
                        .clicked()
                    {
                        actions.push(HudAction::TogglePin);
                    }
                    if ui
                        .selectable_label(hud.active_panel == Some(HudPanel::Settings), "View")
                        .on_hover_text("Camera tilt, zoom & shortcuts")
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Settings);
                    }
                });
            });
        });

    // 4. Bottom-center slim page scrubber + tools (Hand/Highlight/Pen/Eraser) + Undo/Redo.
    egui::Area::new(egui::Id::unique("hud_bottom_center"))
        .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -16.0))
        .show(ctx, |ui| {
            glass_pill_frame().show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    // Contextual ink color & pen width strip when Highlight or Pen is active.
                    if matches!(hud.tool_mode, ToolMode::Highlight | ToolMode::Pen) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let ink_text = Color32::from_rgb(0x1A, 0x17, 0x14);
                            for (i, (name, rgba)) in INK_PALETTE.iter().enumerate() {
                                let swatch = Color32::from_rgb(rgba[0], rgba[1], rgba[2]);
                                let selected = hud.ink_index == i;
                                let border = if selected {
                                    Stroke::new(1.5, Color32::from_rgb(255, 248, 232))
                                } else {
                                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 90))
                                };
                                if ui
                                    .add(
                                        egui::Button::new(
                                            RichText::new(*name).color(ink_text).strong().small(),
                                        )
                                        .fill(swatch)
                                        .stroke(border)
                                        .corner_radius(CornerRadius::same(7)),
                                    )
                                    .clicked()
                                {
                                    hud.ink_index = i;
                                }
                            }
                            if hud.tool_mode == ToolMode::Pen {
                                ui.separator();
                                for (i, (label, _)) in PEN_WIDTHS.iter().enumerate() {
                                    if ui
                                        .selectable_label(hud.pen_width_index == i, *label)
                                        .clicked()
                                    {
                                        hud.pen_width_index = i;
                                    }
                                }
                            }
                        });
                        ui.add_space(3.0);
                    }

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;

                        if ui
                            .button("‹")
                            .on_hover_text("Previous spread (←)")
                            .clicked()
                        {
                            actions.push(HudAction::PrevPage);
                        }

                        if page_count > 1 {
                            let mut page_num = current_page.unwrap_or(0) + 1;
                            let slider = egui::Slider::new(&mut page_num, 1..=page_count)
                                .show_value(false)
                                .trailing_fill(true);
                            let resp = ui.add_sized([120.0, 18.0], slider);
                            if resp.changed() {
                                actions.push(HudAction::JumpToPage(page_num.saturating_sub(1)));
                            }
                            ui.label(
                                RichText::new(format!("{page_num}/{page_count}"))
                                    .font(FontId::proportional(11.5))
                                    .color(Color32::from_rgba_unmultiplied(234, 222, 200, 225)),
                            );
                        }

                        if ui.button("›").on_hover_text("Next spread (→)").clicked() {
                            actions.push(HudAction::NextPage);
                        }

                        ui.separator();

                        if ui
                            .selectable_label(hud.tool_mode == ToolMode::Read, "Hand")
                            .on_hover_text("Hand / Read (V) · drag edges to turn pages")
                            .clicked()
                        {
                            hud.tool_mode = ToolMode::Read;
                        }
                        if ui
                            .selectable_label(hud.tool_mode == ToolMode::Highlight, "Highlight")
                            .on_hover_text("Highlight (H) · drag text in reading order")
                            .clicked()
                        {
                            hud.tool_mode = ToolMode::Highlight;
                        }
                        if ui
                            .selectable_label(hud.tool_mode == ToolMode::Pen, "Pen")
                            .on_hover_text("Pen (P) · smooth freehand ink")
                            .clicked()
                        {
                            hud.tool_mode = ToolMode::Pen;
                        }
                        if ui
                            .selectable_label(hud.tool_mode == ToolMode::Eraser, "Eraser")
                            .on_hover_text("Eraser (E) · click or drag-swipe to erase")
                            .clicked()
                        {
                            hud.tool_mode = ToolMode::Eraser;
                        }

                        ui.separator();

                        if ui
                            .add_enabled(can_undo, egui::Button::new("Undo"))
                            .on_hover_text("Undo (Ctrl+Z)")
                            .clicked()
                        {
                            actions.push(HudAction::Undo);
                        }
                        if ui
                            .add_enabled(can_redo, egui::Button::new("Redo"))
                            .on_hover_text("Redo (Ctrl+Shift+Z / Ctrl+Y)")
                            .clicked()
                        {
                            actions.push(HudAction::Redo);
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
        });

    // Floating translucent side drawer anchored beneath the top pill row.
    if let Some(panel) = hud.active_panel {
        let max_drawer_h = (ctx.content_rect().height() - 120.0).max(220.0);
        let (anchor, offset) = match panel {
            HudPanel::Toc | HudPanel::Search | HudPanel::Desk => {
                (Align2::LEFT_TOP, Vec2::new(14.0, 56.0))
            }
            HudPanel::Bookmarks | HudPanel::Settings => (Align2::RIGHT_TOP, Vec2::new(-14.0, 56.0)),
        };
        egui::Area::new(egui::Id::unique("hud_floating_drawer"))
            .anchor(anchor, offset)
            .show(ctx, |ui| {
                glass_drawer_frame().show(ui, |ui| {
                    ui.set_width(276.0);
                    ui.set_max_height(max_drawer_h);
                    match panel {
                        HudPanel::Toc => draw_toc_panel(ui, toc, &mut actions),
                        HudPanel::Search => {
                            draw_search_panel(ui, hud, toc, bookmarks, annotations, &mut actions);
                        }
                        HudPanel::Desk => draw_desk_panel(ui, settings),
                        HudPanel::Bookmarks => {
                            draw_notes_panel(
                                ui,
                                hud,
                                current_page,
                                bookmarks,
                                annotations,
                                &mut actions,
                            );
                        }
                        HudPanel::Settings => draw_view_panel(ui, camera, settings, config),
                    }
                });
            });
    }

    actions
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let prefix: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{prefix}…")
    }
}

fn draw_toc_panel(ui: &mut egui::Ui, toc: &[TocEntry], actions: &mut Vec<HudAction>) {
    ui.heading("Table of Contents");
    ui.separator();
    if toc.is_empty() {
        ui.weak("This PDF has no embedded table of contents.");
        return;
    }
    egui::ScrollArea::vertical().show(ui, |ui| {
        for entry in toc {
            draw_toc_entry(ui, entry, 0, actions);
        }
    });
}

fn draw_toc_entry(ui: &mut egui::Ui, entry: &TocEntry, depth: usize, actions: &mut Vec<HudAction>) {
    let indent = (depth as f32 * 14.0).min(70.0);
    let label = if entry.title.trim().is_empty() {
        format!("Page {}", entry.page_index + 1)
    } else {
        entry.title.clone()
    };
    ui.horizontal(|ui| {
        ui.add_space(indent);
        if ui
            .link(format!("{label}  ({})", entry.page_index + 1))
            .clicked()
        {
            actions.push(HudAction::JumpToPage(entry.page_index));
        }
    });
    for child in &entry.children {
        draw_toc_entry(ui, child, depth + 1, actions);
    }
}

fn draw_search_panel(
    ui: &mut egui::Ui,
    hud: &mut HudState,
    toc: &[TocEntry],
    bookmarks: &[Bookmark],
    annotations: &[AnnotationRecord],
    actions: &mut Vec<HudAction>,
) {
    ui.heading("Search");
    ui.separator();
    ui.add(
        egui::TextEdit::singleline(&mut hud.search_query)
            .hint_text("Filter chapters, bookmarks, highlights…"),
    );
    let q = hud.search_query.trim().to_lowercase();
    ui.add_space(6.0);

    egui::ScrollArea::vertical().show(ui, |ui| {
        let mut matches = 0usize;

        fn visit_toc(
            ui: &mut egui::Ui,
            entries: &[TocEntry],
            q: &str,
            matches: &mut usize,
            actions: &mut Vec<HudAction>,
        ) {
            for e in entries {
                if !q.is_empty() && e.title.to_lowercase().contains(q) {
                    *matches += 1;
                    if ui
                        .link(format!("Chapter: {}  (p. {})", e.title, e.page_index + 1))
                        .clicked()
                    {
                        actions.push(HudAction::JumpToPage(e.page_index));
                    }
                }
                visit_toc(ui, &e.children, q, matches, actions);
            }
        }
        visit_toc(ui, toc, &q, &mut matches, actions);

        for bm in bookmarks {
            let hit = !q.is_empty()
                && (bm.label.to_lowercase().contains(&q) || bm.note.to_lowercase().contains(&q));
            if hit {
                matches += 1;
                let title = if bm.label.is_empty() {
                    format!("Bookmark (p. {})", bm.page_index + 1)
                } else {
                    format!("Bookmark: {} (p. {})", bm.label, bm.page_index + 1)
                };
                if ui.link(title).clicked() {
                    actions.push(HudAction::JumpToPage(bm.page_index));
                }
            }
        }

        for ann in annotations {
            if let AnnotationKind::Highlight { text, .. } = &ann.kind
                && !q.is_empty()
                && text.to_lowercase().contains(&q)
            {
                matches += 1;
                if ui
                    .link(format!(
                        "Highlight (p. {}): {}",
                        ann.page_index + 1,
                        truncate_label(text.trim(), 48)
                    ))
                    .clicked()
                {
                    actions.push(HudAction::JumpToPage(ann.page_index));
                }
            }
        }

        if q.is_empty() {
            ui.weak("Type a keyword to filter chapters, bookmarks, and highlighted passages.");
        } else if matches == 0 {
            ui.weak("No matches found.");
        }
    });
}

fn draw_desk_panel(ui: &mut egui::Ui, settings: &mut ReadingSettings) {
    ui.heading("Desk & Lamp");
    ui.separator();

    ui.label(RichText::new("Lamp Preset (L)").strong());
    ui.horizontal_wrapped(|ui| {
        for preset in LampPreset::ALL {
            if ui
                .selectable_label(settings.lamp_preset == preset, preset.label())
                .clicked()
            {
                settings.lamp_preset = preset;
            }
        }
    });

    ui.add_space(6.0);
    ui.add(
        egui::Slider::new(&mut settings.lamp_angle_deg, -120.0..=120.0)
            .text("Angle")
            .suffix("°"),
    );
    ui.add(
        egui::Slider::new(&mut settings.lamp_elevation_deg, 15.0..=85.0)
            .text("Elevation")
            .suffix("°"),
    );

    ui.add_space(8.0);
    ui.separator();
    ui.label(RichText::new("Paper Stock (T)").strong());
    ui.horizontal_wrapped(|ui| {
        for tone in PaperTone::ALL {
            if ui
                .selectable_label(settings.paper_tone == tone, tone.label())
                .clicked()
            {
                settings.paper_tone = tone;
            }
        }
    });
}

fn draw_notes_panel(
    ui: &mut egui::Ui,
    hud: &mut HudState,
    current_page: Option<usize>,
    bookmarks: &[Bookmark],
    annotations: &[AnnotationRecord],
    actions: &mut Vec<HudAction>,
) {
    ui.label(
        RichText::new("Notes & Bookmarks")
            .size(16.0)
            .color(Color32::from_rgb(246, 237, 222))
            .strong(),
    );
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);

    // High-contrast ink color chips with dark charcoal text (#1A1714) on bright pastel fills.
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ink:").color(Color32::from_rgb(222, 210, 194)));
        let ink_text = Color32::from_rgb(0x1A, 0x17, 0x14);
        for (i, (name, rgba)) in INK_PALETTE.iter().enumerate() {
            let swatch = Color32::from_rgb(rgba[0], rgba[1], rgba[2]);
            let selected = hud.ink_index == i;
            let border = if selected {
                Stroke::new(1.5, Color32::from_rgb(255, 248, 232))
            } else {
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(0, 0, 0, 90))
            };
            let btn = egui::Button::new(RichText::new(*name).color(ink_text).strong().small())
                .fill(swatch)
                .stroke(border)
                .corner_radius(CornerRadius::same(7));
            if ui.add(btn).clicked() {
                hud.ink_index = i;
            }
        }
    });

    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button("Export JSON").clicked() {
            actions.push(HudAction::ExportJson);
        }
        if ui.button("Export MD").clicked() {
            actions.push(HudAction::ExportMarkdown);
        }
        if ui.button("Import JSON").clicked() {
            actions.push(HudAction::ImportJson);
        }
    });
    ui.add_space(4.0);
    ui.separator();

    if let Some(page_idx) = current_page {
        let placeholder_col = Color32::from_rgba_unmultiplied(215, 202, 185, 140);
        ui.add_space(2.0);
        ui.label(
            RichText::new(format!("Add bookmark · p. {}", page_idx + 1))
                .color(Color32::from_rgb(232, 220, 204))
                .small(),
        );
        ui.add(
            egui::TextEdit::singleline(&mut hud.new_bookmark_label)
                .background_color(Color32::from_rgba_unmultiplied(36, 32, 29, 242))
                .text_color(Color32::from_rgb(245, 236, 222))
                .hint_text(RichText::new("Label (optional)").color(placeholder_col)),
        );
        ui.add(
            egui::TextEdit::singleline(&mut hud.new_bookmark_note)
                .background_color(Color32::from_rgba_unmultiplied(36, 32, 29, 242))
                .text_color(Color32::from_rgb(245, 236, 222))
                .hint_text(RichText::new("Margin note (optional)").color(placeholder_col)),
        );
        if ui.button("Save Bookmark (B)").clicked() {
            actions.push(HudAction::AddBookmark {
                page_index: page_idx,
                label: hud.new_bookmark_label.trim().to_string(),
                note: hud.new_bookmark_note.trim().to_string(),
            });
            hud.new_bookmark_label.clear();
            hud.new_bookmark_note.clear();
        }
        ui.add_space(4.0);
        ui.separator();
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(
            RichText::new(format!("Bookmarks ({})", bookmarks.len()))
                .color(Color32::from_rgb(238, 226, 208))
                .strong(),
        );
        ui.add_space(3.0);
        if bookmarks.is_empty() {
            ui.label(
                RichText::new("No bookmarks yet (press B).")
                    .color(Color32::from_rgba_unmultiplied(205, 192, 174, 170))
                    .small(),
            );
        }
        for bm in bookmarks {
            list_card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let title = if bm.label.is_empty() {
                        format!("Page {}", bm.page_index + 1)
                    } else {
                        format!("{} · p. {}", bm.label, bm.page_index + 1)
                    };
                    if ui
                        .link(
                            RichText::new(title)
                                .color(Color32::from_rgb(246, 236, 220))
                                .strong(),
                        )
                        .clicked()
                    {
                        actions.push(HudAction::JumpToPage(bm.page_index));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete bookmark")
                            .clicked()
                        {
                            actions.push(HudAction::RemoveBookmark(bm.id));
                        }
                    });
                });
                if !bm.note.is_empty() {
                    ui.label(
                        RichText::new(&bm.note)
                            .color(Color32::from_rgba_unmultiplied(220, 208, 190, 215))
                            .small(),
                    );
                }
            });
            ui.add_space(4.0);
        }

        ui.add_space(8.0);
        ui.label(
            RichText::new(format!("Annotations ({})", annotations.len()))
                .color(Color32::from_rgb(238, 226, 208))
                .strong(),
        );
        ui.add_space(3.0);
        if annotations.is_empty() {
            ui.label(
                RichText::new("Use Highlight or Pen in the bottom pill to annotate.")
                    .color(Color32::from_rgba_unmultiplied(205, 192, 174, 170))
                    .small(),
            );
        }
        for ann in annotations {
            list_card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    let label = match &ann.kind {
                        AnnotationKind::Highlight { .. } => {
                            format!("Highlight · p. {}", ann.page_index + 1)
                        }
                        AnnotationKind::Stroke { points, .. } => {
                            format!("Stroke ({} pts) · p. {}", points.len(), ann.page_index + 1)
                        }
                    };
                    if ui
                        .link(
                            RichText::new(label)
                                .color(Color32::from_rgb(246, 236, 220))
                                .strong(),
                        )
                        .clicked()
                    {
                        actions.push(HudAction::JumpToPage(ann.page_index));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete annotation")
                            .clicked()
                        {
                            actions.push(HudAction::RemoveAnnotation {
                                id: ann.id,
                                page_index: ann.page_index,
                            });
                        }
                    });
                });
                if let AnnotationKind::Highlight { text, .. } = &ann.kind
                    && !text.trim().is_empty()
                {
                    ui.label(
                        RichText::new(text.trim())
                            .color(Color32::from_rgba_unmultiplied(220, 208, 190, 215))
                            .small(),
                    );
                }
            });
            ui.add_space(4.0);
        }
    });
}

fn draw_view_panel(
    ui: &mut egui::Ui,
    camera: &mut CameraState,
    settings: &mut ReadingSettings,
    config: &mut AppConfig,
) {
    ui.heading("Camera & Shortcuts");
    ui.separator();

    ui.add(
        egui::Slider::new(
            &mut camera.target_tilt_deg,
            CameraState::MIN_TILT_DEG..=CameraState::MAX_TILT_DEG,
        )
        .text("Tilt (↑/↓)")
        .suffix("°"),
    );
    ui.add(
        egui::Slider::new(
            &mut camera.target_zoom,
            CameraState::MIN_ZOOM..=CameraState::MAX_ZOOM,
        )
        .text("Zoom (+/-)")
        .suffix("×"),
    );
    ui.small("0° = overhead · 14° = classic reading · 35°+ = angled desk");
    ui.add_space(6.0);
    ui.checkbox(&mut settings.invert_touchpad_swipe, "Invert touchpad swipe")
        .on_hover_text("Flip two-finger horizontal swipe direction for Wayland natural scroll");
    ui.checkbox(
        &mut config.auto_reopen_last_book,
        "Auto-reopen last book on launch",
    )
    .on_hover_text("Automatically reopen the most recent PDF when launched without arguments");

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
    ui.label(RichText::new("Shortcuts").strong());
    ui.small("← / → / Space : Turn page");
    ui.small("↑ / ↓ : Adjust camera tilt");
    ui.small("V / H / P / E : Hand, Highlight, Pen, Eraser");
    ui.small("Ctrl+Z / Ctrl+Shift+Z : Undo / Redo");
    ui.small("Esc : Hand mode / cancel drag / close");
    ui.small("Wheel / + / - / 0 : Zoom & reset");
    ui.small("Right/Middle drag : Pan");
    ui.small("B : Quick bookmark");
    ui.small("F / hold Q : Pin & peek");
    ui.small("L / [ / ] : Lamp preset & angle");
    ui.small("T : Paper stock · F1 : Toggle HUD");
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
                    ui.set_width(440.0);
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
                                RichText::new("Recent Books · drop a PDF anywhere to read")
                                    .size(12.0)
                                    .color(Color32::from_rgba_unmultiplied(212, 198, 178, 195)),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let open_btn = egui::Button::new(
                                RichText::new("Open PDF…")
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
                                "No recent books yet. Click Open PDF… or drag a .pdf file onto the window.",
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
                                            "p. {} / {} · {}%",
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
                                                    Color32::from_rgba_unmultiplied(170, 158, 144, 160)
                                                };
                                                if ui
                                                    .add_enabled(
                                                        exists,
                                                        egui::Button::new(
                                                            RichText::new(truncate_label(&title, 40))
                                                                .color(title_col)
                                                                .strong(),
                                                        )
                                                        .frame(false),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(HudAction::OpenRecent(
                                                        PathBuf::from(&book.path),
                                                    ));
                                                }
                                                let sub = if exists {
                                                    truncate_label(&book.path, 48)
                                                } else {
                                                    format!("Missing: {}", truncate_label(&book.path, 38))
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

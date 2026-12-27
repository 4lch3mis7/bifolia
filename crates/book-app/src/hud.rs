use book_core::{AnnotationKind, AnnotationRecord, Bookmark, TocEntry};
use egui::{Align2, Color32, Context, CornerRadius, FontId, RichText, Stroke, Ui, Vec2};

use crate::settings::{CameraState, LampPreset, PaperTone, ReadingSettings};

/// Active interaction tool for mouse clicks/drags on the open book pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolMode {
    #[default]
    Read,
    Highlight,
    Pen,
}

/// Curated annotation ink colors.
pub const INK_PALETTE: [(&str, [u8; 4]); 4] = [
    ("Amber", [255, 224, 96, 155]),
    ("Mint", [112, 224, 154, 145]),
    ("Sky", [110, 186, 255, 145]),
    ("Coral", [255, 132, 132, 145]),
];

/// Active collapsible sidebar in the HUD overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudPanel {
    Toc,
    Bookmarks,
    Settings,
}

/// UI actions emitted during an `egui` pass and processed by `BookApp`.
#[derive(Debug, Clone)]
pub enum HudAction {
    OpenPdf,
    JumpToPage(usize),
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
    ExportJson,
    ExportMarkdown,
    ImportJson,
    TogglePin,
    ResetZoom,
    ToggleHud,
}

/// Minimal, toggleable HUD overlay state.
pub struct HudState {
    pub visible: bool,
    pub active_panel: Option<HudPanel>,
    pub tool_mode: ToolMode,
    pub ink_index: usize,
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

/// Apply a minimal warm-dark translucent theme (`rgba(20, 18, 16, 0.78)` + subtle warm border).
pub fn configure_theme(ctx: &Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgba_unmultiplied(20, 18, 16, 200);
    visuals.window_fill = Color32::from_rgba_unmultiplied(20, 18, 16, 212);
    visuals.window_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(212, 186, 148, 42));
    visuals.widgets.noninteractive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(212, 186, 148, 30));
    visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(42, 36, 31, 180);
    visuals.widgets.inactive.bg_stroke =
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(212, 186, 148, 22));
    visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(74, 58, 44, 215);
    visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(128, 92, 58, 235);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(142, 98, 54, 220);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);
    ctx.set_visuals(visuals);
}

fn floating_pill_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 199))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(215, 190, 152, 44)))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(12, 6))
}

fn floating_drawer_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::from_rgba_unmultiplied(20, 18, 16, 218))
        .stroke(Stroke::new(1.0, Color32::from_rgba_unmultiplied(215, 190, 152, 42)))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::same(12))
}

#[allow(clippy::too_many_arguments)]
pub fn build_hud(
    ui: &mut Ui,
    hud: &mut HudState,
    settings: &mut ReadingSettings,
    camera: &mut CameraState,
    doc_title: &str,
    page_label: &str,
    current_page: Option<usize>,
    pinned_page: Option<usize>,
    peeking: bool,
    toc: &[TocEntry],
    bookmarks: &[Bookmark],
    annotations: &[AnnotationRecord],
) -> Vec<HudAction> {
    let mut actions = Vec::new();
    let ctx = ui.ctx();

    if peeking && let Some(pin_idx) = pinned_page {
        egui::Area::new(egui::Id::unique("peek_badge"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 48.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgba_unmultiplied(120, 82, 42, 230))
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
                floating_pill_frame().show(ui, |ui| {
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

    // Minimal floating translucent pill bar tucked unobtrusively at the top edge.
    egui::Area::new(egui::Id::unique("hud_floating_pill"))
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 10.0))
        .show(ctx, |ui| {
            floating_pill_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if ui.button("Open").on_hover_text("Open PDF (O)").clicked() {
                        actions.push(HudAction::OpenPdf);
                    }
                    ui.separator();

                    if ui
                        .selectable_label(hud.tool_mode == ToolMode::Read, "Read")
                        .on_hover_text("Drag edges to turn pages")
                        .clicked()
                    {
                        hud.tool_mode = ToolMode::Read;
                    }
                    if ui
                        .selectable_label(hud.tool_mode == ToolMode::Highlight, "Highlight")
                        .on_hover_text("Click a PDF text box to highlight it")
                        .clicked()
                    {
                        hud.tool_mode = ToolMode::Highlight;
                    }
                    if ui
                        .selectable_label(hud.tool_mode == ToolMode::Pen, "Pen")
                        .on_hover_text("Draw freehand strokes directly on pages")
                        .clicked()
                    {
                        hud.tool_mode = ToolMode::Pen;
                    }
                    ui.separator();

                    ui.label(
                        RichText::new(doc_title)
                            .font(FontId::proportional(13.0))
                            .color(Color32::from_rgb(242, 231, 212))
                            .strong(),
                    );
                    ui.label(RichText::new(format!("· {page_label}")).weak());
                    ui.separator();

                    if ui
                        .button(format!("{:.0}%", camera.target_zoom * 100.0))
                        .on_hover_text("Reset zoom, pan & tilt (0)")
                        .clicked()
                    {
                        actions.push(HudAction::ResetZoom);
                    }

                    let pin_text = match pinned_page {
                        Some(p) => format!("Pin p.{}", p + 1),
                        None => "Pin (F)".to_string(),
                    };
                    if ui
                        .selectable_label(pinned_page.is_some(), pin_text)
                        .on_hover_text("Press F to pin current page, hold Q to peek")
                        .clicked()
                    {
                        actions.push(HudAction::TogglePin);
                    }
                    ui.separator();

                    let toc_active = hud.active_panel == Some(HudPanel::Toc);
                    if ui.selectable_label(toc_active, "TOC").clicked() {
                        hud.toggle_panel(HudPanel::Toc);
                    }
                    let bm_active = hud.active_panel == Some(HudPanel::Bookmarks);
                    if ui
                        .selectable_label(
                            bm_active,
                            format!("Notes ({})", bookmarks.len() + annotations.len()),
                        )
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Bookmarks);
                    }
                    let settings_active = hud.active_panel == Some(HudPanel::Settings);
                    if ui.selectable_label(settings_active, "Desk").clicked() {
                        hud.toggle_panel(HudPanel::Settings);
                    }

                    if ui.button("Hide").on_hover_text("Toggle HUD (H)").clicked() {
                        actions.push(HudAction::ToggleHud);
                    }
                });
            });
        });

    if let Some(panel) = hud.active_panel {
        let max_drawer_h = (ctx.content_rect().height() - 78.0).max(240.0);
        egui::Area::new(egui::Id::unique("hud_floating_drawer"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 56.0))
            .show(ctx, |ui| {
                floating_drawer_frame().show(ui, |ui| {
                    ui.set_width(280.0);
                    ui.set_max_height(max_drawer_h);
                    match panel {
                        HudPanel::Toc => draw_toc_panel(ui, toc, &mut actions),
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
                        HudPanel::Settings => draw_settings_panel(ui, settings, camera),
                    }
                });
            });
    }

    actions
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

fn draw_toc_entry(
    ui: &mut egui::Ui,
    entry: &TocEntry,
    depth: usize,
    actions: &mut Vec<HudAction>,
) {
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

fn draw_notes_panel(
    ui: &mut egui::Ui,
    hud: &mut HudState,
    current_page: Option<usize>,
    bookmarks: &[Bookmark],
    annotations: &[AnnotationRecord],
    actions: &mut Vec<HudAction>,
) {
    ui.heading("Notes & Bookmarks");
    ui.separator();

    // Ink color swatches for Highlight / Pen modes.
    ui.horizontal(|ui| {
        ui.label("Ink:");
        for (i, (name, rgba)) in INK_PALETTE.iter().enumerate() {
            let swatch = Color32::from_rgb(rgba[0], rgba[1], rgba[2]);
            let btn = egui::Button::new(RichText::new(*name).color(Color32::BLACK).small())
                .fill(swatch)
                .selected(hud.ink_index == i);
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
    ui.separator();

    if let Some(page_idx) = current_page {
        ui.label(format!("Add bookmark at p. {}", page_idx + 1));
        ui.add(
            egui::TextEdit::singleline(&mut hud.new_bookmark_label)
                .hint_text("Label (optional)"),
        );
        ui.add(
            egui::TextEdit::singleline(&mut hud.new_bookmark_note)
                .hint_text("Margin note (optional)"),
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
        ui.separator();
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label(RichText::new(format!("Bookmarks ({})", bookmarks.len())).strong());
        if bookmarks.is_empty() {
            ui.weak("No bookmarks yet (press B).");
        }
        for bm in bookmarks {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    let title = if bm.label.is_empty() {
                        format!("Page {}", bm.page_index + 1)
                    } else {
                        format!("{} (p. {})", bm.label, bm.page_index + 1)
                    };
                    if ui.link(title).clicked() {
                        actions.push(HudAction::JumpToPage(bm.page_index));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("×").on_hover_text("Delete bookmark").clicked() {
                            actions.push(HudAction::RemoveBookmark(bm.id));
                        }
                    });
                });
                if !bm.note.is_empty() {
                    ui.label(RichText::new(&bm.note).small().weak());
                }
            });
        }

        ui.add_space(8.0);
        ui.label(RichText::new(format!("Annotations ({})", annotations.len())).strong());
        if annotations.is_empty() {
            ui.weak("Switch to Highlight or Pen in the toolbar to annotate pages.");
        }
        for ann in annotations {
            ui.group(|ui| {
                ui.horizontal(|ui| {
                    let label = match &ann.kind {
                        AnnotationKind::Highlight { .. } => {
                            format!("Highlight · p. {}", ann.page_index + 1)
                        }
                        AnnotationKind::Stroke { points, .. } => {
                            format!("Stroke ({} pts) · p. {}", points.len(), ann.page_index + 1)
                        }
                    };
                    if ui.link(label).clicked() {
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
                    ui.label(RichText::new(text.trim()).small().weak());
                }
            });
        }
    });
}

fn draw_settings_panel(
    ui: &mut egui::Ui,
    settings: &mut ReadingSettings,
    camera: &mut CameraState,
) {
    ui.heading("Reading Environment");
    ui.separator();

    ui.label(RichText::new("Camera View (↑ / ↓)").strong());
    ui.add(
        egui::Slider::new(
            &mut camera.target_tilt_deg,
            CameraState::MIN_TILT_DEG..=CameraState::MAX_TILT_DEG,
        )
        .text("Tilt")
        .suffix("°"),
    );
    ui.small("0° = flat top-down · 16° = gentle · 35°+ = angled desk");
    ui.add_space(10.0);
    ui.separator();

    ui.label(RichText::new("Desk Lamp Preset (L)").strong());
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
            .text("Lamp Angle")
            .suffix("°"),
    );
    ui.add(
        egui::Slider::new(&mut settings.lamp_elevation_deg, 15.0..=85.0)
            .text("Elevation")
            .suffix("°"),
    );

    ui.add_space(10.0);
    ui.separator();
    ui.label(RichText::new("Paper Tone (T)").strong());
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

    ui.add_space(10.0);
    ui.add(egui::Slider::new(&mut settings.gutter_shadow, 0.0..=0.75).text("Spine Shadow"));

    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new("Shortcuts").strong());
    ui.small("← / → / Space : Turn page");
    ui.small("↑ / ↓ : Adjust camera tilt");
    ui.small("Edge drag (Read) : Curl page");
    ui.small("Highlight / Pen : Click/draw on page");
    ui.small("Wheel / + / - / 0 : Zoom & reset");
    ui.small("Right/Middle drag : Pan camera");
    ui.small("B : Quick bookmark current page");
    ui.small("F / hold Q : Pin & peek reference");
    ui.small("L / [ / ] : Lamp preset & angle");
    ui.small("T : Cycle paper tone");
    ui.small("H : Toggle HUD · O : Open PDF");
}

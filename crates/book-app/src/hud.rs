use book_core::{Bookmark, TocEntry};
use egui::{Align2, Color32, Context, CornerRadius, FontId, Panel, RichText, Ui, Vec2};

use crate::settings::{CameraState, LampPreset, PaperTone, ReadingSettings};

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
    TogglePin,
    ResetZoom,
    ToggleHud,
}

/// Minimal, toggleable HUD overlay state.
pub struct HudState {
    pub visible: bool,
    pub active_panel: Option<HudPanel>,
    pub new_bookmark_label: String,
    pub new_bookmark_note: String,
}

impl Default for HudState {
    fn default() -> Self {
        Self {
            visible: true,
            active_panel: None,
            new_bookmark_label: String::new(),
            new_bookmark_note: String::new(),
        }
    }
}

impl HudState {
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

/// Apply a subtle dark walnut theme to `egui` so it complements the 3D desk scene.
pub fn configure_theme(ctx: &Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = Color32::from_rgba_unmultiplied(24, 18, 14, 224);
    visuals.window_fill = Color32::from_rgba_unmultiplied(28, 21, 16, 238);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(48, 36, 28);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(76, 56, 42);
    visuals.widgets.active.bg_fill = Color32::from_rgb(122, 86, 56);
    visuals.selection.bg_fill = Color32::from_rgb(138, 96, 56);
    visuals.window_corner_radius = CornerRadius::same(8);
    ctx.set_visuals(visuals);
}

#[allow(clippy::too_many_arguments)]
pub fn build_hud(
    ui: &mut Ui,
    hud: &mut HudState,
    settings: &mut ReadingSettings,
    camera: &CameraState,
    doc_title: &str,
    page_label: &str,
    current_page: Option<usize>,
    pinned_page: Option<usize>,
    peeking: bool,
    toc: &[TocEntry],
    bookmarks: &[Bookmark],
) -> Vec<HudAction> {
    let mut actions = Vec::new();
    let ctx = ui.ctx();

    // Always show a subtle pill badge while peeking at the pinned reference page (hold Q).
    if peeking && let Some(pin_idx) = pinned_page {
        egui::Area::new(egui::Id::unique("peek_badge"))
            .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 48.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(Color32::from_rgba_unmultiplied(120, 82, 42, 230))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("Peeking pinned p. {} (release Q to return)", pin_idx + 1))
                                .color(Color32::from_rgb(255, 245, 224))
                                .strong(),
                        );
                    });
            });
    }

    if !hud.visible {
        // Tiny corner hint so users never get stuck with the HUD hidden.
        egui::Area::new(egui::Id::unique("hud_hidden_hint"))
            .anchor(Align2::RIGHT_TOP, Vec2::new(-12.0, 12.0))
            .show(ctx, |ui| {
                if ui
                    .small_button(RichText::new("H · HUD").color(Color32::from_rgba_unmultiplied(235, 225, 205, 170)))
                    .clicked()
                {
                    actions.push(HudAction::ToggleHud);
                }
            });
        return actions;
    }

    // Slim top toolbar.
    Panel::top("hud_toolbar")
        .exact_size(36.0)
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                if ui.button("Open").on_hover_text("Open PDF (O)").clicked() {
                    actions.push(HudAction::OpenPdf);
                }
                ui.separator();

                ui.label(
                    RichText::new(doc_title)
                        .font(FontId::proportional(13.5))
                        .color(Color32::from_rgb(240, 228, 208))
                        .strong(),
                );
                ui.label(RichText::new(format!("· {page_label}")).weak());

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Hide").on_hover_text("Toggle HUD (H)").clicked() {
                        actions.push(HudAction::ToggleHud);
                    }
                    ui.separator();

                    let settings_active = hud.active_panel == Some(HudPanel::Settings);
                    if ui.selectable_label(settings_active, "Settings").clicked() {
                        hud.toggle_panel(HudPanel::Settings);
                    }
                    let bm_active = hud.active_panel == Some(HudPanel::Bookmarks);
                    if ui
                        .selectable_label(bm_active, format!("Bookmarks ({})", bookmarks.len()))
                        .clicked()
                    {
                        hud.toggle_panel(HudPanel::Bookmarks);
                    }
                    let toc_active = hud.active_panel == Some(HudPanel::Toc);
                    if ui.selectable_label(toc_active, "TOC").clicked() {
                        hud.toggle_panel(HudPanel::Toc);
                    }
                    ui.separator();

                    let pin_text = match pinned_page {
                        Some(p) => format!("Pin: p.{}", p + 1),
                        None => "Pin (F)".to_string(),
                    };
                    if ui
                        .selectable_label(pinned_page.is_some(), pin_text)
                        .on_hover_text("Press F to pin current page, hold Q to peek")
                        .clicked()
                    {
                        actions.push(HudAction::TogglePin);
                    }

                    if ui
                        .button(format!("{:.0}%", camera.target_zoom * 100.0))
                        .on_hover_text("Reset zoom & pan (0)")
                        .clicked()
                    {
                        actions.push(HudAction::ResetZoom);
                    }
                });
            });
        });

    // Collapsible right sidebar for TOC, Bookmarks, or Settings.
    if let Some(panel) = hud.active_panel {
        Panel::right("hud_sidebar")
            .resizable(true)
            .default_size(275.0)
            .min_size(210.0)
            .max_size(420.0)
            .show(ui, |ui| match panel {
                HudPanel::Toc => draw_toc_panel(ui, toc, &mut actions),
                HudPanel::Bookmarks => {
                    draw_bookmarks_panel(ui, hud, current_page, bookmarks, &mut actions);
                }
                HudPanel::Settings => draw_settings_panel(ui, settings),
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

fn draw_bookmarks_panel(
    ui: &mut egui::Ui,
    hud: &mut HudState,
    current_page: Option<usize>,
    bookmarks: &[Bookmark],
    actions: &mut Vec<HudAction>,
) {
    ui.heading("Bookmarks");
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

    if bookmarks.is_empty() {
        ui.weak("No bookmarks yet. Press B to bookmark the current page.");
        return;
    }

    egui::ScrollArea::vertical().show(ui, |ui| {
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
    });
}

fn draw_settings_panel(ui: &mut egui::Ui, settings: &mut ReadingSettings) {
    ui.heading("Reading Environment");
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
    ui.add(
        egui::Slider::new(&mut settings.gutter_shadow, 0.0..=0.75)
            .text("Spine Shadow"),
    );

    ui.add_space(12.0);
    ui.separator();
    ui.label(RichText::new("Shortcuts").strong());
    ui.small("← / → / Space : Turn page");
    ui.small("Edge drag : Curl page with mouse");
    ui.small("Wheel / + / - / 0 : Zoom & reset");
    ui.small("Right/Middle drag : Pan camera");
    ui.small("B : Quick bookmark current page");
    ui.small("F / hold Q : Pin & peek reference");
    ui.small("L / [ / ] : Lamp preset & angle");
    ui.small("T : Cycle paper tone");
    ui.small("H : Toggle HUD · O : Open PDF");
}

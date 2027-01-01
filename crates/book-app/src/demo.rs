use std::path::PathBuf;

use anyhow::{Context, Result};
use book_core::{
    AppConfig, Document, HighlightColor, PageTextLayer, PdfDocument, ReadingMood, SpreadLayout,
    TextHighlight, TextPos, TextRect, build_mip_chain_box, load_pdfium,
};
use egui::{Color32, Pos2, Rect, Stroke, Vec2};
use glam::Mat4;

use crate::hud::{CursorMode, HudState, build_hud, configure_fonts, configure_theme};
use crate::raycast::{PageSide, project_page_uv};
use crate::renderer::{BookFrame, BookRenderer};
use crate::settings::{CameraState, ReadingSettings};
use crate::textures::BookplateData;

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 720;
const FPS: u32 = 18;
const DURATION_SECS: f32 = 8.5;
const PIXELS_PER_POINT: f32 = 1.0;

#[inline]
fn ease_in_out_cubic(u: f32) -> f32 {
    let t = u.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Select a clean 2–3 line word sequence on the page for the choreographed highlight sweep.
fn pick_highlight_words(layer: &PageTextLayer) -> Vec<(usize, TextPos, TextPos)> {
    if layer.words.is_empty() {
        return Vec::new();
    }
    // Group distinct (block_id, line_id) entries in reading order.
    let mut lines: Vec<((u32, u32), Vec<usize>)> = Vec::new();
    for (wi, w) in layer.words.iter().enumerate() {
        let key = (w.block_id, w.line_id);
        if let Some((last_key, idxs)) = lines.last_mut()
            && *last_key == key
        {
            idxs.push(wi);
        } else {
            lines.push((key, vec![wi]));
        }
    }
    // Prefer the first 3 consecutive prose lines (>= 6 words each) to skip short headings.
    let start_line = lines
        .iter()
        .position(|(_, idxs)| idxs.len() >= 6)
        .or_else(|| lines.iter().position(|(_, idxs)| idxs.len() >= 4))
        .unwrap_or(0);
    let selected: Vec<usize> = lines
        .iter()
        .skip(start_line)
        .take(3)
        .flat_map(|(_, idxs)| idxs.iter().copied())
        .collect();
    if selected.is_empty() {
        return Vec::new();
    }
    let first_wi = selected[0];
    let first_pos = TextPos {
        word_idx: first_wi,
        char_idx: (!layer.words[first_wi].char_rects.is_empty()).then_some(0),
    };
    selected
        .into_iter()
        .map(|wi| {
            let w = &layer.words[wi];
            let end_ci =
                (!w.char_rects.is_empty()).then(|| w.text.chars().count().saturating_sub(1));
            (
                wi,
                first_pos,
                TextPos {
                    word_idx: wi,
                    char_idx: end_ci,
                },
            )
        })
        .collect()
}

/// Draw a clean translucent I-beam cursor indicator tracking the highlight sweep.
fn draw_demo_cursor(ctx: &egui::Context, pos: Pos2, alpha: f32) {
    if alpha <= 0.02 {
        return;
    }
    let a = (alpha.clamp(0.0, 1.0) * 240.0) as u8;
    let shadow_a = (alpha.clamp(0.0, 1.0) * 165.0) as u8;
    egui::Area::new(egui::Id::unique("demo_cursor_overlay"))
        .fixed_pos(Pos2::new(pos.x - 10.0, pos.y - 12.0))
        .interactable(false)
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::new(20.0, 24.0), egui::Sense::hover());
            let p = ui.painter();
            let cx = rect.center().x;
            let top = rect.top() + 3.0;
            let bot = rect.bottom() - 3.0;
            let serif = 4.2;
            let shadow = Stroke::new(3.2, Color32::from_rgba_unmultiplied(18, 14, 12, shadow_a));
            let ink = Stroke::new(1.6, Color32::from_rgba_unmultiplied(252, 246, 232, a));
            for st in [shadow, ink] {
                p.line_segment([Pos2::new(cx, top), Pos2::new(cx, bot)], st);
                p.line_segment([Pos2::new(cx - serif, top), Pos2::new(cx + serif, top)], st);
                p.line_segment([Pos2::new(cx - serif, bot), Pos2::new(cx + serif, bot)], st);
            }
            // Tiny amber nib dot beside cursor while highlighting.
            p.circle_filled(
                Pos2::new(cx + 6.0, bot - 2.0),
                2.8,
                Color32::from_rgba_unmultiplied(0xF2, 0xD8, 0x88, a),
            );
        });
}

pub fn run_demo_capture(output_dir: PathBuf, pdf_path: PathBuf) -> Result<()> {
    std::fs::create_dir_all(&output_dir).with_context(|| {
        format!(
            "failed to create output directory '{}'",
            output_dir.display()
        )
    })?;

    let pdfium = load_pdfium().context("failed to load PDFium for demo capture")?;
    let doc = PdfDocument::open(&pdfium, &pdf_path)
        .with_context(|| format!("failed to open demo PDF '{}'", pdf_path.display()))?;
    let page_count = doc.page_count();
    if page_count < 3 {
        anyhow::bail!("demo PDF needs at least 3 pages (found {page_count})");
    }
    let layout = SpreadLayout::new(page_count);
    let page_size = doc.page_size(0)?;
    let page_aspect = page_size.aspect_ratio();
    let doc_title = doc
        .title()
        .map(str::to_string)
        .unwrap_or_else(|| "Of Studies & Reading".to_string());
    let book_hash = doc.sha256_hex().to_string();

    let mut renderer =
        BookRenderer::new_offscreen(WIDTH, HEIGHT).context("failed to init offscreen renderer")?;

    let mut app_config = AppConfig::default();
    let plate = BookplateData {
        heading: &app_config.bookplate_heading,
        subheading: &app_config.bookplate_subheading,
        book_title: Some(&doc_title),
        show_book_title: true,
    };
    renderer.set_bookplate(&plate);

    // Pre-rasterize up to 5 pages at high resolution so serif glyphs stay razor-sharp.
    let (pw, ph) = renderer.target_page_pixels(page_aspect, 2048);
    let preload_pages = page_count.min(5);
    for idx in 0..preload_pages {
        let img = doc.render_page(idx, pw, ph)?;
        let mips = build_mip_chain_box(&img);
        renderer.upload_page_mips(idx, &mips, true);
    }

    // Extract text layer for page 2 (right page of spread 1) so the committed highlight
    // visibly deforms on the curling sheet during the 1 -> 2 turn; fall back to page 1.
    let mut hl_target_page = 2.min(page_count - 1);
    let mut hl_side = if hl_target_page == 2 {
        PageSide::Right
    } else {
        PageSide::Left
    };
    let mut hl_layer = doc.extract_text_layer(hl_target_page).unwrap_or_default();
    if hl_layer.words.len() < 4 && page_count > 1 {
        let p1 = doc.extract_text_layer(1).unwrap_or_default();
        if p1.words.len() > hl_layer.words.len() {
            hl_layer = p1;
            hl_side = PageSide::Left;
            hl_target_page = 1;
        }
    }
    let sweep_steps = pick_highlight_words(&hl_layer);

    let egui_ctx = egui::Context::default();
    egui_ctx.set_pixels_per_point(PIXELS_PER_POINT);
    configure_fonts(&egui_ctx);
    configure_theme(&egui_ctx);
    let mut hud = HudState {
        locked_visible: false,
        opacity: 1.0,
        ..HudState::default()
    };

    let camera = CameraState::default();
    let total_frames = (DURATION_SECS * FPS as f32).round() as usize;
    let mut ocr_draft = "eng".to_string();

    log::info!(
        "capturing {total_frames} frames ({WIDTH}x{HEIGHT} @ {FPS} fps, {DURATION_SECS:.1}s) -> '{}'",
        output_dir.display()
    );

    let mut committed_hl: Vec<TextHighlight> = Vec::new();
    let mut last_vp = Mat4::IDENTITY;
    let mut last_dims = (1.25_f32, 1.62_f32, 0.05_f32, 0.05_f32, 0.056_f32);

    for frame_idx in 0..total_frames {
        let t = frame_idx as f32 / FPS as f32;

        // Choreographed 8.5-second loop:
        // 0.0–1.6s: Cover spread under WarmStudy (walnut desk, botanical endpaper, bookplate).
        // 1.6–3.4s: Smooth 3D page curl onto spread 1 (fanned fore-edges visible).
        // 3.4–5.6s: Switch to Highlight mode and sweep Ochre ink across 2–3 lines.
        // 5.6–7.2s: Turn to spread 2 while cycling WarmStudy -> EveningLamp -> Daylight -> WarmStudy.
        // 7.2–8.5s: Fade HUD cleanly into distraction-free reading and hold briefly.
        let (spread_index, turning_page, left_stack_pages) = if t < 1.6 {
            (0usize, None, 0.0_f32)
        } else if t < 3.15 {
            let u = ease_in_out_cubic((t - 1.6) / 1.55);
            let (_, curr_r) = layout.pages_for_spread(0);
            let (next_l, _) = layout.pages_for_spread(1);
            (0usize, Some((curr_r, next_l, u, 0.24)), u * 2.0)
        } else if t < 5.65 {
            (1usize, None, 2.0_f32)
        } else if t < 6.85 && layout.spread_count() > 2 {
            let u = ease_in_out_cubic((t - 5.65) / 1.20);
            let (_, curr_r) = layout.pages_for_spread(1);
            let (next_l, _) = layout.pages_for_spread(2);
            (1usize, Some((curr_r, next_l, u, 0.26)), 2.0 + u * 2.0)
        } else {
            let sp = 2.min(layout.spread_count().saturating_sub(1));
            (sp, None, (sp * 2) as f32)
        };

        let mood = if t < 5.75 {
            ReadingMood::WarmStudy
        } else if t < 6.45 {
            ReadingMood::EveningLamp
        } else if t < 7.15 {
            ReadingMood::Daylight
        } else {
            ReadingMood::WarmStudy
        };

        let cursor_mode = if (3.4..7.2).contains(&t) {
            CursorMode::Highlight
        } else {
            CursorMode::Hand
        };

        hud.opacity = if t < 7.2 {
            1.0
        } else if t < 7.65 {
            1.0 - ease_in_out_cubic((t - 7.2) / 0.45)
        } else {
            0.0
        };

        // Compute live highlight sweep preview and commit cleanly at t >= 5.1s.
        let mut preview_rects: Vec<TextRect> = Vec::new();
        let mut cursor_uv: Option<(f32, f32)> = None;
        if !sweep_steps.is_empty() && (3.65..5.1).contains(&t) {
            let progress = ease_in_out_cubic((t - 3.65) / 1.45);
            let step_idx =
                ((progress * sweep_steps.len() as f32).floor() as usize).min(sweep_steps.len() - 1);
            let (wi, start_pos, end_pos) = sweep_steps[step_idx];
            preview_rects = hl_layer.range_rects(start_pos, end_pos);
            let r = hl_layer.words[wi].rect;
            cursor_uv = Some((r.u1, r.center_v()));
        } else if t >= 5.1 && committed_hl.is_empty() && !sweep_steps.is_empty() {
            let (_, start_pos, _) = sweep_steps[0];
            let (_, _, end_pos) = sweep_steps[sweep_steps.len() - 1];
            let rects = hl_layer.range_rects(start_pos, end_pos);
            if !rects.is_empty() {
                committed_hl.push(TextHighlight {
                    id: 1,
                    book_hash: book_hash.clone(),
                    page_index: hl_target_page,
                    color: HighlightColor::Ochre,
                    rects,
                    quote_text: hl_layer.extract_text(start_pos, end_pos),
                    created_at: 0,
                });
            }
        }

        // Compose resting and turning sheet indices matching `ReaderState::build_frame`.
        let (curr_left, curr_right) = layout.pages_for_spread(spread_index);
        let (left_page, right_page, turn_front, turn_back) = match turning_page {
            None => (curr_left, curr_right, None, None),
            Some((tf, tb, _, _)) => {
                let target_spread = spread_index + 1;
                let (_, target_right) = layout.pages_for_spread(target_spread);
                (curr_left, target_right, tf, tb)
            }
        };

        let left_committed = if left_page == Some(hl_target_page) {
            committed_hl.as_slice()
        } else {
            &[]
        };
        let right_committed = if right_page == Some(hl_target_page) {
            committed_hl.as_slice()
        } else {
            &[]
        };
        let turn_f_committed = if turn_front == Some(hl_target_page) {
            committed_hl.as_slice()
        } else {
            &[]
        };
        let turn_b_committed = if turn_back == Some(hl_target_page) {
            committed_hl.as_slice()
        } else {
            &[]
        };
        let left_preview = (hl_side == PageSide::Left && !preview_rects.is_empty())
            .then_some((HighlightColor::Ochre, preview_rects.as_slice()));
        let right_preview = (hl_side == PageSide::Right && !preview_rects.is_empty())
            .then_some((HighlightColor::Ochre, preview_rects.as_slice()));

        renderer.set_ink_highlights(
            mood,
            left_committed,
            left_preview,
            right_committed,
            right_preview,
            turn_f_committed,
            turn_b_committed,
        );

        let mut settings = ReadingSettings {
            mood,
            invert_touchpad_swipe: false,
        };
        let mut cam_copy = camera;
        let page_label = match (curr_left, curr_right) {
            (Some(l), Some(r)) => format!("pp. {}–{} / {}", l + 1, r + 1, page_count),
            (None, Some(r)) => format!("p. {} / {}", r + 1, page_count),
            (Some(l), None) => format!("p. {} / {}", l + 1, page_count),
            (None, None) => "empty".to_string(),
        };
        let primary_page = curr_left.or(curr_right);
        let highlights_slice = committed_hl.as_slice();

        let cursor_screen = cursor_uv.and_then(|(u, v)| {
            if last_vp == Mat4::IDENTITY {
                return None;
            }
            let (pw_w, ph_w, yl, yr, arch_h) = last_dims;
            let (sx, sy) = project_page_uv(
                last_vp,
                pw_w,
                ph_w,
                yl,
                yr,
                arch_h,
                hl_side,
                u,
                v,
                WIDTH as f32,
                HEIGHT as f32,
            )?;
            Some(Pos2::new(sx / PIXELS_PER_POINT, sy / PIXELS_PER_POINT))
        });

        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                Vec2::new(
                    WIDTH as f32 / PIXELS_PER_POINT,
                    HEIGHT as f32 / PIXELS_PER_POINT,
                ),
            )),
            time: Some(f64::from(t)),
            ..Default::default()
        };
        // Keep zoom_factor/ppp aligned so epaint text layout matches tessellation.
        egui_ctx.set_pixels_per_point(PIXELS_PER_POINT);

        let mut full_output = egui_ctx.run_ui(raw_input, |ui| {
            let _ = build_hud(
                ui,
                &mut hud,
                &mut settings,
                &mut app_config,
                &mut cam_copy,
                &doc_title,
                &page_label,
                page_count,
                primary_page,
                false,
                &[],
                &[],
                highlights_slice,
                0,
                None,
                false,
                None,
                true,
                &[],
                None,
                cursor_mode,
                HighlightColor::Ochre,
                None,
                None,
                false,
                &mut ocr_draft,
                "Tesseract ready",
            );
            if let Some(pos) = cursor_screen {
                draw_demo_cursor(ui.ctx(), pos, 1.0);
            }
        });
        let jobs = egui_ctx.tessellate(full_output.shapes, PIXELS_PER_POINT);

        let frame = BookFrame {
            page_aspect,
            total_pages: page_count,
            left_stack_pages,
            left_page,
            right_page,
            turning_page,
            settings,
            camera,
        };

        let rgba = renderer.render_to_rgba(
            &frame,
            &jobs,
            &mut full_output.textures_delta,
            PIXELS_PER_POINT,
        )?;
        full_output.textures_delta.clear();

        // Capture live view-proj & page dims from frame 0 onward for cursor tracking.
        let (vp, pw_w, ph_w, yl, yr, arch_h) = renderer.raycast_params();
        last_vp = vp;
        last_dims = (pw_w, ph_w, yl, yr, arch_h);

        let out_path = output_dir.join(format!("frame_{:04}.png", frame_idx + 1));
        image::RgbaImage::from_raw(WIDTH, HEIGHT, rgba)
            .context("unexpected RGBA buffer size")?
            .save(&out_path)
            .with_context(|| format!("failed to write '{}'", out_path.display()))?;
    }

    log::info!("demo capture complete ({total_frames} PNGs)");
    Ok(())
}

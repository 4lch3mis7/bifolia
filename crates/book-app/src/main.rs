#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod gesture;
mod hud;
mod mesh;
mod overlay;
mod raycast;
mod renderer;
mod settings;
mod textures;

use std::collections::HashSet;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use book_core::{
    AnnotationAction, AnnotationHistory, AnnotationKind, AnnotationRecord, AppConfig, Bookmark,
    ExportBundle, NormalizedRect, PageCache, ReaderStore, ReadingProgress, RecentBook,
    default_config_path,
};
use gesture::{GestureAction, SwipeDirection, TouchpadGesture};
use glam::Vec2;
use hud::{HudAction, HudState, ToolMode, build_hud, configure_fonts, configure_theme};
use overlay::{
    PageOverlayBatch, hit_test_eraser, push_cursor_ring, push_rect_outline, push_rect_quad,
    push_stroke_ribbon, rgba_u8_to_linear, should_append_stroke_point,
};
use raycast::{ForeEdgeHit, raycast_fore_edge, raycast_open_pages};
use renderer::{BookFrame, BookRenderer, RenderOutcome};
use settings::{CameraState, ReadingSettings};
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Icon, Window, WindowId};

const BIFOLIA_ICON_PNG: &[u8] = include_bytes!("../../../assets/bifolia-icon.png");

fn load_window_icon() -> Option<Icon> {
    let img = image::load_from_memory_with_format(BIFOLIA_ICON_PNG, image::ImageFormat::Png)
        .map_err(|err| log::warn!("failed to decode embedded bifolia icon: {err}"))
        .ok()?;
    let resized = image::imageops::resize(&img.to_rgba8(), 256, 256, image::imageops::Lanczos3);
    let (w, h) = resized.dimensions();
    Icon::from_rgba(resized.into_raw(), w, h)
        .map_err(|err| log::warn!("failed to construct window icon: {err}"))
        .ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnDirection {
    Forward,
    Backward,
}

#[derive(Clone, Copy, Debug)]
struct TurnState {
    direction: TurnDirection,
    target_spread: usize,
    curl_t: f32,
    drag_bias: f32,
    dragging: bool,
    anim_from: f32,
    anim_to: f32,
    anim_started: Instant,
    anim_duration: f32,
}

impl TurnState {
    fn start_key_turn(direction: TurnDirection, target_spread: usize) -> Self {
        let (from, to) = match direction {
            TurnDirection::Forward => (0.0, 1.0),
            TurnDirection::Backward => (1.0, 0.0),
        };
        Self {
            direction,
            target_spread,
            curl_t: from,
            drag_bias: 0.28,
            dragging: false,
            anim_from: from,
            anim_to: to,
            anim_started: Instant::now(),
            anim_duration: 0.52,
        }
    }

    fn start_drag(direction: TurnDirection, target_spread: usize, drag_bias: f32) -> Self {
        let start = match direction {
            TurnDirection::Forward => 0.0,
            TurnDirection::Backward => 1.0,
        };
        Self {
            direction,
            target_spread,
            curl_t: start,
            drag_bias: drag_bias.clamp(-1.0, 1.0),
            dragging: true,
            anim_from: start,
            anim_to: start,
            anim_started: Instant::now(),
            anim_duration: 0.35,
        }
    }

    fn release_drag(&mut self) {
        let commit = match self.direction {
            TurnDirection::Forward => self.curl_t >= 0.38,
            TurnDirection::Backward => self.curl_t <= 0.62,
        };
        self.release_with_commit(commit);
    }

    fn release_with_commit(&mut self, commit: bool) {
        self.dragging = false;
        self.anim_from = self.curl_t;
        self.anim_to = match self.direction {
            TurnDirection::Forward => {
                if commit {
                    1.0
                } else {
                    0.0
                }
            }
            TurnDirection::Backward => {
                if commit {
                    0.0
                } else {
                    1.0
                }
            }
        };
        let remaining = (self.anim_to - self.anim_from).abs();
        self.anim_duration = (0.42 * remaining).clamp(0.14, 0.42);
        self.anim_started = Instant::now();
    }

    fn tick(&mut self, now: Instant) -> Option<bool> {
        if self.dragging {
            return None;
        }
        let elapsed = now.duration_since(self.anim_started).as_secs_f32();
        let u = (elapsed / self.anim_duration.max(0.01)).clamp(0.0, 1.0);
        let eased = if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
        };
        self.curl_t = self.anim_from + (self.anim_to - self.anim_from) * eased;
        if u >= 1.0 {
            let committed = match self.direction {
                TurnDirection::Forward => self.anim_to > 0.5,
                TurnDirection::Backward => self.anim_to < 0.5,
            };
            Some(committed)
        } else {
            None
        }
    }
}

struct ActiveStroke {
    page_index: usize,
    points: Vec<[f32; 2]>,
    color: [u8; 4],
    width: f32,
}

struct ActiveHighlightDrag {
    page_index: usize,
    /// Anchor char index if the page has a PDFium text layer, else `None` (scanned fallback).
    anchor_char: Option<usize>,
    current_char: Option<usize>,
    start_uv: [f32; 2],
    curr_uv: [f32; 2],
    color: [u8; 4],
}

struct ActiveEraseDrag {
    erasing: bool,
    batch: Vec<AnnotationAction>,
}

struct ReaderState {
    cache: PageCache,
    spread_index: usize,
    pinned_page: Option<usize>,
    peeking: bool,
    bookmarks: Vec<Bookmark>,
    annotations: Vec<AnnotationRecord>,
    history: AnnotationHistory,
    dirty_overlays: HashSet<usize>,
    active_stroke: Option<ActiveStroke>,
    active_highlight: Option<ActiveHighlightDrag>,
    active_erase: ActiveEraseDrag,
    hover_hit: Option<raycast::PageHit>,
    turn: Option<TurnState>,
}

impl ReaderState {
    fn new(
        cache: PageCache,
        progress: ReadingProgress,
        bookmarks: Vec<Bookmark>,
        annotations: Vec<AnnotationRecord>,
    ) -> Self {
        let clamped_spread = cache.layout().clamp_spread(progress.spread_index);
        let pinned_page = progress
            .pinned_page
            .filter(|&p| p < cache.metadata().page_count);
        let dirty_overlays: HashSet<usize> = annotations.iter().map(|a| a.page_index).collect();
        Self {
            cache,
            spread_index: clamped_spread,
            pinned_page,
            peeking: false,
            bookmarks,
            annotations,
            history: AnnotationHistory::default(),
            dirty_overlays,
            active_stroke: None,
            active_highlight: None,
            active_erase: ActiveEraseDrag {
                erasing: false,
                batch: Vec::new(),
            },
            hover_hit: None,
            turn: None,
        }
    }

    fn mark_overlay_dirty(&mut self, page_index: usize) {
        self.dirty_overlays.insert(page_index);
    }

    fn build_overlay_batch(
        &self,
        page_index: usize,
        tool_mode: ToolMode,
        ink_color: [u8; 4],
    ) -> PageOverlayBatch {
        let aspect = self.page_aspect();
        let mut batch = PageOverlayBatch::default();

        // 1. Persisted annotations on this page.
        for ann in &self.annotations {
            if ann.page_index != page_index {
                continue;
            }
            match &ann.kind {
                AnnotationKind::Highlight { color, .. } => {
                    let lin = rgba_u8_to_linear(*color);
                    for r in ann.kind.highlight_rects() {
                        push_rect_quad(&mut batch.highlight_verts, r, lin);
                    }
                }
                AnnotationKind::Stroke {
                    points,
                    color,
                    width,
                } => {
                    let lin = rgba_u8_to_linear(*color);
                    push_stroke_ribbon(&mut batch.ink_verts, points, lin, *width, aspect);
                }
            }
        }

        // 2. Live freehand pen stroke in progress (GPU-rendered every frame, zero CPU loops).
        if let Some(active) = self.active_stroke.as_ref()
            && active.page_index == page_index
        {
            let lin = rgba_u8_to_linear(active.color);
            push_stroke_ribbon(
                &mut batch.ink_verts,
                &active.points,
                lin,
                active.width,
                aspect,
            );
        }

        // 3. Highlight mode hover word preview & active reading-order selection / scanned fallback.
        if tool_mode == ToolMode::Highlight {
            if let Some(drag) = self.active_highlight.as_ref()
                && drag.page_index == page_index
            {
                let lin = rgba_u8_to_linear(drag.color);
                if let (Some(a), Some(b), Some(layer)) = (
                    drag.anchor_char,
                    drag.current_char,
                    self.cache.text_layer(page_index),
                ) {
                    let (rects, _) = layer.selection_between(a, b);
                    for r in rects {
                        push_rect_quad(&mut batch.highlight_verts, r, lin);
                    }
                } else {
                    // Fallback rectangular highlight strip for scanned/image PDFs.
                    let rect = NormalizedRect {
                        x0: drag.start_uv[0].min(drag.curr_uv[0]),
                        y0: drag.start_uv[1].min(drag.curr_uv[1]),
                        x1: drag.start_uv[0].max(drag.curr_uv[0]),
                        y1: drag.start_uv[1].max(drag.curr_uv[1]),
                    };
                    push_rect_quad(&mut batch.highlight_verts, rect, lin);
                }
            } else if let Some(hit) = self.hover_hit
                && hit.page_index == page_index
                && let Some(word) = self
                    .cache
                    .text_layer(page_index)
                    .and_then(|l| l.word_at(hit.u, hit.v))
            {
                let mut preview = rgba_u8_to_linear(ink_color);
                preview[3] = 0.28;
                push_rect_quad(&mut batch.highlight_verts, word.rect, preview);
            }
        }

        // 4. Eraser cursor ring + target outline indicating what will be erased.
        if tool_mode == ToolMode::Eraser
            && let Some(hit) = self.hover_hit
            && hit.page_index == page_index
        {
            const ERASER_RADIUS: f32 = 0.022;
            let ring_col = [0.92, 0.26, 0.22, 0.90];
            push_cursor_ring(
                &mut batch.ink_verts,
                [hit.u, hit.v],
                ERASER_RADIUS,
                0.0024,
                aspect,
                ring_col,
            );
            if let Some(target_id) = hit_test_eraser(
                &self.annotations,
                page_index,
                hit.u,
                hit.v,
                ERASER_RADIUS,
                aspect,
            ) && let Some(target) = self.annotations.iter().find(|a| a.id == target_id)
            {
                let warn = [0.95, 0.28, 0.24, 0.72];
                match &target.kind {
                    AnnotationKind::Highlight { .. } => {
                        for r in target.kind.highlight_rects() {
                            push_rect_outline(&mut batch.ink_verts, r, 0.003, aspect, warn);
                        }
                    }
                    AnnotationKind::Stroke { points, width, .. } => {
                        push_stroke_ribbon(
                            &mut batch.ink_verts,
                            points,
                            warn,
                            *width + 0.004,
                            aspect,
                        );
                    }
                }
            }
        }

        batch
    }

    fn display_spread_index(&self) -> usize {
        if self.peeking
            && let Some(pin) = self.pinned_page
        {
            self.cache.layout().spread_for_page(pin)
        } else {
            self.spread_index
        }
    }

    fn current_pages(&self) -> (Option<usize>, Option<usize>) {
        self.cache
            .layout()
            .pages_for_spread(self.display_spread_index())
    }

    /// Primary page index for bookmarking/pinning on the current spread.
    fn primary_page(&self) -> Option<usize> {
        let (left, right) = self.cache.layout().pages_for_spread(self.spread_index);
        left.or(right)
    }

    fn page_aspect(&self) -> f32 {
        self.cache.metadata().first_page_size.aspect_ratio()
    }

    fn can_turn_forward(&self) -> bool {
        let max_spread = self.cache.layout().spread_count().saturating_sub(1);
        self.spread_index < max_spread
    }

    fn can_turn_backward(&self) -> bool {
        self.spread_index > 0
    }

    fn start_turn_forward(&mut self) -> bool {
        if self.peeking || self.turn.is_some() || !self.can_turn_forward() {
            return false;
        }
        self.turn = Some(TurnState::start_key_turn(
            TurnDirection::Forward,
            self.spread_index + 1,
        ));
        true
    }

    fn start_turn_backward(&mut self) -> bool {
        if self.peeking || self.turn.is_some() || !self.can_turn_backward() {
            return false;
        }
        self.turn = Some(TurnState::start_key_turn(
            TurnDirection::Backward,
            self.spread_index - 1,
        ));
        true
    }

    fn doc_title(&self) -> &str {
        let meta = self.cache.metadata();
        meta.title
            .as_deref()
            .or_else(|| meta.path.file_name().and_then(|n| n.to_str()))
            .unwrap_or("Book")
    }

    fn page_label(&self) -> String {
        let meta = self.cache.metadata();
        let (left, right) = self.current_pages();
        match (left, right) {
            (Some(l), Some(r)) => format!("pp. {}-{} / {}", l + 1, r + 1, meta.page_count),
            (None, Some(r)) => format!("p. {} / {}", r + 1, meta.page_count),
            (Some(l), None) => format!("p. {} / {}", l + 1, meta.page_count),
            (None, None) => "empty".to_string(),
        }
    }

    fn build_frame(&self, settings: ReadingSettings, camera: CameraState) -> BookFrame {
        let layout = self.cache.layout();
        let shown_spread = self.display_spread_index();
        let (curr_left, curr_right) = layout.pages_for_spread(shown_spread);
        let base_left_pages = match curr_left {
            Some(l) => (l + 1) as f32,
            None => 0.0,
        };

        let (left_page, right_page, turning_page, left_stack_pages) =
            match (self.peeking, self.turn) {
                (true, _) | (false, None) => (curr_left, curr_right, None, base_left_pages),
                (false, Some(turn)) => {
                    let (target_left, target_right) = layout.pages_for_spread(turn.target_spread);
                    match turn.direction {
                        TurnDirection::Forward => {
                            let stack = base_left_pages + turn.curl_t * 2.0;
                            (
                                curr_left,
                                target_right,
                                Some((curr_right, target_left, turn.curl_t, turn.drag_bias)),
                                stack,
                            )
                        }
                        TurnDirection::Backward => {
                            let stack = (base_left_pages - (1.0 - turn.curl_t) * 2.0).max(0.0);
                            (
                                target_left,
                                curr_right,
                                Some((target_right, curr_left, turn.curl_t, turn.drag_bias)),
                                stack,
                            )
                        }
                    }
                }
            };

        BookFrame {
            page_aspect: self.page_aspect(),
            total_pages: self.cache.metadata().page_count,
            left_stack_pages,
            left_page,
            right_page,
            turning_page,
            settings,
            camera,
        }
    }

    fn window_title(&self) -> String {
        format!("Bifolia — {}", self.doc_title())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct CliArgs {
    pdf_path: Option<PathBuf>,
    initial_page: Option<usize>,
    show_help: bool,
    show_version: bool,
}

fn parse_cli_args<I, S>(args: I) -> Result<CliArgs>
where
    I: IntoIterator<Item = S>,
    S: Into<std::ffi::OsString>,
{
    let mut out = CliArgs::default();
    let mut iter = args.into_iter().map(Into::into).skip(1);

    while let Some(arg) = iter.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "-h" | "--help" => {
                out.show_help = true;
                return Ok(out);
            }
            "-V" | "--version" => {
                out.show_version = true;
                return Ok(out);
            }
            "-p" | "--page" => {
                let val = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("missing page number after {s}"))?;
                out.initial_page = Some(parse_one_based_page(&val.to_string_lossy())?);
            }
            _ if s.starts_with("--page=") => {
                let raw = &s["--page=".len()..];
                out.initial_page = Some(parse_one_based_page(raw)?);
            }
            _ if s.starts_with('-') && s.len() > 1 => {
                anyhow::bail!("unknown option '{s}' (try --help)");
            }
            _ => {
                if out.pdf_path.is_some() {
                    anyhow::bail!("unexpected extra positional argument '{s}'");
                }
                out.pdf_path = Some(PathBuf::from(arg));
            }
        }
    }

    Ok(out)
}

fn parse_one_based_page(raw: &str) -> Result<usize> {
    let page: usize = raw
        .trim()
        .parse()
        .with_context(|| format!("invalid --page number '{raw}'"))?;
    if page == 0 {
        anyhow::bail!("--page must be >= 1");
    }
    Ok(page - 1)
}

fn print_help() {
    println!(
        "Bifolia {} — Local-first 3D PDF book reader\n\n\
         USAGE:\n    bifolia [OPTIONS] [PDF_PATH]\n\n\
         ARGS:\n    [PDF_PATH]          Optional PDF file to open on startup\n\n\
         OPTIONS:\n    -p, --page <N>      Jump directly to 1-based page N on startup\n    \
         -V, --version       Print version information and exit\n    \
         -h, --help          Print this help message and exit",
        env!("CARGO_PKG_VERSION")
    );
}

struct BookApp {
    initial_pdf: Option<PathBuf>,
    initial_page: Option<usize>,
    window: Option<Arc<Window>>,
    renderer: Option<BookRenderer>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    hud: HudState,
    store: Option<ReaderStore>,
    app_config: AppConfig,
    recent_books: Vec<RecentBook>,
    hovered_drop_file: Option<PathBuf>,
    reader: Option<ReaderState>,
    settings: ReadingSettings,
    camera: CameraState,
    gesture: TouchpadGesture,
    active_dpi_tier: u32,
    zoom_debounce_deadline: Option<Instant>,
    bookplate_debounce_deadline: Option<Instant>,
    last_frame_time: Instant,
    modifiers: Modifiers,
    cursor_pos: (f64, f64),
    fore_edge_hover: Option<ForeEdgeHit>,
    drag_start_x: f64,
    panning: bool,
}

impl BookApp {
    fn new(initial_pdf: Option<PathBuf>, initial_page: Option<usize>) -> Self {
        let store = match ReaderStore::open_default() {
            Ok(s) => Some(s),
            Err(err) => {
                log::warn!("failed to open local SQLite store: {err}");
                None
            }
        };
        let cfg_existed = default_config_path().is_file();
        let mut app_config = AppConfig::load_default();
        let mut settings = ReadingSettings::default();
        if !cfg_existed
            && let Some(s) = store.as_ref()
            && let Ok(Some(val)) = s.get_setting("invert_touchpad_swipe")
        {
            app_config.invert_touchpad_swipe = val == "1" || val.eq_ignore_ascii_case("true");
        }
        settings.invert_touchpad_swipe = app_config.invert_touchpad_swipe;
        let recent_books = store
            .as_ref()
            .and_then(|s| s.list_recent_books(10).ok())
            .unwrap_or_default();
        let egui_ctx = egui::Context::default();
        configure_fonts(&egui_ctx);
        configure_theme(&egui_ctx);

        Self {
            initial_pdf,
            initial_page,
            window: None,
            renderer: None,
            egui_ctx,
            egui_state: None,
            hud: HudState::default(),
            store,
            app_config,
            recent_books,
            hovered_drop_file: None,
            reader: None,
            settings,
            camera: CameraState::default(),
            gesture: TouchpadGesture::new(),
            active_dpi_tier: 1600,
            zoom_debounce_deadline: None,
            bookplate_debounce_deadline: None,
            last_frame_time: Instant::now(),
            modifiers: Modifiers::default(),
            cursor_pos: (0.0, 0.0),
            fore_edge_hover: None,
            drag_start_x: 0.0,
            panning: false,
        }
    }

    fn open_pdf(&mut self, path: PathBuf, start_page: Option<usize>) {
        match PageCache::open_pdf(path.clone(), 28) {
            Ok(cache) => {
                let sha = cache.metadata().sha256.clone();
                let (mut progress, bookmarks, annotations) =
                    if let Some(store) = self.store.as_ref() {
                        let p = store.load_progress(&sha).unwrap_or_default();
                        let b = store.list_bookmarks(&sha).unwrap_or_default();
                        let a = store.list_annotations(&sha).unwrap_or_default();
                        (p, b, a)
                    } else {
                        (ReadingProgress::default(), Vec::new(), Vec::new())
                    };
                if let Some(target_page) = start_page {
                    let clamped_page =
                        target_page.min(cache.metadata().page_count.saturating_sub(1));
                    progress.spread_index = cache.layout().spread_for_page(clamped_page);
                }
                log::info!(
                    "opened '{}' ({} pages, sha256={}, restored spread={}, bookmarks={}, annotations={})",
                    path.display(),
                    cache.metadata().page_count,
                    &sha[..12.min(sha.len())],
                    progress.spread_index,
                    bookmarks.len(),
                    annotations.len(),
                );
                let title_for_bookplate = cache
                    .metadata()
                    .title
                    .as_deref()
                    .or_else(|| path.file_stem().and_then(|n| n.to_str()))
                    .unwrap_or("Personal Library")
                    .to_string();
                let mut reader = ReaderState::new(cache, progress, bookmarks, annotations);
                let last_page = reader.primary_page().unwrap_or(0);
                let page_count = reader.cache.metadata().page_count;
                if let Some(store) = self.store.as_ref() {
                    let _ = store.record_recent_book(
                        &path,
                        &sha,
                        &title_for_bookplate,
                        last_page,
                        page_count,
                    );
                    if let Ok(list) = store.list_recent_books(10) {
                        self.recent_books = list;
                    }
                }
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.clear_pages();
                    let plate = textures::BookplateData {
                        heading: &self.app_config.bookplate_heading,
                        subheading: &self.app_config.bookplate_subheading,
                        book_title: Some(&title_for_bookplate),
                        show_book_title: self.app_config.ex_libris_show_book_title,
                    };
                    renderer.set_bookplate(&plate);
                }
                self.bookplate_debounce_deadline = None;
                self.hovered_drop_file = None;
                reader.turn = None;
                self.reader = Some(reader);
                self.camera.reset();
                self.request_current_spread();
                self.persist_progress();
                self.update_title();
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            Err(err) => {
                log::error!("failed to open PDF '{}': {err}", path.display());
            }
        }
    }

    fn persist_progress(&self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_ref()) else {
            return;
        };
        let sha = &reader.cache.metadata().sha256;
        let prog = ReadingProgress {
            spread_index: reader.spread_index,
            pinned_page: reader.pinned_page,
        };
        if let Err(err) = store.save_progress(sha, prog) {
            log::warn!("failed to persist reading progress: {err}");
        }
        if let Some(page_idx) = reader.primary_page() {
            let _ = store.update_recent_page(&reader.cache.metadata().path, page_idx);
        }
    }

    fn reload_bookmarks(&mut self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let sha = &reader.cache.metadata().sha256;
        match store.list_bookmarks(sha) {
            Ok(list) => reader.bookmarks = list,
            Err(err) => log::warn!("failed to reload bookmarks: {err}"),
        }
    }

    fn add_bookmark(&mut self, page_index: usize, label: &str, note: &str) {
        let sha = match self.reader.as_ref() {
            Some(r) => r.cache.metadata().sha256.clone(),
            None => return,
        };
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.add_bookmark(&sha, page_index, label, note)
        {
            log::warn!("failed to save bookmark: {err}");
        }
        self.reload_bookmarks();
    }

    fn remove_bookmark(&mut self, id: i64) {
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.remove_bookmark(id)
        {
            log::warn!("failed to remove bookmark: {err}");
        }
        self.reload_bookmarks();
    }

    fn reload_annotations(&mut self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let sha = &reader.cache.metadata().sha256;
        match store.list_annotations(sha) {
            Ok(list) => reader.annotations = list,
            Err(err) => log::warn!("failed to reload annotations: {err}"),
        }
    }

    fn flush_dirty_overlays(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return;
        };
        if reader.dirty_overlays.is_empty() {
            return;
        }
        let dirty: Vec<usize> = reader.dirty_overlays.drain().collect();
        let tool = self.hud.tool_mode;
        let ink = self.hud.ink_color();
        for page_index in dirty {
            let batch = reader.build_overlay_batch(page_index, tool, ink);
            renderer.update_page_overlay(page_index, &batch);
        }
    }

    fn commit_annotation(&mut self, page_index: usize, kind: AnnotationKind) {
        let (sha, store_res) = match (self.reader.as_ref(), self.store.as_ref()) {
            (Some(r), Some(s)) => {
                let sha = r.cache.metadata().sha256.clone();
                let res = s.add_annotation(&sha, page_index, &kind);
                (sha, res)
            }
            (Some(r), None) => (r.cache.metadata().sha256.clone(), Ok(self.next_temp_id())),
            _ => return,
        };
        let id = match store_res {
            Ok(id) => id,
            Err(err) => {
                log::warn!("failed to save annotation: {err}");
                return;
            }
        };
        let record = AnnotationRecord {
            id,
            sha256: sha,
            page_index,
            kind,
            created_at: String::new(),
        };
        if let Some(reader) = self.reader.as_mut() {
            reader.annotations.push(record.clone());
            reader.history.push(AnnotationAction::Add(record));
            reader.mark_overlay_dirty(page_index);
        }
    }

    fn next_temp_id(&self) -> i64 {
        self.reader
            .as_ref()
            .and_then(|r| r.annotations.iter().map(|a| a.id).max())
            .unwrap_or(0)
            + 1
    }

    fn remove_annotation(&mut self, id: i64, page_index: usize) {
        let removed = if let Some(reader) = self.reader.as_mut() {
            if let Some(pos) = reader.annotations.iter().position(|a| a.id == id) {
                let rec = reader.annotations.remove(pos);
                reader.history.push(AnnotationAction::Remove(rec.clone()));
                reader.mark_overlay_dirty(page_index);
                Some(rec)
            } else {
                None
            }
        } else {
            None
        };
        if let (Some(store), Some(rec)) = (self.store.as_ref(), removed)
            && let Err(err) = store.remove_annotation(rec.id)
        {
            log::warn!("failed to remove annotation: {err}");
        }
    }

    fn apply_action_forward(&mut self, action: &AnnotationAction) {
        match action {
            AnnotationAction::Add(rec) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.insert_annotation_with_id(rec);
                }
                if let Some(reader) = self.reader.as_mut() {
                    if !reader.annotations.iter().any(|a| a.id == rec.id) {
                        reader.annotations.push(rec.clone());
                    }
                    reader.mark_overlay_dirty(rec.page_index);
                }
            }
            AnnotationAction::Remove(rec) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.remove_annotation(rec.id);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.annotations.retain(|a| a.id != rec.id);
                    reader.mark_overlay_dirty(rec.page_index);
                }
            }
            AnnotationAction::Batch(list) => {
                for a in list {
                    self.apply_action_forward(a);
                }
            }
        }
    }

    fn apply_action_inverse(&mut self, action: &AnnotationAction) {
        match action {
            AnnotationAction::Add(rec) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.remove_annotation(rec.id);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.annotations.retain(|a| a.id != rec.id);
                    reader.mark_overlay_dirty(rec.page_index);
                }
            }
            AnnotationAction::Remove(rec) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.insert_annotation_with_id(rec);
                }
                if let Some(reader) = self.reader.as_mut() {
                    if !reader.annotations.iter().any(|a| a.id == rec.id) {
                        reader.annotations.push(rec.clone());
                    }
                    reader.mark_overlay_dirty(rec.page_index);
                }
            }
            AnnotationAction::Batch(list) => {
                for a in list.iter().rev() {
                    self.apply_action_inverse(a);
                }
            }
        }
    }

    fn undo_annotation(&mut self) {
        let action = self.reader.as_mut().and_then(|r| r.history.pop_undo());
        if let Some(act) = action {
            self.apply_action_inverse(&act);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn redo_annotation(&mut self) {
        let action = self.reader.as_mut().and_then(|r| r.history.pop_redo());
        if let Some(act) = action {
            self.apply_action_forward(&act);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn zoom_at_cursor(&mut self, factor: f32) {
        if let Some(renderer) = self.renderer.as_ref() {
            let (vw, vh) = renderer.size();
            let (_, pw, ph, yl, yr, _) = renderer.raycast_params();
            let metrics = renderer.stack_metrics();
            self.camera.set_frustum_context(
                pw + metrics.cover_pad_x,
                ph * 0.5 + metrics.cover_pad_z,
                vw.max(1) as f32 / vh.max(1) as f32,
            );
            let ndc = Vec2::new(
                (self.cursor_pos.0 as f32 / vw.max(1) as f32) * 2.0 - 1.0,
                1.0 - (self.cursor_pos.1 as f32 / vh.max(1) as f32) * 2.0,
            );
            let plane_y = (yl + yr) * 0.5;
            self.camera.zoom_toward_world_anchor(factor, ndc, plane_y);
        } else {
            self.camera.adjust_zoom(factor);
        }
        self.schedule_dpi_debounce();
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn apply_gesture_action(&mut self, action: GestureAction) {
        match action {
            GestureAction::None => {}
            GestureAction::VerticalZoom { delta_y } => {
                let step = (delta_y * 0.01).clamp(-0.35, 0.35);
                if step.abs() > 0.0005 {
                    let factor = (1.0 + step).clamp(0.75, 1.35);
                    self.zoom_at_cursor(factor);
                }
            }
            GestureAction::SwipeUpdate {
                direction,
                progress,
            } => {
                let mut need_prefetch = false;
                if let Some(reader) = self.reader.as_mut()
                    && !reader.peeking
                {
                    let want_dir = match direction {
                        SwipeDirection::Next => TurnDirection::Forward,
                        SwipeDirection::Prev => TurnDirection::Backward,
                    };
                    if let Some(turn) = reader.turn.as_mut()
                        && turn.dragging
                        && turn.direction == want_dir
                    {
                        turn.curl_t = match want_dir {
                            TurnDirection::Forward => progress.clamp(0.0, 1.0),
                            TurnDirection::Backward => (1.0 - progress).clamp(0.0, 1.0),
                        };
                    } else if reader.turn.is_none() {
                        match want_dir {
                            TurnDirection::Forward if reader.can_turn_forward() => {
                                let mut t =
                                    TurnState::start_drag(want_dir, reader.spread_index + 1, 0.16);
                                t.curl_t = progress.clamp(0.0, 1.0);
                                reader.turn = Some(t);
                                need_prefetch = true;
                            }
                            TurnDirection::Backward if reader.can_turn_backward() => {
                                let mut t =
                                    TurnState::start_drag(want_dir, reader.spread_index - 1, 0.16);
                                t.curl_t = (1.0 - progress).clamp(0.0, 1.0);
                                reader.turn = Some(t);
                                need_prefetch = true;
                            }
                            _ => {}
                        }
                    }
                }
                if need_prefetch {
                    self.request_current_spread();
                }
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            GestureAction::SwipeRelease { commit } => {
                if let Some(reader) = self.reader.as_mut()
                    && let Some(turn) = reader.turn.as_mut()
                    && turn.dragging
                {
                    turn.release_with_commit(commit);
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
        }
    }

    fn cancel_active_drag(&mut self) -> bool {
        let mut canceled = false;
        if let Some(reader) = self.reader.as_mut() {
            if let Some(stroke) = reader.active_stroke.take() {
                reader.mark_overlay_dirty(stroke.page_index);
                canceled = true;
            }
            if let Some(drag) = reader.active_highlight.take() {
                reader.mark_overlay_dirty(drag.page_index);
                canceled = true;
            }
            if reader.active_erase.erasing {
                let batch = std::mem::take(&mut reader.active_erase.batch);
                reader.active_erase.erasing = false;
                if !batch.is_empty() {
                    reader.history.push(AnnotationAction::Batch(batch));
                }
                canceled = true;
            }
        }
        canceled
    }

    fn current_export_bundle(&self) -> Option<ExportBundle> {
        let r = self.reader.as_ref()?;
        Some(ExportBundle {
            sha256: r.cache.metadata().sha256.clone(),
            title: r.doc_title().to_string(),
            bookmarks: r.bookmarks.clone(),
            annotations: r.annotations.clone(),
        })
    }

    fn export_json(&self) {
        let Some(bundle) = self.current_export_bundle() else {
            return;
        };
        let default_name = format!("{}.annotations.json", sanitize_filename(&bundle.title));
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export Annotations (JSON)")
            .set_file_name(&default_name)
            .add_filter("JSON", &["json"])
            .save_file()
        else {
            return;
        };
        match bundle.to_json_pretty() {
            Ok(json) => {
                if let Err(err) = std::fs::write(&path, json) {
                    log::error!("failed to write JSON export '{}': {err}", path.display());
                } else {
                    log::info!("exported JSON annotations to '{}'", path.display());
                }
            }
            Err(err) => log::error!("failed to serialize export bundle: {err}"),
        }
    }

    fn export_markdown(&self) {
        let Some(bundle) = self.current_export_bundle() else {
            return;
        };
        let default_name = format!("{}.notes.md", sanitize_filename(&bundle.title));
        let Some(path) = rfd::FileDialog::new()
            .set_title("Export Notes (Markdown)")
            .set_file_name(&default_name)
            .add_filter("Markdown", &["md"])
            .save_file()
        else {
            return;
        };
        if let Err(err) = std::fs::write(&path, bundle.to_markdown()) {
            log::error!(
                "failed to write Markdown export '{}': {err}",
                path.display()
            );
        } else {
            log::info!("exported Markdown notes to '{}'", path.display());
        }
    }

    fn import_json(&mut self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_ref()) else {
            return;
        };
        let sha = reader.cache.metadata().sha256.clone();
        let Some(path) = rfd::FileDialog::new()
            .set_title("Import Annotations (JSON)")
            .add_filter("JSON", &["json"])
            .pick_file()
        else {
            return;
        };
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(err) => {
                log::error!("failed to read '{}': {err}", path.display());
                return;
            }
        };
        let bundle = match ExportBundle::from_json(&raw) {
            Ok(b) => b,
            Err(err) => {
                log::error!("failed to parse JSON bundle '{}': {err}", path.display());
                return;
            }
        };
        let mut affected_pages = Vec::new();
        for bm in &bundle.bookmarks {
            let _ = store.add_bookmark(&sha, bm.page_index, &bm.label, &bm.note);
        }
        for ann in &bundle.annotations {
            if store
                .add_annotation(&sha, ann.page_index, &ann.kind)
                .is_ok()
            {
                affected_pages.push(ann.page_index);
            }
        }
        self.reload_bookmarks();
        self.reload_annotations();
        affected_pages.sort_unstable();
        affected_pages.dedup();
        for p in affected_pages {
            if let Some(reader) = self.reader.as_mut() {
                reader.mark_overlay_dirty(p);
            }
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn toggle_pin(&mut self) {
        if let Some(reader) = self.reader.as_mut() {
            if reader.pinned_page.is_some() {
                reader.pinned_page = None;
                reader.peeking = false;
            } else {
                reader.pinned_page = reader.primary_page();
            }
            self.persist_progress();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn jump_to_page(&mut self, page_index: usize) {
        if let Some(reader) = self.reader.as_mut() {
            let spread = reader.cache.layout().spread_for_page(page_index);
            reader.turn = None;
            reader.peeking = false;
            reader.spread_index = spread;
            self.request_current_spread();
            self.persist_progress();
            self.update_title();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn pick_and_open_pdf(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Open PDF Book")
            .add_filter("PDF Documents", &["pdf", "PDF"])
            .pick_file();
        if let Some(path) = picked {
            self.open_pdf(path, None);
        }
    }

    fn request_current_spread(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let tier_height = self.camera.dpi_tier_height();
        self.active_dpi_tier = tier_height;
        self.zoom_debounce_deadline = None;
        let (pw, ph) = renderer.target_page_pixels(reader.page_aspect(), tier_height);
        reader.cache.begin_generation();
        reader
            .cache
            .request_spread(reader.display_spread_index(), pw, ph);
        let (left, right) = reader
            .cache
            .layout()
            .pages_for_spread(reader.display_spread_index());
        if let Some(idx) = left {
            reader.cache.request_text_layer(idx);
        }
        if let Some(idx) = right {
            reader.cache.request_text_layer(idx);
        }
        if let Some(turn) = reader.turn {
            reader.cache.request_spread(turn.target_spread, pw, ph);
        }
        if let Some(pin) = reader.pinned_page {
            let pin_spread = reader.cache.layout().spread_for_page(pin);
            reader.cache.request_spread(pin_spread, pw, ph);
        }
    }

    /// Schedule a debounced (250ms) discrete DPI tier upgrade without touching the worker yet.
    fn schedule_dpi_debounce(&mut self) {
        self.zoom_debounce_deadline = Some(Instant::now() + Duration::from_millis(250));
    }

    /// Fire a debounced tier upgrade only after zoom has been idle for 250ms
    /// AND the target discrete tier differs from the currently active tier.
    fn poll_zoom_debounce(&mut self, now: Instant) {
        if let Some(deadline) = self.zoom_debounce_deadline
            && now >= deadline
        {
            self.zoom_debounce_deadline = None;
            let tier = self.camera.dpi_tier_height();
            if tier != self.active_dpi_tier {
                self.request_current_spread();
            }
        }
    }

    /// Upload **at most 1** ready page texture per frame using precomputed box mipmaps.
    fn sync_ready_pages(&mut self) -> bool {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return false;
        };
        if let Some((key, _img, mips)) = reader.cache.poll_one_ready() {
            renderer.upload_page_mips(key.index, &mips, false);
            reader.mark_overlay_dirty(key.index);
            return true;
        }
        false
    }

    fn update_title(&self) {
        let Some(win) = self.window.as_ref() else {
            return;
        };
        let title = match self.reader.as_ref() {
            Some(reader) => reader.window_title(),
            None => "Bifolia".to_string(),
        };
        win.set_title(&title);
    }

    fn rebake_bookplate(&mut self) {
        let Some(renderer) = self.renderer.as_mut() else {
            return;
        };
        let current_title = self.reader.as_ref().map(|r| r.doc_title().to_string());
        let plate = textures::BookplateData {
            heading: &self.app_config.bookplate_heading,
            subheading: &self.app_config.bookplate_subheading,
            book_title: current_title.as_deref(),
            show_book_title: self.app_config.ex_libris_show_book_title,
        };
        renderer.set_bookplate(&plate);
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn poll_bookplate_debounce(&mut self, now: Instant) {
        if let Some(deadline) = self.bookplate_debounce_deadline
            && now >= deadline
        {
            self.bookplate_debounce_deadline = None;
            self.rebake_bookplate();
        }
    }

    fn handle_hud_actions(&mut self, actions: Vec<HudAction>) {
        for action in actions {
            match action {
                HudAction::OpenPdf => self.pick_and_open_pdf(),
                HudAction::OpenRecent(path) => self.open_pdf(path, None),
                HudAction::PrevPage => {
                    if let Some(reader) = self.reader.as_mut()
                        && reader.start_turn_backward()
                    {
                        self.request_current_spread();
                    }
                }
                HudAction::NextPage => {
                    if let Some(reader) = self.reader.as_mut()
                        && reader.start_turn_forward()
                    {
                        self.request_current_spread();
                    }
                }
                HudAction::JumpToPage(page) => self.jump_to_page(page),
                HudAction::QuickBookmark => {
                    if let Some(page_idx) = self.reader.as_ref().and_then(ReaderState::primary_page)
                    {
                        self.add_bookmark(page_idx, "", "");
                    }
                }
                HudAction::AddBookmark {
                    page_index,
                    label,
                    note,
                } => self.add_bookmark(page_index, &label, &note),
                HudAction::RemoveBookmark(id) => self.remove_bookmark(id),
                HudAction::RemoveAnnotation { id, page_index } => {
                    self.remove_annotation(id, page_index);
                }
                HudAction::Undo => self.undo_annotation(),
                HudAction::Redo => self.redo_annotation(),
                HudAction::ExportJson => self.export_json(),
                HudAction::ExportMarkdown => self.export_markdown(),
                HudAction::ImportJson => self.import_json(),
                HudAction::TogglePin => self.toggle_pin(),
                HudAction::ResetZoom => {
                    self.camera.reset();
                    self.schedule_dpi_debounce();
                }
                HudAction::ToggleHud => {
                    self.hud.visible = !self.hud.visible;
                }
            }
        }
    }

    fn raycast_cursor(&self, x: f64, y: f64) -> Option<raycast::PageHit> {
        let (renderer, reader) = (self.renderer.as_ref()?, self.reader.as_ref()?);
        let (vw, vh) = renderer.size();
        let (vp, pw, ph, yl, yr, arch_h) = renderer.raycast_params();
        let (left, right) = reader.current_pages();
        raycast_open_pages(
            x as f32, y as f32, vw as f32, vh as f32, vp, pw, ph, yl, yr, arch_h, left, right,
        )
    }

    fn raycast_fore_edge_cursor(&self, x: f64, y: f64) -> Option<ForeEdgeHit> {
        let (renderer, reader) = (self.renderer.as_ref()?, self.reader.as_ref()?);
        if reader.peeking || reader.turn.is_some() {
            return None;
        }
        let (vw, vh) = renderer.size();
        let (vp, pw, ph, _, _, _) = renderer.raycast_params();
        let (left, right) = reader.current_pages();
        raycast_fore_edge(
            x as f32,
            y as f32,
            vw as f32,
            vh as f32,
            vp,
            pw,
            ph,
            BookRenderer::cover_height(),
            renderer.stack_metrics(),
            left,
            right,
            reader.cache.metadata().page_count,
        )
    }

    fn erase_at_hit(&mut self, hit: raycast::PageHit) {
        const ERASER_RADIUS: f32 = 0.022;
        let removed = if let Some(reader) = self.reader.as_mut() {
            let aspect = reader.page_aspect();
            if let Some(target_id) = hit_test_eraser(
                &reader.annotations,
                hit.page_index,
                hit.u,
                hit.v,
                ERASER_RADIUS,
                aspect,
            ) && let Some(pos) = reader.annotations.iter().position(|a| a.id == target_id)
            {
                let rec = reader.annotations.remove(pos);
                reader
                    .active_erase
                    .batch
                    .push(AnnotationAction::Remove(rec.clone()));
                reader.mark_overlay_dirty(hit.page_index);
                Some(rec)
            } else {
                None
            }
        } else {
            None
        };
        if let (Some(store), Some(rec)) = (self.store.as_ref(), removed) {
            let _ = store.remove_annotation(rec.id);
        }
    }

    fn handle_mouse_down(&mut self) {
        if let Some(reader) = self.reader.as_ref()
            && (reader.peeking || reader.turn.is_some())
        {
            return;
        }

        match self.hud.tool_mode {
            ToolMode::Highlight => {
                if let Some(hit) = self.raycast_cursor(self.cursor_pos.0, self.cursor_pos.1) {
                    let color = self.hud.ink_color();
                    if let Some(reader) = self.reader.as_mut() {
                        let anchor = reader
                            .cache
                            .text_layer(hit.page_index)
                            .and_then(|l| l.char_index_at(hit.u, hit.v));
                        reader.active_highlight = Some(ActiveHighlightDrag {
                            page_index: hit.page_index,
                            anchor_char: anchor,
                            current_char: anchor,
                            start_uv: [hit.u, hit.v],
                            curr_uv: [hit.u, hit.v],
                            color,
                        });
                        reader.mark_overlay_dirty(hit.page_index);
                    }
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                return;
            }
            ToolMode::Pen => {
                if let Some(hit) = self.raycast_cursor(self.cursor_pos.0, self.cursor_pos.1) {
                    let color = self.hud.ink_color();
                    let width = self.hud.pen_width();
                    if let Some(reader) = self.reader.as_mut() {
                        reader.active_stroke = Some(ActiveStroke {
                            page_index: hit.page_index,
                            points: vec![[hit.u, hit.v]],
                            color,
                            width,
                        });
                        reader.mark_overlay_dirty(hit.page_index);
                    }
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                return;
            }
            ToolMode::Eraser => {
                if let Some(hit) = self.raycast_cursor(self.cursor_pos.0, self.cursor_pos.1) {
                    if let Some(reader) = self.reader.as_mut() {
                        reader.active_erase.erasing = true;
                        reader.active_erase.batch.clear();
                    }
                    self.erase_at_hit(hit);
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                return;
            }
            ToolMode::Read => {
                // Archive.org-style clickable fanned fore-edge page jumping.
                if let Some(hit) =
                    self.raycast_fore_edge_cursor(self.cursor_pos.0, self.cursor_pos.1)
                {
                    self.fore_edge_hover = None;
                    self.jump_to_page(hit.target_page);
                    return;
                }
            }
        }

        let (Some(renderer), Some(reader)) = (self.renderer.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let (vw, vh) = renderer.size();
        if vw == 0 || vh == 0 {
            return;
        }
        let nx = (self.cursor_pos.0 / vw as f64) as f32;
        let ny = (self.cursor_pos.1 / vh as f64) as f32;
        let drag_bias = (ny - 0.5) * 2.0;

        if nx > 0.66 && reader.can_turn_forward() {
            self.drag_start_x = self.cursor_pos.0;
            reader.turn = Some(TurnState::start_drag(
                TurnDirection::Forward,
                reader.spread_index + 1,
                drag_bias,
            ));
            self.request_current_spread();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else if nx < 0.34 && reader.can_turn_backward() {
            self.drag_start_x = self.cursor_pos.0;
            reader.turn = Some(TurnState::start_drag(
                TurnDirection::Backward,
                reader.spread_index - 1,
                drag_bias,
            ));
            self.request_current_spread();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn handle_mouse_move(&mut self, x: f64, y: f64) {
        let prev = self.cursor_pos;
        self.cursor_pos = (x, y);

        let tool = self.hud.tool_mode;
        let new_fore_hover =
            if tool == ToolMode::Read && !self.panning && !self.egui_ctx.egui_wants_pointer_input()
            {
                self.raycast_fore_edge_cursor(x, y)
            } else {
                None
            };
        if new_fore_hover != self.fore_edge_hover {
            self.fore_edge_hover = new_fore_hover;
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
        let new_hit = if tool != ToolMode::Read && !self.panning {
            self.raycast_cursor(x, y)
        } else {
            None
        };

        // Update hover preview / eraser ring cleanly without touching CPU page textures or SQLite.
        if let Some(reader) = self.reader.as_mut() {
            let prev_hit = reader.hover_hit;
            reader.hover_hit = new_hit;
            if prev_hit != new_hit && matches!(tool, ToolMode::Highlight | ToolMode::Eraser) {
                if let Some(h) = prev_hit {
                    reader.mark_overlay_dirty(h.page_index);
                }
                if let Some(h) = new_hit {
                    reader.mark_overlay_dirty(h.page_index);
                }
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
        }

        // Active Pen stroke (GPU-only during drag, ZERO SQLite writes).
        if self
            .reader
            .as_ref()
            .is_some_and(|r| r.active_stroke.is_some())
        {
            if let Some(hit) = new_hit
                && let Some(reader) = self.reader.as_mut()
            {
                let aspect = reader.page_aspect();
                if let Some(active) = reader.active_stroke.as_mut()
                    && active.page_index == hit.page_index
                    && active
                        .points
                        .last()
                        .is_none_or(|&p| should_append_stroke_point(p, [hit.u, hit.v], aspect))
                {
                    active.points.push([hit.u, hit.v]);
                    let p = active.page_index;
                    reader.mark_overlay_dirty(p);
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            return;
        }

        // Active Highlight reading-order drag selection (or fallback strip on scanned PDFs).
        if self
            .reader
            .as_ref()
            .is_some_and(|r| r.active_highlight.is_some())
        {
            if let Some(hit) = new_hit
                && let Some(reader) = self.reader.as_mut()
                && let Some(mut drag) = reader.active_highlight.take()
            {
                if drag.page_index == hit.page_index {
                    drag.curr_uv = [hit.u, hit.v];
                    if drag.anchor_char.is_some() {
                        drag.current_char = reader
                            .cache
                            .text_layer(hit.page_index)
                            .and_then(|l| l.char_index_at(hit.u, hit.v));
                    }
                    reader.mark_overlay_dirty(drag.page_index);
                }
                reader.active_highlight = Some(drag);
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            return;
        }

        // Active Eraser swipe drag.
        if self.reader.as_ref().is_some_and(|r| r.active_erase.erasing) {
            if let Some(hit) = new_hit {
                self.erase_at_hit(hit);
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            return;
        }

        let (Some(renderer), Some(reader)) = (self.renderer.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let (vw, vh) = renderer.size();
        if vw == 0 || vh == 0 {
            return;
        }
        if self.panning {
            let scale = 2.6 / (self.camera.zoom.max(0.6) * vh as f32);
            let dx = (x - prev.0) as f32;
            let dy = (y - prev.1) as f32;
            self.camera.add_pan(Vec2::new(-dx * scale, -dy * scale));
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }
        if let Some(turn) = reader.turn.as_mut()
            && turn.dragging
        {
            let drag_span = (vw as f32 * 0.48).max(160.0);
            let dx = (x - self.drag_start_x) as f32;
            turn.curl_t = match turn.direction {
                TurnDirection::Forward => (-dx / drag_span).clamp(0.0, 1.0),
                TurnDirection::Backward => (1.0 - dx / drag_span).clamp(0.0, 1.0),
            };
            turn.drag_bias = ((y / vh as f64) as f32 - 0.5) * 2.0;
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn handle_mouse_up(&mut self) {
        // Commit Pen stroke ONLY on mouse release.
        if let Some(stroke) = self.reader.as_mut().and_then(|r| r.active_stroke.take()) {
            let kind = AnnotationKind::Stroke {
                points: stroke.points,
                color: stroke.color,
                width: stroke.width,
            };
            self.commit_annotation(stroke.page_index, kind);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }

        // Commit Highlight selection (reading-order per-line quads or scanned PDF fallback strip).
        if let Some(drag) = self.reader.as_mut().and_then(|r| r.active_highlight.take()) {
            let built = if let (Some(a), Some(b), Some(layer)) = (
                drag.anchor_char,
                drag.current_char,
                self.reader
                    .as_ref()
                    .and_then(|r| r.cache.text_layer(drag.page_index)),
            ) {
                let (rects, text) = layer.selection_between(a, b);
                AnnotationKind::highlight_multi(rects, drag.color, text)
            } else {
                let rect = NormalizedRect {
                    x0: drag.start_uv[0].min(drag.curr_uv[0]),
                    y0: drag.start_uv[1].min(drag.curr_uv[1]),
                    x1: drag.start_uv[0].max(drag.curr_uv[0]),
                    y1: drag.start_uv[1].max(drag.curr_uv[1]),
                };
                (rect.x1 - rect.x0 > 0.004 && rect.y1 - rect.y0 > 0.004)
                    .then(|| AnnotationKind::highlight_multi(vec![rect], drag.color, String::new()))
                    .flatten()
            };
            if let Some(kind) = built {
                self.commit_annotation(drag.page_index, kind);
            } else if let Some(reader) = self.reader.as_mut() {
                reader.mark_overlay_dirty(drag.page_index);
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }

        // Commit drag-swipe Eraser batch as a single atomic Undo step.
        if let Some(reader) = self.reader.as_mut()
            && reader.active_erase.erasing
        {
            reader.active_erase.erasing = false;
            let batch = std::mem::take(&mut reader.active_erase.batch);
            if !batch.is_empty() {
                reader.history.push(AnnotationAction::Batch(batch));
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }

        if let Some(reader) = self.reader.as_mut()
            && let Some(turn) = reader.turn.as_mut()
            && turn.dragging
        {
            turn.release_drag();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }
}

impl ApplicationHandler for BookApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        #[allow(unused_mut)]
        let mut attrs = Window::default_attributes()
            .with_title("Bifolia")
            .with_inner_size(LogicalSize::new(1280.0, 820.0));
        if let Some(icon) = load_window_icon() {
            attrs = attrs.with_window_icon(Some(icon));
        }
        #[cfg(target_os = "linux")]
        {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            attrs = WindowAttributesExtWayland::with_name(attrs, "bifolia", "bifolia");
            attrs = WindowAttributesExtX11::with_name(attrs, "bifolia", "bifolia");
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(err) => {
                log::error!("failed to create window: {err}");
                event_loop.exit();
                return;
            }
        };

        let renderer = match BookRenderer::new(Arc::clone(&window)) {
            Ok(r) => r,
            Err(err) => {
                log::error!("failed to initialize renderer: {err:#}");
                event_loop.exit();
                return;
            }
        };

        let egui_state = egui_winit::State::new(
            self.egui_ctx.clone(),
            egui::ViewportId::ROOT,
            window.as_ref(),
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );

        self.egui_state = Some(egui_state);
        self.window = Some(window);
        self.renderer = Some(renderer);

        if let Some(path) = self.initial_pdf.take() {
            let start_page = self.initial_page.take();
            self.open_pdf(path, start_page);
        } else if self.app_config.auto_reopen_last_book
            && let Some(last) = self
                .recent_books
                .iter()
                .find(|b| std::path::Path::new(&b.path).is_file())
        {
            self.open_pdf(PathBuf::from(&last.path), None);
        }
        self.update_title();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        let mut egui_consumed = false;
        if let (Some(win), Some(egui_state)) = (self.window.as_ref(), self.egui_state.as_mut()) {
            let response = egui_state.on_window_event(win.as_ref(), &event);
            egui_consumed = response.consumed;
            if response.repaint {
                win.request_redraw();
            }
        }

        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::HoveredFile(path) => {
                self.hovered_drop_file = Some(path);
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            WindowEvent::HoveredFileCancelled => {
                self.hovered_drop_file = None;
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.hovered_drop_file = None;
                let is_pdf = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"));
                if is_pdf {
                    self.open_pdf(path, None);
                } else {
                    log::warn!("ignoring dropped non-PDF file '{}'", path.display());
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            WindowEvent::Resized(new_size) => {
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.resize(new_size.width, new_size.height);
                }
                self.request_current_spread();
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods;
            }
            WindowEvent::CursorMoved { position, .. } => {
                if !egui_consumed || self.panning {
                    self.handle_mouse_move(position.x, position.y);
                } else {
                    self.cursor_pos = (position.x, position.y);
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                // Always respect `egui` pointer/scroll focus first (e.g. scrolling TOC or Notes).
                if egui_consumed || self.egui_ctx.egui_wants_pointer_input() {
                    return;
                }
                match delta {
                    MouseScrollDelta::LineDelta(_, y) if y.is_finite() => {
                        let step = y.clamp(-4.0, 4.0) * 0.12;
                        if step.abs() > 0.0005 {
                            let factor = (1.0 + step).clamp(0.75, 1.35);
                            self.zoom_at_cursor(factor);
                        }
                    }
                    MouseScrollDelta::PixelDelta(pos) if pos.x.is_finite() && pos.y.is_finite() => {
                        // When zoomed in (> 1.05), pan smoothly across the spread instead of turning pages.
                        if self.camera.target_zoom > 1.05 {
                            self.gesture.reset();
                            let vh = self
                                .renderer
                                .as_ref()
                                .map(|r| r.size().1.max(1) as f32)
                                .unwrap_or(800.0);
                            let scale = 2.6 / (self.camera.zoom.max(0.8) * vh);
                            let dx = if self.settings.invert_touchpad_swipe {
                                pos.x as f32
                            } else {
                                -pos.x as f32
                            };
                            self.camera
                                .add_pan(Vec2::new(dx * scale, -pos.y as f32 * scale));
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else {
                            let scale_factor = self
                                .window
                                .as_ref()
                                .map(|w| w.scale_factor() as f32)
                                .unwrap_or(1.0);
                            let action = self.gesture.handle_pixel_delta(
                                pos.x as f32,
                                pos.y as f32,
                                phase,
                                scale_factor,
                                self.settings.invert_touchpad_swipe,
                                Instant::now(),
                            );
                            self.apply_gesture_action(action);
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
                // Respect `egui` pointer focus before pinching the 3D book.
                if egui_consumed || self.egui_ctx.egui_wants_pointer_input() {
                    return;
                }
                if delta.is_finite() && delta.abs() > 0.0001 {
                    let factor = (1.0 + delta as f32).clamp(0.75, 1.35);
                    self.gesture.reset();
                    self.zoom_at_cursor(factor);
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if state == ElementState::Pressed
                    && (egui_consumed || self.egui_ctx.egui_wants_pointer_input())
                {
                    return;
                }
                match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => {
                        if self.modifiers.state().shift_key() {
                            self.panning = true;
                        } else {
                            self.handle_mouse_down();
                        }
                    }
                    (MouseButton::Left, ElementState::Released) => {
                        self.panning = false;
                        self.handle_mouse_up();
                    }
                    (MouseButton::Right | MouseButton::Middle, ElementState::Pressed) => {
                        self.panning = true;
                    }
                    (MouseButton::Right | MouseButton::Middle, ElementState::Released) => {
                        self.panning = false;
                    }
                    _ => {}
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                // Handle hold-Q peek release even if focus changed slightly.
                if let Key::Character(ref ch) = event.logical_key
                    && ch.eq_ignore_ascii_case("q")
                {
                    if event.state == ElementState::Released {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.peeking
                        {
                            reader.peeking = false;
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                        return;
                    } else if !self.egui_ctx.egui_wants_keyboard_input()
                        && let Some(reader) = self.reader.as_mut()
                        && reader.pinned_page.is_some()
                    {
                        reader.peeking = true;
                        self.request_current_spread();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                        return;
                    }
                }

                if event.state != ElementState::Pressed || self.egui_ctx.egui_wants_keyboard_input()
                {
                    return;
                }

                let ctrl =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();
                let shift = self.modifiers.state().shift_key();

                // Undo / Redo shortcuts (`Ctrl+Z`, `Ctrl+Shift+Z`, `Ctrl+Y`).
                if ctrl {
                    match &event.logical_key {
                        Key::Character(ch) if ch.eq_ignore_ascii_case("z") && shift => {
                            self.redo_annotation();
                            return;
                        }
                        Key::Character(ch) if ch.eq_ignore_ascii_case("z") => {
                            self.undo_annotation();
                            return;
                        }
                        Key::Character(ch) if ch.eq_ignore_ascii_case("y") => {
                            self.redo_annotation();
                            return;
                        }
                        _ => {}
                    }
                }

                match event.logical_key {
                    Key::Named(NamedKey::F1) => {
                        self.hud.visible = !self.hud.visible;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowRight | NamedKey::PageDown | NamedKey::Space) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.start_turn_forward()
                        {
                            self.request_current_spread();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowLeft | NamedKey::PageUp) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.start_turn_backward()
                        {
                            self.request_current_spread();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowUp) => {
                        self.camera.adjust_tilt(-4.0);
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::ArrowDown) => {
                        self.camera.adjust_tilt(4.0);
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Home) => self.jump_to_page(0),
                    Key::Named(NamedKey::End) => {
                        if let Some(last) = self
                            .reader
                            .as_ref()
                            .map(|r| r.cache.metadata().page_count.saturating_sub(1))
                        {
                            self.jump_to_page(last);
                        }
                    }
                    Key::Named(NamedKey::Escape) => {
                        if self.cancel_active_drag() {
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else if self.hud.tool_mode != ToolMode::Read {
                            self.hud.tool_mode = ToolMode::Read;
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else if self.hud.close_panel() {
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else if !self.camera.is_default() {
                            self.camera.reset();
                            self.schedule_dpi_debounce();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else {
                            event_loop.exit();
                        }
                    }
                    Key::Character(ref ch) if ch == "+" || ch == "=" => {
                        self.camera.adjust_zoom(1.20);
                        self.schedule_dpi_debounce();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "-" || ch == "_" => {
                        self.camera.adjust_zoom(1.0 / 1.20);
                        self.schedule_dpi_debounce();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "0" => {
                        self.camera.reset();
                        self.schedule_dpi_debounce();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("l") => {
                        self.settings.lamp_preset = self.settings.lamp_preset.next();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "[" => {
                        self.settings.adjust_lamp_angle(-12.0);
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "]" => {
                        self.settings.adjust_lamp_angle(12.0);
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("t") => {
                        self.settings.paper_tone = self.settings.paper_tone.next();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("v") => {
                        self.hud.tool_mode = ToolMode::Read;
                        if let Some(reader) = self.reader.as_mut()
                            && let Some(h) = reader.hover_hit.take()
                        {
                            reader.mark_overlay_dirty(h.page_index);
                        }
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("h") => {
                        self.hud.tool_mode = ToolMode::Highlight;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("p") => {
                        self.hud.tool_mode = ToolMode::Pen;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("e") => {
                        self.hud.tool_mode = ToolMode::Eraser;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("b") => {
                        if let Some(page_idx) =
                            self.reader.as_ref().and_then(ReaderState::primary_page)
                        {
                            self.add_bookmark(page_idx, "", "");
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("f") => {
                        self.toggle_pin();
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("o") => {
                        self.pick_and_open_pdf();
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = now.duration_since(self.last_frame_time).as_secs_f32();
                self.last_frame_time = now;

                self.poll_zoom_debounce(now);
                self.poll_bookplate_debounce(now);
                let _uploaded = self.sync_ready_pages();
                self.flush_dirty_overlays();
                if let Some(renderer) = self.renderer.as_ref() {
                    let (vw, vh) = renderer.size();
                    let (_, pw, ph, _, _, _) = renderer.raycast_params();
                    let metrics = renderer.stack_metrics();
                    self.camera.set_frustum_context(
                        pw + metrics.cover_pad_x,
                        ph * 0.5 + metrics.cover_pad_z,
                        vw.max(1) as f32 / vh.max(1) as f32,
                    );
                }
                self.camera.tick(dt);

                let mut committed = false;
                if let Some(reader) = self.reader.as_mut()
                    && let Some(turn) = reader.turn.as_mut()
                    && let Some(did_commit) = turn.tick(now)
                {
                    let target = turn.target_spread;
                    reader.turn = None;
                    if did_commit {
                        reader.spread_index = target;
                        committed = true;
                    }
                }
                if committed {
                    self.request_current_spread();
                    self.persist_progress();
                    self.update_title();
                }

                // Run `egui` overlay pass.
                let (egui_jobs, mut egui_textures, ppp, hud_actions) =
                    if let (Some(win), Some(egui_state)) =
                        (self.window.as_ref(), self.egui_state.as_mut())
                    {
                        let raw_input = egui_state.take_egui_input(win.as_ref());
                        let mut actions = Vec::new();
                        let (
                            doc_title,
                            page_label,
                            page_count,
                            current_page,
                            pinned_page,
                            peeking,
                            toc,
                            bookmarks,
                            annotations,
                            can_undo,
                            can_redo,
                        ) = match self.reader.as_ref() {
                            Some(r) => (
                                r.doc_title().to_string(),
                                r.page_label(),
                                r.cache.metadata().page_count,
                                r.primary_page(),
                                r.pinned_page,
                                r.peeking,
                                r.cache.metadata().toc.clone(),
                                r.bookmarks.clone(),
                                r.annotations.clone(),
                                r.history.can_undo(),
                                r.history.can_redo(),
                            ),
                            None => (
                                "No PDF Open".to_string(),
                                "—".to_string(),
                                0,
                                None,
                                None,
                                false,
                                Vec::new(),
                                Vec::new(),
                                Vec::new(),
                                false,
                                false,
                            ),
                        };
                        let prev_target_zoom = self.camera.target_zoom;
                        let prev_invert = self.settings.invert_touchpad_swipe;
                        let prev_heading = self.app_config.bookplate_heading.clone();
                        let prev_subheading = self.app_config.bookplate_subheading.clone();
                        let prev_show_title = self.app_config.ex_libris_show_book_title;
                        let prev_auto_reopen = self.app_config.auto_reopen_last_book;
                        let scale_factor = win.scale_factor() as f32;
                        let fore_edge_tooltip =
                            if self.hud.tool_mode == ToolMode::Read && !self.panning {
                                self.fore_edge_hover.map(|hit| {
                                    (
                                        hit.target_page,
                                        egui::pos2(
                                            self.cursor_pos.0 as f32 / scale_factor.max(0.5),
                                            self.cursor_pos.1 as f32 / scale_factor.max(0.5),
                                        ),
                                    )
                                })
                            } else {
                                None
                            };
                        let hovered_drop_label = self
                            .hovered_drop_file
                            .as_ref()
                            .and_then(|p| p.file_name().and_then(|n| n.to_str()))
                            .map(str::to_string);
                        let has_document = self.reader.is_some();
                        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
                            actions = build_hud(
                                ui,
                                &mut self.hud,
                                &mut self.settings,
                                &mut self.app_config,
                                &mut self.camera,
                                &doc_title,
                                &page_label,
                                page_count,
                                current_page,
                                pinned_page,
                                peeking,
                                &toc,
                                &bookmarks,
                                &annotations,
                                can_undo,
                                can_redo,
                                fore_edge_tooltip,
                                has_document,
                                &self.recent_books,
                                hovered_drop_label.as_deref(),
                            );
                        });
                        if (self.camera.target_zoom - prev_target_zoom).abs() > 0.001 {
                            self.zoom_debounce_deadline =
                                Some(Instant::now() + Duration::from_millis(250));
                        }
                        let plate_changed = self.app_config.bookplate_heading != prev_heading
                            || self.app_config.bookplate_subheading != prev_subheading
                            || self.app_config.ex_libris_show_book_title != prev_show_title;
                        let auto_reopen_changed =
                            self.app_config.auto_reopen_last_book != prev_auto_reopen;
                        let invert_changed = self.settings.invert_touchpad_swipe != prev_invert;
                        if invert_changed {
                            self.app_config.invert_touchpad_swipe =
                                self.settings.invert_touchpad_swipe;
                            if let Some(store) = self.store.as_ref() {
                                let val = if self.settings.invert_touchpad_swipe {
                                    "1"
                                } else {
                                    "0"
                                };
                                let _ = store.set_setting("invert_touchpad_swipe", val);
                            }
                        }
                        if (plate_changed || invert_changed || auto_reopen_changed)
                            && let Err(err) = self.app_config.save_default()
                        {
                            log::warn!("failed to save Bifolia config: {err}");
                        }
                        if plate_changed {
                            self.bookplate_debounce_deadline =
                                Some(Instant::now() + Duration::from_millis(250));
                        }
                        egui_state
                            .handle_platform_output(win.as_ref(), full_output.platform_output);
                        let ppp = full_output.pixels_per_point;
                        let jobs = self.egui_ctx.tessellate(full_output.shapes, ppp);
                        (jobs, full_output.textures_delta, ppp, actions)
                    } else {
                        (Vec::new(), egui::TexturesDelta::default(), 1.0, Vec::new())
                    };

                if !hud_actions.is_empty() {
                    self.handle_hud_actions(hud_actions);
                    self.flush_dirty_overlays();
                }

                let settings = self.settings;
                let camera = self.camera;
                let frame = self
                    .reader
                    .as_ref()
                    .map(|r| r.build_frame(settings, camera))
                    .unwrap_or(BookFrame {
                        page_aspect: 8.5 / 11.0,
                        total_pages: 100,
                        left_stack_pages: 20.0,
                        left_page: None,
                        right_page: None,
                        turning_page: None,
                        settings,
                        camera,
                    });

                if let Some(renderer) = self.renderer.as_mut()
                    && matches!(
                        renderer.render(&frame, &egui_jobs, &mut egui_textures, ppp),
                        RenderOutcome::Reconfigure
                    )
                {
                    let (w, h) = renderer.size();
                    renderer.resize(w, h);
                }
                egui_textures.clear();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        self.poll_zoom_debounce(now);
        self.poll_bookplate_debounce(now);

        let gesture_action = self.gesture.poll_idle(now);
        if gesture_action != GestureAction::None {
            self.apply_gesture_action(gesture_action);
        }

        let animating_turn = self
            .reader
            .as_ref()
            .and_then(|r| r.turn.as_ref())
            .is_some_and(|t| !t.dragging);
        let has_queued_upload = self
            .reader
            .as_ref()
            .is_some_and(|r| r.cache.has_pending_uploads());
        let has_in_flight = self
            .reader
            .as_ref()
            .is_some_and(|r| r.cache.has_in_flight());

        let mut earliest_deadline = self.zoom_debounce_deadline;
        if let Some(bd) = self.bookplate_debounce_deadline {
            earliest_deadline = Some(match earliest_deadline {
                Some(d) => d.min(bd),
                None => bd,
            });
        }
        if let Some(gd) = self.gesture.next_deadline() {
            earliest_deadline = Some(match earliest_deadline {
                Some(d) => d.min(gd),
                None => gd,
            });
        }

        if animating_turn || self.camera.is_animating() || has_queued_upload {
            event_loop.set_control_flow(ControlFlow::Poll);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else if let Some(deadline) = earliest_deadline {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else if has_in_flight {
            // Wake periodically to check for finished worker pages without busy-spinning.
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(40)));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.trim_matches('_').is_empty() {
        "book".to_string()
    } else {
        cleaned.trim_matches('_').to_string()
    }
}

fn main() -> Result<()> {
    let cli = parse_cli_args(std::env::args_os())?;
    if cli.show_help {
        print_help();
        return Ok(());
    }
    if cli.show_version {
        println!("bifolia {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let event_loop = EventLoop::new().context("failed to create winit event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = BookApp::new(cli.pdf_path, cli.initial_page);
    event_loop.run_app(&mut app).context("event loop error")?;
    Ok(())
}

#[cfg(test)]
mod cli_tests {
    use super::*;

    #[test]
    fn parse_cli_handles_pdf_page_help_and_version() {
        let a = parse_cli_args(["bifolia", "book.pdf", "--page", "12"]).unwrap();
        assert_eq!(a.pdf_path, Some(PathBuf::from("book.pdf")));
        assert_eq!(a.initial_page, Some(11));

        let b = parse_cli_args(["bifolia", "--page=1", "/tmp/x.pdf"]).unwrap();
        assert_eq!(b.initial_page, Some(0));
        assert_eq!(b.pdf_path, Some(PathBuf::from("/tmp/x.pdf")));

        let c = parse_cli_args(["bifolia", "--help"]).unwrap();
        assert!(c.show_help);

        let d = parse_cli_args(["bifolia", "--version"]).unwrap();
        assert!(d.show_version);

        assert!(parse_cli_args(["bifolia", "--page", "0"]).is_err());
        assert!(parse_cli_args(["bifolia", "--unknown"]).is_err());
    }
}

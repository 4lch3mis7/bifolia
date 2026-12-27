mod hud;
mod mesh;
mod raycast;
mod renderer;
mod settings;
mod textures;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use book_core::{
    AnnotationKind, AnnotationRecord, Bookmark, ExportBundle, NormalizedRect, PageCache,
    ReaderStore, ReadingProgress, composite_annotations,
};
use glam::Vec2;
use hud::{HudAction, HudState, ToolMode, build_hud, configure_theme};
use image::RgbaImage;
use raycast::raycast_open_pages;
use renderer::{BookFrame, BookRenderer, RenderOutcome};
use settings::{CameraState, ReadingSettings};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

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
        self.dragging = false;
        self.anim_from = self.curl_t;
        self.anim_to = match self.direction {
            TurnDirection::Forward => {
                if self.curl_t >= 0.38 {
                    1.0
                } else {
                    0.0
                }
            }
            TurnDirection::Backward => {
                if self.curl_t <= 0.62 {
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
}

struct ReaderState {
    cache: PageCache,
    spread_index: usize,
    pinned_page: Option<usize>,
    peeking: bool,
    bookmarks: Vec<Bookmark>,
    annotations: Vec<AnnotationRecord>,
    /// Latest un-annotated raster per page index so we can re-composite overlays instantaneously.
    raw_pages: HashMap<usize, Arc<RgbaImage>>,
    active_stroke: Option<ActiveStroke>,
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
        Self {
            cache,
            spread_index: clamped_spread,
            pinned_page,
            peeking: false,
            bookmarks,
            annotations,
            raw_pages: HashMap::new(),
            active_stroke: None,
            turn: None,
        }
    }

    fn annotations_for_page(&self, page_index: usize) -> Vec<AnnotationRecord> {
        self.annotations
            .iter()
            .filter(|a| a.page_index == page_index)
            .cloned()
            .collect()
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
        format!(
            "{} — {}  [H HUD · ←/→ turn · B bookmark · F/Q pin & peek]",
            self.doc_title(),
            self.page_label(),
        )
    }
}

struct BookApp {
    initial_pdf: Option<PathBuf>,
    window: Option<Arc<Window>>,
    renderer: Option<BookRenderer>,
    egui_ctx: egui::Context,
    egui_state: Option<egui_winit::State>,
    hud: HudState,
    store: Option<ReaderStore>,
    reader: Option<ReaderState>,
    settings: ReadingSettings,
    camera: CameraState,
    active_dpi_tier: u32,
    zoom_debounce_deadline: Option<Instant>,
    last_frame_time: Instant,
    modifiers: Modifiers,
    cursor_pos: (f64, f64),
    drag_start_x: f64,
    panning: bool,
}

impl BookApp {
    fn new(initial_pdf: Option<PathBuf>) -> Self {
        let store = match ReaderStore::open_default() {
            Ok(s) => Some(s),
            Err(err) => {
                log::warn!("failed to open local SQLite store: {err}");
                None
            }
        };
        let egui_ctx = egui::Context::default();
        configure_theme(&egui_ctx);

        Self {
            initial_pdf,
            window: None,
            renderer: None,
            egui_ctx,
            egui_state: None,
            hud: HudState::default(),
            store,
            reader: None,
            settings: ReadingSettings::default(),
            camera: CameraState::default(),
            active_dpi_tier: 1600,
            zoom_debounce_deadline: None,
            last_frame_time: Instant::now(),
            modifiers: Modifiers::default(),
            cursor_pos: (0.0, 0.0),
            drag_start_x: 0.0,
            panning: false,
        }
    }

    fn open_pdf(&mut self, path: PathBuf) {
        match PageCache::open_pdf(path.clone(), 28) {
            Ok(cache) => {
                let sha = cache.metadata().sha256.clone();
                let (progress, bookmarks, annotations) = if let Some(store) = self.store.as_ref() {
                    let p = store.load_progress(&sha).unwrap_or_default();
                    let b = store.list_bookmarks(&sha).unwrap_or_default();
                    let a = store.list_annotations(&sha).unwrap_or_default();
                    (p, b, a)
                } else {
                    (ReadingProgress::default(), Vec::new(), Vec::new())
                };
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
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.clear_pages();
                    renderer.set_book_title(&title_for_bookplate);
                }
                self.reader = Some(ReaderState::new(cache, progress, bookmarks, annotations));
                self.camera.reset();
                self.request_current_spread();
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

    fn reupload_composited_page(&mut self, page_index: usize) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_ref()) else {
            return;
        };
        let Some(base) = reader.raw_pages.get(&page_index) else {
            return;
        };
        let mut anns = reader.annotations_for_page(page_index);
        if let Some(active) = reader.active_stroke.as_ref()
            && active.page_index == page_index
        {
            anns.push(AnnotationRecord {
                id: -1,
                sha256: String::new(),
                page_index,
                kind: AnnotationKind::Stroke {
                    points: active.points.clone(),
                    color: active.color,
                    width: 0.0045,
                },
                created_at: String::new(),
            });
        }
        let composited = composite_annotations(base, &anns);
        renderer.upload_page(page_index, &composited, true);
    }

    fn add_annotation(&mut self, page_index: usize, kind: &AnnotationKind) {
        let sha = match self.reader.as_ref() {
            Some(r) => r.cache.metadata().sha256.clone(),
            None => return,
        };
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.add_annotation(&sha, page_index, kind)
        {
            log::warn!("failed to save annotation: {err}");
        }
        self.reload_annotations();
        self.reupload_composited_page(page_index);
    }

    fn remove_annotation(&mut self, id: i64, page_index: usize) {
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.remove_annotation(id)
        {
            log::warn!("failed to remove annotation: {err}");
        }
        self.reload_annotations();
        self.reupload_composited_page(page_index);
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
            log::error!("failed to write Markdown export '{}': {err}", path.display());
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
            if store.add_annotation(&sha, ann.page_index, &ann.kind).is_ok() {
                affected_pages.push(ann.page_index);
            }
        }
        self.reload_bookmarks();
        self.reload_annotations();
        affected_pages.sort_unstable();
        affected_pages.dedup();
        for p in affected_pages {
            self.reupload_composited_page(p);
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
            self.open_pdf(path);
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
        let (left, right) = reader.cache.layout().pages_for_spread(reader.display_spread_index());
        if let Some(idx) = left {
            reader.cache.request_text_boxes(idx);
        }
        if let Some(idx) = right {
            reader.cache.request_text_boxes(idx);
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
        if let Some((key, img, mips)) = reader.cache.poll_one_ready() {
            let anns = reader.annotations_for_page(key.index);
            reader.raw_pages.insert(key.index, Arc::clone(&img));
            if anns.is_empty() {
                renderer.upload_page_mips(key.index, &mips, false);
            } else {
                let composited = composite_annotations(&img, &anns);
                renderer.upload_page(key.index, &composited, true);
            }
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
            None => "3D Book Reader — press O to open a PDF".to_string(),
        };
        win.set_title(&title);
    }

    fn handle_hud_actions(&mut self, actions: Vec<HudAction>) {
        for action in actions {
            match action {
                HudAction::OpenPdf => self.pick_and_open_pdf(),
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
        let (vp, pw, ph, yl, yr) = renderer.raycast_params();
        let (left, right) = reader.current_pages();
        raycast_open_pages(
            x as f32,
            y as f32,
            vw as f32,
            vh as f32,
            vp,
            pw,
            ph,
            yl,
            yr,
            left,
            right,
        )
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
                    let found_box = self.reader.as_ref().and_then(|r| {
                        r.cache.text_boxes(hit.page_index).and_then(|boxes| {
                            boxes.iter().find(|tb| {
                                let r = tb.rect;
                                hit.u >= r.x0 - 0.01
                                    && hit.u <= r.x1 + 0.01
                                    && hit.v >= r.y0 - 0.01
                                    && hit.v <= r.y1 + 0.01
                            })
                        })
                    });
                    let (rect, text) = if let Some(tb) = found_box {
                        (tb.rect, tb.text.clone())
                    } else {
                        // Fallback small highlight band centered on click when text boxes aren't present.
                        (
                            NormalizedRect {
                                x0: (hit.u - 0.08).clamp(0.0, 1.0),
                                y0: (hit.v - 0.015).clamp(0.0, 1.0),
                                x1: (hit.u + 0.08).clamp(0.0, 1.0),
                                y1: (hit.v + 0.015).clamp(0.0, 1.0),
                            },
                            String::new(),
                        )
                    };
                    self.add_annotation(hit.page_index, &AnnotationKind::Highlight { rect, color, text });
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                return;
            }
            ToolMode::Pen => {
                if let Some(hit) = self.raycast_cursor(self.cursor_pos.0, self.cursor_pos.1) {
                    let color = self.hud.ink_color();
                    if let Some(reader) = self.reader.as_mut() {
                        reader.active_stroke = Some(ActiveStroke {
                            page_index: hit.page_index,
                            points: vec![[hit.u, hit.v]],
                            color,
                        });
                    }
                    self.reupload_composited_page(hit.page_index);
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                return;
            }
            ToolMode::Read => {}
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

        if self.reader.as_ref().is_some_and(|r| r.active_stroke.is_some()) {
            if let Some(hit) = self.raycast_cursor(x, y) {
                let mut changed_page = None;
                if let Some(reader) = self.reader.as_mut()
                    && let Some(active) = reader.active_stroke.as_mut()
                    && active.page_index == hit.page_index
                {
                    let should_push = active.points.last().is_none_or(|p| {
                        let dx = p[0] - hit.u;
                        let dy = p[1] - hit.v;
                        dx * dx + dy * dy > 0.000016
                    });
                    if should_push {
                        active.points.push([hit.u, hit.v]);
                        changed_page = Some(hit.page_index);
                    }
                }
                if let Some(p) = changed_page {
                    self.reupload_composited_page(p);
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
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
        if let Some(stroke) = self.reader.as_mut().and_then(|r| r.active_stroke.take()) {
            let kind = AnnotationKind::Stroke {
                points: stroke.points,
                color: stroke.color,
                width: 0.0045,
            };
            self.add_annotation(stroke.page_index, &kind);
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
        let attrs = Window::default_attributes()
            .with_title("3D Book Reader")
            .with_inner_size(LogicalSize::new(1280.0, 820.0));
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
            self.open_pdf(path);
        } else {
            self.pick_and_open_pdf();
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
            WindowEvent::MouseWheel { delta, .. } => {
                if egui_consumed || self.egui_ctx.egui_wants_pointer_input() {
                    return;
                }
                // Sanitize Wayland touchpad PixelDelta vs discrete LineDelta separately.
                let step = match delta {
                    MouseScrollDelta::LineDelta(_, y) if y.is_finite() => {
                        y.clamp(-4.0, 4.0) * 0.12
                    }
                    MouseScrollDelta::PixelDelta(pos) if pos.y.is_finite() => {
                        (pos.y as f32 * 0.01).clamp(-0.35, 0.35)
                    }
                    _ => 0.0,
                };
                if step.abs() > 0.0005 {
                    let factor = (1.0 + step).clamp(0.75, 1.35);
                    self.camera.adjust_zoom(factor);
                    self.schedule_dpi_debounce();
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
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

                if event.state != ElementState::Pressed || self.egui_ctx.egui_wants_keyboard_input() {
                    return;
                }

                match event.logical_key {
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
                        if self.hud.close_panel() {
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
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("h") => {
                        self.hud.visible = !self.hud.visible;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("b") => {
                        if let Some(page_idx) = self.reader.as_ref().and_then(ReaderState::primary_page)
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
                let _uploaded = self.sync_ready_pages();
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
                            ),
                        };
                        let prev_target_zoom = self.camera.target_zoom;
                        let full_output = self.egui_ctx.run_ui(raw_input, |ui| {
                            actions = build_hud(
                                ui,
                                &mut self.hud,
                                &mut self.settings,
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
                            );
                        });
                        if (self.camera.target_zoom - prev_target_zoom).abs() > 0.001 {
                            self.zoom_debounce_deadline =
                                Some(Instant::now() + Duration::from_millis(250));
                        }
                        egui_state.handle_platform_output(win.as_ref(), full_output.platform_output);
                        let ppp = full_output.pixels_per_point;
                        let jobs = self.egui_ctx.tessellate(full_output.shapes, ppp);
                        (jobs, full_output.textures_delta, ppp, actions)
                    } else {
                        (Vec::new(), egui::TexturesDelta::default(), 1.0, Vec::new())
                    };

                if !hud_actions.is_empty() {
                    self.handle_hud_actions(hud_actions);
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

        if animating_turn || self.camera.is_animating() || has_queued_upload {
            event_loop.set_control_flow(ControlFlow::Poll);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else if let Some(deadline) = self.zoom_debounce_deadline {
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
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let initial_pdf = std::env::args_os().nth(1).map(PathBuf::from);
    let event_loop = EventLoop::new().context("failed to create winit event loop")?;
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = BookApp::new(initial_pdf);
    event_loop.run_app(&mut app).context("event loop error")?;
    Ok(())
}

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

#[cfg(feature = "demo-capture")]
mod demo;
mod gesture;
mod hud;
mod mesh;
mod ocr_worker;
mod overlay;
mod raycast;
mod renderer;
mod settings;
mod textures;
#[cfg(target_os = "linux")]
mod wayland_pinch;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use book_core::{
    AppConfig, Bookmark, HighlightAction, HighlightColor, HighlightUndoStack, OcrCapabilities,
    PageCache, PageTextLayer, PendingSwitch, ReaderStore, ReadingProgress, RecentBook, SearchMatch,
    TextHighlight, TextPos, TextRect, TextSource, default_config_path, detect_ocr_capabilities,
    hit_test_highlight,
};
use gesture::{GestureAction, SwipeDirection, TouchpadGesture};
use glam::Vec2;
use hud::{
    ActiveOverlay, CursorMode, HighlightPopover, HudAction, HudState, build_hud, configure_fonts,
    configure_theme,
};
use ocr_worker::{OcrJob, OcrWorker};
use overlay::{OverlayVertex, push_rect_quad};
use raycast::{
    ForeEdgeHit, PageHit, PageSide, project_page_uv, raycast_book_page, raycast_fore_edge,
};
use renderer::{BookFrame, BookRenderer, RenderOutcome};
use settings::{CameraState, ReadingSettings};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, Modifiers, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Icon, Window, WindowId};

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

struct ReaderState {
    cache: PageCache,
    spread_index: usize,
    bookmarks: Vec<Bookmark>,
    highlights_by_page: HashMap<usize, Vec<TextHighlight>>,
    undo_stack: HighlightUndoStack,
    ink_highlights_dirty: bool,
    search_matches: Vec<SearchMatch>,
    active_search_idx: Option<usize>,
    search_in_flight: bool,
    search_highlights_dirty: bool,
    turn: Option<TurnState>,
}

impl ReaderState {
    fn new(
        cache: PageCache,
        progress: ReadingProgress,
        bookmarks: Vec<Bookmark>,
        highlights: Vec<TextHighlight>,
    ) -> Self {
        let clamped_spread = cache.layout().clamp_spread(progress.spread_index);
        let mut highlights_by_page: HashMap<usize, Vec<TextHighlight>> = HashMap::new();
        for hl in highlights {
            highlights_by_page
                .entry(hl.page_index)
                .or_default()
                .push(hl);
        }
        Self {
            cache,
            spread_index: clamped_spread,
            bookmarks,
            highlights_by_page,
            undo_stack: HighlightUndoStack::new(),
            ink_highlights_dirty: true,
            search_matches: Vec::new(),
            active_search_idx: None,
            search_in_flight: false,
            search_highlights_dirty: false,
            turn: None,
        }
    }

    /// Match the exact `(left, right, turn_front, turn_back)` page indices drawn by `build_frame`.
    fn rendered_page_indices(
        &self,
    ) -> (Option<usize>, Option<usize>, Option<usize>, Option<usize>) {
        let layout = self.cache.layout();
        let (curr_left, curr_right) = layout.pages_for_spread(self.spread_index);
        match self.turn {
            None => (curr_left, curr_right, None, None),
            Some(turn) => {
                let (target_left, target_right) = layout.pages_for_spread(turn.target_spread);
                match turn.direction {
                    TurnDirection::Forward => (curr_left, target_right, curr_right, target_left),
                    TurnDirection::Backward => (target_left, curr_right, target_right, curr_left),
                }
            }
        }
    }

    fn insert_highlight_mem(&mut self, hl: TextHighlight) {
        let list = self.highlights_by_page.entry(hl.page_index).or_default();
        list.push(hl);
        list.sort_by_key(|h| h.id);
        self.ink_highlights_dirty = true;
    }

    fn remove_highlight_mem(&mut self, id: i64) -> Option<TextHighlight> {
        let mut found = None;
        let mut empty_page = None;
        for (&page_idx, list) in self.highlights_by_page.iter_mut() {
            if let Some(pos) = list.iter().position(|h| h.id == id) {
                found = Some(list.remove(pos));
                if list.is_empty() {
                    empty_page = Some(page_idx);
                }
                break;
            }
        }
        if let Some(page_idx) = empty_page {
            self.highlights_by_page.remove(&page_idx);
        }
        if found.is_some() {
            self.ink_highlights_dirty = true;
        }
        found
    }

    fn recolor_highlight_mem(&mut self, id: i64, color: HighlightColor) -> Option<HighlightColor> {
        for list in self.highlights_by_page.values_mut() {
            if let Some(hl) = list.iter_mut().find(|h| h.id == id) {
                let prev = hl.color;
                hl.color = color;
                self.ink_highlights_dirty = true;
                return Some(prev);
            }
        }
        None
    }

    fn find_highlight(&self, id: i64) -> Option<&TextHighlight> {
        self.highlights_by_page
            .values()
            .flat_map(|v| v.iter())
            .find(|h| h.id == id)
    }

    fn current_pages(&self) -> (Option<usize>, Option<usize>) {
        self.cache.layout().pages_for_spread(self.spread_index)
    }

    fn primary_page(&self) -> Option<usize> {
        let (left, right) = self.current_pages();
        left.or(right)
    }

    fn spread_bookmark(&self) -> Option<&Bookmark> {
        let (left, right) = self.current_pages();
        self.bookmarks
            .iter()
            .find(|b| Some(b.page_index) == left || Some(b.page_index) == right)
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
        if self.turn.is_some() || !self.can_turn_forward() {
            return false;
        }
        self.turn = Some(TurnState::start_key_turn(
            TurnDirection::Forward,
            self.spread_index + 1,
        ));
        self.ink_highlights_dirty = true;
        true
    }

    fn start_turn_backward(&mut self) -> bool {
        if self.turn.is_some() || !self.can_turn_backward() {
            return false;
        }
        self.turn = Some(TurnState::start_key_turn(
            TurnDirection::Backward,
            self.spread_index - 1,
        ));
        self.ink_highlights_dirty = true;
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
            (Some(l), Some(r)) => format!("pp. {}–{} / {}", l + 1, r + 1, meta.page_count),
            (None, Some(r)) => format!("p. {} / {}", r + 1, meta.page_count),
            (Some(l), None) => format!("p. {} / {}", l + 1, meta.page_count),
            (None, None) => "empty".to_string(),
        }
    }

    fn build_frame(&self, settings: ReadingSettings, camera: CameraState) -> BookFrame {
        let layout = self.cache.layout();
        let (curr_left, curr_right) = layout.pages_for_spread(self.spread_index);
        let base_left_pages = match curr_left {
            Some(l) => (l + 1) as f32,
            None => 0.0,
        };

        let (left_page, right_page, turning_page, left_stack_pages) = match self.turn {
            None => (curr_left, curr_right, None, base_left_pages),
            Some(turn) => {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PageTextPos {
    page_index: usize,
    pos: TextPos,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextSelection {
    anchor: PageTextPos,
    focus: PageTextPos,
}

struct PendingOpen {
    path: PathBuf,
    start_page: Option<usize>,
    pending: PendingSwitch,
}

struct BookApp {
    initial_pdf: Option<PathBuf>,
    initial_page: Option<usize>,
    // Field order matters: `wayland_pinch` borrows `window`'s `wl_display*` and must drop first.
    #[cfg(target_os = "linux")]
    wayland_pinch: Option<wayland_pinch::WaylandPinchListener>,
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
    pending_open: Option<PendingOpen>,
    awaiting_first_spread: Option<Instant>,
    settings: ReadingSettings,
    camera: CameraState,
    gesture: TouchpadGesture,
    active_dpi_tier: u32,
    zoom_debounce_deadline: Option<Instant>,
    bookplate_debounce_deadline: Option<Instant>,
    search_debounce_deadline: Option<Instant>,
    last_frame_time: Instant,
    modifiers: Modifiers,
    cursor_pos: (f64, f64),
    fore_edge_hover: Option<ForeEdgeHit>,
    drag_start_x: f64,
    panning: bool,
    cursor_mode: CursorMode,
    text_selection: Option<TextSelection>,
    selecting: bool,
    selection_drag_moved: bool,
    selection_drag_origin: (f64, f64),
    selection_dirty: bool,
    copy_pill_pos: Option<egui::Pos2>,
    highlight_popover: Option<HighlightPopover>,
    hand_click_origin: Option<(f64, f64)>,
    hand_click_moved: bool,
    last_click: Option<(Instant, (f64, f64), u8)>,
    has_cursor_pos: bool,
    applied_cursor: Option<CursorIcon>,
    force_cursor_sync: bool,
    clipboard: Option<arboard::Clipboard>,
    ocr_caps: Option<OcrCapabilities>,
    ocr_caps_probed: bool,
    ocr_generation: Arc<AtomicU64>,
    ocr_worker: OcrWorker,
    ocr_in_flight: HashSet<usize>,
    ocr_failed_pages: HashSet<(usize, String)>,
    ocr_notice_shown_for: Option<String>,
    ocr_lang_draft: String,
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
        if !cfg_existed
            && let Some(s) = store.as_ref()
            && let Ok(Some(val)) = s.get_setting("invert_touchpad_swipe")
        {
            app_config.invert_touchpad_swipe = val == "1" || val.eq_ignore_ascii_case("true");
        }
        let settings = ReadingSettings {
            mood: app_config.reading_mood,
            invert_touchpad_swipe: app_config.invert_touchpad_swipe,
        };
        let recent_books = store
            .as_ref()
            .and_then(|s| s.list_recent_books(10).ok())
            .unwrap_or_default();
        let egui_ctx = egui::Context::default();
        configure_fonts(&egui_ctx);
        configure_theme(&egui_ctx);
        let ocr_generation = Arc::new(AtomicU64::new(0));
        let ocr_worker = OcrWorker::new(Arc::clone(&ocr_generation));
        let ocr_lang_draft = app_config.ocr_languages.clone().unwrap_or_default();

        Self {
            initial_pdf,
            initial_page,
            #[cfg(target_os = "linux")]
            wayland_pinch: None,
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
            pending_open: None,
            awaiting_first_spread: None,
            settings,
            camera: CameraState::default(),
            gesture: TouchpadGesture::new(),
            active_dpi_tier: 1600,
            zoom_debounce_deadline: None,
            bookplate_debounce_deadline: None,
            search_debounce_deadline: None,
            last_frame_time: Instant::now(),
            modifiers: Modifiers::default(),
            cursor_pos: (0.0, 0.0),
            fore_edge_hover: None,
            drag_start_x: 0.0,
            panning: false,
            cursor_mode: CursorMode::Hand,
            text_selection: None,
            selecting: false,
            selection_drag_moved: false,
            selection_drag_origin: (0.0, 0.0),
            selection_dirty: false,
            copy_pill_pos: None,
            highlight_popover: None,
            hand_click_origin: None,
            hand_click_moved: false,
            last_click: None,
            has_cursor_pos: false,
            applied_cursor: None,
            force_cursor_sync: true,
            clipboard: arboard::Clipboard::new().ok(),
            ocr_caps: None,
            ocr_caps_probed: false,
            ocr_generation,
            ocr_worker,
            ocr_in_flight: HashSet::new(),
            ocr_failed_pages: HashSet::new(),
            ocr_notice_shown_for: None,
            ocr_lang_draft,
        }
    }

    fn open_pdf(&mut self, path: PathBuf, start_page: Option<usize>) {
        // When a book is already open, switch asynchronously on the existing single PDFium
        // worker thread so the UI never freezes and displays a smooth rotating loader pill.
        if let Some(reader) = self.reader.as_ref() {
            match reader.cache.begin_switch_pdf(path.clone()) {
                Ok(pending) => {
                    let display_name = path
                        .file_stem()
                        .and_then(|n| n.to_str())
                        .unwrap_or("PDF")
                        .to_string();
                    self.pending_open = Some(PendingOpen {
                        path,
                        start_page,
                        pending,
                    });
                    self.awaiting_first_spread = None;
                    self.hud.loading_label = Some(display_name);
                    self.hud.close_overlay(hud::ActiveOverlay::Recent);
                    self.hud.close_find();
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                Err(err) => {
                    log::error!("failed to queue PDF switch '{}': {err}", path.display());
                    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("PDF");
                    self.hud
                        .set_status(format!("Could not open {name}"), Instant::now());
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            return;
        }

        match PageCache::open_pdf(path.clone(), 28) {
            Ok(cache) => self.finalize_opened_book(cache, path, start_page),
            Err(err) => {
                log::error!("failed to open PDF '{}': {err}", path.display());
                let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("PDF");
                self.hud
                    .set_status(format!("Could not open {name}"), Instant::now());
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
        }
    }

    fn poll_pending_open(&mut self) {
        let result = self
            .pending_open
            .as_ref()
            .and_then(|p| p.pending.try_recv());
        let Some(res) = result else {
            return;
        };
        let Some(req) = self.pending_open.take() else {
            return;
        };

        match res {
            Ok(metadata) => {
                if let Some(mut existing) = self.reader.take() {
                    existing.cache.finish_switch_pdf(metadata);
                    self.awaiting_first_spread = Some(Instant::now());
                    self.finalize_opened_book(existing.cache, req.path, req.start_page);
                }
            }
            Err(err) => {
                log::error!("failed to open PDF '{}': {err}", req.path.display());
                self.hud.loading_label = None;
                self.awaiting_first_spread = None;
                let name = req
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("PDF");
                self.hud
                    .set_status(format!("Could not open {name}"), Instant::now());
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
        }
    }

    fn finalize_opened_book(&mut self, cache: PageCache, path: PathBuf, start_page: Option<usize>) {
        let sha = cache.metadata().sha256.clone();
        let (mut progress, bookmarks, highlights) = if let Some(store) = self.store.as_ref() {
            let p = store.load_progress(&sha).unwrap_or_default();
            let b = store.list_bookmarks(&sha).unwrap_or_default();
            let h = store.list_highlights_for_book(&sha).unwrap_or_default();
            (p, b, h)
        } else {
            (ReadingProgress::default(), Vec::new(), Vec::new())
        };
        if let Some(target_page) = start_page {
            let clamped_page = target_page.min(cache.metadata().page_count.saturating_sub(1));
            progress.spread_index = cache.layout().spread_for_page(clamped_page);
        }
        log::info!(
            "opened '{}' ({} pages, sha256={}, restored spread={}, bookmarks={}, highlights={})",
            path.display(),
            cache.metadata().page_count,
            &sha[..12.min(sha.len())],
            progress.spread_index,
            bookmarks.len(),
            highlights.len(),
        );
        let title_for_bookplate = cache
            .metadata()
            .title
            .as_deref()
            .or_else(|| path.file_stem().and_then(|n| n.to_str()))
            .unwrap_or("Personal Library")
            .to_string();
        let mut reader = ReaderState::new(cache, progress, bookmarks, highlights);
        let last_page = reader.primary_page().unwrap_or(0);
        let page_count = reader.cache.metadata().page_count;
        if let Some(store) = self.store.as_ref() {
            let _ =
                store.record_recent_book(&path, &sha, &title_for_bookplate, last_page, page_count);
            if let Ok(list) = store.list_recent_books(10) {
                self.recent_books = list;
            }
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.clear_pages();
            renderer.clear_search_highlights();
            let plate = textures::BookplateData {
                heading: &self.app_config.bookplate_heading,
                subheading: &self.app_config.bookplate_subheading,
                book_title: Some(&title_for_bookplate),
                show_book_title: self.app_config.ex_libris_show_book_title,
            };
            renderer.set_bookplate(&plate);
        }
        self.bookplate_debounce_deadline = None;
        self.search_debounce_deadline = None;
        self.hovered_drop_file = None;
        self.highlight_popover = None;
        self.clear_text_selection();
        self.hud.close_find();
        self.hud.close_overlay(hud::ActiveOverlay::Recent);
        self.hud.note_pointer_activity(Instant::now());
        reader.turn = None;
        self.reader = Some(reader);
        self.ocr_failed_pages.clear();
        self.bump_ocr_generation();
        self.camera.reset();
        self.request_current_spread();
        if self.cursor_mode.uses_text_layer() {
            self.request_visible_text_layers();
            self.maybe_start_ocr_for_visible_spread();
        }
        self.persist_progress();
        self.update_title();
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn persist_progress(&self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_ref()) else {
            return;
        };
        let sha = &reader.cache.metadata().sha256;
        let prog = ReadingProgress {
            spread_index: reader.spread_index,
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

    fn toggle_current_bookmark(&mut self) {
        let existing_id = self
            .reader
            .as_ref()
            .and_then(|r| r.spread_bookmark().map(|b| b.id));
        if let Some(id) = existing_id {
            self.remove_bookmark(id);
            return;
        }
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_ref()) else {
            return;
        };
        if let Some(page_idx) = reader.primary_page() {
            let sha = &reader.cache.metadata().sha256;
            if let Err(err) = store.add_bookmark(sha, page_idx, "") {
                log::warn!("failed to add bookmark: {err}");
            }
            self.reload_bookmarks();
        }
    }

    fn update_bookmark_label(&mut self, id: i64, label: &str) {
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.update_bookmark_label(id, label)
        {
            log::warn!("failed to update bookmark label: {err}");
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

    fn save_app_config(&self) {
        if let Err(err) = self.app_config.save_default() {
            log::warn!("failed to save Bifolia config: {err}");
        }
    }

    fn cycle_reading_mood(&mut self) {
        self.settings.mood = self.settings.mood.next();
        self.app_config.reading_mood = self.settings.mood;
        self.save_app_config();
        if let Some(reader) = self.reader.as_mut() {
            reader.ink_highlights_dirty = true;
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn flush_search_highlights(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return;
        };
        if !reader.search_highlights_dirty {
            return;
        }
        reader.search_highlights_dirty = false;
        renderer.clear_search_highlights();

        if reader.search_matches.is_empty() {
            return;
        }

        let mut per_page: HashMap<usize, Vec<OverlayVertex>> = HashMap::new();
        for (i, m) in reader.search_matches.iter().enumerate() {
            let is_active = reader.active_search_idx == Some(i);
            let color = if is_active {
                [0.98, 0.72, 0.22, 0.88]
            } else {
                [0.98, 0.88, 0.56, 0.62]
            };
            let buf = per_page.entry(m.page_index).or_default();
            for &rect in &m.rects {
                push_rect_quad(buf, rect, color);
            }
        }
        for (page_idx, verts) in per_page {
            renderer.update_page_search_highlights(page_idx, &verts);
        }
    }

    fn schedule_search(&mut self) {
        self.search_debounce_deadline = Some(Instant::now() + Duration::from_millis(120));
    }

    fn poll_search_debounce(&mut self, now: Instant) {
        if let Some(deadline) = self.search_debounce_deadline
            && now >= deadline
        {
            self.search_debounce_deadline = None;
            let query = self.hud.search_query.clone();
            let mut ocr_map: HashMap<usize, Arc<PageTextLayer>> = HashMap::new();
            if !query.trim().is_empty()
                && let Some(sha) = self
                    .reader
                    .as_ref()
                    .map(|r| r.cache.metadata().sha256.clone())
                && let Some(lang) = self.resolve_ocr_lang_for_cache()
                && let Some(store) = self.store.as_ref()
                && let Ok(layers) = store.list_ocr_pages_for_book(&sha, &lang)
            {
                for layer in layers {
                    ocr_map.insert(layer.page_index, Arc::new(layer));
                }
            }
            if let Some(reader) = self.reader.as_mut() {
                reader.cache.request_search_with_ocr(&query, ocr_map);
                reader.search_in_flight = !query.trim().is_empty();
                if !reader.search_in_flight {
                    reader.search_matches.clear();
                    reader.active_search_idx = None;
                    reader.search_highlights_dirty = true;
                }
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn step_search(&mut self, delta: isize) {
        let target_page = if let Some(reader) = self.reader.as_mut() {
            if reader.search_matches.is_empty() {
                None
            } else {
                let len = reader.search_matches.len();
                let next_idx = match reader.active_search_idx {
                    Some(cur) => ((cur as isize + delta).rem_euclid(len as isize)) as usize,
                    None => {
                        if delta >= 0 {
                            0
                        } else {
                            len - 1
                        }
                    }
                };
                reader.active_search_idx = Some(next_idx);
                reader.search_highlights_dirty = true;
                Some(reader.search_matches[next_idx].page_index)
            }
        } else {
            None
        };

        if let Some(page) = target_page {
            self.jump_to_page(page);
        }
    }

    fn clear_search(&mut self) {
        self.search_debounce_deadline = None;
        if let Some(reader) = self.reader.as_mut() {
            reader.search_matches.clear();
            reader.active_search_idx = None;
            reader.search_in_flight = false;
            reader.search_highlights_dirty = true;
        }
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.clear_search_highlights();
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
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
                if let Some(reader) = self.reader.as_mut() {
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

    fn set_cursor_mode(&mut self, mode: CursorMode) {
        let prev = self.cursor_mode;
        if prev == mode {
            return;
        }
        self.cursor_mode = mode;
        self.selecting = false;
        self.selection_drag_moved = false;
        self.hand_click_origin = None;
        self.hand_click_moved = false;
        self.highlight_popover = None;
        self.last_click = None;
        self.force_cursor_sync = true;
        self.clear_text_selection();
        if let Some(reader) = self.reader.as_mut() {
            reader.ink_highlights_dirty = true;
        }
        if mode.uses_text_layer() {
            self.fore_edge_hover = None;
            // Preserve in-flight OCR when switching between Select and Highlight.
            self.request_visible_text_layers();
            self.maybe_start_ocr_for_visible_spread();
        } else {
            self.bump_ocr_generation();
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn ensure_ocr_caps(&mut self) {
        if self.ocr_caps_probed {
            return;
        }
        self.ocr_caps_probed = true;
        self.ocr_caps = detect_ocr_capabilities().cloned();
        if self.ocr_lang_draft.trim().is_empty() {
            self.ocr_lang_draft = self
                .ocr_caps
                .as_ref()
                .map(OcrCapabilities::default_lang_string)
                .unwrap_or_else(|| "eng".to_string());
        }
    }

    fn ocr_status_text(&self) -> String {
        if !self.ocr_caps_probed {
            return "Checking Tesseract...".to_string();
        }
        match self.ocr_caps.as_ref() {
            Some(caps) if caps.installed_langs.is_empty() => {
                "Tesseract found (no language packs)".to_string()
            }
            Some(caps) => format!("Tesseract ready ({})", caps.installed_langs.join(", ")),
            None => "Tesseract not found in PATH".to_string(),
        }
    }

    fn resolve_ocr_lang_for_cache(&mut self) -> Option<String> {
        if let Some(raw) = self.app_config.ocr_languages.as_deref() {
            let parts: Vec<&str> = raw
                .split('+')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                return Some(parts.join("+"));
            }
        }
        self.ensure_ocr_caps();
        self.ocr_caps.as_ref()?.resolve_lang(None).ok()
    }

    fn bump_ocr_generation(&mut self) {
        let next = self.ocr_generation.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(reader) = self.reader.as_ref() {
            reader.cache.sync_ocr_generation(next);
        }
        self.ocr_in_flight.clear();
    }

    fn show_ocr_notice_once(&mut self, message: &str) {
        if self.ocr_notice_shown_for.as_deref() == Some(message) {
            return;
        }
        self.ocr_notice_shown_for = Some(message.to_string());
        self.hud.set_status(message.to_string(), Instant::now());
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn apply_ocr_languages(&mut self, raw: String) {
        let normalized = raw
            .split('+')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("+");
        self.app_config.ocr_languages = (!normalized.is_empty()).then_some(normalized.clone());
        self.save_app_config();

        self.ensure_ocr_caps();
        if normalized.is_empty() {
            self.ocr_lang_draft = self
                .ocr_caps
                .as_ref()
                .map(OcrCapabilities::default_lang_string)
                .unwrap_or_else(|| "eng".to_string());
        } else {
            self.ocr_lang_draft = normalized;
        }

        self.ocr_failed_pages.clear();
        self.ocr_notice_shown_for = None;
        self.bump_ocr_generation();
        if let Some(reader) = self.reader.as_mut() {
            reader.cache.invalidate_ocr_layers();
        }
        self.clear_text_selection();

        if let Some(caps) = self.ocr_caps.as_ref() {
            if let Err(err) = caps.resolve_lang(self.app_config.ocr_languages.as_deref()) {
                self.show_ocr_notice_once(&err);
            }
        } else {
            self.show_ocr_notice_once("Tesseract not found — OCR unavailable");
        }

        if self.cursor_mode.uses_text_layer() {
            self.request_visible_text_layers();
            self.maybe_start_ocr_for_visible_spread();
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    /// Load cached SQLite OCR layers for visible scanned pages without spawning Tesseract.
    fn hydrate_visible_cached_ocr(&mut self) {
        let (Some(store), Some(reader)) = (self.store.as_ref(), self.reader.as_mut()) else {
            return;
        };
        let (left, right) = reader.current_pages();
        let sha = reader.cache.metadata().sha256.clone();
        let pages: Vec<usize> = [left, right]
            .into_iter()
            .flatten()
            .filter(|&idx| {
                reader
                    .cache
                    .get_text_layer(idx)
                    .is_some_and(|l| l.source == TextSource::Native && !l.has_usable_text())
            })
            .collect();
        if pages.is_empty() {
            return;
        }
        let lang = if let Some(raw) = self.app_config.ocr_languages.as_deref() {
            let parts: Vec<&str> = raw
                .split('+')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if parts.is_empty() {
                self.ocr_caps
                    .as_ref()
                    .and_then(|c| c.resolve_lang(None).ok())
            } else {
                Some(parts.join("+"))
            }
        } else {
            self.ocr_caps
                .as_ref()
                .and_then(|c| c.resolve_lang(None).ok())
        };
        let Some(lang) = lang else {
            return;
        };
        let mut hydrated = false;
        for page_idx in pages {
            if let Ok(Some(layer)) = store.get_ocr_page(&sha, page_idx, &lang) {
                reader.cache.insert_text_layer(page_idx, Arc::new(layer));
                hydrated = true;
            }
        }
        if hydrated {
            self.selection_dirty = true;
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    /// Strictly open-spread OCR trigger: runs only for visible spread pages when `Select`
    /// or `Highlight` mode is active, native extraction finished with `< 10` non-whitespace
    /// chars, and SQLite misses.
    fn maybe_start_ocr_for_visible_spread(&mut self) {
        if !self.cursor_mode.uses_text_layer() {
            return;
        }
        let (pages, sha) = {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let (left, right) = reader.current_pages();
            let sha = reader.cache.metadata().sha256.clone();
            let needing: Vec<usize> = [left, right]
                .into_iter()
                .flatten()
                .filter(|&idx| {
                    reader
                        .cache
                        .get_text_layer(idx)
                        .is_some_and(|l| l.source == TextSource::Native && !l.has_usable_text())
                })
                .collect();
            (needing, sha)
        };
        if pages.is_empty() {
            return;
        }

        self.ensure_ocr_caps();
        let lang = match self.ocr_caps.as_ref() {
            Some(caps) => match caps.resolve_lang(self.app_config.ocr_languages.as_deref()) {
                Ok(l) => l,
                Err(msg) => {
                    self.show_ocr_notice_once(&msg);
                    return;
                }
            },
            None => {
                self.show_ocr_notice_once("Tesseract not found — OCR unavailable");
                return;
            }
        };

        let cur_gen = self.ocr_generation.load(Ordering::Relaxed);
        let mut hydrated_any = false;
        for page_idx in pages {
            if let Some(store) = self.store.as_ref()
                && let Ok(Some(cached)) = store.get_ocr_page(&sha, page_idx, &lang)
            {
                if let Some(reader) = self.reader.as_mut() {
                    reader.cache.insert_text_layer(page_idx, Arc::new(cached));
                }
                hydrated_any = true;
                continue;
            }
            if self.ocr_in_flight.contains(&page_idx)
                || self.ocr_failed_pages.contains(&(page_idx, lang.clone()))
            {
                continue;
            }
            if let Some(reader) = self.reader.as_mut() {
                self.ocr_in_flight.insert(page_idx);
                reader.cache.request_ocr_render(page_idx, cur_gen);
            }
        }
        if hydrated_any {
            self.selection_dirty = true;
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn poll_ocr_events(&mut self) {
        let cur_gen = self.ocr_generation.load(Ordering::Relaxed);
        let (images, book_hash) = match self.reader.as_mut() {
            Some(r) => (r.cache.take_ocr_images(), r.cache.metadata().sha256.clone()),
            None => return,
        };

        for img in images {
            if img.generation != cur_gen {
                continue;
            }
            match img.result {
                Ok((png_bytes, img_w, img_h)) => {
                    self.ensure_ocr_caps();
                    let Some(caps) = self.ocr_caps.clone() else {
                        self.ocr_in_flight.remove(&img.page_index);
                        self.show_ocr_notice_once("Tesseract not found — OCR unavailable");
                        continue;
                    };
                    let lang = match caps.resolve_lang(self.app_config.ocr_languages.as_deref()) {
                        Ok(l) => l,
                        Err(msg) => {
                            self.ocr_in_flight.remove(&img.page_index);
                            self.show_ocr_notice_once(&msg);
                            continue;
                        }
                    };
                    self.ocr_worker.submit(OcrJob {
                        book_hash: book_hash.clone(),
                        page_index: img.page_index,
                        lang,
                        binary_path: caps.binary_path,
                        png_bytes,
                        img_w,
                        img_h,
                        generation: img.generation,
                    });
                }
                Err(err) => {
                    self.ocr_in_flight.remove(&img.page_index);
                    log::warn!(
                        "failed to render grayscale OCR image for page {}: {err}",
                        img.page_index
                    );
                }
            }
        }

        let results = self.ocr_worker.drain_results();
        for res in results {
            if res.book_hash != book_hash || res.generation != cur_gen {
                continue;
            }
            self.ocr_in_flight.remove(&res.page_index);
            match res.result {
                Ok(Some(layer)) => {
                    if let Some(store) = self.store.as_ref()
                        && let Err(err) =
                            store.save_ocr_page(&res.book_hash, res.page_index, &res.lang, &layer)
                    {
                        log::warn!(
                            "failed to save OCR page {} to SQLite cache: {err}",
                            res.page_index
                        );
                    }
                    if let Some(reader) = self.reader.as_mut() {
                        reader
                            .cache
                            .insert_text_layer(res.page_index, Arc::new(layer));
                    }
                    self.selection_dirty = true;
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                Ok(None) => {
                    // Cancelled cleanly by generation advance.
                }
                Err(err) => {
                    log::warn!("OCR failed on page {}: {err}", res.page_index);
                    self.ocr_failed_pages.insert((res.page_index, res.lang));
                    self.show_ocr_notice_once(&err);
                }
            }
        }
    }

    fn request_visible_text_layers(&mut self) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let (left, right) = reader.current_pages();
        if let Some(l) = left {
            reader.cache.request_text_layer(l);
        }
        if let Some(r) = right {
            reader.cache.request_text_layer(r);
        }
    }

    fn clear_text_selection(&mut self) {
        self.text_selection = None;
        self.selecting = false;
        self.selection_drag_moved = false;
        self.copy_pill_pos = None;
        self.selection_dirty = true;
    }

    fn selection_spans_per_page(&mut self) -> Vec<(usize, Vec<TextRect>, String)> {
        let Some(sel) = self.text_selection else {
            return Vec::new();
        };
        if self.selecting && !self.selection_drag_moved {
            return Vec::new();
        }
        let Some(reader) = self.reader.as_mut() else {
            return Vec::new();
        };
        let (first, last) = if sel.anchor.page_index <= sel.focus.page_index {
            (sel.anchor, sel.focus)
        } else {
            (sel.focus, sel.anchor)
        };

        let mut spans = Vec::new();
        if first.page_index == last.page_index {
            if let Some(layer) = reader.cache.get_text_layer(first.page_index) {
                let rects = layer.range_rects(first.pos, last.pos);
                let quote = layer.extract_text(first.pos, last.pos);
                if !rects.is_empty() && !quote.trim().is_empty() {
                    spans.push((first.page_index, rects, quote));
                }
            }
        } else {
            if let Some(layer1) = reader.cache.get_text_layer(first.page_index)
                && let Some(page_end) = layer1.last_pos()
            {
                let rects = layer1.range_rects(first.pos, page_end);
                let quote = layer1.extract_text(first.pos, page_end);
                if !rects.is_empty() && !quote.trim().is_empty() {
                    spans.push((first.page_index, rects, quote));
                }
            }
            if let Some(layer2) = reader.cache.get_text_layer(last.page_index)
                && let Some(page_start) = layer2.first_pos()
            {
                let rects = layer2.range_rects(page_start, last.pos);
                let quote = layer2.extract_text(page_start, last.pos);
                if !rects.is_empty() && !quote.trim().is_empty() {
                    spans.push((last.page_index, rects, quote));
                }
            }
        }
        spans
    }

    fn flush_ink_highlights(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return;
        };
        let preview_active = self.cursor_mode == CursorMode::Highlight
            && self.selecting
            && self.selection_drag_moved
            && self.text_selection.is_some();
        if !reader.ink_highlights_dirty && !preview_active {
            return;
        }
        reader.ink_highlights_dirty = false;

        let (left_idx, right_idx, turn_f_idx, turn_b_idx) = reader.rendered_page_indices();
        let mut left_preview_rects: Vec<TextRect> = Vec::new();
        let mut right_preview_rects: Vec<TextRect> = Vec::new();

        if preview_active && let Some(sel) = self.text_selection {
            let (first, last) = if sel.anchor.page_index <= sel.focus.page_index {
                (sel.anchor, sel.focus)
            } else {
                (sel.focus, sel.anchor)
            };
            if first.page_index == last.page_index {
                if let Some(layer) = reader.cache.get_text_layer(first.page_index) {
                    let rects = layer.range_rects(first.pos, last.pos);
                    if left_idx == Some(first.page_index) {
                        left_preview_rects = rects;
                    } else if right_idx == Some(first.page_index) {
                        right_preview_rects = rects;
                    }
                }
            } else {
                if let Some(l_idx) = left_idx
                    && l_idx == first.page_index
                    && let Some(layer) = reader.cache.get_text_layer(l_idx)
                    && let Some(end) = layer.last_pos()
                {
                    left_preview_rects = layer.range_rects(first.pos, end);
                }
                if let Some(r_idx) = right_idx
                    && r_idx == last.page_index
                    && let Some(layer) = reader.cache.get_text_layer(r_idx)
                    && let Some(start) = layer.first_pos()
                {
                    right_preview_rects = layer.range_rects(start, last.pos);
                }
            }
        }

        let color = self.app_config.highlight_color;
        let left_preview =
            (!left_preview_rects.is_empty()).then_some((color, left_preview_rects.as_slice()));
        let right_preview =
            (!right_preview_rects.is_empty()).then_some((color, right_preview_rects.as_slice()));

        let empty: &[TextHighlight] = &[];
        let left_committed = left_idx
            .and_then(|i| reader.highlights_by_page.get(&i))
            .map(Vec::as_slice)
            .unwrap_or(empty);
        let right_committed = right_idx
            .and_then(|i| reader.highlights_by_page.get(&i))
            .map(Vec::as_slice)
            .unwrap_or(empty);
        let turn_f_committed = turn_f_idx
            .and_then(|i| reader.highlights_by_page.get(&i))
            .map(Vec::as_slice)
            .unwrap_or(empty);
        let turn_b_committed = turn_b_idx
            .and_then(|i| reader.highlights_by_page.get(&i))
            .map(Vec::as_slice)
            .unwrap_or(empty);

        renderer.set_ink_highlights(
            self.settings.mood,
            left_committed,
            left_preview,
            right_committed,
            right_preview,
            turn_f_committed,
            turn_b_committed,
        );
    }

    fn commit_active_selection_as_highlight(&mut self) -> bool {
        let spans = self.selection_spans_per_page();
        if spans.is_empty() {
            return false;
        }
        let color = self.app_config.highlight_color;
        let Some(book_hash) = self
            .reader
            .as_ref()
            .map(|r| r.cache.metadata().sha256.clone())
        else {
            return false;
        };

        let mut created = Vec::with_capacity(spans.len());
        for (page_index, rects, quote_text) in spans {
            let saved = if let Some(store) = self.store.as_ref() {
                match store.add_highlight(&book_hash, page_index, color, &rects, &quote_text) {
                    Ok(hl) => Some(hl),
                    Err(err) => {
                        log::warn!("failed to save highlight to SQLite: {err}");
                        None
                    }
                }
            } else {
                None
            };
            if let Some(hl) = saved {
                if let Some(reader) = self.reader.as_mut() {
                    reader.insert_highlight_mem(hl.clone());
                }
                created.push(hl);
            }
        }

        if !created.is_empty() {
            if let Some(reader) = self.reader.as_mut() {
                reader.undo_stack.push(HighlightAction::Create(created));
            }
            self.highlight_popover = None;
            self.clear_text_selection();
            self.hud
                .set_status_for("Highlighted", Duration::from_millis(1400), Instant::now());
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return true;
        }
        false
    }

    fn try_open_highlight_popover_at(&mut self, x: f64, y: f64) -> bool {
        let Some(hit) = self.raycast_page_cursor(x, y) else {
            return false;
        };
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0)
            .max(0.5);
        let found = self
            .reader
            .as_ref()
            .and_then(|r| r.highlights_by_page.get(&hit.page_index))
            .and_then(|list| hit_test_highlight(list, hit.u, hit.v))
            .map(|hl| HighlightPopover {
                highlight_id: hl.id,
                page_index: hl.page_index,
                color: hl.color,
                pos: egui::pos2(x as f32 / scale, y as f32 / scale),
                quote_text: hl.quote_text.clone(),
            });
        if let Some(pop) = found {
            self.clear_text_selection();
            self.highlight_popover = Some(pop);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            true
        } else {
            false
        }
    }

    fn recolor_highlight(&mut self, id: i64, color: HighlightColor) {
        let Some(prev) = self
            .reader
            .as_mut()
            .and_then(|r| r.recolor_highlight_mem(id, color))
        else {
            return;
        };
        if prev == color {
            return;
        }
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.update_highlight_color(id, color)
        {
            log::warn!("failed to update highlight color: {err}");
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.undo_stack.push(HighlightAction::Recolor {
                id,
                before: prev,
                after: color,
            });
        }
        if let Some(pop) = self.highlight_popover.as_mut()
            && pop.highlight_id == id
        {
            pop.color = color;
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn copy_highlight(&mut self, id: i64) {
        let quote = self
            .reader
            .as_ref()
            .and_then(|r| r.find_highlight(id))
            .map(|h| h.quote_text.clone())
            .or_else(|| {
                self.highlight_popover
                    .as_ref()
                    .filter(|p| p.highlight_id == id)
                    .map(|p| p.quote_text.clone())
            });
        let Some(text) = quote else {
            return;
        };
        self.copy_text_to_clipboard(text);
        self.highlight_popover = None;
    }

    fn delete_highlight(&mut self, id: i64) {
        let Some(removed) = self
            .reader
            .as_mut()
            .and_then(|r| r.remove_highlight_mem(id))
        else {
            return;
        };
        if let Some(store) = self.store.as_ref()
            && let Err(err) = store.delete_highlight(id)
        {
            log::warn!("failed to delete highlight: {err}");
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.undo_stack.push(HighlightAction::Delete(removed));
        }
        self.highlight_popover = None;
        self.hud
            .set_status_for("Deleted", Duration::from_millis(1400), Instant::now());
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn undo_highlight(&mut self) {
        let Some(action) = self.reader.as_mut().and_then(|r| r.undo_stack.pop_undo()) else {
            return;
        };
        self.highlight_popover = None;
        match action {
            HighlightAction::Create(created) => {
                for hl in created {
                    if let Some(store) = self.store.as_ref() {
                        let _ = store.delete_highlight(hl.id);
                    }
                    if let Some(reader) = self.reader.as_mut() {
                        reader.remove_highlight_mem(hl.id);
                    }
                }
            }
            HighlightAction::Delete(hl) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.restore_highlight(&hl);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.insert_highlight_mem(hl);
                }
            }
            HighlightAction::Recolor { id, before, .. } => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.update_highlight_color(id, before);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.recolor_highlight_mem(id, before);
                }
            }
        }
        self.hud
            .set_status_for("Undone", Duration::from_millis(1400), Instant::now());
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn redo_highlight(&mut self) {
        let Some(action) = self.reader.as_mut().and_then(|r| r.undo_stack.pop_redo()) else {
            return;
        };
        self.highlight_popover = None;
        match action {
            HighlightAction::Create(created) => {
                for hl in created {
                    if let Some(store) = self.store.as_ref() {
                        let _ = store.restore_highlight(&hl);
                    }
                    if let Some(reader) = self.reader.as_mut() {
                        reader.insert_highlight_mem(hl);
                    }
                }
            }
            HighlightAction::Delete(hl) => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.delete_highlight(hl.id);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.remove_highlight_mem(hl.id);
                }
            }
            HighlightAction::Recolor { id, after, .. } => {
                if let Some(store) = self.store.as_ref() {
                    let _ = store.update_highlight_color(id, after);
                }
                if let Some(reader) = self.reader.as_mut() {
                    reader.recolor_highlight_mem(id, after);
                }
            }
        }
        self.hud
            .set_status_for("Redone", Duration::from_millis(1400), Instant::now());
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn copy_text_to_clipboard(&mut self, text: String) {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        if let Some(cb) = self.clipboard.as_mut() {
            if let Err(err) = cb.set_text(text) {
                log::warn!("failed to copy selected text to clipboard: {err}");
                self.hud
                    .set_status("Could not access clipboard", Instant::now());
            } else {
                self.copy_pill_pos = None;
                self.hud
                    .set_status_for("Copied", Duration::from_millis(1800), Instant::now());
            }
        } else {
            self.hud
                .set_status("Could not access clipboard", Instant::now());
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn flush_selection_highlights(&mut self) {
        if !self.selection_dirty {
            return;
        }
        self.selection_dirty = false;
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };

        let mut left_rects: Vec<TextRect> = Vec::new();
        let mut right_rects: Vec<TextRect> = Vec::new();

        // In Highlight mode, live drag previews render via the multiply ink shader instead.
        if self.cursor_mode == CursorMode::Select
            && !(self.selecting && !self.selection_drag_moved)
            && let (Some(sel), Some(reader)) = (self.text_selection, self.reader.as_mut())
        {
            let (curr_left, curr_right) = reader.current_pages();
            let (first, last) = if sel.anchor.page_index <= sel.focus.page_index {
                (sel.anchor, sel.focus)
            } else {
                (sel.focus, sel.anchor)
            };

            if first.page_index == last.page_index {
                if let Some(layer) = reader.cache.get_text_layer(first.page_index) {
                    let rects = layer.range_rects(first.pos, last.pos);
                    if curr_left == Some(first.page_index) {
                        left_rects = rects;
                    } else if curr_right == Some(first.page_index) {
                        right_rects = rects;
                    }
                }
            } else {
                if let Some(l_idx) = curr_left
                    && l_idx == first.page_index
                    && let Some(layer) = reader.cache.get_text_layer(l_idx)
                    && let Some(page_end) = layer.last_pos()
                {
                    left_rects = layer.range_rects(first.pos, page_end);
                }
                if let Some(r_idx) = curr_right
                    && r_idx == last.page_index
                    && let Some(layer) = reader.cache.get_text_layer(r_idx)
                    && let Some(page_start) = layer.first_pos()
                {
                    right_rects = layer.range_rects(page_start, last.pos);
                }
            }
        }

        renderer.set_selection_rects(&left_rects, &right_rects);
    }

    fn extract_selected_text(&mut self) -> Option<String> {
        let sel = self.text_selection?;
        if self.selecting && !self.selection_drag_moved {
            return None;
        }
        let reader = self.reader.as_mut()?;
        let (first, last) = if sel.anchor.page_index <= sel.focus.page_index {
            (sel.anchor, sel.focus)
        } else {
            (sel.focus, sel.anchor)
        };

        if first.page_index == last.page_index {
            let layer = reader.cache.get_text_layer(first.page_index)?;
            let text = layer.extract_text(first.pos, last.pos);
            return (!text.is_empty()).then_some(text);
        }

        let mut parts = Vec::with_capacity(2);
        if let Some(layer1) = reader.cache.get_text_layer(first.page_index)
            && let Some(page_end) = layer1.last_pos()
        {
            let t1 = layer1.extract_text(first.pos, page_end);
            if !t1.is_empty() {
                parts.push(t1);
            }
        }
        if let Some(layer2) = reader.cache.get_text_layer(last.page_index)
            && let Some(page_start) = layer2.first_pos()
        {
            let t2 = layer2.extract_text(page_start, last.pos);
            if !t2.is_empty() {
                parts.push(t2);
            }
        }
        let joined = parts.join("\n");
        (!joined.is_empty()).then_some(joined)
    }

    fn copy_active_selection(&mut self) {
        let Some(text) = self.extract_selected_text() else {
            return;
        };
        self.copy_text_to_clipboard(text);
    }

    fn raycast_page_cursor(&self, x: f64, y: f64) -> Option<PageHit> {
        let (renderer, reader) = (self.renderer.as_ref()?, self.reader.as_ref()?);
        if reader.turn.is_some() {
            return None;
        }
        let (vw, vh) = renderer.size();
        let (vp, pw, ph, yl, yr, arch_h) = renderer.raycast_params();
        let (left, right) = reader.current_pages();
        raycast_book_page(
            x as f32, y as f32, vw as f32, vh as f32, vp, pw, ph, yl, yr, arch_h, left, right,
        )
    }

    fn pointer_over_page(&self) -> bool {
        self.has_cursor_pos
            && !self.panning
            && self
                .raycast_page_cursor(self.cursor_pos.0, self.cursor_pos.1)
                .is_some()
    }

    fn resolve_desired_cursor(
        &self,
        egui_cursor: egui::CursorIcon,
        pointer_over_hud: bool,
        pointer_over_page: bool,
    ) -> CursorIcon {
        if egui_cursor != egui::CursorIcon::Default
            && let Some(mapped) = translate_egui_cursor(egui_cursor)
        {
            return mapped;
        }
        if !pointer_over_hud && self.cursor_mode.uses_text_layer() && pointer_over_page {
            CursorIcon::Text
        } else {
            CursorIcon::Default
        }
    }

    fn sync_cursor_icon(&mut self, egui_cursor: egui::CursorIcon) {
        let pointer_over_hud = self.egui_ctx.egui_wants_pointer_input();
        let pointer_over_page = self.pointer_over_page();
        let desired = self.resolve_desired_cursor(egui_cursor, pointer_over_hud, pointer_over_page);
        if (self.force_cursor_sync || self.applied_cursor != Some(desired))
            && let Some(win) = self.window.as_ref()
        {
            win.set_cursor(desired);
            self.applied_cursor = Some(desired);
            self.force_cursor_sync = false;
        }
    }

    fn compute_copy_pill_pos(&mut self) -> Option<egui::Pos2> {
        let sel = self.text_selection?;
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0)
            .max(0.5);
        let fallback = egui::pos2(
            self.cursor_pos.0 as f32 / scale,
            self.cursor_pos.1 as f32 / scale,
        );
        let (renderer, reader) = (self.renderer.as_ref()?, self.reader.as_mut()?);
        let (left, right) = reader.current_pages();
        let side = if left == Some(sel.focus.page_index) {
            PageSide::Left
        } else if right == Some(sel.focus.page_index) {
            PageSide::Right
        } else {
            return Some(fallback);
        };
        let layer = reader.cache.get_text_layer(sel.focus.page_index)?;
        let rects = layer.range_rects(sel.focus.pos, sel.focus.pos);
        let rect = rects.first()?;
        let (vw, vh) = renderer.size();
        let (vp, pw, ph, yl, yr, arch_h) = renderer.raycast_params();
        let (sx, sy) = project_page_uv(
            vp, pw, ph, yl, yr, arch_h, side, rect.u1, rect.v0, vw as f32, vh as f32,
        )?;
        Some(egui::pos2(sx / scale, sy / scale))
    }

    fn jump_to_page(&mut self, page_index: usize) {
        if let Some(reader) = self.reader.as_mut() {
            let spread = reader.cache.layout().spread_for_page(page_index);
            reader.turn = None;
            reader.spread_index = spread;
            reader.ink_highlights_dirty = true;
            self.highlight_popover = None;
            self.clear_text_selection();
            self.bump_ocr_generation();
            self.request_current_spread();
            if self.cursor_mode.uses_text_layer() {
                self.request_visible_text_layers();
                self.maybe_start_ocr_for_visible_spread();
            }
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
        reader.cache.request_spread(reader.spread_index, pw, ph);
        if let Some(turn) = reader.turn {
            reader.cache.request_spread(turn.target_spread, pw, ph);
        }
    }

    fn schedule_dpi_debounce(&mut self) {
        self.zoom_debounce_deadline = Some(Instant::now() + Duration::from_millis(250));
    }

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

    /// Upload **at most 1** ready page texture per frame and check async search results.
    fn sync_worker_events(&mut self) -> bool {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return false;
        };
        let (uploaded, text_updated) =
            if let Some((key, _img, mips)) = reader.cache.poll_one_ready() {
                renderer.upload_page_mips(key.index, &mips, false);
                (true, reader.cache.take_text_layer_updated())
            } else {
                (false, reader.cache.take_text_layer_updated())
            };

        if let Some(update) = reader.cache.take_search_update() {
            reader.search_in_flight = false;
            reader.search_matches = update.matches;
            let curr_p = reader.primary_page().unwrap_or(0);
            let chosen = if reader.search_matches.is_empty() {
                None
            } else {
                reader
                    .search_matches
                    .iter()
                    .position(|m| m.page_index >= curr_p)
                    .or(Some(0))
            };
            reader.active_search_idx = chosen;
            reader.search_highlights_dirty = true;
            if let Some(idx) = chosen {
                let target_page = reader.search_matches[idx].page_index;
                let (l, r) = reader.current_pages();
                if Some(target_page) != l && Some(target_page) != r {
                    self.jump_to_page(target_page);
                }
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }

        if text_updated {
            if self.text_selection.is_some() {
                self.selection_dirty = true;
            }
            self.hydrate_visible_cached_ocr();
            if self.cursor_mode.uses_text_layer() {
                self.maybe_start_ocr_for_visible_spread();
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }

        let has_in_flight = self
            .reader
            .as_ref()
            .is_some_and(|r| r.cache.has_in_flight());
        if let Some(started) = self.awaiting_first_spread
            && (uploaded || !has_in_flight || started.elapsed() >= Duration::from_millis(1500))
        {
            self.awaiting_first_spread = None;
            self.hud.loading_label = None;
        }

        uploaded || text_updated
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
        self.hud.note_pointer_activity(Instant::now());
        for action in actions {
            match action {
                HudAction::OpenPdf => self.pick_and_open_pdf(),
                HudAction::OpenBook(path) => {
                    if !path.is_file() {
                        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("PDF");
                        log::warn!("recent PDF not found: '{}'", path.display());
                        self.hud
                            .set_status(format!("File not found: {name}"), Instant::now());
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    } else {
                        self.hud.close_overlay(hud::ActiveOverlay::Recent);
                        self.open_pdf(path, None);
                    }
                }
                HudAction::RemoveRecent(path) => {
                    if let Some(store) = self.store.as_ref() {
                        if let Err(err) = store.remove_recent_book(&path) {
                            log::warn!("failed to remove recent book '{}': {err}", path.display());
                        } else if let Ok(list) = store.list_recent_books(10) {
                            self.recent_books = list;
                        }
                    }
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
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
                HudAction::ToggleBookmark => self.toggle_current_bookmark(),
                HudAction::UpdateBookmarkLabel { id, label } => {
                    self.update_bookmark_label(id, &label);
                }
                HudAction::RemoveBookmark(id) => self.remove_bookmark(id),
                HudAction::CycleMood => self.cycle_reading_mood(),
                HudAction::SearchQueryChanged => self.schedule_search(),
                HudAction::SearchStep(delta) => self.step_search(delta),
                HudAction::SearchClose => self.clear_search(),
                HudAction::ResetZoom => {
                    self.camera.reset();
                    self.schedule_dpi_debounce();
                }
                HudAction::SetCursorMode(mode) => self.set_cursor_mode(mode),
                HudAction::CopySelection => self.copy_active_selection(),
                HudAction::HighlightSelection => {
                    self.commit_active_selection_as_highlight();
                }
                HudAction::SetHighlightColor(color) => {
                    self.app_config.highlight_color = color;
                    self.save_app_config();
                    if let Some(reader) = self.reader.as_mut() {
                        reader.ink_highlights_dirty = true;
                    }
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
                HudAction::RecolorHighlight { id, color } => self.recolor_highlight(id, color),
                HudAction::CopyHighlight(id) => self.copy_highlight(id),
                HudAction::DeleteHighlight(id) => self.delete_highlight(id),
                HudAction::ApplyOcrLanguages(raw) => self.apply_ocr_languages(raw),
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_touchpad_scroll(
        &mut self,
        raw_dx: f32,
        raw_dy: f32,
        phase: winit::event::TouchPhase,
        is_line_delta: bool,
        now: Instant,
    ) {
        let scale_factor = self
            .window
            .as_ref()
            .map(|w| w.scale_factor() as f32)
            .unwrap_or(1.0);
        let vh = self
            .renderer
            .as_ref()
            .map(|r| r.size().1.max(1) as f32)
            .unwrap_or(800.0);
        let pan_scale = 2.6 / (self.camera.zoom.max(0.8) * vh);

        let action = if is_line_delta {
            self.gesture.handle_line_delta(
                raw_dx,
                raw_dy,
                phase,
                scale_factor,
                self.settings.invert_touchpad_swipe,
                now,
            )
        } else {
            self.gesture.handle_pixel_delta(
                raw_dx,
                raw_dy,
                phase,
                scale_factor,
                self.settings.invert_touchpad_swipe,
                now,
            )
        };

        // Consistent cross-platform two-finger gesture model:
        // - Horizontal swipe ALWAYS turns the 3D page (at 100%, 125%, 200%, etc.).
        // - Plain vertical swipe (no Ctrl) does nothing at 100% zoom, and pans vertically when zoomed in.
        // - Zooming is explicit via pinch-to-zoom, Ctrl+wheel, or +/-/0.
        match action {
            GestureAction::VerticalZoom { delta_y } => {
                if self.camera.target_zoom > 1.05 {
                    self.camera.add_pan(Vec2::new(0.0, -delta_y * pan_scale));
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            other => self.apply_gesture_action(other),
        }

        if let Some(deadline) = self.gesture.next_deadline() {
            self.egui_ctx
                .request_repaint_after(deadline.saturating_duration_since(now));
        }
    }

    fn poll_wayland_pinch(&mut self) {
        #[cfg(target_os = "linux")]
        {
            let factors = self
                .wayland_pinch
                .as_mut()
                .map(|p| p.poll_factors())
                .unwrap_or_default();
            if !self.egui_ctx.egui_wants_pointer_input() {
                for factor in factors {
                    self.gesture.reset();
                    self.zoom_at_cursor(factor);
                }
            }
        }
    }

    fn raycast_fore_edge_cursor(&self, x: f64, y: f64) -> Option<ForeEdgeHit> {
        let (renderer, reader) = (self.renderer.as_ref()?, self.reader.as_ref()?);
        if reader.turn.is_some() {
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

    fn handle_mouse_down(&mut self) {
        if self.cursor_mode.uses_text_layer() {
            self.handle_select_mouse_down();
            return;
        }
        self.highlight_popover = None;
        if let Some(reader) = self.reader.as_ref()
            && reader.turn.is_some()
        {
            return;
        }

        // Archive.org-style clickable fanned fore-edge page jumping.
        if let Some(hit) = self.raycast_fore_edge_cursor(self.cursor_pos.0, self.cursor_pos.1) {
            self.fore_edge_hover = None;
            self.jump_to_page(hit.target_page);
            return;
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
            self.hand_click_origin = Some(self.cursor_pos);
            self.hand_click_moved = false;
            reader.turn = Some(TurnState::start_drag(
                TurnDirection::Forward,
                reader.spread_index + 1,
                drag_bias,
            ));
            reader.ink_highlights_dirty = true;
            self.request_current_spread();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else if nx < 0.34 && reader.can_turn_backward() {
            self.drag_start_x = self.cursor_pos.0;
            self.hand_click_origin = Some(self.cursor_pos);
            self.hand_click_moved = false;
            reader.turn = Some(TurnState::start_drag(
                TurnDirection::Backward,
                reader.spread_index - 1,
                drag_bias,
            ));
            reader.ink_highlights_dirty = true;
            self.request_current_spread();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else {
            self.hand_click_origin = Some(self.cursor_pos);
            self.hand_click_moved = false;
        }
    }

    fn handle_select_mouse_down(&mut self) {
        let now = Instant::now();
        let scale = self
            .window
            .as_ref()
            .map(|w| w.scale_factor())
            .unwrap_or(1.0)
            .max(0.5);
        let max_dist = 6.0 * scale;
        let click_count = match self.last_click {
            Some((prev_t, (px, py), prev_count))
                if now.duration_since(prev_t) <= Duration::from_millis(400)
                    && ((self.cursor_pos.0 - px).hypot(self.cursor_pos.1 - py)) <= max_dist =>
            {
                (prev_count % 3) + 1
            }
            _ => 1,
        };
        self.last_click = Some((now, self.cursor_pos, click_count));

        let Some(hit) = self.raycast_page_cursor(self.cursor_pos.0, self.cursor_pos.1) else {
            self.highlight_popover = None;
            self.clear_text_selection();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        };

        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let Some(layer) = reader.cache.get_text_layer(hit.page_index) else {
            reader.cache.request_text_layer(hit.page_index);
            self.clear_text_selection();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        };
        let Some(pos) = layer.hit_test(hit.u, hit.v) else {
            self.clear_text_selection();
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        };

        self.copy_pill_pos = None;
        self.highlight_popover = None;
        match click_count {
            2 => {
                if let Some((start, end)) = layer.word_range(pos) {
                    self.text_selection = Some(TextSelection {
                        anchor: PageTextPos {
                            page_index: hit.page_index,
                            pos: start,
                        },
                        focus: PageTextPos {
                            page_index: hit.page_index,
                            pos: end,
                        },
                    });
                    self.selecting = false;
                    self.selection_drag_moved = true;
                    self.selection_dirty = true;
                    if self.cursor_mode == CursorMode::Highlight {
                        self.commit_active_selection_as_highlight();
                    } else {
                        self.copy_pill_pos = self.compute_copy_pill_pos();
                    }
                }
            }
            3 => {
                if let Some((start, end)) = layer.line_range(pos) {
                    self.text_selection = Some(TextSelection {
                        anchor: PageTextPos {
                            page_index: hit.page_index,
                            pos: start,
                        },
                        focus: PageTextPos {
                            page_index: hit.page_index,
                            pos: end,
                        },
                    });
                    self.selecting = false;
                    self.selection_drag_moved = true;
                    self.selection_dirty = true;
                    if self.cursor_mode == CursorMode::Highlight {
                        self.commit_active_selection_as_highlight();
                    } else {
                        self.copy_pill_pos = self.compute_copy_pill_pos();
                    }
                }
            }
            _ => {
                let anchor = PageTextPos {
                    page_index: hit.page_index,
                    pos,
                };
                self.text_selection = Some(TextSelection {
                    anchor,
                    focus: anchor,
                });
                self.selecting = true;
                self.selection_drag_moved = false;
                self.selection_drag_origin = self.cursor_pos;
                self.selection_dirty = true;
            }
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn handle_mouse_move(&mut self, x: f64, y: f64) {
        let prev = self.cursor_pos;
        self.cursor_pos = (x, y);
        self.hud.note_pointer_activity(Instant::now());

        if self.cursor_mode.uses_text_layer() {
            self.fore_edge_hover = None;
            if self.panning {
                let vh = self
                    .renderer
                    .as_ref()
                    .map(|r| r.size().1.max(1) as f32)
                    .unwrap_or(800.0);
                let scale = 2.6 / (self.camera.zoom.max(0.6) * vh);
                let dx = (x - prev.0) as f32;
                let dy = (y - prev.1) as f32;
                self.camera.add_pan(Vec2::new(-dx * scale, -dy * scale));
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
                return;
            }
            if self.selecting {
                let scale = self
                    .window
                    .as_ref()
                    .map(|w| w.scale_factor())
                    .unwrap_or(1.0)
                    .max(0.5);
                let moved_px =
                    (x - self.selection_drag_origin.0).hypot(y - self.selection_drag_origin.1);
                if !self.selection_drag_moved && moved_px >= 4.0 * scale {
                    self.selection_drag_moved = true;
                    self.selection_dirty = true;
                    if let Some(reader) = self.reader.as_mut() {
                        reader.ink_highlights_dirty = true;
                    }
                }
                if let Some(hit) = self.raycast_page_cursor(x, y)
                    && let Some(reader) = self.reader.as_mut()
                {
                    if let Some(layer) = reader.cache.get_text_layer(hit.page_index) {
                        if let Some(pos) = layer.hit_test(hit.u, hit.v)
                            && let Some(sel) = self.text_selection.as_mut()
                        {
                            let next_focus = PageTextPos {
                                page_index: hit.page_index,
                                pos,
                            };
                            if sel.focus != next_focus {
                                sel.focus = next_focus;
                                self.selection_drag_moved = true;
                                self.selection_dirty = true;
                                reader.ink_highlights_dirty = true;
                            }
                        }
                    } else {
                        reader.cache.request_text_layer(hit.page_index);
                    }
                }
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }

        if let Some((ox, oy)) = self.hand_click_origin {
            let scale = self
                .window
                .as_ref()
                .map(|w| w.scale_factor())
                .unwrap_or(1.0)
                .max(0.5);
            if (x - ox).hypot(y - oy) >= 4.0 * scale {
                self.hand_click_moved = true;
            }
        }

        let new_fore_hover = if !self.panning && !self.egui_ctx.egui_wants_pointer_input() {
            self.raycast_fore_edge_cursor(x, y)
        } else {
            None
        };
        if new_fore_hover != self.fore_edge_hover {
            self.fore_edge_hover = new_fore_hover;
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
        }
        if let Some(win) = self.window.as_ref() {
            win.request_redraw();
        }
    }

    fn handle_mouse_up(&mut self) {
        if self.selecting {
            let moved = self.selection_drag_moved;
            self.selecting = false;
            if !moved {
                self.clear_text_selection();
                self.try_open_highlight_popover_at(self.cursor_pos.0, self.cursor_pos.1);
            } else if self.cursor_mode == CursorMode::Highlight {
                if !self.commit_active_selection_as_highlight() {
                    self.clear_text_selection();
                }
            } else if self.extract_selected_text().is_some() {
                self.selection_dirty = true;
                self.copy_pill_pos = self.compute_copy_pill_pos();
            } else {
                self.clear_text_selection();
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
            return;
        }

        let hand_stationary = self.hand_click_origin.take().is_some() && !self.hand_click_moved;
        self.hand_click_moved = false;
        if hand_stationary {
            // Cancel the tiny started turn drag if user cleanly clicked an existing highlight.
            let was_dragging = self
                .reader
                .as_ref()
                .and_then(|r| r.turn.as_ref())
                .is_some_and(|t| t.dragging);
            if was_dragging && let Some(reader) = self.reader.as_mut() {
                reader.turn = None;
                reader.ink_highlights_dirty = true;
            }
            if self.try_open_highlight_popover_at(self.cursor_pos.0, self.cursor_pos.1) {
                return;
            }
            if was_dragging
                && let Some(reader) = self.reader.as_mut()
                && self.cursor_pos.0 > 0.0
            {
                // Restore normal click-to-turn when clicking blank margin outside any highlight.
                let nx = self
                    .renderer
                    .as_ref()
                    .map(|r| (self.cursor_pos.0 / r.size().0.max(1) as f64) as f32)
                    .unwrap_or(0.5);
                let ny = self
                    .renderer
                    .as_ref()
                    .map(|r| (self.cursor_pos.1 / r.size().1.max(1) as f64) as f32)
                    .unwrap_or(0.5);
                let drag_bias = (ny - 0.5) * 2.0;
                if nx > 0.66 && reader.can_turn_forward() {
                    reader.turn = Some(TurnState::start_key_turn(
                        TurnDirection::Forward,
                        reader.spread_index + 1,
                    ));
                    reader.ink_highlights_dirty = true;
                } else if nx < 0.34 && reader.can_turn_backward() {
                    reader.turn = Some(TurnState::start_key_turn(
                        TurnDirection::Backward,
                        reader.spread_index - 1,
                    ));
                    reader.ink_highlights_dirty = true;
                } else if let Some(turn) = reader.turn.as_mut() {
                    turn.drag_bias = drag_bias;
                }
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
                return;
            }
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

        #[cfg(target_os = "linux")]
        {
            self.wayland_pinch = wayland_pinch::WaylandPinchListener::try_new(window.as_ref());
        }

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
            WindowEvent::Focused(true) => {
                self.applied_cursor = None;
                self.force_cursor_sync = true;
                if self.has_cursor_pos {
                    self.sync_cursor_icon(egui::CursorIcon::Default);
                }
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            WindowEvent::CursorEntered { .. } => {
                self.applied_cursor = None;
                self.force_cursor_sync = true;
                if self.has_cursor_pos {
                    self.sync_cursor_icon(egui::CursorIcon::Default);
                }
                if let Some(win) = self.window.as_ref() {
                    win.request_redraw();
                }
            }
            WindowEvent::CursorLeft { .. } => {
                self.applied_cursor = None;
                self.force_cursor_sync = true;
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.has_cursor_pos = true;
                if !egui_consumed || self.panning || self.selecting {
                    self.handle_mouse_move(position.x, position.y);
                } else {
                    self.cursor_pos = (position.x, position.y);
                    self.hud.note_pointer_activity(Instant::now());
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                if egui_consumed || self.egui_ctx.egui_wants_pointer_input() {
                    return;
                }
                let ctrl =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();
                let now = Instant::now();
                match delta {
                    MouseScrollDelta::LineDelta(x, y) if x.is_finite() && y.is_finite() => {
                        if ctrl {
                            // Windows Precision Touchpad pinch sends Ctrl+WM_MOUSEWHEEL, and
                            // Ctrl+wheel zooms smoothly on both Linux and Windows.
                            let step = (y.clamp(-4.0, 4.0) * 0.12).clamp(-0.35, 0.35);
                            if step.abs() > 0.0005 {
                                self.gesture.reset();
                                self.zoom_at_cursor((1.0 + step).clamp(0.75, 1.35));
                            }
                        } else {
                            self.handle_touchpad_scroll(x, y, phase, true, now);
                        }
                    }
                    MouseScrollDelta::PixelDelta(pos) if pos.x.is_finite() && pos.y.is_finite() => {
                        if ctrl {
                            let step = (pos.y as f32 * 0.008).clamp(-0.35, 0.35);
                            if step.abs() > 0.0005 {
                                self.gesture.reset();
                                self.zoom_at_cursor((1.0 + step).clamp(0.75, 1.35));
                            }
                        } else {
                            self.handle_touchpad_scroll(
                                pos.x as f32,
                                pos.y as f32,
                                phase,
                                false,
                                now,
                            );
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::PinchGesture { delta, .. } => {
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
                    self.hud.note_pointer_activity(Instant::now());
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
                if event.state != ElementState::Pressed {
                    return;
                }
                let ctrl =
                    self.modifiers.state().control_key() || self.modifiers.state().super_key();

                // Global shortcuts: `Ctrl+Q` quits, `Ctrl+F` opens Find, `Ctrl+G` opens Go to page,
                // `Ctrl+C` copies active text selection when egui isn't capturing keyboard input.
                if ctrl && let Key::Character(ref ch) = event.logical_key {
                    if ch.eq_ignore_ascii_case("q") {
                        event_loop.exit();
                        return;
                    }
                    if ch.eq_ignore_ascii_case("c")
                        && !self.egui_ctx.egui_wants_keyboard_input()
                        && self.text_selection.is_some()
                    {
                        self.copy_active_selection();
                        return;
                    }
                    if ch.eq_ignore_ascii_case("z") && !self.egui_ctx.egui_wants_keyboard_input() {
                        if self.modifiers.state().shift_key() {
                            self.redo_highlight();
                        } else {
                            self.undo_highlight();
                        }
                        return;
                    }
                    if ch.eq_ignore_ascii_case("f") {
                        self.hud.open_find();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                        return;
                    }
                    if ch.eq_ignore_ascii_case("g") {
                        if let Some(reader) = self.reader.as_ref()
                            && reader.cache.metadata().page_count > 0
                        {
                            let cur = reader.primary_page();
                            if let Some(HudAction::SearchClose) = self.hud.open_goto_page(cur) {
                                self.clear_search();
                            }
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                        return;
                    }
                }

                // `Esc` is strictly non-destructive:
                // 1) cancel active drag / page turn,
                // 2) dismiss active highlight-edit popover or clear active text selection,
                // 3) return from Select or Highlight mode to Hand mode,
                // 4) close open top-bar popover/input,
                // 5) reset zoom/pan to 100%, otherwise do nothing.
                if event.logical_key == Key::Named(NamedKey::Escape) {
                    let has_active_turn = self.reader.as_ref().is_some_and(|r| r.turn.is_some());
                    if self.panning || self.selecting || has_active_turn {
                        self.panning = false;
                        self.selecting = false;
                        self.selection_drag_moved = false;
                        self.hand_click_origin = None;
                        self.hand_click_moved = false;
                        self.gesture.reset();
                        if let Some(reader) = self.reader.as_mut() {
                            reader.turn = None;
                            reader.ink_highlights_dirty = true;
                        }
                        self.selection_dirty = true;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    } else if self.highlight_popover.is_some() {
                        self.highlight_popover = None;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    } else if self.text_selection.is_some() || self.copy_pill_pos.is_some() {
                        self.clear_text_selection();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    } else if self.cursor_mode.uses_text_layer() {
                        self.set_cursor_mode(CursorMode::Hand);
                    } else if self.hud.has_any_overlay() {
                        if let Some(HudAction::SearchClose) = self.hud.close_top_overlay() {
                            self.clear_search();
                        } else if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    } else if !self.camera.is_default() {
                        self.camera.reset();
                        self.schedule_dpi_debounce();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    return;
                }

                if self.egui_ctx.egui_wants_keyboard_input() {
                    return;
                }

                match event.logical_key {
                    Key::Named(NamedKey::F1) => {
                        self.hud.locked_visible = !self.hud.locked_visible;
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Named(NamedKey::Space) => {
                        let back = self.modifiers.state().shift_key();
                        if let Some(reader) = self.reader.as_mut() {
                            let started = if back {
                                reader.start_turn_backward()
                            } else {
                                reader.start_turn_forward()
                            };
                            if started {
                                self.request_current_spread();
                                if let Some(win) = self.window.as_ref() {
                                    win.request_redraw();
                                }
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowRight | NamedKey::PageDown) => {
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
                        self.cycle_reading_mood();
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("b") => {
                        self.toggle_current_bookmark();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("o") => {
                        self.pick_and_open_pdf();
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("v") => {
                        self.set_cursor_mode(CursorMode::Hand);
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("s") => {
                        self.set_cursor_mode(CursorMode::Select);
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("h") => {
                        let committed = self.commit_active_selection_as_highlight();
                        if !committed {
                            self.set_cursor_mode(CursorMode::Highlight);
                        }
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let dt = now.duration_since(self.last_frame_time).as_secs_f32();
                self.last_frame_time = now;

                self.poll_pending_open();
                self.poll_wayland_pinch();
                self.poll_zoom_debounce(now);
                self.poll_bookplate_debounce(now);
                self.poll_search_debounce(now);
                let _uploaded = self.sync_worker_events();
                self.poll_ocr_events();
                self.flush_search_highlights();
                self.flush_selection_highlights();
                self.flush_ink_highlights();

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

                let (vh_px, scale_factor) = match (self.renderer.as_ref(), self.window.as_ref()) {
                    (Some(r), Some(w)) => (r.size().1 as f32, w.scale_factor() as f32),
                    _ => (820.0, 1.0),
                };
                let scale = scale_factor.max(0.5);
                let cursor_y_logical = self.cursor_pos.1 as f32 / scale;
                let vh_logical = vh_px / scale;
                let hovering_hud = self.egui_ctx.egui_wants_pointer_input();
                let want_hud = self.hud.should_show(
                    now,
                    cursor_y_logical,
                    vh_logical,
                    self.reader.is_some(),
                    hovering_hud,
                );
                let hud_still_fading = self.hud.tick_opacity(dt, want_hud);
                if hud_still_fading {
                    self.egui_ctx
                        .request_repaint_after(Duration::from_millis(16));
                } else if let Some(deadline) = self.hud.next_hide_deadline(now, hovering_hud) {
                    self.egui_ctx
                        .request_repaint_after(deadline.saturating_duration_since(now));
                }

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
                    self.highlight_popover = None;
                    self.clear_text_selection();
                    self.bump_ocr_generation();
                    self.request_current_spread();
                    if let Some(reader) = self.reader.as_mut() {
                        reader.ink_highlights_dirty = true;
                    }
                    if self.cursor_mode.uses_text_layer() {
                        self.request_visible_text_layers();
                        self.maybe_start_ocr_for_visible_spread();
                    }
                    self.persist_progress();
                    self.update_title();
                }

                // Lazily probe Tesseract capabilities when the user opens Settings.
                if self.hud.is_overlay_open(ActiveOverlay::Settings) && !self.ocr_caps_probed {
                    self.ensure_ocr_caps();
                }
                let ocr_active = !self.ocr_in_flight.is_empty();
                let ocr_status_text = self.ocr_status_text();

                // Run `egui` overlay pass.
                let pointer_over_page = self.pointer_over_page();
                let cursor_mode = self.cursor_mode;
                let (egui_jobs, mut egui_textures, ppp, hud_actions, egui_cursor) =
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
                            is_bookmarked,
                            toc,
                            bookmarks,
                            highlights,
                            search_match_count,
                            active_search_idx,
                            search_in_flight,
                        ) = match self.reader.as_ref() {
                            Some(r) => {
                                let mut sorted_hl: Vec<TextHighlight> = r
                                    .highlights_by_page
                                    .values()
                                    .flat_map(|v| v.iter().cloned())
                                    .collect();
                                sorted_hl.sort_by_key(|h| (h.page_index, h.id));
                                (
                                    r.doc_title().to_string(),
                                    r.page_label(),
                                    r.cache.metadata().page_count,
                                    r.primary_page(),
                                    r.spread_bookmark().is_some(),
                                    r.cache.metadata().toc.clone(),
                                    r.bookmarks.clone(),
                                    sorted_hl,
                                    r.search_matches.len(),
                                    r.active_search_idx,
                                    r.search_in_flight,
                                )
                            }
                            None => (
                                "Bifolia".to_string(),
                                "—".to_string(),
                                0,
                                None,
                                false,
                                Vec::new(),
                                Vec::new(),
                                Vec::new(),
                                0,
                                None,
                                false,
                            ),
                        };
                        let prev_target_zoom = self.camera.target_zoom;
                        let prev_invert = self.settings.invert_touchpad_swipe;
                        let prev_mood = self.settings.mood;
                        let prev_heading = self.app_config.bookplate_heading.clone();
                        let prev_subheading = self.app_config.bookplate_subheading.clone();
                        let prev_show_title = self.app_config.ex_libris_show_book_title;
                        let prev_auto_reopen = self.app_config.auto_reopen_last_book;
                        let fore_edge_tooltip = if !self.panning {
                            self.fore_edge_hover.map(|hit| {
                                (
                                    hit.target_page,
                                    egui::pos2(
                                        self.cursor_pos.0 as f32 / scale,
                                        self.cursor_pos.1 as f32 / scale,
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
                        let active_highlight_color = self.app_config.highlight_color;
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
                                is_bookmarked,
                                &toc,
                                &bookmarks,
                                &highlights,
                                search_match_count,
                                active_search_idx,
                                search_in_flight,
                                fore_edge_tooltip,
                                has_document,
                                &self.recent_books,
                                hovered_drop_label.as_deref(),
                                cursor_mode,
                                active_highlight_color,
                                self.copy_pill_pos,
                                self.highlight_popover.as_ref(),
                                ocr_active,
                                &mut self.ocr_lang_draft,
                                &ocr_status_text,
                            );
                            // Keep egui's requested cursor aligned with text modes so
                            // `handle_platform_output` never flickers back to `Default`.
                            if !ui.ctx().egui_wants_pointer_input()
                                && cursor_mode.uses_text_layer()
                                && pointer_over_page
                                && ui
                                    .ctx()
                                    .output(|o| o.cursor_icon == egui::CursorIcon::Default)
                            {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                            }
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
                        let mood_changed = self.settings.mood != prev_mood;
                        let invert_changed = self.settings.invert_touchpad_swipe != prev_invert;
                        if mood_changed {
                            self.app_config.reading_mood = self.settings.mood;
                            if let Some(reader) = self.reader.as_mut() {
                                reader.ink_highlights_dirty = true;
                            }
                        }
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
                        if (plate_changed || invert_changed || auto_reopen_changed || mood_changed)
                            && let Err(err) = self.app_config.save_default()
                        {
                            log::warn!("failed to save Bifolia config: {err}");
                        }
                        if plate_changed {
                            self.bookplate_debounce_deadline =
                                Some(Instant::now() + Duration::from_millis(250));
                        }
                        let egui_cursor = full_output.platform_output.cursor_icon;
                        egui_state
                            .handle_platform_output(win.as_ref(), full_output.platform_output);
                        let ppp = full_output.pixels_per_point;
                        let jobs = self.egui_ctx.tessellate(full_output.shapes, ppp);
                        (jobs, full_output.textures_delta, ppp, actions, egui_cursor)
                    } else {
                        (
                            Vec::new(),
                            egui::TexturesDelta::default(),
                            1.0,
                            Vec::new(),
                            egui::CursorIcon::Default,
                        )
                    };

                self.sync_cursor_icon(egui_cursor);

                if !hud_actions.is_empty() {
                    self.handle_hud_actions(hud_actions);
                    self.flush_search_highlights();
                    self.flush_selection_highlights();
                    self.flush_ink_highlights();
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
        self.poll_pending_open();
        self.poll_wayland_pinch();
        self.poll_zoom_debounce(now);
        self.poll_bookplate_debounce(now);
        self.poll_search_debounce(now);
        self.poll_ocr_events();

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

        let (vh_px, scale_factor) = match (self.renderer.as_ref(), self.window.as_ref()) {
            (Some(r), Some(w)) => (r.size().1 as f32, w.scale_factor() as f32),
            _ => (820.0, 1.0),
        };
        let scale = scale_factor.max(0.5);
        let hovering_hud = self.egui_ctx.egui_wants_pointer_input();
        let want_hud = self.hud.should_show(
            now,
            self.cursor_pos.1 as f32 / scale,
            vh_px / scale,
            self.reader.is_some(),
            hovering_hud,
        );
        let hud_animating = (self.hud.opacity - if want_hud { 1.0 } else { 0.0 }).abs() > 0.005;

        let mut earliest_deadline = self.zoom_debounce_deadline;
        let status_deadline = self.hud.status_message.as_ref().map(|(_, exp)| *exp);
        for d in [
            self.bookplate_debounce_deadline,
            self.search_debounce_deadline,
            self.gesture.next_deadline(),
            self.hud.next_hide_deadline(now, hovering_hud),
            status_deadline,
        ]
        .into_iter()
        .flatten()
        {
            earliest_deadline = Some(match earliest_deadline {
                Some(cur) => cur.min(d),
                None => d,
            });
        }

        let loading_active = self.pending_open.is_some() || self.awaiting_first_spread.is_some();
        let ocr_active = !self.ocr_in_flight.is_empty();
        if animating_turn
            || self.camera.is_animating()
            || has_queued_upload
            || hud_animating
            || loading_active
            || ocr_active
        {
            event_loop.set_control_flow(ControlFlow::Poll);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else if let Some(deadline) = earliest_deadline {
            event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
        } else if has_in_flight {
            event_loop.set_control_flow(ControlFlow::WaitUntil(now + Duration::from_millis(40)));
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
    }
}

fn translate_egui_cursor(cursor_icon: egui::CursorIcon) -> Option<CursorIcon> {
    match cursor_icon {
        egui::CursorIcon::None => None,
        egui::CursorIcon::Alias => Some(CursorIcon::Alias),
        egui::CursorIcon::AllScroll => Some(CursorIcon::AllScroll),
        egui::CursorIcon::Cell => Some(CursorIcon::Cell),
        egui::CursorIcon::ContextMenu => Some(CursorIcon::ContextMenu),
        egui::CursorIcon::Copy => Some(CursorIcon::Copy),
        egui::CursorIcon::Crosshair => Some(CursorIcon::Crosshair),
        egui::CursorIcon::Default => Some(CursorIcon::Default),
        egui::CursorIcon::Grab => Some(CursorIcon::Grab),
        egui::CursorIcon::Grabbing => Some(CursorIcon::Grabbing),
        egui::CursorIcon::Help => Some(CursorIcon::Help),
        egui::CursorIcon::Move => Some(CursorIcon::Move),
        egui::CursorIcon::NoDrop => Some(CursorIcon::NoDrop),
        egui::CursorIcon::NotAllowed => Some(CursorIcon::NotAllowed),
        egui::CursorIcon::PointingHand => Some(CursorIcon::Pointer),
        egui::CursorIcon::Progress => Some(CursorIcon::Progress),
        egui::CursorIcon::ResizeHorizontal => Some(CursorIcon::EwResize),
        egui::CursorIcon::ResizeNeSw => Some(CursorIcon::NeswResize),
        egui::CursorIcon::ResizeNwSe => Some(CursorIcon::NwseResize),
        egui::CursorIcon::ResizeVertical => Some(CursorIcon::NsResize),
        egui::CursorIcon::ResizeEast => Some(CursorIcon::EResize),
        egui::CursorIcon::ResizeSouthEast => Some(CursorIcon::SeResize),
        egui::CursorIcon::ResizeSouth => Some(CursorIcon::SResize),
        egui::CursorIcon::ResizeSouthWest => Some(CursorIcon::SwResize),
        egui::CursorIcon::ResizeWest => Some(CursorIcon::WResize),
        egui::CursorIcon::ResizeNorthWest => Some(CursorIcon::NwResize),
        egui::CursorIcon::ResizeNorth => Some(CursorIcon::NResize),
        egui::CursorIcon::ResizeNorthEast => Some(CursorIcon::NeResize),
        egui::CursorIcon::ResizeColumn => Some(CursorIcon::ColResize),
        egui::CursorIcon::ResizeRow => Some(CursorIcon::RowResize),
        egui::CursorIcon::Text => Some(CursorIcon::Text),
        egui::CursorIcon::VerticalText => Some(CursorIcon::VerticalText),
        egui::CursorIcon::Wait => Some(CursorIcon::Wait),
        egui::CursorIcon::ZoomIn => Some(CursorIcon::ZoomIn),
        egui::CursorIcon::ZoomOut => Some(CursorIcon::ZoomOut),
    }
}

fn main() -> Result<()> {
    #[cfg(feature = "demo-capture")]
    {
        let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
        if raw_args.get(1).and_then(|a| a.to_str()) == Some("--capture-demo") {
            if raw_args.len() != 4 {
                anyhow::bail!("usage: bifolia --capture-demo <output_dir> <pdf_path>");
            }
            env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
                .init();
            return demo::run_demo_capture(
                PathBuf::from(&raw_args[2]),
                PathBuf::from(&raw_args[3]),
            );
        }
    }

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

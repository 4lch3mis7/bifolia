mod mesh;
mod renderer;
mod settings;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use book_core::PageCache;
use glam::Vec2;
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
    /// Current curl progress in `[0.0, 1.0]` (`0.0` = flat right, `1.0` = flat left).
    curl_t: f32,
    /// Vertical corner drag bias in `[-1.0, 1.0]`.
    drag_bias: f32,
    /// `true` while the user holds the mouse button dragging a corner.
    dragging: bool,
    /// Target curl value when animating after release or key press.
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

    /// Advance animation; returns `Some(committed)` when finished.
    fn tick(&mut self, now: Instant) -> Option<bool> {
        if self.dragging {
            return None;
        }
        let elapsed = now.duration_since(self.anim_started).as_secs_f32();
        let u = (elapsed / self.anim_duration.max(0.01)).clamp(0.0, 1.0);
        // Smooth cubic ease-in-out.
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
    turn: Option<TurnState>,
}

impl ReaderState {
    fn new(cache: PageCache) -> Self {
        Self {
            cache,
            spread_index: 0,
            turn: None,
        }
    }

    fn current_pages(&self) -> (Option<usize>, Option<usize>) {
        self.cache.layout().pages_for_spread(self.spread_index)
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
        true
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
                        // Left stays current; right reveals next; sheet flips curr_right -> target_left.
                        let stack = base_left_pages + turn.curl_t * 2.0;
                        (
                            curr_left,
                            target_right,
                            Some((curr_right, target_left, turn.curl_t, turn.drag_bias)),
                            stack,
                        )
                    }
                    TurnDirection::Backward => {
                        // Right stays current; left reveals prev; sheet flips target_right -> curr_left.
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

    fn window_title(&self, settings: ReadingSettings, camera: CameraState) -> String {
        let meta = self.cache.metadata();
        let name = meta
            .title
            .as_deref()
            .or_else(|| meta.path.file_name().and_then(|n| n.to_str()))
            .unwrap_or("Book");
        let (left, right) = self.current_pages();
        let page_label = match (left, right) {
            (Some(l), Some(r)) => format!("pp. {}-{} / {}", l + 1, r + 1, meta.page_count),
            (None, Some(r)) => format!("p. {} / {}", r + 1, meta.page_count),
            (Some(l), None) => format!("p. {} / {}", l + 1, meta.page_count),
            (None, None) => "empty".to_string(),
        };
        format!(
            "{name} — {page_label} · {} · {} · {:.0}%  [←/→ turn · +/-/0 zoom · L lamp · [/] angle · T paper · O open]",
            settings.lamp_preset.label(),
            settings.paper_tone.label(),
            camera.target_zoom * 100.0
        )
    }
}

struct BookApp {
    initial_pdf: Option<PathBuf>,
    window: Option<Arc<Window>>,
    renderer: Option<BookRenderer>,
    reader: Option<ReaderState>,
    settings: ReadingSettings,
    camera: CameraState,
    last_dpi_bucket: f32,
    last_frame_time: Instant,
    modifiers: Modifiers,
    cursor_pos: (f64, f64),
    drag_start_x: f64,
    panning: bool,
}

impl BookApp {
    fn new(initial_pdf: Option<PathBuf>) -> Self {
        Self {
            initial_pdf,
            window: None,
            renderer: None,
            reader: None,
            settings: ReadingSettings::default(),
            camera: CameraState::default(),
            last_dpi_bucket: 1.0,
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
                log::info!(
                    "opened '{}' ({} pages, sha256={})",
                    path.display(),
                    cache.metadata().page_count,
                    &cache.metadata().sha256[..12.min(cache.metadata().sha256.len())]
                );
                if let Some(renderer) = self.renderer.as_mut() {
                    renderer.clear_pages();
                }
                self.reader = Some(ReaderState::new(cache));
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
        let dpi_scale = self.camera.dpi_bucket();
        self.last_dpi_bucket = dpi_scale;
        let (pw, ph) = renderer.target_page_pixels(reader.page_aspect(), dpi_scale);
        reader.cache.request_spread(reader.spread_index, pw, ph);
        if let Some(turn) = reader.turn {
            reader.cache.request_spread(turn.target_spread, pw, ph);
        }
    }

    fn maybe_refresh_dpi(&mut self) {
        let bucket = self.camera.dpi_bucket();
        if (bucket - self.last_dpi_bucket).abs() > 0.01 {
            self.request_current_spread();
        }
    }

    fn sync_ready_pages(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_mut(), self.reader.as_mut()) else {
            return;
        };
        let ready = reader.cache.poll_ready();
        if !ready.is_empty() {
            for (key, img) in ready {
                renderer.upload_page(key.index, &img);
            }
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        }
    }

    fn update_title(&self) {
        let Some(win) = self.window.as_ref() else {
            return;
        };
        let title = match self.reader.as_ref() {
            Some(reader) => reader.window_title(self.settings, self.camera),
            None => "3D Book Reader — press O to open a PDF".to_string(),
        };
        win.set_title(&title);
    }

    fn handle_mouse_down(&mut self) {
        let (Some(renderer), Some(reader)) = (self.renderer.as_ref(), self.reader.as_mut()) else {
            return;
        };
        if reader.turn.is_some() {
            return;
        }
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
                self.handle_mouse_move(position.x, position.y);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let scroll_y = match delta {
                    MouseScrollDelta::LineDelta(_, y) => y,
                    MouseScrollDelta::PixelDelta(pos) => (pos.y / 32.0) as f32,
                };
                if scroll_y.abs() > 0.001 {
                    let factor = 1.12_f32.powf(scroll_y.clamp(-4.0, 4.0));
                    self.camera.adjust_zoom(factor);
                    self.maybe_refresh_dpi();
                    self.update_title();
                    if let Some(win) = self.window.as_ref() {
                        win.request_redraw();
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => match (button, state) {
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
            },
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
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
                    Key::Named(NamedKey::Home) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.turn.is_none()
                            && reader.spread_index != 0
                        {
                            reader.spread_index = 0;
                            self.request_current_spread();
                            self.update_title();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::End) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.turn.is_none()
                        {
                            let last = reader.cache.layout().spread_count().saturating_sub(1);
                            if reader.spread_index != last {
                                reader.spread_index = last;
                                self.request_current_spread();
                                self.update_title();
                                if let Some(win) = self.window.as_ref() {
                                    win.request_redraw();
                                }
                            }
                        }
                    }
                    Key::Named(NamedKey::Escape) => {
                        if !self.camera.is_default() {
                            self.camera.reset();
                            self.maybe_refresh_dpi();
                            self.update_title();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        } else {
                            event_loop.exit();
                        }
                    }
                    Key::Character(ref ch) if ch == "+" || ch == "=" => {
                        self.camera.adjust_zoom(1.22);
                        self.maybe_refresh_dpi();
                        self.update_title();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "-" || ch == "_" => {
                        self.camera.adjust_zoom(1.0 / 1.22);
                        self.maybe_refresh_dpi();
                        self.update_title();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch == "0" => {
                        self.camera.reset();
                        self.maybe_refresh_dpi();
                        self.update_title();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
                    }
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("l") => {
                        self.settings.lamp_preset = self.settings.lamp_preset.next();
                        self.update_title();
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
                        self.update_title();
                        if let Some(win) = self.window.as_ref() {
                            win.request_redraw();
                        }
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

                self.sync_ready_pages();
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
                    self.update_title();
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
                    && matches!(renderer.render(&frame), RenderOutcome::Reconfigure)
                {
                    let (w, h) = renderer.size();
                    renderer.resize(w, h);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.sync_ready_pages();
        let animating_turn = self
            .reader
            .as_ref()
            .and_then(|r| r.turn.as_ref())
            .is_some_and(|t| !t.dragging);
        if animating_turn || self.camera.is_animating() {
            event_loop.set_control_flow(ControlFlow::Poll);
            if let Some(win) = self.window.as_ref() {
                win.request_redraw();
            }
        } else {
            event_loop.set_control_flow(ControlFlow::Wait);
        }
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

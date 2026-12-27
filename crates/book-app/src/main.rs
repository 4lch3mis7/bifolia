mod renderer;

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use book_core::PageCache;
use renderer::{FlatRenderer, RenderOutcome};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

struct ReaderState {
    cache: PageCache,
    spread_index: usize,
}

impl ReaderState {
    fn new(cache: PageCache) -> Self {
        Self {
            cache,
            spread_index: 0,
        }
    }

    fn current_pages(&self) -> (Option<usize>, Option<usize>) {
        self.cache.layout().pages_for_spread(self.spread_index)
    }

    fn page_aspect(&self) -> f32 {
        self.cache.metadata().first_page_size.aspect_ratio()
    }

    fn turn_next(&mut self) -> bool {
        let max_spread = self.cache.layout().spread_count().saturating_sub(1);
        if self.spread_index < max_spread {
            self.spread_index += 1;
            true
        } else {
            false
        }
    }

    fn turn_prev(&mut self) -> bool {
        if self.spread_index > 0 {
            self.spread_index -= 1;
            true
        } else {
            false
        }
    }

    fn window_title(&self) -> String {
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
        format!("{name} — {page_label}  [←/→ turn · O open · Esc quit]")
    }
}

struct BookApp {
    initial_pdf: Option<PathBuf>,
    window: Option<Arc<Window>>,
    renderer: Option<FlatRenderer>,
    reader: Option<ReaderState>,
}

impl BookApp {
    fn new(initial_pdf: Option<PathBuf>) -> Self {
        Self {
            initial_pdf,
            window: None,
            renderer: None,
            reader: None,
        }
    }

    fn open_pdf(&mut self, path: PathBuf) {
        match PageCache::open_pdf(path.clone(), 24) {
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
        let (pw, ph) = renderer.target_page_pixels(reader.page_aspect());
        reader.cache.request_spread(reader.spread_index, pw, ph);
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
            Some(reader) => reader.window_title(),
            None => "3D Book Reader — press O to open a PDF".to_string(),
        };
        win.set_title(&title);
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

        let renderer = match FlatRenderer::new(Arc::clone(&window)) {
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
            WindowEvent::KeyboardInput { event, .. } => {
                if event.state != ElementState::Pressed {
                    return;
                }
                match event.logical_key {
                    Key::Named(NamedKey::ArrowRight | NamedKey::PageDown | NamedKey::Space) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.turn_next()
                        {
                            self.request_current_spread();
                            self.update_title();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::ArrowLeft | NamedKey::PageUp) => {
                        if let Some(reader) = self.reader.as_mut()
                            && reader.turn_prev()
                        {
                            self.request_current_spread();
                            self.update_title();
                            if let Some(win) = self.window.as_ref() {
                                win.request_redraw();
                            }
                        }
                    }
                    Key::Named(NamedKey::Home) => {
                        if let Some(reader) = self.reader.as_mut()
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
                        if let Some(reader) = self.reader.as_mut() {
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
                    Key::Named(NamedKey::Escape) => event_loop.exit(),
                    Key::Character(ref ch) if ch.eq_ignore_ascii_case("o") => {
                        self.pick_and_open_pdf();
                    }
                    _ => {}
                }
            }
            WindowEvent::RedrawRequested => {
                self.sync_ready_pages();
                let (left, right, aspect) = match self.reader.as_ref() {
                    Some(r) => {
                        let (l, ri) = r.current_pages();
                        (l, ri, r.page_aspect())
                    }
                    None => (None, None, 8.5 / 11.0),
                };
                if let Some(renderer) = self.renderer.as_mut()
                    && matches!(renderer.render(left, right, aspect), RenderOutcome::Reconfigure)
                {
                    let (w, h) = renderer.size();
                    renderer.resize(w, h);
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        // Non-blocking drain so newly rasterized pages appear immediately without stalling input.
        self.sync_ready_pages();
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

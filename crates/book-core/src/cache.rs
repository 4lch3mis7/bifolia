use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use image::RgbaImage;
use lru::LruCache;

use crate::document::{Document, PageSize, SpreadLayout, TextBox, TocEntry};
use crate::error::{CoreError, Result};
use crate::pdf::{PdfDocument, load_pdfium};

/// Cache lookup key identifying a rasterized page at a specific pixel budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub index: usize,
    pub width: u32,
    pub height: u32,
}

/// Metadata sent back to the UI immediately after a document is opened on the worker thread.
#[derive(Debug, Clone)]
pub struct DocumentMetadata {
    pub path: PathBuf,
    pub sha256: String,
    pub title: Option<String>,
    pub page_count: usize,
    pub first_page_size: PageSize,
    pub toc: Vec<TocEntry>,
}

/// Priority of a rasterization request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Visible,
    Prefetch,
}

enum WorkerCommand {
    Render {
        key: PageKey,
        #[allow(dead_code)]
        priority: Priority,
    },
    ExtractText {
        index: usize,
    },
    Shutdown,
}

enum WorkerEvent {
    Page(RenderedPage),
    TextBoxes {
        index: usize,
        result: Result<Vec<TextBox>>,
    },
}

/// Finished rasterization produced by the background worker thread.
pub struct RenderedPage {
    pub key: PageKey,
    pub result: Result<Arc<RgbaImage>>,
}

/// Non-blocking LRU page cache backed by a dedicated background rasterization thread.
///
/// The render thread never blocks on PDF rasterization: it requests visible and adjacent
/// pages via [`PageCache::request_spread`] and drains completed images each frame via
/// [`PageCache::poll_ready`].
pub struct PageCache {
    metadata: DocumentMetadata,
    layout: SpreadLayout,
    lru: LruCache<PageKey, Arc<RgbaImage>>,
    in_flight: HashSet<PageKey>,
    text_boxes: HashMap<usize, Vec<TextBox>>,
    text_in_flight: HashSet<usize>,
    cmd_tx: Sender<WorkerCommand>,
    res_rx: Receiver<WorkerEvent>,
    worker: Option<JoinHandle<()>>,
}

impl PageCache {
    /// Open a PDF on a dedicated worker thread and start the LRU page cache.
    pub fn open_pdf(path: PathBuf, capacity: usize) -> Result<Self> {
        let cap = NonZeroUsize::new(capacity.max(8)).unwrap_or(NonZeroUsize::MIN);
        let (init_tx, init_rx) = unbounded::<Result<DocumentMetadata>>();
        let (cmd_tx, cmd_rx) = unbounded::<WorkerCommand>();
        let (res_tx, res_rx) = unbounded::<WorkerEvent>();

        let worker_path = path.clone();
        let worker = thread::Builder::new()
            .name("pdf-rasterizer".to_string())
            .spawn(move || {
                let pdfium = match load_pdfium() {
                    Ok(p) => p,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                let doc = match PdfDocument::open(&pdfium, &worker_path) {
                    Ok(d) => d,
                    Err(err) => {
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                let first_page_size = if doc.page_count() > 0 {
                    doc.page_size(0).unwrap_or(PageSize {
                        width: 612.0,
                        height: 792.0,
                    })
                } else {
                    PageSize {
                        width: 612.0,
                        height: 792.0,
                    }
                };
                let meta = DocumentMetadata {
                    path: worker_path,
                    sha256: doc.sha256_hex().to_string(),
                    title: doc.title().map(str::to_string),
                    page_count: doc.page_count(),
                    first_page_size,
                    toc: doc.toc(),
                };
                if init_tx.send(Ok(meta)).is_err() {
                    return;
                }

                worker_loop(&doc, &cmd_rx, &res_tx);
            })?;

        let metadata = init_rx
            .recv()
            .map_err(|_| CoreError::CacheChannelClosed)??;
        let layout = SpreadLayout::new(metadata.page_count);

        Ok(Self {
            metadata,
            layout,
            lru: LruCache::new(cap),
            in_flight: HashSet::new(),
            text_boxes: HashMap::new(),
            text_in_flight: HashSet::new(),
            cmd_tx,
            res_rx,
            worker: Some(worker),
        })
    }

    pub fn metadata(&self) -> &DocumentMetadata {
        &self.metadata
    }

    pub fn layout(&self) -> SpreadLayout {
        self.layout
    }

    /// Look up an exact cached page image.
    pub fn get(&mut self, key: &PageKey) -> Option<Arc<RgbaImage>> {
        self.lru.get(key).cloned()
    }

    /// Return the exact cached image for `index` at `width`/`height`, or the highest-resolution
    /// cached fallback for the same page index so zooming/resizing avoids blank flashes.
    pub fn get_best_for_page(&mut self, index: usize, width: u32, height: u32) -> Option<Arc<RgbaImage>> {
        let exact = PageKey {
            index,
            width,
            height,
        };
        if let Some(img) = self.lru.get(&exact) {
            return Some(Arc::clone(img));
        }

        let mut best_key: Option<PageKey> = None;
        let mut best_area: u64 = 0;
        for (k, _) in self.lru.iter() {
            if k.index == index {
                let area = u64::from(k.width) * u64::from(k.height);
                if area > best_area {
                    best_area = area;
                    best_key = Some(*k);
                }
            }
        }
        best_key.and_then(|k| self.lru.get(&k).cloned())
    }

    /// Request a page at the given pixel budget if it is not already cached or in-flight.
    pub fn request_page(&mut self, index: usize, width: u32, height: u32, priority: Priority) {
        if index >= self.metadata.page_count {
            return;
        }
        let key = PageKey {
            index,
            width: width.max(64),
            height: height.max(64),
        };
        if self.lru.contains(&key) || self.in_flight.contains(&key) {
            return;
        }
        if self.cmd_tx.send(WorkerCommand::Render { key, priority }).is_ok() {
            self.in_flight.insert(key);
        }
    }

    /// Request the current spread immediately and prefetch `current_spread ± 2` pages.
    pub fn request_spread(&mut self, spread_index: usize, width: u32, height: u32) {
        let (left, right) = self.layout.pages_for_spread(spread_index);
        if let Some(idx) = left {
            self.request_page(idx, width, height, Priority::Visible);
        }
        if let Some(idx) = right {
            self.request_page(idx, width, height, Priority::Visible);
        }

        // Prefetch ±2 spreads around the current spread.
        for delta in [-1isize, 1, -2, 2] {
            let target = spread_index as isize + delta;
            if target < 0 {
                continue;
            }
            let target_usize = target as usize;
            if target_usize >= self.layout.spread_count() {
                continue;
            }
            let (p_left, p_right) = self.layout.pages_for_spread(target_usize);
            if let Some(idx) = p_left {
                self.request_page(idx, width, height, Priority::Prefetch);
            }
            if let Some(idx) = p_right {
                self.request_page(idx, width, height, Priority::Prefetch);
            }
        }
    }

    /// Request PDFium text boxes for `index` on the background thread (idempotent).
    pub fn request_text_boxes(&mut self, index: usize) {
        if index >= self.metadata.page_count
            || self.text_boxes.contains_key(&index)
            || self.text_in_flight.contains(&index)
        {
            return;
        }
        if self.cmd_tx.send(WorkerCommand::ExtractText { index }).is_ok() {
            self.text_in_flight.insert(index);
        }
    }

    /// Return cached text boxes for `index`, if extraction has completed.
    pub fn text_boxes(&self, index: usize) -> Option<&[TextBox]> {
        self.text_boxes.get(&index).map(Vec::as_slice)
    }

    /// Drain all finished rasterizations and text extractions without blocking.
    ///
    /// Returns the page keys that finished rasterizing successfully this poll cycle.
    pub fn poll_ready(&mut self) -> Vec<(PageKey, Arc<RgbaImage>)> {
        let mut ready = Vec::new();
        while let Ok(event) = self.res_rx.try_recv() {
            match event {
                WorkerEvent::Page(item) => {
                    self.in_flight.remove(&item.key);
                    match item.result {
                        Ok(img) => {
                            self.lru.put(item.key, Arc::clone(&img));
                            ready.push((item.key, img));
                        }
                        Err(err) => {
                            log::error!("failed to rasterize page {}: {err}", item.key.index);
                        }
                    }
                }
                WorkerEvent::TextBoxes { index, result } => {
                    self.text_in_flight.remove(&index);
                    match result {
                        Ok(boxes) => {
                            self.text_boxes.insert(index, boxes);
                        }
                        Err(err) => {
                            log::warn!("failed to extract text boxes for page {index}: {err}");
                        }
                    }
                }
            }
        }
        ready
    }
}

impl Drop for PageCache {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn worker_loop(doc: &dyn Document, cmd_rx: &Receiver<WorkerCommand>, res_tx: &Sender<WorkerEvent>) {
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCommand::Render { key, .. } => {
                let result = doc.render_page(key.index, key.width, key.height).map(Arc::new);
                if res_tx.send(WorkerEvent::Page(RenderedPage { key, result })).is_err() {
                    break;
                }
            }
            WorkerCommand::ExtractText { index } => {
                let result = doc.extract_text_boxes(index);
                if res_tx.send(WorkerEvent::TextBoxes { index, result }).is_err() {
                    break;
                }
            }
            WorkerCommand::Shutdown => break,
        }
    }
}

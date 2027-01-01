use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use image::RgbaImage;
use lru::LruCache;

use crate::document::{Document, PageSize, PageTextLayer, SearchMatch, SpreadLayout, TocEntry};
use crate::error::{CoreError, Result};
use crate::ocr::{encode_grayscale_png, ocr_render_dimensions};
use crate::pdf::{PdfDocument, load_pdfium};
use crate::text::TextSource;
use pdfium_render::prelude::Pdfium;

/// A single RGBA mipmap level precomputed off the render thread.
#[derive(Debug, Clone)]
pub struct MipLevel {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Complete mipmap chain starting at level 0 (full resolution).
pub type MipChain = Arc<Vec<MipLevel>>;

/// Generate a complete mipmap chain using a fast integer 2×2 box filter.
///
/// Orders of magnitude faster than `image::imageops::resize` with `Triangle`/`Lanczos3`,
/// making it safe to run inside the background worker thread without stalling frame uploads.
pub fn build_mip_chain_box(base: &RgbaImage) -> Vec<MipLevel> {
    let (w0, h0) = base.dimensions();
    let w0 = w0.max(1);
    let h0 = h0.max(1);
    let mip_count = if w0 <= 1 && h0 <= 1 {
        1
    } else {
        (w0.max(h0) as f32).log2().floor() as usize + 1
    };

    let mut levels = Vec::with_capacity(mip_count);
    levels.push(MipLevel {
        width: w0,
        height: h0,
        pixels: base.as_raw().clone(),
    });

    while levels.len() < mip_count {
        let prev = match levels.last() {
            Some(l) => l,
            None => break,
        };
        if prev.width <= 1 && prev.height <= 1 {
            break;
        }
        let nw = (prev.width / 2).max(1);
        let nh = (prev.height / 2).max(1);
        let sw = prev.width as usize;
        let sh = prev.height as usize;
        let src = &prev.pixels;
        let mut dst = vec![0u8; (nw as usize) * (nh as usize) * 4];

        for y in 0..nh as usize {
            let y0 = (y * 2).min(sh - 1);
            let y1 = (y0 + 1).min(sh - 1);
            let row0 = y0 * sw * 4;
            let row1 = y1 * sw * 4;
            let dst_row = y * (nw as usize) * 4;
            for x in 0..nw as usize {
                let x0 = (x * 2).min(sw - 1) * 4;
                let x1 = ((x * 2 + 1).min(sw - 1)) * 4;
                let i00 = row0 + x0;
                let i10 = row0 + x1;
                let i01 = row1 + x0;
                let i11 = row1 + x1;
                let di = dst_row + x * 4;
                for c in 0..4 {
                    let sum = u32::from(src[i00 + c])
                        + u32::from(src[i10 + c])
                        + u32::from(src[i01 + c])
                        + u32::from(src[i11 + c]);
                    dst[di + c] = ((sum + 2) >> 2) as u8;
                }
            }
        }

        levels.push(MipLevel {
            width: nw,
            height: nh,
            pixels: dst,
        });
    }

    levels
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    Prefetch,
    Visible,
}

enum WorkerCommand {
    Open {
        path: PathBuf,
        reply: Sender<Result<DocumentMetadata>>,
    },
    Render {
        key: PageKey,
        priority: Priority,
        generation: u64,
    },
    Search {
        search_id: u64,
        query: String,
        ocr_layers: HashMap<usize, Arc<PageTextLayer>>,
    },
    ExtractTextLayer {
        page_index: usize,
        doc_epoch: u64,
    },
    RenderForOcr {
        page_index: usize,
        doc_epoch: u64,
        generation: u64,
    },
    Shutdown,
}

enum WorkerEvent {
    Page(RenderedPage),
    SearchResults(SearchUpdate),
    TextLayer {
        page_index: usize,
        doc_epoch: u64,
        layer: Arc<PageTextLayer>,
    },
    OcrImage {
        page_index: usize,
        doc_epoch: u64,
        generation: u64,
        result: Result<(Vec<u8>, u32, u32)>,
    },
}

/// High-DPI grayscale PNG rendered by the PDFium worker for offline OCR.
pub struct OcrRenderedImage {
    pub page_index: usize,
    pub generation: u64,
    pub result: Result<(Vec<u8>, u32, u32)>,
}

/// Search results returned asynchronously by the background PDF worker.
#[derive(Debug, Clone)]
pub struct SearchUpdate {
    pub search_id: u64,
    pub query: String,
    pub matches: Vec<SearchMatch>,
}

/// Finished rasterization produced by the background worker thread.
pub struct RenderedPage {
    pub key: PageKey,
    pub generation: u64,
    pub result: Result<(Arc<RgbaImage>, MipChain)>,
}

/// Handle for an in-flight background PDF switch requested via [`PageCache::begin_switch_pdf`].
pub struct PendingSwitch {
    reply_rx: Receiver<Result<DocumentMetadata>>,
}

impl PendingSwitch {
    /// Poll non-blockingly for the switched document's metadata.
    /// Returns `None` while the worker thread is still opening the PDF.
    pub fn try_recv(&self) -> Option<Result<DocumentMetadata>> {
        match self.reply_rx.try_recv() {
            Ok(res) => Some(res),
            Err(crossbeam_channel::TryRecvError::Empty) => None,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                Some(Err(CoreError::CacheChannelClosed))
            }
        }
    }
}

/// Non-blocking LRU page cache backed by a dedicated background rasterization thread.
///
/// Supports generation-based coalescing ("latest wins") so rapid zooming or page turning
/// drops stale work before rasterization or GPU upload, and precomputes 2×2 box mipmaps
/// on the worker thread so the main render thread only calls `queue.write_texture`.
pub struct PageCache {
    metadata: DocumentMetadata,
    layout: SpreadLayout,
    lru: LruCache<PageKey, (Arc<RgbaImage>, MipChain)>,
    in_flight: HashSet<PageKey>,
    ready_queue: VecDeque<(PageKey, Arc<RgbaImage>, MipChain)>,
    text_layers: LruCache<usize, Arc<PageTextLayer>>,
    text_in_flight: HashSet<usize>,
    text_layers_updated: bool,
    ready_ocr_images: VecDeque<OcrRenderedImage>,
    ocr_generation: Arc<AtomicU64>,
    doc_epoch: u64,
    search_generation: u64,
    search_in_flight: bool,
    latest_search: Option<SearchUpdate>,
    generation: u64,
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
        let ocr_generation = Arc::new(AtomicU64::new(0));
        let worker_ocr_gen = Arc::clone(&ocr_generation);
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
                let meta = build_document_metadata(&doc, worker_path);
                if init_tx.send(Ok(meta)).is_err() {
                    return;
                }

                worker_loop(&pdfium, doc, &cmd_rx, &res_tx, &worker_ocr_gen);
            })?;

        let metadata = init_rx
            .recv()
            .map_err(|_| CoreError::CacheChannelClosed)??;
        let layout = SpreadLayout::new(metadata.page_count);

        let text_cap = NonZeroUsize::new(16).unwrap_or(NonZeroUsize::MIN);
        Ok(Self {
            metadata,
            layout,
            lru: LruCache::new(cap),
            in_flight: HashSet::new(),
            ready_queue: VecDeque::new(),
            text_layers: LruCache::new(text_cap),
            text_in_flight: HashSet::new(),
            text_layers_updated: false,
            ready_ocr_images: VecDeque::new(),
            ocr_generation,
            doc_epoch: 0,
            search_generation: 0,
            search_in_flight: false,
            latest_search: None,
            generation: 0,
            cmd_tx,
            res_rx,
            worker: Some(worker),
        })
    }

    /// Begin switching to a different PDF asynchronously on the existing single PDFium worker thread.
    ///
    /// Poll the returned [`PendingSwitch`] and pass any `Ok(metadata)` to [`Self::finish_switch_pdf`].
    /// If opening fails, the previous document remains open and intact.
    pub fn begin_switch_pdf(&self, path: PathBuf) -> Result<PendingSwitch> {
        let (reply_tx, reply_rx) = unbounded::<Result<DocumentMetadata>>();
        self.cmd_tx
            .send(WorkerCommand::Open {
                path,
                reply: reply_tx,
            })
            .map_err(|_| CoreError::CacheChannelClosed)?;
        Ok(PendingSwitch { reply_rx })
    }

    /// Commit metadata from a completed [`PendingSwitch`], clearing caches and stale events.
    pub fn finish_switch_pdf(&mut self, metadata: DocumentMetadata) {
        // Drain any stale events queued from the previous document.
        while self.res_rx.try_recv().is_ok() {}
        self.metadata = metadata.clone();
        self.layout = SpreadLayout::new(metadata.page_count);
        self.lru.clear();
        self.in_flight.clear();
        self.ready_queue.clear();
        self.text_layers.clear();
        self.text_in_flight.clear();
        self.text_layers_updated = false;
        self.ready_ocr_images.clear();
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
        self.latest_search = None;
        self.search_in_flight = false;
        self.generation = self.generation.wrapping_add(1);
        self.search_generation = self.search_generation.wrapping_add(1);
    }

    /// Switch to a different PDF synchronously on the existing single PDFium worker thread.
    ///
    /// Keeps the current document open and intact if opening `path` fails, and avoids
    /// re-initializing PDFium's process-global library bindings.
    pub fn switch_pdf(&mut self, path: PathBuf) -> Result<DocumentMetadata> {
        let pending = self.begin_switch_pdf(path)?;
        let metadata = pending
            .reply_rx
            .recv()
            .map_err(|_| CoreError::CacheChannelClosed)??;
        self.finish_switch_pdf(metadata.clone());
        Ok(metadata)
    }

    pub fn metadata(&self) -> &DocumentMetadata {
        &self.metadata
    }

    pub fn layout(&self) -> SpreadLayout {
        self.layout
    }

    /// Look up an exact cached page image + mipmap chain.
    pub fn get(&mut self, key: &PageKey) -> Option<(Arc<RgbaImage>, MipChain)> {
        self.lru.get(key).cloned()
    }

    /// Whether there are finished pages waiting in the queue or worker result channel.
    pub fn has_pending_uploads(&self) -> bool {
        !self.ready_queue.is_empty() || !self.res_rx.is_empty()
    }

    /// Whether the background worker still has active render, text-extraction, or search jobs.
    pub fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty() || !self.text_in_flight.is_empty() || self.search_in_flight
    }

    /// Look up a cached reading-order [`PageTextLayer`] for `page_index`.
    pub fn get_text_layer(&mut self, page_index: usize) -> Option<Arc<PageTextLayer>> {
        self.text_layers.get(&page_index).cloned()
    }

    /// Lazily request async extraction of `page_index`'s [`PageTextLayer`] on the PDF worker.
    pub fn request_text_layer(&mut self, page_index: usize) {
        if page_index >= self.metadata.page_count
            || self.text_layers.contains(&page_index)
            || self.text_in_flight.contains(&page_index)
        {
            return;
        }
        if self
            .cmd_tx
            .send(WorkerCommand::ExtractTextLayer {
                page_index,
                doc_epoch: self.doc_epoch,
            })
            .is_ok()
        {
            self.text_in_flight.insert(page_index);
        }
    }

    /// Update the worker's cancellation counter so queued stale OCR renders skip immediately.
    pub fn sync_ocr_generation(&self, generation: u64) {
        self.ocr_generation.store(generation, Ordering::Relaxed);
    }

    /// Insert or replace an in-memory [`PageTextLayer`] (e.g., from SQLite cache or fresh OCR).
    pub fn insert_text_layer(&mut self, page_index: usize, layer: Arc<PageTextLayer>) {
        self.text_in_flight.remove(&page_index);
        self.text_layers.put(page_index, layer);
        self.text_layers_updated = true;
    }

    /// Drop cached in-memory OCR layers so changing `ocr_languages` re-runs OCR cleanly.
    pub fn invalidate_ocr_layers(&mut self) {
        let to_remove: Vec<usize> = self
            .text_layers
            .iter()
            .filter(|(_, layer)| layer.source == TextSource::Ocr)
            .map(|(&idx, _)| idx)
            .collect();
        for idx in to_remove {
            self.text_layers.pop(&idx);
        }
    }

    /// Request a ~280 DPI grayscale PNG render on the PDFium worker for OCR.
    pub fn request_ocr_render(&mut self, page_index: usize, generation: u64) {
        if page_index >= self.metadata.page_count {
            return;
        }
        self.ocr_generation.store(generation, Ordering::Relaxed);
        let _ = self.cmd_tx.send(WorkerCommand::RenderForOcr {
            page_index,
            doc_epoch: self.doc_epoch,
            generation,
        });
    }

    /// Pop any finished grayscale PNG renders destined for the OCR worker.
    pub fn take_ocr_images(&mut self) -> Vec<OcrRenderedImage> {
        self.ready_ocr_images.drain(..).collect()
    }

    /// Returns `true` if a new [`PageTextLayer`] arrived since the last call.
    pub fn take_text_layer_updated(&mut self) -> bool {
        std::mem::take(&mut self.text_layers_updated)
    }

    /// Return the exact cached image for `index` at `width`/`height`, or the highest-resolution
    /// cached fallback for the same page index so zooming/resizing avoids blank flashes.
    pub fn get_best_for_page(
        &mut self,
        index: usize,
        width: u32,
        height: u32,
    ) -> Option<Arc<RgbaImage>> {
        let exact = PageKey {
            index,
            width,
            height,
        };
        if let Some((img, _)) = self.lru.get(&exact) {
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
        best_key.and_then(|k| self.lru.get(&k).map(|(img, _)| Arc::clone(img)))
    }

    /// Begin a new request generation, dropping queued stale renders from older spreads/tiers.
    pub fn begin_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight.clear();
        self.ready_queue.clear();
        self.generation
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
        if let Some((img, mips)) = self.lru.get(&key).cloned() {
            // Queue cached hits only if visible so tier switches reuse cached buffers immediately.
            if priority == Priority::Visible {
                self.ready_queue.push_back((key, img, mips));
            }
            return;
        }
        if self.in_flight.contains(&key) {
            return;
        }
        let generation = self.generation;
        if self
            .cmd_tx
            .send(WorkerCommand::Render {
                key,
                priority,
                generation,
            })
            .is_ok()
        {
            self.in_flight.insert(key);
        }
    }

    /// Request the current spread immediately and prefetch `current_spread ± 1` pages.
    pub fn request_spread(&mut self, spread_index: usize, width: u32, height: u32) {
        let (left, right) = self.layout.pages_for_spread(spread_index);
        if let Some(idx) = left {
            self.request_page(idx, width, height, Priority::Visible);
        }
        if let Some(idx) = right {
            self.request_page(idx, width, height, Priority::Visible);
        }

        // Prefetch adjacent spreads around the current spread.
        for delta in [-1isize, 1] {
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

    /// Start an asynchronous full-document case-insensitive search on the background worker.
    /// Returns the new monotonic `search_id`.
    pub fn request_search(&mut self, query: &str) -> u64 {
        self.request_search_with_ocr(query, HashMap::new())
    }

    /// Start an asynchronous search combining native PDF text with cached SQLite OCR layers
    /// for scanned pages whose native text layer is empty/unusable.
    pub fn request_search_with_ocr(
        &mut self,
        query: &str,
        ocr_layers: HashMap<usize, Arc<PageTextLayer>>,
    ) -> u64 {
        self.search_generation = self.search_generation.wrapping_add(1);
        let search_id = self.search_generation;
        if query.trim().is_empty() {
            self.search_in_flight = false;
            self.latest_search = Some(SearchUpdate {
                search_id,
                query: query.to_string(),
                matches: Vec::new(),
            });
            return search_id;
        }
        if self
            .cmd_tx
            .send(WorkerCommand::Search {
                search_id,
                query: query.to_string(),
                ocr_layers,
            })
            .is_ok()
        {
            self.search_in_flight = true;
        }
        search_id
    }

    /// Return the most recent completed search result if its `search_id` matches the active query.
    pub fn take_search_update(&mut self) -> Option<SearchUpdate> {
        self.latest_search.take()
    }

    /// Non-blockingly drain finished worker events, discarding obsolete generations,
    /// and return **at most 1** ready page so GPU uploads never hitch the event loop.
    pub fn poll_one_ready(&mut self) -> Option<(PageKey, Arc<RgbaImage>, MipChain)> {
        while let Ok(event) = self.res_rx.try_recv() {
            match event {
                WorkerEvent::Page(item) => {
                    self.in_flight.remove(&item.key);
                    match item.result {
                        Ok((img, mips)) => {
                            // Always keep finished renders in the LRU for reuse,
                            // but only upload if they belong to the active generation.
                            self.lru
                                .put(item.key, (Arc::clone(&img), Arc::clone(&mips)));
                            if item.generation == self.generation {
                                self.ready_queue.push_back((item.key, img, mips));
                            }
                        }
                        Err(err) => {
                            log::error!("failed to rasterize page {}: {err}", item.key.index);
                        }
                    }
                }
                WorkerEvent::SearchResults(update) => {
                    if update.search_id == self.search_generation {
                        self.search_in_flight = false;
                        self.latest_search = Some(update);
                    }
                }
                WorkerEvent::TextLayer {
                    page_index,
                    doc_epoch,
                    layer,
                } => {
                    if doc_epoch == self.doc_epoch {
                        self.text_in_flight.remove(&page_index);
                        // Don't clobber an already-loaded OCR layer with an empty native re-fetch.
                        let keep_existing_ocr =
                            self.text_layers.peek(&page_index).is_some_and(|existing| {
                                existing.source == TextSource::Ocr
                                    && layer.source == TextSource::Native
                                    && !layer.has_usable_text()
                            });
                        if !keep_existing_ocr {
                            self.text_layers.put(page_index, layer);
                            self.text_layers_updated = true;
                        }
                    }
                }
                WorkerEvent::OcrImage {
                    page_index,
                    doc_epoch,
                    generation,
                    result,
                } => {
                    if doc_epoch == self.doc_epoch
                        && generation == self.ocr_generation.load(Ordering::Relaxed)
                    {
                        self.ready_ocr_images.push_back(OcrRenderedImage {
                            page_index,
                            generation,
                            result,
                        });
                    }
                }
            }
        }
        self.ready_queue.pop_front()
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

fn build_document_metadata(doc: &PdfDocument<'_>, path: PathBuf) -> DocumentMetadata {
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
    DocumentMetadata {
        path,
        sha256: doc.sha256_hex().to_string(),
        title: doc.title().map(str::to_string),
        page_count: doc.page_count(),
        first_page_size,
        toc: doc.toc(),
    }
}

type OcrLayerMap = HashMap<usize, Arc<PageTextLayer>>;
type PendingSearch = (u64, String, OcrLayerMap);

fn worker_loop<'a>(
    pdfium: &'a Pdfium,
    mut doc: PdfDocument<'a>,
    cmd_rx: &Receiver<WorkerCommand>,
    res_tx: &Sender<WorkerEvent>,
    ocr_generation: &AtomicU64,
) {
    let mut latest_gen: u64 = 0;
    let mut latest_search_id: u64 = 0;
    let mut pending_renders: Vec<(PageKey, Priority, u64)> = Vec::new();
    let mut pending_text: VecDeque<(usize, u64)> = VecDeque::new();
    let mut pending_ocr_renders: VecDeque<(usize, u64, u64)> = VecDeque::new();
    let mut pending_search: Option<PendingSearch> = None;
    let mut text_cache: HashMap<usize, Arc<PageTextLayer>> = HashMap::new();

    loop {
        // Block only when completely idle; otherwise drain immediately to coalesce latest wins.
        if pending_renders.is_empty()
            && pending_text.is_empty()
            && pending_ocr_renders.is_empty()
            && pending_search.is_none()
        {
            match cmd_rx.recv() {
                Ok(cmd) => {
                    if !enqueue_worker_cmd(
                        cmd,
                        pdfium,
                        &mut doc,
                        &mut text_cache,
                        &mut latest_gen,
                        &mut latest_search_id,
                        &mut pending_renders,
                        &mut pending_text,
                        &mut pending_ocr_renders,
                        &mut pending_search,
                    ) {
                        break;
                    }
                }
                Err(_) => break,
            }
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            if !enqueue_worker_cmd(
                cmd,
                pdfium,
                &mut doc,
                &mut text_cache,
                &mut latest_gen,
                &mut latest_search_id,
                &mut pending_renders,
                &mut pending_text,
                &mut pending_ocr_renders,
                &mut pending_search,
            ) {
                return;
            }
        }

        // Drop all stale render requests from earlier generations before starting rasterization.
        pending_renders.retain(|&(_, _, g)| g == latest_gen);
        let cur_ocr_gen = ocr_generation.load(Ordering::Relaxed);
        pending_ocr_renders.retain(|&(_, _, g)| g == cur_ocr_gen);

        // Prioritize visible/prefetch page renders, then interactive text-layer extraction,
        // then open-spread OCR grayscale renders, before full-document search.
        if let Some(pos) = pending_renders
            .iter()
            .position(|&(_, p, _)| p == Priority::Visible)
            .or_else(|| (!pending_renders.is_empty()).then_some(0))
        {
            let (key, _priority, generation) = pending_renders.remove(pos);
            let result = doc
                .render_page(key.index, key.width, key.height)
                .map(|img| {
                    let mips = Arc::new(build_mip_chain_box(&img));
                    (Arc::new(img), mips)
                });
            if res_tx
                .send(WorkerEvent::Page(RenderedPage {
                    key,
                    generation,
                    result,
                }))
                .is_err()
            {
                break;
            }
        } else if let Some((page_index, doc_epoch)) = pending_text.pop_front() {
            let layer = text_cache
                .entry(page_index)
                .or_insert_with(|| {
                    Arc::new(doc.extract_text_layer(page_index).unwrap_or_else(|err| {
                        log::warn!("failed to extract text layer for page {page_index}: {err}");
                        PageTextLayer::empty(page_index)
                    }))
                })
                .clone();
            if res_tx
                .send(WorkerEvent::TextLayer {
                    page_index,
                    doc_epoch,
                    layer,
                })
                .is_err()
            {
                break;
            }
        } else if let Some((page_index, doc_epoch, generation)) = pending_ocr_renders.pop_front() {
            if generation != ocr_generation.load(Ordering::Relaxed) {
                continue;
            }
            let result = doc.page_size(page_index).and_then(|size| {
                let (px_w, px_h) = ocr_render_dimensions(size.width, size.height);
                let img = doc.render_page(page_index, px_w, px_h)?;
                encode_grayscale_png(&img)
            });
            if res_tx
                .send(WorkerEvent::OcrImage {
                    page_index,
                    doc_epoch,
                    generation,
                    result,
                })
                .is_err()
            {
                break;
            }
        } else if let Some((search_id, query, ocr_layers)) = pending_search.take() {
            if search_id != latest_search_id {
                continue;
            }
            let page_count = doc.page_count();
            let mut all_matches = Vec::new();
            let mut superseded = false;

            for page_idx in 0..page_count {
                // Check for newer search keystrokes, urgent renders, or selection text requests.
                while let Ok(cmd) = cmd_rx.try_recv() {
                    if !enqueue_worker_cmd(
                        cmd,
                        pdfium,
                        &mut doc,
                        &mut text_cache,
                        &mut latest_gen,
                        &mut latest_search_id,
                        &mut pending_renders,
                        &mut pending_text,
                        &mut pending_ocr_renders,
                        &mut pending_search,
                    ) {
                        return;
                    }
                }
                if search_id != latest_search_id
                    || !pending_renders.is_empty()
                    || !pending_text.is_empty()
                    || !pending_ocr_renders.is_empty()
                {
                    if search_id == latest_search_id && pending_search.is_none() {
                        pending_search = Some((search_id, query.clone(), ocr_layers.clone()));
                    }
                    superseded = true;
                    break;
                }

                let native_layer = text_cache
                    .entry(page_idx)
                    .or_insert_with(|| {
                        Arc::new(
                            doc.extract_text_layer(page_idx)
                                .unwrap_or_else(|_| PageTextLayer::empty(page_idx)),
                        )
                    })
                    .clone();
                let effective_layer = if native_layer.has_usable_text() {
                    native_layer
                } else if let Some(ocr_layer) = ocr_layers.get(&page_idx) {
                    Arc::clone(ocr_layer)
                } else {
                    native_layer
                };
                for rects in effective_layer.find_matches(&query) {
                    all_matches.push(SearchMatch {
                        page_index: page_idx,
                        rects,
                    });
                }
            }

            if !superseded
                && res_tx
                    .send(WorkerEvent::SearchResults(SearchUpdate {
                        search_id,
                        query,
                        matches: all_matches,
                    }))
                    .is_err()
            {
                break;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn enqueue_worker_cmd<'a>(
    cmd: WorkerCommand,
    pdfium: &'a Pdfium,
    doc: &mut PdfDocument<'a>,
    text_cache: &mut HashMap<usize, Arc<PageTextLayer>>,
    latest_gen: &mut u64,
    latest_search_id: &mut u64,
    pending_renders: &mut Vec<(PageKey, Priority, u64)>,
    pending_text: &mut VecDeque<(usize, u64)>,
    pending_ocr_renders: &mut VecDeque<(usize, u64, u64)>,
    pending_search: &mut Option<PendingSearch>,
) -> bool {
    match cmd {
        WorkerCommand::Open { path, reply } => {
            match PdfDocument::open(pdfium, &path) {
                Ok(new_doc) => {
                    let meta = build_document_metadata(&new_doc, path);
                    *doc = new_doc;
                    text_cache.clear();
                    pending_renders.clear();
                    pending_text.clear();
                    pending_ocr_renders.clear();
                    *pending_search = None;
                    *latest_gen = latest_gen.wrapping_add(1);
                    *latest_search_id = latest_search_id.wrapping_add(1);
                    let _ = reply.send(Ok(meta));
                }
                Err(err) => {
                    let _ = reply.send(Err(err));
                }
            }
            true
        }
        WorkerCommand::Render {
            key,
            priority,
            generation,
        } => {
            if generation > *latest_gen {
                *latest_gen = generation;
                pending_renders.clear();
            }
            if generation == *latest_gen {
                if let Some(existing) = pending_renders
                    .iter_mut()
                    .find(|(k, _, _)| k.index == key.index)
                {
                    existing.0 = key;
                    existing.1 = existing.1.max(priority);
                } else {
                    pending_renders.push((key, priority, generation));
                }
            }
            true
        }
        WorkerCommand::Search {
            search_id,
            query,
            ocr_layers,
        } => {
            if search_id >= *latest_search_id {
                *latest_search_id = search_id;
                *pending_search = Some((search_id, query, ocr_layers));
            }
            true
        }
        WorkerCommand::ExtractTextLayer {
            page_index,
            doc_epoch,
        } => {
            if !pending_text.contains(&(page_index, doc_epoch)) {
                pending_text.push_back((page_index, doc_epoch));
            }
            true
        }
        WorkerCommand::RenderForOcr {
            page_index,
            doc_epoch,
            generation,
        } => {
            if !pending_ocr_renders.contains(&(page_index, doc_epoch, generation)) {
                pending_ocr_renders.push_back((page_index, doc_epoch, generation));
            }
            true
        }
        WorkerCommand::Shutdown => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_mip_chain_reduces_dimensions_to_one() {
        let img = RgbaImage::from_pixel(16, 12, image::Rgba([200, 100, 50, 255]));
        let chain = build_mip_chain_box(&img);
        assert_eq!(chain[0].width, 16);
        assert_eq!(chain[0].height, 12);
        assert_eq!(chain[1].width, 8);
        assert_eq!(chain[1].height, 6);
        let last = chain.last().unwrap();
        assert_eq!(last.width, 1);
        assert_eq!(last.height, 1);
        assert_eq!(last.pixels, vec![200, 100, 50, 255]);
    }
}

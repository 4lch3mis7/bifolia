use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use image::RgbaImage;
use lru::LruCache;

use crate::document::{Document, PageSize, PageTextLayer, SpreadLayout, TocEntry};
use crate::error::{CoreError, Result};
use crate::pdf::{PdfDocument, load_pdfium};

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
    Render {
        key: PageKey,
        priority: Priority,
        generation: u64,
    },
    ExtractText {
        index: usize,
    },
    Shutdown,
}

enum WorkerEvent {
    Page(RenderedPage),
    TextLayer {
        index: usize,
        result: Result<PageTextLayer>,
    },
}

/// Finished rasterization produced by the background worker thread.
pub struct RenderedPage {
    pub key: PageKey,
    pub generation: u64,
    pub result: Result<(Arc<RgbaImage>, MipChain)>,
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
    text_layers: HashMap<usize, PageTextLayer>,
    text_in_flight: HashSet<usize>,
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
            ready_queue: VecDeque::new(),
            text_layers: HashMap::new(),
            text_in_flight: HashSet::new(),
            generation: 0,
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

    /// Look up an exact cached page image + mipmap chain.
    pub fn get(&mut self, key: &PageKey) -> Option<(Arc<RgbaImage>, MipChain)> {
        self.lru.get(key).cloned()
    }

    /// Whether there are finished pages waiting in the queue or worker result channel.
    pub fn has_pending_uploads(&self) -> bool {
        !self.ready_queue.is_empty() || !self.res_rx.is_empty()
    }

    /// Whether the background worker still has active render jobs for this generation.
    pub fn has_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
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

    /// Request PDFium reading-order char/word text layer for `index` on the background thread.
    pub fn request_text_layer(&mut self, index: usize) {
        if index >= self.metadata.page_count
            || self.text_layers.contains_key(&index)
            || self.text_in_flight.contains(&index)
        {
            return;
        }
        if self
            .cmd_tx
            .send(WorkerCommand::ExtractText { index })
            .is_ok()
        {
            self.text_in_flight.insert(index);
        }
    }

    /// Return the cached reading-order text layer for `index`, if extraction completed.
    pub fn text_layer(&self, index: usize) -> Option<&PageTextLayer> {
        self.text_layers.get(&index)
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
                WorkerEvent::TextLayer { index, result } => {
                    self.text_in_flight.remove(&index);
                    match result {
                        Ok(layer) => {
                            self.text_layers.insert(index, layer);
                        }
                        Err(err) => {
                            log::warn!("failed to extract text layer for page {index}: {err}");
                        }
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

fn worker_loop(doc: &dyn Document, cmd_rx: &Receiver<WorkerCommand>, res_tx: &Sender<WorkerEvent>) {
    let mut latest_gen: u64 = 0;
    let mut pending_renders: Vec<(PageKey, Priority, u64)> = Vec::new();
    let mut pending_texts: VecDeque<usize> = VecDeque::new();

    loop {
        // Block only when completely idle; otherwise drain immediately to coalesce latest wins.
        if pending_renders.is_empty() && pending_texts.is_empty() {
            match cmd_rx.recv() {
                Ok(cmd) => {
                    if !enqueue_worker_cmd(
                        cmd,
                        &mut latest_gen,
                        &mut pending_renders,
                        &mut pending_texts,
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
                &mut latest_gen,
                &mut pending_renders,
                &mut pending_texts,
            ) {
                return;
            }
        }

        // Drop all stale render requests from earlier generations before starting rasterization.
        pending_renders.retain(|&(_, _, g)| g == latest_gen);

        // Prioritize visible pages before prefetch, then text boxes.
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
        } else if let Some(index) = pending_texts.pop_front() {
            let result = doc.extract_text_layer(index);
            if res_tx
                .send(WorkerEvent::TextLayer { index, result })
                .is_err()
            {
                break;
            }
        }
    }
}

fn enqueue_worker_cmd(
    cmd: WorkerCommand,
    latest_gen: &mut u64,
    pending_renders: &mut Vec<(PageKey, Priority, u64)>,
    pending_texts: &mut VecDeque<usize>,
) -> bool {
    match cmd {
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
                // Coalesce duplicate requests for the same page index inside this generation,
                // keeping the latest size and highest priority.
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
        WorkerCommand::ExtractText { index } => {
            if !pending_texts.contains(&index) {
                pending_texts.push_back(index);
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

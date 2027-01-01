use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::thread::{self, JoinHandle};

use book_core::{PageTextLayer, parse_tesseract_tsv, run_tesseract_tsv};

/// Queued OCR task dispatched to the dedicated background OCR worker thread.
pub struct OcrJob {
    pub book_hash: String,
    pub page_index: usize,
    pub lang: String,
    pub binary_path: PathBuf,
    pub png_bytes: Vec<u8>,
    pub img_w: u32,
    pub img_h: u32,
    pub generation: u64,
}

/// Completed (or cancelled/failed) OCR result sent back to the UI thread.
pub struct OcrResult {
    pub book_hash: String,
    pub page_index: usize,
    pub lang: String,
    pub generation: u64,
    /// `Ok(None)` indicates the job was cancelled because `ocr_generation` advanced.
    pub result: Result<Option<PageTextLayer>, String>,
}

enum OcrCommand {
    Run(OcrJob),
    Shutdown,
}

/// Dedicated background OCR worker with immediate atomic-generation cancellation.
pub struct OcrWorker {
    cmd_tx: Sender<OcrCommand>,
    res_rx: Receiver<OcrResult>,
    handle: Option<JoinHandle<()>>,
}

impl OcrWorker {
    pub fn new(cancel_gen: Arc<AtomicU64>) -> Self {
        let (cmd_tx, cmd_rx) = channel::<OcrCommand>();
        let (res_tx, res_rx) = channel::<OcrResult>();

        let handle = thread::Builder::new()
            .name("ocr-worker".to_string())
            .spawn(move || {
                while let Ok(cmd) = cmd_rx.recv() {
                    let OcrCommand::Run(job) = cmd else {
                        break;
                    };
                    if cancel_gen.load(Ordering::Relaxed) != job.generation {
                        continue;
                    }
                    let result = run_tesseract_tsv(
                        &job.binary_path,
                        &job.png_bytes,
                        &job.lang,
                        &cancel_gen,
                        job.generation,
                    )
                    .map(|maybe_tsv| {
                        maybe_tsv.map(|tsv| {
                            parse_tesseract_tsv(&tsv, job.img_w, job.img_h, job.page_index)
                        })
                    });
                    if res_tx
                        .send(OcrResult {
                            book_hash: job.book_hash,
                            page_index: job.page_index,
                            lang: job.lang,
                            generation: job.generation,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .ok();

        Self {
            cmd_tx,
            res_rx,
            handle,
        }
    }

    pub fn submit(&self, job: OcrJob) {
        let _ = self.cmd_tx.send(OcrCommand::Run(job));
    }

    pub fn drain_results(&self) -> Vec<OcrResult> {
        let mut out = Vec::new();
        while let Ok(res) = self.res_rx.try_recv() {
            out.push(res);
        }
        out
    }
}

impl Drop for OcrWorker {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(OcrCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

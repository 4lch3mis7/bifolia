use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, GrayImage, ImageEncoder, RgbaImage};

use crate::error::{CoreError, Result};
use crate::text::{PageTextLayer, TextRect, TextSource, TextWord};

/// Preferred OCR traineddata packs auto-selected when installed and `ocr_languages` is unset.
pub const PREFERRED_OCR_LANGS: &[&str] = &["eng", "nep", "san", "hin"];
/// Target resolution for OCR rasterization.
pub const OCR_TARGET_DPI: f32 = 280.0;
/// Hard pixel ceiling on the longest side of an OCR raster to bound CPU/memory usage.
pub const OCR_MAX_DIM_PX: u32 = 2800;
/// Minimum Tesseract word confidence (0..=100) accepted into the text layer.
pub const OCR_MIN_CONF: f32 = 20.0;

/// Detected local `tesseract` binary and its installed traineddata language codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrCapabilities {
    pub binary_path: PathBuf,
    pub installed_langs: Vec<String>,
}

impl OcrCapabilities {
    /// Resolve the active `-l <lang>` string from optional user config.
    ///
    /// - `Some(custom)` (non-empty): validates each `+`-separated code against `installed_langs`.
    /// - `None` (or blank): selects the installed intersection of `["eng", "nep", "san", "hin"]`,
    ///   falling back to `"eng"` or the first installed language.
    pub fn resolve_lang(&self, configured: Option<&str>) -> std::result::Result<String, String> {
        if let Some(raw) = configured {
            let parts: Vec<&str> = raw
                .split('+')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if !parts.is_empty() {
                let missing: Vec<&str> = parts
                    .iter()
                    .copied()
                    .filter(|req| !self.installed_langs.iter().any(|inst| inst == req))
                    .collect();
                if !missing.is_empty() {
                    return Err(format!(
                        "Missing Tesseract language pack(s): {}",
                        missing.join(", ")
                    ));
                }
                return Ok(parts.join("+"));
            }
        }

        let preferred: Vec<&str> = PREFERRED_OCR_LANGS
            .iter()
            .copied()
            .filter(|pref| self.installed_langs.iter().any(|inst| inst == pref))
            .collect();
        if !preferred.is_empty() {
            return Ok(preferred.join("+"));
        }
        if self.installed_langs.iter().any(|l| l == "eng") {
            return Ok("eng".to_string());
        }
        if let Some(first) = self.installed_langs.first() {
            return Ok(first.clone());
        }
        Err("No Tesseract language packs installed".to_string())
    }

    /// Return the default auto-selected language string for UI pre-fill.
    pub fn default_lang_string(&self) -> String {
        self.resolve_lang(None)
            .unwrap_or_else(|_| "eng".to_string())
    }
}

/// Probe `tesseract` once lazily and cache the result for the process lifetime.
pub fn detect_ocr_capabilities() -> Option<&'static OcrCapabilities> {
    static CAPS: OnceLock<Option<OcrCapabilities>> = OnceLock::new();
    CAPS.get_or_init(probe_tesseract).as_ref()
}

fn candidate_tesseract_paths() -> Vec<PathBuf> {
    #[allow(unused_mut)]
    let mut candidates = vec![PathBuf::from("tesseract")];
    #[cfg(target_os = "macos")]
    {
        candidates.push(PathBuf::from("/opt/homebrew/bin/tesseract"));
        candidates.push(PathBuf::from("/usr/local/bin/tesseract"));
    }
    #[cfg(target_os = "windows")]
    {
        candidates.push(PathBuf::from(
            r"C:\Program Files\Tesseract-OCR\tesseract.exe",
        ));
        candidates.push(PathBuf::from(
            r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe",
        ));
    }
    candidates
}

fn new_tesseract_command(binary: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(binary);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Discover a working `tesseract` executable and parse `tesseract --list-langs`.
pub fn probe_tesseract() -> Option<OcrCapabilities> {
    for candidate in candidate_tesseract_paths() {
        let Ok(output) = new_tesseract_command(&candidate)
            .arg("--list-langs")
            .stdin(Stdio::null())
            .output()
        else {
            continue;
        };
        if !output.status.success() {
            continue;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut langs = parse_list_langs(&stdout);
        if langs.is_empty() {
            langs = parse_list_langs(&stderr);
        }
        log::info!(
            "detected tesseract at '{}' ({} langs: {})",
            candidate.display(),
            langs.len(),
            langs.join(", ")
        );
        return Some(OcrCapabilities {
            binary_path: candidate,
            installed_langs: langs,
        });
    }
    log::info!("tesseract not found in PATH or standard platform locations");
    None
}

fn parse_list_langs(output: &str) -> Vec<String> {
    let mut langs = Vec::new();
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // Skip header line like: `List of available languages in "..." (4):`
        if trimmed.starts_with("List of available languages") || trimmed.ends_with(':') {
            continue;
        }
        if !langs.iter().any(|existing: &String| existing == trimmed) {
            langs.push(trimmed.to_string());
        }
    }
    langs.sort();
    langs
}

/// Compute OCR raster dimensions (~280 DPI, preserving aspect ratio, capped at `2800` px max edge).
pub fn ocr_render_dimensions(page_w_pt: f32, page_h_pt: f32) -> (u32, u32) {
    let pw = if page_w_pt.is_finite() && page_w_pt > 1.0 {
        page_w_pt
    } else {
        612.0
    };
    let ph = if page_h_pt.is_finite() && page_h_pt > 1.0 {
        page_h_pt
    } else {
        792.0
    };
    let scale = OCR_TARGET_DPI / 72.0;
    let mut w = pw * scale;
    let mut h = ph * scale;
    let max_side = w.max(h);
    let max_cap = OCR_MAX_DIM_PX as f32;
    if max_side > max_cap {
        let fit = max_cap / max_side;
        w *= fit;
        h *= fit;
    }
    (
        w.round().clamp(64.0, max_cap) as u32,
        h.round().clamp(64.0, max_cap) as u32,
    )
}

/// Convert an RGBA page render into an in-memory 8-bit grayscale PNG without temp files.
pub fn encode_grayscale_png(rgba: &RgbaImage) -> Result<(Vec<u8>, u32, u32)> {
    let (w, h) = rgba.dimensions();
    let gray = GrayImage::from_fn(w, h, |x, y| {
        let px = rgba.get_pixel(x, y);
        let luma =
            (77u32 * u32::from(px[0]) + 150u32 * u32::from(px[1]) + 29u32 * u32::from(px[2]) + 128)
                >> 8;
        image::Luma([luma as u8])
    });

    let mut png_bytes = Vec::new();
    let mut cursor = Cursor::new(&mut png_bytes);
    PngEncoder::new(&mut cursor)
        .write_image(gray.as_raw(), w, h, ExtendedColorType::L8)
        .map_err(|err| CoreError::Storage(format!("failed to encode OCR grayscale PNG: {err}")))?;
    Ok((png_bytes, w, h))
}

/// Run `tesseract stdin stdout -l <lang> --psm 3 tsv` with zero temp files and cancellation.
///
/// Returns `Ok(None)` if cancelled via `cancel_gen != expected_gen`, `Ok(Some(tsv))` on success,
/// or `Err(message)` on process/language failure.
pub fn run_tesseract_tsv(
    binary: &Path,
    png_bytes: &[u8],
    lang: &str,
    cancel_gen: &AtomicU64,
    expected_gen: u64,
) -> std::result::Result<Option<String>, String> {
    if cancel_gen.load(Ordering::Relaxed) != expected_gen {
        return Ok(None);
    }

    let mut child = new_tesseract_command(binary)
        .args(["stdin", "stdout", "-l", lang, "--psm", "3", "tsv"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to start tesseract: {err}"))?;

    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (status, stdout_bytes, stderr_bytes, cancelled) = thread::scope(|scope| {
        let writer = scope.spawn(move || {
            if let Some(mut s) = stdin {
                let _ = s.write_all(png_bytes);
                let _ = s.flush();
            }
        });
        let out_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stdout {
                let _ = s.read_to_end(&mut buf);
            }
            buf
        });
        let err_reader = scope.spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = stderr {
                let _ = s.read_to_end(&mut buf);
            }
            buf
        });

        let mut cancelled = false;
        let exit_status = loop {
            if cancel_gen.load(Ordering::Relaxed) != expected_gen {
                cancelled = true;
                let _ = child.kill();
                break child.wait();
            }
            match child.try_wait() {
                Ok(Some(st)) => break Ok(st),
                Ok(None) => thread::sleep(Duration::from_millis(40)),
                Err(err) => break Err(err),
            }
        };

        let _ = writer.join();
        let stdout_bytes = out_reader.join().unwrap_or_default();
        let stderr_bytes = err_reader.join().unwrap_or_default();
        (exit_status, stdout_bytes, stderr_bytes, cancelled)
    });

    if cancelled {
        return Ok(None);
    }

    let status = status.map_err(|err| format!("tesseract wait failed: {err}"))?;
    if !status.success() {
        let stderr_msg = String::from_utf8_lossy(&stderr_bytes);
        let detail = stderr_msg
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("unknown error");
        return Err(format!("OCR failed ({lang}): {detail}"));
    }

    Ok(Some(String::from_utf8_lossy(&stdout_bytes).into_owned()))
}

/// Parse Tesseract 12-column TSV output into a word-level [`PageTextLayer`] (`TextSource::Ocr`).
///
/// Keeps only word rows (`level == 5`), `conf >= 20.0`, `width > 0`, `height > 0`, and non-empty
/// trimmed text. Assigns collision-free sequential `block_id` and `line_id` values mapped from
/// `(block_num, par_num)` and `(block_num, par_num, line_num)`.
pub fn parse_tesseract_tsv(tsv: &str, img_w: u32, img_h: u32, page_index: usize) -> PageTextLayer {
    let w = img_w.max(1) as f32;
    let h = img_h.max(1) as f32;

    let mut words = Vec::new();
    let mut block_ids: HashMap<(i32, i32), u32> = HashMap::new();
    let mut line_ids: HashMap<(i32, i32, i32), u32> = HashMap::new();

    for (line_no, raw_line) in tsv.lines().enumerate() {
        if line_no == 0 && raw_line.starts_with("level\t") {
            continue;
        }
        let cols: Vec<&str> = raw_line.split('\t').collect();
        if cols.len() < 12 {
            continue;
        }
        let Ok(level) = cols[0].trim().parse::<i32>() else {
            continue;
        };
        if level != 5 {
            continue;
        }
        let (Ok(block_num), Ok(par_num), Ok(line_num)) = (
            cols[2].trim().parse::<i32>(),
            cols[3].trim().parse::<i32>(),
            cols[4].trim().parse::<i32>(),
        ) else {
            continue;
        };
        let (Ok(left), Ok(top), Ok(bw), Ok(bh), Ok(conf)) = (
            cols[6].trim().parse::<f32>(),
            cols[7].trim().parse::<f32>(),
            cols[8].trim().parse::<f32>(),
            cols[9].trim().parse::<f32>(),
            cols[10].trim().parse::<f32>(),
        ) else {
            continue;
        };
        if !conf.is_finite() || conf < OCR_MIN_CONF || bw <= 0.0 || bh <= 0.0 {
            continue;
        }
        let text = cols[11..].join("\t");
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }

        let next_block = block_ids.len() as u32;
        let block_id = *block_ids.entry((block_num, par_num)).or_insert(next_block);
        let next_line = line_ids.len() as u32;
        let line_id = *line_ids
            .entry((block_num, par_num, line_num))
            .or_insert(next_line);

        let rect = TextRect::new(left / w, top / h, (left + bw) / w, (top + bh) / h);
        words.push(TextWord {
            rect,
            text: trimmed.to_string(),
            line_id,
            block_id,
            char_rects: Vec::new(),
        });
    }

    PageTextLayer {
        page_index,
        words,
        source: TextSource::Ocr,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_preferred_and_explicit_ocr_languages() {
        let multi = OcrCapabilities {
            binary_path: PathBuf::from("tesseract"),
            installed_langs: vec![
                "eng".to_string(),
                "fra".to_string(),
                "hin".to_string(),
                "nep".to_string(),
                "san".to_string(),
            ],
        };
        assert_eq!(multi.resolve_lang(None).unwrap(), "eng+nep+san+hin");
        assert_eq!(multi.resolve_lang(Some("eng+fra")).unwrap(), "eng+fra");
        assert!(multi.resolve_lang(Some("eng+jpn")).is_err());

        let minimal = OcrCapabilities {
            binary_path: PathBuf::from("tesseract"),
            installed_langs: vec!["eng".to_string()],
        };
        assert_eq!(minimal.resolve_lang(None).unwrap(), "eng");

        let other = OcrCapabilities {
            binary_path: PathBuf::from("tesseract"),
            installed_langs: vec!["deu".to_string()],
        };
        assert_eq!(other.resolve_lang(None).unwrap(), "deu");
    }

    #[test]
    fn parses_tsv_filters_noise_merges_lines_and_handles_devanagari() {
        let tsv = "\
level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext
1\t1\t0\t0\t0\t0\t0\t0\t1000\t2000\t-1\t
4\t1\t1\t1\t1\t0\t100\t200\t500\t40\t-1\t
5\t1\t1\t1\t1\t1\t100\t200\t120\t40\t92.5\tसंगीत
5\t1\t1\t1\t1\t2\t240\t200\t140\t40\t88.0\tविशारद
5\t1\t1\t1\t1\t3\t400\t200\t20\t40\t12.0\t.
5\t1\t1\t1\t1\t4\t430\t200\t0\t40\t95.0\tbadw
5\t1\t1\t1\t1\t5\t440\t200\t50\t40\t95.0\t   
5\t1\t1\t1\t2\t1\t100\t280\t180\t40\t84.0\tChapter
5\t1\t1\t2\t1\t1\t100\t400\t160\t40\t91.0\tIntro
5\t1\t2\t1\t1\t1\t600\t200\t150\t40\t90.0\tRightCol
malformed\trow
";
        let layer = parse_tesseract_tsv(tsv, 1000, 2000, 7);
        assert_eq!(layer.page_index, 7);
        assert_eq!(layer.source, TextSource::Ocr);
        assert_eq!(layer.words.len(), 5);
        assert!(layer.words.iter().all(|w| w.char_rects.is_empty()));

        // Same line merged cleanly into a single continuous band.
        assert_eq!(layer.words[0].text, "संगीत");
        assert_eq!(layer.words[1].text, "विशारद");
        assert_eq!(layer.words[0].block_id, layer.words[1].block_id);
        assert_eq!(layer.words[0].line_id, layer.words[1].line_id);

        // Separate paragraph and column get distinct block_id/line_id (no accidental merge).
        assert_ne!(layer.words[1].line_id, layer.words[2].line_id);
        assert_eq!(layer.words[1].block_id, layer.words[2].block_id);
        assert_ne!(layer.words[2].block_id, layer.words[3].block_id);
        assert_ne!(layer.words[0].block_id, layer.words[4].block_id);

        let rects = layer.range_rects(layer.first_pos().unwrap(), layer.last_pos().unwrap());
        assert_eq!(rects.len(), 4);
        assert!((rects[0].u0 - 0.10).abs() < 1e-5);
        assert!((rects[0].v0 - 0.10).abs() < 1e-5);
        assert!((rects[0].u1 - 0.38).abs() < 1e-5);
        assert!((rects[0].v1 - 0.12).abs() < 1e-5);

        let text = layer.extract_text(layer.first_pos().unwrap(), layer.last_pos().unwrap());
        assert_eq!(text, "संगीत विशारद\nChapter\nIntro\nRightCol");

        // Search works transparently on Devanagari OCR output.
        let found = layer.find_matches("विशारद");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].len(), 1);
    }

    #[test]
    fn ocr_render_dimensions_clamps_long_edge_preserving_aspect() {
        let (w, h) = ocr_render_dimensions(612.0, 792.0); // US Letter at 280 DPI -> ~2380 x 3080 -> clamped
        assert_eq!(h, OCR_MAX_DIM_PX);
        assert!((w as f32 / h as f32 - 612.0 / 792.0).abs() < 0.01);

        let (sw, sh) = ocr_render_dimensions(300.0, 400.0);
        assert!(sw < OCR_MAX_DIM_PX && sh < OCR_MAX_DIM_PX);
        assert!((sh as f32 - 400.0 * OCR_TARGET_DPI / 72.0).abs() <= 1.0);
    }

    #[test]
    fn parse_list_langs_skips_header_and_sorts() {
        let raw = "List of available languages in \"/usr/share/tessdata/\" (3):\nsan\neng\nhin\n";
        assert_eq!(parse_list_langs(raw), vec!["eng", "hin", "san"]);
    }
}

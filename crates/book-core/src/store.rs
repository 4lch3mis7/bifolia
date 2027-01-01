use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};
use crate::highlight::{HighlightColor, TextHighlight};
use crate::text::{PageTextLayer, TextRect, TextSource, TextWord};

/// Crafted visual reading moods coordinating desk lamp warmth, intensity,
/// ambient fill, and paper stock tone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReadingMood {
    #[default]
    WarmStudy,
    EveningLamp,
    Daylight,
}

impl ReadingMood {
    pub const ALL: [ReadingMood; 3] = [
        ReadingMood::WarmStudy,
        ReadingMood::EveningLamp,
        ReadingMood::Daylight,
    ];

    pub fn next(self) -> Self {
        match self {
            Self::WarmStudy => Self::EveningLamp,
            Self::EveningLamp => Self::Daylight,
            Self::Daylight => Self::WarmStudy,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WarmStudy => "Warm Study",
            Self::EveningLamp => "Evening Lamp",
            Self::Daylight => "Daylight",
        }
    }
}

/// A saved bookmark for a specific PDF page, keyed by the document's SHA-256 fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub id: i64,
    pub sha256: String,
    pub page_index: usize,
    pub label: String,
    pub created_at: String,
}

/// Persisted reading progress for a single PDF document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadingProgress {
    pub spread_index: usize,
}

/// Local-only SQLite store residing in the user data directory.
///
/// All records are keyed by the PDF's SHA-256 fingerprint so moving or renaming a file
/// never loses reading progress or bookmarks.
pub struct ReaderStore {
    conn: Connection,
}

/// Entry in the persisted recent-books launcher list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentBook {
    pub path: String,
    pub title: String,
    pub last_page: usize,
    pub page_count: usize,
    pub opened_at: String,
}

/// Persisted user preferences stored in the platform config directory (`config.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub bookplate_heading: String,
    pub bookplate_subheading: String,
    pub ex_libris_show_book_title: bool,
    pub reading_mood: ReadingMood,
    pub invert_touchpad_swipe: bool,
    pub auto_reopen_last_book: bool,
    /// Optional explicit Tesseract language string (e.g. `"eng+nep+san+hin"`).
    /// When `None`, auto-selects installed languages from `["eng", "nep", "san", "hin"]`.
    pub ocr_languages: Option<String>,
    /// Active archival ink tint for highlighting (`Ochre` / `Sage` / `Rosewood`).
    pub highlight_color: HighlightColor,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            bookplate_heading: "सा विद्या या विमुक्तये".to_string(),
            bookplate_subheading: "Knowledge is that which liberates.".to_string(),
            ex_libris_show_book_title: true,
            reading_mood: ReadingMood::WarmStudy,
            invert_touchpad_swipe: false,
            auto_reopen_last_book: false,
            ocr_languages: None,
            highlight_color: HighlightColor::Ochre,
        }
    }
}

impl AppConfig {
    /// Load user config from `$XDG_CONFIG_HOME/bifolia/config.json`, returning defaults if absent.
    pub fn load_default() -> Self {
        let path = default_config_path();
        Self::load_at(&path)
    }

    pub fn load_at(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        match serde_json::from_str::<Self>(&raw) {
            Ok(cfg) => cfg,
            Err(err) => {
                log::warn!(
                    "failed to parse '{}': {err}; using defaults",
                    path.display()
                );
                Self::default()
            }
        }
    }

    /// Persist user config atomically-ish to `$XDG_CONFIG_HOME/bifolia/config.json`.
    pub fn save_default(&self) -> Result<()> {
        let path = default_config_path();
        self.save_at(&path)
    }

    pub fn save_at(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json =
            serde_json::to_string_pretty(self).map_err(|e| CoreError::Storage(e.to_string()))?;
        std::fs::write(path, json)?;
        Ok(())
    }
}

impl ReaderStore {
    /// Open (and initialize if needed) the default database inside `$XDG_DATA_HOME/bifolia/`.
    /// Automatically migrates an existing database from the legacy `3d_book_reader` directory
    /// if the new `bifolia` DB does not exist yet.
    pub fn open_default() -> Result<Self> {
        let path = default_db_path();
        let legacy = legacy_db_path();
        migrate_legacy_db_if_needed(&path, &legacy);
        Self::open_at(&path)
    }

    /// Open (and initialize if needed) the SQLite database at a specific file path.
    pub fn open_at(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path).map_err(|e| CoreError::Storage(e.to_string()))?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    /// Open an isolated in-memory database (primarily for tests).
    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory().map_err(|e| CoreError::Storage(e.to_string()))?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        // Keep schema backward-compatible with older `reader.db` files (leave any legacy
        // `annotations` table or `pinned_page`/`note` columns untouched rather than failing).
        self.conn
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 CREATE TABLE IF NOT EXISTS reading_progress (
                     sha256 TEXT PRIMARY KEY,
                     spread_index INTEGER NOT NULL DEFAULT 0,
                     updated_at TEXT NOT NULL DEFAULT (datetime('now'))
                 );
                 CREATE TABLE IF NOT EXISTS bookmarks (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     sha256 TEXT NOT NULL,
                     page_index INTEGER NOT NULL,
                     label TEXT NOT NULL DEFAULT '',
                     created_at TEXT NOT NULL DEFAULT (datetime('now'))
                 );
                 CREATE INDEX IF NOT EXISTS idx_bookmarks_sha ON bookmarks (sha256, page_index);
                 CREATE TABLE IF NOT EXISTS app_settings (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS recent_books (
                     path TEXT PRIMARY KEY,
                     sha256 TEXT NOT NULL DEFAULT '',
                     title TEXT NOT NULL DEFAULT '',
                     last_page INTEGER NOT NULL DEFAULT 0,
                     page_count INTEGER NOT NULL DEFAULT 0,
                     opened_at TEXT NOT NULL DEFAULT (datetime('now')),
                     opened_seq INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS ocr_pages (
                     book_hash TEXT NOT NULL,
                     page_index INTEGER NOT NULL,
                     lang TEXT NOT NULL,
                     words_json TEXT NOT NULL,
                     created_at INTEGER NOT NULL,
                     PRIMARY KEY (book_hash, page_index, lang)
                 );
                 CREATE TABLE IF NOT EXISTS text_highlights (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     book_hash TEXT NOT NULL,
                     page_index INTEGER NOT NULL,
                     color TEXT NOT NULL,
                     rects_json TEXT NOT NULL,
                     quote_text TEXT NOT NULL,
                     created_at INTEGER NOT NULL
                 );
                 CREATE INDEX IF NOT EXISTS idx_text_highlights_book_page
                     ON text_highlights (book_hash, page_index);",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))
    }

    /// Load reading progress for a document, returning defaults if unseen.
    pub fn load_progress(&self, sha256: &str) -> Result<ReadingProgress> {
        let row = self
            .conn
            .query_row(
                "SELECT spread_index FROM reading_progress WHERE sha256 = ?1",
                params![sha256],
                |r| {
                    let spread: i64 = r.get(0)?;
                    Ok(ReadingProgress {
                        spread_index: spread.max(0) as usize,
                    })
                },
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(row.unwrap_or_default())
    }

    /// Save reading progress (`spread_index`).
    pub fn save_progress(&self, sha256: &str, progress: ReadingProgress) -> Result<()> {
        let spread = progress.spread_index as i64;
        self.conn
            .execute(
                "INSERT INTO reading_progress (sha256, spread_index, updated_at)
                 VALUES (?1, ?2, datetime('now'))
                 ON CONFLICT(sha256) DO UPDATE SET
                     spread_index = excluded.spread_index,
                     updated_at = datetime('now')",
                params![sha256, spread],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// List all bookmarks for a document ordered by page index.
    pub fn list_bookmarks(&self, sha256: &str) -> Result<Vec<Bookmark>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, sha256, page_index, label, created_at
                 FROM bookmarks
                 WHERE sha256 = ?1
                 ORDER BY page_index ASC, id ASC",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![sha256], |r| {
                let page_index: i64 = r.get(2)?;
                Ok(Bookmark {
                    id: r.get(0)?,
                    sha256: r.get(1)?,
                    page_index: page_index.max(0) as usize,
                    label: r.get(3)?,
                    created_at: r.get(4)?,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut bookmarks = Vec::new();
        for item in rows {
            bookmarks.push(item.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(bookmarks)
    }

    /// Add a bookmark for `page_index` and return the inserted row ID.
    pub fn add_bookmark(&self, sha256: &str, page_index: usize, label: &str) -> Result<i64> {
        self.conn
            .execute(
                "INSERT INTO bookmarks (sha256, page_index, label)
                 VALUES (?1, ?2, ?3)",
                params![sha256, page_index as i64, label],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Update a bookmark's short label by its row ID.
    pub fn update_bookmark_label(&self, id: i64, label: &str) -> Result<()> {
        self.conn
            .execute(
                "UPDATE bookmarks SET label = ?2 WHERE id = ?1",
                params![id, label],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Delete a bookmark by its row ID.
    pub fn remove_bookmark(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM bookmarks WHERE id = ?1", params![id])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Record or refresh a PDF in the recent-books list, capping history to 10 entries.
    pub fn record_recent_book(
        &self,
        path: &Path,
        sha256: &str,
        title: &str,
        last_page: usize,
        page_count: usize,
    ) -> Result<()> {
        let path_str = path.to_string_lossy().into_owned();
        self.conn
            .execute(
                "INSERT INTO recent_books (path, sha256, title, last_page, page_count, opened_at, opened_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, datetime('now'),
                         (SELECT COALESCE(MAX(opened_seq), 0) + 1 FROM recent_books))
                 ON CONFLICT(path) DO UPDATE SET
                     sha256 = excluded.sha256,
                     title = excluded.title,
                     last_page = excluded.last_page,
                     page_count = excluded.page_count,
                     opened_at = datetime('now'),
                     opened_seq = excluded.opened_seq",
                params![path_str, sha256, title, last_page as i64, page_count as i64],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "DELETE FROM recent_books
                 WHERE path NOT IN (
                     SELECT path FROM recent_books ORDER BY opened_seq DESC, rowid DESC LIMIT 10
                 )",
                [],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Update the last opened page for an existing recent-books entry.
    pub fn update_recent_page(&self, path: &Path, last_page: usize) -> Result<()> {
        let path_str = path.to_string_lossy();
        self.conn
            .execute(
                "UPDATE recent_books
                 SET last_page = ?2,
                     opened_at = datetime('now'),
                     opened_seq = (SELECT COALESCE(MAX(opened_seq), 0) + 1 FROM recent_books)
                 WHERE path = ?1",
                params![path_str.as_ref(), last_page as i64],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Remove a PDF entry from the recent-books history.
    pub fn remove_recent_book(&self, path: &Path) -> Result<()> {
        let path_str = path.to_string_lossy();
        self.conn
            .execute(
                "DELETE FROM recent_books WHERE path = ?1",
                params![path_str.as_ref()],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// List recently opened PDFs ordered most-recent first (up to `limit`).
    pub fn list_recent_books(&self, limit: usize) -> Result<Vec<RecentBook>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT path, title, last_page, page_count, opened_at
                 FROM recent_books
                 ORDER BY opened_seq DESC, rowid DESC
                 LIMIT ?1",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![limit.max(1) as i64], |r| {
                let last_page: i64 = r.get(2)?;
                let page_count: i64 = r.get(3)?;
                Ok(RecentBook {
                    path: r.get(0)?,
                    title: r.get(1)?,
                    last_page: last_page.max(0) as usize,
                    page_count: page_count.max(0) as usize,
                    opened_at: r.get(4)?,
                })
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        for item in rows {
            out.push(item.map_err(|e| CoreError::Storage(e.to_string()))?);
        }
        Ok(out)
    }

    /// Read a persisted global app setting value by key.
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM app_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))
    }

    /// Write a persisted global app setting value by key.
    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Look up a cached OCR [`PageTextLayer`] for `(book_hash, page_index, lang)`.
    pub fn get_ocr_page(
        &self,
        book_hash: &str,
        page_index: usize,
        lang: &str,
    ) -> Result<Option<PageTextLayer>> {
        let row: Option<String> = self
            .conn
            .query_row(
                "SELECT words_json FROM ocr_pages
                 WHERE book_hash = ?1 AND page_index = ?2 AND lang = ?3",
                params![book_hash, page_index as i64, lang],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let Some(words_json) = row else {
            return Ok(None);
        };
        let words: Vec<TextWord> = serde_json::from_str(&words_json)
            .map_err(|e| CoreError::Storage(format!("corrupt OCR cache JSON: {e}")))?;
        Ok(Some(PageTextLayer {
            page_index,
            words,
            source: TextSource::Ocr,
        }))
    }

    /// Persist a word-level OCR [`PageTextLayer`] keyed by `(book_hash, page_index, lang)`.
    pub fn save_ocr_page(
        &self,
        book_hash: &str,
        page_index: usize,
        lang: &str,
        layer: &PageTextLayer,
    ) -> Result<()> {
        let words_json =
            serde_json::to_string(&layer.words).map_err(|e| CoreError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "INSERT INTO ocr_pages (book_hash, page_index, lang, words_json, created_at)
                 VALUES (?1, ?2, ?3, ?4, CAST(strftime('%s', 'now') AS INTEGER))
                 ON CONFLICT(book_hash, page_index, lang) DO UPDATE SET
                     words_json = excluded.words_json,
                     created_at = excluded.created_at",
                params![book_hash, page_index as i64, lang, words_json],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// List all cached OCR layers for `book_hash` under `lang` (for `Ctrl+F` search).
    pub fn list_ocr_pages_for_book(
        &self,
        book_hash: &str,
        lang: &str,
    ) -> Result<Vec<PageTextLayer>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT page_index, words_json FROM ocr_pages
                 WHERE book_hash = ?1 AND lang = ?2
                 ORDER BY page_index ASC",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![book_hash, lang], |r| {
                let page_index: i64 = r.get(0)?;
                let words_json: String = r.get(1)?;
                Ok((page_index.max(0) as usize, words_json))
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut layers = Vec::new();
        for item in rows {
            let (page_index, words_json) = item.map_err(|e| CoreError::Storage(e.to_string()))?;
            match serde_json::from_str::<Vec<TextWord>>(&words_json) {
                Ok(words) => layers.push(PageTextLayer {
                    page_index,
                    words,
                    source: TextSource::Ocr,
                }),
                Err(err) => {
                    log::warn!(
                        "skipping corrupt OCR cache entry for page {page_index} ({lang}): {err}"
                    );
                }
            }
        }
        Ok(layers)
    }

    /// Persist a new text highlight and return the stored record with its assigned row ID.
    pub fn add_highlight(
        &self,
        book_hash: &str,
        page_index: usize,
        color: HighlightColor,
        rects: &[TextRect],
        quote_text: &str,
    ) -> Result<TextHighlight> {
        let rects_json =
            serde_json::to_string(rects).map_err(|e| CoreError::Storage(e.to_string()))?;
        let created_at = self
            .conn
            .query_row("SELECT CAST(strftime('%s', 'now') AS INTEGER)", [], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap_or(0);
        self.conn
            .execute(
                "INSERT INTO text_highlights (book_hash, page_index, color, rects_json, quote_text, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    book_hash,
                    page_index as i64,
                    color.as_str(),
                    rects_json,
                    quote_text,
                    created_at
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let id = self.conn.last_insert_rowid();
        Ok(TextHighlight {
            id,
            book_hash: book_hash.to_string(),
            page_index,
            color,
            rects: rects.to_vec(),
            quote_text: quote_text.to_string(),
            created_at,
        })
    }

    /// List all persisted highlights for `book_hash` ordered by page and creation order.
    pub fn list_highlights_for_book(&self, book_hash: &str) -> Result<Vec<TextHighlight>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, book_hash, page_index, color, rects_json, quote_text, created_at
                 FROM text_highlights
                 WHERE book_hash = ?1
                 ORDER BY page_index ASC, id ASC",
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        let rows = stmt
            .query_map(params![book_hash], |r| {
                let id: i64 = r.get(0)?;
                let hash: String = r.get(1)?;
                let page_index: i64 = r.get(2)?;
                let color_str: String = r.get(3)?;
                let rects_json: String = r.get(4)?;
                let quote_text: String = r.get(5)?;
                let created_at: i64 = r.get(6)?;
                Ok((
                    id,
                    hash,
                    page_index.max(0) as usize,
                    color_str,
                    rects_json,
                    quote_text,
                    created_at,
                ))
            })
            .map_err(|e| CoreError::Storage(e.to_string()))?;

        let mut highlights = Vec::new();
        for item in rows {
            let (id, hash, page_index, color_str, rects_json, quote_text, created_at) =
                item.map_err(|e| CoreError::Storage(e.to_string()))?;
            match serde_json::from_str::<Vec<TextRect>>(&rects_json) {
                Ok(rects) => highlights.push(TextHighlight {
                    id,
                    book_hash: hash,
                    page_index,
                    color: HighlightColor::from_db_str(&color_str),
                    rects,
                    quote_text,
                    created_at,
                }),
                Err(err) => {
                    log::warn!("skipping corrupt highlight row {id}: {err}");
                }
            }
        }
        Ok(highlights)
    }

    /// Update the ink tint color of an existing highlight.
    pub fn update_highlight_color(&self, id: i64, color: HighlightColor) -> Result<()> {
        self.conn
            .execute(
                "UPDATE text_highlights SET color = ?2 WHERE id = ?1",
                params![id, color.as_str()],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Delete a highlight by its row ID.
    pub fn delete_highlight(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM text_highlights WHERE id = ?1", params![id])
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Re-insert a previously deleted highlight (preserving its ID and timestamp for undo/redo).
    pub fn restore_highlight(&self, highlight: &TextHighlight) -> Result<i64> {
        let rects_json = serde_json::to_string(&highlight.rects)
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO text_highlights
                     (id, book_hash, page_index, color, rects_json, quote_text, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    highlight.id,
                    highlight.book_hash,
                    highlight.page_index as i64,
                    highlight.color.as_str(),
                    rects_json,
                    highlight.quote_text,
                    highlight.created_at
                ],
            )
            .map_err(|e| CoreError::Storage(e.to_string()))?;
        Ok(highlight.id)
    }
}

/// Resolve the platform-standard data directory:
/// - Windows: `%LOCALAPPDATA%\bifolia`
/// - macOS: `~/Library/Application Support/bifolia`
/// - Linux/Unix: `$XDG_DATA_HOME/bifolia` (or `~/.local/share/bifolia`)
pub fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return PathBuf::from(local).join("bifolia");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("bifolia");
        }
        PathBuf::from("bifolia")
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("bifolia");
        }
        PathBuf::from("bifolia")
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("bifolia");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("bifolia");
        }
        PathBuf::from("bifolia")
    }
}

/// Resolve the platform-standard config directory:
/// - Windows: `%APPDATA%\bifolia`
/// - macOS: `~/Library/Application Support/bifolia`
/// - Linux/Unix: `$XDG_CONFIG_HOME/bifolia` (or `~/.config/bifolia`)
pub fn default_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(roaming) = std::env::var_os("APPDATA")
            && !roaming.is_empty()
        {
            return PathBuf::from(roaming).join("bifolia");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile)
                .join("AppData")
                .join("Roaming")
                .join("bifolia");
        }
        PathBuf::from("bifolia")
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("bifolia");
        }
        PathBuf::from("bifolia")
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("bifolia");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home).join(".config").join("bifolia");
        }
        PathBuf::from("bifolia")
    }
}

/// Resolve the local database path (`reader.db` inside [`default_data_dir`]).
pub fn default_db_path() -> PathBuf {
    default_data_dir().join("reader.db")
}

/// Resolve the config file path (`config.json` inside [`default_config_dir`]).
pub fn default_config_path() -> PathBuf {
    default_config_dir().join("config.json")
}

/// Legacy database path from before the Bifolia rebrand.
pub fn legacy_db_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA")
            && !local.is_empty()
        {
            return PathBuf::from(local)
                .join("3d_book_reader")
                .join("reader.db");
        }
        PathBuf::from("reader.db")
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("3d_book_reader")
                .join("reader.db");
        }
        PathBuf::from("reader.db")
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("3d_book_reader").join("reader.db");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("3d_book_reader")
                .join("reader.db");
        }
        PathBuf::from("reader.db")
    }
}

/// Copy the legacy database (and any SQLite WAL/SHM sidecars) if the new DB doesn't exist yet.
pub fn migrate_legacy_db_if_needed(new_path: &Path, legacy_path: &Path) -> bool {
    if new_path == legacy_path || new_path.exists() || !legacy_path.is_file() {
        return false;
    }
    if let Some(parent) = new_path.parent()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        log::warn!("failed to create '{}': {err}", parent.display());
        return false;
    }
    if let Err(err) = std::fs::copy(legacy_path, new_path) {
        log::warn!(
            "failed to migrate legacy DB '{}' -> '{}': {err}",
            legacy_path.display(),
            new_path.display()
        );
        return false;
    }
    for suffix in ["-wal", "-shm"] {
        let mut old_sidecar = legacy_path.as_os_str().to_os_string();
        old_sidecar.push(suffix);
        let old_p = PathBuf::from(old_sidecar);
        if old_p.is_file() {
            let mut new_sidecar = new_path.as_os_str().to_os_string();
            new_sidecar.push(suffix);
            let _ = std::fs::copy(old_p, PathBuf::from(new_sidecar));
        }
    }
    log::info!(
        "migrated legacy database '{}' -> '{}'",
        legacy_path.display(),
        new_path.display()
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_round_trip_and_isolation() {
        let store = ReaderStore::open_in_memory().unwrap();
        assert_eq!(
            store.load_progress("doc_a").unwrap(),
            ReadingProgress::default()
        );

        let prog_a = ReadingProgress { spread_index: 7 };
        store.save_progress("doc_a", prog_a).unwrap();
        assert_eq!(store.load_progress("doc_a").unwrap(), prog_a);
        assert_eq!(
            store.load_progress("doc_b").unwrap(),
            ReadingProgress::default()
        );

        let updated = ReadingProgress { spread_index: 12 };
        store.save_progress("doc_a", updated).unwrap();
        assert_eq!(store.load_progress("doc_a").unwrap(), updated);
    }

    #[test]
    fn bookmarks_add_update_list_remove() {
        let store = ReaderStore::open_in_memory().unwrap();
        let id1 = store.add_bookmark("sha_1", 10, "Chapter 2").unwrap();
        let _id2 = store.add_bookmark("sha_1", 2, "Intro").unwrap();
        let _other = store.add_bookmark("sha_2", 5, "Other book").unwrap();

        let list = store.list_bookmarks("sha_1").unwrap();
        assert_eq!(list.len(), 2);
        // Ordered by page_index ascending.
        assert_eq!(list[0].page_index, 2);
        assert_eq!(list[1].page_index, 10);
        assert_eq!(list[1].label, "Chapter 2");

        store.update_bookmark_label(id1, "Key diagram").unwrap();
        let list_edited = store.list_bookmarks("sha_1").unwrap();
        assert_eq!(list_edited[1].label, "Key diagram");

        store.remove_bookmark(id1).unwrap();
        let list_after = store.list_bookmarks("sha_1").unwrap();
        assert_eq!(list_after.len(), 1);
        assert_eq!(list_after[0].page_index, 2);
    }

    #[test]
    fn legacy_db_with_annotations_opens_safely() {
        let store = ReaderStore::open_in_memory().unwrap();
        store
            .conn
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS legacy_annotations (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     sha256 TEXT NOT NULL,
                     page_index INTEGER NOT NULL
                 );
                 ALTER TABLE reading_progress ADD COLUMN pinned_page INTEGER;
                 ALTER TABLE bookmarks ADD COLUMN note TEXT NOT NULL DEFAULT '';",
            )
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO reading_progress (sha256, spread_index, pinned_page) VALUES ('sha_old', 5, 2)",
                [],
            )
            .unwrap();
        store
            .conn
            .execute(
                "INSERT INTO bookmarks (sha256, page_index, label, note) VALUES ('sha_old', 3, 'Old mark', 'Legacy note')",
                [],
            )
            .unwrap();

        assert_eq!(store.load_progress("sha_old").unwrap().spread_index, 5);
        let bms = store.list_bookmarks("sha_old").unwrap();
        assert_eq!(bms.len(), 1);
        assert_eq!(bms[0].label, "Old mark");
    }

    #[test]
    fn migrate_legacy_db_copies_once_when_new_missing() {
        let base =
            std::env::temp_dir().join(format!("bifolia_migrate_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old_db = base.join("3d_book_reader").join("reader.db");
        let new_db = base.join("bifolia").join("reader.db");
        let old_store = ReaderStore::open_at(&old_db).unwrap();
        old_store.add_bookmark("sha_mig", 4, "Kept").unwrap();
        drop(old_store);

        assert!(migrate_legacy_db_if_needed(&new_db, &old_db));
        let migrated = ReaderStore::open_at(&new_db).unwrap();
        let bms = migrated.list_bookmarks("sha_mig").unwrap();
        assert_eq!(bms.len(), 1);
        assert_eq!(bms[0].label, "Kept");

        // Second call does not overwrite existing DB.
        assert!(!migrate_legacy_db_if_needed(&new_db, &old_db));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn app_config_round_trip() {
        let base = std::env::temp_dir().join(format!("bifolia_cfg_test_{}", std::process::id()));
        let cfg_path = base.join("config.json");
        let cfg = AppConfig {
            bookplate_heading: "सा विद्या या विमुक्तये".to_string(),
            bookplate_subheading: "Knowledge is that which liberates.".to_string(),
            ex_libris_show_book_title: false,
            reading_mood: ReadingMood::EveningLamp,
            invert_touchpad_swipe: true,
            auto_reopen_last_book: true,
            ocr_languages: Some("eng+nep+san+hin".to_string()),
            highlight_color: HighlightColor::Sage,
        };
        cfg.save_at(&cfg_path).unwrap();
        let loaded = AppConfig::load_at(&cfg_path);
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn recent_books_caps_at_ten_and_updates_page() {
        let store = ReaderStore::open_in_memory().unwrap();
        for i in 0..12 {
            let p = PathBuf::from(format!("/tmp/book_{i}.pdf"));
            store
                .record_recent_book(&p, &format!("sha_{i}"), &format!("Book {i}"), i, 100)
                .unwrap();
        }
        let recent = store.list_recent_books(10).unwrap();
        assert_eq!(recent.len(), 10);
        assert_eq!(recent[0].title, "Book 11");

        let p10 = PathBuf::from("/tmp/book_10.pdf");
        store.update_recent_page(&p10, 42).unwrap();
        let updated = store.list_recent_books(10).unwrap();
        assert_eq!(updated[0].title, "Book 10");
        assert_eq!(updated[0].last_page, 42);

        store.remove_recent_book(&p10).unwrap();
        let after_rm = store.list_recent_books(10).unwrap();
        assert_eq!(after_rm.len(), 9);
        assert!(after_rm.iter().all(|b| b.path != p10.to_string_lossy()));
    }

    #[test]
    fn ocr_pages_round_trip_and_lang_isolation() {
        use crate::text::TextRect;

        let store = ReaderStore::open_in_memory().unwrap();
        assert!(store.get_ocr_page("hash_a", 2, "eng").unwrap().is_none());

        let eng_layer = PageTextLayer {
            page_index: 2,
            source: TextSource::Ocr,
            words: vec![TextWord {
                rect: TextRect::new(0.1, 0.2, 0.3, 0.25),
                text: "Hello".to_string(),
                line_id: 0,
                block_id: 0,
                char_rects: Vec::new(),
            }],
        };
        let multi_layer = PageTextLayer {
            page_index: 2,
            source: TextSource::Ocr,
            words: vec![TextWord {
                rect: TextRect::new(0.1, 0.2, 0.35, 0.26),
                text: "संगीत".to_string(),
                line_id: 0,
                block_id: 0,
                char_rects: Vec::new(),
            }],
        };

        store.save_ocr_page("hash_a", 2, "eng", &eng_layer).unwrap();
        store
            .save_ocr_page("hash_a", 2, "eng+nep+san+hin", &multi_layer)
            .unwrap();

        let loaded_eng = store.get_ocr_page("hash_a", 2, "eng").unwrap().unwrap();
        assert_eq!(loaded_eng.source, TextSource::Ocr);
        assert_eq!(loaded_eng.words[0].text, "Hello");
        assert!(loaded_eng.words[0].char_rects.is_empty());

        let loaded_multi = store
            .get_ocr_page("hash_a", 2, "eng+nep+san+hin")
            .unwrap()
            .unwrap();
        assert_eq!(loaded_multi.words[0].text, "संगीत");

        // Isolated across language keys and book hashes.
        assert!(store.get_ocr_page("hash_b", 2, "eng").unwrap().is_none());
        let list = store.list_ocr_pages_for_book("hash_a", "eng").unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].page_index, 2);
        assert_eq!(list[0].words[0].text, "Hello");
    }

    #[test]
    fn text_highlights_crud_restore_and_isolation() {
        let store = ReaderStore::open_in_memory().unwrap();
        let rects = vec![TextRect::new(0.10, 0.20, 0.45, 0.24)];
        let h1 = store
            .add_highlight("book_1", 3, HighlightColor::Ochre, &rects, "First quote")
            .unwrap();
        let h2 = store
            .add_highlight("book_1", 1, HighlightColor::Sage, &rects, "Early quote")
            .unwrap();
        let _other = store
            .add_highlight("book_2", 1, HighlightColor::Rosewood, &rects, "Other book")
            .unwrap();

        let listed = store.list_highlights_for_book("book_1").unwrap();
        assert_eq!(listed.len(), 2);
        // Ordered by page_index ascending, then id ascending.
        assert_eq!(listed[0].id, h2.id);
        assert_eq!(listed[1].id, h1.id);
        assert_eq!(listed[1].color, HighlightColor::Ochre);

        store
            .update_highlight_color(h1.id, HighlightColor::Rosewood)
            .unwrap();
        let after_recolor = store.list_highlights_for_book("book_1").unwrap();
        assert_eq!(after_recolor[1].color, HighlightColor::Rosewood);

        store.delete_highlight(h1.id).unwrap();
        let after_delete = store.list_highlights_for_book("book_1").unwrap();
        assert_eq!(after_delete.len(), 1);
        assert_eq!(after_delete[0].id, h2.id);

        let restored_id = store.restore_highlight(&after_recolor[1]).unwrap();
        assert_eq!(restored_id, h1.id);
        let after_restore = store.list_highlights_for_book("book_1").unwrap();
        assert_eq!(after_restore.len(), 2);
        assert_eq!(after_restore[1].color, HighlightColor::Rosewood);
        assert_eq!(after_restore[1].quote_text, "First quote");

        let book2 = store.list_highlights_for_book("book_2").unwrap();
        assert_eq!(book2.len(), 1);
        assert_eq!(book2[0].quote_text, "Other book");
    }
}

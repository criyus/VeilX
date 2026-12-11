use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use veil_core::{classify_shelf_item, ClipboardItem, ClipboardKind};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use tracing::warn;

use crate::dib::{save_rgba_as_png, MAX_DIB_PIXELS};
use crate::error::ClipboardError;

/// Maximum retained unpinned clipboard text history items (pinned items are never auto-evicted).
pub const MAX_UNPINNED_ITEMS: usize = 50;

/// Maximum retained unpinned clipboard image history items (pinned images are never auto-evicted).
pub const MAX_UNPINNED_IMAGE_ITEMS: usize = 15;

/// Maximum UTF-8 byte length accepted for a single clipboard text entry (64 KiB).
pub const MAX_CLIPBOARD_BYTES: usize = 64 * 1024;

static EPHEMERAL_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

/// Local SQLite (WAL mode) + disk PNG persistence layer for clipboard text and image history.
pub struct ClipboardStore {
    conn: Connection,
    media_dir: PathBuf,
    owns_ephemeral_media_dir: bool,
}

impl Drop for ClipboardStore {
    fn drop(&mut self) {
        if self.owns_ephemeral_media_dir && self.media_dir.exists() {
            let _ = std::fs::remove_dir_all(&self.media_dir);
        }
    }
}

impl ClipboardStore {
    /// Opens (or creates) the SQLite WAL database at `path` and stores images under
    /// `<db_dir>/clipboard_media/`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ClipboardError> {
        let path = path.as_ref();
        let parent_dir = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => {
                std::fs::create_dir_all(parent)?;
                parent.to_path_buf()
            }
            _ => PathBuf::from("."),
        };
        let media_dir = parent_dir.join("clipboard_media");
        let conn = Connection::open(path)?;
        let store = Self {
            conn,
            media_dir,
            owns_ephemeral_media_dir: false,
        };
        store.configure_and_migrate(true)?;
        Ok(store)
    }

    /// Opens an ephemeral in-memory SQLite database backed by an automatically cleaned temp media folder.
    pub fn open_in_memory() -> Result<Self, ClipboardError> {
        let seq = EPHEMERAL_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let media_dir = std::env::temp_dir().join(format!(
            "opennotch_clip_mem_{}_{}",
            std::process::id(),
            seq
        ));
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            media_dir,
            owns_ephemeral_media_dir: true,
        };
        store.configure_and_migrate(false)?;
        Ok(store)
    }

    /// Opens an ephemeral in-memory SQLite database pointing at an explicit `media_dir`
    /// (for deterministic disk cleanup unit tests).
    pub fn open_in_memory_with_media_dir(media_dir: PathBuf) -> Result<Self, ClipboardError> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn,
            media_dir,
            owns_ephemeral_media_dir: false,
        };
        store.configure_and_migrate(false)?;
        Ok(store)
    }

    /// Returns the directory where PNG clipboard images are stored on disk.
    pub fn media_dir(&self) -> &Path {
        &self.media_dir
    }

    fn configure_and_migrate(&self, enable_wal: bool) -> Result<(), ClipboardError> {
        if enable_wal {
            self.conn
                .pragma_update(None, "journal_mode", "WAL")
                .map_err(ClipboardError::Sqlite)?;
            self.conn
                .pragma_update(None, "synchronous", "NORMAL")
                .map_err(ClipboardError::Sqlite)?;
        }
        self.conn
            .pragma_update(None, "busy_timeout", 3000)
            .map_err(ClipboardError::Sqlite)?;

        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS clipboard_items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL DEFAULT 'text',
                content TEXT NOT NULL,
                content_hash TEXT NOT NULL UNIQUE,
                is_url INTEGER NOT NULL,
                pinned INTEGER NOT NULL DEFAULT 0,
                updated_at_ms INTEGER NOT NULL,
                image_path TEXT,
                image_width INTEGER,
                image_height INTEGER
            );",
        )?;

        self.migrate_missing_columns()?;

        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_clipboard_order
                ON clipboard_items (pinned DESC, updated_at_ms DESC);",
        )?;

        Ok(())
    }

    fn migrate_missing_columns(&self) -> Result<(), ClipboardError> {
        let mut stmt = self.conn.prepare("PRAGMA table_info(clipboard_items)")?;
        let existing_cols: HashSet<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<HashSet<String>, _>>()?;

        let migrations: [(&str, &str); 4] = [
            (
                "kind",
                "ALTER TABLE clipboard_items ADD COLUMN kind TEXT NOT NULL DEFAULT 'text'",
            ),
            (
                "image_path",
                "ALTER TABLE clipboard_items ADD COLUMN image_path TEXT",
            ),
            (
                "image_width",
                "ALTER TABLE clipboard_items ADD COLUMN image_width INTEGER",
            ),
            (
                "image_height",
                "ALTER TABLE clipboard_items ADD COLUMN image_height INTEGER",
            ),
        ];

        for (col_name, ddl) in migrations {
            if !existing_cols.contains(col_name) {
                self.conn.execute(ddl, [])?;
            }
        }
        Ok(())
    }

    /// Inserts `content` or bumps an existing duplicate's `updated_at_ms` timestamp to the top.
    ///
    /// Ignores empty/whitespace-only strings and entries larger than [`MAX_CLIPBOARD_BYTES`].
    /// Automatically trims unpinned text rows beyond [`MAX_UNPINNED_ITEMS`]; pinned rows are never deleted.
    /// Returns `Ok(true)` if the store changed.
    pub fn insert_or_bump(&mut self, content: &str, now_ms: i64) -> Result<bool, ClipboardError> {
        if content.trim().is_empty() || content.len() > MAX_CLIPBOARD_BYTES {
            return Ok(false);
        }

        let hash = hash_text_content(content);
        let is_url = i64::from(ClipboardItem::detect_is_url(content));

        self.conn.execute(
            "INSERT INTO clipboard_items (kind, content, content_hash, is_url, pinned, updated_at_ms)
             VALUES ('text', ?1, ?2, ?3, 0, ?4)
             ON CONFLICT(content_hash) DO UPDATE SET
                 updated_at_ms = excluded.updated_at_ms,
                 is_url = excluded.is_url",
            params![content, hash, is_url, now_ms],
        )?;

        self.enforce_unpinned_limit()?;
        Ok(true)
    }

    /// Saves an `RGBA8` clipboard image as `<media_dir>/<sha256>.png` (never as a SQLite BLOB)
    /// and inserts or bumps the corresponding metadata row.
    ///
    /// Deduplicates identical screenshots by `(width, height, rgba)` SHA-256 and caps unpinned
    /// images at [`MAX_UNPINNED_IMAGE_ITEMS`] (`15`), removing evicted `.png` files from disk.
    pub fn insert_or_bump_image(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        now_ms: i64,
    ) -> Result<bool, ClipboardError> {
        if width == 0 || height == 0 {
            return Ok(false);
        }
        let Some(pixels) = u64::from(width).checked_mul(u64::from(height)) else {
            return Ok(false);
        };
        if pixels > MAX_DIB_PIXELS {
            return Ok(false);
        }
        let Some(expected_len) = usize::try_from(pixels).ok().and_then(|p| p.checked_mul(4)) else {
            return Ok(false);
        };
        if rgba.len() != expected_len {
            return Err(ClipboardError::InvalidImage(format!(
                "RGBA byte length mismatch: expected {expected_len}, got {}",
                rgba.len()
            )));
        }

        let hash = hash_image_payload(width, height, rgba);
        let file_path = self.media_dir.join(format!("{hash}.png"));
        if !file_path.exists() {
            save_rgba_as_png(&file_path, width, height, rgba)?;
        }

        let path_str = file_path.to_string_lossy().into_owned();
        let w_i64 = i64::from(width);
        let h_i64 = i64::from(height);

        self.conn.execute(
            "INSERT INTO clipboard_items
                (kind, content, content_hash, is_url, pinned, updated_at_ms, image_path, image_width, image_height)
             VALUES ('image', '', ?1, 0, 0, ?2, ?3, ?4, ?5)
             ON CONFLICT(content_hash) DO UPDATE SET
                 kind = 'image',
                 updated_at_ms = excluded.updated_at_ms,
                 image_path = excluded.image_path,
                 image_width = excluded.image_width,
                 image_height = excluded.image_height",
            params![hash, now_ms, path_str, w_i64, h_i64],
        )?;

        self.enforce_unpinned_limit()?;
        Ok(true)
    }

    /// Inserts or bumps a list of copied filesystem paths (`CF_HDROP`), deduplicating identical
    /// file lists by SHA-256 hash so consecutive copies of the same files never duplicate history.
    pub fn insert_or_bump_files(
        &mut self,
        paths: &[PathBuf],
        now_ms: i64,
    ) -> Result<bool, ClipboardError> {
        let serialized_paths: Vec<String> = paths
            .iter()
            .map(|p| p.to_string_lossy().trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        if serialized_paths.is_empty() {
            return Ok(false);
        }

        let content = serialized_paths.join("\n");
        let hash = hash_files_payload(&serialized_paths);

        self.conn.execute(
            "INSERT INTO clipboard_items (kind, content, content_hash, is_url, pinned, updated_at_ms)
             VALUES ('files', ?1, ?2, 0, 0, ?3)
             ON CONFLICT(content_hash) DO UPDATE SET
                 kind = 'files',
                 content = excluded.content,
                 updated_at_ms = excluded.updated_at_ms",
            params![content, hash, now_ms],
        )?;

        self.enforce_unpinned_limit()?;
        Ok(true)
    }

    /// Returns all persisted items ordered by `pinned DESC, updated_at_ms DESC`.
    pub fn list(&self) -> Result<Vec<ClipboardItem>, ClipboardError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, content, is_url, pinned, updated_at_ms, image_path, image_width, image_height
             FROM clipboard_items
             ORDER BY pinned DESC, updated_at_ms DESC, id DESC",
        )?;

        let rows = stmt.query_map([], map_clipboard_row)?;
        let mut items = Vec::new();
        for row in rows {
            items.push(row?);
        }
        Ok(items)
    }

    /// Fetches a single persisted item by `id`, if it exists.
    pub fn get_item(&self, id: i64) -> Result<Option<ClipboardItem>, ClipboardError> {
        let item = self
            .conn
            .query_row(
                "SELECT id, kind, content, is_url, pinned, updated_at_ms, image_path, image_width, image_height
                 FROM clipboard_items
                 WHERE id = ?1",
                params![id],
                map_clipboard_row,
            )
            .optional()?;
        Ok(item)
    }

    /// Toggles the `pinned` flag for `id`. Returns `Ok(true)` if the row existed.
    pub fn toggle_pin(&mut self, id: i64) -> Result<bool, ClipboardError> {
        let affected = self.conn.execute(
            "UPDATE clipboard_items
             SET pinned = CASE WHEN pinned = 0 THEN 1 ELSE 0 END
             WHERE id = ?1",
            params![id],
        )?;
        if affected > 0 {
            self.enforce_unpinned_limit()?;
        }
        Ok(affected > 0)
    }

    /// Permanently deletes item `id` and cleans up its disk PNG file if unreferenced.
    pub fn delete(&mut self, id: i64) -> Result<bool, ClipboardError> {
        let candidate_path: Option<String> = self
            .conn
            .query_row(
                "SELECT image_path FROM clipboard_items WHERE id = ?1 AND kind = 'image'",
                params![id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();

        let affected = self
            .conn
            .execute("DELETE FROM clipboard_items WHERE id = ?1", params![id])?;

        if affected > 0 {
            if let Some(path) = candidate_path {
                self.remove_image_if_unreferenced(&[path])?;
            }
        }
        Ok(affected > 0)
    }

    /// Deletes all unpinned entries (preserving pinned entries) and cleans up unreferenced disk PNGs.
    pub fn clear_unpinned(&mut self) -> Result<usize, ClipboardError> {
        let candidate_paths = self.collect_image_paths(
            "SELECT DISTINCT image_path FROM clipboard_items
             WHERE pinned = 0 AND kind = 'image' AND image_path IS NOT NULL",
            [],
        )?;

        let affected = self
            .conn
            .execute("DELETE FROM clipboard_items WHERE pinned = 0", [])?;

        if affected > 0 && !candidate_paths.is_empty() {
            self.remove_image_if_unreferenced(&candidate_paths)?;
        }
        Ok(affected)
    }

    /// Fetches the full stored text for item `id`, if it exists.
    pub fn get_content(&self, id: i64) -> Result<Option<String>, ClipboardError> {
        let content = self
            .conn
            .query_row(
                "SELECT content FROM clipboard_items WHERE id = ?1",
                params![id],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(content)
    }

    fn enforce_unpinned_limit(&self) -> Result<(), ClipboardError> {
        let text_limit = i64::try_from(MAX_UNPINNED_ITEMS).unwrap_or(50);
        self.conn.execute(
            "DELETE FROM clipboard_items
             WHERE pinned = 0 AND kind != 'image'
               AND id NOT IN (
                   SELECT id FROM clipboard_items
                   WHERE pinned = 0 AND kind != 'image'
                   ORDER BY updated_at_ms DESC, id DESC
                   LIMIT ?1
               )",
            params![text_limit],
        )?;

        let image_limit = i64::try_from(MAX_UNPINNED_IMAGE_ITEMS).unwrap_or(15);
        let candidate_paths = self.collect_image_paths(
            "SELECT DISTINCT image_path FROM clipboard_items
             WHERE pinned = 0 AND kind = 'image' AND image_path IS NOT NULL
               AND id NOT IN (
                   SELECT id FROM clipboard_items
                   WHERE pinned = 0 AND kind = 'image'
                   ORDER BY updated_at_ms DESC, id DESC
                   LIMIT ?1
               )",
            params![image_limit],
        )?;

        let pruned_images = self.conn.execute(
            "DELETE FROM clipboard_items
             WHERE pinned = 0 AND kind = 'image'
               AND id NOT IN (
                   SELECT id FROM clipboard_items
                   WHERE pinned = 0 AND kind = 'image'
                   ORDER BY updated_at_ms DESC, id DESC
                   LIMIT ?1
               )",
            params![image_limit],
        )?;

        if pruned_images > 0 && !candidate_paths.is_empty() {
            self.remove_image_if_unreferenced(&candidate_paths)?;
        }
        Ok(())
    }

    fn collect_image_paths<P: rusqlite::Params>(
        &self,
        sql: &str,
        params: P,
    ) -> Result<Vec<String>, ClipboardError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params, |row| row.get::<_, String>(0))?;
        let mut paths = Vec::new();
        for row in rows {
            paths.push(row?);
        }
        Ok(paths)
    }

    fn remove_image_if_unreferenced(&self, candidate_paths: &[String]) -> Result<(), ClipboardError> {
        for raw_path in candidate_paths {
            let ref_count: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM clipboard_items WHERE image_path = ?1",
                params![raw_path],
                |row| row.get(0),
            )?;
            if ref_count == 0 {
                let path = Path::new(raw_path);
                if path.exists() {
                    if let Err(err) = std::fs::remove_file(path) {
                        warn!(path = %path.display(), error = %err, "failed to remove evicted clipboard PNG file");
                    }
                }
            }
        }
        Ok(())
    }
}

fn map_clipboard_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClipboardItem> {
    let id: i64 = row.get(0)?;
    let kind_raw: String = row.get(1)?;
    let content: String = row.get(2)?;
    let is_url: i64 = row.get(3)?;
    let pinned: i64 = row.get(4)?;
    let updated_at_ms: i64 = row.get(5)?;
    let image_path: Option<String> = row.get(6)?;
    let image_width: Option<i64> = row.get(7)?;
    let image_height: Option<i64> = row.get(8)?;

    let kind = if kind_raw.eq_ignore_ascii_case("image") {
        ClipboardKind::Image
    } else if kind_raw.eq_ignore_ascii_case("files") {
        ClipboardKind::Files
    } else {
        ClipboardKind::Text
    };

    let width_u32 = image_width.and_then(|v| u32::try_from(v).ok());
    let height_u32 = image_height.and_then(|v| u32::try_from(v).ok());

    let (
        files,
        primary_file_name,
        primary_file_kind,
        primary_ext_badge,
        primary_is_dir,
        files_total_bytes,
    ) = if kind == ClipboardKind::Files {
        let parsed_files: Vec<PathBuf> = content
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        if let Some(first) = parsed_files.first() {
            let primary_name = first
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| first.to_string_lossy().into_owned());
            let first_meta = std::fs::metadata(first).ok();
            let is_dir = first_meta.as_ref().is_some_and(std::fs::Metadata::is_dir);
            let (file_kind, ext_badge) = classify_shelf_item(&primary_name, is_dir);

            let mut total_bytes: u64 = 0;
            let mut any_file_size = false;
            for path in &parsed_files {
                if let Ok(meta) = std::fs::metadata(path) {
                    if meta.is_file() {
                        total_bytes = total_bytes.saturating_add(meta.len());
                        any_file_size = true;
                    }
                }
            }
            (
                parsed_files,
                Some(primary_name),
                Some(file_kind),
                Some(ext_badge),
                is_dir,
                any_file_size.then_some(total_bytes),
            )
        } else {
            (Vec::new(), None, None, None, false, None)
        }
    } else {
        (Vec::new(), None, None, None, false, None)
    };

    let preview = match kind {
        ClipboardKind::Image => {
            ClipboardItem::make_image_preview(width_u32.unwrap_or(0), height_u32.unwrap_or(0))
        }
        ClipboardKind::Files => {
            let name = primary_file_name.as_deref().unwrap_or("Dosya");
            ClipboardItem::make_files_preview(name, files.len())
        }
        ClipboardKind::Text => ClipboardItem::make_preview(&content),
    };

    Ok(ClipboardItem {
        id,
        kind,
        content,
        preview,
        is_url: is_url != 0,
        pinned: pinned != 0,
        created_at_unix_ms: updated_at_ms,
        image_path,
        image_width: width_u32,
        image_height: height_u32,
        files,
        primary_file_name,
        primary_file_kind,
        primary_ext_badge,
        primary_is_dir,
        files_total_bytes,
    })
}

fn hash_text_content(content: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    hex::encode(hasher.finalize())
}

fn hash_files_payload(paths: &[String]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"files:");
    for path in paths {
        hasher.update(path.to_ascii_lowercase().as_bytes());
        hasher.update([0u8]);
    }
    hex::encode(hasher.finalize())
}

fn hash_image_payload(width: u32, height: u32, rgba: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"img:");
    hasher.update(width.to_le_bytes());
    hasher.update(height.to_le_bytes());
    hasher.update(rgba);
    hex::encode(hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "opennotch_clip_store_{label}_{}_{}",
            std::process::id(),
            seq
        ))
    }

    fn sample_rgba(seed: u8, width: u32, height: u32) -> Vec<u8> {
        let count = (width as usize) * (height as usize);
        let mut out = Vec::with_capacity(count * 4);
        for i in 0..count {
            out.push(seed.wrapping_add((i & 0xFF) as u8));
            out.push(seed.wrapping_mul(3));
            out.push(255_u8.wrapping_sub(seed));
            out.push(255);
        }
        out
    }

    #[test]
    fn insert_deduplicates_bumps_and_sorts_pinned_first() -> Result<(), ClipboardError> {
        let mut store = ClipboardStore::open_in_memory()?;

        assert!(!store.insert_or_bump("   \r\n\t ", 100)?);
        let oversized = "x".repeat(MAX_CLIPBOARD_BYTES + 1);
        assert!(!store.insert_or_bump(&oversized, 101)?);

        assert!(store.insert_or_bump("first note", 1000)?);
        assert!(store.insert_or_bump("https://rust-lang.org", 2000)?);
        assert!(store.insert_or_bump("third item", 3000)?);

        // Re-copying "first note" bumps it to the top without creating a duplicate row.
        assert!(store.insert_or_bump("first note", 4000)?);
        let list = store.list()?;
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].content, "first note");
        assert_eq!(list[0].kind, ClipboardKind::Text);
        assert_eq!(list[1].content, "third item");
        assert_eq!(list[2].content, "https://rust-lang.org");
        assert!(list[2].is_url);

        // Pinning the URL moves it ahead of newer unpinned entries.
        let url_id = list[2].id;
        assert!(store.toggle_pin(url_id)?);
        let after_pin = store.list()?;
        assert_eq!(after_pin[0].id, url_id);
        assert!(after_pin[0].pinned);
        assert_eq!(
            store.get_content(url_id)?,
            Some("https://rust-lang.org".to_owned())
        );

        // Clear unpinned preserves pinned rows only.
        let cleared = store.clear_unpinned()?;
        assert_eq!(cleared, 2);
        let remaining = store.list()?;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, url_id);

        // Delete removes the pinned item explicitly.
        assert!(store.delete(url_id)?);
        assert!(store.list()?.is_empty());
        assert_eq!(store.get_content(url_id)?, None);
        Ok(())
    }

    #[test]
    fn enforces_max_50_unpinned_while_preserving_all_pinned_entries() -> Result<(), ClipboardError> {
        let mut store = ClipboardStore::open_in_memory()?;

        // Insert and pin 3 early items.
        for i in 0..3_i64 {
            assert!(store.insert_or_bump(&format!("pinned-{i}"), 10 + i)?);
        }
        for item in store.list()? {
            assert!(store.toggle_pin(item.id)?);
        }

        // Insert 60 unpinned items; oldest 10 must be pruned automatically.
        for i in 0..60_i64 {
            assert!(store.insert_or_bump(&format!("entry-{i}"), 1_000 + i)?);
        }

        let items = store.list()?;
        let pinned_count = items.iter().filter(|it| it.pinned).count();
        let unpinned_count = items.iter().filter(|it| !it.pinned).count();
        assert_eq!(pinned_count, 3);
        assert_eq!(unpinned_count, MAX_UNPINNED_ITEMS);

        // Newest unpinned item ("entry-59") is first among unpinned; "entry-0" was evicted.
        assert!(items.iter().any(|it| it.content == "entry-59"));
        assert!(items.iter().any(|it| it.content == "entry-10"));
        assert!(!items.iter().any(|it| it.content == "entry-0"));
        assert!(!items.iter().any(|it| it.content == "entry-9"));
        Ok(())
    }

    #[test]
    fn image_insert_dedup_prunes_to_15_and_cleans_disk_files() -> Result<(), ClipboardError> {
        let media_dir = unique_temp_dir("images");
        let mut store = ClipboardStore::open_in_memory_with_media_dir(media_dir.clone())?;

        // Insert and pin 2 images early.
        let pin1 = sample_rgba(1, 4, 4);
        let pin2 = sample_rgba(2, 4, 4);
        assert!(store.insert_or_bump_image(4, 4, &pin1, 10)?);
        assert!(store.insert_or_bump_image(4, 4, &pin2, 11)?);
        for item in store.list()? {
            assert!(store.toggle_pin(item.id)?);
        }

        // Insert 18 distinct unpinned images -> oldest 3 unpinned PNGs must be pruned from DB AND disk.
        let mut unpinned_paths: Vec<PathBuf> = Vec::with_capacity(18);
        for i in 0..18_u8 {
            let rgba = sample_rgba(20 + i, 8, 6);
            assert!(store.insert_or_bump_image(8, 6, &rgba, 1_000 + i64::from(i))?);
            let latest = store
                .list()?
                .into_iter()
                .find(|it| !it.pinned)
                .ok_or_else(|| ClipboardError::InvalidImage("missing inserted row".to_owned()))?;
            assert_eq!(latest.kind, ClipboardKind::Image);
            assert_eq!(latest.preview, "Görsel · 8×6");
            assert_eq!(latest.image_width, Some(8));
            assert_eq!(latest.image_height, Some(6));
            let path = PathBuf::from(latest.image_path.as_deref().unwrap_or_default());
            assert!(path.exists());
            unpinned_paths.push(path);
        }

        // Duplicate screenshot of entry 17 bumps timestamp without creating a new row or file.
        let dup_rgba = sample_rgba(20 + 17, 8, 6);
        assert!(store.insert_or_bump_image(8, 6, &dup_rgba, 5_000)?);

        // Also keep a text item to verify text limit (50) and image limit (15) stay independent.
        assert!(store.insert_or_bump("kept text", 6_000)?);

        let all = store.list()?;
        let image_items: Vec<&ClipboardItem> = all
            .iter()
            .filter(|it| it.kind == ClipboardKind::Image)
            .collect();
        let pinned_imgs = image_items.iter().filter(|it| it.pinned).count();
        let unpinned_imgs = image_items.iter().filter(|it| !it.pinned).count();
        assert_eq!(pinned_imgs, 2);
        assert_eq!(unpinned_imgs, MAX_UNPINNED_IMAGE_ITEMS);
        assert!(all
            .iter()
            .any(|it| it.kind == ClipboardKind::Text && it.content == "kept text"));

        // Oldest 3 unpinned image files were deleted from disk; retained ones still exist.
        for evicted_path in &unpinned_paths[..3] {
            assert!(!evicted_path.exists());
        }
        for retained_path in &unpinned_paths[3..] {
            assert!(retained_path.exists());
        }

        // Delete one retained unpinned image explicitly -> its PNG disappears from disk.
        let target_del = image_items
            .iter()
            .find(|it| !it.pinned)
            .copied()
            .ok_or_else(|| ClipboardError::InvalidImage("missing unpinned image".to_owned()))?;
        let del_path = PathBuf::from(target_del.image_path.as_deref().unwrap_or_default());
        assert!(del_path.exists());
        assert!(store.delete(target_del.id)?);
        assert!(!del_path.exists());

        // Clear unpinned removes remaining 14 unpinned images + text, keeping pinned images & files intact.
        let cleared = store.clear_unpinned()?;
        assert_eq!(cleared, (MAX_UNPINNED_IMAGE_ITEMS - 1) + 1);
        for remaining_unpinned in &unpinned_paths[3..] {
            assert!(!remaining_unpinned.exists());
        }

        let after_clear = store.list()?;
        assert_eq!(after_clear.len(), 2);
        for pinned in &after_clear {
            let p = PathBuf::from(pinned.image_path.as_deref().unwrap_or_default());
            assert!(p.exists());
        }

        let _ = std::fs::remove_dir_all(&media_dir);
        Ok(())
    }

    #[test]
    fn migrates_legacy_text_only_clipboard_db_without_data_loss() -> Result<(), ClipboardError> {
        let root = unique_temp_dir("migrate");
        std::fs::create_dir_all(&root)?;
        let db_path = root.join("clipboard.db");

        // Create legacy table schema matching the earlier version (without kind / image_* columns).
        {
            let conn = Connection::open(&db_path)?;
            conn.execute_batch(
                "CREATE TABLE clipboard_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content TEXT NOT NULL,
                    content_hash TEXT NOT NULL UNIQUE,
                    is_url INTEGER NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    updated_at_ms INTEGER NOT NULL
                );
                INSERT INTO clipboard_items (content, content_hash, is_url, pinned, updated_at_ms)
                VALUES ('legacy note', 'legacyhash', 0, 1, 12345);",
            )?;
        }

        let mut store = ClipboardStore::open(&db_path)?;
        let rgba = sample_rgba(99, 2, 2);
        assert!(store.insert_or_bump_image(2, 2, &rgba, 99999)?);

        let items = store.list()?;
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].kind, ClipboardKind::Text);
        assert_eq!(items[0].content, "legacy note");
        assert!(items[0].pinned);
        assert_eq!(items[1].kind, ClipboardKind::Image);
        assert_eq!(items[1].preview, "Görsel · 2×2");

        drop(store);
        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn insert_or_bump_files_deduplicates_and_hydrates_metadata() -> Result<(), ClipboardError> {
        let root = unique_temp_dir("files");
        std::fs::create_dir_all(&root)?;
        let pdf_path = root.join("order-2026.pdf");
        let dir_path = root.join("Projects");
        std::fs::write(&pdf_path, vec![0u8; 2048])?;
        std::fs::create_dir_all(&dir_path)?;

        let mut store = ClipboardStore::open_in_memory()?;
        assert!(!store.insert_or_bump_files(&[], 100)?);

        assert!(store.insert_or_bump_files(std::slice::from_ref(&pdf_path), 1000)?);
        // Re-copying the exact same file list bumps timestamp without duplicating the row.
        assert!(store.insert_or_bump_files(std::slice::from_ref(&pdf_path), 2000)?);
        assert!(store.insert_or_bump_files(std::slice::from_ref(&dir_path), 3000)?);

        let items = store.list()?;
        assert_eq!(items.len(), 2);

        assert_eq!(items[0].kind, ClipboardKind::Files);
        assert_eq!(items[0].primary_file_name.as_deref(), Some("Projects"));
        assert_eq!(items[0].primary_file_kind, Some(veil_core::ShelfFileKind::Folder));
        assert_eq!(items[0].primary_ext_badge.as_deref(), Some("DIR"));
        assert!(items[0].primary_is_dir);

        assert_eq!(items[1].kind, ClipboardKind::Files);
        assert_eq!(items[1].created_at_unix_ms, 2000);
        assert_eq!(items[1].primary_file_name.as_deref(), Some("order-2026.pdf"));
        assert_eq!(items[1].primary_file_kind, Some(veil_core::ShelfFileKind::Pdf));
        assert_eq!(items[1].primary_ext_badge.as_deref(), Some("PDF"));
        assert!(!items[1].primary_is_dir);
        assert_eq!(items[1].files_total_bytes, Some(2048));

        let _ = std::fs::remove_dir_all(&root);
        Ok(())
    }
}

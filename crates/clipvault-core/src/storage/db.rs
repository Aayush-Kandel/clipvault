use std::collections::BTreeMap;

use super::model::{ClipItem, ClipKind, InsertOutcome, now_ms};
use super::blob::BlobStore;

#[derive(Debug)]
pub struct StoredBlob {
    pub hash: String,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug)]
pub enum StorageError {
    Db(String),
    Blob(String),
    NotFound,
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StorageError::Db(m) => write!(f, "database error: {m}"),
            StorageError::Blob(m) => write!(f, "blob store error: {m}"),
            StorageError::NotFound => write!(f, "item not found"),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<rusqlite::Error> for StorageError {
    fn from(e: rusqlite::Error) -> Self {
        StorageError::Db(e.to_string())
    }
}

impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::Blob(e.to_string())
    }
}

#[derive(Debug, Clone, Default)]
pub struct ListQuery {
    pub search: Option<String>,
    pub limit: usize,
    pub offset: usize,
    pub pinned_only: bool,
}

impl ListQuery {
    pub fn recent(limit: usize) -> Self {
        Self {
            limit,
            ..Default::default()
        }
    }
}

pub struct Storage {
    conn: rusqlite::Connection,
    blobs: BlobStore,
    library: String,
}

impl Storage {
    /// Open (or create) a library database in WAL mode and run migrations.
    pub fn open(db_path: &std::path::Path, blob_root: &std::path::Path, library: &str) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = rusqlite::Connection::open(db_path)?;
        Self::configure(&conn)?;
        let blobs = BlobStore::new(blob_root)?;
        let store = Self {
            conn,
            blobs,
            library: library.to_string(),
        };
        store.migrate()?;
        Ok(store)
    }

    fn configure(conn: &rusqlite::Connection) -> Result<(), StorageError> {
        // WAL keeps readers unblocked while the daemon writes; NORMAL is the
        // documented safe pairing with WAL (crash-safe, no fsync per commit).
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StorageError::Db(format!(
                "SQLite refused WAL mode (reported '{mode}')"
            )));
        }
        conn.execute_batch(
            "PRAGMA synchronous=NORMAL;
             PRAGMA foreign_keys=ON;
             PRAGMA busy_timeout=5000;
             PRAGMA temp_store=MEMORY;",
        )?;
        Ok(())
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS items (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                kind        TEXT    NOT NULL,
                content     TEXT,
                blob_hash   TEXT,
                byte_len    INTEGER NOT NULL,
                preview     TEXT    NOT NULL,
                source_app  TEXT,
                created_at  INTEGER NOT NULL,
                pinned      INTEGER NOT NULL DEFAULT 0,
                hash        TEXT    NOT NULL,
                width       INTEGER,
                height      INTEGER
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_items_lib_hash ON items(hash);
            CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_items_pinned ON items(pinned DESC, created_at DESC);

            CREATE VIRTUAL TABLE IF NOT EXISTS items_fts USING fts5(
                content,
                content='items',
                content_rowid='id',
                tokenize='unicode61 remove_diacritics 2'
            );

            CREATE TRIGGER IF NOT EXISTS items_ai AFTER INSERT ON items BEGIN
                INSERT INTO items_fts(rowid, content) VALUES (new.id, COALESCE(new.content, ''));
            END;
            CREATE TRIGGER IF NOT EXISTS items_ad AFTER DELETE ON items BEGIN
                INSERT INTO items_fts(items_fts, rowid, content) VALUES('delete', old.id, COALESCE(old.content, ''));
            END;
            CREATE TRIGGER IF NOT EXISTS items_au AFTER UPDATE ON items BEGIN
                INSERT INTO items_fts(items_fts, rowid, content) VALUES('delete', old.id, COALESCE(old.content, ''));
                INSERT INTO items_fts(rowid, content) VALUES (new.id, COALESCE(new.content, ''));
            END;
            "#,
        )?;
        Ok(())
    }

    pub fn library(&self) -> &str {
        &self.library
    }

    pub fn blob_store(&self) -> &BlobStore {
        &self.blobs
    }

    /// Capture text. Identical payloads bump the existing row instead of adding one.
    pub fn insert_text(
        &self,
        text: &str,
        source_app: Option<&str>,
    ) -> Result<InsertOutcome, StorageError> {
        let hash = super::blob::sha256_hex(text.as_bytes());
        let preview = super::model::make_preview(text, 160);
        let now = now_ms();

        if let Some(id) = self.id_for_hash(&hash)? {
            // Same payload captured again: move it back to the top, keep pin state.
            self.conn.execute(
                "UPDATE items SET created_at = MAX(?2, (SELECT COALESCE(MAX(created_at), 0) FROM items) + 1), \n                 source_app = COALESCE(?3, source_app) WHERE id = ?1",
                rusqlite::params![id, now, source_app],
            )?;
            let item = self.get(id)?.ok_or(StorageError::NotFound)?;
            return Ok(InsertOutcome::Duplicate(item));
        }

        let id: i64 = self.conn.query_row(
            "INSERT INTO items (kind, content, blob_hash, byte_len, preview, source_app, created_at, pinned, hash)
             VALUES ('text', ?1, NULL, ?2, ?3, ?4, ?5, 0, ?6)
             RETURNING id",
            rusqlite::params![text, text.len() as i64, preview, source_app, now, hash],
            |row| row.get::<_, i64>(0),
        )?;
        let item = self.get(id)?.ok_or(StorageError::NotFound)?;
        Ok(InsertOutcome::Inserted(item))
    }

    fn id_for_hash(&self, hash: &str) -> Result<Option<i64>, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT id FROM items WHERE hash = ?1", [hash], |r| r.get(0))
            .optional()?)
    }

    /// Capture an image: bytes go to the blob store, metadata to SQLite.
    pub fn insert_image(
        &self,
        png: &[u8],
        width: u32,
        height: u32,
        source_app: Option<&str>,
    ) -> Result<InsertOutcome, StorageError> {
        let hash = self.blobs.put(png)?;
        let preview = super::model::image_preview(width, height, png.len());
        let now = now_ms();

        if let Some(id) = self.id_for_hash(&hash)? {
            self.conn.execute(
                "UPDATE items SET created_at = MAX(?2, (SELECT COALESCE(MAX(created_at), 0) FROM items) + 1), \n                 source_app = COALESCE(?3, source_app) WHERE id = ?1",
                rusqlite::params![id, now, source_app],
            )?;
            let item = self.get(id)?.ok_or(StorageError::NotFound)?;
            return Ok(InsertOutcome::Duplicate(item));
        }

        let id: i64 = self.conn.query_row(
            "INSERT INTO items (kind, content, blob_hash, byte_len, preview, source_app, created_at, pinned, hash, width, height)
             VALUES ('image', NULL, ?1, ?2, ?3, ?4, ?5, 0, ?1, ?6, ?7)
             RETURNING id",
            rusqlite::params![hash, png.len() as i64, preview, source_app, now, width, height],
            |row| row.get::<_, i64>(0),
        )?;
        let item = self.get(id)?.ok_or(StorageError::NotFound)?;
        Ok(InsertOutcome::Inserted(item))
    }

    /// Load the bytes for an image item.
    pub fn blob_for(&self, item: &ClipItem) -> Result<Option<StoredBlob>, StorageError> {
        let Some(hash) = item.blob_hash.as_deref() else {
            return Ok(None);
        };
        let bytes = self.blobs.get(hash)?;
        Ok(Some(StoredBlob {
            hash: hash.to_string(),
            width: 0,
            height: 0,
            bytes,
        }))
    }

    pub fn get(&self, id: i64) -> Result<Option<ClipItem>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, content, blob_hash, byte_len, preview, source_app, created_at, pinned
             FROM items WHERE id = ?1",
        )?;
        let mut rows = stmt.query([id])?;
        Ok(match rows.next()? {
            Some(row) => Some(row_to_item(row)?),
            None => None,
        })
    }

    pub fn list(&self, query: &ListQuery) -> Result<Vec<ClipItem>, StorageError> {
        let limit = if query.limit == 0 { 50 } else { query.limit.min(2000) } as i64;
        let offset = query.offset as i64;
        let search = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let mut items = Vec::new();
        if let Some(term) = search {
            let fts = match to_fts_query(term) {
                Some(q) => q,
                None => return Ok(items),
            };
            let sql = if query.pinned_only {
                "SELECT i.id, i.kind, i.content, i.blob_hash, i.byte_len, i.preview, i.source_app, i.created_at, i.pinned
                 FROM items i JOIN items_fts f ON f.rowid = i.id
                 WHERE items_fts MATCH ?1 AND i.pinned = 1
                 ORDER BY i.pinned DESC, i.created_at DESC, i.id DESC LIMIT ?2 OFFSET ?3"
            } else {
                "SELECT i.id, i.kind, i.content, i.blob_hash, i.byte_len, i.preview, i.source_app, i.created_at, i.pinned
                 FROM items i JOIN items_fts f ON f.rowid = i.id
                 WHERE items_fts MATCH ?1
                 ORDER BY i.pinned DESC, i.created_at DESC, i.id DESC LIMIT ?2 OFFSET ?3"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let mut rows = stmt.query(rusqlite::params![fts, limit, offset])?;
            while let Some(row) = rows.next()? {
                items.push(row_to_item(row)?);
            }
        } else {
            let sql = if query.pinned_only {
                "SELECT id, kind, content, blob_hash, byte_len, preview, source_app, created_at, pinned
                 FROM items WHERE pinned = 1 ORDER BY created_at DESC, id DESC LIMIT ?1 OFFSET ?2"
            } else {
                "SELECT id, kind, content, blob_hash, byte_len, preview, source_app, created_at, pinned
                 FROM items ORDER BY pinned DESC, created_at DESC, id DESC LIMIT ?1 OFFSET ?2"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let mut rows = stmt.query(rusqlite::params![limit, offset])?;
            while let Some(row) = rows.next()? {
                items.push(row_to_item(row)?);
            }
        }
        Ok(items)
    }

    pub fn count(&self) -> Result<i64, StorageError> {
        Ok(self
            .conn
            .query_row("SELECT COUNT(*) FROM items", [], |r| r.get(0))?)
    }

    pub fn set_pinned(&self, id: i64, pinned: bool) -> Result<(), StorageError> {
        let changed = self.conn.execute(
            "UPDATE items SET pinned = ?2 WHERE id = ?1",
            rusqlite::params![id, i64::from(pinned)],
        )?;
        if changed == 0 {
            return Err(StorageError::NotFound);
        }
        Ok(())
    }

    pub fn delete(&self, id: i64) -> Result<(), StorageError> {
        let hash: Option<String> = self
            .conn
            .query_row("SELECT blob_hash FROM items WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        let changed = self.conn.execute("DELETE FROM items WHERE id = ?1", [id])?;
        if changed == 0 {
            return Err(StorageError::NotFound);
        }
        if let Some(hash) = hash {
            let still_referenced: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM items WHERE blob_hash = ?1",
                [&hash],
                |r| r.get(0),
            )?;
            if still_referenced == 0 {
                let _ = self.blobs.remove(&hash);
            }
        }
        Ok(())
    }

    pub fn clear(&self, keep_pinned: bool) -> Result<usize, StorageError> {
        let hashes: Vec<String> = {
            let sql = if keep_pinned {
                "SELECT blob_hash FROM items WHERE pinned = 0 AND blob_hash IS NOT NULL"
            } else {
                "SELECT blob_hash FROM items WHERE blob_hash IS NOT NULL"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let mut rows = stmt.query([])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row.get::<_, String>(0)?);
            }
            out
        };
        let removed = if keep_pinned {
            self.conn.execute("DELETE FROM items WHERE pinned = 0", [])?
        } else {
            self.conn.execute("DELETE FROM items", [])?
        };
        for hash in hashes {
            let still: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM items WHERE blob_hash = ?1",
                [&hash],
                |r| r.get(0),
            )?;
            if still == 0 {
                let _ = self.blobs.remove(&hash);
            }
        }
        Ok(removed)
    }

    /// Delete entries older than `cutoff_ms`. Pinned entries survive.
    pub fn prune_before(&self, cutoff_ms: i64) -> Result<usize, StorageError> {
        let hashes: Vec<String> = {
            let mut stmt = self.conn.prepare(
                "SELECT blob_hash FROM items WHERE pinned = 0 AND created_at <= ?1 AND blob_hash IS NOT NULL",
            )?;
            let mut rows = stmt.query([cutoff_ms])?;
            let mut out = Vec::new();
            while let Some(row) = rows.next()? {
                out.push(row.get::<_, String>(0)?);
            }
            out
        };
        let removed = self.conn.execute(
            "DELETE FROM items WHERE pinned = 0 AND created_at <= ?1",
            [cutoff_ms],
        )?;
        for hash in hashes {
            let still: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM items WHERE blob_hash = ?1",
                [&hash],
                |r| r.get(0),
            )?;
            if still == 0 {
                let _ = self.blobs.remove(&hash);
            }
        }
        Ok(removed)
    }

    /// Every image hash still referenced by a row (for blob garbage collection).
    pub fn live_blob_hashes(&self) -> Result<Vec<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT blob_hash FROM items WHERE blob_hash IS NOT NULL")?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row.get::<_, String>(0)?);
        }
        Ok(out)
    }

    /// Merge the WAL back into the main database file.
    pub fn checkpoint(&self) -> Result<(), StorageError> {
        self.conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    pub fn integrity_check(&self) -> Result<bool, StorageError> {
        let result: String = self.conn.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        Ok(result.eq_ignore_ascii_case("ok"))
    }

    /// Consistent snapshot into `target` using SQLite's `VACUUM INTO`.
    /// Refuses to overwrite an existing file unless `allow_overwrite` is set.
    pub fn backup_db_to(
        &self,
        target: &std::path::Path,
        allow_overwrite: bool,
    ) -> Result<(), StorageError> {
        if target.exists() {
            if !allow_overwrite {
                return Err(StorageError::Db(format!(
                    "refusing to overwrite existing backup '{}'",
                    target.display()
                )));
            }
            std::fs::remove_file(target)?;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        self.conn.execute("VACUUM INTO ?1", [target.to_string_lossy().to_string()])?;
        Ok(())
    }

    pub fn export_stats(&self) -> Result<BTreeMap<String, i64>, StorageError> {
        let mut stats = BTreeMap::new();
        stats.insert("items".into(), self.count()?);
        let images: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items WHERE kind = 'image'",
            [],
            |r| r.get(0),
        )?;
        stats.insert("images".into(), images);
        let pinned: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items WHERE pinned = 1",
            [],
            |r| r.get(0),
        )?;
        stats.insert("pinned".into(), pinned);
        Ok(stats)
    }

    pub fn blob_bytes(&self) -> u64 {
        self.blobs.total_bytes()
    }

    pub fn db_path(&self) -> Option<String> {
        self.conn
            .query_row("PRAGMA database_list", [], |r| r.get::<_, String>(2))
            .ok()
    }
}

fn row_to_item(row: &rusqlite::Row<'_>) -> Result<ClipItem, rusqlite::Error> {
    let kind_raw: String = row.get(1)?;
    Ok(ClipItem {
        id: row.get(0)?,
        kind: ClipKind::from_str(&kind_raw),
        content: row.get(2)?,
        blob_hash: row.get(3)?,
        byte_len: row.get(4)?,
        preview: row.get(5)?,
        source_app: row.get(6)?,
        created_at: row.get(7)?,
        pinned: row.get::<_, i64>(8)? != 0,
    })
}

/// Turn user input into a safe FTS5 MATCH expression: every whitespace-separated
/// token becomes a quoted prefix term, so punctuation and FTS operators typed by
/// the user can never produce a syntax error.
pub fn to_fts_query(input: &str) -> Option<String> {
    let tokens: Vec<String> = input
        .split_whitespace()
        .filter(|t| t.chars().any(|c| c.is_alphanumeric()))
        .map(|t| format!("\"{}\"*", t.replace('"', "\"\"")))
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

trait OptionalRow<T> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error>;
}

impl<T> OptionalRow<T> for Result<T, rusqlite::Error> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

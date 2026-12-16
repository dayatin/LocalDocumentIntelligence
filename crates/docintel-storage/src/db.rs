//! Local SQLite + FTS5 database repository for documents, pages, jobs, checkpoints, models, and settings.

use std::path::Path;

use docintel_types::{
    DocIntelError, DocIntelResult, DocumentId, JobId, PageIndex, ProcessingProfile,
    PRESET_ID_CLEAN_DIGITAL_BOOK,
};
use rusqlite::{params, Connection, OptionalExtension};

use crate::migrations::{configure_and_migrate, current_schema_version, map_sqlite_err};

/// Persisted document metadata row (`documents` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentRecord {
    /// Local document ID.
    pub id: DocumentId,
    /// Display title.
    pub title: String,
    /// SHA-256 of the source file.
    pub source_hash_sha256: String,
    /// Relative blob path in [`crate::BlobStore`].
    pub blob_path: String,
    /// Total page count.
    pub page_count: u32,
    /// MIME type (e.g. `application/pdf`).
    pub mime_type: String,
    /// Unix epoch seconds created.
    pub created_at: i64,
    /// Unix epoch seconds updated.
    pub updated_at: i64,
    /// JSON-serialized tags array.
    pub tags_json: String,
}

/// Persisted page metadata row (`pages` table).
#[derive(Debug, Clone, PartialEq)]
pub struct PageRecord {
    /// Owning document ID.
    pub doc_id: DocumentId,
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Page width in PDF points.
    pub width_pt: f64,
    /// Page height in PDF points.
    pub height_pt: f64,
    /// Clockwise rotation (`0`, `90`, `180`, `270`).
    pub rotation: u16,
    /// Processing status (e.g. `pending`, `ocr_done`).
    pub ocr_status: String,
    /// Optional relative path to serialized `DocumentIr` page blob.
    pub ir_blob_path: Option<String>,
    /// Optional mean OCR confidence (`0.0..=1.0`).
    pub avg_confidence: Option<f64>,
}

/// Full-text search match returned from `ocr_fts` (FTS5).
#[derive(Debug, Clone, PartialEq)]
pub struct FtsSearchHit {
    /// Matched document ID.
    pub doc_id: DocumentId,
    /// Matched page index.
    pub page_index: PageIndex,
    /// Highlighted snippet around the matched query term.
    pub snippet: String,
    /// BM25 relevance score (lower is more relevant in SQLite FTS5).
    pub bm25_score: f64,
}

/// Persisted OCR page cache row (`ocr_page_cache` table, `v1.2-1.3.1`).
///
/// Keyed by `(content_sha256, engine_version, language_key)` so identical scanned page bitmaps
/// are never re-OCRed unnecessarily across repeated runs or batch retries.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrPageCacheEntry {
    /// Hex SHA-256 of the normalized page/image content bytes.
    pub content_sha256: String,
    /// OCR engine identifier + pack version (e.g., `"paddle_ort_v1:ppocr-v4-en"`).
    pub engine_version: String,
    /// Canonical sorted language key (e.g., `"en"` or `"en+fr"`).
    pub language_key: String,
    /// Serialized [`docintel_ocr::PageOcrResult`] JSON payload.
    pub ocr_json: String,
    /// Mean OCR confidence (`0.0..=1.0`).
    pub mean_confidence: f64,
    /// Unix epoch seconds when cached.
    pub created_at: i64,
    /// Unix epoch seconds when last hit (used for bounded LRU eviction).
    pub last_accessed_at: i64,
}

/// Persisted mixed-batch OCR task row (`batch_ocr_tasks` table, `v1.2-2.3.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct BatchOcrTaskRecord {
    /// Unique task identifier.
    pub task_id: String,
    /// Owning batch queue identifier.
    pub batch_id: String,
    /// Local input file path (PDF, single image, or multi-page TIFF).
    pub input_path: String,
    /// Detected input kind (`"pdf"`, `"image"`, `"multipage_tiff"`).
    pub input_kind: String,
    /// Total pages/frames detected in the input.
    pub page_count: u32,
    /// Human-readable processing mode label (`"full_pdf"`, `"single_image"`, `"multipage_tiff"`).
    pub mode_label: String,
    /// Lifecycle status (`"queued"`, `"running"`, `"paused"`, `"completed"`, `"failed"`, `"cancelled"`).
    pub status: String,
    /// Completed pages count.
    pub completed_pages: u32,
    /// Failed pages count.
    pub failed_pages: u32,
    /// Generated searchable PDF output path (when completed).
    pub output_pdf_path: Option<String>,
    /// JSON array of companion export paths (`.txt`, `.docx`, `.json`, `.csv`, `.md`, figures).
    pub companion_outputs_json: String,
    /// Last error detail if `status == "failed"`.
    pub error_message: Option<String>,
    /// Rolling throughput in pages/second.
    pub pages_per_sec: f64,
    /// Unix epoch seconds created.
    pub created_at: i64,
    /// Unix epoch seconds last updated.
    pub updated_at: i64,
}

/// Persisted background processing job row (`jobs` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    /// Job identifier.
    pub job_id: JobId,
    /// Job kind (e.g. `ocr`, `restore`, `reconstruct`).
    pub kind: String,
    /// Lifecycle status (`queued`, `running`, `completed`, `cancelled`, `failed`).
    pub status: String,
    /// Unix epoch seconds created.
    pub created_at: i64,
    /// Unix epoch seconds updated.
    pub updated_at: i64,
    /// JSON-serialized job options.
    pub config_json: String,
    /// Optional redacted error code.
    pub error_code: Option<String>,
}

/// Settings key storing the active [`ProcessingProfile::id`].
pub const ACTIVE_PROCESSING_PROFILE_SETTING_KEY: &str = "active_processing_profile_id";

/// Persisted [`ProcessingProfile`] record (`processing_profiles` table).
#[derive(Debug, Clone, PartialEq)]
pub struct ProcessingProfileRecord {
    /// Typed profile configuration.
    pub profile: ProcessingProfile,
    /// True for canonical protected presets (`Fast Scan`, `Clean Digital Book`, `Archival High-Accuracy`).
    pub is_builtin: bool,
    /// Unix epoch seconds created.
    pub created_at: i64,
    /// Unix epoch seconds last updated.
    pub updated_at: i64,
}

/// Persisted verified local model registry entry (`models` table).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRecord {
    /// Model identifier.
    pub model_id: String,
    /// Semantic or manifest version.
    pub version: String,
    /// Model category (`ocr_det`, `ocr_rec`, `layout`, `summary`).
    pub kind: String,
    /// Lowercase SHA-256 hex digest.
    pub sha256: String,
    /// Whether Ed25519 manifest signature was verified before install.
    pub signature_verified: bool,
    /// Local path inside app-private `modelsDir`.
    pub local_path: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Unix epoch seconds installed.
    pub installed_at: i64,
}

/// Bundled local SQLite + FTS5 database handle.
pub struct LocalDatabase {
    conn: Connection,
    path: Option<std::path::PathBuf>,
}

impl LocalDatabase {
    /// Opens or creates a SQLite database at `path` and runs pending migrations.
    pub fn open(path: &Path) -> DocIntelResult<Self> {
        let mut conn = Connection::open(path).map_err(|err| map_sqlite_err("DB_OPEN", err))?;
        configure_and_migrate(&mut conn)?;
        Ok(Self {
            conn,
            path: Some(path.to_path_buf()),
        })
    }

    /// Opens an isolated in-memory SQLite database (useful for deterministic unit tests).
    pub fn open_in_memory() -> DocIntelResult<Self> {
        let mut conn =
            Connection::open_in_memory().map_err(|err| map_sqlite_err("DB_OPEN_MEM", err))?;
        configure_and_migrate(&mut conn)?;
        Ok(Self { conn, path: None })
    }

    /// Returns the filesystem path of this database when file-backed (non-SQLCipher), or `None`.
    pub fn database_path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Opens a page-level encrypted SQLCipher database when compiled with `--features sqlcipher`.
    #[cfg(feature = "sqlcipher")]
    pub fn open_sqlcipher(
        path: &Path,
        key: &crate::encryption::DatabaseCipherKey,
    ) -> DocIntelResult<Self> {
        let mut conn =
            Connection::open(path).map_err(|err| map_sqlite_err("DB_OPEN_SQLCIPHER", err))?;
        let key_literal = key.to_sqlcipher_hex_literal();
        conn.pragma_update(None, "key", &*key_literal)
            .map_err(|err| map_sqlite_err("SQLCIPHER_KEY", err))?;
        configure_and_migrate(&mut conn)?;
        Ok(Self { conn, path: None })
    }

    /// Rotates the SQLCipher encryption key on an open database (`--features sqlcipher`).
    #[cfg(feature = "sqlcipher")]
    pub fn rekey_sqlcipher(
        &self,
        new_key: &crate::encryption::DatabaseCipherKey,
    ) -> DocIntelResult<()> {
        let key_literal = new_key.to_sqlcipher_hex_literal();
        self.conn
            .pragma_update(None, "rekey", &*key_literal)
            .map_err(|err| map_sqlite_err("SQLCIPHER_REKEY", err))
    }

    /// Flushes and truncates the SQLite WAL file into the primary database file before sealing.
    pub(crate) fn checkpoint_wal_truncate(&self) -> DocIntelResult<()> {
        self.conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|err| map_sqlite_err("WAL_CHECKPOINT", err))
    }

    /// Returns the current applied schema migration version.
    pub fn schema_version(&self) -> DocIntelResult<u32> {
        current_schema_version(&self.conn)
    }

    /// Inserts or updates a document record.
    pub fn upsert_document(&self, doc: &DocumentRecord) -> DocIntelResult<()> {
        self.conn
            .execute(
                "INSERT INTO documents (id, title, source_hash_sha256, blob_path, page_count, mime_type, created_at, updated_at, tags_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(id) DO UPDATE SET
                   title = excluded.title,
                   source_hash_sha256 = excluded.source_hash_sha256,
                   blob_path = excluded.blob_path,
                   page_count = excluded.page_count,
                   mime_type = excluded.mime_type,
                   updated_at = excluded.updated_at,
                   tags_json = excluded.tags_json",
                params![
                    doc.id.0,
                    doc.title,
                    doc.source_hash_sha256,
                    doc.blob_path,
                    doc.page_count,
                    doc.mime_type,
                    doc.created_at,
                    doc.updated_at,
                    doc.tags_json,
                ],
            )
            .map_err(|err| map_sqlite_err("DOC_UPSERT", err))?;
        Ok(())
    }

    /// Fetches a document by ID.
    pub fn get_document(&self, id: &DocumentId) -> DocIntelResult<Option<DocumentRecord>> {
        self.conn
            .query_row(
                "SELECT id, title, source_hash_sha256, blob_path, page_count, mime_type, created_at, updated_at, tags_json
                 FROM documents WHERE id = ?1",
                params![id.0],
                |row| {
                    Ok(DocumentRecord {
                        id: DocumentId(row.get(0)?),
                        title: row.get(1)?,
                        source_hash_sha256: row.get(2)?,
                        blob_path: row.get(3)?,
                        page_count: row.get(4)?,
                        mime_type: row.get(5)?,
                        created_at: row.get(6)?,
                        updated_at: row.get(7)?,
                        tags_json: row.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(|err| map_sqlite_err("DOC_GET", err))
    }

    /// Lists all documents ordered by most recently updated first.
    pub fn list_documents(&self) -> DocIntelResult<Vec<DocumentRecord>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT id, title, source_hash_sha256, blob_path, page_count, mime_type, created_at, updated_at, tags_json
                 FROM documents ORDER BY updated_at DESC, id ASC",
            )
            .map_err(|err| map_sqlite_err("DOC_LIST_PREP", err))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(DocumentRecord {
                    id: DocumentId(row.get(0)?),
                    title: row.get(1)?,
                    source_hash_sha256: row.get(2)?,
                    blob_path: row.get(3)?,
                    page_count: row.get(4)?,
                    mime_type: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                    tags_json: row.get(8)?,
                })
            })
            .map_err(|err| map_sqlite_err("DOC_LIST_QUERY", err))?;

        let mut docs = Vec::new();
        for row in rows {
            docs.push(row.map_err(|err| map_sqlite_err("DOC_LIST_ROW", err))?);
        }
        Ok(docs)
    }

    /// Deletes a document, its cascaded page rows, and its FTS5 index entries atomically.
    pub fn delete_document(&mut self, id: &DocumentId) -> DocIntelResult<bool> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| map_sqlite_err("DOC_DEL_TX", err))?;
        tx.execute("DELETE FROM ocr_fts WHERE doc_id = ?1", params![id.0])
            .map_err(|err| map_sqlite_err("DOC_DEL_FTS", err))?;
        let deleted = tx
            .execute("DELETE FROM documents WHERE id = ?1", params![id.0])
            .map_err(|err| map_sqlite_err("DOC_DEL", err))?;
        tx.commit()
            .map_err(|err| map_sqlite_err("DOC_DEL_COMMIT", err))?;
        Ok(deleted > 0)
    }

    /// Atomically persists a document row together with all of its page metadata and FTS5 text
    /// inside a single SQLite transaction (`REQ-PERF-006`).
    pub fn upsert_document_with_pages_tx(
        &mut self,
        doc: &DocumentRecord,
        pages_and_text: &[(PageRecord, String)],
    ) -> DocIntelResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| map_sqlite_err("DOC_IMPORT_TX", err))?;
        tx.execute(
            "INSERT INTO documents (id, title, source_hash_sha256, blob_path, page_count, mime_type, created_at, updated_at, tags_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
               title = excluded.title,
               source_hash_sha256 = excluded.source_hash_sha256,
               blob_path = excluded.blob_path,
               page_count = excluded.page_count,
               mime_type = excluded.mime_type,
               updated_at = excluded.updated_at,
               tags_json = excluded.tags_json",
            params![
                doc.id.0,
                doc.title,
                doc.source_hash_sha256,
                doc.blob_path,
                doc.page_count,
                doc.mime_type,
                doc.created_at,
                doc.updated_at,
                doc.tags_json,
            ],
        )
        .map_err(|err| map_sqlite_err("DOC_IMPORT_UPSERT", err))?;

        for (page, text) in pages_and_text {
            tx.execute(
                "INSERT INTO pages (doc_id, page_index, width_pt, height_pt, rotation, ocr_status, ir_blob_path, avg_confidence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(doc_id, page_index) DO UPDATE SET
                   width_pt = excluded.width_pt,
                   height_pt = excluded.height_pt,
                   rotation = excluded.rotation,
                   ocr_status = excluded.ocr_status,
                   ir_blob_path = excluded.ir_blob_path,
                   avg_confidence = excluded.avg_confidence",
                params![
                    page.doc_id.0,
                    page.page_index.0,
                    page.width_pt,
                    page.height_pt,
                    page.rotation,
                    page.ocr_status,
                    page.ir_blob_path,
                    page.avg_confidence,
                ],
            )
            .map_err(|err| map_sqlite_err("PAGE_IMPORT_UPSERT", err))?;

            if !text.trim().is_empty() {
                tx.execute(
                    "DELETE FROM ocr_fts WHERE doc_id = ?1 AND page_index = ?2",
                    params![doc.id.0, page.page_index.0],
                )
                .map_err(|err| map_sqlite_err("FTS_IMPORT_CLEAR", err))?;
                tx.execute(
                    "INSERT INTO ocr_fts (doc_id, page_index, content) VALUES (?1, ?2, ?3)",
                    params![doc.id.0, page.page_index.0, text],
                )
                .map_err(|err| map_sqlite_err("FTS_IMPORT_INSERT", err))?;
            }
        }

        tx.commit()
            .map_err(|err| map_sqlite_err("DOC_IMPORT_COMMIT", err))?;
        Ok(())
    }

    /// Inserts or updates a page record.
    pub fn upsert_page(&self, page: &PageRecord) -> DocIntelResult<()> {
        self.conn
            .execute(
                "INSERT INTO pages (doc_id, page_index, width_pt, height_pt, rotation, ocr_status, ir_blob_path, avg_confidence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(doc_id, page_index) DO UPDATE SET
                   width_pt = excluded.width_pt,
                   height_pt = excluded.height_pt,
                   rotation = excluded.rotation,
                   ocr_status = excluded.ocr_status,
                   ir_blob_path = excluded.ir_blob_path,
                   avg_confidence = excluded.avg_confidence",
                params![
                    page.doc_id.0,
                    page.page_index.0,
                    page.width_pt,
                    page.height_pt,
                    page.rotation,
                    page.ocr_status,
                    page.ir_blob_path,
                    page.avg_confidence,
                ],
            )
            .map_err(|err| map_sqlite_err("PAGE_UPSERT", err))?;
        Ok(())
    }

    /// Returns all pages for a document sorted by ascending `page_index`.
    pub fn get_pages(&self, doc_id: &DocumentId) -> DocIntelResult<Vec<PageRecord>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT doc_id, page_index, width_pt, height_pt, rotation, ocr_status, ir_blob_path, avg_confidence
                 FROM pages WHERE doc_id = ?1 ORDER BY page_index ASC",
            )
            .map_err(|err| map_sqlite_err("PAGE_LIST_PREP", err))?;
        let rows = stmt
            .query_map(params![doc_id.0], |row| {
                Ok(PageRecord {
                    doc_id: DocumentId(row.get(0)?),
                    page_index: PageIndex(row.get(1)?),
                    width_pt: row.get(2)?,
                    height_pt: row.get(3)?,
                    rotation: row.get(4)?,
                    ocr_status: row.get(5)?,
                    ir_blob_path: row.get(6)?,
                    avg_confidence: row.get(7)?,
                })
            })
            .map_err(|err| map_sqlite_err("PAGE_LIST_QUERY", err))?;

        let mut pages = Vec::new();
        for row in rows {
            pages.push(row.map_err(|err| map_sqlite_err("PAGE_LIST_ROW", err))?);
        }
        Ok(pages)
    }

    /// Replaces the FTS5 full-text index content for a given `(doc_id, page_index)`.
    pub fn index_page_text(
        &mut self,
        doc_id: &DocumentId,
        page_index: PageIndex,
        text: &str,
    ) -> DocIntelResult<()> {
        let tx = self
            .conn
            .transaction()
            .map_err(|err| map_sqlite_err("FTS_TX", err))?;
        tx.execute(
            "DELETE FROM ocr_fts WHERE doc_id = ?1 AND page_index = ?2",
            params![doc_id.0, page_index.0],
        )
        .map_err(|err| map_sqlite_err("FTS_DEL", err))?;
        tx.execute(
            "INSERT INTO ocr_fts (doc_id, page_index, content) VALUES (?1, ?2, ?3)",
            params![doc_id.0, page_index.0, text],
        )
        .map_err(|err| map_sqlite_err("FTS_INSERT", err))?;
        tx.commit()
            .map_err(|err| map_sqlite_err("FTS_COMMIT", err))?;
        Ok(())
    }

    /// Loads indexed plain text per zero-based page index for `doc_id` from `ocr_fts`.
    pub fn get_indexed_pages_text(
        &self,
        doc_id: &DocumentId,
    ) -> DocIntelResult<std::collections::BTreeMap<u32, String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT page_index, content FROM ocr_fts WHERE doc_id = ?1 ORDER BY page_index ASC",
            )
            .map_err(|err| map_sqlite_err("FTS_LOAD_PREP", err))?;
        let rows = stmt
            .query_map(params![doc_id.0], |row| {
                let page_index: u32 = row.get(0)?;
                let content: String = row.get(1)?;
                Ok((page_index, content))
            })
            .map_err(|err| map_sqlite_err("FTS_LOAD_QUERY", err))?;
        let mut out = std::collections::BTreeMap::new();
        for row in rows {
            let (page_idx, content) = row.map_err(|err| map_sqlite_err("FTS_LOAD_ROW", err))?;
            if !content.trim().is_empty() {
                out.insert(page_idx, content);
            }
        }
        Ok(out)
    }

    /// Searches indexed OCR/extracted text locally using SQLite FTS5 BM25 ranking.
    pub fn search_fts(&self, query: &str, limit: usize) -> DocIntelResult<Vec<FtsSearchHit>> {
        if query.trim().is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit).unwrap_or(100);
        let mut stmt = self
            .conn
            .prepare(
                "SELECT doc_id, page_index, snippet(ocr_fts, 2, '[', ']', '...', 12), bm25(ocr_fts)
                 FROM ocr_fts
                 WHERE ocr_fts MATCH ?1
                 ORDER BY bm25(ocr_fts) ASC
                 LIMIT ?2",
            )
            .map_err(|err| map_sqlite_err("FTS_SEARCH_PREP", err))?;
        let rows = stmt
            .query_map(params![query, limit_i64], |row| {
                Ok(FtsSearchHit {
                    doc_id: DocumentId(row.get(0)?),
                    page_index: PageIndex(row.get(1)?),
                    snippet: row.get(2)?,
                    bm25_score: row.get(3)?,
                })
            })
            .map_err(|err| map_sqlite_err("FTS_SEARCH_QUERY", err))?;

        let mut hits = Vec::new();
        for row in rows {
            hits.push(row.map_err(|err| map_sqlite_err("FTS_SEARCH_ROW", err))?);
        }
        Ok(hits)
    }

    /// Searches indexed text locally via FTS5 after escaping punctuation into safe quoted tokens
    /// with prefix matching (`"token"*`), preventing SQLite FTS5 syntax errors on arbitrary UI input.
    pub fn search_fts_safe(
        &self,
        raw_query: &str,
        limit: usize,
    ) -> DocIntelResult<Vec<FtsSearchHit>> {
        let escaped = sanitize_fts5_query(raw_query);
        if escaped.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        self.search_fts(&escaped, limit)
    }

    /// Replaces the normalized tags list (`tags_json`) and updates `updated_at` for `id`.
    pub fn update_document_tags(
        &self,
        id: &DocumentId,
        tags: &[String],
        updated_at: i64,
    ) -> DocIntelResult<bool> {
        let encoded = encode_tags_json(tags);
        let updated = self
            .conn
            .execute(
                "UPDATE documents SET tags_json = ?1, updated_at = ?2 WHERE id = ?3",
                params![encoded, updated_at, id.0],
            )
            .map_err(|err| map_sqlite_err("DOC_UPDATE_TAGS", err))?;
        Ok(updated > 0)
    }

    /// Lists all persisted documents containing `tag` (case-insensitive trimmed tag match).
    pub fn list_documents_by_tag(&self, tag: &str) -> DocIntelResult<Vec<DocumentRecord>> {
        let needle = tag.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return self.list_documents();
        }
        let docs = self.list_documents()?;
        Ok(docs
            .into_iter()
            .filter(|doc| {
                parse_tags_json(&doc.tags_json)
                    .iter()
                    .any(|t| t.to_ascii_lowercase() == needle)
            })
            .collect())
    }

    /// Returns all unique normalized tags across all documents sorted alphabetically.
    pub fn list_all_tags(&self) -> DocIntelResult<Vec<String>> {
        let docs = self.list_documents()?;
        let mut seen = std::collections::HashSet::new();
        let mut unique = Vec::new();
        for doc in docs {
            for tag in parse_tags_json(&doc.tags_json) {
                let key = tag.to_ascii_lowercase();
                if seen.insert(key) {
                    unique.push(tag);
                }
            }
        }
        unique.sort_by_key(|a| a.to_ascii_lowercase());
        Ok(unique)
    }

    /// Returns total number of FTS5-indexed page entries across the library.
    pub fn count_indexed_pages(&self) -> DocIntelResult<u32> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM ocr_fts", [], |row| row.get(0))
            .map_err(|err| map_sqlite_err("FTS_COUNT", err))?;
        Ok(u32::try_from(count.max(0)).unwrap_or(u32::MAX))
    }

    /// Returns number of document rows currently referencing `blob_path`.
    pub fn count_documents_referencing_blob(&self, blob_path: &str) -> DocIntelResult<u64> {
        let count: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM documents WHERE blob_path = ?1",
                params![blob_path],
                |row| row.get(0),
            )
            .map_err(|err| map_sqlite_err("DOC_BLOB_REFCOUNT", err))?;
        Ok(u64::try_from(count.max(0)).unwrap_or(0))
    }

    /// Inserts or updates a background processing job row.
    pub fn upsert_job(&self, job: &JobRecord) -> DocIntelResult<()> {
        self.conn
            .execute(
                "INSERT INTO jobs (job_id, kind, status, created_at, updated_at, config_json, error_code)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(job_id) DO UPDATE SET
                   status = excluded.status,
                   updated_at = excluded.updated_at,
                   config_json = excluded.config_json,
                   error_code = excluded.error_code",
                params![
                    job.job_id.0,
                    job.kind,
                    job.status,
                    job.created_at,
                    job.updated_at,
                    job.config_json,
                    job.error_code,
                ],
            )
            .map_err(|err| map_sqlite_err("JOB_UPSERT", err))?;
        Ok(())
    }

    /// Records a per-page checkpoint so interrupted mobile/desktop batches resume cleanly.
    pub fn record_page_checkpoint(
        &self,
        job_id: &JobId,
        page_index: PageIndex,
        status: &str,
        updated_at: i64,
    ) -> DocIntelResult<()> {
        self.conn
            .execute(
                "INSERT INTO job_checkpoints (job_id, page_index, status, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(job_id, page_index) DO UPDATE SET
                   status = excluded.status,
                   updated_at = excluded.updated_at",
                params![job_id.0, page_index.0, status, updated_at],
            )
            .map_err(|err| map_sqlite_err("CHECKPOINT_UPSERT", err))?;
        Ok(())
    }

    /// Returns all checkpointed page indices matching `status` (e.g. `"completed"`).
    pub fn checkpoint_pages_with_status(
        &self,
        job_id: &JobId,
        status: &str,
    ) -> DocIntelResult<Vec<PageIndex>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT page_index FROM job_checkpoints
                 WHERE job_id = ?1 AND status = ?2
                 ORDER BY page_index ASC",
            )
            .map_err(|err| map_sqlite_err("CHECKPOINT_LIST_PREP", err))?;
        let rows = stmt
            .query_map(params![job_id.0, status], |row| Ok(PageIndex(row.get(0)?)))
            .map_err(|err| map_sqlite_err("CHECKPOINT_LIST_QUERY", err))?;

        let mut pages = Vec::new();
        for row in rows {
            pages.push(row.map_err(|err| map_sqlite_err("CHECKPOINT_LIST_ROW", err))?);
        }
        Ok(pages)
    }

    /// Returns the persisted status string (e.g. `"running"`, `"paused_thermal"`, `"completed"`) for `job_id`.
    pub fn job_status(&self, job_id: &JobId) -> DocIntelResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT status FROM jobs WHERE job_id = ?1",
                params![job_id.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| map_sqlite_err("JOB_STATUS_QUERY", err))
    }

    /// Persists a typed application setting key/value pair.
    pub fn set_setting(&self, key: &str, value: &str, updated_at: i64) -> DocIntelResult<()> {
        self.conn
            .execute(
                "INSERT INTO settings (key, value, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value,
                   updated_at = excluded.updated_at",
                params![key, value, updated_at],
            )
            .map_err(|err| map_sqlite_err("SETTING_SET", err))?;
        Ok(())
    }

    /// Reads a persisted application setting value.
    pub fn get_setting(&self, key: &str) -> DocIntelResult<Option<String>> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| map_sqlite_err("SETTING_GET", err))
    }

    /// Seeds canonical built-in [`ProcessingProfile`] presets when missing, preserving any
    /// user-saved customizations already present in SQLite.
    pub fn seed_builtin_processing_profiles(&self, now: i64) -> DocIntelResult<usize> {
        let mut inserted = 0usize;
        for preset in ProcessingProfile::builtin_presets() {
            preset.validate()?;
            let existing: Option<String> = self
                .conn
                .query_row(
                    "SELECT profile_id FROM processing_profiles WHERE profile_id = ?1",
                    params![preset.id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|err| map_sqlite_err("PROFILE_CHECK", err))?;
            if existing.is_none() {
                let json = serde_json::to_string(&preset).map_err(|err| {
                    DocIntelError::StorageFailure {
                        code: "PROFILE_JSON_ENCODE".to_string(),
                        detail: format!("failed serializing builtin processing profile: {err}"),
                    }
                })?;
                self.conn
                    .execute(
                        "INSERT INTO processing_profiles (profile_id, name, preset_kind, profile_json, is_builtin, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, 1, ?5, ?5)",
                        params![preset.id, preset.name, preset.preset.as_str(), json, now],
                    )
                    .map_err(|err| map_sqlite_err("PROFILE_SEED", err))?;
                inserted += 1;
            }
        }
        Ok(inserted)
    }

    /// Validates and persists a [`ProcessingProfile`] into `processing_profiles`.
    pub fn upsert_processing_profile(
        &self,
        profile: &ProcessingProfile,
        is_builtin: bool,
        now: i64,
    ) -> DocIntelResult<()> {
        profile.validate()?;
        let json = serde_json::to_string(profile).map_err(|err| DocIntelError::StorageFailure {
            code: "PROFILE_JSON_ENCODE".to_string(),
            detail: format!("failed serializing processing profile: {err}"),
        })?;
        let builtin_flag: i64 =
            i64::from(is_builtin || ProcessingProfile::is_builtin_id(&profile.id));
        self.conn
            .execute(
                "INSERT INTO processing_profiles (profile_id, name, preset_kind, profile_json, is_builtin, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                 ON CONFLICT(profile_id) DO UPDATE SET
                   name = excluded.name,
                   preset_kind = excluded.preset_kind,
                   profile_json = excluded.profile_json,
                   updated_at = excluded.updated_at",
                params![
                    profile.id.trim(),
                    profile.name.trim(),
                    profile.preset.as_str(),
                    json,
                    builtin_flag,
                    now
                ],
            )
            .map_err(|err| map_sqlite_err("PROFILE_UPSERT", err))?;
        Ok(())
    }

    /// Fetches one persisted [`ProcessingProfileRecord`] by ID.
    pub fn get_processing_profile(
        &self,
        profile_id: &str,
    ) -> DocIntelResult<Option<ProcessingProfileRecord>> {
        let row_opt: Option<(String, i64, i64, i64)> = self
            .conn
            .query_row(
                "SELECT profile_json, is_builtin, created_at, updated_at
                 FROM processing_profiles
                 WHERE profile_id = ?1",
                params![profile_id.trim()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()
            .map_err(|err| map_sqlite_err("PROFILE_GET", err))?;
        let Some((json, is_builtin_i, created_at, updated_at)) = row_opt else {
            return Ok(None);
        };
        let profile: ProcessingProfile =
            serde_json::from_str(&json).map_err(|err| DocIntelError::StorageFailure {
                code: "PROFILE_JSON_DECODE".to_string(),
                detail: format!("failed deserializing persisted processing profile: {err}"),
            })?;
        Ok(Some(ProcessingProfileRecord {
            profile,
            is_builtin: is_builtin_i != 0,
            created_at,
            updated_at,
        }))
    }

    /// Lists all persisted processing profiles (built-in presets ordered before custom user profiles).
    pub fn list_processing_profiles(&self) -> DocIntelResult<Vec<ProcessingProfileRecord>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT profile_json, is_builtin, created_at, updated_at
                 FROM processing_profiles
                 ORDER BY is_builtin DESC, updated_at DESC, profile_id ASC",
            )
            .map_err(|err| map_sqlite_err("PROFILE_LIST_PREP", err))?;
        let mut rows = stmt
            .query([])
            .map_err(|err| map_sqlite_err("PROFILE_LIST_QUERY", err))?;
        let mut out = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|err| map_sqlite_err("PROFILE_LIST_ROW", err))?
        {
            let json: String = row
                .get(0)
                .map_err(|err| map_sqlite_err("PROFILE_LIST_JSON", err))?;
            let is_builtin_i: i64 = row
                .get(1)
                .map_err(|err| map_sqlite_err("PROFILE_LIST_BUILTIN", err))?;
            let created_at: i64 = row
                .get(2)
                .map_err(|err| map_sqlite_err("PROFILE_LIST_CREATED", err))?;
            let updated_at: i64 = row
                .get(3)
                .map_err(|err| map_sqlite_err("PROFILE_LIST_UPDATED", err))?;
            let profile: ProcessingProfile =
                serde_json::from_str(&json).map_err(|err| DocIntelError::StorageFailure {
                    code: "PROFILE_JSON_DECODE".to_string(),
                    detail: format!("failed deserializing persisted processing profile: {err}"),
                })?;
            out.push(ProcessingProfileRecord {
                profile,
                is_builtin: is_builtin_i != 0,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    /// Deletes a custom user profile (`is_builtin == 0`), rejecting removal of built-in presets.
    pub fn delete_processing_profile(&self, profile_id: &str) -> DocIntelResult<bool> {
        let trimmed = profile_id.trim();
        if ProcessingProfile::is_builtin_id(trimmed) {
            return Err(DocIntelError::invalid_input(
                "CANNOT_DELETE_BUILTIN_PROFILE",
                "built-in presets cannot be deleted",
            ));
        }
        let changed = self
            .conn
            .execute(
                "DELETE FROM processing_profiles WHERE profile_id = ?1 AND is_builtin = 0",
                params![trimmed],
            )
            .map_err(|err| map_sqlite_err("PROFILE_DELETE", err))?;
        if changed > 0
            && self
                .get_setting(ACTIVE_PROCESSING_PROFILE_SETTING_KEY)?
                .as_deref()
                == Some(trimmed)
        {
            self.set_setting(
                ACTIVE_PROCESSING_PROFILE_SETTING_KEY,
                PRESET_ID_CLEAN_DIGITAL_BOOK,
                0,
            )?;
        }
        Ok(changed > 0)
    }

    /// Sets the active [`ProcessingProfile`] identifier after confirming it exists in SQLite.
    pub fn set_active_processing_profile_id(
        &self,
        profile_id: &str,
        now: i64,
    ) -> DocIntelResult<()> {
        let trimmed = profile_id.trim();
        if self.get_processing_profile(trimmed)?.is_none() {
            return Err(DocIntelError::invalid_input(
                "PROCESSING_PROFILE_NOT_FOUND",
                "referenced processing profile does not exist",
            ));
        }
        self.set_setting(ACTIVE_PROCESSING_PROFILE_SETTING_KEY, trimmed, now)
    }

    /// Returns the active persisted [`ProcessingProfile`], seeding built-in presets on demand
    /// and falling back safely to [`ProcessingProfile::clean_digital_book`].
    pub fn get_active_processing_profile(&self, now: i64) -> DocIntelResult<ProcessingProfile> {
        let _ = self.seed_builtin_processing_profiles(now)?;
        if let Some(active_id) = self.get_setting(ACTIVE_PROCESSING_PROFILE_SETTING_KEY)? {
            if let Some(rec) = self.get_processing_profile(&active_id)? {
                return Ok(rec.profile);
            }
        }
        if let Some(default_rec) = self.get_processing_profile(PRESET_ID_CLEAN_DIGITAL_BOOK)? {
            return Ok(default_rec.profile);
        }
        Ok(ProcessingProfile::clean_digital_book())
    }

    /// Registers or updates a verified local AI/OCR model record.
    pub fn upsert_model(&self, model: &ModelRecord) -> DocIntelResult<()> {
        let size_i64 =
            i64::try_from(model.size_bytes).map_err(|_| DocIntelError::StorageFailure {
                code: "MODEL_SIZE_OVERFLOW".to_string(),
                detail: "model size exceeds SQLite signed 64-bit integer range".to_string(),
            })?;
        self.conn
            .execute(
                "INSERT INTO models (model_id, version, kind, sha256, signature_verified, local_path, size_bytes, installed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(model_id) DO UPDATE SET
                   version = excluded.version,
                   kind = excluded.kind,
                   sha256 = excluded.sha256,
                   signature_verified = excluded.signature_verified,
                   local_path = excluded.local_path,
                   size_bytes = excluded.size_bytes,
                   installed_at = excluded.installed_at",
                params![
                    model.model_id,
                    model.version,
                    model.kind,
                    model.sha256,
                    i32::from(model.signature_verified),
                    model.local_path,
                    size_i64,
                    model.installed_at,
                ],
            )
            .map_err(|err| map_sqlite_err("MODEL_UPSERT", err))?;
        Ok(())
    }

    /// Fetches a local model record by `model_id`.
    pub fn get_model(&self, model_id: &str) -> DocIntelResult<Option<ModelRecord>> {
        self.conn
            .query_row(
                "SELECT model_id, version, kind, sha256, signature_verified, local_path, size_bytes, installed_at
                 FROM models WHERE model_id = ?1",
                params![model_id],
                |row| {
                    let verified_int: i32 = row.get(4)?;
                    let size_i64: i64 = row.get(6)?;
                    Ok(ModelRecord {
                        model_id: row.get(0)?,
                        version: row.get(1)?,
                        kind: row.get(2)?,
                        sha256: row.get(3)?,
                        signature_verified: verified_int != 0,
                        local_path: row.get(5)?,
                        size_bytes: u64::try_from(size_i64).unwrap_or(0),
                        installed_at: row.get(7)?,
                    })
                },
            )
            .optional()
            .map_err(|err| map_sqlite_err("MODEL_GET", err))
    }

    /// Looks up a cached OCR page result by `(content_sha256, engine_version, language_key)`.
    ///
    /// Updates `last_accessed_at` to `now_ts` on hit so LRU pruning keeps active entries warm.
    pub fn get_ocr_page_cache(
        &self,
        content_sha256: &str,
        engine_version: &str,
        language_key: &str,
        now_ts: i64,
    ) -> DocIntelResult<Option<OcrPageCacheEntry>> {
        let hit = self
            .conn
            .query_row(
                "SELECT content_sha256, engine_version, language_key, ocr_json, mean_confidence, created_at, last_accessed_at
                 FROM ocr_page_cache
                 WHERE content_sha256 = ?1 AND engine_version = ?2 AND language_key = ?3",
                params![content_sha256, engine_version, language_key],
                |row| {
                    Ok(OcrPageCacheEntry {
                        content_sha256: row.get(0)?,
                        engine_version: row.get(1)?,
                        language_key: row.get(2)?,
                        ocr_json: row.get(3)?,
                        mean_confidence: row.get(4)?,
                        created_at: row.get(5)?,
                        last_accessed_at: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(|err| map_sqlite_err("OCR_CACHE_GET", err))?;

        if let Some(mut entry) = hit {
            let _ = self.conn.execute(
                "UPDATE ocr_page_cache SET last_accessed_at = ?4
                 WHERE content_sha256 = ?1 AND engine_version = ?2 AND language_key = ?3",
                params![content_sha256, engine_version, language_key, now_ts],
            );
            entry.last_accessed_at = now_ts;
            return Ok(Some(entry));
        }
        Ok(None)
    }

    /// Inserts or replaces an [`OcrPageCacheEntry`] keyed by `(content_sha256, engine_version, language_key)`.
    pub fn put_ocr_page_cache(&self, entry: &OcrPageCacheEntry) -> DocIntelResult<()> {
        if entry.content_sha256.trim().is_empty()
            || entry.engine_version.trim().is_empty()
            || entry.language_key.trim().is_empty()
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_OCR_CACHE_KEY",
                "OCR cache key fields must not be empty",
            ));
        }
        self.conn
            .execute(
                "INSERT INTO ocr_page_cache
                    (content_sha256, engine_version, language_key, ocr_json, mean_confidence, created_at, last_accessed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(content_sha256, engine_version, language_key) DO UPDATE SET
                    ocr_json = excluded.ocr_json,
                    mean_confidence = excluded.mean_confidence,
                    last_accessed_at = excluded.last_accessed_at",
                params![
                    entry.content_sha256,
                    entry.engine_version,
                    entry.language_key,
                    entry.ocr_json,
                    entry.mean_confidence.clamp(0.0, 1.0),
                    entry.created_at,
                    entry.last_accessed_at,
                ],
            )
            .map_err(|err| map_sqlite_err("OCR_CACHE_PUT", err))?;
        Ok(())
    }

    /// Evicts the least-recently-accessed `ocr_page_cache` rows when total count exceeds `max_entries`.
    pub fn prune_ocr_page_cache(&self, max_entries: usize) -> DocIntelResult<usize> {
        let keep = i64::try_from(max_entries).unwrap_or(i64::MAX);
        let deleted = self
            .conn
            .execute(
                "DELETE FROM ocr_page_cache
                 WHERE rowid NOT IN (
                     SELECT rowid FROM ocr_page_cache
                     ORDER BY last_accessed_at DESC, rowid DESC
                     LIMIT ?1
                 )",
                params![keep],
            )
            .map_err(|err| map_sqlite_err("OCR_CACHE_PRUNE", err))?;
        Ok(deleted)
    }

    /// Clears all entries from `ocr_page_cache` and returns the number of deleted rows.
    pub fn clear_ocr_page_cache(&self) -> DocIntelResult<usize> {
        let deleted = self
            .conn
            .execute("DELETE FROM ocr_page_cache", [])
            .map_err(|err| map_sqlite_err("OCR_CACHE_CLEAR", err))?;
        Ok(deleted)
    }

    /// Inserts or updates a persistent [`BatchOcrTaskRecord`] (`batch_ocr_tasks` table).
    pub fn upsert_batch_ocr_task(&self, task: &BatchOcrTaskRecord) -> DocIntelResult<()> {
        if task.task_id.trim().is_empty() || task.batch_id.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "INVALID_BATCH_TASK_ID",
                "batch task_id and batch_id must not be empty",
            ));
        }
        self.conn
            .execute(
                "INSERT INTO batch_ocr_tasks (
                    task_id, batch_id, input_path, input_kind, page_count, mode_label, status,
                    completed_pages, failed_pages, output_pdf_path, companion_outputs_json,
                    error_message, pages_per_sec, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                 ON CONFLICT(task_id) DO UPDATE SET
                    status = excluded.status,
                    completed_pages = excluded.completed_pages,
                    failed_pages = excluded.failed_pages,
                    output_pdf_path = excluded.output_pdf_path,
                    companion_outputs_json = excluded.companion_outputs_json,
                    error_message = excluded.error_message,
                    pages_per_sec = excluded.pages_per_sec,
                    updated_at = excluded.updated_at",
                params![
                    task.task_id,
                    task.batch_id,
                    task.input_path,
                    task.input_kind,
                    task.page_count,
                    task.mode_label,
                    task.status,
                    task.completed_pages,
                    task.failed_pages,
                    task.output_pdf_path,
                    task.companion_outputs_json,
                    task.error_message,
                    task.pages_per_sec,
                    task.created_at,
                    task.updated_at,
                ],
            )
            .map_err(|err| map_sqlite_err("BATCH_TASK_UPSERT", err))?;
        Ok(())
    }

    /// Lists persistent [`BatchOcrTaskRecord`]s, optionally filtered by `batch_id`, in creation order.
    pub fn list_batch_ocr_tasks(
        &self,
        batch_id: Option<&str>,
    ) -> DocIntelResult<Vec<BatchOcrTaskRecord>> {
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<BatchOcrTaskRecord> {
            Ok(BatchOcrTaskRecord {
                task_id: row.get(0)?,
                batch_id: row.get(1)?,
                input_path: row.get(2)?,
                input_kind: row.get(3)?,
                page_count: row.get(4)?,
                mode_label: row.get(5)?,
                status: row.get(6)?,
                completed_pages: row.get(7)?,
                failed_pages: row.get(8)?,
                output_pdf_path: row.get(9)?,
                companion_outputs_json: row.get(10)?,
                error_message: row.get(11)?,
                pages_per_sec: row.get(12)?,
                created_at: row.get(13)?,
                updated_at: row.get(14)?,
            })
        };
        let mut out = Vec::new();
        if let Some(bid) = batch_id {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT task_id, batch_id, input_path, input_kind, page_count, mode_label,
                            status, completed_pages, failed_pages, output_pdf_path,
                            companion_outputs_json, error_message, pages_per_sec, created_at, updated_at
                     FROM batch_ocr_tasks
                     WHERE batch_id = ?1
                     ORDER BY created_at ASC, rowid ASC",
                )
                .map_err(|err| map_sqlite_err("BATCH_TASK_LIST_PREP", err))?;
            let rows = stmt
                .query_map(params![bid], map_row)
                .map_err(|err| map_sqlite_err("BATCH_TASK_LIST", err))?;
            for r in rows {
                out.push(r.map_err(|err| map_sqlite_err("BATCH_TASK_ROW", err))?);
            }
        } else {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT task_id, batch_id, input_path, input_kind, page_count, mode_label,
                            status, completed_pages, failed_pages, output_pdf_path,
                            companion_outputs_json, error_message, pages_per_sec, created_at, updated_at
                     FROM batch_ocr_tasks
                     ORDER BY created_at ASC, rowid ASC",
                )
                .map_err(|err| map_sqlite_err("BATCH_TASK_LIST_ALL_PREP", err))?;
            let rows = stmt
                .query_map([], map_row)
                .map_err(|err| map_sqlite_err("BATCH_TASK_LIST_ALL", err))?;
            for r in rows {
                out.push(r.map_err(|err| map_sqlite_err("BATCH_TASK_ROW", err))?);
            }
        }
        Ok(out)
    }

    /// Removes a single task from `batch_ocr_tasks`. Returns `true` if a row was deleted.
    pub fn delete_batch_ocr_task(&self, task_id: &str) -> DocIntelResult<bool> {
        let n = self
            .conn
            .execute(
                "DELETE FROM batch_ocr_tasks WHERE task_id = ?1",
                params![task_id],
            )
            .map_err(|err| map_sqlite_err("BATCH_TASK_DELETE", err))?;
        Ok(n > 0)
    }

    /// Resets all `failed` (and optionally `cancelled`/`paused`) tasks in `batch_id` back to `queued`.
    pub fn reset_failed_batch_ocr_tasks(
        &self,
        batch_id: &str,
        now_ts: i64,
    ) -> DocIntelResult<usize> {
        let n = self
            .conn
            .execute(
                "UPDATE batch_ocr_tasks
                 SET status = 'queued', failed_pages = 0, error_message = NULL, updated_at = ?2
                 WHERE batch_id = ?1 AND status IN ('failed', 'cancelled', 'paused')",
                params![batch_id, now_ts],
            )
            .map_err(|err| map_sqlite_err("BATCH_TASK_RETRY", err))?;
        Ok(n)
    }

    /// Resets all `paused` tasks in `batch_id` back to `queued` so an interrupted/paused batch resumes cleanly (`1.2.2`).
    pub fn resume_paused_batch_ocr_tasks(
        &self,
        batch_id: &str,
        now_ts: i64,
    ) -> DocIntelResult<usize> {
        let n = self
            .conn
            .execute(
                "UPDATE batch_ocr_tasks
                 SET status = 'queued', updated_at = ?2
                 WHERE batch_id = ?1 AND status = 'paused'",
                params![batch_id, now_ts],
            )
            .map_err(|err| map_sqlite_err("BATCH_TASK_RESUME", err))?;
        Ok(n)
    }

    /// Crash-recovery hook: transitions any stale `running` tasks left from an abrupt shutdown back to `queued`.
    pub fn recover_interrupted_batch_ocr_tasks(&self, now_ts: i64) -> DocIntelResult<usize> {
        let n = self
            .conn
            .execute(
                "UPDATE batch_ocr_tasks
                 SET status = 'queued', updated_at = ?1
                 WHERE status = 'running'",
                params![now_ts],
            )
            .map_err(|err| map_sqlite_err("BATCH_TASK_RECOVER", err))?;
        Ok(n)
    }

    /// Exposes underlying connection for crate-internal extensions (e.g., SQLCipher rekey).
    #[allow(dead_code)]
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// Normalizes document workspace tags: trims whitespace, drops empty items, caps each tag at
/// `48` chars, deduplicates case-insensitively, and bounds total tags per document at `32`.
pub fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for raw in tags {
        let trimmed: String = raw.trim().chars().take(48).collect();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed);
            if out.len() >= 32 {
                break;
            }
        }
    }
    out
}

/// Serializes normalized tags cleanly to a compact JSON array string (`["tag1","tag2"]`).
pub fn encode_tags_json(tags: &[String]) -> String {
    let norm = normalize_tags(tags);
    let mut out = String::from("[");
    for (idx, tag) in norm.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push('"');
        for ch in tag.chars() {
            match ch {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if !c.is_control() => out.push(c),
                _ => {}
            }
        }
        out.push('"');
    }
    out.push(']');
    out
}

/// Parses a `tags_json` string array into clean normalized tag strings.
pub fn parse_tags_json(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut item = String::new();
            let mut escaped = false;
            for inner in chars.by_ref() {
                if escaped {
                    match inner {
                        'n' => item.push('\n'),
                        'r' => item.push('\r'),
                        't' => item.push('\t'),
                        other => item.push(other),
                    }
                    escaped = false;
                } else if inner == '\\' {
                    escaped = true;
                } else if inner == '"' {
                    break;
                } else {
                    item.push(inner);
                }
            }
            out.push(item);
        }
    }
    normalize_tags(&out)
}

/// Sanitizes arbitrary user search input into safe quoted FTS5 terms (`"tok"` / `"tok"*`),
/// avoiding FTS5 parser errors on operators or punctuation (`-`, `:`, `(`, `)`, `*`).
pub fn sanitize_fts5_query(raw: &str) -> String {
    let mut parts = Vec::new();
    let mut cur = String::new();
    for ch in raw.chars() {
        if ch.is_alphanumeric() {
            cur.push(ch);
        } else if !cur.is_empty() {
            parts.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    let mut query_terms = Vec::with_capacity(parts.len());
    for part in parts.into_iter().take(16) {
        if part.chars().count() >= 2 {
            query_terms.push(format!("\"{part}\"*"));
        } else {
            query_terms.push(format!("\"{part}\""));
        }
    }
    query_terms.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_doc(id: &str, title: &str, updated_at: i64) -> DocumentRecord {
        DocumentRecord {
            id: DocumentId(id.to_string()),
            title: title.to_string(),
            source_hash_sha256: "a".repeat(64),
            blob_path: format!("sha256/aa/{}.blob", "a".repeat(64)),
            page_count: 2,
            mime_type: "application/pdf".to_string(),
            created_at: 1_700_000_000,
            updated_at,
            tags_json: r#"["finance","local"]"#.to_string(),
        }
    }

    #[test]
    fn migrations_are_idempotent_and_persist_across_reopen() {
        let tmp = TempDir::new();
        assert!(tmp.is_ok());
        let Ok(tmp) = tmp else {
            return;
        };
        let db_path = tmp.path().join("docintel.db");

        {
            let db = LocalDatabase::open(&db_path);
            assert!(db.is_ok());
            if let Ok(conn) = db {
                assert_eq!(conn.schema_version(), Ok(4));
                assert!(conn
                    .set_setting("offline_lock", "true", 1_700_000_000)
                    .is_ok());
            }
        }

        // Reopen existing DB -> migration is idempotent and settings persist
        let reopened = LocalDatabase::open(&db_path);
        assert!(reopened.is_ok());
        if let Ok(conn) = reopened {
            assert_eq!(conn.schema_version(), Ok(4));
            assert_eq!(
                conn.get_setting("offline_lock"),
                Ok(Some("true".to_string()))
            );
        }
    }

    #[test]
    fn document_page_fts5_checkpoint_and_model_round_trips_work() {
        let db = LocalDatabase::open_in_memory();
        assert!(db.is_ok());
        let Ok(mut db) = db else {
            return;
        };

        let doc_a = sample_doc("doc-a", "Quarterly Invoice", 200);
        let doc_b = sample_doc("doc-b", "Research Paper", 100);
        assert!(db.upsert_document(&doc_a).is_ok());
        assert!(db.upsert_document(&doc_b).is_ok());
        assert_eq!(db.get_document(&doc_a.id), Ok(Some(doc_a.clone())));

        let listed = db.list_documents();
        assert!(listed.is_ok());
        if let Ok(items) = listed {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].id, doc_a.id);
        }

        let page_0 = PageRecord {
            doc_id: doc_a.id.clone(),
            page_index: PageIndex(0),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation: 0,
            ocr_status: "ocr_done".to_string(),
            ir_blob_path: Some("sha256/bb/ir.blob".to_string()),
            avg_confidence: Some(0.96),
        };
        assert!(db.upsert_page(&page_0).is_ok());
        assert_eq!(db.get_pages(&doc_a.id), Ok(vec![page_0]));

        // Index FTS5 text and search
        assert!(db
            .index_page_text(
                &doc_a.id,
                PageIndex(0),
                "Privacy-first offline OCR invoice reconciliation"
            )
            .is_ok());
        assert!(db
            .index_page_text(
                &doc_b.id,
                PageIndex(0),
                "Transformer attention layout analysis"
            )
            .is_ok());

        let hits = db.search_fts("reconciliation", 10);
        assert!(hits.is_ok());
        if let Ok(results) = hits {
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].doc_id, doc_a.id);
            assert_eq!(results[0].page_index, PageIndex(0));
            assert!(results[0].snippet.contains("[reconciliation]"));
        }
        assert_eq!(db.search_fts("   ", 10), Ok(Vec::new()));

        // Checkpoints & jobs
        let job = JobRecord {
            job_id: JobId("job-99".to_string()),
            kind: "ocr".to_string(),
            status: "running".to_string(),
            created_at: 10,
            updated_at: 20,
            config_json: "{}".to_string(),
            error_code: None,
        };
        assert!(db.upsert_job(&job).is_ok());
        assert!(db
            .record_page_checkpoint(&job.job_id, PageIndex(0), "completed", 21)
            .is_ok());
        assert!(db
            .record_page_checkpoint(&job.job_id, PageIndex(1), "in_progress", 22)
            .is_ok());
        assert_eq!(
            db.checkpoint_pages_with_status(&job.job_id, "completed"),
            Ok(vec![PageIndex(0)])
        );

        // Models
        let model = ModelRecord {
            model_id: "ppocr-v4-det".to_string(),
            version: "4.0.0".to_string(),
            kind: "ocr_det".to_string(),
            sha256: "b".repeat(64),
            signature_verified: true,
            local_path: "models/ppocr_det.onnx".to_string(),
            size_bytes: 4_500_000,
            installed_at: 1_700_000_000,
        };
        assert!(db.upsert_model(&model).is_ok());
        assert_eq!(db.get_model("ppocr-v4-det"), Ok(Some(model)));

        // Delete document cascades pages and FTS5 entries
        assert_eq!(db.delete_document(&doc_a.id), Ok(true));
        assert_eq!(db.get_document(&doc_a.id), Ok(None));
        assert_eq!(db.get_pages(&doc_a.id), Ok(Vec::new()));
        assert_eq!(db.search_fts("reconciliation", 10), Ok(Vec::new()));
    }

    #[test]
    fn library_tags_safe_fts5_search_and_blob_refcount_work() {
        let db = LocalDatabase::open_in_memory();
        assert!(db.is_ok());
        let Ok(mut db) = db else {
            return;
        };

        let mut doc_1 = sample_doc("doc-tag-1", "INV-2026-01", 100);
        doc_1.tags_json = encode_tags_json(&["Invoice".to_string(), "Finance".to_string()]);
        let mut doc_2 = sample_doc("doc-tag-2", "NDA Agreement", 200);
        doc_2.blob_path = "sha256/bb/unique_b.blob".to_string();
        doc_2.tags_json = encode_tags_json(&["Legal".to_string()]);

        assert!(db.upsert_document(&doc_1).is_ok());
        assert!(db.upsert_document(&doc_2).is_ok());
        assert!(db
            .index_page_text(
                &doc_1.id,
                PageIndex(0),
                "Invoice INV-2026-01 payable NET-30 vendor total"
            )
            .is_ok());

        assert_eq!(
            db.list_all_tags(),
            Ok(vec![
                "Finance".to_string(),
                "Invoice".to_string(),
                "Legal".to_string()
            ])
        );
        assert_eq!(db.list_documents_by_tag("finance").map(|v| v.len()), Ok(1));
        assert_eq!(db.count_indexed_pages(), Ok(1));
        assert_eq!(db.count_documents_referencing_blob(&doc_1.blob_path), Ok(1));

        // Update tags cleanly with deduplication
        assert_eq!(
            db.update_document_tags(
                &doc_1.id,
                &[
                    "  Urgent ".to_string(),
                    "urgent".to_string(),
                    "Invoice".to_string(),
                ],
                300,
            ),
            Ok(true)
        );
        let refreshed = db.get_document(&doc_1.id);
        assert!(
            matches!(refreshed, Ok(Some(ref d)) if parse_tags_json(&d.tags_json) == vec!["Urgent", "Invoice"])
        );

        // Safe FTS5 search with hyphenated/punctuated user query never throws syntax errors
        let hits = db.search_fts_safe("INV-2026 (NET-30)", 10);
        assert!(hits.is_ok());
        if let Ok(rows) = hits {
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].doc_id, doc_1.id);
        }

        // Delete removes document & indexed pages
        assert_eq!(db.delete_document(&doc_1.id), Ok(true));
        assert_eq!(db.count_indexed_pages(), Ok(0));
        assert_eq!(db.count_documents_referencing_blob(&doc_1.blob_path), Ok(0));
    }

    #[test]
    fn ocr_page_cache_supports_sha256_lookup_isolation_and_lru_pruning() {
        let db = LocalDatabase::open_in_memory();
        assert!(db.is_ok());
        let Ok(db) = db else {
            return;
        };
        assert_eq!(db.schema_version(), Ok(4));

        let entry_a = OcrPageCacheEntry {
            content_sha256: "a".repeat(64),
            engine_version: "paddle_ort_v1:ppocr-v4-en".to_string(),
            language_key: "en".to_string(),
            ocr_json: r#"{"full_text":"Invoice 001"}"#.to_string(),
            mean_confidence: 0.96,
            created_at: 100,
            last_accessed_at: 100,
        };
        let entry_b = OcrPageCacheEntry {
            content_sha256: "b".repeat(64),
            engine_version: "paddle_ort_v1:ppocr-v4-en".to_string(),
            language_key: "en".to_string(),
            ocr_json: r#"{"full_text":"Invoice 002"}"#.to_string(),
            mean_confidence: 0.91,
            created_at: 200,
            last_accessed_at: 200,
        };
        let entry_c = OcrPageCacheEntry {
            content_sha256: "c".repeat(64),
            engine_version: "paddle_ort_v1:ppocr-v4-en".to_string(),
            language_key: "en+fr".to_string(),
            ocr_json: r#"{"full_text":"Facture 003"}"#.to_string(),
            mean_confidence: 0.94,
            created_at: 300,
            last_accessed_at: 300,
        };

        assert!(db.put_ocr_page_cache(&entry_a).is_ok());
        assert!(db.put_ocr_page_cache(&entry_b).is_ok());
        assert!(db.put_ocr_page_cache(&entry_c).is_ok());

        // Cache miss on different language key for same SHA-256
        assert_eq!(
            db.get_ocr_page_cache(&entry_a.content_sha256, &entry_a.engine_version, "fr", 400),
            Ok(None)
        );

        // Hit on entry_a bumps its last_accessed_at to 400 so entry_b becomes LRU
        let hit_a = db.get_ocr_page_cache(
            &entry_a.content_sha256,
            &entry_a.engine_version,
            &entry_a.language_key,
            400,
        );
        assert!(
            matches!(hit_a, Ok(Some(ref e)) if e.ocr_json.contains("Invoice 001") && e.last_accessed_at == 400)
        );

        // Prune to 2 entries -> entry_b (ts=200) evicted, entry_a (ts=400) & entry_c (ts=300) kept
        assert_eq!(db.prune_ocr_page_cache(2), Ok(1));
        assert_eq!(
            db.get_ocr_page_cache(&entry_b.content_sha256, &entry_b.engine_version, "en", 500),
            Ok(None)
        );
        assert!(matches!(
            db.get_ocr_page_cache(&entry_a.content_sha256, &entry_a.engine_version, "en", 500),
            Ok(Some(_))
        ));
        assert_eq!(db.clear_ocr_page_cache(), Ok(2));
    }

    #[test]
    fn batch_ocr_task_crash_recovery_pause_resume_and_retry_persist_cleanly() {
        let Ok(db) = LocalDatabase::open_in_memory() else {
            return;
        };
        let t_run = BatchOcrTaskRecord {
            task_id: "b1_t1".to_string(),
            batch_id: "b1".to_string(),
            input_path: "/tmp/a.pdf".to_string(),
            input_kind: "pdf".to_string(),
            page_count: 3,
            mode_label: "full_pdf".to_string(),
            status: "running".to_string(),
            completed_pages: 1,
            failed_pages: 0,
            output_pdf_path: None,
            companion_outputs_json: "[]".to_string(),
            error_message: None,
            pages_per_sec: 1.5,
            created_at: 100,
            updated_at: 100,
        };
        let mut t_pause = t_run.clone();
        t_pause.task_id = "b1_t2".to_string();
        t_pause.status = "paused".to_string();
        let mut t_fail = t_run.clone();
        t_fail.task_id = "b1_t3".to_string();
        t_fail.status = "failed".to_string();
        t_fail.failed_pages = 3;
        t_fail.error_message = Some("corrupt".to_string());

        assert!(db.upsert_batch_ocr_task(&t_run).is_ok());
        assert!(db.upsert_batch_ocr_task(&t_pause).is_ok());
        assert!(db.upsert_batch_ocr_task(&t_fail).is_ok());

        // Crash recovery turns stale running -> queued while leaving paused/failed untouched.
        assert_eq!(db.recover_interrupted_batch_ocr_tasks(200), Ok(1));
        assert_eq!(db.resume_paused_batch_ocr_tasks("b1", 210), Ok(1));
        assert_eq!(db.reset_failed_batch_ocr_tasks("b1", 220), Ok(1));

        let rows = db.list_batch_ocr_tasks(Some("b1")).unwrap_or_default();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|r| r.status == "queued"));
    }

    #[test]
    fn processing_profiles_seed_builtins_persist_custom_and_switch_active() {
        let Ok(db) = LocalDatabase::open_in_memory() else {
            return;
        };
        assert_eq!(db.schema_version(), Ok(4));

        let active_default = db.get_active_processing_profile(100);
        assert!(
            matches!(active_default, Ok(ref p) if p.id == PRESET_ID_CLEAN_DIGITAL_BOOK && p.render_dpi == 200)
        );
        let list = db.list_processing_profiles().unwrap_or_default();
        assert_eq!(list.len(), 3);

        // Saving custom profile & switching active persists cleanly.
        let mut custom = docintel_types::ProcessingProfile::archival_high_accuracy();
        custom.id = "custom_invoice_300".to_string();
        custom.name = "Invoice 300 DPI".to_string();
        custom.preset = docintel_types::ProcessingPresetKind::Custom;
        custom.languages = vec!["en".to_string(), "de".to_string()];
        custom.batch_concurrency = 2;
        assert!(db.upsert_processing_profile(&custom, false, 200).is_ok());
        assert!(db
            .set_active_processing_profile_id("custom_invoice_300", 205)
            .is_ok());

        let active_custom = db.get_active_processing_profile(210);
        assert!(
            matches!(active_custom, Ok(ref p) if p.id == "custom_invoice_300" && p.languages == ["en", "de"])
        );

        // Built-in presets cannot be deleted, while deleting active custom falls back to default cleanly.
        assert!(db
            .delete_processing_profile(PRESET_ID_CLEAN_DIGITAL_BOOK)
            .is_err());
        assert_eq!(db.delete_processing_profile("custom_invoice_300"), Ok(true));
        let fallback = db.get_active_processing_profile(220);
        assert!(matches!(fallback, Ok(ref p) if p.id == PRESET_ID_CLEAN_DIGITAL_BOOK));
    }
}

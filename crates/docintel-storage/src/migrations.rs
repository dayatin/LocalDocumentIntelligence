//! Ordered, idempotent SQLite schema migrations for `docintel-storage`.

use docintel_types::{DocIntelError, DocIntelResult};
use rusqlite::Connection;

const MIGRATION_001_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS documents (
    id TEXT PRIMARY KEY NOT NULL,
    title TEXT NOT NULL,
    source_hash_sha256 TEXT NOT NULL,
    blob_path TEXT NOT NULL,
    page_count INTEGER NOT NULL CHECK (page_count >= 0),
    mime_type TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    tags_json TEXT NOT NULL DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS pages (
    doc_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    page_index INTEGER NOT NULL CHECK (page_index >= 0),
    width_pt REAL NOT NULL CHECK (width_pt > 0.0),
    height_pt REAL NOT NULL CHECK (height_pt > 0.0),
    rotation INTEGER NOT NULL CHECK (rotation IN (0, 90, 180, 270)),
    ocr_status TEXT NOT NULL,
    ir_blob_path TEXT,
    avg_confidence REAL CHECK (avg_confidence IS NULL OR (avg_confidence >= 0.0 AND avg_confidence <= 1.0)),
    PRIMARY KEY (doc_id, page_index)
);

CREATE VIRTUAL TABLE IF NOT EXISTS ocr_fts USING fts5(
    doc_id UNINDEXED,
    page_index UNINDEXED,
    content,
    tokenize = 'unicode61 remove_diacritics 2'
);

CREATE TABLE IF NOT EXISTS jobs (
    job_id TEXT PRIMARY KEY NOT NULL,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    config_json TEXT NOT NULL DEFAULT '{}',
    error_code TEXT
);

CREATE TABLE IF NOT EXISTS job_checkpoints (
    job_id TEXT NOT NULL REFERENCES jobs(job_id) ON DELETE CASCADE,
    page_index INTEGER NOT NULL CHECK (page_index >= 0),
    status TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (job_id, page_index)
);

CREATE TABLE IF NOT EXISTS models (
    model_id TEXT PRIMARY KEY NOT NULL,
    version TEXT NOT NULL,
    kind TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    signature_verified INTEGER NOT NULL CHECK (signature_verified IN (0, 1)),
    local_path TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    installed_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_pages_doc_id ON pages(doc_id);
CREATE INDEX IF NOT EXISTS idx_job_checkpoints_job_id ON job_checkpoints(job_id);
"#;

const MIGRATION_002_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS ocr_page_cache (
    content_sha256 TEXT NOT NULL,
    engine_version TEXT NOT NULL,
    language_key TEXT NOT NULL,
    ocr_json TEXT NOT NULL,
    mean_confidence REAL NOT NULL CHECK (mean_confidence >= 0.0 AND mean_confidence <= 1.0),
    created_at INTEGER NOT NULL,
    last_accessed_at INTEGER NOT NULL,
    PRIMARY KEY (content_sha256, engine_version, language_key)
);

CREATE INDEX IF NOT EXISTS idx_ocr_page_cache_last_accessed
    ON ocr_page_cache(last_accessed_at);
"#;

const MIGRATION_003_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS batch_ocr_tasks (
    task_id TEXT PRIMARY KEY NOT NULL,
    batch_id TEXT NOT NULL,
    input_path TEXT NOT NULL,
    input_kind TEXT NOT NULL,
    page_count INTEGER NOT NULL CHECK (page_count >= 0),
    mode_label TEXT NOT NULL,
    status TEXT NOT NULL,
    completed_pages INTEGER NOT NULL DEFAULT 0 CHECK (completed_pages >= 0),
    failed_pages INTEGER NOT NULL DEFAULT 0 CHECK (failed_pages >= 0),
    output_pdf_path TEXT,
    companion_outputs_json TEXT NOT NULL DEFAULT '[]',
    error_message TEXT,
    pages_per_sec REAL NOT NULL DEFAULT 0.0,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_batch_ocr_tasks_batch_status
    ON batch_ocr_tasks(batch_id, status);
"#;

const MIGRATION_004_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS processing_profiles (
    profile_id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    preset_kind TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    is_builtin INTEGER NOT NULL DEFAULT 0 CHECK (is_builtin IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_processing_profiles_order
    ON processing_profiles(is_builtin DESC, updated_at DESC, profile_id ASC);
"#;

struct Migration {
    version: u32,
    name: &'static str,
    sql: &'static str,
}

const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "initial_schema_and_fts5",
        sql: MIGRATION_001_SQL,
    },
    Migration {
        version: 2,
        name: "ocr_page_cache",
        sql: MIGRATION_002_SQL,
    },
    Migration {
        version: 3,
        name: "batch_ocr_tasks",
        sql: MIGRATION_003_SQL,
    },
    Migration {
        version: 4,
        name: "processing_profiles",
        sql: MIGRATION_004_SQL,
    },
];

/// Configures SQLite durability/safety PRAGMAs and applies pending schema migrations.
pub fn configure_and_migrate(conn: &mut Connection) -> DocIntelResult<()> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA busy_timeout = 5000;
         PRAGMA temp_store = MEMORY;",
    )
    .map_err(|err| map_sqlite_err("MIGRATION_PRAGMA", err))?;

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_migrations (
            version INTEGER PRIMARY KEY NOT NULL,
            name TEXT NOT NULL,
            applied_at INTEGER NOT NULL DEFAULT (strftime('%s', 'now'))
        );",
    )
    .map_err(|err| map_sqlite_err("MIGRATION_TABLE", err))?;

    let current_version = current_schema_version(conn)?;

    for migration in MIGRATIONS {
        if migration.version <= current_version {
            continue;
        }
        let tx = conn
            .transaction()
            .map_err(|err| map_sqlite_err("MIGRATION_TX_BEGIN", err))?;
        tx.execute_batch(migration.sql)
            .map_err(|err| map_sqlite_err("MIGRATION_APPLY", err))?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![migration.version, migration.name],
        )
        .map_err(|err| map_sqlite_err("MIGRATION_RECORD", err))?;
        tx.commit()
            .map_err(|err| map_sqlite_err("MIGRATION_TX_COMMIT", err))?;
    }

    Ok(())
}

/// Returns the highest applied migration version, or `0` if none have run.
pub fn current_schema_version(conn: &Connection) -> DocIntelResult<u32> {
    conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get::<_, u32>(0),
    )
    .map_err(|err| map_sqlite_err("MIGRATION_VERSION_QUERY", err))
}

pub(crate) fn map_sqlite_err(code: &str, err: rusqlite::Error) -> DocIntelError {
    DocIntelError::StorageFailure {
        code: code.to_string(),
        detail: err.to_string(),
    }
}

//! Local SQLite, FTS5, optional AES-256-GCM/SQLCipher encryption, content-addressed blob store,
//! and RAII temp management.
//!
//! Zero network dependencies permitted.

pub mod blob_store;
pub mod db;
pub mod encryption;
pub mod migrations;
pub mod temp;

pub use blob_store::{sha256_file, sha256_hex, BlobRef, BlobStore};
pub use db::{
    encode_tags_json, normalize_tags, parse_tags_json, sanitize_fts5_query, BatchOcrTaskRecord,
    DocumentRecord, FtsSearchHit, JobRecord, LocalDatabase, ModelRecord, OcrPageCacheEntry,
    PageRecord, ProcessingProfileRecord, ACTIVE_PROCESSING_PROFILE_SETTING_KEY,
};
pub use encryption::{
    seal_bytes, unseal_bytes, DatabaseCipherKey, InMemoryKeyStore, SealedDatabaseSession,
    SecureKeyProvider,
};
pub use temp::{ScopedTempDir, TempWorkspaceManager};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-storage`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-storage");
        assert!(!info.network_permitted);
    }
}

//! Local SQLite, FTS5, optional SQLCipher, content-addressed blob store, and RAII temp management.
//!
//! Zero network dependencies permitted.

pub mod blob_store;
pub mod db;
pub mod migrations;
pub mod temp;

pub use blob_store::{sha256_hex, BlobRef, BlobStore};
pub use db::{DocumentRecord, FtsSearchHit, JobRecord, LocalDatabase, ModelRecord, PageRecord};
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

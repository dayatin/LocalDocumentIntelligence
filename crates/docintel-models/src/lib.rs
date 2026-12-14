//! Isolated local model registry, offline model import, and opt-in resumable HTTPS downloads
//! (`REQ-AI-005`, `0.2.3`).
//!
//! This is the ONLY workspace crate permitted opt-in network dependencies (`deny.toml`),
//! and it must NEVER accept document objects, page buffers, filenames, or OCR text.

pub mod downloader;
pub mod registry;
pub mod types;

pub use downloader::OptInHttpsDownloader;
pub use registry::{LocalModelCatalog, DEFAULT_OFFLINE_MAX_ARTIFACT_BYTES};
pub use types::{
    compute_package_digest, sha256_bytes, sha256_file_streaming, validate_download_url,
    validate_permissive_license, validate_safe_segment, validate_sha256_hex, DownloadPolicy,
    DownloadProgress, InstallSource, InstalledModelRecord, ModelFileEntry, ModelPackageKind,
    ModelPackageManifest, ModelPackageTier, OfflineSingleFileSpec,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-models`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_is_isolated_updater_crate() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-models");
        assert!(info.network_permitted);
    }
}

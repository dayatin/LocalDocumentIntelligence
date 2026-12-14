//! Native Rust PaddleOCR ONNX pipeline, optional Tesseract fallback, reading order, tables, and math (`ADR-005`).
//!
//! Zero network dependencies permitted (`REQ-OCR-001`, `REQ-SEC-001`).

pub mod engine;
pub mod registry;
pub mod types;

pub use engine::{
    align_det_dimensions, image_to_imagenet_nchw, OcrEngine, PaddleOcrEngine, PaddleOrtRuntimeLink,
};
pub use registry::{
    sha256_hex, validate_ocr_license, verify_file_sha256, LocalOcrModelRegistry, OcrModelArtifact,
    OcrModelManifest, OcrModelRole, ResolvedOcrModelPair,
};
pub use types::{
    OcrBackendKind, OcrBlock, OcrBlockKind, OcrLine, OcrOptions, OcrWord, PageOcrResult,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-ocr`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata of the upstream local engines `docintel-ocr` depends on.
pub const fn upstream_engines() -> [SubsystemInfo; 2] {
    [
        docintel_ai::subsystem_info(),
        docintel_image::subsystem_info(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_and_upstream_engines_are_offline() {
        assert!(!subsystem_info().network_permitted);
        for engine in upstream_engines() {
            assert!(!engine.network_permitted);
        }
    }
}

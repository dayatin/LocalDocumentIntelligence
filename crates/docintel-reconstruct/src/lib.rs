//! Provenance-aware Document IR builder, pure-Rust DOCX (OOXML) and PDF emitters, and diff validation (`ADR-008`).
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `5`.

pub mod ir_builder;
pub mod text_blocks;

pub use ir_builder::{
    deserialize_document_ir, serialize_document_ir_pretty, summarize_document_provenance,
    validate_document_ir, DocumentIrBuilder, IrBuildConfig, IrProvenanceSummary, PageIrSource,
};
pub use text_blocks::{
    extract_block_plain_text, extract_document_outline, parse_list_marker,
    reconstruct_semantic_text, HeadingOutlineEntry, ParsedListMarker, ReconstructTextConfig,
    ReconstructedTextResult, SemanticTextStats,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-reconstruct`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata of the upstream PDF engine used during reconstruction.
pub const fn pdf_engine_info() -> SubsystemInfo {
    docintel_pdf::subsystem_info()
}

/// Returns metadata of the upstream OCR engine used during reconstruction.
pub const fn ocr_engine_info() -> SubsystemInfo {
    docintel_ocr::subsystem_info()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconstruct_and_upstream_engines_are_offline() {
        assert!(!subsystem_info().network_permitted);
        assert!(!pdf_engine_info().network_permitted);
        assert!(!ocr_engine_info().network_permitted);
    }
}

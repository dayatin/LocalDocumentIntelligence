//! Provenance-aware Document IR builder, pure-Rust DOCX (OOXML) and PDF emitters, and diff validation (`ADR-008`).
//!
//! Zero network dependencies permitted. Full implementation scheduled in Stage `5`.

pub mod diff_validator;
pub mod docx_emitter;
pub mod html_emitter;
pub mod ir_builder;
pub mod media_tables;
pub mod page_layout;
pub mod pdf_emitter;
pub mod table_export;
pub mod text_blocks;
pub mod typography;

pub use diff_validator::{
    assert_stage18_fidelity, evaluate_stage18_fidelity, export_diff_report_json_pretty,
    validate_original_vs_reconstructed, DiffHighlightReason, DiffHighlightSpan,
    DiffValidationConfig, DiffValidationInputs, ExpectedFigureBox, FidelityGateConfig,
    FidelityGateInputs, FidelityGateProfile, FidelityGateReport, PageFidelityAudit,
    PageReconstructionDiff, ReconstructionDiffReport, DIFF_REPORT_SCHEMA_VERSION,
};

pub use docx_emitter::{
    emit_reconstructed_docx, validate_docx_archive, validate_pkzip_archive_safe,
    write_reconstructed_file_atomic, DocxEmitConfig, DocxValidationReport, EmittedDocxArtifact,
};
pub use html_emitter::{emit_reconstructed_html, EmittedHtmlArtifact, HtmlEmitConfig};
pub use ir_builder::{
    deserialize_document_ir, is_figure_caption_text, is_full_page_scan_bbox,
    serialize_document_ir_pretty, summarize_document_provenance,
    suppress_text_blocks_inside_figures, validate_document_ir, DocumentIrBuilder, IrBuildConfig,
    IrProvenanceSummary, PageIrSource,
};
pub use media_tables::{
    absorb_internal_figure_labels, detect_and_crop_page_diagrams,
    detect_and_crop_page_diagrams_aligned, detect_and_crop_page_diagrams_with_hints,
    normalize_document_tables, preserve_pdf_images_to_blobs, verify_media_and_table_preservation,
    MediaPreservationAudit, PreserveMediaConfig, PreservedFigure, PreservedTableDescriptor,
};
pub use page_layout::{
    infer_block_alignment, pt_to_emu, pt_to_twips, solve_document_layout, BlockRectPt,
    LayoutSolverSummary, PageGeometryPt, PageLayoutConfig, SolvedBlockPlacement,
    SolvedDocumentLayout, SolvedLayoutZone, SolvedPageLayout, TextAlignment, EMUS_PER_PT,
    TWIPS_PER_PT,
};
pub use pdf_emitter::{emit_reconstructed_pdf, EmittedPdfArtifact, PdfEmitConfig};
pub use table_export::{
    column_index_to_excel_letters, export_document_tables_delimited, export_document_tables_xlsx,
    extract_document_table_sheets, validate_xlsx_archive_safe, ExtractedTableSheet,
    TableExportFormat, TableMergeSpan,
};
pub use text_blocks::{
    extract_block_ir_plain_text, extract_block_lines, extract_block_plain_text,
    extract_document_outline, infer_list_nesting_level, is_caption_text, parse_list_marker,
    reconstruct_semantic_text, reconstruct_semantic_text_with_bold_signals, FontWeight,
    HeadingOutlineEntry, ParsedListMarker, ReconstructTextConfig, ReconstructedTextResult,
    SemanticTextStats, SpanWeightHint,
};
pub use typography::{
    builtin_fallback_font_bytes, embed_sfnt_font_in_pdf, encode_text_as_glyph_ids_be,
    estimate_document_typography, estimate_document_typography_with_rasters, heading_font_size_pt,
    parse_pdf_font_descriptor, parse_sfnt_font_metrics, recover_page_span_bold_weights,
    resolve_block_ir_line_runs, resolve_block_ir_presentation, resolve_block_presentation,
    DocumentTypographyMap, FallbackFontAsset, FallbackFontRole, FontGenericFamily, FontStyleSpec,
    InlineTextRun, OflFallbackCatalog, ResolvedBlockPresentation, ResolvedBlockTypography,
    SfntFontMetrics, TypographyStats,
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

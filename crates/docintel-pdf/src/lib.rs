//! Hybrid PDFium (`pdfium-render`) and pure-Rust (`lopdf`/`pdf-writer`) PDF engine (`ADR-003`).
//!
//! Zero network dependencies permitted.

pub mod annotations;
pub mod corpus;
pub mod engine;
pub mod export;
pub mod extract;
pub mod limits_guard;
pub mod metadata;
pub mod page_ops;
pub mod redaction;
pub mod searchable;
pub mod tile_cache;
pub mod tiled_renderer;

pub use annotations::{
    add_pdf_annotations_to_bytes, delete_pdf_annotation_atomic, delete_pdf_annotation_from_bytes,
    inspect_annotations_via_pdfium, normalized_bbox_to_pdf_rect, read_pdf_annotations,
    read_pdf_annotations_from_file, write_pdf_annotations_atomic, NewPdfAnnotation,
    PdfAnnotationColor, PdfAnnotationKind, PdfAnnotationRecord, PdfInkStroke, PdfNormalizedPoint,
};

pub use engine::{
    page_target_size_px, PdfBookmarkEntry, PdfEngine, PdfHandle, PdfMetadata, PdfPageSizePt,
    PdfiumEngine, PdfiumPoolStats, RenderRequest, RenderTileRequest, RgbaImageBuffer,
};
pub use export::{
    build_archival_pdf_bytes, export_pdf_to_path, sanitize_export_stem, ExportedArtifact,
    PdfExportFormat, PdfExportOptions, PdfJsonAnnotation, PdfJsonExportDocument, PdfJsonMetadata,
    PdfJsonPage, PdfJsonTextSpan, PDF_JSON_EXPORT_SCHEMA_VERSION,
};
pub use extract::{
    extract_document_text, extract_page_images, extract_page_text, pdf_rect_to_normalized_bbox,
    ExtractedImageObject, ExtractedPageText, ExtractedTextSpan, PdfRectPt,
};
pub use limits_guard::{persist_validated_pdf_atomic, read_pdf_file_bounded, validate_pdf_bytes};
pub use metadata::{
    apply_metadata_patch_to_bytes, read_metadata_from_bytes, write_pdf_with_metadata_atomic,
    MetadataFieldPatch, PdfMetadataPatch,
};
pub use page_ops::{
    delete_pdf_pages, delete_pdf_pages_file, extract_pages_from_bytes, extract_pages_to_file,
    merge_pdf_bytes, merge_pdf_files, reorder_pdf_file, reorder_pdf_pages, rotate_pdf_pages,
    rotate_pdf_pages_file, split_pdf_by_ranges, split_pdf_file_into_chunks, split_pdf_into_chunks,
    PageRotationSpec, PdfPageRange, PdfRotation,
};
pub use redaction::{
    apply_pdf_redactions, apply_pdf_redactions_to_bytes, PdfRedactionOptions, PdfRedactionRect,
    PdfRedactionResult,
};
pub use searchable::{
    build_searchable_mrc_pdf_from_pages, build_searchable_pdf_from_rgb_pages,
    overlay_invisible_text_layer_on_pdf, InvisibleTextSpan, RasterImageCompression,
    SearchableMrcPage, SearchablePageTextLayer, SearchablePdfWriter, SearchableRasterPage,
};
pub use tile_cache::{TileCache, TileCacheStats, TileKey};
pub use tiled_renderer::{
    PageTileGrid, ProgressiveFrame, ProgressivePass, ProgressiveStage, RenderedTile, TileCoord,
    TileRectPx, TiledPdfRenderer, DEFAULT_TILE_SIZE_PX,
};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-pdf`.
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
    fn pdf_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-pdf");
        assert!(!info.network_permitted);
    }
}

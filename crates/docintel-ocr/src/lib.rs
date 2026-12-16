//! Native Rust PaddleOCR ONNX pipeline, optional Tesseract fallback, reading order, tables, and math (`ADR-005`).
//!
//! Zero network dependencies permitted (`REQ-OCR-001`..`003`, `REQ-SEC-001`).

pub mod ctc;
pub mod dbnet;
pub mod engine;
pub mod export;
pub mod handwriting;
pub mod languages;
pub mod layout;
pub mod layout_model;
pub mod math;
pub mod registry;
pub mod table;
pub mod tesseract;
pub mod types;

pub use ctc::{
    classify_crop_orientations_180, decode_ctc_batch, extract_rec_crops,
    extract_rec_crops_with_splits, group_indices_into_width_buckets,
    group_indices_into_width_buckets_capped, merge_split_rec_chunks, pack_rec_crops_into_tensor,
    prepare_cls_batch_tensor, prepare_rec_batch_tensor, should_flip_page_180, CtcConfig,
    CtcDecodedLine, RecCropSlice,
};
pub use dbnet::{
    apply_dbnet_iou_nms, extract_dbnet_regions, pad_dbnet_regions_adaptive, DbNetConfig,
    DetectedTextRegion,
};
pub use engine::{
    align_det_dimensions, build_ocr_pipeline_diagnostics, image_to_imagenet_nchw,
    normalize_cache_models_dir, remap_page_result_by_matrix, remap_page_result_crop_and_rotation,
    remap_page_result_to_post_deskew, remap_page_result_to_source, MultiScriptOcrRouter, OcrEngine,
    OcrEngineCache, OcrEngineCacheKey, OcrEngineCacheStats, PaddleOcrEngine, PaddleOrtRuntimeLink,
};
pub use export::{
    export_ocr_to_json_pretty, export_ocr_to_markdown, write_ocr_export_atomic, OcrDocumentExport,
    OCR_JSON_EXPORT_SCHEMA_VERSION,
};
pub use handwriting::{
    analyze_crop_stroke_morphology, assess_page_handwriting_and_uncertainty,
    inspect_image_handwriting_regions, HandwritingConfig, StrokeMorphologyStats,
    UncertaintyIndicator, UncertaintyReason, UncertaintyReport,
};
pub use languages::{
    builtin_language_packs, character_error_rate, detect_dominant_script,
    detect_script_distribution, evaluate_multilingual_accuracy, lookup_language_descriptor,
    normalize_ocr_unicode, normalize_punctuation_spacing, primary_script_for_languages,
    reorder_visual_rtl_line_to_logical, resolve_tesseract_lang_arg, word_error_rate,
    LanguagePackDescriptor, MultilingualAccuracyReport, MultilingualEvalSample, OcrScriptFamily,
};
pub use layout::{
    analyze_page_layout, dehyphenate_paragraph_lines, LayoutAnalysisResult, LayoutConfig,
};
pub use layout_model::{
    build_class_map_from_labels, fuse_neural_and_structural_layout, nms_layout_regions,
    parse_layout_detections_tensor, DetectedLayoutRegion, FusedLayoutRegion, LayoutDetectorConfig,
    LayoutRegionClass, OnnxLayoutDetector, StructuralFusionConfig,
};
pub use math::{
    extract_formulas_from_lines, line_words_to_latex, looks_like_math_line, unicode_math_to_latex,
    ExtractedFormula, FormulaExtractionResult, FormulaKind, MathConfig,
};
pub use registry::{
    sha256_hex, validate_ocr_license, verify_file_sha256, LocalOcrModelRegistry, OcrModelArtifact,
    OcrModelManifest, OcrModelRole, ResolvedOcrModelPair,
};
pub use table::{
    detect_ruled_table_grids, extract_tables_from_page, suppress_ruled_lines_for_detection,
    tables_to_json_pretty, DetectedTableGrid, ExtractedTable, ExtractedTableCell, TableConfig,
    TableExtractionResult,
};
pub use tesseract::{
    parse_tesseract_list_langs, parse_tesseract_tsv, TesseractOcrEngine, TesseractProbeInfo,
};
pub use types::{
    DiagnosticLayoutRegion, DiagnosticOverlayBox, DiagnosticPolygonRegion, OcrBackendKind,
    OcrBlock, OcrBlockKind, OcrLine, OcrOptions, OcrPipelineDiagnostics, OcrWord, PageOcrResult,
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

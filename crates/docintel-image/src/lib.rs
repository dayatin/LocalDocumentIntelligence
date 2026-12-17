//! Pure-Rust primary document image decoding and restoration pipeline (`ADR-004`).
//!
//! Zero network dependencies permitted (`REQ-SEC-001`, `REQ-IMG-001`).

pub mod crop;
pub mod decode;
pub mod denoise;
pub mod enhance;
pub mod geometry;
pub mod illumination;
pub mod ocr_preprocess;
pub mod pipeline;
pub mod sharpen;
pub mod types;

pub use crop::{
    crop_image_by_quad, crop_image_to_bounds, detect_dark_margin_bounds, detect_page_boundary,
    PageDetectConfig, PageDetectionResult, PageQuad, Point2f,
};
pub use decode::{
    count_image_frames_from_bytes, decode_image_frame_from_bytes, decode_image_frames_from_bytes,
    decode_image_frames_from_file, decode_image_from_bytes, decode_image_from_file,
    inspect_image_header, ImageDecodeOptions, PureRustImageDecoder,
};
pub use denoise::{
    compute_quality_metrics, denoise_document_image, suppress_bleed_through,
    BleedSuppressionConfig, BleedSuppressionReport, BleedSuppressionResult, DenoiseConfig,
    DenoiseReport, DenoiseResult, ImageQualityMetrics,
};
pub use enhance::{
    apply_document_white_balance, binarize_sauvola, clean_white_tone_config, convert_to_grayscale,
    restore_diagram_figure, restore_document_tone, separate_mrc_foreground_background,
    stretch_document_contrast, synthesize_clean_white_background, ContrastConfig,
    DiagramRestorationConfig, DiagramRestorationResult, DiagramRestorationStats, MrcBackgroundMode,
    MrcLayerReport, MrcLayerResult, MrcSeparationConfig, SauvolaConfig, ToneRestorationConfig,
    ToneRestorationMode, ToneRestorationResult, ToneRestorationStats, WhiteBalanceConfig,
};
pub use geometry::{
    auto_crop_and_flatten_page, compute_deskew_norm_matrices, compute_homography, deskew_image,
    dewarp_book_spine, estimate_skew_angle, quad_needs_perspective_rectification,
    rectify_perspective, rectify_perspective_with_homography, rotate_image_subpixel,
    AutoPageGeometryConfig, AutoPageGeometryResult, BookDewarpConfig, BookDewarpResult,
    DeskewConfig, DeskewResult, HomographyMatrix, SkewEstimate,
};
pub use illumination::{
    correct_uneven_illumination, extract_mrc_background_field, BackgroundUniformityReport,
    IlluminationResult, MrcBackgroundField, ShadowRemovalConfig,
};
pub use ocr_preprocess::{
    detect_color_photo_mask, estimate_coarse_orientation,
    map_normalized_bbox_from_crop_and_rotation, map_normalized_bbox_from_rotated,
    preprocess_dual_stream, preprocess_for_ocr, rotate_image_coarse, CoarseOrientation,
    CoarseOrientationReport, ColorRegionMask, DualStreamPreprocessResult, OcrPreprocessConfig,
    OcrPreprocessResult,
};
pub use pipeline::{
    encode_image_bytes, infer_output_format, persist_image_atomic, restore_document_image,
    run_batch_restoration, BatchImageItem, BatchItemOutcome, BatchRestorationConfig,
    BatchRestorationProgress, BatchRestorationSummary, ComparisonQualityMetrics,
    DocumentImagePipeline, ImagePipeline, RestorationConfig, RestorationPreset, RestorationResult,
    StageTimingsReport,
};
pub use sharpen::{
    deblur_document_image, enhance_document_sharpness_and_scale, scale_document_image,
    sharpen_document_image, DeblurConfig, DeblurReport, DeblurResult, ResolutionEnhanceConfig,
    ResolutionEnhanceResult, ScalingConfig, ScalingKernel, ScalingReport, ScalingResult,
    SharpenConfig, SharpenReport, SharpenResult,
};
pub use types::{ExifOrientationTag, ImageBuffer, ImageFormatKind, ImageHeaderInfo, PixelFormat};

use docintel_types::SubsystemInfo;

/// Returns metadata for `docintel-image`.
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
    fn image_subsystem_is_offline() {
        let info = subsystem_info();
        assert_eq!(info.name, "docintel-image");
        assert!(!info.network_permitted);
    }
}

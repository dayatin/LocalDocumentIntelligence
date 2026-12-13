//! Pure-Rust primary document image decoding and restoration pipeline (`ADR-004`).
//!
//! Zero network dependencies permitted (`REQ-SEC-001`, `REQ-IMG-001`).

pub mod crop;
pub mod decode;
pub mod denoise;
pub mod geometry;
pub mod illumination;
pub mod types;

pub use crop::{
    crop_image_by_quad, crop_image_to_bounds, detect_page_boundary, PageDetectConfig,
    PageDetectionResult, PageQuad, Point2f,
};
pub use decode::{
    decode_image_from_bytes, decode_image_from_file, inspect_image_header, ImageDecodeOptions,
    PureRustImageDecoder,
};
pub use denoise::{
    compute_quality_metrics, denoise_document_image, DenoiseConfig, DenoiseReport, DenoiseResult,
    ImageQualityMetrics,
};
pub use geometry::{
    compute_homography, deskew_image, estimate_skew_angle, rectify_perspective,
    rotate_image_subpixel, DeskewConfig, DeskewResult, HomographyMatrix, SkewEstimate,
};
pub use illumination::{
    correct_uneven_illumination, BackgroundUniformityReport, IlluminationResult,
    ShadowRemovalConfig,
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

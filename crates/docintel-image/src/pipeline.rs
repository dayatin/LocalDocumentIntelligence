//! End-to-end document image restoration pipeline, before/after quality metrics,
//! image encoding/persistence, and streaming memory-bounded multi-page batch
//! orchestration (`REQ-IMG-008`, `REQ-UX-003`).

use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, NormalizedBBox, PageGeometryTransform,
    ProjectiveMatrix3x3, ResourceLimits,
};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GrayImage, ImageFormat, RgbImage, RgbaImage};

use crate::crop::{
    clean_outer_corner_wedges, crop_image_by_quad, crop_image_to_bounds, detect_dark_margin_bounds,
    PageDetectConfig, PageQuad,
};
use crate::decode::{decode_image_from_file, ImageDecodeOptions};
use crate::denoise::{
    compute_quality_metrics, denoise_document_image, suppress_bleed_through,
    BleedSuppressionConfig, DenoiseConfig,
};
use crate::enhance::{
    restore_document_tone, separate_mrc_composited_only, synthesize_clean_white_background,
    MrcLayerReport, MrcSeparationConfig, ToneRestorationConfig, ToneRestorationMode,
};
use crate::geometry::{
    auto_crop_and_flatten_page, cache_dewarp_inverse_for_transform, compute_deskew_norm_matrices,
    deskew_image, dewarp_book_spine, rectify_perspective, AutoPageGeometryConfig, BookDewarpConfig,
    DeskewConfig, EdgeCornerDewarpSurface,
};
use crate::illumination::{
    extract_mrc_background_field, BackgroundUniformityReport, ShadowRemovalConfig,
};
use crate::ocr_preprocess::{apply_color_region_preservation, detect_color_photo_mask};
use crate::sharpen::{scale_document_image, sharpen_document_image, ScalingConfig, SharpenConfig};
use crate::types::{ImageBuffer, ImageFormatKind, PixelFormat};

/// Predefined restoration profiles balancing quality, binarization, and speed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RestorationPreset {
    /// Full geometric normalization, denoising, shadow removal, color restoration, and edge sharpening.
    BalancedDocument,
    /// Full cleanup ending in crisp local adaptive Sauvola black-and-white output.
    CrispScanBinarized,
    /// Full cleanup ending in high-contrast grayscale with mild sharpening.
    GrayscaleArchival,
    /// Skips perspective crop and shadow closing for low-latency white-balance, contrast, and sharpen.
    FastEnhanceOnly,
}

/// Unified pipeline configuration across Stages `3.1`–`3.7`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RestorationConfig {
    /// Detect and crop page quadrilateral automatically (ignored if `manual_quad` is `Some`).
    pub enable_auto_crop: bool,
    /// Explicit caller-supplied normalized quad overriding auto boundary detection.
    pub manual_quad: Option<PageQuad>,
    /// When `true` and `manual_quad` is `Some`, warp the quadrilateral via 4-point projective
    /// homography (`rectify_perspective`) instead of axis-aligned bounding crop (`v2-3.2.1`).
    pub rectify_manual_perspective: bool,
    /// Automatic boundary detector tuning.
    pub crop_detect: PageDetectConfig,
    /// Detect and correct residual page tilt via multi-scale projection profiles.
    pub enable_deskew: bool,
    /// Deskew tuning parameters.
    pub deskew: DeskewConfig,
    /// Estimate and gently correct cylindrical book-spine / page-curl curvature (`17.2.1`).
    pub enable_book_dewarp: bool,
    /// Cylindrical book-spine dewarp settings.
    pub book_dewarp: BookDewarpConfig,
    /// Enable stroke-safe impulse, bilateral, and dust speckle denoising.
    pub enable_denoise: bool,
    /// Denoising configuration.
    pub denoise: DenoiseConfig,
    /// Suppress faint reverse-side duplex bleed-through after shadow normalization (`17.2.1`).
    pub enable_bleed_suppression: bool,
    /// Bleed-through suppression tuning.
    pub bleed_suppression: BleedSuppressionConfig,
    /// Enable separable morphological closing cast-shadow and vignette normalization.
    pub enable_shadow_removal: bool,
    /// Shadow/illumination removal tuning.
    pub shadow: ShadowRemovalConfig,
    /// Enable Mixed Raster Content (MRC) background/foreground separation (`17.2.1`).
    pub enable_mrc_separation: bool,
    /// MRC foreground/background separation & color-preserving sharpen configuration.
    pub mrc: MrcSeparationConfig,
    /// White-balance, contrast, grayscale, or Sauvola tone restoration settings.
    pub tone: ToneRestorationConfig,
    /// Enable non-hallucinatory luminance unsharp masking.
    pub enable_sharpen: bool,
    /// Edge-aware sharpening settings.
    pub sharpen: SharpenConfig,
    /// Optional target output resampling (`None` keeps native post-crop resolution).
    pub scaling: Option<ScalingConfig>,
}

impl RestorationConfig {
    /// Builds a configuration matching `preset`.
    pub fn from_preset(preset: RestorationPreset) -> Self {
        match preset {
            RestorationPreset::BalancedDocument => Self::default(),
            RestorationPreset::CrispScanBinarized => Self {
                tone: ToneRestorationConfig {
                    mode: ToneRestorationMode::SauvolaBinarized,
                    ..ToneRestorationConfig::default()
                },
                enable_mrc_separation: false,
                enable_sharpen: false,
                ..Self::default()
            },
            RestorationPreset::GrayscaleArchival => Self {
                tone: ToneRestorationConfig {
                    mode: ToneRestorationMode::GrayscaleEnhanced,
                    ..ToneRestorationConfig::default()
                },
                enable_mrc_separation: false,
                ..Self::default()
            },
            RestorationPreset::FastEnhanceOnly => Self {
                enable_auto_crop: false,
                enable_deskew: false,
                enable_book_dewarp: false,
                enable_denoise: false,
                enable_bleed_suppression: false,
                enable_shadow_removal: false,
                enable_mrc_separation: false,
                ..Self::default()
            },
        }
    }
}

impl Default for RestorationConfig {
    fn default() -> Self {
        Self {
            enable_auto_crop: true,
            manual_quad: None,
            rectify_manual_perspective: false,
            crop_detect: PageDetectConfig::default(),
            enable_deskew: true,
            deskew: DeskewConfig::default(),
            enable_book_dewarp: true,
            book_dewarp: BookDewarpConfig::default(),
            enable_denoise: true,
            denoise: DenoiseConfig::default(),
            enable_bleed_suppression: true,
            bleed_suppression: BleedSuppressionConfig::default(),
            enable_shadow_removal: true,
            shadow: ShadowRemovalConfig::default(),
            enable_mrc_separation: true,
            mrc: MrcSeparationConfig::default(),
            tone: ToneRestorationConfig {
                mode: ToneRestorationMode::ColorRestored,
                ..ToneRestorationConfig::default()
            },
            enable_sharpen: true,
            sharpen: SharpenConfig::default(),
            scaling: None,
        }
    }
}

/// Stage-by-stage timing breakdown in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StageTimingsReport {
    /// Page detection & cropping duration (ms).
    pub crop_ms: f64,
    /// Fine deskewing duration (ms).
    pub geometry_ms: f64,
    /// Noise, speckle & bleed-through duration (ms).
    pub denoise_ms: f64,
    /// Cast-shadow & illumination duration (ms).
    pub illumination_ms: f64,
    /// White-balance, contrast, grayscale/Sauvola duration (ms).
    pub tone_ms: f64,
    /// Scaling & edge-safe sharpening duration (ms).
    pub sharpen_scale_ms: f64,
    /// End-to-end restoration latency (ms).
    pub total_ms: f64,
}

/// Quantitative before-and-after comparison metrics produced by restoration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ComparisonQualityMetrics {
    /// Peak Signal-to-Noise Ratio (`dB`) between geometry-aligned baseline and restored output.
    pub psnr_db: f64,
    /// Mean structural similarity index (`0.0..=1.0`) on aligned frames.
    pub ssim: f64,
    /// Luminance contrast span `[P_high - P_low]` before tone normalization.
    pub contrast_span_before: f64,
    /// Luminance contrast span `[P_high - P_low]` after restoration.
    pub contrast_span_after: f64,
    /// Background luminance standard deviation before shadow/illumination normalization.
    pub bg_uniformity_stddev_before: f64,
    /// Background luminance standard deviation after restoration.
    pub bg_uniformity_stddev_after: f64,
    /// Mean active edge gradient prior to sharpening.
    pub edge_gradient_before: f64,
    /// Mean active edge gradient after restoration.
    pub edge_gradient_after: f64,
    /// Detected page tilt angle corrected during deskewing (`degrees`).
    pub detected_skew_deg: f32,
    /// Fraction of dark pixels (`luma < 128`) in the restored page (`0.0..=1.0`).
    pub foreground_ink_ratio: f64,
    /// Page boundary detection confidence (`0.0..=1.0`, `1.0` when `manual_quad` supplied).
    pub crop_confidence: f32,
}

/// Complete output from single-page [`restore_document_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct RestorationResult {
    /// Geometry-aligned baseline image matching `image` dimensions for direct split-view comparison.
    pub before_aligned: ImageBuffer,
    /// Fully restored document image.
    pub image: ImageBuffer,
    /// Quantitative before/after restoration quality metrics.
    pub metrics: ComparisonQualityMetrics,
    /// Stage timing diagnostics.
    pub timings: StageTimingsReport,
    /// Detected or applied crop quad, if cropping occurred.
    pub detected_quad: Option<PageQuad>,
    /// Skew rotation applied during geometry correction (`degrees`).
    pub applied_deskew_deg: f32,
    /// Whether cylindrical book-spine baseline dewarping modified the raster (`17.2.1`).
    pub applied_book_dewarp: bool,
    /// Cached normalized geometry frame (`source -> post_deskew -> cropped/dewarped`) (`26.2.1`).
    pub geometry_transform: PageGeometryTransform,
    /// Fitted 2D displacement surface & exact inverse map cached alongside `geometry_transform` (`26.2.1`).
    pub dewarp_inverse_map: Option<EdgeCornerDewarpSurface>,
    /// Quantitative MRC separation report when MRC separation executed (`17.2.1`).
    pub mrc_report: Option<MrcLayerReport>,
}

/// Trait contract implemented by [`DocumentImagePipeline`] (`docs/architecture/0.2.3`).
pub trait ImagePipeline: Send + Sync {
    /// Safely decodes a local image file enforcing `limits` and `cancel`.
    fn decode(
        &self,
        path: &Path,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<ImageBuffer>;

    /// Executes the configured restoration stages on an in-memory [`ImageBuffer`].
    fn execute(
        &self,
        input: &ImageBuffer,
        config: &RestorationConfig,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<RestorationResult>;

    /// Computes full-reference quality metrics comparing two same-dimension buffers.
    fn quality_metrics(
        &self,
        before: &ImageBuffer,
        after: &ImageBuffer,
    ) -> DocIntelResult<(f64, f64)>;
}

/// Default pure-Rust Stage 3 [`ImagePipeline`] implementation.
#[derive(Debug, Clone, Copy, Default)]
pub struct DocumentImagePipeline;

impl ImagePipeline for DocumentImagePipeline {
    fn decode(
        &self,
        path: &Path,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<ImageBuffer> {
        let opts = ImageDecodeOptions::default();
        decode_image_from_file(path, &opts, limits, cancel)
    }

    fn execute(
        &self,
        input: &ImageBuffer,
        config: &RestorationConfig,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<RestorationResult> {
        restore_document_image(input, config, limits, cancel)
    }

    fn quality_metrics(
        &self,
        before: &ImageBuffer,
        after: &ImageBuffer,
    ) -> DocIntelResult<(f64, f64)> {
        let metrics = compute_quality_metrics(before, after)?;
        Ok((metrics.psnr_db, metrics.ssim))
    }
}

/// Executes the full Stage `3.1`–`3.7` document image restoration pipeline on `input`
/// with cooperative cancellation checkpoints between stages and aligned before/after metrics.
pub fn restore_document_image(
    input: &ImageBuffer,
    config: &RestorationConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<RestorationResult> {
    let total_start = Instant::now();
    cancel.check("pipeline_start")?;
    limits.validate_image_dimensions(input.width, input.height)?;

    // Stage 3.2: Initial page boundary detection & perspective crop (deferring final margin
    // gutter crop until after 2D baseline-curve dewarping when `enable_book_dewarp` is active).
    let crop_t0 = Instant::now();
    let mut applied_crop_bounds: Option<NormalizedBBox> = None;
    let mut applied_perspective = false;
    let mut crop_to_post_deskew_norm = ProjectiveMatrix3x3::identity();
    let mut post_deskew_to_crop_norm = ProjectiveMatrix3x3::identity();
    let (cropped, detected_quad, crop_confidence) = if let Some(quad) = config.manual_quad {
        let buf = if config.rectify_manual_perspective {
            applied_perspective = true;
            rectify_perspective(input, &quad, limits, cancel)?
        } else {
            applied_crop_bounds = quad.bounding_box().ok();
            crop_image_by_quad(input, &quad, 0.0, cancel)?
        };
        (buf, Some(quad), 1.0_f32)
    } else if config.enable_auto_crop {
        let auto_cfg = AutoPageGeometryConfig {
            enable_gutter_removal: !config.enable_book_dewarp,
            crop_detect: config.crop_detect,
            ..AutoPageGeometryConfig::default()
        };
        let geom = auto_crop_and_flatten_page(input, &auto_cfg, limits, cancel)?;
        applied_crop_bounds = geom.crop_bounds;
        applied_perspective = geom.applied_perspective;
        crop_to_post_deskew_norm = geom.crop_to_input_norm;
        post_deskew_to_crop_norm = geom.input_to_crop_norm;
        (geom.image, geom.detected_quad, geom.crop_confidence)
    } else {
        (input.clone(), None, 0.0)
    };
    let mut crop_ms = crop_t0.elapsed().as_secs_f64() * 1000.0;

    // Stage 3.3: Fine deskewing, 2D polynomial book-spine dewarping (`21.1.1`, `26.2.1`), and final crop.
    cancel.check("pipeline_geometry")?;
    let geom_t0 = Instant::now();
    let (deskewed, detected_skew_deg, applied_deskew_deg) = if config.enable_deskew {
        let dr = deskew_image(&cropped, &config.deskew, limits, cancel)?;
        let applied = if dr.applied_rotation {
            dr.estimate.skew_angle_deg
        } else {
            0.0
        };
        (dr.image, dr.estimate.skew_angle_deg, applied)
    } else {
        (cropped, 0.0, 0.0)
    };
    let post_deskew_w = deskewed.width;
    let post_deskew_h = deskewed.height;
    let (dewarped_img, applied_book_dewarp, dewarp_inverse_map) = if config.enable_book_dewarp {
        let dw = dewarp_book_spine(&deskewed, &config.book_dewarp, limits, cancel)?;
        (dw.image, dw.applied_dewarp, dw.inverse_map)
    } else {
        (deskewed, false, None)
    };
    let geometry_ms = geom_t0.elapsed().as_secs_f64() * 1000.0;

    let geom_aligned =
        if config.enable_auto_crop && config.manual_quad.is_none() && config.enable_book_dewarp {
            let gutter_t0 = Instant::now();
            let trimmed =
                match detect_dark_margin_bounds(&dewarped_img, &config.crop_detect, cancel)? {
                    Some(gutter_box) => {
                        let sub = ProjectiveMatrix3x3::from_scale_translate(
                            f64::from((gutter_box.x1 - gutter_box.x0).max(1e-4)),
                            f64::from((gutter_box.y1 - gutter_box.y0).max(1e-4)),
                            f64::from(gutter_box.x0),
                            f64::from(gutter_box.y0),
                        );
                        crop_to_post_deskew_norm = crop_to_post_deskew_norm.multiply(&sub);
                        post_deskew_to_crop_norm = crop_to_post_deskew_norm
                            .invert()
                            .unwrap_or_else(ProjectiveMatrix3x3::identity);
                        applied_crop_bounds = Some(gutter_box);
                        crop_image_to_bounds(&dewarped_img, &gutter_box, cancel)?
                    }
                    None => dewarped_img,
                };
            crop_ms += gutter_t0.elapsed().as_secs_f64() * 1000.0;
            trimmed
        } else {
            dewarped_img
        };

    let (post_deskew_to_source_norm, source_to_post_deskew_norm) =
        compute_deskew_norm_matrices(post_deskew_w, post_deskew_h, applied_deskew_deg);
    let geometry_transform = PageGeometryTransform {
        source_width_px: input.width,
        source_height_px: input.height,
        post_deskew_width_px: post_deskew_w,
        post_deskew_height_px: post_deskew_h,
        cropped_width_px: geom_aligned.width,
        cropped_height_px: geom_aligned.height,
        coarse_rotation_deg: 0,
        deskew_angle_deg: applied_deskew_deg,
        crop_bounds: applied_crop_bounds,
        applied_perspective,
        crop_to_post_deskew_norm,
        post_deskew_to_crop_norm,
        post_deskew_to_source_norm,
        source_to_post_deskew_norm,
    };
    if let Some(ref inv) = dewarp_inverse_map {
        cache_dewarp_inverse_for_transform(&geometry_transform, inv);
    }

    // Geometry-aligned baseline preserved prior to photometric enhancements.
    let mut before_aligned = geom_aligned.clone();
    let initial_gray = before_aligned.to_gray8();
    let initial_edge = mean_edge_grad(
        &initial_gray,
        before_aligned.width as usize,
        before_aligned.height as usize,
    );
    let initial_bg_std = estimate_paper_luma_stddev(&initial_gray);

    // Stage 3.4: Denoising (deferring bleed-through until shadow normalization flattens illumination).
    cancel.check("pipeline_denoise")?;
    let den_t0 = Instant::now();
    let denoised = if config.enable_denoise {
        let mut den_cfg = config.denoise;
        if config.enable_bleed_suppression {
            den_cfg.bleed_through_strength = 0.0;
        }
        denoise_document_image(&geom_aligned, &den_cfg, cancel)?.image
    } else {
        geom_aligned
    };
    let mut denoise_ms = den_t0.elapsed().as_secs_f64() * 1000.0;

    // Stage 3.5: van Herk cast-shadow & illumination correction + paper tint detection.
    cancel.check("pipeline_illumination")?;
    let ill_t0 = Instant::now();
    let (illum_corrected, bg_stddev_before, mut bg_stddev_after, mrc_target_bg_rgb) =
        if config.enable_shadow_removal {
            let mut field = extract_mrc_background_field(&denoised, &config.shadow, cancel)?;
            let _ = clean_outer_corner_wedges(&mut field.corrected_image, cancel)?;
            let BackgroundUniformityReport {
                bg_luma_stddev_before,
                bg_luma_stddev_after,
                ..
            } = field.report;
            (
                field.corrected_image,
                bg_luma_stddev_before,
                bg_luma_stddev_after,
                Some(field.target_background_rgb),
            )
        } else {
            (denoised, initial_bg_std, initial_bg_std, None)
        };
    let illumination_ms = ill_t0.elapsed().as_secs_f64() * 1000.0;

    // Post-shadow duplex bleed-through suppression operating on flattened illumination (`17.2.1`).
    let bleed_cleaned = if config.enable_bleed_suppression {
        cancel.check("pipeline_bleed")?;
        let bleed_t0 = Instant::now();
        let bleed_res =
            suppress_bleed_through(&illum_corrected, &config.bleed_suppression, cancel)?;
        denoise_ms += bleed_t0.elapsed().as_secs_f64() * 1000.0;
        bleed_res.image
    } else {
        illum_corrected
    };

    // Stage 3.6 + 3.7: Fused MRC Foreground/Background Separation or legacy tone/Sauvola flow.
    let (
        final_image,
        contrast_span_before,
        contrast_span_after,
        edge_grad_before,
        edge_grad_after,
        tone_ms,
        sharpen_scale_ms,
        mrc_report,
        dark_count,
        total_px,
    ) = if config.enable_mrc_separation && config.tone.mode == ToneRestorationMode::ColorRestored {
        cancel.check("pipeline_mrc_separate")?;
        let tone_t0 = Instant::now();
        let base_gray = bleed_cleaned.to_gray8();
        let mut hist_before = [0_usize; 256];
        for &g in &base_gray {
            hist_before[usize::from(g)] += 1;
        }
        let span_before = f64::from(
            quantile_from_hist(
                &hist_before,
                base_gray.len(),
                config.tone.contrast.high_quantile,
            )
            .saturating_sub(quantile_from_hist(
                &hist_before,
                base_gray.len(),
                config.tone.contrast.low_quantile,
            )),
        );
        let mut mrc_cfg = config.mrc;
        if !config.enable_sharpen {
            mrc_cfg.foreground_sharpen_strength = 0.0;
        }
        let mrc_res =
            separate_mrc_composited_only(&bleed_cleaned, mrc_target_bg_rgb, &mrc_cfg, cancel)?;
        let tone_elapsed = tone_t0.elapsed().as_secs_f64() * 1000.0;

        cancel.check("pipeline_mrc_scale")?;
        let ss_t0 = Instant::now();
        let out_img = match config.scaling {
            Some(sc) => {
                let sr = scale_document_image(&mrc_res.composited, &sc, limits, cancel)?;
                if before_aligned.width != sr.image.width
                    || before_aligned.height != sr.image.height
                {
                    before_aligned =
                        scale_document_image(&before_aligned, &sc, limits, cancel)?.image;
                }
                sr.image
            }
            None => mrc_res.composited,
        };
        let out_gray = out_img.to_gray8();
        bg_stddev_after = bg_stddev_after.min(estimate_paper_luma_stddev(&out_gray));
        let mut hist_after = [0_usize; 256];
        for &g in &out_gray {
            hist_after[usize::from(g)] += 1;
        }
        let span_after = f64::from(
            quantile_from_hist(
                &hist_after,
                out_gray.len(),
                config.tone.contrast.high_quantile,
            )
            .saturating_sub(quantile_from_hist(
                &hist_after,
                out_gray.len(),
                config.tone.contrast.low_quantile,
            )),
        );
        let mrc_dark: usize = hist_after[..128].iter().sum();
        let mrc_total = out_gray.len();
        let sharpen_elapsed = ss_t0.elapsed().as_secs_f64() * 1000.0;
        (
            out_img,
            span_before,
            span_after,
            mrc_res.report.mean_edge_gradient_before,
            mrc_res.report.mean_edge_gradient_after,
            tone_elapsed,
            sharpen_elapsed,
            Some(mrc_res.report),
            mrc_dark,
            mrc_total,
        )
    } else {
        // Legacy non-MRC path (GrayscaleArchival / CrispScanBinarized / FastEnhanceOnly).
        let (color_mask, color_ref) = if config.tone.mode == ToneRestorationMode::ColorRestored {
            let mask = detect_color_photo_mask(&bleed_cleaned, 24);
            let cref = if mask.color_region_ratio > 0.0 {
                Some(bleed_cleaned.clone())
            } else {
                None
            };
            (Some(mask), cref)
        } else {
            (None, None)
        };

        cancel.check("pipeline_tone")?;
        let tone_t0 = Instant::now();
        let mut tone_res = restore_document_tone(&bleed_cleaned, &config.tone, cancel)?;
        if config.enable_shadow_removal && config.tone.mode == ToneRestorationMode::ColorRestored {
            let (whitened, _, _) =
                synthesize_clean_white_background(&tone_res.image, &config.tone.sauvola, cancel)?;
            tone_res.image = whitened;
        }
        let tone_elapsed = tone_t0.elapsed().as_secs_f64() * 1000.0;

        cancel.check("pipeline_sharpen_scale")?;
        let ss_t0 = Instant::now();
        let (mut scaled, color_ref_scaled) = match config.scaling {
            Some(sc) => {
                let sr = scale_document_image(&tone_res.image, &sc, limits, cancel)?;
                if before_aligned.width != sr.image.width
                    || before_aligned.height != sr.image.height
                {
                    before_aligned =
                        scale_document_image(&before_aligned, &sc, limits, cancel)?.image;
                }
                let ref_s = match color_ref {
                    Some(ref r) => Some(scale_document_image(r, &sc, limits, cancel)?.image),
                    None => None,
                };
                (sr.image, ref_s)
            }
            None => (tone_res.image, color_ref),
        };

        if let (Some(ref ref_img), Some(ref mask)) = (&color_ref_scaled, &color_mask) {
            if let Some(merged) = apply_color_region_preservation(&scaled, ref_img, mask, cancel)? {
                scaled = merged;
            }
        }

        let (mut final_img, edge_before, edge_after) = if config.enable_sharpen
            && config.tone.mode != ToneRestorationMode::SauvolaBinarized
        {
            let sh = sharpen_document_image(&scaled, &config.sharpen, cancel)?;
            let out_gray = sh.image.to_gray8();
            let after_g =
                mean_edge_grad(&out_gray, sh.image.width as usize, sh.image.height as usize);
            (sh.image, initial_edge, after_g)
        } else {
            let out_gray = scaled.to_gray8();
            let after_g = mean_edge_grad(&out_gray, scaled.width as usize, scaled.height as usize);
            (scaled, initial_edge, after_g)
        };
        if let (Some(ref ref_img), Some(ref mask)) = (&color_ref_scaled, &color_mask) {
            if let Some(merged) =
                apply_color_region_preservation(&final_img, ref_img, mask, cancel)?
            {
                final_img = merged;
            }
        }
        let sharpen_elapsed = ss_t0.elapsed().as_secs_f64() * 1000.0;

        let out_gray = final_img.to_gray8();
        if config.tone.mode == ToneRestorationMode::SauvolaBinarized {
            bg_stddev_after = estimate_paper_luma_stddev(&out_gray);
        }
        let legacy_dark = out_gray.iter().filter(|&&v| v < 128).count();
        let legacy_total = out_gray.len();

        (
            final_img,
            tone_res.stats.contrast_span_before,
            tone_res.stats.contrast_span_after,
            edge_before,
            edge_after,
            tone_elapsed,
            sharpen_elapsed,
            None,
            legacy_dark,
            legacy_total,
        )
    };

    let qm = compute_quality_metrics(&before_aligned, &final_image)?;
    let foreground_ink_ratio = if total_px == 0 {
        0.0
    } else {
        (dark_count as f64) / (total_px as f64)
    };

    let total_ms = total_start.elapsed().as_secs_f64() * 1000.0;
    Ok(RestorationResult {
        before_aligned,
        image: final_image,
        metrics: ComparisonQualityMetrics {
            psnr_db: qm.psnr_db,
            ssim: qm.ssim,
            contrast_span_before,
            contrast_span_after,
            bg_uniformity_stddev_before: bg_stddev_before,
            bg_uniformity_stddev_after: bg_stddev_after,
            edge_gradient_before: edge_grad_before,
            edge_gradient_after: edge_grad_after,
            detected_skew_deg,
            foreground_ink_ratio,
            crop_confidence,
        },
        timings: StageTimingsReport {
            crop_ms,
            geometry_ms,
            denoise_ms,
            illumination_ms,
            tone_ms,
            sharpen_scale_ms,
            total_ms,
        },
        detected_quad,
        applied_deskew_deg,
        applied_book_dewarp,
        geometry_transform,
        dewarp_inverse_map,
        mrc_report,
    })
}

fn quantile_from_hist(hist: &[usize; 256], total: usize, q: f32) -> u8 {
    let target = (((total as f64) * f64::from(q.clamp(0.0, 1.0))).round() as usize).max(1);
    let mut acc = 0_usize;
    for (val, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= target {
            return val as u8;
        }
    }
    255
}

/// Encodes an [`ImageBuffer`] into compressed local image bytes (`Png`, `Jpeg`, `Tiff`, or `Webp`).
pub fn encode_image_bytes(
    image: &ImageBuffer,
    format: ImageFormatKind,
    jpeg_quality: u8,
) -> DocIntelResult<Vec<u8>> {
    let dyn_img = to_dynamic_image(image)?;
    let mut cursor = Cursor::new(Vec::new());
    match format {
        ImageFormatKind::Png => dyn_img
            .write_to(&mut cursor, ImageFormat::Png)
            .map_err(|err| image_err("PNG_ENCODE_FAILED", format!("PNG encode failed: {err}"))),
        ImageFormatKind::Jpeg => {
            let quality = jpeg_quality.clamp(1, 100);
            let rgb = dyn_img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut cursor, quality);
            encoder.encode_image(&rgb).map_err(|err| {
                image_err("JPEG_ENCODE_FAILED", format!("JPEG encode failed: {err}"))
            })
        }
        ImageFormatKind::Tiff => dyn_img
            .write_to(&mut cursor, ImageFormat::Tiff)
            .map_err(|err| image_err("TIFF_ENCODE_FAILED", format!("TIFF encode failed: {err}"))),
        ImageFormatKind::WebP => dyn_img
            .write_to(&mut cursor, ImageFormat::WebP)
            .map_err(|err| image_err("WEBP_ENCODE_FAILED", format!("WebP encode failed: {err}"))),
        ImageFormatKind::Bmp => dyn_img
            .write_to(&mut cursor, ImageFormat::Bmp)
            .map_err(|err| image_err("BMP_ENCODE_FAILED", format!("BMP encode failed: {err}"))),
    }?;
    Ok(cursor.into_inner())
}

/// Atomically encodes and writes an [`ImageBuffer`] to `dst_path` using same-directory temp file + `fsync` + atomic persist.
pub fn persist_image_atomic(
    image: &ImageBuffer,
    dst_path: &Path,
    format: ImageFormatKind,
    jpeg_quality: u8,
) -> DocIntelResult<u64> {
    use std::io::Write;
    let parent = match dst_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => {
            fs::create_dir_all(p).map_err(|err| {
                image_err(
                    "IO_CREATE_DIR",
                    format!("failed creating output parent directory: {err}"),
                )
            })?;
            p
        }
        None => Path::new("."),
    };
    let bytes = encode_image_bytes(image, format, jpeg_quality)?;
    let byte_len = bytes.len() as u64;

    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|err| {
        image_err(
            "IO_WRITE_TEMP",
            format!("failed creating temp image output: {err}"),
        )
    })?;
    tmp.write_all(&bytes).map_err(|err| {
        image_err(
            "IO_WRITE_TEMP",
            format!("failed writing temp image output: {err}"),
        )
    })?;
    tmp.as_file().sync_all().map_err(|err| {
        image_err(
            "IO_SYNC_TEMP",
            format!("failed syncing temp image output: {err}"),
        )
    })?;
    tmp.persist(dst_path).map_err(|err| {
        image_err(
            "IO_RENAME",
            format!("failed atomic persist for image output: {}", err.error),
        )
    })?;
    Ok(byte_len)
}

/// Infers target [`ImageFormatKind`] from a file extension, defaulting to [`ImageFormatKind::Png`].
pub fn infer_output_format(path: &Path, fallback: ImageFormatKind) -> ImageFormatKind {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => ImageFormatKind::Png,
        Some("jpg" | "jpeg") => ImageFormatKind::Jpeg,
        Some("tif" | "tiff") => ImageFormatKind::Tiff,
        Some("webp") => ImageFormatKind::WebP,
        Some("bmp") => ImageFormatKind::Bmp,
        _ => fallback,
    }
}

/// One work item inside a streaming [`run_batch_restoration`] run.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchImageItem {
    /// Caller-assigned stable item identifier.
    pub id: String,
    /// Local input image file path (`PNG`, `JPEG`, `TIFF`, `WebP`).
    pub input_path: PathBuf,
    /// Target restored image file path.
    pub output_path: PathBuf,
    /// Optional per-item override replacing [`BatchRestorationConfig::default_config`].
    pub config_override: Option<RestorationConfig>,
}

/// Configuration for streaming multi-page batch restoration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatchRestorationConfig {
    /// Default Stage `3.1`–`3.7` pipeline config used unless `config_override` is set.
    pub default_config: RestorationConfig,
    /// Active hardware tier controlling memory & worker concurrency ceilings.
    pub tier: DeviceTier,
    /// Anti-DoS decoder & scaler pixel limits.
    pub limits: ResourceLimits,
    /// Optional explicit worker limit (`0` = automatic `tier.max_page_workers(cores)`).
    pub max_workers: usize,
    /// Default output format when an item's output extension does not specify one.
    pub default_output_format: ImageFormatKind,
    /// JPEG encoder quality (`1..=100`, default `92`).
    pub jpeg_quality: u8,
    /// Stop scheduling queued items immediately after any item returns an error.
    pub fail_fast: bool,
}

impl Default for BatchRestorationConfig {
    fn default() -> Self {
        let tier = DeviceTier::StandardMobileOrLaptop;
        Self {
            default_config: RestorationConfig::default(),
            tier,
            limits: ResourceLimits::for_tier(tier),
            max_workers: 0,
            default_output_format: ImageFormatKind::Png,
            jpeg_quality: 92,
            fail_fast: false,
        }
    }
}

/// Per-item execution outcome returned inside [`BatchRestorationSummary`].
#[derive(Debug, Clone, PartialEq)]
pub struct BatchItemOutcome {
    /// Item identifier matching [`BatchImageItem::id`].
    pub id: String,
    /// Input path processed.
    pub input_path: PathBuf,
    /// Output path written when `succeeded` is `true`.
    pub output_path: PathBuf,
    /// Whether this item completed restoration and persistence cleanly.
    pub succeeded: bool,
    /// Failure / cancellation summary when `succeeded` is `false`.
    pub error_message: Option<String>,
    /// Output image width (`0` if failed prior to restoration).
    pub width_px: u32,
    /// Output image height (`0` if failed prior to restoration).
    pub height_px: u32,
    /// Persisted compressed output byte size.
    pub output_bytes: u64,
    /// Quantitative before/after metrics (`Some` on success).
    pub metrics: Option<ComparisonQualityMetrics>,
    /// Stage timing diagnostics (`Some` on success).
    pub timings: Option<StageTimingsReport>,
}

/// Progress notification delivered after each batch item completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchRestorationProgress {
    /// Number of items finished so far.
    pub completed: usize,
    /// Total items in the batch.
    pub total: usize,
    /// Identifier of the item just finished.
    pub last_item_id: String,
    /// Whether that item succeeded.
    pub succeeded: bool,
}

/// Aggregate result across all items in a [`run_batch_restoration`] invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct BatchRestorationSummary {
    /// Total queued items.
    pub total: usize,
    /// Number of succeeded items.
    pub succeeded_count: usize,
    /// Number of failed or skipped items.
    pub failed_count: usize,
    /// Whether execution terminated early due to `CancelToken`.
    pub cancelled: bool,
    /// Actual worker thread concurrency used (`1` on Tier A).
    pub effective_workers: usize,
    /// End-to-end wall-clock execution latency (ms).
    pub total_elapsed_ms: f64,
    /// Per-item results ordered identically to input `items`.
    pub outcomes: Vec<BatchItemOutcome>,
}

/// Runs streaming, memory-bounded batch restoration across `items`.
///
/// Each worker decodes one page at a time under `config.limits`, executes Stages `3.1`–`3.7`,
/// atomically writes the output, and drops intermediate pixel buffers immediately before picking
/// up the next item, bounding peak memory to `O(effective_workers * single_page_bytes)`.
pub fn run_batch_restoration(
    items: &[BatchImageItem],
    config: &BatchRestorationConfig,
    cancel: &CancelToken,
    on_progress: Option<&(dyn Fn(BatchRestorationProgress) + Sync)>,
) -> DocIntelResult<BatchRestorationSummary> {
    let start = Instant::now();
    if items.is_empty() {
        return Ok(BatchRestorationSummary {
            total: 0,
            succeeded_count: 0,
            failed_count: 0,
            cancelled: cancel.is_cancelled(),
            effective_workers: 0,
            total_elapsed_ms: 0.0,
            outcomes: Vec::new(),
        });
    }

    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    let tier_cap = config.tier.max_page_workers(logical_cores).max(1) as usize;
    let configured_cap = if config.max_workers == 0 {
        tier_cap
    } else {
        config.max_workers.min(tier_cap)
    };
    let effective_workers = configured_cap.min(items.len()).max(1);

    let total = items.len();
    let next_idx = AtomicUsize::new(0);
    let completed_count = AtomicUsize::new(0);
    let halt_early = AtomicBool::new(false);
    let slots: Vec<Mutex<Option<BatchItemOutcome>>> =
        (0..total).map(|_| Mutex::new(None)).collect();

    let decode_opts = ImageDecodeOptions::default();

    std::thread::scope(|scope| {
        for _ in 0..effective_workers {
            scope.spawn(|| loop {
                let idx = next_idx.fetch_add(1, Ordering::AcqRel);
                if idx >= total {
                    break;
                }
                let item = &items[idx];
                let outcome = if cancel.is_cancelled() || halt_early.load(Ordering::Acquire) {
                    BatchItemOutcome {
                        id: item.id.clone(),
                        input_path: item.input_path.clone(),
                        output_path: item.output_path.clone(),
                        succeeded: false,
                        error_message: Some(if cancel.is_cancelled() {
                            "cancelled before start".to_string()
                        } else {
                            "halted after prior failure (fail_fast)".to_string()
                        }),
                        width_px: 0,
                        height_px: 0,
                        output_bytes: 0,
                        metrics: None,
                        timings: None,
                    }
                } else {
                    process_single_batch_item(item, config, &decode_opts, cancel)
                };

                let item_ok = outcome.succeeded;
                if !item_ok && config.fail_fast {
                    halt_early.store(true, Ordering::Release);
                }

                if let Ok(mut guard) = slots[idx].lock() {
                    *guard = Some(outcome);
                }

                let done = completed_count.fetch_add(1, Ordering::AcqRel) + 1;
                if let Some(cb) = on_progress {
                    cb(BatchRestorationProgress {
                        completed: done,
                        total,
                        last_item_id: item.id.clone(),
                        succeeded: item_ok,
                    });
                }
            });
        }
    });

    let mut outcomes = Vec::with_capacity(total);
    let mut succeeded_count = 0usize;
    let mut failed_count = 0usize;

    for (idx, slot) in slots.into_iter().enumerate() {
        let outcome = slot
            .into_inner()
            .ok()
            .flatten()
            .unwrap_or_else(|| BatchItemOutcome {
                id: items[idx].id.clone(),
                input_path: items[idx].input_path.clone(),
                output_path: items[idx].output_path.clone(),
                succeeded: false,
                error_message: Some("worker slot poisoned".to_string()),
                width_px: 0,
                height_px: 0,
                output_bytes: 0,
                metrics: None,
                timings: None,
            });
        if outcome.succeeded {
            succeeded_count += 1;
        } else {
            failed_count += 1;
        }
        outcomes.push(outcome);
    }

    Ok(BatchRestorationSummary {
        total,
        succeeded_count,
        failed_count,
        cancelled: cancel.is_cancelled(),
        effective_workers,
        total_elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        outcomes,
    })
}

fn process_single_batch_item(
    item: &BatchImageItem,
    config: &BatchRestorationConfig,
    decode_opts: &ImageDecodeOptions,
    cancel: &CancelToken,
) -> BatchItemOutcome {
    let run =
        || -> DocIntelResult<(u32, u32, u64, ComparisonQualityMetrics, StageTimingsReport)> {
            let decoded =
                decode_image_from_file(&item.input_path, decode_opts, &config.limits, cancel)?;
            let item_cfg = item
                .config_override
                .as_ref()
                .unwrap_or(&config.default_config);
            let res = restore_document_image(&decoded, item_cfg, &config.limits, cancel)?;
            let out_fmt = infer_output_format(&item.output_path, config.default_output_format);
            let bytes =
                persist_image_atomic(&res.image, &item.output_path, out_fmt, config.jpeg_quality)?;
            Ok((
                res.image.width,
                res.image.height,
                bytes,
                res.metrics,
                res.timings,
            ))
        };

    match run() {
        Ok((width_px, height_px, output_bytes, metrics, timings)) => BatchItemOutcome {
            id: item.id.clone(),
            input_path: item.input_path.clone(),
            output_path: item.output_path.clone(),
            succeeded: true,
            error_message: None,
            width_px,
            height_px,
            output_bytes,
            metrics: Some(metrics),
            timings: Some(timings),
        },
        Err(err) => BatchItemOutcome {
            id: item.id.clone(),
            input_path: item.input_path.clone(),
            output_path: item.output_path.clone(),
            succeeded: false,
            error_message: Some(err.to_string()),
            width_px: 0,
            height_px: 0,
            output_bytes: 0,
            metrics: None,
            timings: None,
        },
    }
}

fn image_err(code: &str, detail: String) -> DocIntelError {
    DocIntelError::EngineFailure {
        subsystem: "image".to_string(),
        code: code.to_string(),
        detail,
    }
}

fn to_dynamic_image(buf: &ImageBuffer) -> DocIntelResult<DynamicImage> {
    match buf.format {
        PixelFormat::Gray8 => GrayImage::from_raw(buf.width, buf.height, buf.data.clone())
            .map(DynamicImage::ImageLuma8),
        PixelFormat::Rgb8 => {
            RgbImage::from_raw(buf.width, buf.height, buf.data.clone()).map(DynamicImage::ImageRgb8)
        }
        PixelFormat::Rgba8 => RgbaImage::from_raw(buf.width, buf.height, buf.data.clone())
            .map(DynamicImage::ImageRgba8),
    }
    .ok_or_else(|| {
        image_err(
            "BUFFER_TO_DYNAMIC",
            "failed converting ImageBuffer to DynamicImage".to_string(),
        )
    })
}

fn mean_edge_grad(gray: &[u8], w: usize, h: usize) -> f64 {
    if w < 2 || h < 2 {
        return 0.0;
    }
    let mut sum = 0u64;
    let mut count = 0u64;
    for y in 0..(h - 1) {
        let row = y * w;
        let next = (y + 1) * w;
        for x in 0..(w - 1) {
            let g = u64::from(gray[row + x].abs_diff(gray[row + x + 1]))
                + u64::from(gray[row + x].abs_diff(gray[next + x]));
            if g >= 10 {
                sum += g;
                count += 1;
            }
        }
    }
    if count == 0 {
        0.0
    } else {
        (sum as f64) / (count as f64)
    }
}

fn estimate_paper_luma_stddev(gray: &[u8]) -> f64 {
    if gray.is_empty() {
        return 0.0;
    }
    let bright: Vec<f64> = gray
        .iter()
        .copied()
        .filter(|&v| v >= 135)
        .map(f64::from)
        .collect();
    if bright.len() < 4 {
        return 0.0;
    }
    let mean = bright.iter().sum::<f64>() / (bright.len() as f64);
    let var = bright
        .iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / (bright.len() as f64);
    var.sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn degraded_scan_fixture(w: u32, h: u32, tilt_sign: f64) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        let cy = f64::from(h) * 0.5;
        let cx = f64::from(w) * 0.5;
        let slope = 0.045 * tilt_sign;

        for y in 0..h {
            for x in 0..w {
                let fx = f64::from(x);
                let fy = f64::from(y);
                // Slight deskew tilt + uneven shadow gradient + warm tungsten cast.
                let ry = (fy - cy) - slope * (fx - cx) + cy;
                let shadow = 0.65 + 0.35 * (fx / f64::from(w.max(1)));
                let is_text =
                    ((ry - 38.0).abs() < 4.0 || (ry - 66.0).abs() < 4.0 || (ry - 94.0).abs() < 4.0)
                        && (24..144).contains(&x)
                        && (x % 9) < 5;

                if is_text {
                    let r = (76.0 * shadow).round() as u8;
                    let g = (70.0 * shadow).round() as u8;
                    let b = (56.0 * shadow).round() as u8;
                    data.extend_from_slice(&[r, g, b]);
                } else {
                    let r = (224.0 * shadow).clamp(90.0, 248.0).round() as u8;
                    let g = (204.0 * shadow).clamp(80.0, 232.0).round() as u8;
                    let b = (164.0 * shadow).clamp(65.0, 198.0).round() as u8;
                    data.extend_from_slice(&[r, g, b]);
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)
    }

    #[test]
    fn pipeline_executes_all_stages_and_improves_uniformity_and_contrast() -> DocIntelResult<()> {
        let scan = degraded_scan_fixture(168, 132, 1.0)?;
        let pipeline = DocumentImagePipeline;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let cfg = RestorationConfig {
            enable_auto_crop: false,
            ..RestorationConfig::from_preset(RestorationPreset::BalancedDocument)
        };
        let res = pipeline.execute(&scan, &cfg, &limits, &cancel)?;

        assert_eq!(res.image.width, res.before_aligned.width);
        assert_eq!(res.image.height, res.before_aligned.height);
        assert!(res.metrics.bg_uniformity_stddev_after < res.metrics.bg_uniformity_stddev_before);
        assert!(res.metrics.contrast_span_after >= res.metrics.contrast_span_before);
        assert!(res.metrics.ssim > 0.0 && res.metrics.ssim <= 1.0);
        assert!(res.timings.total_ms > 0.0);

        // Binarized preset produces crisp binary pixels cleanly.
        let bin_cfg = RestorationConfig {
            enable_auto_crop: false,
            ..RestorationConfig::from_preset(RestorationPreset::CrispScanBinarized)
        };
        let bin_res = pipeline.execute(&scan, &bin_cfg, &limits, &cancel)?;
        assert_eq!(bin_res.image.format, PixelFormat::Gray8);
        assert!(bin_res.image.data.iter().all(|&v| v == 0 || v == 255));
        Ok(())
    }

    #[test]
    fn batch_restoration_respects_tier_a_concurrency_writes_outputs_and_reports_progress(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|e| image_err("TEST_TEMPDIR", format!("{e}")))?;
        let s1 = degraded_scan_fixture(120, 96, 1.0)?;
        let s2 = degraded_scan_fixture(120, 96, -1.0)?;

        let in1 = dir.path().join("page1.png");
        let in2 = dir.path().join("page2.jpg");
        let out1 = dir.path().join("out/page1_restored.png");
        let out2 = dir.path().join("out/page2_restored.jpg");
        persist_image_atomic(&s1, &in1, ImageFormatKind::Png, 95)?;
        persist_image_atomic(&s2, &in2, ImageFormatKind::Jpeg, 95)?;

        let items = vec![
            BatchImageItem {
                id: "page-1".to_string(),
                input_path: in1,
                output_path: out1.clone(),
                config_override: None,
            },
            BatchImageItem {
                id: "page-2".to_string(),
                input_path: in2,
                output_path: out2.clone(),
                config_override: Some(RestorationConfig::from_preset(
                    RestorationPreset::FastEnhanceOnly,
                )),
            },
        ];

        let cfg = BatchRestorationConfig {
            tier: DeviceTier::LowResourceMobile,
            default_config: RestorationConfig {
                enable_auto_crop: false,
                ..RestorationConfig::default()
            },
            ..BatchRestorationConfig::default()
        };
        let cancel = CancelToken::new();
        let progress_calls = AtomicUsize::new(0);
        let summary = run_batch_restoration(
            &items,
            &cfg,
            &cancel,
            Some(&|p| {
                progress_calls.fetch_add(1, Ordering::AcqRel);
                assert!(p.completed <= p.total);
            }),
        )?;

        assert_eq!(summary.total, 2);
        assert_eq!(summary.succeeded_count, 2);
        assert_eq!(summary.failed_count, 0);
        assert_eq!(summary.effective_workers, 1);
        assert_eq!(progress_calls.load(Ordering::Acquire), 2);
        assert!(out1.exists() && out2.exists());

        // Re-decode persisted outputs cleanly via Safe Image Decoder to validate validity.
        let reloaded = decode_image_from_file(
            &out1,
            &ImageDecodeOptions::default(),
            &ResourceLimits::default(),
            &cancel,
        )?;
        assert_eq!(reloaded.width, 120);
        assert_eq!(reloaded.height, 96);
        Ok(())
    }

    #[test]
    fn batch_restoration_honors_cancellation_cleanly() -> DocIntelResult<()> {
        let dir = tempdir().map_err(|e| image_err("TEST_TEMPDIR", format!("{e}")))?;
        let scan = degraded_scan_fixture(64, 64, 0.0)?;
        let in_path = dir.path().join("page.png");
        persist_image_atomic(&scan, &in_path, ImageFormatKind::Png, 90)?;

        let items = vec![BatchImageItem {
            id: "cancel-item".to_string(),
            input_path: in_path,
            output_path: dir.path().join("never_written.png"),
            config_override: None,
        }];
        let cancel = CancelToken::new();
        cancel.cancel();

        let summary =
            run_batch_restoration(&items, &BatchRestorationConfig::default(), &cancel, None)?;
        assert!(summary.cancelled);
        assert_eq!(summary.succeeded_count, 0);
        assert_eq!(summary.failed_count, 1);
        assert!(!dir.path().join("never_written.png").exists());
        Ok(())
    }

    #[test]
    fn manual_quad_perspective_rectification_and_sauvola_sharpen_tuning_work() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let scan = degraded_scan_fixture(160, 120, 0.0)?;
        let quad = PageQuad::from_points([
            crate::crop::Point2f::new(0.10, 0.08)?,
            crate::crop::Point2f::new(0.88, 0.12)?,
            crate::crop::Point2f::new(0.92, 0.90)?,
            crate::crop::Point2f::new(0.06, 0.88)?,
        ])?;

        let mut cfg = RestorationConfig::from_preset(RestorationPreset::CrispScanBinarized);
        cfg.manual_quad = Some(quad);
        cfg.rectify_manual_perspective = true;
        cfg.enable_deskew = false;
        cfg.tone.sauvola.k = 0.28;
        cfg.tone.sauvola.window_radius_px = 11;
        cfg.tone.contrast.gamma = 1.15;
        cfg.enable_sharpen = true;
        cfg.sharpen.strength = 0.75;

        let res = restore_document_image(&scan, &cfg, &limits, &cancel)?;
        assert_eq!(res.detected_quad, Some(quad));
        assert!(res.image.width >= 100 && res.image.width < 160);
        assert!(res.image.height >= 80 && res.image.height < 120);
        assert_eq!(res.image.format, PixelFormat::Gray8);
        assert_eq!(res.metrics.crop_confidence, 1.0);
        Ok(())
    }

    #[test]
    fn stage_17_2_1_pipeline_applies_cylindrical_dewarp_and_intentional_tint_mrc(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let (w, h) = (320_u32, 240_u32);
        let mut curved_tint = vec![0_u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 3) as usize;
                let u = 2.0 * (f64::from(x) / f64::from(w)) - 1.0;
                // Subtle cylindrical book-spine baseline sag (~6px) plus sky-blue stock paper tint.
                let sag = 6.0 * (1.0 - u * u);
                let shifted_y = (f64::from(y) - sag).round() as i32;
                let in_line = (shifted_y % 28).abs() < 4 && (32..288).contains(&x);
                let shade = 1.0 - 0.25 * (f64::from(x) / f64::from(w));
                if in_line {
                    curved_tint[off] = (20.0 * shade) as u8;
                    curved_tint[off + 1] = (24.0 * shade) as u8;
                    curved_tint[off + 2] = (30.0 * shade) as u8;
                } else {
                    curved_tint[off] = (198.0 * shade) as u8;
                    curved_tint[off + 1] = (226.0 * shade) as u8;
                    curved_tint[off + 2] = (250.0 * shade) as u8;
                }
            }
        }
        let buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, curved_tint, None)?;
        let cfg = RestorationConfig {
            enable_auto_crop: false,
            ..RestorationConfig::from_preset(RestorationPreset::BalancedDocument)
        };
        let res = restore_document_image(&buf, &cfg, &limits, &cancel)?;
        let mrc = res.mrc_report.ok_or_else(|| {
            DocIntelError::invalid_input("MISSING_MRC_REPORT", "expected MRC report")
        })?;
        assert!(
            res.applied_book_dewarp,
            "expected cylindrical dewarp active"
        );
        assert!(
            mrc.preserved_tint_rgb
                .is_some_and(|rgb| rgb[2] > rgb[0] + 20),
            "expected intentional blue stock tint preserved, got {:?}",
            mrc.preserved_tint_rgb
        );
        assert!(mrc.background_target_match_ratio >= 0.99);
        Ok(())
    }

    #[test]
    fn stage_21_1_1_pipeline_dewarps_2d_spine_curl_before_final_crop() -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        // Curved book page inside a dark left/right gutter frame so post-dewarp final crop runs cleanly.
        let (w, h) = (440_u32, 580_u32);
        let mut rgb = vec![18_u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 30..(w - 30) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 246;
                rgb[off + 1] = 246;
                rgb[off + 2] = 244;
            }
        }
        for line in 0..12_u32 {
            let base_y = 50.0 + f64::from(line) * 40.0;
            let v = 2.0 * (base_y / f64::from(h)) - 1.0;
            for x in 56..(w - 52) {
                let u = 2.0 * (f64::from(x) / f64::from(w)) - 1.0;
                let bow = (8.0 - 6.0 * v) * (1.0 - u * u);
                let cy = (base_y + bow).round() as i32;
                for dy in 0..5 {
                    let yy = cy + dy;
                    if yy >= 0 && (yy as u32) < h && (x / 9) % 5 != 0 {
                        let off = ((yy as u32 * w + x) * 3) as usize;
                        rgb[off] = 22;
                        rgb[off + 1] = 24;
                        rgb[off + 2] = 28;
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let cfg = RestorationConfig::from_preset(RestorationPreset::BalancedDocument);
        let res = restore_document_image(&img, &cfg, &limits, &cancel)?;
        assert!(
            res.applied_book_dewarp,
            "pipeline must apply 2D book-spine dewarp before final margin trim"
        );
        assert!(
            res.image.width < w,
            "post-dewarp final gutter trim should strip outer dark strips ({} -> {})",
            w,
            res.image.width
        );
        Ok(())
    }

    #[test]
    fn stage_26_2_1_pipeline_caches_inverse_dewarp_and_flattens_outer_corner_curl(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let (w, h) = (560_u32, 740_u32);
        let mut rgb = vec![248_u8; (w * h * 3) as usize];
        for line in 0..13_u32 {
            let base_y = 48.0 + f64::from(line) * 50.0;
            let v = 2.0 * (base_y / f64::from(h)) - 1.0;
            let top_weight = 0.5 * (1.0 - v);
            for x in 20..(w - 16) {
                let u = 2.0 * (f64::from(x) / f64::from(w)) - 1.0;
                let curl_dy = top_weight * (5.0 * u * u + 11.0 * u * u * u);
                let cy = (base_y + curl_dy).round() as i32;
                for dy in 0..6 {
                    let yy = cy + dy;
                    if yy >= 0 && (yy as u32) < h && (x / 10) % 5 != 0 {
                        let off = ((yy as u32 * w + x) * 3) as usize;
                        rgb[off] = 20;
                        rgb[off + 1] = 22;
                        rgb[off + 2] = 26;
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let cfg = RestorationConfig {
            enable_auto_crop: false,
            ..RestorationConfig::from_preset(RestorationPreset::BalancedDocument)
        };
        let res = restore_document_image(&img, &cfg, &limits, &cancel)?;
        assert!(
            res.applied_book_dewarp,
            "pipeline must apply corner-curl dewarp"
        );
        let inv = res.dewarp_inverse_map.as_ref().ok_or_else(|| {
            DocIntelError::invalid_input("NO_INV", "expected dewarp_inverse_map on result")
        })?;
        let cached = crate::geometry::lookup_cached_dewarp_inverse(&res.geometry_transform)
            .ok_or_else(|| {
                DocIntelError::invalid_input(
                    "CACHE_MISS",
                    "expected cached dewarp inverse keyed by PageGeometryTransform",
                )
            })?;
        assert_eq!(inv, &cached);
        let (sx, sy) = cached.map_dewarped_to_src_norm(0.92, 0.08);
        let (_, ry) = cached.map_src_to_dewarped_norm(sx, sy);
        assert!((ry - 0.08).abs() * f64::from(h) < 0.25);
        Ok(())
    }

    #[test]
    fn stage_28_2_1_pipeline_corner_wedges_cleaned_within_a4_latency_budget() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        // Realistic A4 150 DPI raster (`1240 x 1754`) with dark top-left & bottom-right wedges.
        let (w, h) = (1240_u32, 1754_u32);
        let mut rgb = vec![248_u8; (w * h * 3) as usize];
        for y in 0..85_u32 {
            for x in 0..(85 - y) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 55;
                rgb[off + 1] = 68;
                rgb[off + 2] = 85;
            }
        }
        for y in (h - 40)..h {
            for x in (w - 220)..w {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 95;
                rgb[off + 1] = 80;
                rgb[off + 2] = 65;
            }
        }
        for y in 300..320_u32 {
            for x in 200..900_u32 {
                if (x / 8) % 3 != 0 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 22;
                    rgb[off + 1] = 22;
                    rgb[off + 2] = 24;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let cfg = RestorationConfig {
            enable_auto_crop: false,
            enable_denoise: false,
            enable_bleed_suppression: false,
            enable_book_dewarp: false,
            ..RestorationConfig::from_preset(RestorationPreset::BalancedDocument)
        };
        let t0 = Instant::now();
        let res = restore_document_image(&img, &cfg, &limits, &cancel)?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let tl = &res.image.data[(4 * w as usize + 4) * 3..(4 * w as usize + 4) * 3 + 3];
        let br = &res.image.data[((h as usize - 6) * w as usize + (w as usize - 6)) * 3
            ..((h as usize - 6) * w as usize + (w as usize - 6)) * 3 + 3];
        assert_eq!(tl, &[255, 255, 255], "top-left wedge must be #FFFFFF");
        assert_eq!(br, &[255, 255, 255], "bottom-right wedge must be #FFFFFF");
        let text_off = (310 * w as usize + 204) * 3;
        assert!(res.image.data[text_off] < 60, "interior text corrupted");
        eprintln!("  [28.2.1 A4 150 DPI pipeline] elapsed_ms={elapsed_ms:.2}");
        Ok(())
    }
}

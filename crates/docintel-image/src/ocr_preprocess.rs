//! Coarse 90°/180°/270° orientation detection and photo-safe OCR preprocessing (`v1.2-1.2.1`).
//!
//! Ensures scanned pages fed into OCR benefit from deskew, denoise, shadow/background
//! normalization, contrast enhancement, and optional adaptive thresholding **without**
//! washing out or binarizing embedded photographs, logos, or colored diagrams.

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageGeometryTransform,
    ProjectiveMatrix3x3, ResourceLimits,
};

use crate::crop::{clean_outer_corner_wedges, PageDetectConfig};
use crate::denoise::{
    denoise_document_image, suppress_bleed_through, BleedSuppressionConfig, DenoiseConfig,
};
use crate::enhance::{
    apply_document_white_balance, binarize_sauvola, clean_white_tone_config, restore_document_tone,
    synthesize_clean_white_background, SauvolaConfig, WhiteBalanceConfig,
};
use crate::geometry::{
    auto_crop_and_flatten_page, compute_deskew_norm_matrices, deskew_image, dewarp_book_spine,
    AutoPageGeometryConfig, BookDewarpConfig, DeskewConfig,
};
use crate::illumination::{correct_uneven_illumination, ShadowRemovalConfig};
use crate::sharpen::{deblur_document_image, DeblurConfig};
use crate::types::{ImageBuffer, PixelFormat};

/// Clockwise 90-degree-multiple rotation applied to normalize sideways or inverted scans.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CoarseOrientation {
    /// Upright (`0°`).
    #[default]
    Deg0,
    /// Rotate `90°` clockwise to make upright.
    Deg90Cw,
    /// Rotate `180°` to make upright.
    Deg180,
    /// Rotate `270°` clockwise (`90°` CCW) to make upright.
    Deg270Cw,
}

impl CoarseOrientation {
    /// Rotation angle in clockwise degrees (`0`, `90`, `180`, `270`).
    #[must_use]
    pub const fn degrees_cw(self) -> u16 {
        match self {
            Self::Deg0 => 0,
            Self::Deg90Cw => 90,
            Self::Deg180 => 180,
            Self::Deg270Cw => 270,
        }
    }
}

/// Diagnostic result returned by [`estimate_coarse_orientation`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CoarseOrientationReport {
    /// Recommended clockwise rotation to normalize text lines horizontally.
    pub recommended_rotation: CoarseOrientation,
    /// Variance of row-wise ink projection (high when text lines are horizontal).
    pub horizontal_projection_variance: f32,
    /// Variance of column-wise ink projection (high when text lines are vertical / rotated 90°).
    pub vertical_projection_variance: f32,
    /// Confidence score in `0.0..=1.0`.
    pub confidence: f32,
}

/// Configurable OCR preprocessing pipeline options (`v1.2-1.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrPreprocessConfig {
    /// Detect sideways (`90°`/`270°`) text-line pages and rotate upright before OCR.
    pub auto_orient_90: bool,
    /// Apply fine projection-profile deskew (`±15°`).
    pub deskew: bool,
    /// Automatically detect and crop outer page borders (`2.1.2`).
    pub auto_crop_page: bool,
    /// Trim contiguous dark scanner margins and book-spine gutter shadows (`2.1.2`).
    pub remove_dark_margins: bool,
    /// Flatten keystone camera perspective when outer page quad is trapezoidal (`2.1.2`).
    pub rectify_perspective: bool,
    /// Gently dewarp cylindrical book-spine / page-curl baseline curvature (`6.2.1`).
    pub dewarp_book_spine: bool,
    /// Apply edge-preserving noise removal.
    pub denoise: bool,
    /// Suppress faint reverse-side duplex show-through toward paper white (`6.2.1`).
    pub suppress_bleed_through: bool,
    /// Normalize uneven paper background / illumination.
    pub normalize_background: bool,
    /// Remove directional shadows (uses morphological illumination normalization).
    pub remove_shadows: bool,
    /// Apply non-hallucinatory edge-variance-gated optical deblurring (`6.2.1`).
    pub deblur: bool,
    /// Stretch document contrast & white-balance text regions.
    pub enhance_contrast: bool,
    /// Synthesize clean `#FFFFFF` paper background via Sauvola gating while keeping ink anti-aliased (`2.2.1`).
    pub whiten_background: bool,
    /// Apply Sauvola local adaptive thresholding (best for degraded B&W / Tesseract; off by default for neural OCR).
    pub adaptive_threshold: bool,
    /// Detect saturated color photographs / diagrams and preserve their original RGB pixels untouched.
    pub preserve_color_regions: bool,
}

impl Default for OcrPreprocessConfig {
    fn default() -> Self {
        Self {
            auto_orient_90: true,
            deskew: true,
            auto_crop_page: true,
            remove_dark_margins: true,
            rectify_perspective: true,
            dewarp_book_spine: true,
            denoise: true,
            suppress_bleed_through: true,
            normalize_background: true,
            remove_shadows: true,
            deblur: true,
            enhance_contrast: true,
            whiten_background: true,
            adaptive_threshold: false,
            preserve_color_regions: true,
        }
    }
}

impl OcrPreprocessConfig {
    /// Geometry-and-orientation default stage (`2.1.1`–`2.1.2`): auto `0°/90°/180°/270°` coarse
    /// orientation, fine projection deskew, book-spine dewarp, and auto page-border crop /
    /// dark-gutter removal / perspective flattening (with clean-page fallback), while deferring
    /// illumination and clean-white `#FFFFFF` synthesis.
    #[must_use]
    pub const fn geometry_and_orientation_defaults() -> Self {
        Self {
            auto_orient_90: true,
            deskew: true,
            auto_crop_page: true,
            remove_dark_margins: true,
            rectify_perspective: true,
            dewarp_book_spine: true,
            denoise: false,
            suppress_bleed_through: false,
            normalize_background: false,
            remove_shadows: false,
            deblur: false,
            enhance_contrast: false,
            whiten_background: false,
            adaptive_threshold: false,
            preserve_color_regions: true,
        }
    }

    /// Full geometry + book-spine dewarp + illumination + bleed suppression + deblur +
    /// clean-white `#FFFFFF` OCR restoration defaults (`2.2.1` + `6.2.1`):
    /// preserves sharp typography and faint thin diagram arcs while lifting warm cast,
    /// cast shadows, and reverse-page show-through toward `#FFFFFF`.
    #[must_use]
    pub const fn restoration_defaults() -> Self {
        Self {
            auto_orient_90: true,
            deskew: true,
            auto_crop_page: true,
            remove_dark_margins: true,
            rectify_perspective: true,
            dewarp_book_spine: true,
            denoise: false,
            suppress_bleed_through: true,
            normalize_background: true,
            remove_shadows: true,
            deblur: true,
            enhance_contrast: true,
            whiten_background: true,
            adaptive_threshold: false,
            preserve_color_regions: true,
        }
    }
}

/// Maps a normalized `[0.0..=1.0]` bounding box from preprocessed (cropped + rotated)
/// coordinates back into the original uncropped, unrotated source page coordinates (`2.1.2`).
pub fn map_normalized_bbox_from_crop_and_rotation(
    bbox: NormalizedBBox,
    crop_bounds: Option<NormalizedBBox>,
    rotation: CoarseOrientation,
) -> DocIntelResult<NormalizedBBox> {
    let uncropped = match crop_bounds {
        None => bbox,
        Some(crop) => {
            let cw = crop.width();
            let ch = crop.height();
            let x0 = (crop.x0 + bbox.x0 * cw).clamp(0.0, 0.9999);
            let y0 = (crop.y0 + bbox.y0 * ch).clamp(0.0, 0.9999);
            let x1 = (crop.x0 + bbox.x1 * cw).clamp((x0 + 1e-4).min(1.0), 1.0);
            let y1 = (crop.y0 + bbox.y1 * ch).clamp((y0 + 1e-4).min(1.0), 1.0);
            NormalizedBBox::new(x0, y0, x1, y1)?
        }
    };
    map_normalized_bbox_from_rotated(uncropped, rotation)
}

/// Maps a normalized `[0.0..=1.0]` bounding box produced on an image rotated by `rotation` back
/// into the original unrotated image coordinate frame (`2.1.1`).
pub fn map_normalized_bbox_from_rotated(
    bbox: NormalizedBBox,
    rotation: CoarseOrientation,
) -> DocIntelResult<NormalizedBBox> {
    let (x0, y0, x1, y1) = match rotation {
        CoarseOrientation::Deg0 => return Ok(bbox),
        CoarseOrientation::Deg90Cw => (bbox.y0, 1.0 - bbox.x1, bbox.y1, 1.0 - bbox.x0),
        CoarseOrientation::Deg180 => (1.0 - bbox.x1, 1.0 - bbox.y1, 1.0 - bbox.x0, 1.0 - bbox.y0),
        CoarseOrientation::Deg270Cw => (1.0 - bbox.y1, bbox.x0, 1.0 - bbox.y0, bbox.x1),
    };
    let cx0 = x0.clamp(0.0, 0.9999);
    let cy0 = y0.clamp(0.0, 0.9999);
    let cx1 = x1.clamp((cx0 + 1e-4).min(1.0), 1.0);
    let cy1 = y1.clamp((cy0 + 1e-4).min(1.0), 1.0);
    NormalizedBBox::new(cx0, cy0, cx1, cy1)
}

/// Block-level mask identifying photographic or colorful diagram regions to preserve.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorRegionMask {
    /// Tile edge length in pixels.
    pub tile_size: u32,
    /// Number of tile columns.
    pub cols: usize,
    /// Number of tile rows.
    pub rows: usize,
    /// Row-major boolean flags (`true` = color/photo tile preserved from destructive binarization).
    pub is_color_tile: Vec<bool>,
    /// Fraction of page tiles classified as color/photo (`0.0..=1.0`).
    pub color_region_ratio: f32,
}

/// Dual-stream geometry-aligned preprocessing output (`10.2.1`):
///
/// - **Stream A (`stream_a_visual`):** shadow-flattened RGB image preserving faint 1px gray
///   diagram arcs, charts, tables, signatures, and embedded color photographs intact.
/// - **Stream B (`stream_b_ocr`):** bleed-suppressed, deblurred, contrast-restored `#FFFFFF` /
///   Sauvola text image optimized strictly for OCR recognition (callers should `drop` immediately
///   after OCR inference to keep RSS minimal).
#[derive(Debug, Clone)]
pub struct DualStreamPreprocessResult {
    /// Stream A: shadow-flattened visual/layout RGB8 image with faint lines & photos intact.
    pub stream_a_visual: ImageBuffer,
    /// Stream B: sharpened / `#FFFFFF` or Sauvola OCR text RGB8 image (same aligned dimensions).
    pub stream_b_ocr: ImageBuffer,
    /// Complete reversible coordinate mapping shared identically by Stream A and Stream B (`10.1.1`).
    pub geometry_transform: PageGeometryTransform,
    /// Coarse `0°`/`90°`/`180°`/`270°` rotation applied.
    pub applied_coarse_rotation: CoarseOrientation,
    /// Fine deskew angle applied in degrees.
    pub applied_deskew_deg: f32,
    /// Crop/flatten normalized bounds inside the post-rotation canvas (`None` on clean-page fallback).
    pub applied_crop_bounds: Option<NormalizedBBox>,
    /// `true` if projective keystone flattening was applied (`2.1.2`).
    pub applied_perspective_rectification: bool,
    /// `true` if dark outer margin or book-spine gutter strips were trimmed (`2.1.2`).
    pub applied_gutter_trim: bool,
    /// `true` if cylindrical book-spine / page-curl dewarping was applied (`6.2.1`).
    pub applied_book_dewarp: bool,
    /// Number of duplex show-through bleed pixels suppressed (`6.2.1`).
    pub bleed_pixels_suppressed: usize,
    /// Number of edge-gated pixels sharpened by optical deblurring (`6.2.1`).
    pub deblurred_pixels: usize,
    /// Fraction of pixels synthesized to crisp `#FFFFFF` paper (`0.0..=1.0`).
    pub synthesized_white_bg_ratio: f64,
    /// Fraction of image tiles preserved as color/photo regions (`0.0..=1.0`).
    pub preserved_color_region_ratio: f32,
    /// Stages executed in order.
    pub stages_executed: Vec<&'static str>,
}

impl DualStreamPreprocessResult {
    /// Converts dual-stream output into legacy [`OcrPreprocessResult`], dropping `stream_a_visual`
    /// to release RAM while keeping Stream B (`image`) and shared geometry transform.
    #[must_use]
    pub fn into_ocr_result(self) -> OcrPreprocessResult {
        drop(self.stream_a_visual);
        OcrPreprocessResult {
            image: self.stream_b_ocr,
            geometry_transform: self.geometry_transform,
            applied_coarse_rotation: self.applied_coarse_rotation,
            applied_deskew_deg: self.applied_deskew_deg,
            applied_crop_bounds: self.applied_crop_bounds,
            applied_perspective_rectification: self.applied_perspective_rectification,
            applied_gutter_trim: self.applied_gutter_trim,
            applied_book_dewarp: self.applied_book_dewarp,
            bleed_pixels_suppressed: self.bleed_pixels_suppressed,
            deblurred_pixels: self.deblurred_pixels,
            synthesized_white_bg_ratio: self.synthesized_white_bg_ratio,
            preserved_color_region_ratio: self.preserved_color_region_ratio,
            stages_executed: self.stages_executed,
        }
    }
}

/// Output of [`preprocess_for_ocr`] with applied transforms and telemetry.
#[derive(Debug, Clone)]
pub struct OcrPreprocessResult {
    /// Preprocessed RGB8 image ready for OCR detection & recognition.
    pub image: ImageBuffer,
    /// Complete reversible coordinate mapping across `source <-> post_deskew_pre_crop <-> cropped` (`10.1.1`).
    pub geometry_transform: PageGeometryTransform,
    /// Coarse `0°`/`90°`/`180°`/`270°` rotation applied.
    pub applied_coarse_rotation: CoarseOrientation,
    /// Fine deskew angle applied in degrees.
    pub applied_deskew_deg: f32,
    /// Crop/flatten normalized bounds inside the post-rotation canvas (`None` on clean-page fallback).
    pub applied_crop_bounds: Option<NormalizedBBox>,
    /// `true` if projective keystone flattening was applied (`2.1.2`).
    pub applied_perspective_rectification: bool,
    /// `true` if dark outer margin or book-spine gutter strips were trimmed (`2.1.2`).
    pub applied_gutter_trim: bool,
    /// `true` if cylindrical book-spine / page-curl dewarping was applied (`6.2.1`).
    pub applied_book_dewarp: bool,
    /// Number of duplex show-through bleed pixels suppressed (`6.2.1`).
    pub bleed_pixels_suppressed: usize,
    /// Number of edge-gated pixels sharpened by optical deblurring (`6.2.1`).
    pub deblurred_pixels: usize,
    /// Fraction of pixels synthesized to crisp `#FFFFFF` paper (`0.0..=1.0`).
    pub synthesized_white_bg_ratio: f64,
    /// Fraction of image tiles preserved as color/photo regions (`0.0..=1.0`).
    pub preserved_color_region_ratio: f32,
    /// Stages executed in order.
    pub stages_executed: Vec<&'static str>,
}

/// Rotates an [`ImageBuffer`] losslessly by an exact multiple of 90° clockwise.
pub fn rotate_image_coarse(
    img: &ImageBuffer,
    rotation: CoarseOrientation,
) -> DocIntelResult<ImageBuffer> {
    if rotation == CoarseOrientation::Deg0 {
        return Ok(img.clone());
    }
    let ch = img.format.channels();
    let w = img.width as usize;
    let h = img.height as usize;

    match rotation {
        CoarseOrientation::Deg0 => Ok(img.clone()),
        CoarseOrientation::Deg90Cw => {
            let new_w = h;
            let mut out = vec![0u8; img.data.len()];
            for y in 0..h {
                for x in 0..w {
                    let nx = h - 1 - y;
                    let ny = x;
                    let src = (y * w + x) * ch;
                    let dst = (ny * new_w + nx) * ch;
                    out[dst..dst + ch].copy_from_slice(&img.data[src..src + ch]);
                }
            }
            ImageBuffer::new(img.height, img.width, img.format, out, img.header.clone())
        }
        CoarseOrientation::Deg180 => {
            let mut out = vec![0u8; img.data.len()];
            for y in 0..h {
                for x in 0..w {
                    let nx = w - 1 - x;
                    let ny = h - 1 - y;
                    let src = (y * w + x) * ch;
                    let dst = (ny * w + nx) * ch;
                    out[dst..dst + ch].copy_from_slice(&img.data[src..src + ch]);
                }
            }
            ImageBuffer::new(img.width, img.height, img.format, out, img.header.clone())
        }
        CoarseOrientation::Deg270Cw => {
            let new_w = h;
            let mut out = vec![0u8; img.data.len()];
            for y in 0..h {
                for x in 0..w {
                    let nx = y;
                    let ny = w - 1 - x;
                    let src = (y * w + x) * ch;
                    let dst = (ny * new_w + nx) * ch;
                    out[dst..dst + ch].copy_from_slice(&img.data[src..src + ch]);
                }
            }
            ImageBuffer::new(img.height, img.width, img.format, out, img.header.clone())
        }
    }
}

/// Estimates whether a document image is upright or rotated sideways (`90°`/`270°`) using
/// downsampled horizontal vs. vertical ink-density projection variance.
pub fn estimate_coarse_orientation(img: &ImageBuffer) -> CoarseOrientationReport {
    let gray = img.to_gray8();
    let w = img.width as usize;
    let h = img.height as usize;
    if w < 16 || h < 16 {
        return CoarseOrientationReport {
            recommended_rotation: CoarseOrientation::Deg0,
            horizontal_projection_variance: 0.0,
            vertical_projection_variance: 0.0,
            confidence: 0.0,
        };
    }

    // Stride-downsample to <= 640px max edge for < 5ms execution on 12 MP scans.
    let step = ((w.max(h) as f32) / 640.0).ceil().max(1.0) as usize;
    // Sample interior [8%..92%] frame so camera/scanner outer dark borders & book spine gutters
    // never spike column-projection variance and falsely trigger 90°/270° page rotation.
    let x_lo = (w * 8 / 100).min(w.saturating_sub(4));
    let x_hi = (w * 92 / 100).max(x_lo + 4).min(w);
    let y_lo = (h * 8 / 100).min(h.saturating_sub(4));
    let y_hi = (h * 92 / 100).max(y_lo + 4).min(h);
    let sw = ((x_hi - x_lo).div_ceil(step)).max(1);
    let sh = ((y_hi - y_lo).div_ceil(step)).max(1);

    // Compute interior adaptive ink threshold (`mean - 24`, clamped cleanly).
    let mut sum = 0.0f64;
    let mut count = 0usize;
    for y in (y_lo..y_hi).step_by(step) {
        for x in (x_lo..x_hi).step_by(step) {
            sum += f64::from(gray[y * w + x]);
            count += 1;
        }
    }
    let mean = if count > 0 {
        sum / (count as f64)
    } else {
        128.0
    };
    let ink_thresh = (mean - 24.0).clamp(40.0, 210.0) as u8;

    let mut row_ink = vec![0.0f32; sh];
    let mut col_ink = vec![0.0f32; sw];
    let mut left_ink = 0.0f32;
    let mut right_ink = 0.0f32;

    for (sy, y) in (y_lo..y_hi).step_by(step).enumerate() {
        for (sx, x) in (x_lo..x_hi).step_by(step).enumerate() {
            if sy < sh && sx < sw && gray[y * w + x] < ink_thresh {
                row_ink[sy] += 1.0;
                col_ink[sx] += 1.0;
                if sx * 2 < sw {
                    left_ink += 1.0;
                } else {
                    right_ink += 1.0;
                }
            }
        }
    }

    // Normalize by orthogonal dimension so aspect ratio doesn't bias variance.
    let inv_sw = 1.0 / (sw.max(1) as f32);
    let inv_sh = 1.0 / (sh.max(1) as f32);
    for v in &mut row_ink {
        *v *= inv_sw;
    }
    for v in &mut col_ink {
        *v *= inv_sh;
    }

    let horiz_var = slice_variance(&row_ink);
    let vert_var = slice_variance(&col_ink);

    // Only recommend 90°/270° rotation when vertical text-line periodicity strongly dominates AND
    // multiple distinct vertical text bands exist without competing horizontal text line bands.
    const MIN_SIGNAL_VAR: f32 = 1e-4;
    const SIDEWAYS_RATIO_THRESHOLD: f32 = 1.85;
    let vert_bands = count_projection_bands(&col_ink);
    let horiz_bands = count_projection_bands(&row_ink);

    if vert_var > MIN_SIGNAL_VAR
        && vert_var > horiz_var * SIDEWAYS_RATIO_THRESHOLD
        && vert_bands >= 4
        && (horiz_bands <= 4 || vert_var > horiz_var * 2.6)
    {
        let ratio = vert_var / horiz_var.max(1e-6);
        let confidence = ((ratio - 1.0) / 3.0).clamp(0.5, 0.99);
        // Header / title blocks tend to sit closer to the top of the visual page:
        // if more ink sits on the right half, rotating 270° CW brings right -> top;
        // otherwise rotating 90° CW brings left -> top.
        let recommended_rotation = if right_ink > left_ink * 1.08 {
            CoarseOrientation::Deg270Cw
        } else {
            CoarseOrientation::Deg90Cw
        };
        CoarseOrientationReport {
            recommended_rotation,
            horizontal_projection_variance: horiz_var,
            vertical_projection_variance: vert_var,
            confidence,
        }
    } else {
        let confidence = if horiz_var > MIN_SIGNAL_VAR {
            let ratio = horiz_var / vert_var.max(1e-6);
            ((ratio - 1.0) / 3.0).clamp(0.5, 0.99)
        } else {
            0.0
        };
        CoarseOrientationReport {
            recommended_rotation: CoarseOrientation::Deg0,
            horizontal_projection_variance: horiz_var,
            vertical_projection_variance: vert_var,
            confidence,
        }
    }
}

fn slice_variance(vals: &[f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    let mean = vals.iter().sum::<f32>() / (vals.len() as f32);
    vals.iter()
        .map(|&v| {
            let d = v - mean;
            d * d
        })
        .sum::<f32>()
        / (vals.len() as f32)
}

fn count_projection_bands(vals: &[f32]) -> usize {
    let peak = vals.iter().copied().fold(0.0f32, f32::max);
    if peak <= 1e-4 {
        return 0;
    }
    let thresh = peak * 0.15;
    let max_bridge_gap = (vals.len() / 64).max(4);
    let mut bands = 0usize;
    let mut in_band = false;
    let mut gap = 0usize;
    for &v in vals {
        if v >= thresh {
            if !in_band {
                bands += 1;
                in_band = true;
            }
            gap = 0;
        } else if in_band {
            gap += 1;
            if gap > max_bridge_gap {
                in_band = false;
            }
        }
    }
    bands
}

/// Detects photographic, logo, and colored diagram tiles using chroma spread (`max(R,G,B) - min(R,G,B)`).
pub fn detect_color_photo_mask(img: &ImageBuffer, tile_size: u32) -> ColorRegionMask {
    let ts = tile_size.clamp(8, 64) as usize;
    let w = img.width as usize;
    let h = img.height as usize;
    let cols = w.div_ceil(ts).max(1);
    let rows = h.div_ceil(ts).max(1);

    if img.format == PixelFormat::Gray8 {
        return ColorRegionMask {
            tile_size: ts as u32,
            cols,
            rows,
            is_color_tile: vec![false; cols * rows],
            color_region_ratio: 0.0,
        };
    }

    let rgb = img.to_rgb8();
    let paper_gains = estimate_paper_wb_gains(&rgb);
    let mut raw_mask = vec![false; cols * rows];

    for tr in 0..rows {
        let y0 = tr * ts;
        let y1 = (y0 + ts).min(h);
        for tc in 0..cols {
            let x0 = tc * ts;
            let x1 = (x0 + ts).min(w);
            let mut colorful = 0usize;
            let mut total = 0usize;
            for y in y0..y1 {
                for x in x0..x1 {
                    let off = (y * w + x) * 3;
                    // Normalize away global warm/cool paper lighting tint so yellow/cream
                    // monochrome paper is never misclassified as an embedded color photo.
                    let r = (f32::from(rgb[off]) * paper_gains[0])
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let g = (f32::from(rgb[off + 1]) * paper_gains[1])
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let b = (f32::from(rgb[off + 2]) * paper_gains[2])
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let cmax = r.max(g).max(b);
                    let cmin = r.min(g).min(b);
                    if cmax.saturating_sub(cmin) >= 34 {
                        colorful += 1;
                    }
                    total += 1;
                }
            }
            if total > 0 && (colorful * 100) / total >= 18 {
                raw_mask[tr * cols + tc] = true;
            }
        }
    }

    // 1-tile morphological dilation protects anti-aliased photo edges cleanly.
    let mut dilated = raw_mask.clone();
    for tr in 0..rows {
        for tc in 0..cols {
            if !raw_mask[tr * cols + tc] {
                continue;
            }
            let r_lo = tr.saturating_sub(1);
            let r_hi = (tr + 1).min(rows - 1);
            let c_lo = tc.saturating_sub(1);
            let c_hi = (tc + 1).min(cols - 1);
            for nr in r_lo..=r_hi {
                for nc in c_lo..=c_hi {
                    dilated[nr * cols + nc] = true;
                }
            }
        }
    }

    let color_tiles = dilated.iter().filter(|&&b| b).count();
    let color_region_ratio = (color_tiles as f32) / (dilated.len().max(1) as f32);

    ColorRegionMask {
        tile_size: ts as u32,
        cols,
        rows,
        is_color_tile: dilated,
        color_region_ratio,
    }
}

fn estimate_paper_wb_gains(rgb: &[u8]) -> [f32; 3] {
    let total_px = rgb.len() / 3;
    if total_px == 0 {
        return [1.0, 1.0, 1.0];
    }
    let stride = (total_px / 8_192).max(1);
    let mut hist = [0_u32; 256];
    let mut sample_count = 0_u32;
    for px in rgb.chunks_exact(3).step_by(stride) {
        let luma = ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as usize;
        hist[luma.min(255)] += 1;
        sample_count += 1;
    }
    let cutoff = (sample_count * 75) / 100;
    let mut cum = 0_u32;
    let mut q75 = 180_u8;
    for (v, &c) in hist.iter().enumerate() {
        cum += c;
        if cum >= cutoff {
            q75 = v as u8;
            break;
        }
    }

    let mut sr = 0_u64;
    let mut sg = 0_u64;
    let mut sb = 0_u64;
    let mut cnt = 0_u64;
    for px in rgb.chunks_exact(3).step_by(stride) {
        let luma = ((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3) as u8;
        if luma >= q75 && luma >= 40 {
            sr += u64::from(px[0]);
            sg += u64::from(px[1]);
            sb += u64::from(px[2]);
            cnt += 1;
        }
    }
    if cnt == 0 {
        return [1.0, 1.0, 1.0];
    }
    let pr = (sr as f32 / cnt as f32).max(1.0);
    let pg = (sg as f32 / cnt as f32).max(1.0);
    let pb = (sb as f32 / cnt as f32).max(1.0);
    let neutral = (pr + pg + pb) / 3.0;
    [
        (neutral / pr).clamp(0.60, 1.65),
        (neutral / pg).clamp(0.60, 1.65),
        (neutral / pb).clamp(0.60, 1.65),
    ]
}

/// Restores aligned RGB color pixels from `ref_img` inside tiles marked by `mask`, leaving enhanced
/// `#FFFFFF` / ink pixels untouched everywhere outside color photo/diagram tiles (`2.2.1`).
pub(crate) fn apply_color_region_preservation(
    current: &ImageBuffer,
    ref_img: &ImageBuffer,
    mask: &ColorRegionMask,
    cancel: &CancelToken,
) -> DocIntelResult<Option<ImageBuffer>> {
    if mask.color_region_ratio <= 0.0
        || ref_img.width != current.width
        || ref_img.height != current.height
    {
        return Ok(None);
    }
    cancel.check("ocr_preprocess_preserve_color")?;
    let w = current.width as usize;
    let h = current.height as usize;
    let ts = mask.tile_size as usize;
    let mut merged = current.to_rgb8();
    let orig_rgb = ref_img.to_rgb8();

    for tr in 0..mask.rows {
        let y0 = tr * ts;
        let y1 = (y0 + ts).min(h);
        for tc in 0..mask.cols {
            if !mask.is_color_tile[tr * mask.cols + tc] {
                continue;
            }
            let x0 = tc * ts;
            let x1 = (x0 + ts).min(w);
            for y in y0..y1 {
                let row_start = (y * w + x0) * 3;
                let row_end = (y * w + x1) * 3;
                merged[row_start..row_end].copy_from_slice(&orig_rgb[row_start..row_end]);
            }
        }
    }

    let preserved = ImageBuffer::new(
        current.width,
        current.height,
        PixelFormat::Rgb8,
        merged,
        current.header.clone(),
    )?;
    Ok(Some(preserved))
}

/// Runs configurable, photo-safe OCR preprocessing returning both visual **Stream A** and
/// text-OCR **Stream B** sharing one aligned `PageGeometryTransform` coordinate frame (`10.2.1`).
pub fn preprocess_dual_stream(
    img: &ImageBuffer,
    config: &OcrPreprocessConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<DualStreamPreprocessResult> {
    cancel.check("ocr_preprocess_start")?;
    let mut stages_executed: Vec<&'static str> = Vec::new();

    // Normalize input to RGB8 so color preservation and all downstream stages share one layout.
    let mut current = ImageBuffer::new(
        img.width,
        img.height,
        PixelFormat::Rgb8,
        img.to_rgb8(),
        img.header.clone(),
    )?;

    // 1. Optional 90°/270° coarse orientation normalization.
    let source_w = img.width;
    let source_h = img.height;
    let mut applied_coarse_rotation = CoarseOrientation::Deg0;
    if config.auto_orient_90 {
        cancel.check("ocr_preprocess_orient")?;
        let report = estimate_coarse_orientation(&current);
        if report.recommended_rotation != CoarseOrientation::Deg0 {
            current = rotate_image_coarse(&current, report.recommended_rotation)?;
            applied_coarse_rotation = report.recommended_rotation;
        }
        stages_executed.push("coarse_orient");
    }

    // 2. Optional fine deskew (±15°). Track exact pixel-level post_deskew dimensions & angle.
    let mut applied_deskew_deg = 0.0f32;
    let mut applied_deskew_rotation_deg = 0.0f32;
    if config.deskew {
        cancel.check("ocr_preprocess_deskew")?;
        let deskewed = deskew_image(&current, &DeskewConfig::default(), limits, cancel)?;
        applied_deskew_deg = deskewed.estimate.skew_angle_deg;
        if deskewed.applied_rotation {
            applied_deskew_rotation_deg = deskewed.estimate.skew_angle_deg;
        }
        current = deskewed.image;
        stages_executed.push("deskew");
    }
    let post_deskew_w = current.width;
    let post_deskew_h = current.height;

    // 3. Optional auto page-border crop, dark-margin/book-gutter removal, & perspective flattening
    // (with clean-page fallback when borders are already tight white paper).
    let mut applied_crop_bounds = None;
    let mut applied_perspective_rectification = false;
    let mut applied_gutter_trim = false;
    let mut crop_to_post_deskew_norm = ProjectiveMatrix3x3::identity();
    let mut post_deskew_to_crop_norm = ProjectiveMatrix3x3::identity();
    if config.auto_crop_page || config.remove_dark_margins || config.rectify_perspective {
        cancel.check("ocr_preprocess_crop_flatten")?;
        let geom_cfg = AutoPageGeometryConfig {
            enable_border_crop: config.auto_crop_page,
            enable_gutter_removal: config.remove_dark_margins,
            enable_perspective_flattening: config.rectify_perspective,
            crop_detect: PageDetectConfig::default(),
            ..AutoPageGeometryConfig::default()
        };
        let geom = auto_crop_and_flatten_page(&current, &geom_cfg, limits, cancel)?;
        current = geom.image;
        applied_crop_bounds = geom.crop_bounds;
        applied_perspective_rectification = geom.applied_perspective;
        applied_gutter_trim = geom.applied_gutter_trim;
        crop_to_post_deskew_norm = geom.crop_to_input_norm;
        post_deskew_to_crop_norm = geom.input_to_crop_norm;
        if geom.applied_crop || geom.applied_perspective || geom.applied_gutter_trim {
            stages_executed.push("auto_crop_flatten");
        } else {
            stages_executed.push("crop_clean_fallback");
        }
    }
    let cropped_w = current.width;
    let cropped_h = current.height;

    // 4. Optional noise removal.
    if config.denoise {
        cancel.check("ocr_preprocess_denoise")?;
        let denoised = denoise_document_image(&current, &DenoiseConfig::default(), cancel)?;
        current = denoised.image;
        stages_executed.push("denoise");
    }

    // 5. Optional van Herk cast-shadow normalization + linear warm-tint white balance (`Stream A`).
    if config.normalize_background || config.remove_shadows {
        cancel.check("ocr_preprocess_illumination")?;
        let illum = correct_uneven_illumination(
            &current,
            &ShadowRemovalConfig {
                target_paper_luma: 250,
                ..ShadowRemovalConfig::default()
            },
            cancel,
        )?;
        current = apply_document_white_balance(
            &illum.image,
            &WhiteBalanceConfig {
                target_paper_luma: 250,
                ..WhiteBalanceConfig::default()
            },
            cancel,
        )?
        .0;
        stages_executed.push("illumination");
    }

    // 5a. Gentle cylindrical book-spine / page-curl dewarp after shadow flattening (clean fallback on flat scans).
    let mut applied_book_dewarp = false;
    if config.dewarp_book_spine {
        cancel.check("ocr_preprocess_book_dewarp")?;
        let dewarp = dewarp_book_spine(&current, &BookDewarpConfig::default(), limits, cancel)?;
        current = dewarp.image;
        applied_book_dewarp = dewarp.applied_dewarp;
        if applied_book_dewarp {
            stages_executed.push("book_spine_dewarp");
        }
    }

    // Fork Stream A (`stream_a_visual`): geometry-aligned, shadow-flattened, dewarped RGB8
    // preserving faint diagrams, charts, tables, signatures, and color photographs intact (`10.2.1`).
    // Clean outer corner wedges strictly on `stream_a_visual` (`28.2.1`) so Stream B OCR tone
    // restoration continues to preserve thin glyphs (`P(Y|X)`).
    let mut stream_a_visual = current.clone();
    if config.normalize_background || config.remove_shadows {
        let cleaned = clean_outer_corner_wedges(&mut stream_a_visual, cancel)?;
        if cleaned > 0 {
            stages_executed.push("outer_corner_wedge_clean");
        }
    }
    stages_executed.push("dual_stream_a_visual");
    let color_mask = if config.preserve_color_regions {
        Some(detect_color_photo_mask(&stream_a_visual, 24))
    } else {
        None
    };

    // 5b. Stronger duplex reverse-side bleed/show-through suppression toward local paper tone
    // (preserves paper chromatic white-point for downstream WB + `#FFFFFF` synthesis in Stream B).
    let mut bleed_pixels_suppressed = 0usize;
    if config.suppress_bleed_through {
        cancel.check("ocr_preprocess_bleed_suppress")?;
        let bleed_cfg = BleedSuppressionConfig {
            target_paper_luma: None,
            ..BleedSuppressionConfig::default()
        };
        let bleed_res = suppress_bleed_through(&current, &bleed_cfg, cancel)?;
        current = bleed_res.image;
        bleed_pixels_suppressed = bleed_res.report.bleed_pixels_suppressed;
        stages_executed.push("suppress_bleed_through");
    }

    // 5c. Non-hallucinatory edge-variance-gated deblurring before Sauvola whitening.
    let mut deblurred_pixels = 0usize;
    if config.deblur && !config.adaptive_threshold {
        cancel.check("ocr_preprocess_deblur")?;
        let deb = deblur_document_image(&current, &DeblurConfig::default(), cancel)?;
        current = deb.image;
        deblurred_pixels = deb.report.pixels_deblurred;
        stages_executed.push("deblur");
    }

    // 6. Optional contrast/white-balance + Sauvola `#FFFFFF` synthesis or hard adaptive thresholding.
    let mut synthesized_white_bg_ratio = 0.0f64;
    if config.adaptive_threshold {
        cancel.check("ocr_preprocess_sauvola")?;
        let (bw, _dark_px) = binarize_sauvola(&current, &SauvolaConfig::default(), cancel)?;
        current = ImageBuffer::new(
            bw.width,
            bw.height,
            PixelFormat::Rgb8,
            bw.to_rgb8(),
            bw.header,
        )?;
        stages_executed.push("adaptive_threshold");
    } else {
        if config.enhance_contrast {
            cancel.check("ocr_preprocess_contrast")?;
            let toned = restore_document_tone(&current, &clean_white_tone_config(), cancel)?;
            current = toned.image;
            stages_executed.push("enhance_contrast");
        }
        if config.whiten_background {
            cancel.check("ocr_preprocess_whiten_bg")?;
            let (whitened, _rad, ratio) =
                synthesize_clean_white_background(&current, &SauvolaConfig::default(), cancel)?;
            current = whitened;
            synthesized_white_bg_ratio = ratio;
            stages_executed.push("whiten_background");
        }
    }

    // 7. Photo/diagram protection: restore original geometry-aligned RGB pixels from Stream A in color tiles.
    let mut preserved_color_region_ratio = 0.0f32;
    if let Some(mask) = color_mask {
        if let Some(merged) =
            apply_color_region_preservation(&current, &stream_a_visual, &mask, cancel)?
        {
            current = merged;
            preserved_color_region_ratio = mask.color_region_ratio;
            stages_executed.push("preserve_color_regions");
        }
    }
    stages_executed.push("dual_stream_b_ocr");

    if current.format != PixelFormat::Rgb8 {
        current = ImageBuffer::new(
            current.width,
            current.height,
            PixelFormat::Rgb8,
            current.to_rgb8(),
            current.header,
        )
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "image".to_string(),
            code: "OCR_PREPROCESS_RGB".to_string(),
            detail: err.to_string(),
        })?;
    }

    let coarse_to_source_norm = match applied_coarse_rotation {
        CoarseOrientation::Deg0 => ProjectiveMatrix3x3::identity(),
        CoarseOrientation::Deg90Cw => ProjectiveMatrix3x3 {
            entries: [0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 1.0],
        },
        CoarseOrientation::Deg180 => ProjectiveMatrix3x3 {
            entries: [-1.0, 0.0, 1.0, 0.0, -1.0, 1.0, 0.0, 0.0, 1.0],
        },
        CoarseOrientation::Deg270Cw => ProjectiveMatrix3x3 {
            entries: [0.0, -1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0],
        },
    };
    let (deskew_to_oriented_norm, _) =
        compute_deskew_norm_matrices(post_deskew_w, post_deskew_h, applied_deskew_rotation_deg);
    let post_deskew_to_source_norm = coarse_to_source_norm.multiply(&deskew_to_oriented_norm);
    let source_to_post_deskew_norm = post_deskew_to_source_norm
        .invert()
        .unwrap_or_else(ProjectiveMatrix3x3::identity);

    let geometry_transform = PageGeometryTransform {
        source_width_px: source_w,
        source_height_px: source_h,
        post_deskew_width_px: post_deskew_w,
        post_deskew_height_px: post_deskew_h,
        cropped_width_px: cropped_w,
        cropped_height_px: cropped_h,
        coarse_rotation_deg: applied_coarse_rotation.degrees_cw(),
        deskew_angle_deg: applied_deskew_rotation_deg,
        crop_bounds: applied_crop_bounds,
        applied_perspective: applied_perspective_rectification,
        crop_to_post_deskew_norm,
        post_deskew_to_crop_norm,
        post_deskew_to_source_norm,
        source_to_post_deskew_norm,
    };

    Ok(DualStreamPreprocessResult {
        stream_a_visual,
        stream_b_ocr: current,
        geometry_transform,
        applied_coarse_rotation,
        applied_deskew_deg,
        applied_crop_bounds,
        applied_perspective_rectification,
        applied_gutter_trim,
        applied_book_dewarp,
        bleed_pixels_suppressed,
        deblurred_pixels,
        synthesized_white_bg_ratio,
        preserved_color_region_ratio,
        stages_executed,
    })
}

/// Runs configurable, photo-safe OCR preprocessing on `img` (`v1.2-1.2.1`).
///
/// Delegates to [`preprocess_dual_stream`] and returns Stream B (`stream_b_ocr`) while releasing
/// Stream A (`stream_a_visual`) immediately.
pub fn preprocess_for_ocr(
    img: &ImageBuffer,
    config: &OcrPreprocessConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<OcrPreprocessResult> {
    Ok(preprocess_dual_stream(img, config, limits, cancel)?.into_ocr_result())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesizes a 320x420 crisp horizontal text-line page image.
    fn build_synthetic_text_page(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        // Draw 12 horizontal dark text lines concentrated slightly toward the top half.
        for line_idx in 0..12u32 {
            let y0 = 28 + line_idx * 24;
            let y1 = (y0 + 7).min(h);
            for y in y0..y1 {
                for x in 24..(w - 24) {
                    if (x / 6) % 5 != 0 {
                        let off = ((y * w + x) as usize) * 3;
                        rgb[off] = 22;
                        rgb[off + 1] = 22;
                        rgb[off + 2] = 24;
                    }
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
    }

    #[test]
    fn detects_upright_vs_sideways_90_and_270_text_orientations_accurately() -> DocIntelResult<()> {
        let upright = build_synthetic_text_page(320, 420)?;
        let rep_upright = estimate_coarse_orientation(&upright);
        assert_eq!(rep_upright.recommended_rotation, CoarseOrientation::Deg0);
        assert!(
            rep_upright.horizontal_projection_variance > rep_upright.vertical_projection_variance
        );

        // Rotate upright page 90° CW -> vertical lines; detector must recommend 270° or 90° CW
        // (turning sideways scan back to portrait horizontal lines).
        let sideways = rotate_image_coarse(&upright, CoarseOrientation::Deg90Cw)?;
        assert_eq!((sideways.width, sideways.height), (420, 320));
        let rep_sideways = estimate_coarse_orientation(&sideways);
        assert!(
            matches!(
                rep_sideways.recommended_rotation,
                CoarseOrientation::Deg90Cw | CoarseOrientation::Deg270Cw
            ),
            "Expected sideways rotation recommendation, got {rep_sideways:?}"
        );
        let restored = rotate_image_coarse(&sideways, rep_sideways.recommended_rotation)?;
        assert_eq!((restored.width, restored.height), (320, 420));
        assert_eq!(
            estimate_coarse_orientation(&restored).recommended_rotation,
            CoarseOrientation::Deg0
        );
        Ok(())
    }

    #[test]
    fn photo_safe_ocr_preprocessing_preserves_embedded_color_photo_even_under_binarization(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 240u32;
        let h = 240u32;
        let mut rgb = vec![232u8; (w * h * 3) as usize];

        // Top half: shadowed dark gray text lines.
        for line in 0..4u32 {
            let y0 = 18 + line * 22;
            for y in y0..(y0 + 6) {
                for x in 16..220 {
                    let off = ((y * w + x) as usize) * 3;
                    rgb[off] = 35;
                    rgb[off + 1] = 35;
                    rgb[off + 2] = 35;
                }
            }
        }
        // Bottom-right embedded vibrant color photo block `(120..216, 132..216)`.
        for y in 132..216u32 {
            for x in 120..216u32 {
                let off = ((y * w + x) as usize) * 3;
                rgb[off] = 225;
                rgb[off + 1] = 55;
                rgb[off + 2] = 45;
            }
        }
        let src = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;

        let cfg = OcrPreprocessConfig {
            auto_orient_90: false,
            deskew: false,
            auto_crop_page: false,
            remove_dark_margins: false,
            rectify_perspective: false,
            dewarp_book_spine: false,
            denoise: true,
            suppress_bleed_through: true,
            normalize_background: true,
            remove_shadows: true,
            deblur: false,
            enhance_contrast: false,
            whiten_background: false,
            adaptive_threshold: true,
            preserve_color_regions: true,
        };
        let limits = ResourceLimits::desktop_default();
        let out = preprocess_for_ocr(&src, &cfg, &limits, &cancel)?;
        assert!(out.preserved_color_region_ratio > 0.10);
        assert!(out.stages_executed.contains(&"adaptive_threshold"));
        assert!(out.stages_executed.contains(&"preserve_color_regions"));

        // Center of embedded color photo must retain its vibrant red channel (not binarized!).
        let center_off = ((174 * w + 168) as usize) * 3;
        assert!(
            out.image.data[center_off] > 210
                && out.image.data[center_off + 1] < 70
                && out.image.data[center_off + 2] < 60,
            "Color photo center was altered: {:?}",
            &out.image.data[center_off..center_off + 3]
        );

        // Text region background (y=10, x=10) should be cleanly white-thresholded.
        let bg_off = ((10 * w + 10) as usize) * 3;
        assert!(out.image.data[bg_off] > 240);
        Ok(())
    }

    #[test]
    fn inverse_bbox_mapping_aligns_across_all_coarse_rotations() -> DocIntelResult<()> {
        let b = NormalizedBBox::new(0.10, 0.20, 0.40, 0.35)?;
        assert_eq!(
            map_normalized_bbox_from_rotated(b, CoarseOrientation::Deg0)?,
            b
        );
        let r90 = map_normalized_bbox_from_rotated(b, CoarseOrientation::Deg90Cw)?;
        assert!((r90.x0 - 0.20).abs() < 1e-5 && (r90.y0 - 0.60).abs() < 1e-5);
        assert!((r90.x1 - 0.35).abs() < 1e-5 && (r90.y1 - 0.90).abs() < 1e-5);
        let r180 = map_normalized_bbox_from_rotated(b, CoarseOrientation::Deg180)?;
        assert!((r180.x0 - 0.60).abs() < 1e-5 && (r180.y0 - 0.65).abs() < 1e-5);
        let r270 = map_normalized_bbox_from_rotated(b, CoarseOrientation::Deg270Cw)?;
        assert!((r270.x0 - 0.65).abs() < 1e-5 && (r270.y0 - 0.10).abs() < 1e-5);
        Ok(())
    }

    #[test]
    fn single_line_two_word_horizontal_scan_remains_deg0() -> DocIntelResult<()> {
        // Reproduces a short horizontal banner ("Doc 2026" style): 2 horizontal word clusters on 1 line.
        let w = 256u32;
        let h = 128u32;
        let mut rgb = vec![246u8; (w * h * 3) as usize];
        for (x0, x1) in [(16u32, 40u32), (64u32, 96u32)] {
            for y in 24..72u32 {
                for x in x0..x1 {
                    let off = ((y * w + x) as usize) * 3;
                    rgb[off] = 12;
                    rgb[off + 1] = 12;
                    rgb[off + 2] = 12;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let rep = estimate_coarse_orientation(&img);
        assert_eq!(rep.recommended_rotation, CoarseOrientation::Deg0);
        Ok(())
    }

    #[test]
    fn preprocess_applies_crop_gutter_perspective_and_clean_fallback() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let cfg = OcrPreprocessConfig::geometry_and_orientation_defaults();

        // Clean borderless page preserves exact dimensions and records clean fallback.
        let clean_src = ImageBuffer::new(
            240,
            180,
            PixelFormat::Rgb8,
            vec![246u8; 240 * 180 * 3],
            None,
        )?;
        let clean_res = preprocess_for_ocr(&clean_src, &cfg, &limits, &cancel)?;
        assert_eq!(clean_res.image.width, 240);
        assert_eq!(clean_res.image.height, 180);
        assert!(clean_res.applied_crop_bounds.is_none());
        assert!(clean_res.stages_executed.contains(&"crop_clean_fallback"));

        // Keystone scan inside dark margins gets auto-cropped & flattened before photo-mask ref.
        let (cw, ch) = (360u32, 420u32);
        let mut rgb = vec![20u8; (cw * ch * 3) as usize];
        for y in 0..ch {
            let yf = y as f32 / ch as f32;
            if !(0.10..=0.90).contains(&yf) {
                continue;
            }
            let t = (yf - 0.10) / 0.80;
            let lx = ((0.16 * (1.0 - t) + 0.08 * t) * cw as f32).round() as u32;
            let rx = ((0.84 * (1.0 - t) + 0.92 * t) * cw as f32).round() as u32;
            for x in lx..=rx.min(cw - 1) {
                let off = ((y * cw + x) * 3) as usize;
                rgb[off] = 246;
                rgb[off + 1] = 246;
                rgb[off + 2] = 246;
            }
        }
        let keystone_src = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, rgb, None)?;
        let flat_res = preprocess_for_ocr(&keystone_src, &cfg, &limits, &cancel)?;
        assert!(flat_res.applied_perspective_rectification);
        assert!(flat_res.applied_crop_bounds.is_some());
        assert!(flat_res.stages_executed.contains(&"auto_crop_flatten"));
        assert!(flat_res.image.width < cw && flat_res.image.height < ch);

        // Verify crop + rotation inverse mapping composes accurately.
        let inner = NormalizedBBox::new(0.20, 0.25, 0.60, 0.50)?;
        let crop = NormalizedBBox::new(0.10, 0.20, 0.90, 0.80)?;
        let mapped = map_normalized_bbox_from_crop_and_rotation(
            inner,
            Some(crop),
            CoarseOrientation::Deg90Cw,
        )?;
        // Uncropped: x=[0.10+0.16=0.26, 0.10+0.48=0.58], y=[0.20+0.15=0.35, 0.20+0.30=0.50]
        // Rotate back 90° CW inverse: (y0, 1-x1, y1, 1-x0) -> (0.35, 0.42, 0.50, 0.74)
        assert!((mapped.x0 - 0.35).abs() < 1e-4);
        assert!((mapped.y0 - 0.42).abs() < 1e-4);
        assert!((mapped.x1 - 0.50).abs() < 1e-4);
        assert!((mapped.y1 - 0.74).abs() < 1e-4);
        Ok(())
    }

    #[test]
    fn restoration_defaults_whitens_warm_shadowed_scan_to_ffffff_while_protecting_color_diagram(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let (w, h) = (260u32, 220u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];

        for y in 0..h {
            let yf = y as f32 / h as f32;
            for x in 0..w {
                let xf = x as f32 / w as f32;
                let mut illum = 0.96 - 0.14 * yf;
                if xf + 0.30 * yf > 0.60 {
                    illum *= 0.50;
                }
                let is_text = (y == 44 || y == 45 || y == 82 || y == 83)
                    && (24..220).contains(&x)
                    && (x % 10) < 6;
                let in_diagram = (128..196).contains(&x) && (120..190).contains(&y);
                let off = ((y * w + x) * 3) as usize;
                let (r, g, b) = if is_text {
                    (22.0f32, 20.0f32, 18.0f32)
                } else if in_diagram {
                    // Embedded vibrant blue/cyan diagram inside shadowed region
                    (32.0f32, 110.0f32, 225.0f32)
                } else {
                    // Warm amber-tinted book paper (`R-B = 56 >= 34` before WB normalization!)
                    (224.0f32, 202.0f32, 168.0f32)
                };
                rgb[off] = (r * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 1] = (g * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 2] = (b * illum).round().clamp(0.0, 255.0) as u8;
            }
        }
        let scan = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let out = preprocess_for_ocr(
            &scan,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        assert!(out.stages_executed.contains(&"illumination"));
        assert!(out.stages_executed.contains(&"enhance_contrast"));
        assert!(out.stages_executed.contains(&"whiten_background"));
        assert!(out.stages_executed.contains(&"preserve_color_regions"));
        assert!(out.synthesized_white_bg_ratio > 0.45);
        // Must ONLY mask the localized diagram (`< 0.35`), NOT the entire warm-tinted page (`1.0`)!
        assert!(
            out.preserved_color_region_ratio > 0.04 && out.preserved_color_region_ratio < 0.35,
            "unexpected color ratio: {}",
            out.preserved_color_region_ratio
        );

        // Both lit-side paper (20, 20) and deep-shadowed paper (230, 60) are crisp `#FFFFFF`!
        let lit_off = ((20 * w + 20) * 3) as usize;
        let sh_off = ((60 * w + 230) * 3) as usize;
        assert_eq!(&out.image.data[lit_off..lit_off + 3], &[255, 255, 255]);
        assert_eq!(&out.image.data[sh_off..sh_off + 3], &[255, 255, 255]);

        // Text ink stroke at (24, 44) (`24 % 10 == 4 < 6`) remains dark sharp ink.
        let ink_off = ((44 * w + 24) * 3) as usize;
        assert!(out.image.data[ink_off] < 45);

        // Embedded blue diagram center (162, 155) retains vibrant blue chroma (B >> R).
        let diag_off = ((155 * w + 162) * 3) as usize;
        assert!(
            out.image.data[diag_off + 2] > 180 && out.image.data[diag_off] < 70,
            "blue diagram washed out: {:?}",
            &out.image.data[diag_off..diag_off + 3]
        );
        Ok(())
    }

    #[test]
    fn restoration_defaults_suppresses_bleed_deblurs_and_preserves_crisp_diagram_strokes(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let w = 240u32;
        let h = 200u32;
        let mut rgb = vec![238u8; (w * h * 3) as usize];
        // Diffuse mirrored reverse-page show-through blotches across paper (`luma = 186`).
        for y in 20..180u32 {
            for x in 20..220u32 {
                if ((x / 18) + (y / 22)) % 2 == 0 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 188;
                    rgb[off + 1] = 186;
                    rgb[off + 2] = 180;
                }
            }
        }
        // Dark headline text block
        for y in 36..48u32 {
            for x in 32..200u32 {
                if (x / 8) % 4 != 0 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 28;
                    rgb[off + 1] = 28;
                    rgb[off + 2] = 28;
                }
            }
        }
        // Thin crisp gray diagram ellipse boundary line (luma = 152) in middle
        for x in 60..180u32 {
            let off = ((110 * w + x) * 3) as usize;
            rgb[off] = 152;
            rgb[off + 1] = 152;
            rgb[off + 2] = 152;
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let out = preprocess_for_ocr(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        assert!(out.stages_executed.contains(&"suppress_bleed_through"));
        assert!(out.stages_executed.contains(&"deblur"));
        assert!(out.bleed_pixels_suppressed > 1_000);
        // Bleed blotch background lifts to clean #FFFFFF
        let bleed_spot = ((150 * w + 100) * 3) as usize;
        assert!(
            out.image.data[bleed_spot] >= 250,
            "expected bleed lifted to white, got {}",
            out.image.data[bleed_spot]
        );
        // Thin diagram line stays visibly darker than paper
        let diag_px = out.image.data[((110 * w + 120) * 3) as usize];
        assert!(diag_px <= 175, "diagram stroke erased: {diag_px}");
        Ok(())
    }

    #[test]
    fn preprocess_for_ocr_tracks_unified_post_deskew_transform_under_2px() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let (w, h) = (360_u32, 480_u32);
        let mut rgb = vec![28_u8; (w * h * 3) as usize];
        // Bright book paper shifted inside dark outer margins (12% L/R, 8% T/B) with 4° tilt text
        for y in 40..(h - 40) {
            for x in 44..(w - 44) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 246;
                rgb[off + 1] = 246;
                rgb[off + 2] = 246;
            }
        }
        for row in [100_i32, 160, 220, 280, 340] {
            for x in 70..(w - 70) {
                let dy = ((x as f32 - 180.0) * (4.0_f32).to_radians().tan()).round() as i32;
                for t in 0..4 {
                    let yy = (row + dy + t).clamp(45, h as i32 - 45) as u32;
                    let off = ((yy * w + x) * 3) as usize;
                    rgb[off] = 24;
                    rgb[off + 1] = 24;
                    rgb[off + 2] = 24;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let res = preprocess_for_ocr(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        let err = res.geometry_transform.round_trip_max_error_px();
        assert!(
            err < 2.0,
            "expected <2px round-trip coordinate error, got {err:.4}px (transform={:?})",
            res.geometry_transform
        );
        assert_eq!(res.geometry_transform.source_width_px, w);
        assert_eq!(res.geometry_transform.source_height_px, h);
        Ok(())
    }

    #[test]
    fn dual_stream_preserves_faint_gray_venn_arc_in_stream_a_while_whitening_stream_b(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let (w, h) = (260_u32, 260_u32);
        let mut rgb = vec![0_u8; (w * h * 3) as usize];
        // Unevenly shaded paper (195..228) containing bold black text + faint 1px gray Venn circle (`luma 168`).
        for y in 0..h {
            for x in 0..w {
                let bg = (196.0 + (x as f32 / w as f32) * 32.0).round() as u8;
                let mut v = bg;
                if (195..215).contains(&y) && (40..210).contains(&x) && (x / 6) % 3 != 0 {
                    v = 22;
                }
                let dx = x as f32 - 130.0;
                let dy = y as f32 - 96.0;
                let d = (dx * dx + dy * dy).sqrt();
                if (d - 48.0).abs() <= 0.75 {
                    v = 166;
                }
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = v;
                rgb[off + 1] = v;
                rgb[off + 2] = v;
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let dual = preprocess_dual_stream(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        assert_eq!(dual.stream_a_visual.width, dual.stream_b_ocr.width);
        assert_eq!(dual.stream_a_visual.height, dual.stream_b_ocr.height);
        assert!(dual.geometry_transform.round_trip_max_error_px() < 2.0);
        assert!(dual.stages_executed.contains(&"dual_stream_a_visual"));
        assert!(dual.stages_executed.contains(&"dual_stream_b_ocr"));

        // Faint 1px gray circle on `(130, 48)` must retain >= 35 luma contrast against nearby paper in Stream A.
        let arc_luma_a = dual.stream_a_visual.data[((48 * w + 130) * 3) as usize];
        let paper_luma_a = dual.stream_a_visual.data[((20 * w + 130) * 3) as usize];
        assert!(
            paper_luma_a.saturating_sub(arc_luma_a) >= 35,
            "faint 1px Venn circle washed out in Stream A: arc={arc_luma_a}, paper={paper_luma_a}"
        );
        // Meanwhile Stream B cleans paper to pure #FFFFFF while keeping core dark text deep black.
        let paper_luma_b = dual.stream_b_ocr.data[((20 * w + 130) * 3) as usize];
        let ink_luma_b = dual.stream_b_ocr.data[((204 * w + 42) * 3) as usize];
        assert!(
            paper_luma_b >= 250,
            "Stream B paper not whitened: {paper_luma_b}"
        );
        assert!(
            ink_luma_b <= 40,
            "Stream B ink not sharp dark: {ink_luma_b}"
        );
        Ok(())
    }

    #[test]
    fn stage_28_2_1_stream_a_cleans_outer_corner_wedges() -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let (w, h) = (480_u32, 640_u32);
        let mut rgb = vec![248_u8; (w * h * 3) as usize];
        // Top-left scanner corner wedge and bottom-left wedge.
        for y in 0..38_u32 {
            for x in 0..(38 - y) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 60;
                rgb[off + 1] = 75;
                rgb[off + 2] = 95;
            }
        }
        for y in (h - 32)..h {
            for x in 0..(32 - (h - 1 - y)) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 75;
                rgb[off + 1] = 70;
                rgb[off + 2] = 65;
            }
        }
        // Interior body line.
        for y in 200..216_u32 {
            for x in 90..390_u32 {
                if (x / 6) % 3 != 0 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 24;
                    rgb[off + 1] = 24;
                    rgb[off + 2] = 24;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let dual = preprocess_dual_stream(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        let sw = dual.stream_a_visual.width as usize;
        let sh = dual.stream_a_visual.height as usize;
        let tl_off = (3 * sw + 3) * 3;
        let bl_off = ((sh - 4) * sw + 3) * 3;
        assert_eq!(
            &dual.stream_a_visual.data[tl_off..tl_off + 3],
            &[255, 255, 255]
        );
        assert_eq!(
            &dual.stream_a_visual.data[bl_off..bl_off + 3],
            &[255, 255, 255]
        );
        Ok(())
    }
}

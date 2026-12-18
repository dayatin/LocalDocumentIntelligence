//! Projective perspective correction (4-point DLT homography warp) and
//! coarse-to-fine projection-profile deskewing (`REQ-IMG-003`).

use std::sync::Mutex;

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageGeometryTransform,
    ProjectiveMatrix3x3, ResourceLimits,
};

use crate::crop::{
    crop_image_to_bounds, detect_dark_margin_bounds, detect_page_boundary, downsample_luma_area,
    otsu_threshold, strip_contains_foreground_ink, PageDetectConfig, PageQuad,
};
use crate::types::ImageBuffer;

/// 3x3 projective homography matrix stored in row-major order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HomographyMatrix {
    /// Matrix entries `[h00, h01, h02, h10, h11, h12, h20, h21, h22]`.
    pub entries: [f64; 9],
}

impl HomographyMatrix {
    /// Applies the projective mapping `(u, v) -> (x, y)` in pixel coordinates.
    #[inline]
    pub fn transform_point(&self, u: f64, v: f64) -> Option<(f64, f64)> {
        let m = &self.entries;
        let denom = m[6] * u + m[7] * v + m[8];
        if denom.abs() <= 1e-12 || !denom.is_finite() {
            return None;
        }
        let x = (m[0] * u + m[1] * v + m[2]) / denom;
        let y = (m[3] * u + m[4] * v + m[5]) / denom;
        Some((x, y))
    }
}

/// Configuration for skew estimation and correction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeskewConfig {
    /// Maximum absolute skew angle searched (`1.0..=30.0` degrees, default `15.0`).
    pub max_abs_angle_deg: f32,
    /// Angles below this magnitude skip resampling to preserve original sharpness (default `0.15°`).
    pub min_apply_angle_deg: f32,
    /// Longest edge size for fast projection-profile search (`128..=768`, default `448`).
    pub analysis_max_edge_px: u32,
}

impl Default for DeskewConfig {
    fn default() -> Self {
        Self {
            max_abs_angle_deg: 15.0,
            min_apply_angle_deg: 0.15,
            analysis_max_edge_px: 448,
        }
    }
}

/// Output of fine skew detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkewEstimate {
    /// Estimated clockwise tilt of page content in degrees (`-max..=+max`).
    ///
    /// Positive values mean lines tilt downward to the right; deskewing rotates counter-clockwise
    /// by `-skew_angle_deg`.
    pub skew_angle_deg: f32,
    /// Confidence in `0.0..=1.0` derived from projection-profile sharpness gain.
    pub confidence: f32,
    /// Number of foreground ink sample coordinates used in estimation.
    pub foreground_samples: usize,
}

/// Output of [`deskew_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct DeskewResult {
    /// Deskewed upright pixel buffer (or cloned input when skew < `min_apply_angle_deg`).
    pub image: ImageBuffer,
    /// Measured skew estimate prior to correction.
    pub estimate: SkewEstimate,
    /// Whether pixel resampling was applied.
    pub applied_rotation: bool,
}

/// Configuration for gentle cylindrical book-spine / page-curl dewarping (`6.2.1`, `26.2.1`).
///
/// Samples detected text-line bottom baselines across `8..=10` equal-width horizontal strips
/// (densified in outer margins `x < 0.18` and `x > 0.82`), fits a regularized 2D cubic-in-X /
/// linear-in-Y displacement surface clamped to `<= 0.04 * page_h`, and leaves flat or rigidly
/// rotated scans untouched via fallback gates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BookDewarpConfig {
    /// Number of equal-width macro strips sampled across page width (`8..=10`, default `10`).
    pub num_strips: usize,
    /// Minimum peak non-linear vertical curl (in pixels) required to trigger warp (default `2.2`).
    pub min_apply_curl_px: f32,
    /// Maximum allowed vertical warp as a fraction of image height (`0.005..=0.04`, default `0.04`).
    pub max_curl_height_ratio: f32,
    /// Minimum adjacent strip normalized cross-correlation confidence (`0.2..=0.9`, default `0.52`).
    pub min_strip_correlation: f32,
    /// Minimum cubic-polynomial fit `R^2` required to avoid warping irregular diagrams/drawings (`0.3..=0.95`, default `0.68`).
    pub min_curve_r2: f32,
}

impl Default for BookDewarpConfig {
    fn default() -> Self {
        Self {
            num_strips: 10,
            min_apply_curl_px: 2.2,
            max_curl_height_ratio: 0.04,
            min_strip_correlation: 0.52,
            min_curve_r2: 0.68,
        }
    }
}

/// Fitted 2D cubic-in-X / linear-in-Y displacement surface (`26.2.1`) and exact inverse mapper.
///
/// Models backward vertical sampling offset `dy_norm(x, y) = p0(u) + p1(u) * v` clamped strictly
/// to `[-max_curl_ratio, +max_curl_ratio]` where `u = 2*x - 1` and `v = 2*y - 1`.
#[derive(Debug, Clone, PartialEq)]
pub struct EdgeCornerDewarpSurface {
    /// Width of the raster frame (pixels) on which the surface was fitted.
    pub image_width_px: u32,
    /// Height of the raster frame (pixels) on which the surface was fitted.
    pub image_height_px: u32,
    /// Constant-in-Y polynomial coefficients `[c0, 0.0, c2, c3]` in normalized height units (`dy / H`).
    pub p0_norm: [f64; 4],
    /// Linear-in-Y polynomial coefficients `[0.0, d1, d2, d3]` in normalized height units (`dy / H`).
    pub p1_norm: [f64; 4],
    /// Symmetric displacement clamp fraction of image height (`<= 0.04`).
    pub max_curl_ratio: f64,
}

impl EdgeCornerDewarpSurface {
    /// Evaluates clamped backward displacement `dy / H` at normalized destination `(x_norm, y_dst_norm)`.
    #[inline]
    #[must_use]
    pub fn displacement_norm(&self, x_norm: f64, y_dst_norm: f64) -> f64 {
        let u = 2.0 * x_norm.clamp(0.0, 1.0) - 1.0;
        let v = 2.0 * y_dst_norm.clamp(0.0, 1.0) - 1.0;
        let u2 = u * u;
        let u3 = u2 * u;
        let p0 =
            self.p0_norm[0] + self.p0_norm[1] * u + self.p0_norm[2] * u2 + self.p0_norm[3] * u3;
        let p1 =
            self.p1_norm[0] + self.p1_norm[1] * u + self.p1_norm[2] * u2 + self.p1_norm[3] * u3;
        (p0 + p1 * v).clamp(-self.max_curl_ratio, self.max_curl_ratio)
    }

    /// Maps normalized dewarped coordinate `(x_norm, y_dst_norm)` -> curved source coordinate
    /// `src_y = y + dy(x, y)`.
    #[inline]
    #[must_use]
    pub fn map_dewarped_to_src_norm(&self, x_norm: f64, y_dst_norm: f64) -> (f64, f64) {
        let x = x_norm.clamp(0.0, 1.0);
        let y = y_dst_norm.clamp(0.0, 1.0);
        (x, (y + self.displacement_norm(x, y)).clamp(0.0, 1.0))
    }

    /// Inverse map: maps normalized curved source coordinate `(x_norm, y_src_norm)` ->
    /// dewarped coordinate `(x_norm, y_dst_norm)` via analytical seed + fixed-point refinement.
    #[inline]
    #[must_use]
    pub fn map_src_to_dewarped_norm(&self, x_norm: f64, y_src_norm: f64) -> (f64, f64) {
        let x = x_norm.clamp(0.0, 1.0);
        let y_src = y_src_norm.clamp(0.0, 1.0);
        let u = 2.0 * x - 1.0;
        let u2 = u * u;
        let u3 = u2 * u;
        let p0 =
            self.p0_norm[0] + self.p0_norm[1] * u + self.p0_norm[2] * u2 + self.p0_norm[3] * u3;
        let p1 =
            self.p1_norm[0] + self.p1_norm[1] * u + self.p1_norm[2] * u2 + self.p1_norm[3] * u3;
        let v_src = 2.0 * y_src - 1.0;
        let denom = (1.0 + 2.0 * p1).max(0.25);
        let mut y_dst = (0.5 * ((v_src - 2.0 * p0) / denom + 1.0)).clamp(0.0, 1.0);
        for _ in 0..4 {
            y_dst = (y_src - self.displacement_norm(x, y_dst)).clamp(0.0, 1.0);
        }
        (x, y_dst)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DewarpTransformCacheKey {
    source_w: u32,
    source_h: u32,
    post_deskew_w: u32,
    post_deskew_h: u32,
    cropped_w: u32,
    cropped_h: u32,
    coarse_deg: u16,
    deskew_bits: u32,
    crop_bits: [u64; 9],
}

impl DewarpTransformCacheKey {
    fn from_transform(t: &PageGeometryTransform) -> Self {
        let mut crop_bits = [0u64; 9];
        for (dst, &src) in crop_bits
            .iter_mut()
            .zip(t.crop_to_post_deskew_norm.entries.iter())
        {
            *dst = src.to_bits();
        }
        Self {
            source_w: t.source_width_px,
            source_h: t.source_height_px,
            post_deskew_w: t.post_deskew_width_px,
            post_deskew_h: t.post_deskew_height_px,
            cropped_w: t.cropped_width_px,
            cropped_h: t.cropped_height_px,
            coarse_deg: t.coarse_rotation_deg,
            deskew_bits: t.deskew_angle_deg.to_bits(),
            crop_bits,
        }
    }
}

static DEWARP_INVERSE_CACHE: Mutex<Vec<(DewarpTransformCacheKey, EdgeCornerDewarpSurface)>> =
    Mutex::new(Vec::new());

/// Caches an [`EdgeCornerDewarpSurface`] inverse displacement model keyed by a
/// [`PageGeometryTransform`] frame so downstream visual/OCR layers can recover original vs.
/// dewarped points without altering `PageGeometryTransform`'s serialized layout (`26.2.1`).
pub fn cache_dewarp_inverse_for_transform(
    transform: &PageGeometryTransform,
    surface: &EdgeCornerDewarpSurface,
) {
    let key = DewarpTransformCacheKey::from_transform(transform);
    let Ok(mut cache) = DEWARP_INVERSE_CACHE.lock() else {
        return;
    };
    if let Some((_, existing)) = cache.iter_mut().find(|(k, _)| *k == key) {
        *existing = surface.clone();
        return;
    }
    if cache.len() >= 64 {
        cache.remove(0);
    }
    cache.push((key, surface.clone()));
}

/// Looks up a previously cached [`EdgeCornerDewarpSurface`] inverse map for `transform`.
#[must_use]
pub fn lookup_cached_dewarp_inverse(
    transform: &PageGeometryTransform,
) -> Option<EdgeCornerDewarpSurface> {
    let key = DewarpTransformCacheKey::from_transform(transform);
    let Ok(cache) = DEWARP_INVERSE_CACHE.lock() else {
        return None;
    };
    cache
        .iter()
        .rev()
        .find(|(k, _)| *k == key)
        .map(|(_, s)| s.clone())
}

/// Result and telemetry returned by [`dewarp_book_spine`].
#[derive(Debug, Clone, PartialEq)]
pub struct BookDewarpResult {
    /// Dewarped output buffer (exact clone of input when page is flat or curve confidence is low).
    pub image: ImageBuffer,
    /// Peak non-linear vertical baseline displacement estimated across width (pixels).
    pub estimated_max_curl_px: f32,
    /// Polynomial fit `R^2` score (`0.0..=1.0`).
    pub curve_fit_r2: f32,
    /// `true` if vertical cylindrical dewarp resampling was applied.
    pub applied_dewarp: bool,
    /// Fitted 2D displacement surface & analytical inverse map when dewarp was applied (`26.2.1`).
    pub inverse_map: Option<EdgeCornerDewarpSurface>,
}

/// Configuration for automatic page-border cropping, dark-margin/book-gutter removal, and
/// perspective flattening (`2.1.2`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoPageGeometryConfig {
    /// Automatically detect and crop page boundaries from dark/contrasting backgrounds.
    pub enable_border_crop: bool,
    /// Trim asymmetric dark outer margins and book-spine gutter shadow strips.
    pub enable_gutter_removal: bool,
    /// Apply projective homography flattening when detected `PageQuad` exhibits keystone skew.
    pub enable_perspective_flattening: bool,
    /// Page boundary detector settings.
    pub crop_detect: PageDetectConfig,
    /// Minimum normalized keystone/asymmetry distortion required to trigger perspective warp (`0.025`).
    pub perspective_skew_threshold: f32,
}

impl Default for AutoPageGeometryConfig {
    fn default() -> Self {
        Self {
            enable_border_crop: true,
            enable_gutter_removal: true,
            enable_perspective_flattening: true,
            crop_detect: PageDetectConfig::default(),
            perspective_skew_threshold: 0.025,
        }
    }
}

/// Output of [`auto_crop_and_flatten_page`] (`2.1.2`).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoPageGeometryResult {
    /// Resulting cropped/flattened buffer (or cloned input when clean-page fallback triggered).
    pub image: ImageBuffer,
    /// Detected outer page quadrilateral, if border detection ran.
    pub detected_quad: Option<PageQuad>,
    /// Effective normalized crop bounds applied inside `image`, or `None` when full frame kept.
    pub crop_bounds: Option<NormalizedBBox>,
    /// Exact normalized projective transform from cropped raster `[0..1]` -> input `[0..1]` (`10.1.1`).
    pub crop_to_input_norm: ProjectiveMatrix3x3,
    /// Inverse normalized projective transform from input `[0..1]` -> cropped raster `[0..1]` (`10.1.1`).
    pub input_to_crop_norm: ProjectiveMatrix3x3,
    /// Confidence from boundary detection (`0.0..=1.0`).
    pub crop_confidence: f32,
    /// `true` if spatial bounds changed due to border crop, perspective flatten, or gutter trim.
    pub applied_crop: bool,
    /// `true` if 4-point projective perspective flattening was executed.
    pub applied_perspective: bool,
    /// `true` if dark outer margin or book-gutter strips were trimmed.
    pub applied_gutter_trim: bool,
    /// `true` if the image was already a clean borderless page and retained unmodified.
    pub used_clean_fallback: bool,
}

/// Returns `true` when `quad` exhibits significant trapezoidal perspective distortion relative to
/// an axis-aligned rectangle (`width/height asymmetry`, tilted edges, or low bbox fill).
#[must_use]
pub fn quad_needs_perspective_rectification(quad: &PageQuad, threshold: f32) -> bool {
    let tl = quad.top_left;
    let tr = quad.top_right;
    let br = quad.bottom_right;
    let bl = quad.bottom_left;

    let top_w = ((tr.x - tl.x).powi(2) + (tr.y - tl.y).powi(2)).sqrt();
    let bot_w = ((br.x - bl.x).powi(2) + (br.y - bl.y).powi(2)).sqrt();
    let left_h = ((bl.x - tl.x).powi(2) + (bl.y - tl.y).powi(2)).sqrt();
    let right_h = ((br.x - tr.x).powi(2) + (br.y - tr.y).powi(2)).sqrt();

    let width_asym = (top_w - bot_w).abs() / top_w.max(bot_w).max(1e-5);
    let height_asym = (left_h - right_h).abs() / left_h.max(right_h).max(1e-5);
    let edge_tilt = (tr.y - tl.y)
        .abs()
        .max((br.y - bl.y).abs())
        .max((bl.x - tl.x).abs())
        .max((br.x - tr.x).abs());

    let bbox_loss = match quad.bounding_box() {
        Ok(b) => {
            let b_area = (b.width() * b.height()).max(1e-5);
            (1.0 - (quad.area() / b_area)).max(0.0)
        }
        Err(_) => 0.0,
    };

    let distortion = width_asym.max(height_asym).max(edge_tilt).max(bbox_loss);
    distortion >= threshold.clamp(0.005, 0.25)
}

fn compose_normalized_subcrop(
    outer: Option<NormalizedBBox>,
    inner: &NormalizedBBox,
) -> DocIntelResult<NormalizedBBox> {
    match outer {
        None => Ok(*inner),
        Some(o) => {
            let ow = o.width();
            let oh = o.height();
            NormalizedBBox::new(
                (o.x0 + inner.x0 * ow).clamp(0.0, 1.0),
                (o.y0 + inner.y0 * oh).clamp(0.0, 1.0),
                (o.x0 + inner.x1 * ow).clamp(0.0, 1.0),
                (o.y0 + inner.y1 * oh).clamp(0.0, 1.0),
            )
        }
    }
}

fn exact_subcrop_norm_matrix(
    src_w: u32,
    src_h: u32,
    bounds: &NormalizedBBox,
) -> ProjectiveMatrix3x3 {
    let sw = src_w.max(1);
    let sh = src_h.max(1);
    let x0 = ((bounds.x0 * sw as f32).floor() as u32).min(sw.saturating_sub(1));
    let y0 = ((bounds.y0 * sh as f32).floor() as u32).min(sh.saturating_sub(1));
    let x1 = ((bounds.x1 * sw as f32).ceil() as u32).clamp(x0 + 1, sw);
    let y1 = ((bounds.y1 * sh as f32).ceil() as u32).clamp(y0 + 1, sh);
    let cw = f64::from(x1 - x0);
    let ch = f64::from(y1 - y0);
    let wf = f64::from(sw);
    let hf = f64::from(sh);
    ProjectiveMatrix3x3::from_scale_translate(
        cw / wf,
        ch / hf,
        f64::from(x0) / wf,
        f64::from(y0) / hf,
    )
}

/// Computes normalized forward (`post_deskew -> pre_deskew`) and inverse (`pre_deskew -> post_deskew`)
/// affine matrices matching [`rotate_image_subpixel`] for a clockwise tilt `skew_angle_deg`.
#[must_use]
pub fn compute_deskew_norm_matrices(
    width_px: u32,
    height_px: u32,
    skew_angle_deg: f32,
) -> (ProjectiveMatrix3x3, ProjectiveMatrix3x3) {
    if !skew_angle_deg.is_finite() || skew_angle_deg.abs() < 1e-6 || width_px < 2 || height_px < 2 {
        return (
            ProjectiveMatrix3x3::identity(),
            ProjectiveMatrix3x3::identity(),
        );
    }
    // `deskew_image` applies `rotate_image_subpixel(image, -skew_angle_deg)`.
    let angle = -f64::from(skew_angle_deg).to_radians();
    let cos_a = angle.cos();
    let sin_a = angle.sin();
    let max_x = f64::from(width_px.saturating_sub(1)).max(1.0);
    let max_y = f64::from(height_px.saturating_sub(1)).max(1.0);
    let cx = max_x * 0.5;
    let cy = max_y * 0.5;

    let m_to_pre = ProjectiveMatrix3x3 {
        entries: [
            cos_a,
            (max_y / max_x) * sin_a,
            (cx * (1.0 - cos_a) - cy * sin_a) / max_x,
            -(max_x / max_y) * sin_a,
            cos_a,
            (cx * sin_a + cy * (1.0 - cos_a)) / max_y,
            0.0,
            0.0,
            1.0,
        ],
    };
    let m_to_post = m_to_pre
        .invert()
        .unwrap_or_else(ProjectiveMatrix3x3::identity);
    (m_to_pre, m_to_post)
}

/// Automatically detects page borders, flattens keystone perspective, and trims dark
/// scanner margins / book-gutter strips while preserving clean borderless pages untouched.
pub fn auto_crop_and_flatten_page(
    image: &ImageBuffer,
    config: &AutoPageGeometryConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<AutoPageGeometryResult> {
    cancel.check("auto_crop_flatten_start")?;
    if !config.enable_border_crop && !config.enable_gutter_removal {
        return Ok(AutoPageGeometryResult {
            image: image.clone(),
            detected_quad: None,
            crop_bounds: None,
            crop_to_input_norm: ProjectiveMatrix3x3::identity(),
            input_to_crop_norm: ProjectiveMatrix3x3::identity(),
            crop_confidence: 0.0,
            applied_crop: false,
            applied_perspective: false,
            applied_gutter_trim: false,
            used_clean_fallback: true,
        });
    }

    let mut current = image.clone();
    let mut detected_quad = None;
    let mut crop_bounds: Option<NormalizedBBox> = None;
    let mut crop_to_input_norm = ProjectiveMatrix3x3::identity();
    let mut crop_confidence = 0.0_f32;
    let mut applied_crop = false;
    let mut applied_perspective = false;
    let mut applied_gutter_trim = false;

    if config.enable_border_crop && image.width >= 16 && image.height >= 16 {
        let det = detect_page_boundary(image, &config.crop_detect, cancel)?;
        detected_quad = Some(det.quad);
        crop_confidence = det.confidence;
        let area = det.quad.area();
        if det.confidence >= 0.45 && !det.is_full_frame_fallback && area > 0.24 && area < 0.96 {
            let quad_bbox = det.quad.bounding_box()?;
            let mut accepted_crop_bounds = quad_bbox;
            if config.enable_perspective_flattening
                && quad_needs_perspective_rectification(
                    &det.quad,
                    config.perspective_skew_threshold,
                )
            {
                let (warped, inv_h_px) =
                    rectify_perspective_with_homography(image, &det.quad, limits, cancel)?;
                let norm_to_dst_px = ProjectiveMatrix3x3::from_scale_translate(
                    f64::from(warped.width.saturating_sub(1)).max(1.0),
                    f64::from(warped.height.saturating_sub(1)).max(1.0),
                    0.0,
                    0.0,
                );
                let src_px_to_norm = ProjectiveMatrix3x3::from_scale_translate(
                    1.0 / f64::from(image.width.max(1)),
                    1.0 / f64::from(image.height.max(1)),
                    0.0,
                    0.0,
                );
                crop_to_input_norm = src_px_to_norm
                    .multiply(&ProjectiveMatrix3x3 {
                        entries: inv_h_px.entries,
                    })
                    .multiply(&norm_to_dst_px);
                current = warped;
                applied_perspective = true;
                applied_crop = true;
            } else {
                // Zero-clip safety margin (`0.8%` pad on non-perspective crops) protects edge ink.
                let pad_w = quad_bbox.width() * 0.008;
                let pad_h = quad_bbox.height() * 0.008;
                let padded_bbox = NormalizedBBox::new(
                    (quad_bbox.x0 - pad_w).clamp(0.0, 1.0),
                    (quad_bbox.y0 - pad_h).clamp(0.0, 1.0),
                    (quad_bbox.x1 + pad_w).clamp(0.0, 1.0),
                    (quad_bbox.y1 + pad_h).clamp(0.0, 1.0),
                )?;
                let gray_check = image.to_gray8();
                let (cw, ch, gray_s) =
                    downsample_luma_area(&gray_check, image.width, image.height, 384);
                let cwf = cw as f32;
                let chf = ch as f32;
                let has_edge_ink = (padded_bbox.x0 >= 0.015
                    && strip_contains_foreground_ink(
                        &gray_s,
                        cw,
                        ch,
                        0,
                        0,
                        (padded_bbox.x0 * cwf) as usize,
                        ch,
                    ))
                    || (padded_bbox.x1 <= 0.985
                        && strip_contains_foreground_ink(
                            &gray_s,
                            cw,
                            ch,
                            (padded_bbox.x1 * cwf) as usize,
                            0,
                            cw,
                            ch,
                        ))
                    || (padded_bbox.y0 >= 0.015
                        && strip_contains_foreground_ink(
                            &gray_s,
                            cw,
                            ch,
                            0,
                            0,
                            cw,
                            (padded_bbox.y0 * chf) as usize,
                        ))
                    || (padded_bbox.y1 <= 0.985
                        && strip_contains_foreground_ink(
                            &gray_s,
                            cw,
                            ch,
                            0,
                            (padded_bbox.y1 * chf) as usize,
                            cw,
                            ch,
                        ));
                if !has_edge_ink {
                    crop_to_input_norm =
                        exact_subcrop_norm_matrix(image.width, image.height, &padded_bbox);
                    current = crop_image_to_bounds(image, &padded_bbox, cancel)?;
                    accepted_crop_bounds = padded_bbox;
                    applied_crop = true;
                }
            }
            if applied_crop {
                crop_bounds = Some(accepted_crop_bounds);
            }
        }
    }

    if config.enable_gutter_removal && current.width >= 16 && current.height >= 16 {
        if let Some(gutter_box) = detect_dark_margin_bounds(&current, &config.crop_detect, cancel)?
        {
            let sub_mat = exact_subcrop_norm_matrix(current.width, current.height, &gutter_box);
            crop_to_input_norm = crop_to_input_norm.multiply(&sub_mat);
            current = crop_image_to_bounds(&current, &gutter_box, cancel)?;
            crop_bounds = Some(compose_normalized_subcrop(crop_bounds, &gutter_box)?);
            applied_gutter_trim = true;
            applied_crop = true;
        }
    }

    let input_to_crop_norm = crop_to_input_norm
        .invert()
        .unwrap_or_else(ProjectiveMatrix3x3::identity);
    let used_clean_fallback = !applied_crop && !applied_perspective && !applied_gutter_trim;
    Ok(AutoPageGeometryResult {
        image: current,
        detected_quad,
        crop_bounds,
        crop_to_input_norm,
        input_to_crop_norm,
        crop_confidence,
        applied_crop,
        applied_perspective,
        applied_gutter_trim,
        used_clean_fallback,
    })
}

/// Computes the 4-point projective homography mapping `src_quad -> dst_quad` via 8x8 partial-pivot
/// Gaussian elimination in `f64` precision.
pub fn compute_homography(
    src_pts: [(f64, f64); 4],
    dst_pts: [(f64, f64); 4],
) -> DocIntelResult<HomographyMatrix> {
    let mut mat = [[0.0_f64; 9]; 8];

    for i in 0..4 {
        let (u, v) = src_pts[i];
        let (x, y) = dst_pts[i];
        let r0 = i * 2;
        let r1 = r0 + 1;

        mat[r0] = [u, v, 1.0, 0.0, 0.0, 0.0, -u * x, -v * x, x];
        mat[r1] = [0.0, 0.0, 0.0, u, v, 1.0, -u * y, -v * y, y];
    }

    // Gaussian elimination with partial pivoting.
    for col in 0..8 {
        let mut pivot_row = col;
        let mut max_val = mat[col][col].abs();
        for (row, r_vals) in mat.iter().enumerate().skip(col + 1) {
            let v = r_vals[col].abs();
            if v > max_val {
                max_val = v;
                pivot_row = row;
            }
        }
        if max_val <= 1e-10 || !max_val.is_finite() {
            return Err(DocIntelError::invalid_input(
                "SINGULAR_HOMOGRAPHY",
                "four corner correspondences are collinear or degenerate",
            ));
        }
        if pivot_row != col {
            mat.swap(col, pivot_row);
        }

        let pivot = mat[col][col];
        for entry in &mut mat[col][col..9] {
            *entry /= pivot;
        }
        let pivot_row_copy = mat[col];

        for (row_idx, target_row) in mat.iter_mut().enumerate() {
            if row_idx == col {
                continue;
            }
            let factor = target_row[col];
            if factor.abs() <= 1e-15 {
                continue;
            }
            for k in col..9 {
                target_row[k] -= factor * pivot_row_copy[k];
            }
        }
    }

    Ok(HomographyMatrix {
        entries: [
            mat[0][8], mat[1][8], mat[2][8], mat[3][8], mat[4][8], mat[5][8], mat[6][8], mat[7][8],
            1.0,
        ],
    })
}

/// Rectifies perspective keystone distortion cleanly by warping `quad` corners onto an upright
/// destination rectangle, returning both the warped buffer and the inverse pixel homography `dst -> src`.
pub fn rectify_perspective_with_homography(
    image: &ImageBuffer,
    quad: &PageQuad,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, HomographyMatrix)> {
    cancel.check("perspective_start")?;
    let w_f = image.width as f64;
    let h_f = image.height as f64;

    let src_corners = [
        (
            f64::from(quad.top_left.x) * w_f,
            f64::from(quad.top_left.y) * h_f,
        ),
        (
            f64::from(quad.top_right.x) * w_f,
            f64::from(quad.top_right.y) * h_f,
        ),
        (
            f64::from(quad.bottom_right.x) * w_f,
            f64::from(quad.bottom_right.y) * h_f,
        ),
        (
            f64::from(quad.bottom_left.x) * w_f,
            f64::from(quad.bottom_left.y) * h_f,
        ),
    ];

    let top_w = dist(src_corners[0], src_corners[1]);
    let bot_w = dist(src_corners[3], src_corners[2]);
    let left_h = dist(src_corners[0], src_corners[3]);
    let right_h = dist(src_corners[1], src_corners[2]);

    let dst_w = top_w.max(bot_w).round().max(1.0) as u32;
    let dst_h = left_h.max(right_h).round().max(1.0) as u32;
    limits.validate_image_dimensions(dst_w, dst_h)?;

    let dw_max = f64::from(dst_w.saturating_sub(1)).max(1.0);
    let dh_max = f64::from(dst_h.saturating_sub(1)).max(1.0);
    let dst_corners = [(0.0, 0.0), (dw_max, 0.0), (dw_max, dh_max), (0.0, dh_max)];

    // Inverse mapping `dst -> src` for artifact-free backward bilinear sampling.
    let inv_h = compute_homography(dst_corners, src_corners)?;

    let ch = image.format.channels();
    let mut out = vec![0_u8; dst_w as usize * dst_h as usize * ch];
    let bg = estimate_border_fill(image);
    let max_x = f64::from(image.width.saturating_sub(1));
    let max_y = f64::from(image.height.saturating_sub(1));

    for dy in 0..dst_h {
        if dy % 128 == 0 {
            cancel.check("perspective_warp_rows")?;
        }
        let v = f64::from(dy);
        let row_off = dy as usize * dst_w as usize * ch;
        for dx in 0..dst_w {
            let u = f64::from(dx);
            let px_off = row_off + dx as usize * ch;
            if let Some((sx, sy)) = inv_h.transform_point(u, v) {
                let cx = sx.clamp(0.0, max_x);
                let cy = sy.clamp(0.0, max_y);
                sample_bilinear_into(image, cx, cy, &mut out[px_off..px_off + ch]);
            } else {
                out[px_off..px_off + ch].copy_from_slice(&bg[..ch]);
            }
        }
    }

    let img = ImageBuffer::new(dst_w, dst_h, image.format, out, image.header.clone())?;
    Ok((img, inv_h))
}

/// Rectifies perspective keystone distortion cleanly by warping `quad` corners onto an upright
/// destination rectangle with bilinear resampling and `ResourceLimits` checks.
pub fn rectify_perspective(
    image: &ImageBuffer,
    quad: &PageQuad,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    let (img, _) = rectify_perspective_with_homography(image, quad, limits, cancel)?;
    Ok(img)
}

fn downsample_image_luma(image: &ImageBuffer, max_edge: u32) -> (usize, usize, Vec<u8>) {
    let w = image.width as usize;
    let h = image.height as usize;
    let me = max_edge.max(1) as usize;
    if w.max(h) <= me || w == 0 || h == 0 {
        return (w, h, image.to_gray8());
    }
    let scale = (me as f64) / (w.max(h) as f64);
    let dw = ((w as f64) * scale).round().max(1.0) as usize;
    let dh = ((h as f64) * scale).round().max(1.0) as usize;
    let ch = image.format.channels();
    let mut out = vec![0u8; dw * dh];

    for dy in 0..dh {
        let sy0 = (dy * h) / dh;
        let sy1 = (((dy + 1) * h) / dh).max(sy0 + 1).min(h);
        let y_step = ((sy1 - sy0) / 2).max(1);
        for dx in 0..dw {
            let sx0 = (dx * w) / dw;
            let sx1 = (((dx + 1) * w) / dw).max(sx0 + 1).min(w);
            let x_step = ((sx1 - sx0) / 2).max(1);
            let mut sum = 0u32;
            let mut cnt = 0u32;
            let mut sy = sy0;
            while sy < sy1 {
                let row_off = sy * w;
                let mut sx = sx0;
                while sx < sx1 {
                    let p = (row_off + sx) * ch;
                    let y_val = if ch >= 3 {
                        (u32::from(image.data[p]) * 77
                            + u32::from(image.data[p + 1]) * 150
                            + u32::from(image.data[p + 2]) * 29)
                            >> 8
                    } else {
                        u32::from(image.data[p])
                    };
                    sum += y_val;
                    cnt += 1;
                    sx += x_step;
                }
                sy += y_step;
            }
            out[dy * dw + dx] = (sum / cnt.max(1)) as u8;
        }
    }
    (dw, dh, out)
}

/// Estimates document skew angle (`-max_abs_angle_deg..=+max_abs_angle_deg`) via multi-scale
/// projection-profile variance maximization over dark foreground strokes.
pub fn estimate_skew_angle(
    image: &ImageBuffer,
    config: &DeskewConfig,
    cancel: &CancelToken,
) -> DocIntelResult<SkewEstimate> {
    cancel.check("skew_est_start")?;
    if !config.max_abs_angle_deg.is_finite() || !(1.0..=30.0).contains(&config.max_abs_angle_deg) {
        return Err(DocIntelError::invalid_input(
            "INVALID_SKEW_RANGE",
            "max_abs_angle_deg must be finite and within 1.0..=30.0",
        ));
    }
    if image.width < 16 || image.height < 16 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "skew estimation requires images at least 16x16 pixels",
        ));
    }

    let max_edge = config.analysis_max_edge_px.clamp(96, 768);
    let (w, h, gray) = downsample_image_luma(image, max_edge);

    // Focus strictly on sharp dark foreground strokes inside the inner frame using local
    // background subtraction (separable box mean), so smooth cast book-spine shadows or
    // dark page corners (`luma 120..165`) are never mistaken for foreground text ink and
    // cannot cause false ±15° rotations on upright scanned pages.
    let x_min = (w as f32 * 0.05) as usize;
    let x_max = (w as f32 * 0.95) as usize;
    let y_min = (h as f32 * 0.05) as usize;
    let y_max = (h as f32 * 0.95) as usize;

    let bg_radius = (w.min(h) / 24).clamp(5, 13);
    let local_bg = box_mean_gray8(&gray, w, h, bg_radius);
    let otsu = otsu_threshold(&gray);
    let global_cap = otsu.min(205);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;

    let mut ink_pts = Vec::new();
    for y in y_min..y_max {
        let row = y * w;
        for x in x_min..x_max {
            let p = gray[row + x];
            let bg = local_bg[row + x];
            if bg.saturating_sub(p) >= 18 && p <= global_cap {
                ink_pts.push((x as f32 - cx, y as f32 - cy));
            }
        }
    }

    if ink_pts.len() < 24 {
        // Fallback for ultra-low-contrast clean synthetic scans where local contrast is gentle.
        let ink_thresh = otsu.min(185);
        ink_pts.clear();
        for y in y_min..y_max {
            let row = y * w;
            for x in x_min..x_max {
                if gray[row + x] <= ink_thresh {
                    ink_pts.push((x as f32 - cx, y as f32 - cy));
                }
            }
        }
    }

    if ink_pts.len() < 24 {
        return Ok(SkewEstimate {
            skew_angle_deg: 0.0,
            confidence: 0.0,
            foreground_samples: ink_pts.len(),
        });
    }

    // Projection-profile skew estimation needs a horizontal baseline span >= 48px to resolve
    // sub-degree line tilt reliably; a single narrow glyph cluster (e.g. a 24px-wide token) has
    // internal stroke correlations that produce false non-zero peaks.
    let (mut min_dx, mut max_dx) = (f32::INFINITY, f32::NEG_INFINITY);
    for &(dx, _) in &ink_pts {
        if dx < min_dx {
            min_dx = dx;
        }
        if dx > max_dx {
            max_dx = dx;
        }
    }
    if (max_dx - min_dx) < 48.0 {
        return Ok(SkewEstimate {
            skew_angle_deg: 0.0,
            confidence: 0.0,
            foreground_samples: ink_pts.len(),
        });
    }

    // Subsample evenly up to ~10,000 ink pixels so evaluation stays sub-millisecond on any page.
    let stride = (ink_pts.len() / 10_000).max(1);
    let samples: Vec<(f32, f32)> = if stride > 1 {
        ink_pts.into_iter().step_by(stride).collect()
    } else {
        ink_pts
    };

    let diag = ((w as f32).powi(2) + (h as f32).powi(2)).sqrt().ceil() as usize + 8;
    let half_diag = diag as f32 * 0.5;

    // Coarse search: 0.5-degree increments across [-max_abs, +max_abs].
    let max_a = config.max_abs_angle_deg;
    let coarse_steps = ((max_a * 2.0) / 0.5).round() as i32;
    let mut best_coarse_deg = 0.0_f32;
    let mut best_coarse_score = -1.0_f64;
    let mut baseline_sum = 0.0_f64;
    let mut baseline_cnt = 0_usize;

    for s in 0..=coarse_steps {
        if s % 16 == 0 {
            cancel.check("skew_coarse_search")?;
        }
        let deg = -max_a + (s as f32) * 0.5;
        let score = projection_variance_score(&samples, deg, diag, half_diag);
        baseline_sum += score;
        baseline_cnt += 1;
        if score > best_coarse_score {
            best_coarse_score = score;
            best_coarse_deg = deg;
        }
    }

    // Fine search: 0.05-degree increments around best_coarse_deg ± 0.6 degrees.
    let fine_start = (best_coarse_deg - 0.6).max(-max_a);
    let fine_end = (best_coarse_deg + 0.6).min(max_a);
    let fine_steps = ((fine_end - fine_start) / 0.05).round() as i32;
    let mut fine_angles = Vec::with_capacity((fine_steps + 1) as usize);
    let mut fine_scores = Vec::with_capacity((fine_steps + 1) as usize);

    for s in 0..=fine_steps {
        let deg = fine_start + (s as f32) * 0.05;
        let score = projection_variance_score(&samples, deg, diag, half_diag);
        fine_angles.push(deg);
        fine_scores.push(score);
    }
    cancel.check("skew_fine_search")?;

    let (best_idx, &best_fine_score) = fine_scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .ok_or_else(|| DocIntelError::EngineFailure {
            subsystem: "image".to_string(),
            code: "SKEW_SEARCH_EMPTY".to_string(),
            detail: "no angle candidates evaluated".to_string(),
        })?;

    // Parabolic interpolation around peak bin for ~0.02-degree precision.
    let mut final_deg = fine_angles[best_idx];
    if best_idx > 0 && best_idx + 1 < fine_scores.len() {
        let y0 = fine_scores[best_idx - 1];
        let y1 = fine_scores[best_idx];
        let y2 = fine_scores[best_idx + 1];
        let denom = y0 - 2.0 * y1 + y2;
        if denom.abs() > 1e-9 {
            let delta = (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5) as f32;
            final_deg = (final_deg + delta * 0.05).clamp(-max_a, max_a);
        }
    }

    let score_at_zero = projection_variance_score(&samples, 0.0, diag, half_diag);
    let mean_score = (baseline_sum / (baseline_cnt.max(1) as f64)).max(1.0);
    let sharpness_ratio = ((best_fine_score / mean_score) - 1.0).max(0.0);
    let confidence = (sharpness_ratio / (sharpness_ratio + 0.5)).clamp(0.0, 0.99) as f32;

    // Preserve crisp upright pages when an off-zero variance ripple offers minimal gain over 0°,
    // and require a decisive peak (`>= 1.25x` over 0°) before applying large rotations (`> 6°`).
    let min_gain = if final_deg.abs() > 6.0 { 1.25 } else { 1.02 };
    if best_fine_score <= score_at_zero * min_gain {
        return Ok(SkewEstimate {
            skew_angle_deg: 0.0,
            confidence,
            foreground_samples: samples.len(),
        });
    }

    Ok(SkewEstimate {
        skew_angle_deg: final_deg,
        confidence,
        foreground_samples: samples.len(),
    })
}

/// Fast separable `O(W*H)` local box mean for shadow-immune foreground ink extraction.
fn box_mean_gray8(gray: &[u8], w: usize, h: usize, radius: usize) -> Vec<u8> {
    if w == 0 || h == 0 || radius == 0 {
        return gray.to_vec();
    }
    let mut horiz = vec![0u32; w * h];
    let mut prefix = vec![0u32; w + 1];
    for y in 0..h {
        let row = y * w;
        prefix[0] = 0;
        for x in 0..w {
            prefix[x + 1] = prefix[x] + u32::from(gray[row + x]);
        }
        for x in 0..w {
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius + 1).min(w);
            let cnt = (x1 - x0) as u32;
            horiz[row + x] = (prefix[x1] - prefix[x0]) / cnt.max(1);
        }
    }
    let mut out = vec![0u8; w * h];
    let mut col_prefix = vec![0u32; h + 1];
    for x in 0..w {
        col_prefix[0] = 0;
        for y in 0..h {
            col_prefix[y + 1] = col_prefix[y] + horiz[y * w + x];
        }
        for y in 0..h {
            let y0 = y.saturating_sub(radius);
            let y1 = (y + radius + 1).min(h);
            let cnt = (y1 - y0) as u32;
            out[y * w + x] = ((col_prefix[y1] - col_prefix[y0]) / cnt.max(1)).min(255) as u8;
        }
    }
    out
}

/// Estimates fine page skew and applies subpixel rotation (preserving canvas size & paper tone)
/// when `|skew_angle_deg| >= config.min_apply_angle_deg`.
pub fn deskew_image(
    image: &ImageBuffer,
    config: &DeskewConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<DeskewResult> {
    let estimate = estimate_skew_angle(image, config, cancel)?;
    if estimate.foreground_samples < 32
        || estimate.skew_angle_deg.abs() < config.min_apply_angle_deg
        || estimate.confidence < 0.15
    {
        return Ok(DeskewResult {
            image: image.clone(),
            estimate,
            applied_rotation: false,
        });
    }

    // Positive skew means tilted CW -> rotate CCW (-skew_angle_deg) to level text lines.
    let rotated = rotate_image_subpixel(image, -estimate.skew_angle_deg, limits, cancel)?;
    Ok(DeskewResult {
        image: rotated,
        estimate,
        applied_rotation: true,
    })
}

/// Rotates an [`ImageBuffer`] in-place around its geometric center by `angle_deg` clockwise in
/// screen coordinates (`-angle_deg` to deskew CW-tilted content), using bilinear interpolation and
/// background-matched edge fill.
pub fn rotate_image_subpixel(
    image: &ImageBuffer,
    angle_deg: f32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("image_rotate_start")?;
    if !angle_deg.is_finite() {
        return Err(DocIntelError::invalid_input(
            "INVALID_ROTATE_ANGLE",
            "rotation angle must be finite",
        ));
    }
    limits.validate_image_dimensions(image.width, image.height)?;

    let rad = f64::from(angle_deg).to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let cx = f64::from(image.width.saturating_sub(1)) * 0.5;
    let cy = f64::from(image.height.saturating_sub(1)) * 0.5;
    let max_x = f64::from(image.width.saturating_sub(1));
    let max_y = f64::from(image.height.saturating_sub(1));

    let ch = image.format.channels();
    let bg = estimate_border_fill(image);
    let mut out = vec![0_u8; image.width as usize * image.height as usize * ch];

    for dy in 0..image.height {
        if dy % 128 == 0 {
            cancel.check("image_rotate_rows")?;
        }
        let y_rel = f64::from(dy) - cy;
        let row_off = dy as usize * image.width as usize * ch;
        for dx in 0..image.width {
            let x_rel = f64::from(dx) - cx;
            // Inverse transform (screen coords: x right, y down):
            // dst -> src rotates by -angle_deg => [cos, sin; -sin, cos].
            let sx = x_rel * cos_a + y_rel * sin_a + cx;
            let sy = -x_rel * sin_a + y_rel * cos_a + cy;
            let px_off = row_off + dx as usize * ch;
            if sx >= 0.0 && sx <= max_x && sy >= 0.0 && sy <= max_y {
                sample_bilinear_into(image, sx, sy, &mut out[px_off..px_off + ch]);
            } else {
                out[px_off..px_off + ch].copy_from_slice(&bg[..ch]);
            }
        }
    }

    ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )
}

struct DewarpStrip {
    sx0: usize,
    sx1: usize,
    u_center: f64,
    is_outer_dense: bool,
}

struct StripLineObs {
    y_base_ds: f64,
    height_ds: usize,
    peak_density: f64,
}

struct BaselineRun {
    v_band: f64,
    samples: Vec<(f64, f64, f64)>, // (u_s, y_px, weight)
}

/// Estimates and corrects 2D cubic-in-X / linear-in-Y book-spine and outer-corner curl (`6.2.1`, `21.1.1`, `26.2.1`).
///
/// Samples shadow-adaptive text-line bottom baselines across `8..=10` equal-width macro strips
/// across page width (densified in `x < 0.18` and `x > 0.82`), fits a regularized 2D cubic-in-X /
/// linear-in-Y displacement surface `dy(x, y)` clamped strictly to `|dy| <= 0.04 * page_h`,
/// removes global rigid tilt cleanly, applies bilinear backward-mapping vertical unwarp
/// `src_y = y + dy(x, y)`, and returns the exact analytical inverse surface.
pub fn dewarp_book_spine(
    image: &ImageBuffer,
    config: &BookDewarpConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<BookDewarpResult> {
    cancel.check("book_dewarp_start")?;
    limits.validate_image_dimensions(image.width, image.height)?;
    let macro_strips = config.num_strips.clamp(8, 10);
    let w = image.width as usize;
    let h = image.height as usize;

    let clean_fallback = |max_curl: f32, r2: f32| BookDewarpResult {
        image: image.clone(),
        estimated_max_curl_px: max_curl,
        curve_fit_r2: r2,
        applied_dewarp: false,
        inverse_map: None,
    };

    if w < 96 || h < 64 {
        return Ok(clean_fallback(0.0, 0.0));
    }

    // Downsample luma up to ~720px longest edge (~1-2ms on A4 150 DPI) and build a
    // shadow-immune vertical high-pass foreground ink mask preserving outer corner text.
    let (ds_w, ds_h, ds_gray) = downsample_image_luma(image, 720);
    let scale_y = (h as f64) / (ds_h.max(1) as f64);
    let otsu = otsu_threshold(&ds_gray);
    let global_cap_sub45 = otsu.min(225).saturating_sub(45);
    let stroke_r = ((ds_h as f32) * 0.014).round().clamp(3.0, 8.0) as usize;
    let mut ds_ink = vec![0u8; ds_w * ds_h];
    for y in 0..ds_h {
        let ya = y.saturating_sub(stroke_r);
        let yb = (y + stroke_r).min(ds_h - 1);
        let row_off = y * ds_w;
        let row = &ds_gray[row_off..row_off + ds_w];
        let row_a = &ds_gray[ya * ds_w..ya * ds_w + ds_w];
        let row_b = &ds_gray[yb * ds_w..yb * ds_w + ds_w];
        for (dst, (&px, (&pa, &pb))) in ds_ink[row_off..row_off + ds_w]
            .iter_mut()
            .zip(row.iter().zip(row_a.iter().zip(row_b.iter())))
        {
            let local_band_floor = pa.min(pb);
            if local_band_floor.saturating_sub(px) >= 34
                || (px <= global_cap_sub45 && local_band_floor >= px + 14)
            {
                *dst = 1;
            }
        }
    }

    // Compute vertical column luma means to avoid sampling uncropped dark scanner borders,
    // while keeping bright/lightly shaded outer corner text margins (`x < 0.18` & `x > 0.82`).
    let mut col_mean_luma = vec![255.0_f32; ds_w];
    let ds_h_f = (ds_h.max(1)) as f32;
    for x in 0..ds_w {
        let mut sum = 0u32;
        for y in 0..ds_h {
            sum += u32::from(ds_gray[y * ds_w + x]);
        }
        col_mean_luma[x] = (sum as f32) / ds_h_f;
    }

    let strips = build_dewarp_strips(ds_w, macro_strips, &col_mean_luma);
    if strips.len() < 6 || ds_h < 36 {
        return Ok(clean_fallback(0.0, 0.0));
    }

    let mut strip_obs: Vec<Vec<StripLineObs>> = Vec::with_capacity(strips.len());
    for st in &strips {
        cancel.check("book_dewarp_strip")?;
        strip_obs.push(detect_strip_text_baselines(
            &ds_ink, ds_w, ds_h, st.sx0, st.sx1,
        ));
    }

    let mut runs = trace_text_line_baseline_runs(&strips, &strip_obs, ds_h, h);
    if runs.len() < 2 {
        let fallback_runs = trace_band_correlation_fallback(
            &ds_ink,
            ds_w,
            ds_h,
            h,
            scale_y,
            &strips,
            config.max_curl_height_ratio.clamp(0.005, 0.04),
            config.min_strip_correlation,
            cancel,
        )?;
        if runs.is_empty() || fallback_runs.len() > runs.len() {
            runs = fallback_runs;
        }
    }
    if runs.is_empty() {
        return Ok(clean_fallback(0.0, 0.0));
    }

    // Solve within-run-centered regularized 2D regression separating global rigid tilt `alpha * u`
    // from pure 2D cubic-in-X / linear-in-Y baseline curl `[u^2, u^3, u*v, u^2*v, u^3*v]`.
    let (total_samples, total_w, v_spread) = {
        let mut cnt = 0usize;
        let mut tw = 0.0f64;
        let mut vmin = f64::INFINITY;
        let mut vmax = f64::NEG_INFINITY;
        for run in &runs {
            cnt += run.samples.len();
            vmin = vmin.min(run.v_band);
            vmax = vmax.max(run.v_band);
            for &(_, _, wt) in &run.samples {
                tw += wt;
            }
        }
        (cnt, tw, (vmax - vmin).max(0.0))
    };
    if total_samples < 8 || total_w <= 2.0 {
        return Ok(clean_fallback(0.0, 0.0));
    }

    let use_2d_v = runs.len() >= 3 && v_spread >= 0.25;
    let fit_surface_over_runs = |active_runs: &[&BaselineRun]| -> Option<([f64; 6], f64, f64)> {
        let mut mat = [[0.0f64; 7]; 6];
        let mut centered_obs: Vec<(f64, [f64; 6], f64, usize)> = Vec::new();
        let mut tw = 0.0f64;
        for (r_i, run) in active_runs.iter().enumerate() {
            let mut w_sum = 0.0f64;
            let mut y_sum = 0.0f64;
            let mut x_sum = [0.0f64; 6];
            let mut row_feats: Vec<([f64; 6], f64, f64)> = Vec::with_capacity(run.samples.len());
            let v = if use_2d_v { run.v_band } else { 0.0 };

            for &(u, y, wt) in &run.samples {
                let u2 = u * u;
                let u3 = u2 * u;
                let feat = [u, u2, u3, u * v, u2 * v, u3 * v];
                w_sum += wt;
                y_sum += wt * y;
                for j in 0..6 {
                    x_sum[j] += wt * feat[j];
                }
                row_feats.push((feat, y, wt));
            }
            if w_sum <= 1e-6 {
                continue;
            }
            tw += w_sum;
            let y_bar = y_sum / w_sum;
            let mut x_bar = [0.0f64; 6];
            for j in 0..6 {
                x_bar[j] = x_sum[j] / w_sum;
            }
            for (feat, y, wt) in row_feats {
                let yc = y - y_bar;
                let mut xc = [0.0f64; 6];
                for j in 0..6 {
                    xc[j] = feat[j] - x_bar[j];
                }
                for r in 0..6 {
                    for c in 0..6 {
                        mat[r][c] += wt * xc[r] * xc[c];
                    }
                    mat[r][6] += wt * xc[r] * yc;
                }
                centered_obs.push((yc, xc, wt, r_i));
            }
        }
        if tw <= 2.0 || centered_obs.len() < 8 {
            return None;
        }
        // Light Tikhonov regularization prevents outer-edge cubic overshoot while cleanly preserving curl.
        mat[1][1] += tw * 4e-5;
        mat[2][2] += tw * 6e-5;
        let ridge_v1 = if use_2d_v { tw * 1.5e-4 } else { tw * 1e4 };
        let ridge_v3 = if use_2d_v && v_spread >= 0.35 {
            tw * 3e-4
        } else if use_2d_v {
            tw * 1.2e-3
        } else {
            tw * 1e4
        };
        mat[3][3] += ridge_v1;
        mat[4][4] += ridge_v1;
        mat[5][5] += ridge_v3;

        let beta = solve_linear_system_6(mat)?;
        let alpha_rigid = beta[0];
        let theta = [beta[1], beta[2], beta[3], beta[4], beta[5]];
        let mut ss_res = 0.0f64;
        let mut ss_tot = 0.0f64;
        for &(yc, xc, wt, _) in &centered_obs {
            let pure_y = yc - alpha_rigid * xc[0];
            let mut pred = 0.0f64;
            for j in 0..5 {
                pred += theta[j] * xc[j + 1];
            }
            ss_res += wt * (pure_y - pred).powi(2);
            ss_tot += wt * pure_y * pure_y;
        }
        let r2 = if ss_tot > 1e-9 {
            (1.0 - ss_res / ss_tot).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((beta, r2, ss_tot))
    };

    let all_refs: Vec<&BaselineRun> = runs.iter().collect();
    let Some((mut beta, mut r2, _)) = fit_surface_over_runs(&all_refs) else {
        return Ok(clean_fallback(0.0, 0.0));
    };

    // IRLS outlier-run trimming: when diagram/figure lines inject outlier tracks (`r2 < 0.78`),
    // prune the worst-fitting minority tracks so true text baselines govern the surface cleanly.
    if (r2 as f32) < config.min_curve_r2.max(0.76) && runs.len() >= 5 {
        let mut run_rmses: Vec<(usize, f64)> = Vec::with_capacity(runs.len());
        let alpha = beta[0];
        let th = [beta[1], beta[2], beta[3], beta[4], beta[5]];
        for (ri, run) in runs.iter().enumerate() {
            let v = if use_2d_v { run.v_band } else { 0.0 };
            let mut w_sum = 0.0f64;
            let mut y_sum = 0.0f64;
            let mut p_sum = 0.0f64;
            let mut pts = Vec::with_capacity(run.samples.len());
            for &(u, y, wt) in &run.samples {
                let u2 = u * u;
                let u3 = u2 * u;
                let pred =
                    alpha * u + th[0] * u2 + th[1] * u3 + v * (th[2] * u + th[3] * u2 + th[4] * u3);
                w_sum += wt;
                y_sum += wt * y;
                p_sum += wt * pred;
                pts.push((y, pred, wt));
            }
            if w_sum > 1e-6 {
                let dy_bar = y_sum / w_sum;
                let dp_bar = p_sum / w_sum;
                let mse = pts
                    .iter()
                    .map(|&(y, p, wt)| wt * ((y - dy_bar) - (p - dp_bar)).powi(2))
                    .sum::<f64>()
                    / w_sum;
                run_rmses.push((ri, mse.sqrt()));
            }
        }
        if run_rmses.len() >= 5 {
            let mut sorted_errs: Vec<f64> = run_rmses.iter().map(|x| x.1).collect();
            sorted_errs.sort_by(f64::total_cmp);
            let med_err = sorted_errs[sorted_errs.len() / 2].max(0.6);
            let cap_keep = (runs.len() * 3) / 4; // drop at most 25% outlier tracks
            let mut inliers: Vec<&BaselineRun> = run_rmses
                .iter()
                .filter(|&&(_, err)| err <= med_err * 2.15)
                .map(|&(ri, _)| &runs[ri])
                .collect();
            if inliers.len() < cap_keep.max(4) {
                run_rmses.sort_by(|a, b| a.1.total_cmp(&b.1));
                inliers = run_rmses
                    .iter()
                    .take(cap_keep.max(4))
                    .map(|&(ri, _)| &runs[ri])
                    .collect();
            }
            if inliers.len() >= 4 && inliers.len() < runs.len() {
                if let Some((b2, r2_2, _)) = fit_surface_over_runs(&inliers) {
                    if r2_2 > r2 {
                        beta = b2;
                        r2 = r2_2;
                    }
                }
            }
        }
    }

    let theta = [beta[1], beta[2], beta[3], beta[4], beta[5]];

    // Center the 2D displacement field vertically to preserve page framing inside `[0..h]`.
    let eval_curl = |u: f64, v: f64| -> f64 {
        let u2 = u * u;
        let u3 = u2 * u;
        theta[0] * u2 + theta[1] * u3 + v * (theta[2] * u + theta[3] * u2 + theta[4] * u3)
    };
    let mut grid_mean = 0.0f64;
    for gi in -2..=2 {
        for gj in -2..=2 {
            grid_mean += eval_curl((gi as f64) * 0.4, (gj as f64) * 0.4);
        }
    }
    grid_mean /= 25.0;

    let clamp_ratio = f64::from(config.max_curl_height_ratio.clamp(0.005, 0.04));
    let max_allowed = (h as f64) * clamp_ratio;
    let mut p0 = Vec::with_capacity(w);
    let mut p1 = Vec::with_capacity(w);
    let mut max_abs_curl = 0.0f64;

    for dx in 0..w {
        let u = 2.0 * ((dx as f64 + 0.5) / (w as f64)) - 1.0;
        let u2 = u * u;
        let u3 = u2 * u;
        let c0 = theta[0] * u2 + theta[1] * u3 - grid_mean;
        let c1 = theta[2] * u + theta[3] * u2 + theta[4] * u3;
        for &v_sample in &[-1.0f64, 0.0, 1.0] {
            let s_val = (c0 + v_sample * c1).clamp(-max_allowed, max_allowed);
            max_abs_curl = max_abs_curl.max(s_val.abs());
        }
        p0.push(c0);
        p1.push(c1);
    }

    if (max_abs_curl as f32) < config.min_apply_curl_px || (r2 as f32) < config.min_curve_r2 {
        return Ok(clean_fallback(max_abs_curl as f32, r2 as f32));
    }

    let h_f = h as f64;
    let surface = EdgeCornerDewarpSurface {
        image_width_px: image.width,
        image_height_px: image.height,
        p0_norm: [-grid_mean / h_f, 0.0, theta[0] / h_f, theta[1] / h_f],
        p1_norm: [0.0, theta[2] / h_f, theta[3] / h_f, theta[4] / h_f],
        max_curl_ratio: clamp_ratio,
    };

    // Fast 2D bilinear backward-mapping vertical unwarp `src_y = y + dy(x, y)`.
    let ch = image.format.channels();
    let bg = estimate_border_fill(image);
    let max_y_f = f64::from(image.height.saturating_sub(1));
    let mut out = vec![0u8; w * h * ch];

    for dy in 0..h {
        if dy % 128 == 0 {
            cancel.check("book_dewarp_resample")?;
        }
        let v = 2.0 * ((dy as f64 + 0.5) / h_f) - 1.0;
        let row_off = dy * w * ch;
        let dy_f = dy as f64;
        for dx in 0..w {
            let shift_y = (p0[dx] + v * p1[dx]).clamp(-max_allowed, max_allowed);
            let sy = dy_f + shift_y;
            let px_off = row_off + dx * ch;
            if sy >= 0.0 && sy <= max_y_f {
                sample_bilinear_into(image, dx as f64, sy, &mut out[px_off..px_off + ch]);
            } else {
                out[px_off..px_off + ch].copy_from_slice(&bg[..ch]);
            }
        }
    }

    let dewarped = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;
    Ok(BookDewarpResult {
        image: dewarped,
        estimated_max_curl_px: max_abs_curl as f32,
        curve_fit_r2: r2 as f32,
        applied_dewarp: true,
        inverse_map: Some(surface),
    })
}

/// Builds `8..=10` equal-width macro strips across the active page width while subdividing the
/// outer edge regions (`x < 0.18` and `x > 0.82`) into denser narrow strips to lock corner curl.
fn build_dewarp_strips(
    ds_w: usize,
    macro_strips: usize,
    col_mean_luma: &[f32],
) -> Vec<DewarpStrip> {
    if ds_w < 32 {
        return Vec::new();
    }
    // Trim only genuinely dark outer scanner margins (`< 110` luma within 4% edges) so edge text remains in-bounds.
    let edge_cap = (ds_w / 24).max(1);
    let mut x_start = (ds_w / 60).max(1);
    while x_start < edge_cap && col_mean_luma[x_start] < 110.0 {
        x_start += 1;
    }
    let mut x_end = ds_w.saturating_sub((ds_w / 60).max(1));
    while x_end > ds_w.saturating_sub(edge_cap) && col_mean_luma[x_end - 1] < 110.0 {
        x_end = x_end.saturating_sub(1);
    }
    let span_w = x_end.saturating_sub(x_start);
    if span_w < macro_strips * 3 {
        return Vec::new();
    }

    let mut strips = Vec::with_capacity(macro_strips + 6);
    for s in 0..macro_strips {
        let sx0 = x_start + (s * span_w) / macro_strips;
        let sx1 = x_start + ((s + 1) * span_w) / macro_strips;
        if sx1.saturating_sub(sx0) < 4 {
            continue;
        }
        let x0_norm = (sx0 as f64) / (ds_w as f64);
        let x1_norm = (sx1 as f64) / (ds_w as f64);
        let overlaps_left_outer = x0_norm < 0.18;
        let overlaps_right_outer = x1_norm > 0.82;
        if (overlaps_left_outer || overlaps_right_outer) && sx1 - sx0 >= 8 {
            let mid = (sx0 + sx1) / 2;
            for &(sub_x0, sub_x1) in &[(sx0, mid), (mid, sx1)] {
                if sub_x1.saturating_sub(sub_x0) >= 3 {
                    let cx = 0.5 * ((sub_x0 + sub_x1) as f64);
                    let x_norm = cx / (ds_w as f64);
                    let mean_luma = col_mean_luma[sub_x0..sub_x1].iter().copied().sum::<f32>()
                        / ((sub_x1 - sub_x0) as f32);
                    if mean_luma >= 95.0 {
                        strips.push(DewarpStrip {
                            sx0: sub_x0,
                            sx1: sub_x1,
                            u_center: 2.0 * x_norm - 1.0,
                            is_outer_dense: !(0.18..=0.82).contains(&x_norm),
                        });
                    }
                }
            }
        } else {
            let cx = 0.5 * ((sx0 + sx1) as f64);
            let x_norm = cx / (ds_w as f64);
            strips.push(DewarpStrip {
                sx0,
                sx1,
                u_center: 2.0 * x_norm - 1.0,
                is_outer_dense: !(0.18..=0.82).contains(&x_norm),
            });
        }
    }
    strips
}

/// Detects individual horizontal text-line segments inside strip `[sx0..sx1]` and computes each
/// line's sub-pixel bottom baseline coordinate.
fn detect_strip_text_baselines(
    ds_ink: &[u8],
    ds_w: usize,
    ds_h: usize,
    sx0: usize,
    sx1: usize,
) -> Vec<StripLineObs> {
    let sw = sx1.saturating_sub(sx0).max(1) as f64;
    let mut raw_d = vec![0.0f64; ds_h];
    for y in 0..ds_h {
        let row = &ds_ink[y * ds_w + sx0..y * ds_w + sx1];
        let count = row.iter().map(|&v| usize::from(v)).sum::<usize>();
        raw_d[y] = (count as f64) / sw;
    }

    let mut smooth_d = vec![0.0f64; ds_h];
    for y in 1..ds_h.saturating_sub(1) {
        smooth_d[y] = 0.20 * raw_d[y - 1] + 0.60 * raw_d[y] + 0.20 * raw_d[y + 1];
    }

    let y_min = (ds_h / 45).max(1);
    let y_max = ds_h.saturating_sub((ds_h / 45).max(1));
    let max_text_h = ((ds_h as f64) * 0.036).round().max(14.0) as usize;

    let mut active_runs: Vec<(usize, usize)> = Vec::new();
    let mut y = y_min;
    while y < y_max {
        if smooth_d[y] >= 0.045 || raw_d[y] >= 0.06 {
            let start = y;
            let mut end = y + 1;
            while end < y_max {
                let active_row = smooth_d[end] >= 0.045 || raw_d[end] >= 0.06;
                let bridge_gap = end + 1 < y_max
                    && (smooth_d[end + 1] >= 0.06 || raw_d[end + 1] >= 0.08)
                    && (end + 1 - start) < max_text_h;
                if active_row || bridge_gap {
                    end += 1;
                } else {
                    break;
                }
            }
            active_runs.push((start, end));
            y = end;
        } else {
            y += 1;
        }
    }

    let mut obs = Vec::new();
    for (r0, r1) in active_runs {
        let bh = r1.saturating_sub(r0);
        if bh < 2 || bh > max_text_h {
            continue;
        }
        let mut peak_y = r0;
        let mut peak_val = 0.0f64;
        let mut sum_d = 0.0f64;
        for row_y in r0..r1 {
            sum_d += raw_d[row_y];
            if smooth_d[row_y] > peak_val {
                peak_val = smooth_d[row_y];
                peak_y = row_y;
            }
        }
        let mean_d = sum_d / (bh as f64);
        if peak_val < 0.09 || (bh <= 2 && mean_d > 0.90) {
            continue;
        }

        // Interpolate the lower crossing of `0.28 * peak_val` for sub-pixel bottom baseline stability.
        let thresh = peak_val * 0.28;
        let mut yb = peak_y;
        for row_y in (peak_y..r1).rev() {
            if smooth_d[row_y] >= thresh {
                yb = row_y;
                break;
            }
        }
        let cur_v = smooth_d[yb];
        let next_v = if yb + 1 < ds_h { smooth_d[yb + 1] } else { 0.0 };
        let frac = if cur_v > next_v && cur_v >= thresh && next_v < thresh {
            ((cur_v - thresh) / (cur_v - next_v).max(1e-5)).clamp(0.0, 1.0)
        } else {
            0.5
        };
        obs.push(StripLineObs {
            y_base_ds: (yb as f64) + frac,
            height_ds: bh,
            peak_density: peak_val,
        });
    }
    obs
}

/// Traces continuous text-line baseline polylines across the ordered strips, prioritizing smooth
/// predicted extrapolation into steep outer corners (`x < 0.18` and `x > 0.82`).
fn trace_text_line_baseline_runs(
    strips: &[DewarpStrip],
    strip_obs: &[Vec<StripLineObs>],
    ds_h: usize,
    h_full: usize,
) -> Vec<BaselineRun> {
    struct OpenTrack {
        last_strip: usize,
        points: Vec<(usize, f64, f64, f64)>, // (strip_idx, u, y_full_px, weight)
    }

    let scale_y = (h_full as f64) / (ds_h.max(1) as f64);
    let max_step_base = (0.022 * (h_full as f64)).max(6.0);
    let mut tracks: Vec<OpenTrack> = Vec::new();
    let mut completed: Vec<OpenTrack> = Vec::new();

    for (s_idx, obs_list) in strip_obs.iter().enumerate() {
        let u_s = strips[s_idx].u_center;
        let outer_boost = if strips[s_idx].is_outer_dense {
            1.35
        } else {
            1.0
        };
        let mut active_indices: Vec<usize> = Vec::new();
        let mut next_tracks: Vec<OpenTrack> = Vec::new();
        for tr in tracks.drain(..) {
            if s_idx.saturating_sub(tr.last_strip) <= 2 {
                active_indices.push(next_tracks.len());
                next_tracks.push(tr);
            } else {
                completed.push(tr);
            }
        }
        tracks = next_tracks;

        let mut cand_pairs: Vec<(f64, usize, usize)> = Vec::new();
        for &t_idx in &active_indices {
            let tr = &tracks[t_idx];
            let (_, last_u, last_y, _) = tr.points[tr.points.len() - 1];
            let du = (u_s - last_u).abs().max(0.02);
            let slope = if tr.points.len() >= 2 {
                let (_, prev_u, prev_y, _) = tr.points[tr.points.len() - 2];
                let d_prev_u = (last_u - prev_u).max(0.02);
                ((last_y - prev_y) / d_prev_u)
                    .clamp(-0.18 * (h_full as f64), 0.18 * (h_full as f64))
            } else {
                0.0
            };
            let y_pred = last_y + slope * (u_s - last_u);
            let gap = s_idx.saturating_sub(tr.last_strip);
            let tol = max_step_base * (du / 0.12).clamp(0.45, 1.55) * (gap as f64);

            for (o_idx, ob) in obs_list.iter().enumerate() {
                let cand_y = ob.y_base_ds * scale_y;
                let err_pred = (cand_y - y_pred).abs();
                let err_raw = (cand_y - last_y).abs();
                if err_pred <= tol || err_raw <= tol * 0.85 {
                    let prev_h = ((tr.points[tr.points.len() - 1].2 / scale_y) as isize).abs();
                    let _ = prev_h;
                    cand_pairs.push((err_pred + 0.15 * err_raw, t_idx, o_idx));
                }
            }
        }
        cand_pairs.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut used_track = vec![false; tracks.len()];
        let mut used_obs = vec![false; obs_list.len()];
        for (_, t_idx, o_idx) in cand_pairs {
            if used_track[t_idx] || used_obs[o_idx] {
                continue;
            }
            used_track[t_idx] = true;
            used_obs[o_idx] = true;
            let ob = &obs_list[o_idx];
            let wt = (ob.peak_density.clamp(0.15, 1.0) * 0.9 + 0.1)
                * outer_boost
                * (1.0 / (1.0 + 0.04 * (ob.height_ds as f64)));
            tracks[t_idx].last_strip = s_idx;
            tracks[t_idx]
                .points
                .push((s_idx, u_s, ob.y_base_ds * scale_y, wt));
        }

        for (o_idx, ob) in obs_list.iter().enumerate() {
            if !used_obs[o_idx] {
                let wt = (ob.peak_density.clamp(0.15, 1.0) * 0.9 + 0.1) * outer_boost;
                tracks.push(OpenTrack {
                    last_strip: s_idx,
                    points: vec![(s_idx, u_s, ob.y_base_ds * scale_y, wt)],
                });
            }
        }
    }
    completed.extend(tracks);

    let mut runs = Vec::new();
    for tr in completed {
        if tr.points.len() < 5 {
            continue;
        }
        let samples: Vec<(f64, f64, f64)> = tr
            .points
            .iter()
            .map(|&(_, u, y_px, wt)| (u, y_px, wt))
            .collect();
        let u_span = samples
            .last()
            .and_then(|last| samples.first().map(|first| (last.0 - first.0).abs()))
            .unwrap_or(0.0);
        if u_span < 0.48 || !run_fits_smooth_baseline_curve(&samples) {
            continue;
        }
        let mean_y_px = samples.iter().map(|s| s.1).sum::<f64>() / (samples.len() as f64);
        let v_band = (2.0 * (mean_y_px / (h_full.max(1) as f64)) - 1.0).clamp(-1.0, 1.0);
        runs.push(BaselineRun { v_band, samples });
    }
    runs
}

#[allow(clippy::too_many_arguments)]
fn trace_band_correlation_fallback(
    ds_ink: &[u8],
    ds_w: usize,
    ds_h: usize,
    _h_full: usize,
    scale_y: f64,
    strips: &[DewarpStrip],
    max_curl_ratio: f32,
    min_strip_correlation: f32,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<BaselineRun>> {
    let num_strips = strips.len();
    let num_bands = 5usize;
    let band_h = ((ds_h as f32) * 0.28)
        .round()
        .clamp(28.0, ds_h as f32 * 0.55) as usize;
    let band_top_min = ds_h / 25;
    let band_bot_max = ds_h.saturating_sub(ds_h / 25).max(band_top_min + band_h);
    let span_band_y = band_bot_max.saturating_sub(band_top_min + band_h);
    let band_pad = ((ds_h as f32) * max_curl_ratio / 3.2)
        .round()
        .clamp(2.0, 12.0) as isize;
    let band_pad = band_pad.min(((band_h as isize) - 10).max(1) / 3);
    if band_pad < 2 || num_strips < 5 {
        return Ok(Vec::new());
    }

    let min_link_corr = f64::from(min_strip_correlation) * 0.90;
    let mut runs = Vec::new();
    for b in 0..num_bands {
        cancel.check("book_dewarp_band_fallback")?;
        let y0_b = if num_bands > 1 {
            band_top_min + (b * span_band_y) / (num_bands - 1)
        } else {
            band_top_min
        };
        let y1_b = (y0_b + band_h).min(ds_h);
        let bh = y1_b.saturating_sub(y0_b);
        if bh < (band_pad as usize) * 2 + 8 {
            continue;
        }
        let v_band = 2.0 * (0.5 * ((y0_b + y1_b) as f64) / (ds_h as f64)) - 1.0;

        let mut strip_profiles = Vec::with_capacity(num_strips);
        let mut strip_active = Vec::with_capacity(num_strips);
        let mut strip_means = Vec::with_capacity(num_strips);
        for st in strips {
            let sw = st.sx1.saturating_sub(st.sx0).max(1) as f32;
            let mut prof = vec![0.0f32; bh];
            let mut sum = 0.0f64;
            let mut sum2 = 0.0f64;
            for (local_y, row_acc) in prof.iter_mut().enumerate() {
                let row =
                    &ds_ink[(y0_b + local_y) * ds_w + st.sx0..(y0_b + local_y) * ds_w + st.sx1];
                let density = (row.iter().map(|&v| u32::from(v)).sum::<u32>() as f32) / sw;
                *row_acc = density;
                let d64 = f64::from(density);
                sum += d64;
                sum2 += d64 * d64;
            }
            let mean = sum / (bh as f64);
            let var = (sum2 / (bh as f64) - mean * mean).max(0.0);
            strip_means.push(mean);
            strip_active.push((0.004..=0.45).contains(&mean) && var.sqrt() >= 0.014);
            strip_profiles.push(prof);
        }

        let bp = band_pad as usize;
        let mut s = 0usize;
        while s + 1 < num_strips {
            if !strip_active[s] {
                s += 1;
                continue;
            }
            let mut cur_y = 0.0f64;
            let mut run_samples = vec![(strips[s].u_center, 0.0, 1.0)];
            while s + 1 < num_strips && strip_active[s] && strip_active[s + 1] {
                let (best_corr, refined_dy) = correlate_adjacent_strip_profiles(
                    &strip_profiles[s],
                    strip_means[s] as f32,
                    &strip_profiles[s + 1],
                    strip_means[s + 1] as f32,
                    bp,
                    band_pad,
                );
                if best_corr < min_link_corr {
                    break;
                }
                cur_y += refined_dy * scale_y;
                run_samples.push((strips[s + 1].u_center, cur_y, best_corr));
                s += 1;
            }
            if run_samples.len() >= 5 {
                let u_span = run_samples
                    .last()
                    .and_then(|last| run_samples.first().map(|first| (last.0 - first.0).abs()))
                    .unwrap_or(0.0);
                run_samples[0].2 = run_samples[1].2;
                if u_span >= 0.45 && run_fits_smooth_baseline_curve(&run_samples) {
                    runs.push(BaselineRun {
                        v_band,
                        samples: run_samples,
                    });
                }
            }
            s += 1;
        }
    }
    Ok(runs)
}

fn correlate_adjacent_strip_profiles(
    a: &[f32],
    ma: f32,
    b: &[f32],
    mb: f32,
    bp: usize,
    max_step: isize,
) -> (f64, f64) {
    let len = a.len();
    let mut best_dy = 0isize;
    let mut best_corr = -1.0f64;
    let mut zero_corr = 0.0f64;
    let mut corr_scores = Vec::with_capacity((2 * max_step + 1) as usize);

    for dy in -max_step..=max_step {
        let b_start = (bp as isize + dy) as usize;
        let b_end = (len as isize - bp as isize + dy) as usize;
        let mut num = 0.0f64;
        let mut da2 = 0.0f64;
        let mut db2 = 0.0f64;
        for (&av, &bv) in a[bp..(len - bp)].iter().zip(b[b_start..b_end].iter()) {
            let va = f64::from(av - ma);
            let vb = f64::from(bv - mb);
            num += va * vb;
            da2 += va * va;
            db2 += vb * vb;
        }
        let denom = (da2 * db2).sqrt();
        let corr = if denom > 1e-6 { num / denom } else { 0.0 };
        if dy == 0 {
            zero_corr = corr;
        }
        corr_scores.push((dy, corr));
        if corr > best_corr {
            best_corr = corr;
            best_dy = dy;
        }
    }

    let mut refined_dy = best_dy as f64;
    if let Some(pos) = corr_scores.iter().position(|&(d, _)| d == best_dy) {
        if pos > 0 && pos + 1 < corr_scores.len() {
            let c0 = corr_scores[pos - 1].1;
            let c1 = corr_scores[pos].1;
            let c2 = corr_scores[pos + 1].1;
            let den = c0 - 2.0 * c1 + c2;
            if den < -1e-5 && (best_dy != 0 || (c1 < 0.992 && (c0 - c2).abs() >= 0.015)) {
                refined_dy += (0.5 * (c0 - c2) / den).clamp(-0.5, 0.5);
            }
        }
    }
    if best_dy != 0 && best_corr <= zero_corr + 0.005 {
        refined_dy = 0.0;
    }
    (best_corr, refined_dy)
}

fn run_fits_smooth_baseline_curve(samples: &[(f64, f64, f64)]) -> bool {
    let n = samples.len();
    if n < 4 {
        return false;
    }
    let u: Vec<f64> = samples.iter().map(|s| s.0).collect();
    let y: Vec<f64> = samples.iter().map(|s| s.1).collect();
    let w: Vec<f64> = samples.iter().map(|s| s.2).collect();
    let Some(coeffs) = fit_weighted_cubic_polynomial(&u, &y, &w) else {
        return true;
    };
    let mut w_sum = 0.0f64;
    let mut y_sum = 0.0f64;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for (&yi, &wi) in y.iter().zip(w.iter()) {
        w_sum += wi;
        y_sum += wi * yi;
        y_min = y_min.min(yi);
        y_max = y_max.max(yi);
    }
    if (y_max - y_min) < 2.2 || w_sum <= 0.0 {
        return true;
    }
    let mean_y = y_sum / w_sum;
    let mut ss_res = 0.0f64;
    let mut ss_tot = 0.0f64;
    for ((&ui, &yi), &wi) in u.iter().zip(y.iter()).zip(w.iter()) {
        let pred = coeffs[0] + ui * (coeffs[1] + ui * (coeffs[2] + ui * coeffs[3]));
        ss_res += wi * (yi - pred).powi(2);
        ss_tot += wi * (yi - mean_y).powi(2);
    }
    ss_tot <= 1e-6 || (1.0 - ss_res / ss_tot) >= 0.42
}

fn solve_linear_system_6(mut mat: [[f64; 7]; 6]) -> Option<[f64; 6]> {
    for col in 0..6 {
        let mut pivot_row = col;
        let mut max_val = mat[col][col].abs();
        for (r, row) in mat.iter().enumerate().skip(col + 1) {
            if row[col].abs() > max_val {
                max_val = row[col].abs();
                pivot_row = r;
            }
        }
        if max_val <= 1e-10 || !max_val.is_finite() {
            return None;
        }
        if pivot_row != col {
            mat.swap(col, pivot_row);
        }
        let pivot = mat[col][col];
        for val in &mut mat[col][col..7] {
            *val /= pivot;
        }
        for r in 0..6 {
            if r == col {
                continue;
            }
            let factor = mat[r][col];
            if factor.abs() <= 1e-12 {
                continue;
            }
            for c in col..7 {
                mat[r][c] -= factor * mat[col][c];
            }
        }
    }
    Some([
        mat[0][6], mat[1][6], mat[2][6], mat[3][6], mat[4][6], mat[5][6],
    ])
}

fn fit_weighted_cubic_polynomial(u: &[f64], y: &[f64], w: &[f64]) -> Option<[f64; 4]> {
    let mut mat = [[0.0f64; 5]; 4];
    for ((&ui, &yi), &wi) in u.iter().zip(y.iter()).zip(w.iter()) {
        if wi <= 0.0 {
            continue;
        }
        let basis = [1.0, ui, ui * ui, ui * ui * ui];
        for r in 0..4 {
            for c in 0..4 {
                mat[r][c] += wi * basis[r] * basis[c];
            }
            mat[r][4] += wi * basis[r] * yi;
        }
    }

    for col in 0..4 {
        let mut pivot_row = col;
        let mut max_val = mat[col][col].abs();
        for (r, row) in mat.iter().enumerate().skip(col + 1) {
            if row[col].abs() > max_val {
                max_val = row[col].abs();
                pivot_row = r;
            }
        }
        if max_val <= 1e-9 || !max_val.is_finite() {
            return None;
        }
        if pivot_row != col {
            mat.swap(col, pivot_row);
        }
        let pivot = mat[col][col];
        for val in &mut mat[col][col..5] {
            *val /= pivot;
        }
        for r in 0..4 {
            if r == col {
                continue;
            }
            let factor = mat[r][col];
            if factor.abs() <= 1e-12 {
                continue;
            }
            for c in col..5 {
                mat[r][c] -= factor * mat[col][c];
            }
        }
    }

    Some([mat[0][4], mat[1][4], mat[2][4], mat[3][4]])
}

/// Evaluates horizontal projection profile variance for candidate clockwise skew `deg`.
///
/// Testing candidate skew `deg`: applies counter-clockwise deskew rotation by `-deg` (`rad = -deg`),
/// so when `deg == true_cw_skew`, horizontal lines align into sharp row peaks maximizing sum of squares.
fn projection_variance_score(samples: &[(f32, f32)], deg: f32, diag: usize, half_diag: f32) -> f64 {
    let rad = (-deg).to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();

    let mut bins = vec![0_u32; diag];
    for &(dx, dy) in samples {
        let y_rot = dx * sin_a + dy * cos_a + half_diag;
        let bin = y_rot.round() as isize;
        if bin >= 0 && (bin as usize) < diag {
            bins[bin as usize] += 1;
        }
    }

    let mut energy = 0.0_f64;
    for w in bins.windows(2) {
        let b0 = f64::from(w[0]);
        let diff = f64::from(w[1]) - b0;
        energy += b0 * b0 + 0.35 * diff * diff;
    }
    energy
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt()
}

fn sample_bilinear_into(image: &ImageBuffer, sx: f64, sy: f64, dst_px: &mut [u8]) {
    let ch = image.format.channels();
    let w = image.width as usize;
    let x0 = sx.floor() as usize;
    let y0 = sy.floor() as usize;
    let x1 = (x0 + 1).min(image.width as usize - 1);
    let y1 = (y0 + 1).min(image.height as usize - 1);

    let fx = sx - x0 as f64;
    let fy = sy - y0 as f64;
    let w00 = (1.0 - fx) * (1.0 - fy);
    let w10 = fx * (1.0 - fy);
    let w01 = (1.0 - fx) * fy;
    let w11 = fx * fy;

    let i00 = (y0 * w + x0) * ch;
    let i10 = (y0 * w + x1) * ch;
    let i01 = (y1 * w + x0) * ch;
    let i11 = (y1 * w + x1) * ch;

    for c in 0..ch {
        let val = w00 * f64::from(image.data[i00 + c])
            + w10 * f64::from(image.data[i10 + c])
            + w01 * f64::from(image.data[i01 + c])
            + w11 * f64::from(image.data[i11 + c]);
        dst_px[c] = val.round().clamp(0.0, 255.0) as u8;
    }
}

fn estimate_border_fill(image: &ImageBuffer) -> [u8; 4] {
    let ch = image.format.channels();
    let mut chans = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
    let w = image.width as usize;
    let h = image.height as usize;

    let step = (w.min(h) / 32).max(1);
    for x in (0..w).step_by(step) {
        for y in [0, h - 1] {
            let idx = (y * w + x) * ch;
            for c in 0..ch {
                chans[c].push(image.data[idx + c]);
            }
        }
    }
    for y in (0..h).step_by(step) {
        for x in [0, w - 1] {
            let idx = (y * w + x) * ch;
            for c in 0..ch {
                chans[c].push(image.data[idx + c]);
            }
        }
    }

    let mut out = [255_u8; 4];
    for c in 0..ch {
        chans[c].sort_unstable();
        if !chans[c].is_empty() {
            out[c] = chans[c][chans[c].len() / 2];
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crop::Point2f;
    use crate::types::PixelFormat;

    /// Generates an upright synthetic multi-line text document (bright background, dark sharp
    /// glyph blocks & horizontal ruling lines) with configurable pixel resolution.
    fn build_synthetic_text_page(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut rgba = vec![246_u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        // Horizontal rule + 10 horizontal text rows with glyph gaps
        for row_idx in 0..10_u32 {
            let y_base = (h * (14 + row_idx * 7)) / 100;
            let bar_h = (h / 95).max(3);
            for dy in 0..bar_h {
                let y = (y_base + dy).min(h - 1);
                for x in (w * 12 / 100)..(w * 86 / 100) {
                    // Simulate word spaces and vertical glyph strokes
                    if (x / 18) % 5 == 0 || (x % 4 == 0) {
                        continue;
                    }
                    let idx = ((y * w + x) * 4) as usize;
                    rgba[idx] = 24;
                    rgba[idx + 1] = 26;
                    rgba[idx + 2] = 30;
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgba8, rgba, None)
    }

    #[test]
    fn perspective_homography_warps_keystone_quad_into_accurate_upright_page() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        // Build clean upright 500x700 page with distinct colored corner squares (Red TL, Green TR, Blue BR, Gold BL)
        let src_w = 400_u32;
        let src_h = 560_u32;
        let mut upright = vec![245_u8; (src_w * src_h * 4) as usize];
        for px in upright.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let paint_block = |buf: &mut [u8], x0: u32, y0: u32, color: [u8; 3]| {
            for y in y0..(y0 + 24).min(src_h) {
                for x in x0..(x0 + 24).min(src_w) {
                    let idx = ((y * src_w + x) * 4) as usize;
                    buf[idx] = color[0];
                    buf[idx + 1] = color[1];
                    buf[idx + 2] = color[2];
                }
            }
        };
        paint_block(&mut upright, 0, 0, [230, 30, 30]);
        paint_block(&mut upright, src_w - 24, 0, [30, 210, 40]);
        paint_block(&mut upright, src_w - 24, src_h - 24, [30, 60, 230]);
        paint_block(&mut upright, 0, src_h - 24, [240, 200, 30]);

        // Projective keystone camera shot of the 400x560 page inside a 640x700 canvas
        let cam_w = 640_u32;
        let cam_h = 700_u32;
        let keystone_quad = PageQuad::from_points([
            Point2f::new(0.22, 0.14)?,
            Point2f::new(0.76, 0.12)?,
            Point2f::new(0.88, 0.88)?,
            Point2f::new(0.10, 0.86)?,
        ])?;
        let quad_px = [
            (
                f64::from(keystone_quad.top_left.x) * f64::from(cam_w),
                f64::from(keystone_quad.top_left.y) * f64::from(cam_h),
            ),
            (
                f64::from(keystone_quad.top_right.x) * f64::from(cam_w),
                f64::from(keystone_quad.top_right.y) * f64::from(cam_h),
            ),
            (
                f64::from(keystone_quad.bottom_right.x) * f64::from(cam_w),
                f64::from(keystone_quad.bottom_right.y) * f64::from(cam_h),
            ),
            (
                f64::from(keystone_quad.bottom_left.x) * f64::from(cam_w),
                f64::from(keystone_quad.bottom_left.y) * f64::from(cam_h),
            ),
        ];
        let src_rect_px = [
            (0.0, 0.0),
            (f64::from(src_w - 1), 0.0),
            (f64::from(src_w - 1), f64::from(src_h - 1)),
            (0.0, f64::from(src_h - 1)),
        ];
        let inv = compute_homography(quad_px, src_rect_px)?;

        let mut camera_rgba = vec![35_u8; (cam_w * cam_h * 4) as usize];
        for y in 0..cam_h {
            for x in 0..cam_w {
                let off = ((y * cam_w + x) * 4) as usize;
                camera_rgba[off + 3] = 255;
                if let Some((ux, uy)) = inv.transform_point(f64::from(x), f64::from(y)) {
                    if ux >= 0.0
                        && ux <= f64::from(src_w - 1)
                        && uy >= 0.0
                        && uy <= f64::from(src_h - 1)
                    {
                        let ix = (ux.round() as u32).min(src_w - 1);
                        let iy = (uy.round() as u32).min(src_h - 1);
                        let soff = ((iy * src_w + ix) * 4) as usize;
                        camera_rgba[off..off + 4].copy_from_slice(&upright[soff..soff + 4]);
                    }
                }
            }
        }
        let camera_img = ImageBuffer::new(cam_w, cam_h, PixelFormat::Rgba8, camera_rgba, None)?;

        let rectified = rectify_perspective(&camera_img, &keystone_quad, &limits, &cancel)?;
        assert!(rectified.width >= 480 && rectified.height >= 510);

        // Verify all 4 corner marker colors landed cleanly in their rectified output corners!
        let px_at = |x: u32, y: u32| -> &[u8] {
            let idx = ((y * rectified.width + x) * 4) as usize;
            &rectified.data[idx..idx + 3]
        };
        let tl = px_at(4, 4);
        let tr = px_at(rectified.width - 5, 4);
        let br = px_at(rectified.width - 5, rectified.height - 5);
        let bl = px_at(4, rectified.height - 5);

        assert!(tl[0] > 180 && tl[1] < 80, "expected Red TL, got {tl:?}");
        assert!(tr[1] > 170 && tr[0] < 80, "expected Green TR, got {tr:?}");
        assert!(br[2] > 180 && br[0] < 80, "expected Blue BR, got {br:?}");
        assert!(
            bl[0] > 180 && bl[1] > 150 && bl[2] < 80,
            "expected Gold BL, got {bl:?}"
        );

        Ok(())
    }

    #[test]
    fn deskew_recovers_positive_and_negative_tilts_within_half_degree_residual(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();
        let cfg = DeskewConfig::default();
        let clean = build_synthetic_text_page(640, 820)?;

        for true_skew_deg in [-11.4_f32, -4.2, -1.6, 0.0, 2.3, 6.8, 12.2] {
            let skewed = if true_skew_deg.abs() > 0.01 {
                rotate_image_subpixel(&clean, true_skew_deg, &limits, &cancel)?
            } else {
                clean.clone()
            };

            let res = deskew_image(&skewed, &cfg, &limits, &cancel)?;
            let err_deg = (res.estimate.skew_angle_deg - true_skew_deg).abs();
            assert!(
                err_deg < 0.5,
                "angle {true_skew_deg}°: detected {:.3}° (error {:.3}° >= 0.5°)",
                res.estimate.skew_angle_deg,
                err_deg
            );

            // Re-estimate residual skew on the deskewed output!
            let residual = estimate_skew_angle(&res.image, &cfg, &cancel)?;
            assert!(
                residual.skew_angle_deg.abs() < 0.5,
                "angle {true_skew_deg}°: residual skew {:.3}° exceeded 0.5°",
                residual.skew_angle_deg
            );
        }

        Ok(())
    }

    #[test]
    fn geometry_guards_handle_blank_images_singular_quads_and_cancellation() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        // Singular / collinear homography rejected
        assert!(compute_homography(
            [(0.0, 0.0), (50.0, 0.0), (100.0, 0.0), (150.0, 0.0)],
            [(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (0.0, 100.0)],
        )
        .is_err());

        // Blank paper skips rotation gracefully without corrupting pixels
        let blank = ImageBuffer::new(120, 160, PixelFormat::Gray8, vec![245; 120 * 160], None)?;
        let res = deskew_image(&blank, &DeskewConfig::default(), &limits, &cancel)?;
        assert!(!res.applied_rotation);
        assert_eq!(res.estimate.foreground_samples, 0);

        // Sparse narrow upright glyph cluster (<48px horizontal span) skips spurious deskew
        let mut narrow_rgba = vec![248_u8; 256 * 128 * 4];
        for px in narrow_rgba.chunks_exact_mut(4) {
            px[3] = 255;
        }
        for y in 40..88_u32 {
            for x in [16_u32, 17, 26, 27, 36, 37] {
                let idx = ((y * 256 + x) * 4) as usize;
                narrow_rgba[idx] = 20;
                narrow_rgba[idx + 1] = 20;
                narrow_rgba[idx + 2] = 20;
            }
        }
        let narrow = ImageBuffer::new(256, 128, PixelFormat::Rgba8, narrow_rgba, None)?;
        let narrow_res = deskew_image(&narrow, &DeskewConfig::default(), &limits, &cancel)?;
        assert!(!narrow_res.applied_rotation);
        assert!(narrow_res.estimate.skew_angle_deg.abs() < 0.01);

        // Cancelled token respected
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            rectify_perspective(&blank, &PageQuad::full_frame(), &limits, &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));
        Ok(())
    }

    #[test]
    fn auto_crop_and_flatten_handles_keystone_gutters_and_clean_fallback() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();
        let cfg = AutoPageGeometryConfig::default();

        // 1. Clean white borderless page retains exact pixels via clean-page fallback.
        let clean = build_synthetic_text_page(320, 420)?;
        let clean_res = auto_crop_and_flatten_page(&clean, &cfg, &limits, &cancel)?;
        assert!(clean_res.used_clean_fallback);
        assert!(!clean_res.applied_crop);
        assert!(!clean_res.applied_perspective);
        assert!(!clean_res.applied_gutter_trim);
        assert_eq!(clean_res.image.width, 320);
        assert_eq!(clean_res.image.height, 420);

        // 2. Keystone camera trapezoid inside dark desk borders is auto-detected & perspective-flattened.
        let (cw, ch) = (400_u32, 480_u32);
        let mut keystone_rgb = vec![24_u8; (cw * ch * 3) as usize];
        for y in 0..ch {
            let yf = y as f32 / ch as f32;
            if !(0.12..=0.88).contains(&yf) {
                continue;
            }
            let t = (yf - 0.12) / 0.76;
            let left_x = ((0.18 * (1.0 - t) + 0.08 * t) * cw as f32).round() as u32;
            let right_x = ((0.80 * (1.0 - t) + 0.92 * t) * cw as f32).round() as u32;
            for x in left_x..=right_x.min(cw - 1) {
                let is_text = ((y % 36) < 6) && x > left_x + 28 && x + 28 < right_x;
                let off = ((y * cw + x) * 3) as usize;
                let v = if is_text { 22 } else { 244 };
                keystone_rgb[off] = v;
                keystone_rgb[off + 1] = v;
                keystone_rgb[off + 2] = v;
            }
        }
        let keystone_img = ImageBuffer::new(cw, ch, PixelFormat::Rgb8, keystone_rgb, None)?;
        let flat_res = auto_crop_and_flatten_page(&keystone_img, &cfg, &limits, &cancel)?;
        assert!(!flat_res.used_clean_fallback);
        assert!(flat_res.applied_crop);
        assert!(flat_res.applied_perspective);
        assert!(flat_res.image.width < cw && flat_res.image.height < ch);
        // After perspective flattening & gutter removal, corners are bright white paper!
        let center_left_px = flat_res.image.data
            [((flat_res.image.height as usize / 2) * flat_res.image.width as usize + 6) * 3];
        assert!(
            center_left_px > 180,
            "expected light paper edge after crop/flatten, got {center_left_px}"
        );
        Ok(())
    }

    #[test]
    fn book_spine_dewarp_flattens_curved_baselines_and_skips_flat_scans() -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let cfg = BookDewarpConfig::default();

        // 1. Clean flat document triggers exact no-op fallback.
        let clean = build_synthetic_text_page(360, 440)?;
        let flat_out = dewarp_book_spine(&clean, &cfg, &limits, &cancel)?;
        assert!(!flat_out.applied_dewarp);
        assert_eq!(flat_out.image.data, clean.data);

        // 2. Curved book-spine page where lines bow downward near the center/spine gutter.
        let (w, h) = (360usize, 440usize);
        let mut curved_rgb = vec![248u8; w * h * 3];
        for line in 0..10usize {
            let base_y = 48.0 + (line as f64) * 34.0;
            for x in 24..(w - 24) {
                let u = 2.0 * ((x as f64) / (w as f64)) - 1.0;
                // Spine dips smoothly downward in the center by 10 px (`10 * (1 - u^2)`).
                let bow = 10.0 * (1.0 - u * u);
                let cy = (base_y + bow).round() as usize;
                for dy in 0..6usize {
                    let yy = cy + dy;
                    if yy < h && (x / 8) % 5 != 0 {
                        let off = (yy * w + x) * 3;
                        curved_rgb[off] = 22;
                        curved_rgb[off + 1] = 22;
                        curved_rgb[off + 2] = 22;
                    }
                }
            }
        }
        let curved_img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, curved_rgb, None)?;
        let row_energy = |img: &ImageBuffer| -> f64 {
            let g = img.to_gray8();
            let mut sum2 = 0.0f64;
            for y in 0..h {
                let cnt = g[y * w..(y + 1) * w].iter().filter(|&&v| v < 140).count() as f64;
                sum2 += cnt * cnt;
            }
            sum2
        };
        let energy_before = row_energy(&curved_img);
        let dewarped = dewarp_book_spine(&curved_img, &cfg, &limits, &cancel)?;
        let energy_after = row_energy(&dewarped.image);

        assert!(
            dewarped.applied_dewarp,
            "expected curved book baselines to trigger dewarp (curl={:.2}, r2={:.3})",
            dewarped.estimated_max_curl_px, dewarped.curve_fit_r2
        );
        assert!(dewarped.estimated_max_curl_px >= 6.0);
        assert!(dewarped.curve_fit_r2 >= 0.75);
        assert!(
            energy_after > energy_before * 1.15,
            "dewarped baselines must sharpen horizontal projection variance: before={energy_before:.1}, after={energy_after:.1}"
        );
        Ok(())
    }

    #[test]
    fn estimate_skew_angle_ignores_diagonal_cast_shadow_on_upright_page() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 400usize;
        let h = 560usize;
        let mut gray = vec![240u8; w * h];

        // Paint a large dark diagonal book-spine/corner cast shadow (`luma 120..165`) across
        // the lower-right ~40% of the page (reproducing Page 5's camera scan shading).
        for y in 0..h {
            for x in 0..w {
                let diag_metric = (x as f32 / w as f32) * 0.65 + (y as f32 / h as f32) * 0.75;
                if diag_metric > 0.78 {
                    let depth = ((diag_metric - 0.78) * 180.0).clamp(0.0, 115.0) as u8;
                    gray[y * w + x] = 240u8.saturating_sub(depth);
                }
            }
        }

        // Paint 14 crisp upright (`0°`) text lines on top of both bright and shaded paper.
        for line in 0..14usize {
            let ly = 50 + line * 32;
            for y in ly..(ly + 7).min(h) {
                for x in 36..356 {
                    if (x % 9) < 6 {
                        gray[y * w + x] = gray[y * w + x].saturating_sub(110).max(20);
                    }
                }
            }
        }

        let img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Gray8, gray, None)?;
        let est = estimate_skew_angle(&img, &DeskewConfig::default(), &cancel)?;
        assert!(
            est.skew_angle_deg.abs() < 0.5,
            "upright page with heavy diagonal cast shadow must not falsely deskew, got {:.2}° (conf={:.2})",
            est.skew_angle_deg,
            est.confidence
        );
        Ok(())
    }

    #[test]
    fn stage_21_1_1_2d_polynomial_dewarp_straightens_top_bottom_book_spine_curl_within_half_deg(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let cfg = BookDewarpConfig::default();

        // 1. Flat rotated scan (`2.2°`) must NOT be distorted by 2D dewarp (rigid skew stays decoupled).
        let clean = build_synthetic_text_page(420, 560)?;
        let tilted = rotate_image_subpixel(&clean, 2.2, &limits, &cancel)?;
        let tilted_out = dewarp_book_spine(&tilted, &cfg, &limits, &cancel)?;
        assert!(
            !tilted_out.applied_dewarp,
            "rigid affine rotation must remain untouched by 2D baseline curve dewarp (curl={:.2}, r2={:.3})",
            tilted_out.estimated_max_curl_px,
            tilted_out.curve_fit_r2
        );

        // 2. Opposing top-vs-bottom 2D book-spine curl (top curves up near spine/edges; bottom
        //    curves downward near spine/edges) + right-margin spine cast shadow.
        let (w, h) = (480usize, 640usize);
        let mut img_rgb = vec![246u8; w * h * 3];
        for y in 0..h {
            for x in 0..w {
                let u = (x as f64) / (w as f64);
                let shade = if u > 0.72 {
                    (1.0 - (u - 0.72) * 0.95).max(0.65)
                } else {
                    1.0
                };
                let off = (y * w + x) * 3;
                img_rgb[off] = (244.0 * shade) as u8;
                img_rgb[off + 1] = (244.0 * shade) as u8;
                img_rgb[off + 2] = (242.0 * shade) as u8;
            }
        }
        for line in 0..14usize {
            let base_y = 44.0 + (line as f64) * 40.0;
            let v = 2.0 * (base_y / (h as f64)) - 1.0;
            for x in 32..(w - 28) {
                let u = 2.0 * ((x as f64) / (w as f64)) - 1.0;
                // True 2D surface curl: `dy(u, v) = (-9.0 * v) * u^2 + (5.0 * v) * u^3` (top bows
                // sharply upward toward right spine; bottom bows downward in the opposite sense!).
                let curl_dy = (-9.0 * v) * u * u + (4.5 * v) * u * u * u;
                let cy = (base_y + curl_dy).round() as usize;
                for dy in 0..6usize {
                    let yy = cy + dy;
                    if yy < h && (x / 9) % 5 != 0 {
                        let off = (yy * w + x) * 3;
                        img_rgb[off] = img_rgb[off].saturating_sub(150);
                        img_rgb[off + 1] = img_rgb[off + 1].saturating_sub(150);
                        img_rgb[off + 2] = img_rgb[off + 2].saturating_sub(150);
                    }
                }
            }
        }
        let curved = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, img_rgb, None)?;
        let res = dewarp_book_spine(&curved, &cfg, &limits, &cancel)?;
        assert!(
            res.applied_dewarp,
            "2D top-vs-bottom spine curl must trigger dewarp (curl={:.2}, r2={:.3})",
            res.estimated_max_curl_px, res.curve_fit_r2
        );
        assert!(
            res.curve_fit_r2 >= cfg.min_curve_r2,
            "2D polynomial R^2 too low: {:.3}",
            res.curve_fit_r2
        );

        // Measure residual baseline slope (< 0.5°) independently in TOP band (`y < 0.35*h`) and
        // BOTTOM band (`y > 0.65*h`) using dark-pixel Y centroid left-half vs right-half or skew.
        let gray = res.image.to_gray8();
        let top_band = ImageBuffer::new(
            w as u32,
            (h / 3) as u32,
            PixelFormat::Gray8,
            gray[0..w * (h / 3)].to_vec(),
            None,
        )?;
        let bot_start = (h * 2) / 3;
        let bot_h = h - bot_start;
        let bot_band = ImageBuffer::new(
            w as u32,
            bot_h as u32,
            PixelFormat::Gray8,
            gray[bot_start * w..].to_vec(),
            None,
        )?;
        let top_res_deg = estimate_skew_angle(&top_band, &DeskewConfig::default(), &cancel)?
            .skew_angle_deg
            .abs();
        let bot_res_deg = estimate_skew_angle(&bot_band, &DeskewConfig::default(), &cancel)?
            .skew_angle_deg
            .abs();
        assert!(
            top_res_deg < 0.5 && bot_res_deg < 0.5,
            "2D dewarped top ({top_res_deg:.3}°) and bottom ({bot_res_deg:.3}°) bands must straighten within 0.5°"
        );
        Ok(())
    }

    #[test]
    fn stage_26_2_1_outer_corner_curl_dewarps_within_half_deg_and_inverts_accurately(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let cfg = BookDewarpConfig::default();

        // Synthesize Page 28 style sharp top-right outer-corner curl (`x > 0.82`) plus mild
        // left-edge warp (`x < 0.18`) across a multi-line page where bottom text stays nearly flat.
        let (w, h) = (640usize, 840usize);
        let mut rgb = vec![248u8; w * h * 3];
        for line in 0..14usize {
            let base_y = 54.0 + (line as f64) * 54.0;
            let v = 2.0 * (base_y / (h as f64)) - 1.0;
            let top_weight = 0.5 * (1.0 - v); // 1.0 near top, 0.0 near bottom
            for x in 20..(w - 16) {
                let u = 2.0 * ((x as f64) / (w as f64)) - 1.0;
                // Cubic-in-X * linear-in-Y sharp outer-corner droop up to ~19px (< 0.04*840=33.6px).
                let curl_dy = top_weight * (6.0 * u * u + 13.0 * u * u * u);
                let cy = (base_y + curl_dy).round() as usize;
                for dy in 0..7usize {
                    let yy = cy + dy;
                    if yy < h && (x / 10) % 5 != 0 {
                        let off = (yy * w + x) * 3;
                        rgb[off] = 20;
                        rgb[off + 1] = 22;
                        rgb[off + 2] = 26;
                    }
                }
            }
        }
        let img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let res = dewarp_book_spine(&img, &cfg, &limits, &cancel)?;
        assert!(
            res.applied_dewarp,
            "outer-corner curl must trigger 8-10 strip baseline dewarp (curl={:.2}, r2={:.3})",
            res.estimated_max_curl_px, res.curve_fit_r2
        );
        let surface = res
            .inverse_map
            .as_ref()
            .ok_or_else(|| DocIntelError::invalid_input("NO_INV", "expected inverse_map"))?;
        assert!(
            surface.max_curl_ratio <= 0.04 + 1e-6,
            "displacement clamp must respect <= 0.04 * page_h"
        );
        // Verify clamped displacement never exceeds 0.04 * h even at extreme corners.
        for &(xn, yn) in &[(0.01, 0.02), (0.99, 0.02), (0.01, 0.98), (0.99, 0.98)] {
            assert!(surface.displacement_norm(xn, yn).abs() <= 0.04 + 1e-6);
            let (sx, sy) = surface.map_dewarped_to_src_norm(xn, yn);
            let (rx, ry) = surface.map_src_to_dewarped_norm(sx, sy);
            assert!(
                (rx - xn).abs() * (w as f64) < 0.25 && (ry - yn).abs() * (h as f64) < 0.25,
                "round-trip inverse map drift must stay < 0.25 px"
            );
        }

        // Verify top-third right outer edge flattened cleanly (< 0.5° residual slope).
        let gray = res.image.to_gray8();
        let top_band = ImageBuffer::new(
            w as u32,
            (h / 3) as u32,
            PixelFormat::Gray8,
            gray[0..w * (h / 3)].to_vec(),
            None,
        )?;
        let top_skew = estimate_skew_angle(&top_band, &DeskewConfig::default(), &cancel)?
            .skew_angle_deg
            .abs();
        assert!(
            top_skew < 0.5,
            "top-band corner-curved lines must straighten within 0.5°, got {top_skew:.3}°"
        );
        Ok(())
    }
}

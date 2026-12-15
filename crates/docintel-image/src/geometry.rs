//! Projective perspective correction (4-point DLT homography warp) and
//! coarse-to-fine projection-profile deskewing (`REQ-IMG-003`).

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};

use crate::crop::{downsample_luma_area, otsu_threshold, PageQuad};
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
/// destination rectangle with bilinear resampling and `ResourceLimits` checks.
pub fn rectify_perspective(
    image: &ImageBuffer,
    quad: &PageQuad,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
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

    ImageBuffer::new(dst_w, dst_h, image.format, out, image.header.clone())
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

    let gray_full = image.to_gray8();
    let max_edge = config.analysis_max_edge_px.clamp(96, 768);
    let (w, h, gray) = downsample_luma_area(&gray_full, image.width, image.height, max_edge);

    let otsu = otsu_threshold(&gray);
    // Focus strictly on dark foreground strokes inside the inner frame (ignore border artifacts).
    let x_min = (w as f32 * 0.05) as usize;
    let x_max = (w as f32 * 0.95) as usize;
    let y_min = (h as f32 * 0.05) as usize;
    let y_max = (h as f32 * 0.95) as usize;

    let ink_thresh = otsu.min(185);
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;

    let mut ink_pts = Vec::new();
    let mut sum_luma = 0_u64;
    let mut count_luma = 0_u64;
    for y in y_min..y_max {
        for x in x_min..x_max {
            let p = gray[y * w + x];
            sum_luma += u64::from(p);
            count_luma += 1;
            if p <= ink_thresh {
                ink_pts.push((x as f32 - cx, y as f32 - cy));
            }
        }
    }

    let mean_luma = if count_luma > 0 {
        (sum_luma as f32 / count_luma as f32) as u8
    } else {
        200
    };
    let dark_thresh = ink_thresh.min(mean_luma.saturating_sub(18));
    if ink_pts.len() > (w * h) / 2 {
        // Re-filter against stricter dark threshold if background was relatively dim.
        ink_pts.clear();
        for y in y_min..y_max {
            for x in x_min..x_max {
                if gray[y * w + x] <= dark_thresh {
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

    // Preserve crisp upright pages when a tiny off-zero variance ripple offers <= 2% gain over 0°.
    if best_fine_score <= score_at_zero * 1.02 {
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
}

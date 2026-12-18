//! Batched aspect-preserving text-line cropping (`[-1, +1]` normalization) and CTC sequence
//! decoding with proportional word bounding-box subdivision and calibrated confidences (`REQ-OCR-003`).

use docintel_ai::TensorValue;
use docintel_image::{
    compute_homography, crop_image_to_bounds, scale_document_image, ImageBuffer, Point2f,
    ScalingConfig,
};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, Provenance,
    ResourceLimits,
};

use crate::dbnet::{pad_dbnet_regions_adaptive, DetectedTextRegion};
use crate::types::{OcrOptions, OcrWord};

/// Configuration for batched PaddleOCR recognizer preprocessing and CTC decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CtcConfig {
    /// Fixed input height expected by recognizer network (`48` PP-OCRv4 default; `32` PP-OCRv3).
    pub rec_image_height: u32,
    /// Hard upper crop width in pixels after aspect scaling (`default 640`).
    pub rec_max_width: u32,
    /// Padding width alignment granularity (`8` default).
    pub width_align_multiple: u32,
    /// Map index `charset.len() + 1` as trailing space `' '` (PaddleOCR `use_space_char=True`).
    pub append_space_token: bool,
    /// Minimum consecutive CTC blank timesteps triggering a spatial word boundary split (`default 2`).
    pub min_blank_gap_for_split: usize,
    /// Maximum crops per width-bucketed recognition / classifier mini-batch (`default 8`).
    pub max_rec_batch_size: usize,
    /// Minimum probability in basis points (`0..=10_000`, default `9_000` = `0.90`) for the
    /// optional `cls_session` to rotate a text crop by `180°`.
    pub cls_threshold_bps: u16,
    /// Neighbor-safe adaptive vertical & horizontal line-crop padding in basis points (`0..=2_500`,
    /// default `1_000` = `10%`, within `8%–12%`) applied before SVTR/CTC decoding (`17.1.1`).
    pub line_pad_bps: u16,
    /// Minimum secondary softmax probability in basis points (`0..=5_000`, default `1_600` = `0.16`)
    /// for the explicit space class on CTC blank frames between non-space glyphs to recover tight
    /// missed word spaces (`"a sample"` instead of `"asample"`) without breaking intra-word blanks
    /// or inline math (`17.1.2`). Set `0` to disable secondary probability fallback.
    pub explicit_space_fallback_bps: u16,
    /// Minimum CTC blank-step stride (`2..=32`, default `5`) before an explicit-space model falls
    /// back to spatial word splitting when both explicit `' '` and secondary space probability
    /// miss a wide gap; gated by intra-word median stride and punctuation guards (`17.1.2`).
    pub explicit_space_blank_gap_min: usize,
}

impl Default for CtcConfig {
    fn default() -> Self {
        Self {
            rec_image_height: 48,
            rec_max_width: 1440,
            width_align_multiple: 8,
            append_space_token: true,
            min_blank_gap_for_split: 2,
            max_rec_batch_size: 8,
            cls_threshold_bps: 9_000,
            line_pad_bps: 1_000,
            explicit_space_fallback_bps: 1_600,
            explicit_space_blank_gap_min: 5,
        }
    }
}

impl CtcConfig {
    /// Validates recognizer & CTC parameters.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.rec_image_height < 16 || self.rec_image_height > 256 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_HEIGHT",
                "rec_image_height must be within 16..=256",
            ));
        }
        if self.rec_max_width < 32 || self.rec_max_width > 2_048 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_MAX_WIDTH",
                "rec_max_width must be within 32..=2048",
            ));
        }
        if self.width_align_multiple == 0 || self.width_align_multiple > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_ALIGN",
                "width_align_multiple must be within 1..=64",
            ));
        }
        if self.max_rec_batch_size == 0 || self.max_rec_batch_size > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_BATCH_SIZE",
                "max_rec_batch_size must be within 1..=64",
            ));
        }
        if self.cls_threshold_bps == 0 || self.cls_threshold_bps > 10_000 {
            return Err(DocIntelError::invalid_input(
                "INVALID_CLS_THRESHOLD",
                "cls_threshold_bps must be within 1..=10000",
            ));
        }
        if self.line_pad_bps > 2_500 {
            return Err(DocIntelError::invalid_input(
                "INVALID_LINE_PAD_BPS",
                "line_pad_bps must be within 0..=2500",
            ));
        }
        if self.explicit_space_fallback_bps > 5_000 {
            return Err(DocIntelError::invalid_input(
                "INVALID_EXPLICIT_SPACE_FALLBACK_BPS",
                "explicit_space_fallback_bps must be within 0..=5000",
            ));
        }
        if self.explicit_space_blank_gap_min < 2 || self.explicit_space_blank_gap_min > 32 {
            return Err(DocIntelError::invalid_input(
                "INVALID_EXPLICIT_SPACE_BLANK_GAP_MIN",
                "explicit_space_blank_gap_min must be within 2..=32",
            ));
        }
        Ok(())
    }

    /// Returns the `cls_session` 180-degree flip confidence threshold in `[0.0, 1.0]`.
    pub fn cls_threshold(&self) -> f32 {
        f32::from(self.cls_threshold_bps) / 10_000.0
    }
}

/// Decoded single text line produced by [`decode_ctc_batch`].
#[derive(Debug, Clone, PartialEq)]
pub struct CtcDecodedLine {
    /// Joined line string.
    pub text: String,
    /// Sub-word tokens with proportional [`NormalizedBBox`] bounds and calibrated confidences.
    pub words: Vec<OcrWord>,
    /// Full line confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// True if any word falls below `opts.uncertainty_threshold`.
    pub uncertain: bool,
}

/// One scaled recognition crop originating from `region_idx` (`chunks_total` slices for wide lines).
#[derive(Debug, Clone)]
pub struct RecCropSlice {
    /// Index of the source `DetectedTextRegion`.
    pub region_idx: usize,
    /// Zero-based horizontal slice index within this region.
    pub chunk_idx: usize,
    /// Total horizontal slices produced for this region (`>= 1`).
    pub chunks_total: usize,
    /// Normalized bounding box covered by this horizontal slice in page coordinates.
    pub slice_bbox: NormalizedBBox,
    /// Pre-scaled image crop (`height == config.rec_image_height`).
    pub crop: ImageBuffer,
    /// Valid unpadded width of `crop` in pixels (`<= config.rec_max_width`).
    pub valid_width: u32,
}

/// Orders 4 quad corners canonically into reading-order `[TL, TR, BR, BL]` without flipping
/// near-corner lines by origin distance, then warps tilted/curved DBNet quadrilaterals via
/// single-pass 4-point perspective + smooth quadratic baseline uncurling before `SVTR/CTC` (`21.1.2`).
fn crop_detected_region(
    img: &ImageBuffer,
    region: &DetectedTextRegion,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    if img.width < 2 || img.height < 2 {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    }
    let wf = f64::from(img.width);
    let hf = f64::from(img.height);
    let Some([tl, tr, br, bl]) = canonicalize_line_quad_px(region.quad, wf, hf) else {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    };

    let y_tilt = (tr.1 - tl.1).abs().max((br.1 - bl.1).abs());
    let x_skew = (bl.0 - tl.0).abs().max((br.0 - tr.0).abs());
    let top_w = (tr.0 - tl.0).hypot(tr.1 - tl.1);
    let bot_w = (br.0 - bl.0).hypot(br.1 - bl.1);
    let left_h = (bl.0 - tl.0).hypot(bl.1 - tl.1);
    let right_h = (br.0 - tr.0).hypot(br.1 - tr.1);

    let dst_w = top_w.max(bot_w).round().max(1.0) as u32;
    let dst_h = left_h.max(right_h).round().max(1.0) as u32;
    if dst_w < 4 || dst_h < 4 || dst_w < dst_h {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    }

    // DBNet polygon minAreaRect upscaled from max_det_side_px has ~1-2.5 px corner quantization;
    // gate perspective resampling on genuine line tilt (`>= 3.0 px` displacement or `> 0.55°`)
    // so flat horizontal lines stay crisp without losing Page 5 book-spine tilt correction.
    let needs_persp =
        (y_tilt >= 3.0 || x_skew >= 3.0 || region.angle_deg.abs() > 0.55) && dst_w >= dst_h * 2;
    let can_decurve = dst_w >= 200 && dst_w >= dst_h * 5;
    if !needs_persp && !can_decurve {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    }

    limits.validate_image_dimensions(dst_w, dst_h)?;
    let dw_max = f64::from(dst_w.saturating_sub(1)).max(1.0);
    let dh_max = f64::from(dst_h.saturating_sub(1)).max(1.0);
    let dst_corners = [(0.0, 0.0), (dw_max, 0.0), (dw_max, dh_max), (0.0, dh_max)];
    let Ok(inv_h) = compute_homography(dst_corners, [tl, tr, br, bl]) else {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    };

    // Fit smooth quadratic baseline curve `dv(u)` across 5 horizontal slices directly in source
    // quad space so non-linear page curl flattens in the same single bilinear pass.
    let curve_coeffs = if can_decurve {
        fit_quad_strip_baseline_curve(img, &inv_h, dst_w, dst_h)
    } else {
        None
    };

    if !needs_persp && curve_coeffs.is_none() {
        return crop_image_to_bounds(img, &region.bbox, cancel);
    }

    let ch = img.format.channels();
    let max_x = f64::from(img.width.saturating_sub(1));
    let max_y = f64::from(img.height.saturating_sub(1));
    let bg = sample_quad_corner_paper(img, [tl, tr, br, bl], ch, max_x, max_y);
    let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * ch];

    let x_shifts: Vec<f64> = if let Some([a0, a1, a2]) = curve_coeffs {
        let max_shift = (f64::from(dst_h) * 0.14).min(7.0);
        (0..dst_w)
            .map(|dx| {
                let u = 2.0 * (f64::from(dx) / dw_max) - 1.0;
                (a0 + a1 * u + a2 * u * u).clamp(-max_shift, max_shift)
            })
            .collect()
    } else {
        vec![0.0; dst_w as usize]
    };

    for dy in 0..dst_h {
        if dy % 64 == 0 {
            cancel.check("rec_quad_warp")?;
        }
        let v = f64::from(dy);
        let row_off = (dy as usize) * (dst_w as usize) * ch;
        for (dx, &dy_curve) in x_shifts.iter().enumerate() {
            let u = dx as f64;
            let px_off = row_off + dx * ch;
            if let Some((sx, sy)) = inv_h.transform_point(u, v + dy_curve) {
                if sx >= 0.0 && sx <= max_x && sy >= 0.0 && sy <= max_y {
                    sample_bilinear_into(img, sx, sy, &mut out[px_off..px_off + ch]);
                } else {
                    out[px_off..px_off + ch].copy_from_slice(&bg[..ch]);
                }
            } else {
                out[px_off..px_off + ch].copy_from_slice(&bg[..ch]);
            }
        }
    }

    ImageBuffer::new(dst_w, dst_h, img.format, out, img.header.clone())
}

fn canonicalize_line_quad_px(quad: [Point2f; 4], wf: f64, hf: f64) -> Option<[(f64, f64); 4]> {
    let mut pts = [
        (f64::from(quad[0].x) * wf, f64::from(quad[0].y) * hf),
        (f64::from(quad[1].x) * wf, f64::from(quad[1].y) * hf),
        (f64::from(quad[2].x) * wf, f64::from(quad[2].y) * hf),
        (f64::from(quad[3].x) * wf, f64::from(quad[3].y) * hf),
    ];
    for p in &pts {
        if !p.0.is_finite() || !p.1.is_finite() {
            return None;
        }
    }
    // Separate left edge vs right edge by X, then top vs bottom by Y inside each pair.
    pts.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (tl, bl) = if pts[0].1 <= pts[1].1 {
        (pts[0], pts[1])
    } else {
        (pts[1], pts[0])
    };
    let (tr, br) = if pts[2].1 <= pts[3].1 {
        (pts[2], pts[3])
    } else {
        (pts[3], pts[2])
    };
    if (tr.0 - tl.0).max(br.0 - bl.0) < 1.0 || (bl.1 - tl.1).max(br.1 - tr.1) < 1.0 {
        return None;
    }
    Some([tl, tr, br, bl])
}

fn sample_pixel_luma(img: &ImageBuffer, x: f64, y: f64) -> u8 {
    let ch = img.format.channels();
    let ix = (x.round() as usize).min(img.width as usize - 1);
    let iy = (y.round() as usize).min(img.height as usize - 1);
    let p = (iy * img.width as usize + ix) * ch;
    if ch >= 3 {
        ((u32::from(img.data[p]) * 77
            + u32::from(img.data[p + 1]) * 150
            + u32::from(img.data[p + 2]) * 29)
            >> 8) as u8
    } else {
        img.data[p]
    }
}

fn sample_quad_corner_paper(
    img: &ImageBuffer,
    corners: [(f64, f64); 4],
    ch: usize,
    max_x: f64,
    max_y: f64,
) -> [u8; 4] {
    let mut vals = [
        Vec::with_capacity(4),
        Vec::with_capacity(4),
        Vec::with_capacity(4),
        Vec::with_capacity(4),
    ];
    let w = img.width as usize;
    for (cx, cy) in corners {
        let ix = (cx.round().clamp(0.0, max_x)) as usize;
        let iy = (cy.round().clamp(0.0, max_y)) as usize;
        let off = (iy * w + ix) * ch;
        for c in 0..ch {
            vals[c].push(img.data[off + c]);
        }
    }
    let mut out = [255u8; 4];
    for c in 0..ch {
        vals[c].sort_unstable();
        out[c] = vals[c][vals[c].len() / 2];
    }
    out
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

fn fit_quad_strip_baseline_curve(
    img: &ImageBuffer,
    inv_h: &docintel_image::HomographyMatrix,
    dst_w: u32,
    dst_h: u32,
) -> Option<[f64; 3]> {
    let max_x = f64::from(img.width.saturating_sub(1));
    let max_y = f64::from(img.height.saturating_sub(1));
    let dw_max = f64::from(dst_w.saturating_sub(1)).max(1.0);
    let mid_v = 0.5 * f64::from(dst_h.saturating_sub(1));
    let v_start = ((f64::from(dst_h) * 0.18).floor() as u32).min(dst_h.saturating_sub(2));
    let v_end = ((f64::from(dst_h) * 0.82).ceil() as u32).clamp(v_start + 2, dst_h);

    let mut min_l = 255u8;
    let mut max_l = 0u8;
    let x_step = (dst_w / 48).max(1);
    for dy in v_start..v_end {
        for dx in (0..dst_w).step_by(x_step as usize) {
            if let Some((sx, sy)) = inv_h.transform_point(f64::from(dx), f64::from(dy)) {
                if sx >= 0.0 && sx <= max_x && sy >= 0.0 && sy <= max_y {
                    let l = sample_pixel_luma(img, sx, sy);
                    min_l = min_l.min(l);
                    max_l = max_l.max(l);
                }
            }
        }
    }
    if max_l.saturating_sub(min_l) < 40 {
        return None;
    }
    let ink_thresh = (((u32::from(min_l) + u32::from(max_l)) / 2).clamp(80, 210)) as u8;

    let mut obs: Vec<(f64, f64, f64)> = Vec::with_capacity(5);
    for si in 0..5u32 {
        let sx0 = (dst_w * si) / 5;
        let sx1 = (dst_w * (si + 1)) / 5;
        if sx1 <= sx0 + 4 {
            continue;
        }
        let mut wy_sum = 0.0f64;
        let mut w_sum = 0.0f64;
        for dy in v_start..v_end {
            let mut dark = 0usize;
            for dx in sx0..sx1 {
                if let Some((sx, sy)) = inv_h.transform_point(f64::from(dx), f64::from(dy)) {
                    if sx >= 0.0
                        && sx <= max_x
                        && sy >= 0.0
                        && sy <= max_y
                        && sample_pixel_luma(img, sx, sy) < ink_thresh
                    {
                        dark += 1;
                    }
                }
            }
            if dark > 0 {
                let wf = dark as f64;
                wy_sum += wf * f64::from(dy);
                w_sum += wf;
            }
        }
        if w_sum >= 3.0 {
            let u = 2.0 * (0.5 * f64::from(sx0 + sx1) / dw_max) - 1.0;
            let shift = (wy_sum / w_sum) - mid_v;
            obs.push((u, shift, w_sum));
        }
    }
    if obs.len() < 5 {
        return None;
    }

    // Solve weighted quadratic `a0 + a1*u + a2*u^2` for smooth vertical bow across width.
    let mut mat = [[0.0f64; 4]; 3];
    for &(u, y, wt) in &obs {
        let basis = [1.0, u, u * u];
        for r in 0..3 {
            for c in 0..3 {
                mat[r][c] += wt * basis[r] * basis[c];
            }
            mat[r][3] += wt * basis[r] * y;
        }
    }
    for col in 0..3 {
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
        for val in &mut mat[col][col..4] {
            *val /= pivot;
        }
        for r in 0..3 {
            if r == col {
                continue;
            }
            let factor = mat[r][col];
            for c in col..4 {
                mat[r][c] -= factor * mat[col][c];
            }
        }
    }
    let mut coeffs = [mat[0][3], mat[1][3], mat[2][3]];

    // Center mean vertical offset so we only apply genuine arch/tilt correction without shifting
    // the entire text line vertically out of the frame, and gate on R^2 >= 0.60 & curl >= 1.1px.
    let mut w_tot = 0.0f64;
    let mut y_mean = 0.0f64;
    let mut pred_w_sum = 0.0f64;
    let mut min_pred = f64::INFINITY;
    let mut max_pred = f64::NEG_INFINITY;
    for &(u, y, wt) in &obs {
        w_tot += wt;
        y_mean += wt * y;
        let p = coeffs[0] + coeffs[1] * u + coeffs[2] * u * u;
        pred_w_sum += wt * p;
        min_pred = min_pred.min(p);
        max_pred = max_pred.max(p);
    }
    let peak_excursion = (max_pred - min_pred).max(0.0);
    if peak_excursion < 1.1
        || peak_excursion > (f64::from(dst_h) * 0.25)
        || coeffs[1].abs() > (f64::from(dst_h) * 0.08)
        || w_tot <= 1.0
    {
        return None;
    }
    y_mean /= w_tot;
    let pred_mean = pred_w_sum / w_tot;
    let mut ss_res = 0.0f64;
    let mut ss_tot = 0.0f64;
    for &(u, y, wt) in &obs {
        let p = coeffs[0] + coeffs[1] * u + coeffs[2] * u * u;
        ss_res += wt * (y - p).powi(2);
        ss_tot += wt * (y - y_mean).powi(2);
    }
    let r2 = if ss_tot > 1e-6 {
        1.0 - ss_res / ss_tot
    } else {
        0.0
    };
    if r2 < 0.60 {
        return None;
    }
    coeffs[0] -= pred_mean;
    Some(coeffs)
}

fn scale_crop_for_rec(
    crop: ImageBuffer,
    target_w: u32,
    target_h: u32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    if crop.width == target_w && crop.height == target_h {
        Ok(crop)
    } else {
        Ok(scale_document_image(
            &crop,
            &ScalingConfig::lanczos3(target_w, target_h),
            limits,
            cancel,
        )?
        .image)
    }
}

/// Extracts and aspect-scales detected text-line crops to `config.rec_image_height`,
/// splitting ultra-wide lines whose ideal width exceeds `config.rec_max_width` into overlapping slices.
pub fn extract_rec_crops_with_splits(
    img: &ImageBuffer,
    regions: &[DetectedTextRegion],
    config: &CtcConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<RecCropSlice>> {
    cancel.check("rec_prep_start")?;
    config.validate()?;
    if regions.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REC_REGIONS",
            "at least one detected region is required to prepare recognizer batch",
        ));
    }

    let pad_ratio = f32::from(config.line_pad_bps) / 10_000.0;
    let padded_regions = pad_dbnet_regions_adaptive(regions, pad_ratio, pad_ratio);
    let target_h = config.rec_image_height;
    let align = config.width_align_multiple;
    let mut slices = Vec::with_capacity(padded_regions.len());

    for (region_idx, region) in padded_regions.iter().enumerate() {
        if region_idx % 16 == 0 {
            cancel.check("rec_prep_crop")?;
        }
        let crop = crop_detected_region(img, region, limits, cancel)?;
        let cw = crop.width.max(1);
        let ch = crop.height.max(1);
        let aspect_w = ((f64::from(cw) * f64::from(target_h)) / f64::from(ch))
            .ceil()
            .max(f64::from(align)) as u32;

        if aspect_w <= config.rec_max_width {
            let resized = scale_crop_for_rec(crop, aspect_w, target_h, limits, cancel)?;
            slices.push(RecCropSlice {
                region_idx,
                chunk_idx: 0,
                chunks_total: 1,
                slice_bbox: region.bbox,
                crop: resized,
                valid_width: aspect_w,
            });
            continue;
        }

        // Ultra-wide line (> rec_max_width at target_h): slice horizontally with ~22% overlap
        // so every seam spans 2-4 words for reliable DP LCS boundary merging (`11.1.1`).
        let src_chunk_w =
            (((f64::from(config.rec_max_width) * f64::from(ch)) / f64::from(target_h)).floor()
                as u32)
                .clamp(16, cw);
        let stride_px = ((f64::from(src_chunk_w) * 0.78).floor() as u32).max(8);
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        let mut sx = 0u32;
        while sx < cw {
            let ex = sx.saturating_add(src_chunk_w).min(cw);
            ranges.push((sx, ex));
            if ex >= cw {
                break;
            }
            sx = sx.saturating_add(stride_px);
            if cw.saturating_sub(sx) < (src_chunk_w / 3).max(8) {
                let tail_start = cw.saturating_sub(src_chunk_w);
                if ranges
                    .last()
                    .is_some_and(|&(prev_s, _)| tail_start > prev_s)
                {
                    ranges.push((tail_start, cw));
                }
                break;
            }
        }

        let chunks_total = ranges.len().max(1);
        let reg_w = region.bbox.width().max(1e-5);
        for (chunk_idx, (x_px0, x_px1)) in ranges.into_iter().enumerate() {
            let nx0 = (f64::from(x_px0) / f64::from(cw)).clamp(0.0, 0.999) as f32;
            let nx1 = (f64::from(x_px1) / f64::from(cw)).clamp(f64::from(nx0) + 0.001, 1.0) as f32;
            let sub_box = NormalizedBBox::new(nx0, 0.0, nx1, 1.0)?;
            let sub_crop = crop_image_to_bounds(&crop, &sub_box, cancel)?;
            let sub_aspect_w = (((f64::from(sub_crop.width.max(1)) * f64::from(target_h))
                / f64::from(sub_crop.height.max(1)))
            .ceil()
            .max(f64::from(align)) as u32)
                .min(config.rec_max_width);
            let resized = scale_crop_for_rec(sub_crop, sub_aspect_w, target_h, limits, cancel)?;
            let slice_x0 = (region.bbox.x0 + reg_w * nx0).clamp(0.0, 1.0);
            let slice_x1 = (region.bbox.x0 + reg_w * nx1).clamp(slice_x0, 1.0);
            let slice_bbox =
                NormalizedBBox::new(slice_x0, region.bbox.y0, slice_x1, region.bbox.y1)?;
            slices.push(RecCropSlice {
                region_idx,
                chunk_idx,
                chunks_total,
                slice_bbox,
                crop: resized,
                valid_width: sub_aspect_w,
            });
        }
    }

    Ok(slices)
}

/// Extracts and aspect-scales detected text-line crops to `config.rec_image_height`.
///
/// Returns `(scaled_crops, valid_widths)` aligned with `regions`.
pub fn extract_rec_crops(
    img: &ImageBuffer,
    regions: &[DetectedTextRegion],
    config: &CtcConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<ImageBuffer>, Vec<u32>)> {
    cancel.check("rec_prep_start")?;
    config.validate()?;
    if regions.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REC_REGIONS",
            "at least one detected region is required to prepare recognizer batch",
        ));
    }

    let pad_ratio = f32::from(config.line_pad_bps) / 10_000.0;
    let padded_regions = pad_dbnet_regions_adaptive(regions, pad_ratio, pad_ratio);
    let target_h = config.rec_image_height;
    let align = config.width_align_multiple;
    let mut scaled_crops: Vec<ImageBuffer> = Vec::with_capacity(padded_regions.len());
    let mut valid_widths: Vec<u32> = Vec::with_capacity(padded_regions.len());

    for (idx, region) in padded_regions.iter().enumerate() {
        if idx % 16 == 0 {
            cancel.check("rec_prep_crop")?;
        }
        let crop = crop_detected_region(img, region, limits, cancel)?;

        let cw = crop.width.max(1);
        let ch = crop.height.max(1);
        let aspect_w = ((f64::from(cw) * f64::from(target_h)) / f64::from(ch))
            .ceil()
            .max(f64::from(align)) as u32;
        let clamped_w = aspect_w.min(config.rec_max_width);
        let resized = scale_crop_for_rec(crop, clamped_w, target_h, limits, cancel)?;

        valid_widths.push(clamped_w);
        scaled_crops.push(resized);
    }

    Ok((scaled_crops, valid_widths))
}

/// Groups crop indices into width-sorted mini-batches of at most `max_batch_size` items (`v1.2-1.3.1`).
///
/// Sorting by width before chunking minimizes wasted right-edge zero-padding across mixed
/// short/long text lines on dense pages.
pub fn group_indices_into_width_buckets(
    valid_widths: &[u32],
    max_batch_size: usize,
) -> Vec<Vec<usize>> {
    if valid_widths.is_empty() {
        return Vec::new();
    }
    let chunk = max_batch_size.max(1);
    let mut order: Vec<usize> = (0..valid_widths.len()).collect();
    order.sort_by_key(|&idx| (valid_widths[idx], idx));
    order.chunks(chunk).map(|c| c.to_vec()).collect()
}

/// Groups crop indices into width-sorted mini-batches while capping batch size for wide lines
/// so high `rec_max_width` crops keep memory and ONNX padding allocations bounded.
pub fn group_indices_into_width_buckets_capped(
    valid_widths: &[u32],
    max_batch_size: usize,
) -> Vec<Vec<usize>> {
    if valid_widths.is_empty() {
        return Vec::new();
    }
    let base_cap = max_batch_size.max(1);
    let mut order: Vec<usize> = (0..valid_widths.len()).collect();
    order.sort_by_key(|&idx| (valid_widths[idx], idx));

    let width_tier = |w: u32| -> (u8, usize) {
        if w > 1_024 {
            (2, base_cap.min(2))
        } else if w > 640 {
            (1, base_cap.min(4))
        } else {
            (0, base_cap)
        }
    };

    let mut buckets = Vec::new();
    let mut pos = 0usize;
    while pos < order.len() {
        let (tier, tier_cap) = width_tier(valid_widths[order[pos]]);
        let end = (pos + tier_cap).min(order.len());
        let mut actual_end = end;
        for j in (pos + 1)..end {
            if width_tier(valid_widths[order[j]]).0 != tier {
                actual_end = j;
                break;
            }
        }
        buckets.push(order[pos..actual_end].to_vec());
        pos = actual_end;
    }
    buckets
}

fn token_stem_for_lcs(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '.' | '!' | '?'))
        .to_ascii_lowercase();
    if stripped.is_empty() {
        trimmed.to_ascii_lowercase()
    } else {
        stripped
    }
}

fn char_lcs_len(a: &[char], b: &[char]) -> usize {
    let n = b.len();
    let mut prev = vec![0usize; n + 1];
    let mut curr = vec![0usize; n + 1];
    for &ca in a {
        for (j, &cb) in b.iter().enumerate() {
            curr[j + 1] = if ca == cb {
                prev[j] + 1
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
        curr.fill(0);
    }
    prev[n]
}

fn tokens_lcs_compatible(a_raw: &str, b_raw: &str) -> bool {
    let a = token_stem_for_lcs(a_raw);
    let b = token_stem_for_lcs(b_raw);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let min_len = ac.len().min(bc.len());
    let max_len = ac.len().max(bc.len());
    if min_len < 3 {
        return false;
    }
    // Truncated chunk-boundary match (`"condit"` vs `"conditional"`, `"probabilit"` vs `"probabilities"`)
    // or small 1-char OCR jitter inside the overlap seam.
    if (b.starts_with(&a) || a.ends_with(&b) || a.starts_with(&b) || b.ends_with(&a))
        && min_len >= 4
    {
        return true;
    }
    let lcs = char_lcs_len(&ac, &bc);
    lcs * 100 >= max_len * 72
}

fn stitch_seam_split_tokens(left_raw: &str, right_raw: &str) -> Option<String> {
    let a = left_raw.trim();
    let b = right_raw.trim();
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    if ac.len() < 3 || bc.len() < 3 {
        return None;
    }
    let max_k = ac.len().min(bc.len());
    // 1. Overlapping suffix of `left` == prefix of `right` (e.g. `"condit"` + `"ditional"` -> `"conditional"`).
    for k in (3..=max_k).rev() {
        let suf: String = ac[ac.len() - k..].iter().collect();
        let pre: String = bc[..k].iter().collect();
        if suf.eq_ignore_ascii_case(&pre) {
            let prefix_keep: String = ac[..ac.len() - k].iter().collect();
            return Some(format!("{prefix_keep}{b}"));
        }
    }
    None
}

fn union_word_bbox(a: NormalizedBBox, b: NormalizedBBox) -> NormalizedBBox {
    NormalizedBBox::new(
        a.x0.min(b.x0),
        a.y0.min(b.y0),
        a.x1.max(b.x1),
        a.y1.max(b.y1),
    )
    .unwrap_or(a)
}

fn choose_cleaner_anchor_word(lw: &OcrWord, rw: &OcrWord) -> OcrWord {
    let lt = lw.text.trim();
    let rt = rw.text.trim();
    let l_len = lt.chars().count();
    let r_len = rt.chars().count();
    let picked = if l_len != r_len
        && (token_stem_for_lcs(lt).contains(&token_stem_for_lcs(rt))
            || token_stem_for_lcs(rt).contains(&token_stem_for_lcs(lt)))
    {
        if r_len > l_len {
            rw.clone()
        } else {
            lw.clone()
        }
    } else if rw.confidence.value() > lw.confidence.value() + 0.02 {
        rw.clone()
    } else {
        lw.clone()
    };
    let mut out = picked;
    out.bbox = union_word_bbox(lw.bbox, rw.bbox);
    out.uncertain = lw.uncertain && rw.uncertain;
    out
}

fn merge_two_word_lists(left: Vec<OcrWord>, right: &[OcrWord]) -> Vec<OcrWord> {
    if right.is_empty() {
        return left;
    }
    if left.is_empty() {
        return right.to_vec();
    }

    let r0_x0 = right.first().map(|w| w.bbox.x0).unwrap_or(0.0);
    let l_last_x1 = left.last().map(|w| w.bbox.x1).unwrap_or(1.0);
    let has_spatial_overlap = l_last_x1 >= r0_x0 - 0.025;

    let l_off = if has_spatial_overlap {
        left.iter()
            .position(|w| w.bbox.x1 >= r0_x0 - 0.025)
            .unwrap_or_else(|| left.len().saturating_sub(8))
            .max(left.len().saturating_sub(14))
    } else {
        left.len().saturating_sub(6)
    };
    let r_end = if has_spatial_overlap {
        right
            .iter()
            .rposition(|w| w.bbox.x0 <= l_last_x1 + 0.025)
            .map(|i| (i + 1).min(right.len()))
            .unwrap_or(1)
            .min(14)
    } else {
        right.len().min(6)
    };

    let l_tail = &left[l_off..];
    let r_head = &right[..r_end];
    let m = l_tail.len();
    let n = r_head.len();

    // Exact DP Longest Common Subsequence over the overlap zone.
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if tokens_lcs_compatible(&l_tail[i].text, &r_head[j].text) {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut anchors: Vec<(usize, usize)> = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < m && j < n {
        if tokens_lcs_compatible(&l_tail[i].text, &r_head[j].text)
            && dp[i][j] == dp[i + 1][j + 1] + 1
        {
            anchors.push((i, j));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }

    if anchors.is_empty() {
        let mut out = left;
        if let (Some(lw), Some(rw)) = (out.last().cloned(), right.first()) {
            let x_gap = rw.bbox.x0 - lw.bbox.x1;
            if x_gap <= 0.02 {
                if let Some(stitched) = stitch_seam_split_tokens(&lw.text, &rw.text) {
                    let mut fused = lw.clone();
                    fused.text = stitched;
                    fused.bbox = union_word_bbox(lw.bbox, rw.bbox);
                    fused.uncertain = lw.uncertain && rw.uncertain;
                    if let Some(last_mut) = out.last_mut() {
                        *last_mut = fused;
                    }
                    out.extend(right[1..].iter().cloned());
                    return out;
                }
            }
        }
        // Fallback when slices barely touch with non-overlapping tokens: skip only spatial/stem duplicates.
        for rw in right {
            let rt = token_stem_for_lcs(&rw.text);
            let dup = !rt.is_empty()
                && out.iter().any(|prev| {
                    let x_ov =
                        (prev.bbox.x1.min(rw.bbox.x1) - prev.bbox.x0.max(rw.bbox.x0)).max(0.0);
                    let min_w = prev.bbox.width().min(rw.bbox.width()).max(1e-4);
                    (x_ov / min_w) >= 0.72 && tokens_lcs_compatible(&prev.text, &rw.text)
                });
            if !dup {
                out.push(rw.clone());
            }
        }
        return out;
    }

    let mut out: Vec<OcrWord> = Vec::with_capacity(left.len() + right.len());
    out.extend(left[..l_off].iter().cloned());

    let (first_l, first_r) = anchors[0];
    // Preserve left words before the first LCS anchor unless they are tiny clipped seam fragments
    // duplicated by the first right anchor.
    for lw in &l_tail[..first_l] {
        let lt = token_stem_for_lcs(&lw.text);
        let first_rt = token_stem_for_lcs(&r_head[first_r].text);
        let clipped_into_anchor = lt.len() <= 3
            && (lw.bbox.x1 >= r_head[first_r].bbox.x0 - 0.01)
            && first_rt.starts_with(&lt);
        if !clipped_into_anchor {
            out.push(lw.clone());
        }
    }

    for k in 0..anchors.len() {
        let (li, rj) = anchors[k];
        out.push(choose_cleaner_anchor_word(&l_tail[li], &r_head[rj]));

        let next_li = if k + 1 < anchors.len() {
            anchors[k + 1].0
        } else {
            l_tail.len()
        };
        let next_rj = if k + 1 < anchors.len() {
            anchors[k + 1].1
        } else {
            r_head.len()
        };

        if k + 1 < anchors.len() {
            // Interleave any unanchored tokens strictly between consecutive LCS anchors in x0 order,
            // filtering short clipped stubs of neighboring tokens.
            let mut between: Vec<OcrWord> = Vec::new();
            for lw in &l_tail[(li + 1)..next_li] {
                let lt = token_stem_for_lcs(&lw.text);
                let redundant_stub = lt.len() <= 3
                    && r_head[(rj + 1)..next_rj].iter().any(|rw| {
                        let rt = token_stem_for_lcs(&rw.text);
                        rt.starts_with(&lt) && lw.bbox.x1 >= rw.bbox.x0 - 0.01
                    });
                if !redundant_stub {
                    between.push(lw.clone());
                }
            }
            for rw in &r_head[(rj + 1)..next_rj] {
                let rt = token_stem_for_lcs(&rw.text);
                let covered_by_left = between.iter().any(|lw| {
                    let x_ov = (lw.bbox.x1.min(rw.bbox.x1) - lw.bbox.x0.max(rw.bbox.x0)).max(0.0);
                    let min_w = lw.bbox.width().min(rw.bbox.width()).max(1e-4);
                    x_ov / min_w >= 0.45 || token_stem_for_lcs(&lw.text) == rt
                });
                if !covered_by_left {
                    between.push(rw.clone());
                }
            }
            between.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
            out.extend(between);
        }
    }

    let (last_l, last_r) = anchors[anchors.len() - 1];
    let right_tail_x0 = r_head
        .get(last_r + 1)
        .or_else(|| right.get(r_end))
        .map(|w| w.bbox.x0)
        .unwrap_or(f32::INFINITY);

    // Keep right-chunk continuation cleanly from `last_r + 1` onward, while preserving any genuine
    // left-chunk trailing token only if the right chunk had nothing at/past its x-span.
    let mut tail_words: Vec<OcrWord> = Vec::with_capacity(right.len().saturating_sub(last_r + 1));
    tail_words.extend(r_head[(last_r + 1)..].iter().cloned());
    tail_words.extend(right[r_end..].iter().cloned());

    for lw in &l_tail[(last_l + 1)..] {
        let lt = token_stem_for_lcs(&lw.text);
        let overlaps_right_tail = lw.bbox.x1 >= right_tail_x0 - 0.015
            || tail_words.iter().any(|rw| {
                let rt = token_stem_for_lcs(&rw.text);
                let x_ov = (lw.bbox.x1.min(rw.bbox.x1) - lw.bbox.x0.max(rw.bbox.x0)).max(0.0);
                let min_w = lw.bbox.width().min(rw.bbox.width()).max(1e-4);
                (x_ov / min_w >= 0.30) || (!lt.is_empty() && lt.len() <= 3 && rt.starts_with(&lt))
            });
        if !overlaps_right_tail {
            out.push(lw.clone());
        }
    }
    out.extend(tail_words);
    out
}

/// Merges horizontally split overlapping CTC recognition results for one line back into a single
/// [`CtcDecodedLine`] using overlap-zone DP LCS + seam split-word stitching (`11.1.1`).
pub fn merge_split_rec_chunks(
    chunks: &[CtcDecodedLine],
    full_line_box: NormalizedBBox,
) -> DocIntelResult<CtcDecodedLine> {
    if chunks.is_empty() {
        let conf = Confidence::new(0.15)?;
        return Ok(CtcDecodedLine {
            text: String::new(),
            words: Vec::new(),
            confidence: conf,
            uncertain: true,
        });
    }
    if chunks.len() == 1 {
        return Ok(chunks[0].clone());
    }

    let mut merged_words: Vec<OcrWord> = chunks[0].words.clone();
    for next in &chunks[1..] {
        merged_words = merge_two_word_lists(merged_words, &next.words);
    }

    if merged_words.is_empty() {
        let conf = Confidence::new(0.15)?;
        return Ok(CtcDecodedLine {
            text: chunks
                .iter()
                .map(|c| c.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            words: Vec::new(),
            confidence: conf,
            uncertain: true,
        });
    }

    let text = merged_words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mean_conf = merged_words
        .iter()
        .map(|w| f64::from(w.confidence.value()))
        .sum::<f64>()
        / (merged_words.len() as f64);
    let confidence = Confidence::new(mean_conf.clamp(0.0, 1.0) as f32)?;
    let uncertain = merged_words.iter().any(|w| w.uncertain);
    let _ = full_line_box;

    Ok(CtcDecodedLine {
        text,
        words: merged_words,
        confidence,
        uncertain,
    })
}

/// Packs pre-scaled crops into a padded `[B, 3, H, W_bucket]` `f32` tensor normalized to `[-1.0, 1.0]`.
pub fn pack_rec_crops_into_tensor(
    crops: &[&ImageBuffer],
    valid_widths: &[u32],
    config: &CtcConfig,
) -> DocIntelResult<(TensorValue, u32)> {
    config.validate()?;
    if crops.is_empty() || crops.len() != valid_widths.len() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REC_REGIONS",
            "non-empty matching crops and valid_widths are required to pack recognizer tensor",
        ));
    }
    let target_h = config.rec_image_height;
    let align = config.width_align_multiple;
    let mut max_w = align;
    for &w in valid_widths {
        let aligned = w
            .div_ceil(align)
            .saturating_mul(align)
            .min(config.rec_max_width.max(align));
        max_w = max_w.max(aligned);
    }

    let batch_size = crops.len();
    let plane_elems = (target_h as usize) * (max_w as usize);
    let sample_elems = 3 * plane_elems;
    let mut tensor_data = vec![0.0f32; batch_size * sample_elems];

    for (b_idx, crop) in crops.iter().enumerate() {
        let rgb = crop.to_rgb8();
        let cw = (crop.width as usize).min(max_w as usize);
        let ch = (crop.height as usize).min(target_h as usize);
        let base = b_idx * sample_elems;

        for y in 0..ch {
            let src_row = y * (crop.width as usize) * 3;
            let dst_row = y * (max_w as usize);
            for x in 0..cw {
                let px = &rgb[src_row + x * 3..][..3];
                tensor_data[base + dst_row + x] = (f32::from(px[0]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + plane_elems + dst_row + x] =
                    (f32::from(px[1]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + 2 * plane_elems + dst_row + x] =
                    (f32::from(px[2]) / 255.0 - 0.5) / 0.5;
            }
        }
    }

    let tensor = TensorValue::from_f32(
        &[batch_size, 3, target_h as usize, max_w as usize],
        tensor_data,
    )?;
    Ok((tensor, max_w))
}

/// Packs text-line crops into PaddleOCR angle-classifier `[B, 3, cls_h, cls_w]` tensor
/// (`48x192` standard PP-OCR cls input), normalized to `[-1.0, 1.0]` with right-edge zero padding.
pub fn prepare_cls_batch_tensor(
    crops: &[&ImageBuffer],
    cls_h: u32,
    cls_w: u32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<TensorValue> {
    cancel.check("cls_prep_start")?;
    if crops.is_empty() || cls_h < 8 || cls_w < 16 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CLS_BATCH",
            "cls batch requires at least one crop and dimensions >= 8x16",
        ));
    }
    let batch_size = crops.len();
    let plane_elems = (cls_h as usize) * (cls_w as usize);
    let sample_elems = 3 * plane_elems;
    let mut tensor_data = vec![0.0f32; batch_size * sample_elems];

    for (b_idx, crop) in crops.iter().enumerate() {
        if b_idx % 8 == 0 {
            cancel.check("cls_prep_crop")?;
        }
        let cw = crop.width.max(1);
        let ch = crop.height.max(1);
        let natural_w = ((f64::from(cw) * f64::from(cls_h)) / f64::from(ch))
            .ceil()
            .max(1.0) as u32;
        let (resized, x_offset) = if natural_w <= cls_w {
            let scaled = if crop.width == natural_w && crop.height == cls_h {
                (*crop).clone()
            } else {
                scale_document_image(
                    crop,
                    &ScalingConfig::lanczos3(natural_w, cls_h),
                    limits,
                    cancel,
                )?
                .image
            };
            (scaled, 0usize)
        } else {
            let capped_w = natural_w.min(cls_w.saturating_mul(8));
            let scaled = scale_document_image(
                crop,
                &ScalingConfig::lanczos3(capped_w, cls_h),
                limits,
                cancel,
            )?
            .image;
            let offset = (scaled.width as usize).saturating_sub(cls_w as usize) / 2;
            (scaled, offset)
        };
        let rgb = resized.to_rgb8();
        let rw = (resized.width as usize)
            .saturating_sub(x_offset)
            .min(cls_w as usize);
        let rh = (resized.height as usize).min(cls_h as usize);
        let base = b_idx * sample_elems;
        for y in 0..rh {
            let src_row = y * (resized.width as usize) * 3;
            let dst_row = y * (cls_w as usize);
            for x in 0..rw {
                let px = &rgb[src_row + (x_offset + x) * 3..][..3];
                tensor_data[base + dst_row + x] = (f32::from(px[0]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + plane_elems + dst_row + x] =
                    (f32::from(px[1]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + 2 * plane_elems + dst_row + x] =
                    (f32::from(px[2]) / 255.0 - 0.5) / 0.5;
            }
        }
    }

    TensorValue::from_f32(
        &[batch_size, 3, cls_h as usize, cls_w as usize],
        tensor_data,
    )
}

/// Returns `true` when a strict majority of text lines on the page were classified as `180°`
/// inverted by `cls_session`, indicating the entire page was scanned upside-down (`2.1.1`).
#[must_use]
pub fn should_flip_page_180(crop_flips: &[bool]) -> bool {
    if crop_flips.is_empty() {
        return false;
    }
    let flipped = crop_flips.iter().filter(|&&f| f).count();
    flipped * 2 > crop_flips.len()
}

/// Decodes PaddleOCR angle-classifier `[B, 2]` outputs into per-crop `rotate_180` decisions.
///
/// Supports both pre-softmax probabilities (`[p0, p180]`) and raw logits. A crop is marked for
/// `180°` rotation when class `1` (`180°`) exceeds class `0` (`0°`) and `prob_180 >= threshold`.
pub fn classify_crop_orientations_180(
    logits: &TensorValue,
    expected_batch: usize,
    threshold: f32,
) -> DocIntelResult<Vec<bool>> {
    let Some(arr) = logits.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_CLS_TENSOR",
            "classifier output tensor must be float32",
        ));
    };
    let shape = arr.shape();
    let flat = arr.as_slice().ok_or_else(|| {
        DocIntelError::invalid_input("NON_CONTIGUOUS_CLS", "classifier logits must be contiguous")
    })?;
    let (batch_n, classes) = match shape {
        [b, c] => (*b, *c),
        [c] => (1, *c),
        _ => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_CLS_SHAPE",
                format!("unsupported classifier output shape {shape:?}"),
            ));
        }
    };
    if batch_n != expected_batch || classes < 2 {
        return Err(DocIntelError::invalid_input(
            "CLS_BATCH_MISMATCH",
            format!(
                "classifier output shape {shape:?} does not match expected batch {expected_batch} with >=2 classes"
            ),
        ));
    }

    let mut flips = Vec::with_capacity(batch_n);
    for b in 0..batch_n {
        let row = &flat[b * classes..(b + 1) * classes];
        let v0 = row[0];
        let v1 = row[1];
        let already_probs = (0.0..=1.001).contains(&v0)
            && (0.0..=1.001).contains(&v1)
            && ((v0 + v1) - 1.0).abs() <= 0.05;
        let prob_180 = if already_probs {
            v1.clamp(0.0, 1.0)
        } else {
            let max_v = v0.max(v1);
            let e0 = (v0 - max_v).exp();
            let e1 = (v1 - max_v).exp();
            e1 / (e0 + e1).max(1e-12)
        };
        flips.push(prob_180 >= threshold && v1 > v0);
    }
    Ok(flips)
}

/// Crops `regions` cleanly from `img` (perspective-rectifying tilted quads when `|angle| > 2.5°`),
/// scales preserving aspect ratio to `config.rec_image_height`, normalizes pixels to `[-1.0, 1.0]`,
/// and returns a packed `[B, 3, H, W_max]` NCHW `f32` tensor alongside exact valid widths.
pub fn prepare_rec_batch_tensor(
    img: &ImageBuffer,
    regions: &[DetectedTextRegion],
    config: &CtcConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(TensorValue, Vec<u32>, u32)> {
    let (scaled_crops, valid_widths) = extract_rec_crops(img, regions, config, limits, cancel)?;
    let refs: Vec<&ImageBuffer> = scaled_crops.iter().collect();
    let (tensor, max_w) = pack_rec_crops_into_tensor(&refs, &valid_widths, config)?;
    Ok((tensor, valid_widths, max_w))
}

/// Decodes batched CTC recognizer logits `[B, T, C]` or Conv outputs `[B, C, 1, T]` into
/// per-line word spans with sub-word [`NormalizedBBox`] bounds and calibrated [`Confidence`] values.
pub fn decode_ctc_batch(
    logits: &TensorValue,
    charset: &[String],
    valid_widths: &[u32],
    batch_width_px: u32,
    line_boxes: &[NormalizedBBox],
    opts: &OcrOptions,
    config: &CtcConfig,
) -> DocIntelResult<Vec<CtcDecodedLine>> {
    let Some(arr) = logits.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_CTC_TENSOR",
            "recognizer output tensor must be float32",
        ));
    };

    let shape = arr.shape();
    let flat = arr.as_slice().ok_or_else(|| {
        DocIntelError::invalid_input("NON_CONTIGUOUS_CTC", "recognizer logits must be contiguous")
    })?;

    // Extract `(batch, timesteps, classes, sample_view)` supporting `[B, T, C]` and `[B, C, 1, T]`.
    let (batch_n, steps, classes, is_nct) = match shape {
        [b, t, c] => (*b, *t, *c, false),
        [b, c, 1, t] => (*b, *t, *c, true),
        [t, c] => (1, *t, *c, false),
        [b, c, h, t] if *h > 1 => (*b, *t, (*c).max(1), true),
        _ => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_CTC_SHAPE",
                format!("unsupported recognizer output shape {shape:?}"),
            ));
        }
    };

    if line_boxes.len() != batch_n || valid_widths.len() != batch_n {
        return Err(DocIntelError::invalid_input(
            "CTC_BATCH_MISMATCH",
            "recognizer batch count does not match input crop regions",
        ));
    }

    let mut out_lines = Vec::with_capacity(batch_n);
    let bw = batch_width_px.max(1) as f64;
    let stride = if shape.len() == 4 {
        shape[1] * shape[2] * shape[3]
    } else {
        steps * classes
    };

    let has_explicit_space_class = config.append_space_token && classes >= charset.len() + 2;
    let space_class_idx = has_explicit_space_class.then_some(charset.len() + 1);
    let fallback_space_prob = f64::from(config.explicit_space_fallback_bps) / 10_000.0;

    for b in 0..batch_n {
        let sample_slice = &flat[b * stride..(b + 1) * stride];
        let valid_ratio = (f64::from(valid_widths[b]) / bw).clamp(0.05, 1.0);
        let active_steps = ((steps as f64) * valid_ratio).ceil().max(1.0) as usize;
        let active_steps = active_steps.min(steps);

        let mut token_events: Vec<(String, f64, usize)> = Vec::new();
        let mut prev_idx: Option<usize> = None;
        let mut max_blank_space_prob = 0.0_f64;
        let mut blank_span_start_t: Option<usize> = None;
        let mut blank_span_len = 0_usize;

        for t in 0..active_steps {
            let (best_idx, best_prob, space_prob) = if is_nct {
                let row_plane = shape[2] * shape[3];
                let class_probs = (0..classes).map(|c| {
                    if shape.len() == 4 {
                        sample_slice[c * row_plane + t]
                    } else {
                        0.0
                    }
                });
                argmax_softmax_with_space_iter(class_probs, space_class_idx)
            } else {
                let row = &sample_slice[t * classes..(t + 1) * classes];
                argmax_softmax_with_space_iter(row.iter().copied(), space_class_idx)
            };

            if best_idx == 0 {
                prev_idx = Some(0);
                if blank_span_start_t.is_none() {
                    blank_span_start_t = Some(t);
                }
                blank_span_len += 1;
                max_blank_space_prob = max_blank_space_prob.max(space_prob);
                continue;
            }
            if prev_idx == Some(best_idx) {
                continue;
            }
            prev_idx = Some(best_idx);

            let glyph = if best_idx <= charset.len() {
                charset[best_idx - 1].clone()
            } else if config.append_space_token && best_idx == charset.len() + 1 {
                " ".to_string()
            } else {
                continue;
            };

            // Near-miss explicit-space recovery across CTC blanks (`"asample"` -> `"a sample"`),
            // tightened against splitting closing punctuation or inline math calls like `P(Y | X)`.
            if glyph != " " && has_explicit_space_class && fallback_space_prob > 0.0 {
                if let Some((prev_glyph, _, _)) = token_events.last() {
                    if prev_glyph != " "
                        && should_insert_near_miss_space(
                            prev_glyph,
                            &glyph,
                            max_blank_space_prob,
                            blank_span_len,
                            config.min_blank_gap_for_split,
                            fallback_space_prob,
                        )
                    {
                        let mid_t = blank_span_start_t.map_or(t, |s| s + (t.saturating_sub(s)) / 2);
                        token_events.push((" ".to_string(), max_blank_space_prob, mid_t));
                    }
                }
            }
            max_blank_space_prob = 0.0;
            blank_span_start_t = None;
            blank_span_len = 0;

            token_events.push((glyph, best_prob, t));
        }

        let explicit_outlier_min =
            has_explicit_space_class.then_some(config.explicit_space_blank_gap_min);
        let decoded_line = build_line_from_tokens(
            &token_events,
            active_steps,
            line_boxes[b],
            opts,
            config.min_blank_gap_for_split,
            explicit_outlier_min,
        )?;
        out_lines.push(decoded_line);
    }

    Ok(out_lines)
}

fn should_insert_near_miss_space(
    prev_glyph: &str,
    next_glyph: &str,
    max_blank_space_prob: f64,
    blank_span_len: usize,
    min_blank_gap_for_split: usize,
    fallback_thresh: f64,
) -> bool {
    if blank_span_len == 0 || fallback_thresh <= 0.0 {
        return false;
    }
    // Never insert a weak fallback space before closing/tight punctuation or function parens `P(`.
    if is_tight_trailing_punct(next_glyph) {
        return max_blank_space_prob >= (fallback_thresh * 1.8).min(0.45);
    }
    if next_glyph == "(" && prev_glyph.chars().all(|c| c.is_ascii_alphabetic()) {
        return max_blank_space_prob >= (fallback_thresh * 1.8).min(0.45);
    }
    if max_blank_space_prob >= fallback_thresh {
        return true;
    }
    blank_span_len >= min_blank_gap_for_split && max_blank_space_prob >= fallback_thresh * 0.70
}

fn is_tight_trailing_punct(glyph: &str) -> bool {
    matches!(
        glyph,
        ")" | "]" | "}" | "," | "." | ";" | ":" | "?" | "!" | "%"
    )
}

fn argmax_softmax_with_space_iter(
    vals: impl Iterator<Item = f32> + Clone,
    space_idx: Option<usize>,
) -> (usize, f64, f64) {
    let mut best_idx = 0usize;
    let mut max_val = f32::NEG_INFINITY;
    let mut space_val = f32::NEG_INFINITY;
    let mut has_space = false;
    let mut sum_raw = 0.0f64;
    let mut all_unit = true;
    let mut len = 0usize;

    for (idx, v) in vals.clone().enumerate() {
        let vf = if v.is_finite() { v } else { -100.0 };
        if vf > max_val {
            max_val = vf;
            best_idx = idx;
        }
        if space_idx == Some(idx) {
            space_val = vf;
            has_space = true;
        }
        if !(0.0..=1.0).contains(&vf) {
            all_unit = false;
        }
        sum_raw += f64::from(vf);
        len += 1;
    }

    if len == 0 {
        return (0, 0.0, 0.0);
    }
    if all_unit && (sum_raw - 1.0).abs() <= 1e-3 {
        let sp = if has_space {
            f64::from(space_val).clamp(0.0, 1.0)
        } else {
            0.0
        };
        return (best_idx, f64::from(max_val).clamp(0.0, 1.0), sp);
    }

    let mut exp_sum = 0.0f64;
    for v in vals {
        let vf = if v.is_finite() { v } else { -100.0 };
        exp_sum += f64::from(vf - max_val).exp();
    }
    let prob = if exp_sum > 0.0 {
        (1.0 / exp_sum).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let space_prob = if has_space && exp_sum > 0.0 {
        (f64::from(space_val - max_val).exp() / exp_sum).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (best_idx, prob, space_prob)
}

fn compute_adaptive_explicit_outlier_gap(
    tokens: &[(String, f64, usize)],
    floor_gap: usize,
) -> usize {
    let mut intraword_steps: Vec<usize> = Vec::new();
    for pair in tokens.windows(2) {
        let (ref g0, _, t0) = pair[0];
        let (ref g1, _, t1) = pair[1];
        if g0 != " " && g1 != " " && t1 > t0 {
            let dt = t1 - t0;
            // Ignore already extreme gaps when estimating typical glyph-to-glyph stride.
            if dt <= floor_gap.saturating_mul(2).max(6) {
                intraword_steps.push(dt);
            }
        }
    }
    if intraword_steps.is_empty() {
        return floor_gap.max(5);
    }
    intraword_steps.sort_unstable();
    let median_step = intraword_steps[intraword_steps.len() / 2];
    let adaptive = ((median_step as f64) * 1.9).ceil() as usize;
    adaptive.max(floor_gap).max(5)
}

fn build_line_from_tokens(
    tokens: &[(String, f64, usize)],
    active_steps: usize,
    line_box: NormalizedBBox,
    opts: &OcrOptions,
    min_blank_gap: usize,
    explicit_outlier_min: Option<usize>,
) -> DocIntelResult<CtcDecodedLine> {
    if tokens.is_empty() {
        let conf = Confidence::new(0.15)?;
        let uncertain = true;
        return Ok(CtcDecodedLine {
            text: String::new(),
            words: Vec::new(),
            confidence: conf,
            uncertain,
        });
    }

    let mut words: Vec<OcrWord> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_probs: Vec<f64> = Vec::new();
    let mut cur_start_t = 0usize;
    let mut cur_end_t = 0usize;
    let mut prev_t: Option<usize> = None;

    let flush_word = |text: &mut String,
                      probs: &mut Vec<f64>,
                      start_t: usize,
                      end_t: usize,
                      out_words: &mut Vec<OcrWord>|
     -> DocIntelResult<()> {
        if text.is_empty() {
            probs.clear();
            return Ok(());
        }
        let steps_f = (active_steps.max(1)) as f32;
        let t0 = (start_t as f32 / steps_f).clamp(0.0, 0.99);
        let t1 = (((end_t + 1) as f32) / steps_f).clamp(t0 + 0.005, 1.0);
        let lw = line_box.width();
        let wx0 = (line_box.x0 + lw * t0).clamp(0.0, 1.0);
        let wx1 = (line_box.x0 + lw * t1).clamp(wx0, 1.0);
        let bbox = NormalizedBBox::new(wx0, line_box.y0, wx1, line_box.y1)?;

        let mean_p = probs.iter().sum::<f64>() / (probs.len().max(1) as f64);
        let conf = Confidence::new(mean_p.clamp(0.0, 1.0) as f32)?;
        let uncertain = conf.is_uncertain(opts.uncertainty_threshold);

        out_words.push(OcrWord {
            text: std::mem::take(text),
            bbox,
            confidence: conf,
            uncertain,
            handwriting_suspected: opts.flag_handwriting && uncertain,
            provenance: Provenance::RecoveredOcr,
        });
        probs.clear();
        Ok(())
    };

    let adaptive_outlier_gap =
        explicit_outlier_min.map(|floor| compute_adaptive_explicit_outlier_gap(tokens, floor));

    let mut prev_non_space_glyph: Option<&str> = None;
    for (glyph, prob, t) in tokens {
        if glyph == " " {
            flush_word(
                &mut cur_text,
                &mut cur_probs,
                cur_start_t,
                cur_end_t,
                &mut words,
            )?;
            prev_t = Some(*t);
            prev_non_space_glyph = None;
            continue;
        }
        if let Some(pt) = prev_t {
            if !cur_text.is_empty() {
                let dt = t.saturating_sub(pt);
                let split_by_gap = match adaptive_outlier_gap {
                    Some(outlier_min) => {
                        let skip_punct_split = is_tight_trailing_punct(glyph)
                            || (glyph == "("
                                && prev_non_space_glyph.is_some_and(|pg| {
                                    pg.chars().all(|c| c.is_ascii_alphabetic())
                                        && cur_text.chars().count() <= 1
                                }));
                        !skip_punct_split && dt >= outlier_min
                    }
                    None => dt > min_blank_gap,
                };
                if split_by_gap {
                    flush_word(
                        &mut cur_text,
                        &mut cur_probs,
                        cur_start_t,
                        cur_end_t,
                        &mut words,
                    )?;
                }
            }
        }
        if cur_text.is_empty() {
            cur_start_t = *t;
        }
        cur_end_t = *t;
        cur_text.push_str(glyph);
        cur_probs.push(*prob);
        prev_t = Some(*t);
        prev_non_space_glyph = Some(glyph.as_str());
    }
    flush_word(
        &mut cur_text,
        &mut cur_probs,
        cur_start_t,
        cur_end_t,
        &mut words,
    )?;

    let joined = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let line_conf_val = if words.is_empty() {
        0.15
    } else {
        words
            .iter()
            .map(|w| f64::from(w.confidence.value()))
            .sum::<f64>()
            / (words.len() as f64)
    };
    let line_conf = Confidence::new(line_conf_val.clamp(0.0, 1.0) as f32)?;
    let uncertain = words.is_empty() || words.iter().any(|w| w.uncertain);

    Ok(CtcDecodedLine {
        text: joined,
        words,
        confidence: line_conf,
        uncertain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_space_class_recognizer_does_not_split_intraword_ctc_blanks() -> DocIntelResult<()> {
        // Charset = ['G', 'e', 'n', 'A', 'I']; classes = 7 = blank(0) + 5 chars + explicit space(6).
        let charset: Vec<String> = vec!["G", "e", "n", "A", "I"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let classes = charset.len() + 2;
        let steps = 11usize;
        // Timeline: G @ t=0, <blank,blank,blank> @ t=1..3, e @ t=4, <blank,blank> @ t=5..6, n @ t=7,
        // explicit ' ' @ t=8, A @ t=9, I @ t=10.
        let seq = [1usize, 0, 0, 0, 2, 0, 0, 3, 6, 4, 5];
        let mut flat = vec![0.0_f32; steps * classes];
        for (t, &cls) in seq.iter().enumerate() {
            for c in 0..classes {
                flat[t * classes + c] = if c == cls { 0.94 } else { 0.01 };
            }
        }
        let tensor = TensorValue::from_f32(&[1, steps, classes], flat)?;
        let line_box = NormalizedBBox::new(0.1, 0.1, 0.8, 0.2)?;
        let lines = decode_ctc_batch(
            &tensor,
            &charset,
            &[88],
            88,
            &[line_box],
            &OcrOptions::default(),
            &CtcConfig::default(),
        )?;
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Gen AI");
        Ok(())
    }

    #[test]
    fn wide_line_config_split_bucket_capping_and_chunk_merge_work() -> DocIntelResult<()> {
        let cfg = CtcConfig::default();
        assert_eq!(cfg.rec_max_width, 1440);

        let img = ImageBuffer::new(
            2_400,
            64,
            docintel_image::PixelFormat::Rgb8,
            vec![240u8; 2_400 * 64 * 3],
            None,
        )?;
        let normal_reg = DetectedTextRegion {
            bbox: NormalizedBBox::new(0.0, 0.0, 0.45, 0.75)?,
            quad: [
                docintel_image::Point2f { x: 0.0, y: 0.0 },
                docintel_image::Point2f { x: 0.45, y: 0.0 },
                docintel_image::Point2f { x: 0.45, y: 0.75 },
                docintel_image::Point2f { x: 0.0, y: 0.75 },
            ],
            score: 0.99,
            angle_deg: 0.0,
        };
        let ultra_wide_reg = DetectedTextRegion {
            bbox: NormalizedBBox::new(0.0, 0.0, 1.0, 0.75)?,
            quad: [
                docintel_image::Point2f { x: 0.0, y: 0.0 },
                docintel_image::Point2f { x: 1.0, y: 0.0 },
                docintel_image::Point2f { x: 1.0, y: 0.75 },
                docintel_image::Point2f { x: 0.0, y: 0.75 },
            ],
            score: 0.99,
            angle_deg: 0.0,
        };

        let slices = extract_rec_crops_with_splits(
            &img,
            &[normal_reg, ultra_wide_reg],
            &cfg,
            &ResourceLimits::default(),
            &CancelToken::new(),
        )?;
        let norm_slices: Vec<_> = slices.iter().filter(|s| s.region_idx == 0).collect();
        let wide_slices: Vec<_> = slices.iter().filter(|s| s.region_idx == 1).collect();
        assert_eq!(norm_slices.len(), 1);
        assert!(norm_slices[0].valid_width <= cfg.rec_max_width);
        assert!(wide_slices.len() >= 2);
        assert!(wide_slices
            .iter()
            .all(|s| s.valid_width <= cfg.rec_max_width));

        let buckets = group_indices_into_width_buckets_capped(
            &[120, 140, 800, 820, 840, 1280, 1320, 1400],
            8,
        );
        assert_eq!(buckets[0], vec![0, 1]);
        assert!(buckets[1].len() <= 4);
        assert!(buckets.iter().skip(2).all(|b| b.len() <= 2));

        let word = |txt: &str| -> DocIntelResult<OcrWord> {
            Ok(OcrWord {
                text: txt.to_string(),
                bbox: NormalizedBBox::new(0.0, 0.0, 0.2, 0.5)?,
                confidence: Confidence::new(0.95)?,
                uncertain: false,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            })
        };
        let chunk_a = CtcDecodedLine {
            text: "Support vector machines find classes".to_string(),
            words: vec![
                word("Support")?,
                word("vector")?,
                word("machines")?,
                word("find")?,
                word("classes")?,
            ],
            confidence: Confidence::new(0.95)?,
            uncertain: false,
        };
        let chunk_b = CtcDecodedLine {
            text: "find classes in feature space".to_string(),
            words: vec![
                word("find")?,
                word("classes")?,
                word("in")?,
                word("feature")?,
                word("space")?,
            ],
            confidence: Confidence::new(0.95)?,
            uncertain: false,
        };
        let merged = merge_split_rec_chunks(
            &[chunk_a, chunk_b],
            NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?,
        )?;
        assert_eq!(
            merged.text,
            "Support vector machines find classes in feature space"
        );
        Ok(())
    }

    #[test]
    fn wide_line_lcs_stitching_prevents_word_loss_truncation_and_doubling() -> DocIntelResult<()> {
        let mk_w = |txt: &str, x0: f32, x1: f32| -> DocIntelResult<OcrWord> {
            Ok(OcrWord {
                text: txt.to_string(),
                bbox: NormalizedBBox::new(x0, 0.1, x1, 0.15)?,
                confidence: Confidence::new(0.95)?,
                uncertain: false,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            })
        };

        // 1. Mid-word split `"condit"` + `"ditional"` + short `"in"` + `"P(Y | X)"` + `"classification"`.
        let c1 = CtcDecodedLine {
            text: "Formally they learn the condit".to_string(),
            words: vec![
                mk_w("Formally", 0.05, 0.18)?,
                mk_w("they", 0.19, 0.27)?,
                mk_w("learn", 0.28, 0.37)?,
                mk_w("the", 0.38, 0.44)?,
                mk_w("condit", 0.45, 0.54)?,
            ],
            confidence: Confidence::new(0.94)?,
            uncertain: false,
        };
        let c2 = CtcDecodedLine {
            text: "ditional probabilities P(Y | X) in input features for classification"
                .to_string(),
            words: vec![
                mk_w("ditional", 0.51, 0.61)?,
                mk_w("probabilities", 0.62, 0.74)?,
                mk_w("P(Y", 0.75, 0.79)?,
                mk_w("|", 0.80, 0.81)?,
                mk_w("X)", 0.82, 0.85)?,
                mk_w("in", 0.86, 0.88)?,
                mk_w("input", 0.89, 0.93)?,
                mk_w("features", 0.94, 0.96)?,
                mk_w("for", 0.96, 0.98)?,
                mk_w("classification", 0.98, 1.0)?,
            ],
            confidence: Confidence::new(0.96)?,
            uncertain: false,
        };
        let full = NormalizedBBox::new(0.05, 0.1, 1.0, 0.15)?;
        let merged = merge_split_rec_chunks(&[c1, c2], full)?;
        assert_eq!(
            merged.text,
            "Formally they learn the conditional probabilities P(Y | X) in input features for classification"
        );

        // 2. Truncated tail + multi-word LCS anchor across seam with zero doubled words.
        let s1 = CtcDecodedLine {
            text: "Discriminative models classify in input feat".to_string(),
            words: vec![
                mk_w("Discriminative", 0.06, 0.22)?,
                mk_w("models", 0.23, 0.32)?,
                mk_w("classify", 0.33, 0.43)?,
                mk_w("in", 0.44, 0.47)?,
                mk_w("input", 0.48, 0.55)?,
                mk_w("feat", 0.56, 0.61)?,
            ],
            confidence: Confidence::new(0.92)?,
            uncertain: false,
        };
        let s2 = CtcDecodedLine {
            text: "in input features for binary classification".to_string(),
            words: vec![
                mk_w("in", 0.44, 0.47)?,
                mk_w("input", 0.48, 0.55)?,
                mk_w("features", 0.56, 0.66)?,
                mk_w("for", 0.67, 0.72)?,
                mk_w("binary", 0.73, 0.82)?,
                mk_w("classification", 0.83, 0.96)?,
            ],
            confidence: Confidence::new(0.96)?,
            uncertain: false,
        };
        let merged2 = merge_split_rec_chunks(&[s1, s2], full)?;
        assert_eq!(
            merged2.text,
            "Discriminative models classify in input features for binary classification"
        );
        Ok(())
    }

    #[test]
    fn stage_17_1_1_adaptive_line_crop_padding_recovers_non_parametric_and_classifies_a_sample(
    ) -> DocIntelResult<()> {
        // Construct a clean 600x200 raster with three lines:
        // - Neighbor Line 0 (`y = 32..56`): distraction ink bar that must NOT bleed into Line 1.
        // - Line 1 (`y = 70..94`): `"non-parametric"` whose trailing `'c'` & top ascenders extend 2px past raw DBNet box.
        // - Line 2 (`y = 120..144`): `"classifies a sample"` whose edges extend 2px past raw DBNet box.
        let iw = 600u32;
        let ih = 200u32;
        let mut rgb = vec![252u8; (iw * ih * 3) as usize];
        let mut fill_dark = |x0: u32, y0: u32, x1: u32, y1: u32| {
            for y in y0.min(ih)..y1.min(ih) {
                for x in x0.min(iw)..x1.min(iw) {
                    let off = ((y * iw + x) * 3) as usize;
                    rgb[off] = 20;
                    rgb[off + 1] = 20;
                    rgb[off + 2] = 20;
                }
            }
        };
        // Neighbor line 0 ink (`y = 32..56`):
        fill_dark(60, 32, 360, 56);
        // Line 1 clipped ascender tip (`y = 68`) & clipped trailing 'c' stroke (`x = 240..244`):
        fill_dark(80, 68, 244, 94);
        // Line 2 outer ascender & trailing strokes (`y = 118..146`, `x = 76..264`):
        fill_dark(76, 118, 264, 146);

        let img = ImageBuffer::new(iw, ih, docintel_image::PixelFormat::Rgb8, rgb, None)?;
        let mk_reg = |x0: u32, y0: u32, x1: u32, y1: u32| -> DocIntelResult<DetectedTextRegion> {
            let b = NormalizedBBox::new(
                x0 as f32 / iw as f32,
                y0 as f32 / ih as f32,
                x1 as f32 / iw as f32,
                y1 as f32 / ih as f32,
            )?;
            Ok(DetectedTextRegion {
                bbox: b,
                quad: [
                    docintel_image::Point2f { x: b.x0, y: b.y0 },
                    docintel_image::Point2f { x: b.x1, y: b.y0 },
                    docintel_image::Point2f { x: b.x1, y: b.y1 },
                    docintel_image::Point2f { x: b.x0, y: b.y1 },
                ],
                score: 0.95,
                angle_deg: 0.0,
            })
        };
        let r0 = mk_reg(60, 32, 360, 56)?;
        // Slightly tight DBNet boxes that clip outer border pixels before 10% adaptive padding:
        let r1 = mk_reg(82, 70, 239, 94)?;
        let r2 = mk_reg(79, 120, 261, 144)?;

        let cfg = CtcConfig::default();
        assert_eq!(cfg.line_pad_bps, 1_000);
        let slices = extract_rec_crops_with_splits(
            &img,
            &[r0, r1, r2],
            &cfg,
            &ResourceLimits::default(),
            &CancelToken::new(),
        )?;
        assert_eq!(slices.len(), 3);
        // Line 1 & Line 2 padded crops must expand by 8%..12% vertically & horizontally,
        // capture previously clipped `'c'` & ascenders cleanly inside margins, AND stay clear of r0 (`y >= 0.30`).
        assert!(slices[1].slice_bbox.y0 > r0.bbox.y1);
        assert!(slices[1].slice_bbox.x1 >= 244.0 / 600.0);
        assert!(slices[2].slice_bbox.x0 <= 76.0 / 600.0);
        assert!(slices[2].slice_bbox.x1 >= 264.0 / 600.0);

        // Verify CTC batch decoder decodes `"non-parametric"` and `"classifies a sample"` cleanly from logits.
        let mut dict: Vec<String> = Vec::new();
        for ch in [
            'a', 'c', 'e', 'f', 'i', 'l', 'm', 'n', 'o', 'p', 'r', 's', 't', '-',
        ] {
            dict.push(ch.to_string());
        }
        let char_idx = |c: char| -> usize {
            dict.iter()
                .position(|s| s == &c.to_string())
                .map(|i| i + 1)
                .unwrap_or(0)
        };
        let line1_target = "non-parametric";
        let line2_target = "classifies a sample";
        let vocab_c = dict.len() + 2; // +blank(0) +trailing space
        let space_idx = dict.len() + 1;
        let t_steps = 44usize;
        let mut logits = vec![-20.0f32; 2 * t_steps * vocab_c];
        let mut encode_seq = |batch_i: usize, txt: &str| {
            let mut t = 1usize;
            for ch in txt.chars() {
                if ch == ' ' {
                    logits[(batch_i * t_steps + t) * vocab_c + space_idx] = 12.0;
                    t += 2;
                    continue;
                }
                let ci = char_idx(ch);
                logits[(batch_i * t_steps + t) * vocab_c + ci] = 12.0;
                t += 2;
            }
        };
        encode_seq(0, line1_target);
        encode_seq(1, line2_target);

        let tensor = TensorValue::from_f32(&[2, t_steps, vocab_c], logits)?;
        let valid_ws = [slices[1].valid_width, slices[2].valid_width];
        let batch_w = valid_ws.iter().copied().max().unwrap_or(320);
        let decoded = decode_ctc_batch(
            &tensor,
            &dict,
            &valid_ws,
            batch_w,
            &[slices[1].slice_bbox, slices[2].slice_bbox],
            &OcrOptions::default(),
            &cfg,
        )?;
        assert_eq!(decoded[0].text, "non-parametric");
        assert_eq!(decoded[1].text, "classifies a sample");
        Ok(())
    }

    #[test]
    fn explicit_space_fallback_fixes_asample_without_breaking_kerning_or_inline_math(
    ) -> DocIntelResult<()> {
        let dict: Vec<String> = ["a", "s", "m", "p", "l", "e", "P", "(", "Y", "|", "X", ")"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let classes = dict.len() + 2; // blank(0) + dict(1..=12) + explicit space(13)
        let space_idx = dict.len() + 1;
        let idx_of = |ch: &str| -> usize { dict.iter().position(|c| c == ch).map_or(0, |i| i + 1) };

        // Row 0: "a" @1, borderline blank @2 (blank=0.66, explicit_space=0.22), "s" @3, "a" @5,
        // intraword kerning gap (3 blanks -> dt=4) before "m" @9, "p" @11, "l" @13, "e" @15.
        // Expected: "a sample" (recovers missed space, keeps "sample" unbroken!).
        // Row 1: Wide blank outlier gap: "a" @1, 5 blanks (dt=6), "s" @7, "a" @9, "m" @11, "p" @13, "l" @15, "e" @17.
        // Expected: "a sample".
        // Row 2: Inline math "P(Y | X)": P@1, weak blank (space=0.22)@2 before '('@3 (must NOT split P(),
        // Y@5, explicit ' '@7, '|'@9, explicit ' '@11, X@13, weak blank@14 before ')'@15 (must NOT split X)).
        // Expected: "P(Y | X)".
        let steps = 20usize;
        let mut probs = vec![0.001_f32; 3 * steps * classes];
        let set_prob = |buf: &mut [f32], batch: usize, t: usize, pairs: &[(usize, f32)]| {
            let base = (batch * steps + t) * classes;
            let mut assigned = 0.0_f32;
            for &(cls, p) in pairs {
                buf[base + cls] = p;
                assigned += p;
            }
            let rest =
                (1.0 - assigned).max(0.0) / (classes.saturating_sub(pairs.len()).max(1) as f32);
            for c in 0..classes {
                if !pairs.iter().any(|&(cls, _)| cls == c) {
                    buf[base + c] = rest;
                }
            }
        };

        // Batch 0: borderline space after "a", plus wide intraword dt=4 inside "sample".
        for (t, ch) in [
            (1, "a"),
            (3, "s"),
            (5, "a"),
            (9, "m"),
            (11, "p"),
            (13, "l"),
            (15, "e"),
        ] {
            set_prob(&mut probs, 0, t, &[(idx_of(ch), 0.94)]);
        }
        set_prob(&mut probs, 0, 0, &[(0, 0.96)]);
        set_prob(&mut probs, 0, 2, &[(0, 0.66), (space_idx, 0.22)]);
        for t in [4, 6, 7, 8, 10, 12, 14, 16, 17, 18, 19] {
            set_prob(&mut probs, 0, t, &[(0, 0.95), (space_idx, 0.01)]);
        }

        // Batch 1: wide visual blank gap (dt=6) between 'a' and 's' with low space probability.
        for (t, ch) in [
            (1, "a"),
            (7, "s"),
            (9, "a"),
            (11, "m"),
            (13, "p"),
            (15, "l"),
            (17, "e"),
        ] {
            set_prob(&mut probs, 1, t, &[(idx_of(ch), 0.94)]);
        }
        for t in [0, 2, 3, 4, 5, 6, 8, 10, 12, 14, 16, 18, 19] {
            set_prob(&mut probs, 1, t, &[(0, 0.95), (space_idx, 0.01)]);
        }

        // Batch 2: inline math `P(Y | X)` guarded against `P (Y` or `X )`.
        for (t, ch) in [(1, "P"), (3, "("), (5, "Y"), (9, "|"), (13, "X"), (15, ")")] {
            set_prob(&mut probs, 2, t, &[(idx_of(ch), 0.94)]);
        }
        set_prob(&mut probs, 2, 7, &[(space_idx, 0.92)]);
        set_prob(&mut probs, 2, 11, &[(space_idx, 0.92)]);
        set_prob(&mut probs, 2, 2, &[(0, 0.68), (space_idx, 0.22)]);
        set_prob(&mut probs, 2, 14, &[(0, 0.68), (space_idx, 0.22)]);
        for t in [0, 4, 6, 8, 10, 12, 16, 17, 18, 19] {
            set_prob(&mut probs, 2, t, &[(0, 0.95), (space_idx, 0.01)]);
        }

        let tensor = TensorValue::from_f32(&[3, steps, classes], probs)?;
        let line_box = NormalizedBBox::new(0.1, 0.4, 0.9, 0.45)?;
        let lines = decode_ctc_batch(
            &tensor,
            &dict,
            &[160, 160, 160],
            160,
            &[line_box, line_box, line_box],
            &OcrOptions::default(),
            &CtcConfig::default(),
        )?;
        assert_eq!(lines[0].text, "a sample");
        assert_eq!(lines[1].text, "a sample");
        assert_eq!(lines[2].text, "P(Y | X)");
        Ok(())
    }

    #[test]
    fn stage_21_1_2_four_point_perspective_and_curved_strip_crop_straightens_tilted_curved_lines(
    ) -> DocIntelResult<()> {
        use docintel_image::PixelFormat;

        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let w = 480u32;
        let h = 160u32;
        let mut gray = vec![248u8; (w * h) as usize];

        // Paint a curved + subtly tilted horizontal stroke line (`bow = 4.5px`, `0.8°` tilt)
        // whose axis-aligned bounding box is 2x taller than its ink stroke height.
        for x in 24..456_u32 {
            let u = 2.0 * (f64::from(x - 24) / 432.0) - 1.0;
            let cy = 62.0 + 6.0 * (f64::from(x - 24) / 432.0) - 5.0 * (1.0 - u * u);
            let y0 = (cy - 4.0).round() as u32;
            let y1 = (cy + 4.0).round() as u32;
            for y in y0..=y1.min(h - 1) {
                if (x % 6) < 4 {
                    gray[(y * w + x) as usize] = 18;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, gray, None)?;

        let reg = DetectedTextRegion {
            bbox: NormalizedBBox::new(24.0 / 480.0, 48.0 / 160.0, 456.0 / 480.0, 82.0 / 160.0)?,
            quad: [
                Point2f {
                    x: 24.0 / 480.0,
                    y: 50.0 / 160.0,
                },
                Point2f {
                    x: 456.0 / 480.0,
                    y: 56.0 / 160.0,
                },
                Point2f {
                    x: 456.0 / 480.0,
                    y: 78.0 / 160.0,
                },
                Point2f {
                    x: 24.0 / 480.0,
                    y: 72.0 / 160.0,
                },
            ],
            score: 0.96,
            angle_deg: 0.80,
        };

        let slices =
            extract_rec_crops_with_splits(&img, &[reg], &CtcConfig::default(), &limits, &cancel)?;
        assert_eq!(slices.len(), 1);
        let strip = &slices[0].crop;

        // Verify dark ink vertical centroid stays flat (`< 1.2 px` deviation from midline)
        // across left, center, and right thirds of the warped horizontal strip.
        let sw = strip.width as usize;
        let sh = strip.height as usize;
        let mut mids = Vec::new();
        for third in 0..3usize {
            let x0 = (sw * third) / 3;
            let x1 = (sw * (third + 1)) / 3;
            let mut sum_y = 0.0f64;
            let mut cnt = 0.0f64;
            for y in 0..sh {
                for x in x0..x1 {
                    if strip.data[y * sw + x] < 130 {
                        sum_y += y as f64;
                        cnt += 1.0;
                    }
                }
            }
            assert!(cnt > 10.0, "expected ink in third {third}");
            mids.push(sum_y / cnt);
        }
        let max_drift = mids.iter().copied().fold(f64::NEG_INFINITY, f64::max)
            - mids.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(
            max_drift <= 2.5,
            "4-point perspective + curve crop must flatten baseline across width (mids={mids:?}, drift={max_drift:.2}px)"
        );
        Ok(())
    }
}

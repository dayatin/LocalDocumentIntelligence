//! Non-hallucinatory edge-preserving denoising, proximity-guarded speckle removal,
//! faint duplex bleed-through attenuation, and objective PSNR/SSIM quality metrics
//! (`REQ-IMG-004`).

use std::collections::VecDeque;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult};

use crate::crop::otsu_threshold;
use crate::types::{ImageBuffer, PixelFormat};

/// Configuration for edge-preserving document denoising and artifact cleanup.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DenoiseConfig {
    /// Repairs isolated salt-and-pepper noise pixels that have zero similar 8-neighbors.
    pub suppress_impulse_noise: bool,
    /// Minimum channel delta from 8-neighbor median to trigger impulse repair (`>= 10`, default `36`).
    pub impulse_threshold: u8,
    /// Range sigma for 3x3 bilateral grain smoothing (`0.0` disables; default `22.0`).
    pub bilateral_sigma_range: f32,
    /// Maximum connected component area (`1..=16` px) considered a dust speckle (`0` disables; default `4`).
    pub despeckle_max_area_px: usize,
    /// Minimum pixel distance from any larger stroke required before removing a speckle (`default 12`).
    pub despeckle_proximity_radius_px: usize,
    /// Strength (`0.0..=1.0`) for attenuating faint reverse-side bleed-through (`0.0` disables; default `0.70`).
    pub bleed_through_strength: f32,
}

impl Default for DenoiseConfig {
    fn default() -> Self {
        Self {
            suppress_impulse_noise: true,
            impulse_threshold: 36,
            bilateral_sigma_range: 22.0,
            despeckle_max_area_px: 4,
            despeckle_proximity_radius_px: 12,
            bleed_through_strength: 0.70,
        }
    }
}

/// Summary counters recorded during a [`denoise_document_image`] pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DenoiseReport {
    /// Number of isolated impulse-noise pixel channels repaired.
    pub impulse_pixels_repaired: usize,
    /// Number of isolated dust speckle components cleanly suppressed.
    pub speckles_removed: usize,
    /// Number of faint bleed-through pixels attenuated toward local paper tone.
    pub bleed_pixels_attenuated: usize,
}

/// Output produced by [`denoise_document_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct DenoiseResult {
    /// Denoised document buffer preserving input dimensions and [`PixelFormat`].
    pub image: ImageBuffer,
    /// Per-stage repair telemetry.
    pub report: DenoiseReport,
}

/// Configuration for dedicated duplex show-through / bleed-through suppression (`6.2.1`).
///
/// Lifts faint reverse-page ink blotches toward clean paper tone while strictly protecting
/// primary dark glyphs, sharp thin diagram/chart strokes, and chromatic ink/stamps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BleedSuppressionConfig {
    /// Blending strength (`0.0..=1.0`, default `0.92`) lifting show-through toward paper white.
    pub strength: f32,
    /// Minimum RGB channel spread (`max - min`, default `24`) preserved untouched as color/signature ink.
    pub chromatic_guard: u8,
    /// Minimum local contrast drop below `paper_luma` + edge step required to guard thin diagram strokes (`default 30`).
    pub crisp_edge_guard: u8,
    /// Optional target paper luminance (`Some(252)` for clean white lift, `None` uses measured `paper_luma`).
    pub target_paper_luma: Option<u8>,
}

impl Default for BleedSuppressionConfig {
    fn default() -> Self {
        Self {
            strength: 0.92,
            chromatic_guard: 24,
            crisp_edge_guard: 30,
            target_paper_luma: Some(252),
        }
    }
}

/// Quantitative report returned by [`suppress_bleed_through`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BleedSuppressionReport {
    /// Estimated raw paper luminance (`0..=255`).
    pub estimated_paper_luma: u8,
    /// Target luminance toward which faint bleed-through was lifted.
    pub target_luma: u8,
    /// Number of faint show-through pixels lifted cleanly toward paper tone.
    pub bleed_pixels_suppressed: usize,
}

/// Output produced by [`suppress_bleed_through`].
#[derive(Debug, Clone, PartialEq)]
pub struct BleedSuppressionResult {
    /// Image with faint duplex show-through suppressed cleanly.
    pub image: ImageBuffer,
    /// Bleed suppression statistics.
    pub report: BleedSuppressionReport,
}

/// Objective full-reference image quality comparison metrics (`0.2.3`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageQualityMetrics {
    /// Mean Squared Error across normalized luminance (`0.0` = identical).
    pub mse: f64,
    /// Peak Signal-to-Noise Ratio in decibels (higher is cleaner; capped at `99.0` dB when identical).
    pub psnr_db: f64,
    /// Structural Similarity Index (`0.0..=1.0`, higher indicates stronger structural fidelity).
    pub ssim: f64,
}

/// Computes full-reference MSE, PSNR (dB), and windowed SSIM between two aligned images.
pub fn compute_quality_metrics(
    reference: &ImageBuffer,
    candidate: &ImageBuffer,
) -> DocIntelResult<ImageQualityMetrics> {
    if reference.width != candidate.width || reference.height != candidate.height {
        return Err(DocIntelError::invalid_input(
            "IMAGE_DIMENSION_MISMATCH",
            "reference and candidate images must have identical dimensions for quality comparison",
        ));
    }
    let w = reference.width as usize;
    let h = reference.height as usize;
    if w < 4 || h < 4 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "quality comparison requires images at least 4x4 pixels",
        ));
    }

    let ref_y = reference.to_gray8();
    let cand_y = candidate.to_gray8();

    let mut sq_sum = 0.0_f64;
    for (&a, &b) in ref_y.iter().zip(cand_y.iter()) {
        let diff = f64::from(a) - f64::from(b);
        sq_sum += diff * diff;
    }
    let mse = sq_sum / (ref_y.len() as f64);
    let psnr_db = if mse <= 1e-12 {
        99.0
    } else {
        (10.0 * ((255.0_f64 * 255.0_f64) / mse).log10()).min(99.0)
    };

    // 8x8 tile-averaged SSIM (Wang et al., 2004 constants C1=(0.01*255)^2, C2=(0.03*255)^2).
    const C1: f64 = 6.5025;
    const C2: f64 = 58.5225;
    let block = 8_usize.min(w).min(h);
    let mut ssim_acc = 0.0_f64;
    let mut ssim_blocks = 0_usize;

    let step = block.max(4);
    let mut y = 0_usize;
    while y < h {
        let y_end = (y + block).min(h);
        let mut x = 0_usize;
        while x < w {
            let x_end = (x + block).min(w);
            let mut sum_r = 0.0_f64;
            let mut sum_c = 0.0_f64;
            let mut count = 0.0_f64;
            for yy in y..y_end {
                let row = yy * w;
                for xx in x..x_end {
                    sum_r += f64::from(ref_y[row + xx]);
                    sum_c += f64::from(cand_y[row + xx]);
                    count += 1.0;
                }
            }
            let mean_r = sum_r / count;
            let mean_c = sum_c / count;

            let mut var_r = 0.0_f64;
            let mut var_c = 0.0_f64;
            let mut cov_rc = 0.0_f64;
            for yy in y..y_end {
                let row = yy * w;
                for xx in x..x_end {
                    let dr = f64::from(ref_y[row + xx]) - mean_r;
                    let dc = f64::from(cand_y[row + xx]) - mean_c;
                    var_r += dr * dr;
                    var_c += dc * dc;
                    cov_rc += dr * dc;
                }
            }
            let denom_n = (count - 1.0).max(1.0);
            var_r /= denom_n;
            var_c /= denom_n;
            cov_rc /= denom_n;

            let num = (2.0 * mean_r * mean_c + C1) * (2.0 * cov_rc + C2);
            let den = (mean_r * mean_r + mean_c * mean_c + C1) * (var_r + var_c + C2);
            ssim_acc += (num / den).clamp(0.0, 1.0);
            ssim_blocks += 1;
            x += step;
        }
        y += step;
    }

    let ssim = if ssim_blocks > 0 {
        ssim_acc / (ssim_blocks as f64)
    } else {
        1.0
    };

    Ok(ImageQualityMetrics { mse, psnr_db, ssim })
}

/// Applies non-hallucinatory denoising, proximity-safe despeckling, and optional duplex
/// bleed-through attenuation while preserving crisp document strokes and punctuation.
pub fn denoise_document_image(
    image: &ImageBuffer,
    config: &DenoiseConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DenoiseResult> {
    cancel.check("denoise_start")?;
    validate_denoise_config(config)?;
    if image.width < 3 || image.height < 3 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "denoising requires images at least 3x3 pixels",
        ));
    }

    let w = image.width as usize;
    let h = image.height as usize;
    let ch = image.format.channels();
    let color_ch = if image.format == PixelFormat::Rgba8 {
        3
    } else {
        ch
    };

    let mut working = image.data.clone();
    let mut report = DenoiseReport::default();

    // Stage 1: Selective isolated impulse (salt-and-pepper) repair preserving thin strokes.
    if config.suppress_impulse_noise {
        let (next_buf, repaired) = repair_isolated_impulses(
            &working,
            w,
            h,
            ch,
            color_ch,
            config.impulse_threshold,
            cancel,
        )?;
        working = next_buf;
        report.impulse_pixels_repaired = repaired;
    }

    // Stage 2: Fast LUT-driven 3x3 edge-preserving bilateral grain smoothing.
    if config.bilateral_sigma_range > 0.5 {
        cancel.check("denoise_bilateral")?;
        working = apply_bilateral_3x3(
            &working,
            w,
            h,
            ch,
            color_ch,
            config.bilateral_sigma_range,
            cancel,
        )?;
    }

    // Stage 3: Proximity-guarded connected-component dust speckle removal.
    if config.despeckle_max_area_px > 0 {
        cancel.check("denoise_despeckle")?;
        let removed = remove_isolated_speckles(
            &mut working,
            w,
            h,
            ch,
            image.format,
            config.despeckle_max_area_px,
            config.despeckle_proximity_radius_px,
        );
        report.speckles_removed = removed;
    }

    // Stage 4: Faint reverse-side duplex bleed-through attenuation (never erodes primary strokes).
    if config.bleed_through_strength > 0.01 {
        cancel.check("denoise_bleed")?;
        let bleed_cfg = BleedSuppressionConfig {
            strength: config.bleed_through_strength,
            target_paper_luma: None,
            ..BleedSuppressionConfig::default()
        };
        let bleed_rep = suppress_bleed_through_in_place(
            &mut working,
            w,
            h,
            ch,
            image.format,
            &bleed_cfg,
            cancel,
        )?;
        report.bleed_pixels_attenuated = bleed_rep.bleed_pixels_suppressed;
    }

    let out_img = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        working,
        image.header.clone(),
    )?;
    Ok(DenoiseResult {
        image: out_img,
        report,
    })
}

fn validate_denoise_config(cfg: &DenoiseConfig) -> DocIntelResult<()> {
    if !cfg.bilateral_sigma_range.is_finite() || !(0.0..=150.0).contains(&cfg.bilateral_sigma_range)
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_BILATERAL_SIGMA",
            "bilateral_sigma_range must be finite and within 0.0..=150.0",
        ));
    }
    if !cfg.bleed_through_strength.is_finite() || !(0.0..=1.0).contains(&cfg.bleed_through_strength)
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_BLEED_STRENGTH",
            "bleed_through_strength must be finite and within 0.0..=1.0",
        ));
    }
    if cfg.despeckle_max_area_px > 64 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DESPECKLE_AREA",
            "despeckle_max_area_px must be <= 64 to prevent glyph loss",
        ));
    }
    Ok(())
}

fn repair_isolated_impulses(
    src: &[u8],
    w: usize,
    h: usize,
    ch: usize,
    color_ch: usize,
    thresh: u8,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<u8>, usize)> {
    let mut dst = src.to_vec();
    let mut repaired = 0usize;
    let sim_tol = (thresh / 2).max(8);

    for y in 1..(h - 1) {
        if y % 256 == 0 {
            cancel.check("denoise_impulse_rows")?;
        }
        let row_m1 = (y - 1) * w;
        let row_0 = y * w;
        let row_p1 = (y + 1) * w;
        for x in 1..(w - 1) {
            let center_off = (row_0 + x) * ch;
            for c in 0..color_ch {
                let val = src[center_off + c];
                let n_top = src[(row_m1 + x) * ch + c];
                if n_top.abs_diff(val) <= sim_tol {
                    continue;
                }
                let n_bot = src[(row_p1 + x) * ch + c];
                if n_bot.abs_diff(val) <= sim_tol {
                    continue;
                }
                let n_left = src[(row_0 + x - 1) * ch + c];
                if n_left.abs_diff(val) <= sim_tol {
                    continue;
                }
                let n_right = src[(row_0 + x + 1) * ch + c];
                if n_right.abs_diff(val) <= sim_tol {
                    continue;
                }
                let n_tl = src[(row_m1 + x - 1) * ch + c];
                let n_tr = src[(row_m1 + x + 1) * ch + c];
                let n_bl = src[(row_p1 + x - 1) * ch + c];
                let n_br = src[(row_p1 + x + 1) * ch + c];
                if n_tl.abs_diff(val) <= sim_tol
                    || n_tr.abs_diff(val) <= sim_tol
                    || n_bl.abs_diff(val) <= sim_tol
                    || n_br.abs_diff(val) <= sim_tol
                {
                    continue;
                }
                let mut nbrs = [n_tl, n_top, n_tr, n_left, n_right, n_bl, n_bot, n_br];
                nbrs.sort_unstable();
                let med = ((u16::from(nbrs[3]) + u16::from(nbrs[4])) / 2) as u8;
                if val.abs_diff(med) >= thresh {
                    dst[center_off + c] = med;
                    repaired += 1;
                }
            }
        }
    }

    Ok((dst, repaired))
}

fn apply_bilateral_3x3(
    src: &[u8],
    w: usize,
    h: usize,
    ch: usize,
    color_ch: usize,
    sigma_r: f32,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    let mut range_lut = [0_u32; 256];
    let inv_two_var = 1.0_f32 / (2.0 * sigma_r * sigma_r);
    for (diff, slot) in range_lut.iter_mut().enumerate() {
        let d = diff as f32;
        *slot = ((-(d * d) * inv_two_var).exp() * 256.0).round() as u32;
    }

    let mut dst = src.to_vec();
    let row_stride = w * ch;
    for y in 1..(h - 1) {
        if y % 256 == 0 {
            cancel.check("denoise_bilateral_rows")?;
        }
        let r0 = &src[(y - 1) * row_stride..y * row_stride];
        let r1 = &src[y * row_stride..(y + 1) * row_stride];
        let r2 = &src[(y + 1) * row_stride..(y + 2) * row_stride];
        let out_row = &mut dst[y * row_stride..(y + 1) * row_stride];
        for x in 1..(w - 1) {
            let xl = (x - 1) * ch;
            let xc = x * ch;
            let xr = (x + 1) * ch;
            for c in 0..color_ch {
                let center = r1[xc + c];
                let p01 = r0[xc + c];
                let p10 = r1[xl + c];
                let p12 = r1[xr + c];
                let p21 = r2[xc + c];
                let p00 = r0[xl + c];
                let p02 = r0[xr + c];
                let p20 = r2[xl + c];
                let p22 = r2[xr + c];
                if p01 == center
                    && p10 == center
                    && p12 == center
                    && p21 == center
                    && p00 == center
                    && p02 == center
                    && p20 == center
                    && p22 == center
                {
                    continue;
                }
                let w00 = range_lut[usize::from(center.abs_diff(p00))];
                let w01 = 2 * range_lut[usize::from(center.abs_diff(p01))];
                let w02 = range_lut[usize::from(center.abs_diff(p02))];
                let w10 = 2 * range_lut[usize::from(center.abs_diff(p10))];
                let w11 = 4 * 256_u32;
                let w12 = 2 * range_lut[usize::from(center.abs_diff(p12))];
                let w20 = range_lut[usize::from(center.abs_diff(p20))];
                let w21 = 2 * range_lut[usize::from(center.abs_diff(p21))];
                let w22 = range_lut[usize::from(center.abs_diff(p22))];

                let acc_w = w00 + w01 + w02 + w10 + w11 + w12 + w20 + w21 + w22;
                let acc_val = w00 * u32::from(p00)
                    + w01 * u32::from(p01)
                    + w02 * u32::from(p02)
                    + w10 * u32::from(p10)
                    + w11 * u32::from(center)
                    + w12 * u32::from(p12)
                    + w20 * u32::from(p20)
                    + w21 * u32::from(p21)
                    + w22 * u32::from(p22);
                out_row[xc + c] = ((acc_val + acc_w / 2) / acc_w.max(1)).min(255) as u8;
            }
        }
    }
    Ok(dst)
}

fn compute_luma_plane(buf: &[u8], w: usize, h: usize, ch: usize, fmt: PixelFormat) -> Vec<u8> {
    let mut y_plane = Vec::with_capacity(w * h);
    match fmt {
        PixelFormat::Gray8 => y_plane.extend_from_slice(buf),
        PixelFormat::Rgb8 | PixelFormat::Rgba8 => {
            for px in buf.chunks_exact(ch) {
                let luma = (299_u32 * u32::from(px[0])
                    + 587_u32 * u32::from(px[1])
                    + 114_u32 * u32::from(px[2])
                    + 500_u32)
                    / 1_000_u32;
                y_plane.push(luma as u8);
            }
        }
    }
    y_plane
}

fn paper_percentile_luma(luma: &[u8], percentile_num: usize, percentile_den: usize) -> u8 {
    let mut hist = [0_usize; 256];
    for &p in luma {
        hist[usize::from(p)] += 1;
    }
    let target = (luma.len() * percentile_num) / percentile_den.max(1);
    let mut acc = 0_usize;
    for (val, &cnt) in hist.iter().enumerate() {
        acc += cnt;
        if acc >= target {
            return val as u8;
        }
    }
    240
}

fn remove_isolated_speckles(
    buf: &mut [u8],
    w: usize,
    h: usize,
    ch: usize,
    fmt: PixelFormat,
    max_area_px: usize,
    proximity_radius_px: usize,
) -> usize {
    let luma = compute_luma_plane(buf, w, h, ch, fmt);
    let paper_luma = paper_percentile_luma(&luma, 80, 100);
    let otsu = otsu_threshold(&luma);
    let ink_thresh = otsu.min(paper_luma.saturating_sub(24));

    let mut is_major_glyph = vec![false; w * h];
    let mut visited = vec![false; w * h];
    let mut queue = VecDeque::new();
    let mut small_blobs: Vec<Vec<(usize, usize)>> = Vec::new();

    for y in 0..h {
        for x in 0..w {
            let start = y * w + x;
            if visited[start] || luma[start] > ink_thresh {
                continue;
            }
            visited[start] = true;
            queue.push_back((x, y));
            let mut coords = Vec::new();

            while let Some((px, py)) = queue.pop_front() {
                coords.push((px, py));
                for dy in -1_isize..=1 {
                    for dx in -1_isize..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx_i = px as isize + dx;
                        let ny_i = py as isize + dy;
                        if nx_i < 0 || ny_i < 0 || nx_i >= w as isize || ny_i >= h as isize {
                            continue;
                        }
                        let nx = nx_i as usize;
                        let ny = ny_i as usize;
                        let nidx = ny * w + nx;
                        if !visited[nidx] && luma[nidx] <= ink_thresh {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            if coords.len() <= max_area_px {
                small_blobs.push(coords);
            } else {
                for (gx, gy) in coords {
                    is_major_glyph[gy * w + gx] = true;
                }
            }
        }
    }

    let mut removed_count = 0_usize;
    let color_ch = if fmt == PixelFormat::Rgba8 { 3 } else { ch };
    let r2 = (proximity_radius_px * proximity_radius_px) as isize;
    let rad = proximity_radius_px as isize;

    for blob in small_blobs {
        let mut near_glyph = false;
        'check_proximity: for &(bx, by) in &blob {
            let y0 = (by as isize - rad).max(0) as usize;
            let y1 = (by as isize + rad).min(h as isize - 1) as usize;
            let x0 = (bx as isize - rad).max(0) as usize;
            let x1 = (bx as isize + rad).min(w as isize - 1) as usize;
            for ny in y0..=y1 {
                let dy = ny as isize - by as isize;
                for nx in x0..=x1 {
                    if is_major_glyph[ny * w + nx] {
                        let dx = nx as isize - bx as isize;
                        if dx * dx + dy * dy <= r2 {
                            near_glyph = true;
                            break 'check_proximity;
                        }
                    }
                }
            }
        }

        if near_glyph {
            // Protect punctuation, decimal points, and broken thin glyph strokes next to text.
            continue;
        }

        // Compute median background pixel across a 5x5 ring excluding ink pixels.
        let mut samples = [Vec::new(), Vec::new(), Vec::new()];
        let (cx, cy) = blob[0];
        let y0 = cy.saturating_sub(3);
        let y1 = (cy + 3).min(h - 1);
        let x0 = cx.saturating_sub(3);
        let x1 = (cx + 3).min(w - 1);
        for ny in y0..=y1 {
            for nx in x0..=x1 {
                let idx = ny * w + nx;
                if luma[idx] > ink_thresh {
                    for (c, bucket) in samples.iter_mut().take(color_ch).enumerate() {
                        bucket.push(buf[idx * ch + c]);
                    }
                }
            }
        }

        let mut fill = [paper_luma; 3];
        for (c, bucket) in samples.iter_mut().take(color_ch).enumerate() {
            if !bucket.is_empty() {
                bucket.sort_unstable();
                fill[c] = bucket[bucket.len() / 2];
            }
        }

        for &(bx, by) in &blob {
            let off = (by * w + bx) * ch;
            for (c, &val) in fill.iter().take(color_ch).enumerate() {
                buf[off + c] = val;
            }
        }
        removed_count += 1;
    }

    removed_count
}

/// Suppresses faint duplex reverse-page show-through while protecting primary glyphs,
/// crisp thin diagram arcs, and chromatic signatures/photos (`6.2.1`).
pub fn suppress_bleed_through(
    image: &ImageBuffer,
    config: &BleedSuppressionConfig,
    cancel: &CancelToken,
) -> DocIntelResult<BleedSuppressionResult> {
    cancel.check("bleed_suppress_start")?;
    if !config.strength.is_finite() || !(0.0..=1.0).contains(&config.strength) {
        return Err(DocIntelError::invalid_input(
            "INVALID_BLEED_STRENGTH",
            "bleed suppression strength must be within 0.0..=1.0",
        ));
    }
    if image.width < 3 || image.height < 3 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "bleed suppression requires images at least 3x3 pixels",
        ));
    }

    let w = image.width as usize;
    let h = image.height as usize;
    let ch = image.format.channels();
    let mut working = image.data.clone();
    let report = if config.strength <= 0.01 {
        BleedSuppressionReport::default()
    } else {
        suppress_bleed_through_in_place(&mut working, w, h, ch, image.format, config, cancel)?
    };
    let out_img = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        working,
        image.header.clone(),
    )?;
    Ok(BleedSuppressionResult {
        image: out_img,
        report,
    })
}

fn suppress_bleed_through_in_place(
    buf: &mut [u8],
    w: usize,
    h: usize,
    ch: usize,
    fmt: PixelFormat,
    config: &BleedSuppressionConfig,
    cancel: &CancelToken,
) -> DocIntelResult<BleedSuppressionReport> {
    let luma = compute_luma_plane(buf, w, h, ch, fmt);
    // Fast threshold estimation directly via a single-pass histogram on `luma`.
    let mut hist = [0usize; 256];
    for &p in &luma {
        hist[usize::from(p)] += 1;
    }
    let paper_luma = {
        let target = (luma.len() * 80) / 100;
        let mut acc = 0usize;
        let mut val_out = 240u8;
        for (val, &cnt) in hist.iter().enumerate() {
            acc += cnt;
            if acc >= target {
                val_out = val as u8;
                break;
            }
        }
        val_out
    };
    let otsu = {
        let total_f = luma.len().max(1) as f64;
        let mut sum_all = 0.0f64;
        for (i, &c) in hist.iter().enumerate() {
            sum_all += (i as f64) * (c as f64);
        }
        let mut sum_bg = 0.0f64;
        let mut wt_bg = 0.0f64;
        let mut best_thresh = 128u8;
        let mut max_var = -1.0f64;
        for (t, &c) in hist.iter().enumerate() {
            wt_bg += c as f64;
            if wt_bg <= 0.0 {
                continue;
            }
            let wt_fg = total_f - wt_bg;
            if wt_fg <= 0.0 {
                break;
            }
            sum_bg += (t as f64) * (c as f64);
            let m_bg = sum_bg / wt_bg;
            let m_fg = (sum_all - sum_bg) / wt_fg;
            let var_between = wt_bg * wt_fg * (m_bg - m_fg) * (m_bg - m_fg);
            if var_between > max_var {
                max_var = var_between;
                best_thresh = t as u8;
            }
        }
        best_thresh
    };
    let target_luma = config
        .target_paper_luma
        .map(|t| t.max(paper_luma))
        .unwrap_or(paper_luma);
    if paper_luma < 140 || paper_luma.saturating_sub(otsu) < 28 {
        return Ok(BleedSuppressionReport {
            estimated_paper_luma: paper_luma,
            target_luma,
            bleed_pixels_suppressed: 0,
        });
    }

    // Core dark ink sits safely below `ink_guard`; faint reverse-side bleed sits above it.
    let ink_guard = otsu.min(paper_luma.saturating_sub(52));
    let thin_stroke_guard = paper_luma.saturating_sub(56);
    let bleed_low = ink_guard.saturating_add(12);
    let bleed_high = paper_luma.saturating_sub(16);
    if bleed_low >= bleed_high {
        return Ok(BleedSuppressionReport {
            estimated_paper_luma: paper_luma,
            target_luma,
            bleed_pixels_suppressed: 0,
        });
    }

    let color_ch = if fmt == PixelFormat::Rgba8 { 3 } else { ch };
    let chroma_guard = config.chromatic_guard;
    let edge_guard = config.crisp_edge_guard;

    // Identify protected foreground strokes, skipping bright paper (`> bleed_high`) immediately.
    let mut protected_core = vec![false; w * h];
    let max_chroma_luma = paper_luma.saturating_sub(14);
    for y in 1..(h - 1) {
        if y % 256 == 0 {
            cancel.check("bleed_mark_foreground")?;
        }
        let r0 = (y - 1) * w;
        let r1 = y * w;
        let r2 = (y + 1) * w;
        for x in 1..(w - 1) {
            let idx = r1 + x;
            let cl = luma[idx];
            if cl > bleed_high {
                continue;
            }
            if cl <= ink_guard {
                protected_core[idx] = true;
                continue;
            }
            if color_ch >= 3 && cl <= max_chroma_luma {
                let off = idx * ch;
                let r = buf[off];
                let g = buf[off + 1];
                let b = buf[off + 2];
                if r.max(g).max(b).saturating_sub(r.min(g).min(b)) >= chroma_guard {
                    protected_core[idx] = true;
                    continue;
                }
            }
            // Protect crisp high-gradient darker lines (e.g. thin gray Venn diagram ovals).
            if cl <= thin_stroke_guard {
                let local_max = luma[r0 + x - 1]
                    .max(luma[r0 + x])
                    .max(luma[r0 + x + 1])
                    .max(luma[r1 + x - 1])
                    .max(cl)
                    .max(luma[r1 + x + 1])
                    .max(luma[r2 + x - 1])
                    .max(luma[r2 + x])
                    .max(luma[r2 + x + 1]);
                if local_max.saturating_sub(cl) >= edge_guard {
                    protected_core[idx] = true;
                }
            }
        }
    }

    let target_f = f32::from(target_luma);
    let strength = config.strength.clamp(0.0, 1.0);
    let mut suppressed = 0_usize;

    for y in 1..(h - 1) {
        if y % 256 == 0 {
            cancel.check("bleed_lift_rows")?;
        }
        let r0 = (y - 1) * w;
        let r1 = y * w;
        let r2 = (y + 1) * w;
        for x in 1..(w - 1) {
            let idx = r1 + x;
            let center_l = luma[idx];
            if protected_core[idx] || center_l < bleed_low || center_l > bleed_high {
                continue;
            }

            // Protect 1px anti-aliased halo directly touching primary strokes/diagrams.
            let mut near_protected = false;
            'nbr: for &ro in &[r0, r1, r2] {
                for dx in [x - 1, x, x + 1] {
                    if protected_core[ro + dx] {
                        near_protected = true;
                        break 'nbr;
                    }
                }
            }
            if near_protected {
                continue;
            }

            let off = idx * ch;
            for c in 0..color_ch {
                let v = f32::from(buf[off + c]);
                buf[off + c] = (v + (target_f - v) * strength).round().clamp(0.0, 255.0) as u8;
            }
            suppressed += 1;
        }
    }

    Ok(BleedSuppressionReport {
        estimated_paper_luma: paper_luma,
        target_luma,
        bleed_pixels_suppressed: suppressed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesizes a clean gray8 document containing bold text strokes, a fine `2x2` decimal dot
    /// next to digits (to verify punctuation preservation), and uniform paper background.
    fn build_clean_reference_doc(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = vec![244_u8; (w * h) as usize];
        // Primary bold letter blocks along baseline y=60..80
        for y in 60.min(h)..80.min(h) {
            for x in 30.min(w)..50.min(w) {
                data[(y * w + x) as usize] = 28;
            }
            for x in 56.min(w)..74.min(w) {
                data[(y * w + x) as usize] = 28;
            }
            // Digit block after decimal dot
            for x in 86.min(w)..104.min(w) {
                data[(y * w + x) as usize] = 28;
            }
        }
        // Fine 2x2 decimal point '.' at (78..80, 77..79) sitting within 4px of adjacent digits
        for y in 77.min(h)..79.min(h) {
            for x in 78.min(w)..80.min(w) {
                data[(y * w + x) as usize] = 28;
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)
    }

    #[test]
    fn denoise_improves_psnr_and_ssim_and_preserves_fine_punctuation_while_removing_dust(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let clean = build_clean_reference_doc(200, 140)?;
        let w = clean.width as usize;
        let h = clean.height as usize;

        let mut noisy_data = clean.data.clone();
        // Inject deterministic Gaussian-like sensor grain across paper + isolated salt-and-pepper noise
        for y in 1..(h - 1) {
            for x in 1..(w - 1) {
                let idx = y * w + x;
                let hash = (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663)) & 0xFFFF;
                let grain = (hash % 25) as i16 - 12;
                noisy_data[idx] = (i16::from(noisy_data[idx]) + grain).clamp(0, 255) as u8;
                if hash % 53 == 0 {
                    // Isolated impulse black/white spike
                    noisy_data[idx] = if hash % 2 == 0 { 15 } else { 255 };
                }
            }
        }
        // Place two isolated 2x2 dust specks in empty whitespace far from glyphs
        for (sx, sy) in [(160_usize, 24_usize), (170_usize, 110_usize)] {
            for dy in 0..2 {
                for dx in 0..2 {
                    noisy_data[(sy + dy) * w + (sx + dx)] = 20;
                }
            }
        }

        let noisy = ImageBuffer::new(
            clean.width,
            clean.height,
            PixelFormat::Gray8,
            noisy_data,
            None,
        )?;
        let before_metrics = compute_quality_metrics(&clean, &noisy)?;

        let result = denoise_document_image(&noisy, &DenoiseConfig::default(), &cancel)?;
        let after_metrics = compute_quality_metrics(&clean, &result.image)?;

        assert!(
            result.report.impulse_pixels_repaired > 15,
            "expected impulse repairs, got {}",
            result.report.impulse_pixels_repaired
        );
        assert!(
            result.report.speckles_removed >= 2,
            "expected isolated dust specks removed, got {}",
            result.report.speckles_removed
        );
        assert!(
            after_metrics.psnr_db > before_metrics.psnr_db + 2.0,
            "expected PSNR gain >= +2.0 dB: before={:.2}, after={:.2}",
            before_metrics.psnr_db,
            after_metrics.psnr_db
        );
        assert!(
            after_metrics.ssim > before_metrics.ssim,
            "expected SSIM improvement: before={:.4}, after={:.4}",
            before_metrics.ssim,
            after_metrics.ssim
        );

        // Verify fine 2x2 decimal period at (78, 77) remained dark ink (NEVER deleted!)
        assert!(
            result.image.data[77 * w + 78] < 80,
            "decimal point was erroneously erased: val={}",
            result.image.data[77 * w + 78]
        );
        // Verify isolated dust speck at (160, 24) was lifted cleanly to paper brightness!
        assert!(
            result.image.data[24 * w + 160] > 180,
            "isolated dust speck survived: val={}",
            result.image.data[24 * w + 160]
        );

        Ok(())
    }

    #[test]
    fn suppresses_faint_duplex_bleed_through_without_eroding_primary_strokes() -> DocIntelResult<()>
    {
        let cancel = CancelToken::new();
        let clean = build_clean_reference_doc(180, 120)?;
        let w = clean.width as usize;
        let mut bleed_data = clean.data.clone();

        // Add faint mirrored reverse-side bleed-through band (`luma = 195`) across lower whitespace
        for y in 92..106_usize {
            for x in 20..150_usize {
                bleed_data[y * w + x] = 195;
            }
        }
        let bleed_img = ImageBuffer::new(
            clean.width,
            clean.height,
            PixelFormat::Gray8,
            bleed_data,
            None,
        )?;
        let before = compute_quality_metrics(&clean, &bleed_img)?;

        let res = denoise_document_image(&bleed_img, &DenoiseConfig::default(), &cancel)?;
        let after = compute_quality_metrics(&clean, &res.image)?;

        assert!(res.report.bleed_pixels_attenuated > 500);
        assert!(
            after.psnr_db > before.psnr_db + 3.0,
            "bleed PSNR before={:.2}, after={:.2}",
            before.psnr_db,
            after.psnr_db
        );
        // Bleed pixel lifted toward 244 paper background while primary text ink remains dark
        assert!(res.image.data[98 * w + 50] > 220);
        assert!(res.image.data[70 * w + 40] < 70);

        Ok(())
    }

    #[test]
    fn standalone_bleed_suppression_lifts_show_through_to_clean_white_preserving_thin_diagrams_and_ink(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let (w, h) = (180usize, 140usize);
        let mut rgb = vec![244u8; w * h * 3];
        // Primary bold text stroke
        for y in 20..32 {
            for x in 20..120 {
                let off = (y * w + x) * 3;
                rgb[off] = 24;
                rgb[off + 1] = 24;
                rgb[off + 2] = 24;
            }
        }
        // Thin crisp gray diagram curve (`luma = 158`, high local edge step against `244` paper)
        for x in 30..140 {
            let off = (60 * w + x) * 3;
            rgb[off] = 158;
            rgb[off + 1] = 158;
            rgb[off + 2] = 158;
        }
        // Blue ink signature stroke (`R=30, G=85, B=210`, high chroma spread)
        for x in 30..90 {
            let off = (80 * w + x) * 3;
            rgb[off] = 30;
            rgb[off + 1] = 85;
            rgb[off + 2] = 210;
        }
        // Soft diffuse reverse-side duplex bleed-through block (`luma = 188`, low interior edge gradient)
        for y in 98..122 {
            for x in 30..145 {
                let off = (y * w + x) * 3;
                rgb[off] = 190;
                rgb[off + 1] = 188;
                rgb[off + 2] = 182;
            }
        }
        let img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let out = suppress_bleed_through(&img, &BleedSuppressionConfig::default(), &cancel)?;
        assert!(out.report.bleed_pixels_suppressed > 1_500);
        // Bleed interior lifted cleanly near pure white (`>= 245`)
        let bleed_px = out.image.data[(110 * w + 80) * 3];
        assert!(bleed_px >= 245, "bleed should lift >= 245, got {bleed_px}");
        // Thin gray diagram arc stays intact (`<= 170`)
        let diag_px = out.image.data[(60 * w + 80) * 3];
        assert!(diag_px <= 170, "thin diagram stroke erased: {diag_px}");
        // Blue signature stays vibrant blue
        let sig_off = (80 * w + 60) * 3;
        assert!(
            out.image.data[sig_off + 2] > out.image.data[sig_off] + 120,
            "blue signature faded: {:?}",
            &out.image.data[sig_off..sig_off + 3]
        );
        // Primary text dark
        assert!(out.image.data[(25 * w + 50) * 3] < 40);
        Ok(())
    }

    #[test]
    fn denoise_guards_validate_inputs_and_cancellation() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let valid = build_clean_reference_doc(32, 32)?;

        let bad_cfg = DenoiseConfig {
            bleed_through_strength: 1.5,
            ..Default::default()
        };
        assert!(denoise_document_image(&valid, &bad_cfg, &cancel).is_err());

        let other = build_clean_reference_doc(40, 32)?;
        assert!(compute_quality_metrics(&valid, &other).is_err());

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            denoise_document_image(&valid, &DenoiseConfig::default(), &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));
        Ok(())
    }
}

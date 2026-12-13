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
        let attenuated = attenuate_bleed_through(
            &mut working,
            w,
            h,
            ch,
            image.format,
            config.bleed_through_strength,
        );
        report.bleed_pixels_attenuated = attenuated;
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
        for x in 1..(w - 1) {
            let center_off = (y * w + x) * ch;
            for c in 0..color_ch {
                let val = src[center_off + c];
                let mut nbrs = [
                    src[((y - 1) * w + (x - 1)) * ch + c],
                    src[((y - 1) * w + x) * ch + c],
                    src[((y - 1) * w + (x + 1)) * ch + c],
                    src[(y * w + (x - 1)) * ch + c],
                    src[(y * w + (x + 1)) * ch + c],
                    src[((y + 1) * w + (x - 1)) * ch + c],
                    src[((y + 1) * w + x) * ch + c],
                    src[((y + 1) * w + (x + 1)) * ch + c],
                ];
                let similar_count = nbrs.iter().filter(|&&n| n.abs_diff(val) <= sim_tol).count();
                if similar_count == 0 {
                    nbrs.sort_unstable();
                    let med = ((u16::from(nbrs[3]) + u16::from(nbrs[4])) / 2) as u8;
                    if val.abs_diff(med) >= thresh {
                        dst[center_off + c] = med;
                        repaired += 1;
                    }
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
    let mut range_lut = [0.0_f32; 256];
    let inv_two_var = 1.0_f32 / (2.0 * sigma_r * sigma_r);
    for (diff, slot) in range_lut.iter_mut().enumerate() {
        let d = diff as f32;
        *slot = (-(d * d) * inv_two_var).exp();
    }
    const SPATIAL: [[f32; 3]; 3] = [[1.0, 2.0, 1.0], [2.0, 4.0, 2.0], [1.0, 2.0, 1.0]];

    let mut dst = src.to_vec();
    for y in 1..(h - 1) {
        if y % 256 == 0 {
            cancel.check("denoise_bilateral_rows")?;
        }
        for x in 1..(w - 1) {
            let center_idx = (y * w + x) * ch;
            for c in 0..color_ch {
                let center = src[center_idx + c];
                let mut acc_val = 0.0_f32;
                let mut acc_w = 0.0_f32;
                for (ky, spatial_row) in SPATIAL.iter().enumerate() {
                    let sy = y + ky - 1;
                    for (kx, &sp_w) in spatial_row.iter().enumerate() {
                        let sx = x + kx - 1;
                        let nval = src[(sy * w + sx) * ch + c];
                        let wgt = sp_w * range_lut[usize::from(center.abs_diff(nval))];
                        acc_val += wgt * f32::from(nval);
                        acc_w += wgt;
                    }
                }
                dst[center_idx + c] = (acc_val / acc_w.max(1e-6)).round().clamp(0.0, 255.0) as u8;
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

fn attenuate_bleed_through(
    buf: &mut [u8],
    w: usize,
    h: usize,
    ch: usize,
    fmt: PixelFormat,
    strength: f32,
) -> usize {
    let luma = compute_luma_plane(buf, w, h, ch, fmt);
    let paper_luma = paper_percentile_luma(&luma, 80, 100);
    let otsu = otsu_threshold(&luma);
    if paper_luma < 140 || paper_luma.saturating_sub(otsu) < 28 {
        return 0;
    }

    // True primary ink sits safely dark below `ink_guard`; faint reverse-side bleed sits in between.
    let ink_guard = otsu.min(paper_luma.saturating_sub(52));
    let bleed_low = ink_guard.saturating_add(16);
    let bleed_high = paper_luma.saturating_sub(10);
    if bleed_low >= bleed_high {
        return 0;
    }

    let color_ch = if fmt == PixelFormat::Rgba8 { 3 } else { ch };
    let paper_f = f32::from(paper_luma);
    let mut attenuated = 0_usize;

    for y in 1..(h - 1) {
        for x in 1..(w - 1) {
            let idx = y * w + x;
            let center_l = luma[idx];
            if center_l < bleed_low || center_l > bleed_high {
                continue;
            }

            // Never attenuate anti-aliased transition halos directly touching primary dark strokes.
            let mut min_nbr_l = 255_u8;
            for dy in -1_isize..=1 {
                for dx in -1_isize..=1 {
                    let nl = luma[(y as isize + dy) as usize * w + (x as isize + dx) as usize];
                    if nl < min_nbr_l {
                        min_nbr_l = nl;
                    }
                }
            }
            if min_nbr_l <= ink_guard.saturating_add(12) {
                continue;
            }

            let off = idx * ch;
            for c in 0..color_ch {
                let v = f32::from(buf[off + c]);
                buf[off + c] = (v + (paper_f - v) * strength).round().clamp(0.0, 255.0) as u8;
            }
            attenuated += 1;
        }
    }

    attenuated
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

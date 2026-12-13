//! Separable `O(W*H)` morphological closing illumination estimation and division
//! normalization for cast shadow and uneven lighting correction (`REQ-IMG-005`).

use std::collections::VecDeque;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult};

use crate::types::{ImageBuffer, PixelFormat};

/// Configuration for cast-shadow and uneven illumination normalization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowRemovalConfig {
    /// Morphological closing radius (`0` = auto scale from image size, else `3..=96` px).
    ///
    /// Should exceed half the thickest printed glyph stroke width so dark text is excluded from
    /// the background envelope while sharp cast-shadow boundaries stay faithfully localized.
    pub window_radius_px: usize,
    /// Separable smoothing blur radius applied to background envelope (`0` = auto, else `1..=64` px).
    pub smoothing_radius_px: usize,
    /// Target normalized paper brightness (`180..=255`, default `244`).
    pub target_paper_luma: u8,
    /// Minimum denominator luminance floor preventing blow-up in deep underexposed areas (`default 24`).
    pub min_background_floor: u8,
    /// Blend strength (`0.0..=1.0`, default `0.95`) between original and normalized pixels.
    pub blend_strength: f32,
}

impl Default for ShadowRemovalConfig {
    fn default() -> Self {
        Self {
            window_radius_px: 0,
            smoothing_radius_px: 0,
            target_paper_luma: 244,
            min_background_floor: 24,
            blend_strength: 0.95,
        }
    }
}

/// Before/after quantitative background uniformity and stroke-contrast report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackgroundUniformityReport {
    /// Standard deviation of paper background luminance before normalization.
    pub bg_luma_stddev_before: f64,
    /// Standard deviation of paper background luminance after normalization.
    pub bg_luma_stddev_after: f64,
    /// Interquartile range (`Q75 - Q25`) of paper background luminance before normalization.
    pub bg_luma_iqr_before: f64,
    /// Interquartile range (`Q75 - Q25`) of paper background luminance after normalization.
    pub bg_luma_iqr_after: f64,
    /// Median contrast gap between corrected paper and dark foreground ink strokes.
    pub stroke_contrast_after: f64,
    /// Morphological radius actually used during illumination estimation.
    pub effective_radius_px: usize,
}

/// Output produced by [`correct_uneven_illumination`].
#[derive(Debug, Clone, PartialEq)]
pub struct IlluminationResult {
    /// Illumination-corrected image preserving input dimensions, alpha channel, and [`PixelFormat`].
    pub image: ImageBuffer,
    /// Background uniformity and stroke preservation metrics.
    pub report: BackgroundUniformityReport,
}

/// Removes cast shadows, vignetting, and uneven lighting gradients using separable
/// morphological closing (`Erode(Dilate(I, R), R)`) + separable box smoothing + per-channel
/// division normalization.
pub fn correct_uneven_illumination(
    image: &ImageBuffer,
    config: &ShadowRemovalConfig,
    cancel: &CancelToken,
) -> DocIntelResult<IlluminationResult> {
    cancel.check("illum_start")?;
    validate_shadow_config(config)?;
    if image.width < 8 || image.height < 8 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "illumination correction requires images at least 8x8 pixels",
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

    let win_r = if config.window_radius_px == 0 {
        (w.min(h) / 14).clamp(11, 35)
    } else {
        config.window_radius_px
    };
    let smooth_r = if config.smoothing_radius_px == 0 {
        (win_r / 3).clamp(3, 14)
    } else {
        config.smoothing_radius_px
    };

    // Estimate a single scalar illumination field from HSV Value `max(R, G, B)` (or Gray8)
    // so colored ink/stamps preserve exact RGB hue ratios and run 3x faster than 3-plane closing.
    let mut envelope_src = Vec::with_capacity(w * h);
    if image.format == PixelFormat::Gray8 {
        envelope_src.extend_from_slice(&image.data);
    } else {
        for px in image.data.chunks_exact(ch) {
            envelope_src.push(px[0].max(px[1]).max(px[2]));
        }
    }
    let closed = morph_close_separable(&envelope_src, w, h, win_r, cancel)?;
    let bg_envelope = box_blur_separable(&closed, w, h, smooth_r, cancel)?;

    let target_f = f32::from(config.target_paper_luma);
    let floor_f = f32::from(config.min_background_floor);
    let blend = config.blend_strength;
    let mut out = image.data.clone();

    let total_px = w * h;
    for (idx, dst_px) in out.chunks_exact_mut(ch).enumerate().take(total_px) {
        if idx % (w * 256).max(1) == 0 {
            cancel.check("illum_normalize_rows")?;
        }
        let px_off = idx * ch;
        let bg_val = f32::from(bg_envelope[idx]).max(floor_f);
        let gain = target_f / bg_val;
        for c in 0..color_ch {
            let src_val = f32::from(image.data[px_off + c]);
            let normalized = (src_val * gain).clamp(0.0, 255.0);
            let blended = (src_val + (normalized - src_val) * blend)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst_px[c] = blended;
        }
    }

    let corrected = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;
    let report = compute_uniformity_report(image, &corrected, &bg_envelope, win_r);

    Ok(IlluminationResult {
        image: corrected,
        report,
    })
}

fn validate_shadow_config(cfg: &ShadowRemovalConfig) -> DocIntelResult<()> {
    if cfg.window_radius_px != 0 && (cfg.window_radius_px < 3 || cfg.window_radius_px > 96) {
        return Err(DocIntelError::invalid_input(
            "INVALID_ILLUM_RADIUS",
            "window_radius_px must be 0 (auto) or within 3..=96",
        ));
    }
    if cfg.smoothing_radius_px > 64 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SMOOTH_RADIUS",
            "smoothing_radius_px must be within 0..=64",
        ));
    }
    if cfg.target_paper_luma < 180 {
        return Err(DocIntelError::invalid_input(
            "INVALID_TARGET_PAPER_LUMA",
            "target_paper_luma must be >= 180",
        ));
    }
    if cfg.min_background_floor == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_BACKGROUND_FLOOR",
            "min_background_floor must be >= 1",
        ));
    }
    if !cfg.blend_strength.is_finite() || !(0.0..=1.0).contains(&cfg.blend_strength) {
        return Err(DocIntelError::invalid_input(
            "INVALID_BLEND_STRENGTH",
            "blend_strength must be finite and within 0.0..=1.0",
        ));
    }
    Ok(())
}

/// Exact `O(W*H)` separable closing (`Erode(Dilate(src, r), r)`) using 1D monotonic deques.
fn morph_close_separable(
    src: &[u8],
    w: usize,
    h: usize,
    radius: usize,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    let dilated = separable_extremum(src, w, h, radius, true, cancel)?;
    separable_extremum(&dilated, w, h, radius, false, cancel)
}

fn separable_extremum(
    src: &[u8],
    w: usize,
    h: usize,
    radius: usize,
    is_max: bool,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    let mut horiz = vec![0_u8; w * h];
    let mut deque: VecDeque<(usize, u8)> = VecDeque::with_capacity(radius * 2 + 2);

    for y in 0..h {
        if y % 256 == 0 {
            cancel.check("illum_morph_h")?;
        }
        let row = &src[y * w..(y + 1) * w];
        let dst_row = &mut horiz[y * w..(y + 1) * w];
        sliding_extremum_1d(row, dst_row, radius, is_max, &mut deque);
    }

    let mut vert = vec![0_u8; w * h];
    let mut col_in = vec![0_u8; h];
    let mut col_out = vec![0_u8; h];

    for x in 0..w {
        if x % 256 == 0 {
            cancel.check("illum_morph_v")?;
        }
        for y in 0..h {
            col_in[y] = horiz[y * w + x];
        }
        sliding_extremum_1d(&col_in, &mut col_out, radius, is_max, &mut deque);
        for y in 0..h {
            vert[y * w + x] = col_out[y];
        }
    }

    Ok(vert)
}

fn sliding_extremum_1d(
    src: &[u8],
    dst: &mut [u8],
    radius: usize,
    is_max: bool,
    deque: &mut VecDeque<(usize, u8)>,
) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let eff_r = radius.min(n - 1);
    deque.clear();

    // Seed first `eff_r` samples [0..=eff_r - 1]
    for (idx, &val) in src.iter().enumerate().take(eff_r) {
        push_monotonic(deque, idx, val, is_max);
    }

    for (out_idx, dst_slot) in dst.iter_mut().enumerate().take(n) {
        let enter_idx = out_idx + eff_r;
        if enter_idx < n {
            push_monotonic(deque, enter_idx, src[enter_idx], is_max);
        }
        let min_valid_idx = out_idx.saturating_sub(eff_r);
        while let Some(&(front_idx, _)) = deque.front() {
            if front_idx < min_valid_idx {
                deque.pop_front();
            } else {
                break;
            }
        }
        if let Some(&(_, best_val)) = deque.front() {
            *dst_slot = best_val;
        }
    }
}

#[inline]
fn push_monotonic(deque: &mut VecDeque<(usize, u8)>, idx: usize, val: u8, is_max: bool) {
    while let Some(&(_, back_val)) = deque.back() {
        let prune = if is_max {
            back_val <= val
        } else {
            back_val >= val
        };
        if prune {
            deque.pop_back();
        } else {
            break;
        }
    }
    deque.push_back((idx, val));
}

/// Exact `O(W*H)` separable box blur using 1D sliding prefix sums.
fn box_blur_separable(
    src: &[u8],
    w: usize,
    h: usize,
    radius: usize,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    if radius == 0 {
        return Ok(src.to_vec());
    }
    let mut horiz = vec![0_u8; w * h];
    let mut prefix = vec![0_u32; w.max(h) + 1];

    for y in 0..h {
        if y % 256 == 0 {
            cancel.check("illum_blur_h")?;
        }
        let row = &src[y * w..(y + 1) * w];
        prefix[0] = 0;
        for x in 0..w {
            prefix[x + 1] = prefix[x] + u32::from(row[x]);
        }
        let dst_row = &mut horiz[y * w..(y + 1) * w];
        for (x, slot) in dst_row.iter_mut().enumerate().take(w) {
            let l = x.saturating_sub(radius);
            let r = (x + radius + 1).min(w);
            let sum = prefix[r] - prefix[l];
            *slot = (sum / (r - l) as u32) as u8;
        }
    }

    let mut out = vec![0_u8; w * h];
    for x in 0..w {
        if x % 256 == 0 {
            cancel.check("illum_blur_v")?;
        }
        prefix[0] = 0;
        for y in 0..h {
            prefix[y + 1] = prefix[y] + u32::from(horiz[y * w + x]);
        }
        for y in 0..h {
            let t = y.saturating_sub(radius);
            let b = (y + radius + 1).min(h);
            let sum = prefix[b] - prefix[t];
            out[y * w + x] = (sum / (b - t) as u32) as u8;
        }
    }

    Ok(out)
}

fn compute_uniformity_report(
    before: &ImageBuffer,
    after: &ImageBuffer,
    bg_envelope: &[u8],
    effective_radius_px: usize,
) -> BackgroundUniformityReport {
    let before_y = before.to_gray8();
    let after_y = after.to_gray8();
    let total = before_y.len();

    let mut paper_before = Vec::new();
    let mut paper_after = Vec::new();
    let mut ink_after = Vec::new();

    for idx in 0..total {
        let local_bg = f32::from(bg_envelope[idx]).max(1.0);
        let ratio = f32::from(before_y[idx]) / local_bg;
        if ratio >= 0.72 {
            paper_before.push(before_y[idx]);
            paper_after.push(after_y[idx]);
        } else if ratio <= 0.55 {
            ink_after.push(after_y[idx]);
        }
    }

    let (std_b, iqr_b, _) = slice_spread_stats(&mut paper_before);
    let (std_a, iqr_a, med_paper_a) = slice_spread_stats(&mut paper_after);
    let (_, _, med_ink_a) = slice_spread_stats(&mut ink_after);
    let stroke_contrast_after = if ink_after.is_empty() {
        0.0
    } else {
        (med_paper_a - med_ink_a).max(0.0)
    };

    BackgroundUniformityReport {
        bg_luma_stddev_before: std_b,
        bg_luma_stddev_after: std_a,
        bg_luma_iqr_before: iqr_b,
        bg_luma_iqr_after: iqr_a,
        stroke_contrast_after,
        effective_radius_px,
    }
}

fn slice_spread_stats(vals: &mut [u8]) -> (f64, f64, f64) {
    if vals.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    vals.sort_unstable();
    let n = vals.len() as f64;
    let sum: f64 = vals.iter().map(|&v| f64::from(v)).sum();
    let mean = sum / n;
    let var: f64 = vals
        .iter()
        .map(|&v| {
            let d = f64::from(v) - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    let q25 = f64::from(vals[vals.len() / 4]);
    let med = f64::from(vals[vals.len() / 2]);
    let q75 = f64::from(vals[(vals.len() * 3) / 4]);
    (var.sqrt(), (q75 - q25).abs(), med)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesizes a shadow-degraded RGB scan with sharp dark text glyphs on both lit & shadowed
    /// halves plus a bright red colored stamp inside the shadowed half.
    fn build_shadowed_and_tinted_scan(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut rgb = vec![0_u8; (w * h * 3) as usize];
        for y in 0..h {
            let yf = y as f32 / h as f32;
            for x in 0..w {
                let xf = x as f32 / w as f32;
                // Smooth diagonal spotlight + sharp diagonal cast hand shadow dropping paper to ~45% brightness
                let mut illum = 0.98 - 0.18 * yf - 0.10 * xf;
                if xf + 0.35 * yf > 0.62 {
                    illum *= 0.46;
                }

                // Printed horizontal dark text lines across BOTH lit and shadowed halves
                let is_text = (y == 48 || y == 49 || y == 96 || y == 97 || y == 144 || y == 145)
                    && x >= 24
                    && x < w - 24
                    && (x % 11) < 8;

                // Colored crimson stamp sitting firmly inside the shadowed lower-right region
                let in_stamp = x >= (w * 65 / 100)
                    && x < (w * 85 / 100)
                    && y >= (h * 68 / 100)
                    && y < (h * 84 / 100);

                let (base_r, base_g, base_b) = if is_text {
                    (22.0_f32, 24.0_f32, 26.0_f32)
                } else if in_stamp {
                    (220.0_f32, 42.0_f32, 48.0_f32)
                } else {
                    (246.0_f32, 242.0_f32, 232.0_f32)
                };

                let off = ((y * w + x) * 3) as usize;
                rgb[off] = (base_r * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 1] = (base_g * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 2] = (base_b * illum).round().clamp(0.0, 255.0) as u8;
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
    }

    #[test]
    fn cast_shadow_and_gradient_normalization_improves_uniformity_and_preserves_strokes(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let shadowed = build_shadowed_and_tinted_scan(280, 200)?;

        let res = correct_uneven_illumination(&shadowed, &ShadowRemovalConfig::default(), &cancel)?;
        let r = res.report;

        assert!(
            r.bg_luma_stddev_before > 40.0,
            "expected large initial shadow stddev, got {:.2}",
            r.bg_luma_stddev_before
        );
        assert!(
            r.bg_luma_stddev_after < r.bg_luma_stddev_before * 0.25,
            "expected >= 75% stddev reduction: before={:.2}, after={:.2}",
            r.bg_luma_stddev_before,
            r.bg_luma_stddev_after
        );
        assert!(
            r.bg_luma_iqr_after < r.bg_luma_iqr_before * 0.20,
            "expected >= 80% IQR reduction: before={:.2}, after={:.2}",
            r.bg_luma_iqr_before,
            r.bg_luma_iqr_after
        );
        assert!(
            r.stroke_contrast_after > 120.0,
            "expected high stroke contrast preserved, got {:.2}",
            r.stroke_contrast_after
        );

        let w = res.image.width as usize;
        // Verify paper on sunlit side AND deep-shadowed side both normalized close to ~244
        let sunlit_px = &res.image.data[(20 * w + 20) * 3..(20 * w + 20) * 3 + 3];
        let shadow_px = &res.image.data[(180 * w + 250) * 3..(180 * w + 250) * 3 + 3];
        assert!(
            sunlit_px[0] > 225 && sunlit_px[1] > 225 && sunlit_px[2] > 225,
            "sunlit paper abnormal: {sunlit_px:?}"
        );
        assert!(
            shadow_px[0] > 220 && shadow_px[1] > 220 && shadow_px[2] > 220,
            "shadowed paper not normalized: {shadow_px:?}"
        );

        // Verify dark text line inside shadow at (235, 96) remained dark sharp ink! (235 % 11 == 4 < 8)
        let text_shadow_px = &res.image.data[(96 * w + 235) * 3..(96 * w + 235) * 3 + 3];
        assert!(
            text_shadow_px[0] < 70 && text_shadow_px[1] < 70 && text_shadow_px[2] < 70,
            "shadowed stroke was erased: {text_shadow_px:?}"
        );

        // Verify colored crimson stamp inside shadow kept strong red chroma (R >> G, B)
        let stamp_px = &res.image.data[(152 * w + 210) * 3..(152 * w + 210) * 3 + 3];
        assert!(
            stamp_px[0] > 180 && stamp_px[1] < 95 && stamp_px[2] < 95,
            "colored stamp chroma washed out: {stamp_px:?}"
        );

        Ok(())
    }

    #[test]
    fn supports_gray8_vignette_and_validates_config_and_cancellation() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 160_u32;
        let h = 160_u32;
        let mut gray = vec![0_u8; (w * h) as usize];
        for y in 0..h {
            let dy = (y as f32 - 80.0) / 80.0;
            for x in 0..w {
                let dx = (x as f32 - 80.0) / 80.0;
                let r2 = (dx * dx + dy * dy).min(1.0);
                let bg = (242.0 * (1.0 - 0.45 * r2)).round() as u8;
                gray[(y * w + x) as usize] = bg;
            }
        }
        // Center ink square
        for y in 74..86_u32 {
            for x in 74..86_u32 {
                gray[(y * w + x) as usize] = 24;
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, gray, None)?;
        let res = correct_uneven_illumination(&img, &ShadowRemovalConfig::default(), &cancel)?;
        assert!(res.report.bg_luma_stddev_after < res.report.bg_luma_stddev_before * 0.30);
        assert!(res.image.data[(80 * w + 80) as usize] < 60);

        let bad_cfg = ShadowRemovalConfig {
            window_radius_px: 1,
            ..Default::default()
        };
        assert!(correct_uneven_illumination(&img, &bad_cfg, &cancel).is_err());

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            correct_uneven_illumination(&img, &ShadowRemovalConfig::default(), &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));
        Ok(())
    }
}

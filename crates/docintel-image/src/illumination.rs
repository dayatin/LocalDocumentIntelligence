//! Separable `O(W*H)` morphological closing illumination estimation and division
//! normalization for cast shadow and uneven lighting correction (`REQ-IMG-005`).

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
        // Keep background envelope smoothing tight (`1..=5` px) so sharp cast-shadow boundaries
        // track true illumination discontinuities without introducing wide dark border halos.
        (win_r / 6).clamp(1, 5)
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
    drop(envelope_src);
    let bg_envelope = box_blur_separable(&closed, w, h, smooth_r, cancel)?;
    drop(closed);

    // Clean-page guard: if the paper envelope is already uniform and at/above target luma
    // (e.g. crisp digital `#FFFFFF` renders), preserve pixels untouched without darkening.
    let mut env_hist = [0_u64; 256];
    for &b in &bg_envelope {
        env_hist[usize::from(b)] += 1;
    }
    let (env_std, _, env_med) = histogram_spread_stats(&env_hist, bg_envelope.len() as u64);
    if env_std < 3.5 && env_med >= f64::from(config.target_paper_luma) {
        let report = compute_uniformity_report(image, image, &bg_envelope, win_r);
        return Ok(IlluminationResult {
            image: image.clone(),
            report,
        });
    }

    let target_f = f32::from(config.target_paper_luma);
    let floor_f = f32::from(config.min_background_floor);
    let blend = config.blend_strength;
    let mut gain_lut = [0.0_f32; 256];
    for (bg, slot) in gain_lut.iter_mut().enumerate() {
        *slot = target_f / f32::from(bg as u8).max(floor_f);
    }

    let mut out = vec![0_u8; image.data.len()];
    let total_px = w * h;
    for ((src_px, dst_px), &bg_u8) in image
        .data
        .chunks_exact(ch)
        .zip(out.chunks_exact_mut(ch))
        .zip(bg_envelope.iter())
        .take(total_px)
    {
        let gain = gain_lut[usize::from(bg_u8)];
        for c in 0..color_ch {
            let src_val = f32::from(src_px[c]);
            let normalized = (src_val * gain).clamp(0.0, 255.0);
            let blended = (src_val + (normalized - src_val) * blend)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst_px[c] = blended;
        }
        if color_ch == 3 && ch == 4 {
            dst_px[3] = src_px[3];
        }
    }
    cancel.check("illum_normalize_done")?;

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

struct VanHerkScratch {
    padded: Vec<u8>,
    prefix: Vec<u8>,
    suffix: Vec<u8>,
}

impl VanHerkScratch {
    fn new(max_len: usize, max_radius: usize) -> Self {
        let cap = max_len + max_radius * 4 + 16;
        Self {
            padded: Vec::with_capacity(cap),
            prefix: Vec::with_capacity(cap),
            suffix: Vec::with_capacity(cap),
        }
    }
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
    let mut scratch = VanHerkScratch::new(w.max(h), radius);

    for y in 0..h {
        if y % 256 == 0 {
            cancel.check("illum_morph_h")?;
        }
        let row = &src[y * w..(y + 1) * w];
        let dst_row = &mut horiz[y * w..(y + 1) * w];
        van_herk_1d(row, dst_row, radius, is_max, &mut scratch);
    }

    let mut vert = vec![0_u8; w * h];
    const STRIP_W: usize = 64;
    let mut strip_in = vec![0_u8; STRIP_W * h];
    let mut col_out = vec![0_u8; h];

    for x0 in (0..w).step_by(STRIP_W) {
        cancel.check("illum_morph_v")?;
        let sw = (w - x0).min(STRIP_W);
        for y in 0..h {
            let row = &horiz[y * w + x0..y * w + x0 + sw];
            for dx in 0..sw {
                strip_in[dx * h + y] = row[dx];
            }
        }
        for dx in 0..sw {
            let col_in = &strip_in[dx * h..(dx + 1) * h];
            van_herk_1d(col_in, &mut col_out, radius, is_max, &mut scratch);
            for y in 0..h {
                vert[y * w + x0 + dx] = col_out[y];
            }
        }
    }

    Ok(vert)
}

/// Exact `O(N)` branch-free van Herk–Gil-Werman 1D sliding extremum matching clipped boundary clamping.
fn van_herk_1d(
    src: &[u8],
    dst: &mut [u8],
    radius: usize,
    is_max: bool,
    scratch: &mut VanHerkScratch,
) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let eff_r = radius.min(n - 1);
    if eff_r == 0 {
        dst.copy_from_slice(src);
        return;
    }

    let k = eff_r * 2 + 1;
    let min_needed = n + eff_r * 2;
    let total_len = min_needed.div_ceil(k) * k;
    let ident = if is_max { 0_u8 } else { 255_u8 };

    scratch.padded.clear();
    scratch.padded.resize(total_len, ident);
    scratch.padded[eff_r..eff_r + n].copy_from_slice(src);
    scratch.prefix.resize(total_len, ident);
    scratch.suffix.resize(total_len, ident);

    let padded = &scratch.padded;
    let prefix = &mut scratch.prefix;
    let suffix = &mut scratch.suffix;

    for block_start in (0..total_len).step_by(k) {
        let block_end = block_start + k;
        let p_block = &mut prefix[block_start..block_end];
        let s_block = &mut suffix[block_start..block_end];
        let in_block = &padded[block_start..block_end];

        if is_max {
            let mut acc = in_block[0];
            p_block[0] = acc;
            for j in 1..k {
                acc = acc.max(in_block[j]);
                p_block[j] = acc;
            }
            let mut acc_s = in_block[k - 1];
            s_block[k - 1] = acc_s;
            for j in (0..k - 1).rev() {
                acc_s = acc_s.max(in_block[j]);
                s_block[j] = acc_s;
            }
        } else {
            let mut acc = in_block[0];
            p_block[0] = acc;
            for j in 1..k {
                acc = acc.min(in_block[j]);
                p_block[j] = acc;
            }
            let mut acc_s = in_block[k - 1];
            s_block[k - 1] = acc_s;
            for j in (0..k - 1).rev() {
                acc_s = acc_s.min(in_block[j]);
                s_block[j] = acc_s;
            }
        }
    }

    if is_max {
        for (i, slot) in dst.iter_mut().enumerate().take(n) {
            *slot = suffix[i].max(prefix[i + k - 1]);
        }
    } else {
        for (i, slot) in dst.iter_mut().enumerate().take(n) {
            *slot = suffix[i].min(prefix[i + k - 1]);
        }
    }
}

/// Exact `O(W*H)` separable box blur using sequential row-wise rolling column accumulators.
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
    let eff_rx = radius.min(w.saturating_sub(1));
    let mut horiz = vec![0_u8; w * h];
    let mut prefix = vec![0_u32; w + 1];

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
            let l = x.saturating_sub(eff_rx);
            let r = (x + eff_rx + 1).min(w);
            let sum = prefix[r] - prefix[l];
            *slot = (sum / (r - l) as u32) as u8;
        }
    }

    // Sequential row-major vertical rolling column sum (L1-cache contiguous across `x = 0..w`).
    let eff_ry = radius.min(h.saturating_sub(1));
    let mut out = vec![0_u8; w * h];
    let mut col_sum = vec![0_u32; w];
    let init_end = (eff_ry + 1).min(h);
    for y_init in 0..init_end {
        let hrow = &horiz[y_init * w..(y_init + 1) * w];
        for (acc, &px) in col_sum.iter_mut().zip(hrow.iter()) {
            *acc += u32::from(px);
        }
    }

    for y in 0..h {
        if y % 256 == 0 {
            cancel.check("illum_blur_v")?;
        }
        let t = y.saturating_sub(eff_ry);
        let b = (y + eff_ry + 1).min(h);
        let span = (b - t) as u32;
        let out_row = &mut out[y * w..(y + 1) * w];
        for (slot, &acc) in out_row.iter_mut().zip(col_sum.iter()) {
            *slot = (acc / span) as u8;
        }

        let next_add = y + eff_ry + 1;
        if next_add < h {
            let add_row = &horiz[next_add * w..(next_add + 1) * w];
            for (acc, &px) in col_sum.iter_mut().zip(add_row.iter()) {
                *acc += u32::from(px);
            }
        }
        if y >= eff_ry {
            let rem_y = y - eff_ry;
            let rem_row = &horiz[rem_y * w..(rem_y + 1) * w];
            for (acc, &px) in col_sum.iter_mut().zip(rem_row.iter()) {
                *acc -= u32::from(px);
            }
        }
    }

    Ok(out)
}

#[inline]
fn fast_luma_u8(px: &[u8], ch: usize) -> u8 {
    if ch == 1 {
        px[0]
    } else {
        ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29 + 128) >> 8) as u8
    }
}

fn compute_uniformity_report(
    before: &ImageBuffer,
    after: &ImageBuffer,
    bg_envelope: &[u8],
    effective_radius_px: usize,
) -> BackgroundUniformityReport {
    let ch = before.format.channels();
    let total = (before.width as usize) * (before.height as usize);
    let mut hist_paper_before = [0_u64; 256];
    let mut hist_paper_after = [0_u64; 256];
    let mut hist_ink_after = [0_u64; 256];
    let mut paper_count = 0_u64;
    let mut ink_count = 0_u64;

    for ((src_px, dst_px), &bg_u8) in before
        .data
        .chunks_exact(ch)
        .zip(after.data.chunks_exact(ch))
        .zip(bg_envelope.iter())
        .take(total)
    {
        let by = fast_luma_u8(src_px, ch);
        let local_bg = u32::from(bg_u8).max(1);
        let lhs = u32::from(by) * 100;
        if lhs >= local_bg * 72 {
            let ay = fast_luma_u8(dst_px, ch);
            hist_paper_before[usize::from(by)] += 1;
            hist_paper_after[usize::from(ay)] += 1;
            paper_count += 1;
        } else if lhs <= local_bg * 55 {
            let ay = fast_luma_u8(dst_px, ch);
            hist_ink_after[usize::from(ay)] += 1;
            ink_count += 1;
        }
    }

    let (std_b, iqr_b, _) = histogram_spread_stats(&hist_paper_before, paper_count);
    let (std_a, iqr_a, med_paper_a) = histogram_spread_stats(&hist_paper_after, paper_count);
    let (_, _, med_ink_a) = histogram_spread_stats(&hist_ink_after, ink_count);
    let stroke_contrast_after = if ink_count == 0 {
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

fn histogram_spread_stats(hist: &[u64; 256], count: u64) -> (f64, f64, f64) {
    if count == 0 {
        return (0.0, 0.0, 0.0);
    }
    let n = count as f64;
    let mut sum = 0_u64;
    for (v, &c) in hist.iter().enumerate() {
        sum += (v as u64) * c;
    }
    let mean = sum as f64 / n;
    let mut var_sum = 0.0_f64;
    for (v, &c) in hist.iter().enumerate() {
        if c > 0 {
            let d = (v as f64) - mean;
            var_sum += d * d * (c as f64);
        }
    }
    let var = var_sum / n;

    let q25_target = count / 4;
    let med_target = count / 2;
    let q75_target = (count * 3) / 4;
    let mut cum = 0_u64;
    let mut q25 = 0.0_f64;
    let mut med = 0.0_f64;
    let mut q75 = 0.0_f64;
    let mut got_q25 = false;
    let mut got_med = false;

    for (v, &c) in hist.iter().enumerate() {
        cum += c;
        if !got_q25 && cum > q25_target {
            q25 = v as f64;
            got_q25 = true;
        }
        if !got_med && cum > med_target {
            med = v as f64;
            got_med = true;
        }
        if cum > q75_target {
            q75 = v as f64;
            break;
        }
    }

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

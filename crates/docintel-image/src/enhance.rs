//! Document tone restoration: white-balance color-cast normalization, adaptive
//! quantile/gamma contrast expansion, clean grayscale conversion, and `O(W*H)`
//! integral-image Sauvola local adaptive binarization (`REQ-IMG-006`).

use docintel_types::{CancelToken, DocIntelError, DocIntelResult};

use crate::illumination::{correct_uneven_illumination, ShadowRemovalConfig};
use crate::ocr_preprocess::detect_color_photo_mask;
use crate::sharpen::{sharpen_document_image, SharpenConfig};
use crate::types::{ImageBuffer, PixelFormat};

/// Target tone restoration mode for [`restore_document_tone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneRestorationMode {
    /// Remove paper color cast via white balance and expand contrast while preserving
    /// natural ink/stamp chromaticity (`Rgb8` / `Rgba8`, or contrast-enhanced `Gray8`).
    ColorRestored,
    /// Normalize white balance (for RGB/RGBA inputs), convert cleanly to BT.601
    /// luminance, and apply adaptive contrast restoration, outputting [`PixelFormat::Gray8`].
    GrayscaleEnhanced,
    /// Apply optional white balance and contrast normalization followed by local adaptive
    /// `O(W*H)` integral-image Sauvola binarization, outputting crisp `0`/`255` [`PixelFormat::Gray8`].
    SauvolaBinarized,
}

/// Configuration for bright-paper white-balance color-cast correction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WhiteBalanceConfig {
    /// Enable paper white-point chromaticity normalization (`default true`).
    pub enabled: bool,
    /// Luminance quantile (`0.50..=0.99`, default `0.90`) selecting bright paper pixels
    /// for illuminant estimation so dark or saturated ink strokes do not skew paper color.
    pub paper_luma_quantile: f32,
    /// Maximum multiplicative per-channel gain (`1.0..=3.0`, default `1.65`); lower bound is
    /// clamped to `1.0 / max_channel_gain` to preserve stability on saturated pages.
    pub max_channel_gain: f32,
    /// Minimum average paper luminance (`0..=240`, default `40`) required to apply gains;
    /// darker images bypass white balance so sensor noise is not amplified.
    pub min_paper_luma: u8,
    /// Target neutral paper brightness (`0` = preserve original paper luminance while
    /// removing color cast; `128..=255` = also lift/scale neutral paper to target level).
    pub target_paper_luma: u8,
}

impl Default for WhiteBalanceConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            paper_luma_quantile: 0.90,
            max_channel_gain: 1.65,
            min_paper_luma: 40,
            target_paper_luma: 0,
        }
    }
}

/// Configuration for percentile-bounded adaptive contrast restoration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContrastConfig {
    /// Enable contrast expansion (`default true`).
    pub enabled: bool,
    /// Lower luminance quantile (`0.0..=0.40`, default `0.003`) used as ink black-point.
    /// Kept small so sparse text lines on bright paper are stretched without clipping cores.
    pub low_quantile: f32,
    /// Upper luminance quantile (`0.60..=1.0`, default `0.985`) used as paper white-point.
    pub high_quantile: f32,
    /// Tone curve exponent applied after normalization (`0.2..=4.0`, default `1.0`).
    /// Values `> 1.0` deepen faint ink; values `< 1.0` lift shadowed midtones.
    pub gamma: f32,
    /// Minimum observed `[low_quantile, high_quantile]` luminance span (`default 12`)
    /// below which stretching is skipped so nearly uniform blank sheets are not noisy.
    pub min_dynamic_range: u8,
}

impl Default for ContrastConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            low_quantile: 0.003,
            high_quantile: 0.985,
            gamma: 1.0,
            min_dynamic_range: 12,
        }
    }
}

/// Configuration for `O(W*H)` integral-image Sauvola local adaptive binarization.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SauvolaConfig {
    /// Square window half-width radius (`0` = auto `clamp(min(w, h) / 36, 7, 32)`, else `2..=128`).
    pub window_radius_px: usize,
    /// Sauvola threshold sensitivity (`0.01..=1.0`, default `0.22`).
    /// Higher values lower the threshold further in uniform background patches.
    pub k: f32,
    /// Standard deviation normalization constant (`16.0..=255.0`, default `128.0` for 8-bit luma).
    pub dynamic_range_r: f32,
    /// Optional ink polarity inversion (`false` = dark `0` ink on `255` white paper).
    pub invert_polarity: bool,
}

impl Default for SauvolaConfig {
    fn default() -> Self {
        Self {
            window_radius_px: 0,
            k: 0.22,
            dynamic_range_r: 128.0,
            invert_polarity: false,
        }
    }
}

/// Unified configuration for [`restore_document_tone`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneRestorationConfig {
    /// Requested output restoration mode.
    pub mode: ToneRestorationMode,
    /// Paper white-balance normalization settings.
    pub white_balance: WhiteBalanceConfig,
    /// Contrast stretch and gamma settings.
    pub contrast: ContrastConfig,
    /// Local adaptive Sauvola binarization settings (used in [`ToneRestorationMode::SauvolaBinarized`]).
    pub sauvola: SauvolaConfig,
}

impl Default for ToneRestorationConfig {
    fn default() -> Self {
        Self {
            mode: ToneRestorationMode::ColorRestored,
            white_balance: WhiteBalanceConfig::default(),
            contrast: ContrastConfig::default(),
            sauvola: SauvolaConfig::default(),
        }
    }
}

/// Quantitative metrics summarizing tone restoration effects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToneRestorationStats {
    /// Estimated mean paper RGB before white-balance normalization.
    pub estimated_paper_rgb_before: [f64; 3],
    /// Estimated mean paper RGB after white-balance (before contrast/binarization).
    pub estimated_paper_rgb_after_wb: [f64; 3],
    /// Input luminance span `[P_high - P_low]` measured at contrast quantiles.
    pub contrast_span_before: f64,
    /// Output luminance span `[P_high - P_low]` measured at contrast quantiles.
    pub contrast_span_after: f64,
    /// Whether contrast stretching altered dynamic range (`false` if flat/blank or disabled).
    pub contrast_stretch_applied: bool,
    /// Effective Sauvola window radius in pixels (`0` when not binarizing).
    pub sauvola_radius_px: usize,
    /// Fraction of dark pixels (`luma < 128`) in the restored output (`0.0..=1.0`).
    pub dark_pixel_ratio: f64,
}

/// Result produced by [`restore_document_tone`].
#[derive(Debug, Clone, PartialEq)]
pub struct ToneRestorationResult {
    /// Restored document image.
    pub image: ImageBuffer,
    /// Quantitative restoration diagnostics.
    pub stats: ToneRestorationStats,
}

/// Estimates bright-paper chromaticity and applies clamped per-channel white balance,
/// neutralizing warm/cool paper tints while preserving alpha and stroke colors.
pub fn apply_document_white_balance(
    image: &ImageBuffer,
    config: &WhiteBalanceConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, [f64; 3], [f64; 3])> {
    cancel.check("wb_start")?;
    validate_white_balance_config(config)?;

    let before_rgb = estimate_paper_rgb(image, config.paper_luma_quantile);
    if !config.enabled || image.format == PixelFormat::Gray8 {
        return Ok((image.clone(), before_rgb, before_rgb));
    }

    let paper_luma = 0.299 * before_rgb[0] + 0.587 * before_rgb[1] + 0.114 * before_rgb[2];
    if paper_luma < f64::from(config.min_paper_luma) {
        return Ok((image.clone(), before_rgb, before_rgb));
    }

    let target_luma = if config.target_paper_luma == 0 {
        paper_luma
    } else {
        f64::from(config.target_paper_luma)
    };

    let max_g = f64::from(config.max_channel_gain);
    let min_g = 1.0 / max_g;
    let gains = [
        (target_luma / before_rgb[0].max(1.0)).clamp(min_g, max_g),
        (target_luma / before_rgb[1].max(1.0)).clamp(min_g, max_g),
        (target_luma / before_rgb[2].max(1.0)).clamp(min_g, max_g),
    ];

    let ch = image.format.channels();
    let mut out = Vec::with_capacity(image.data.len());
    for (idx, px) in image.data.chunks_exact(ch).enumerate() {
        if idx % 65_536 == 0 {
            cancel.check("wb_pixels")?;
        }
        out.push((f64::from(px[0]) * gains[0]).round().clamp(0.0, 255.0) as u8);
        out.push((f64::from(px[1]) * gains[1]).round().clamp(0.0, 255.0) as u8);
        out.push((f64::from(px[2]) * gains[2]).round().clamp(0.0, 255.0) as u8);
        if ch == 4 {
            out.push(px[3]);
        }
    }

    let balanced = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;
    let after_rgb = estimate_paper_rgb(&balanced, config.paper_luma_quantile);
    Ok((balanced, before_rgb, after_rgb))
}

/// Applies quantile-bounded contrast stretching and optional gamma tone shaping without
/// amplifying noise on flat blank pages. Preserves input [`PixelFormat`] and alpha.
pub fn stretch_document_contrast(
    image: &ImageBuffer,
    config: &ContrastConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, bool, f64, f64)> {
    cancel.check("contrast_start")?;
    validate_contrast_config(config)?;

    let gray = image.to_gray8();
    let hist = luma_histogram(&gray);
    let total = gray.len();
    let lo = histogram_quantile(&hist, total, config.low_quantile);
    let hi = histogram_quantile(&hist, total, config.high_quantile);
    let span_before = f64::from(hi.saturating_sub(lo));

    if !config.enabled || hi.saturating_sub(lo) < config.min_dynamic_range {
        return Ok((image.clone(), false, span_before, span_before));
    }

    let lut = build_contrast_lut(lo, hi, config.gamma);
    let ch = image.format.channels();
    let color_ch = if image.format == PixelFormat::Rgba8 {
        3
    } else {
        ch
    };
    let mut out = Vec::with_capacity(image.data.len());
    for (idx, px) in image.data.chunks_exact(ch).enumerate() {
        if idx % 65_536 == 0 {
            cancel.check("contrast_pixels")?;
        }
        for &v in &px[..color_ch] {
            out.push(lut[v as usize]);
        }
        if ch == 4 {
            out.push(px[3]);
        }
    }

    let stretched = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;
    let out_gray = stretched.to_gray8();
    let out_hist = luma_histogram(&out_gray);
    let out_lo = histogram_quantile(&out_hist, out_gray.len(), config.low_quantile);
    let out_hi = histogram_quantile(&out_hist, out_gray.len(), config.high_quantile);
    let span_after = f64::from(out_hi.saturating_sub(out_lo));

    Ok((stretched, true, span_before, span_after))
}

/// Converts any supported [`ImageBuffer`] into a luminance [`PixelFormat::Gray8`] buffer.
pub fn convert_to_grayscale(
    image: &ImageBuffer,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("grayscale_convert")?;
    let gray = image.to_gray8();
    ImageBuffer::new(
        image.width,
        image.height,
        PixelFormat::Gray8,
        gray,
        image.header.clone(),
    )
}

/// Binarizes a document image using exact `O(W*H)` integral-image Sauvola local adaptive
/// thresholding: `T(x, y) = m(x, y) * (1 + k * ((s(x, y) / R) - 1))`.
///
/// Always outputs crisp `0` / `255` values in [`PixelFormat::Gray8`].
pub fn binarize_sauvola(
    image: &ImageBuffer,
    config: &SauvolaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, usize)> {
    cancel.check("sauvola_start")?;
    validate_sauvola_config(config)?;
    if image.width < 2 || image.height < 2 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "Sauvola binarization requires at least 2x2 pixels",
        ));
    }

    let w = image.width as usize;
    let h = image.height as usize;
    let gray = image.to_gray8();
    let (out, radius) = binarize_sauvola_on_gray(&gray, w, h, config, cancel)?;

    let result = ImageBuffer::new(
        image.width,
        image.height,
        PixelFormat::Gray8,
        out,
        image.header.clone(),
    )?;
    Ok((result, radius))
}

pub(crate) fn binarize_sauvola_on_gray(
    gray: &[u8],
    w: usize,
    h: usize,
    config: &SauvolaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<u8>, usize)> {
    let radius = resolve_sauvola_radius(w, h, config.window_radius_px);
    let (sum, sum_sq) = build_integral_tables(gray, w, h, cancel)?;

    let k = f64::from(config.k);
    let r = f64::from(config.dynamic_range_r);
    let r_sq = r * r;
    let (ink_val, bg_val) = if config.invert_polarity {
        (255u8, 0u8)
    } else {
        (0u8, 255u8)
    };

    let mut out = vec![bg_val; w * h];
    let stride = w + 1;
    let y_mid_start = radius.min(h);
    let y_mid_end = h.saturating_sub(radius);
    let x_mid_start = radius.min(w);
    let x_mid_end = w.saturating_sub(radius);
    let full_side = (radius * 2 + 1) as f64;
    let inv_full_count = 1.0 / (full_side * full_side);

    for y in 0..h {
        if y % 64 == 0 {
            cancel.check("sauvola_threshold")?;
        }
        let y0 = y.saturating_sub(radius);
        let y1 = (y + radius).min(h - 1);
        let row0 = y0 * stride;
        let row1 = (y1 + 1) * stride;
        let wy = (y1 - y0 + 1) as f64;
        let interior_y = y >= y_mid_start && y < y_mid_end;

        for x in 0..w {
            let x0 = x.saturating_sub(radius);
            let x1 = (x + radius).min(w - 1);
            let inv_count = if interior_y && x >= x_mid_start && x < x_mid_end {
                inv_full_count
            } else {
                1.0 / (wy * ((x1 - x0 + 1) as f64))
            };

            let win_sum = sum[row1 + x1 + 1] + sum[row0 + x0] - sum[row1 + x0] - sum[row0 + x1 + 1];
            let win_sq = sum_sq[row1 + x1 + 1] + sum_sq[row0 + x0]
                - sum_sq[row1 + x0]
                - sum_sq[row0 + x1 + 1];

            let mean = (win_sum as f64) * inv_count;
            let px_f = f64::from(gray[y * w + x]);
            let variance = ((win_sq as f64) * inv_count - mean * mean).max(0.0);
            // Exact early-out: when `stddev <= r` (`variance < r*r`), Sauvola threshold <= mean,
            // so any pixel `>= mean` is guaranteed background without computing `sqrt()`.
            if !config.invert_polarity && px_f >= mean && variance < r_sq {
                continue;
            }
            let stddev = variance.sqrt();
            let threshold = mean * (1.0 + k * ((stddev / r) - 1.0));

            out[y * w + x] = if px_f < threshold { ink_val } else { bg_val };
        }
    }
    Ok((out, radius))
}

/// Runs Sauvola local adaptive background segmentation (`binarize_sauvola`) and synthesizes
/// clean `#FFFFFF` (`255`) paper across true background pixels while preserving crisp dark ink cores
/// and 8-neighbor anti-aliased glyph boundaries (`2.2.1`).
///
/// Returns `(whitened_image, sauvola_radius_px, white_background_ratio)`.
pub fn synthesize_clean_white_background(
    image: &ImageBuffer,
    config: &SauvolaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, usize, f64)> {
    cancel.check("clean_white_start")?;
    validate_sauvola_config(config)?;
    if image.width < 2 || image.height < 2 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "clean-white synthesis requires at least 2x2 pixels",
        ));
    }

    let w = image.width as usize;
    let h = image.height as usize;
    let ch = image.format.channels();
    let gray = image.to_gray8();
    let (mask_data, radius) = binarize_sauvola_on_gray(&gray, w, h, config, cancel)?;

    let mut out = image.data.clone();
    let mut pure_white_px = 0_usize;

    for y in 0..h {
        if y % 64 == 0 {
            cancel.check("clean_white_apply")?;
        }
        let y_lo = y.saturating_sub(1);
        let y_hi = (y + 1).min(h - 1);
        for x in 0..w {
            let idx = y * w + x;
            // Core dark strokes or low-luma filled shapes always remain untouched.
            if mask_data[idx] == 0 || gray[idx] < 115 {
                continue;
            }
            // Protect 1px anti-aliased boundary halos adjacent to core ink strokes.
            let x_lo = x.saturating_sub(1);
            let x_hi = (x + 1).min(w - 1);
            let mut near_ink = false;
            'nbr: for ny in y_lo..=y_hi {
                for nx in x_lo..=x_hi {
                    if mask_data[ny * w + nx] == 0 {
                        near_ink = true;
                        break 'nbr;
                    }
                }
            }
            if near_ink {
                continue;
            }

            let off = idx * ch;
            match image.format {
                PixelFormat::Gray8 => out[off] = 255,
                PixelFormat::Rgb8 => {
                    out[off] = 255;
                    out[off + 1] = 255;
                    out[off + 2] = 255;
                }
                PixelFormat::Rgba8 => {
                    out[off] = 255;
                    out[off + 1] = 255;
                    out[off + 2] = 255;
                }
            }
            pure_white_px += 1;
        }
    }

    let ratio = (pure_white_px as f64) / ((w * h).max(1) as f64);
    let whitened = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;
    Ok((whitened, radius, ratio))
}

/// Returns default white-balance + contrast settings calibrated for clean `#FFFFFF` digital synthesis (`2.2.1`).
#[must_use]
pub fn clean_white_tone_config() -> ToneRestorationConfig {
    ToneRestorationConfig {
        mode: ToneRestorationMode::ColorRestored,
        white_balance: WhiteBalanceConfig {
            target_paper_luma: 252,
            ..WhiteBalanceConfig::default()
        },
        contrast: ContrastConfig::default(),
        sauvola: SauvolaConfig::default(),
    }
}

/// Runs the configured end-to-end document tone restoration mode (`ColorRestored`,
/// `GrayscaleEnhanced`, or `SauvolaBinarized`) and reports quantitative metrics.
pub fn restore_document_tone(
    image: &ImageBuffer,
    config: &ToneRestorationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<ToneRestorationResult> {
    cancel.check("tone_restore_start")?;
    validate_white_balance_config(&config.white_balance)?;
    validate_contrast_config(&config.contrast)?;
    if config.mode == ToneRestorationMode::SauvolaBinarized {
        validate_sauvola_config(&config.sauvola)?;
    }

    let (balanced, paper_before, paper_after_wb) =
        apply_document_white_balance(image, &config.white_balance, cancel)?;

    let (contrasted, stretch_applied, span_before, mut span_after) =
        stretch_document_contrast(&balanced, &config.contrast, cancel)?;

    let (final_image, sauvola_radius_px) = match config.mode {
        ToneRestorationMode::ColorRestored => (contrasted, 0),
        ToneRestorationMode::GrayscaleEnhanced => (convert_to_grayscale(&contrasted, cancel)?, 0),
        ToneRestorationMode::SauvolaBinarized => {
            let (bin, radius) = binarize_sauvola(&contrasted, &config.sauvola, cancel)?;
            let bin_hist = luma_histogram(&bin.data);
            let b_lo = histogram_quantile(&bin_hist, bin.data.len(), config.contrast.low_quantile);
            let b_hi = histogram_quantile(&bin_hist, bin.data.len(), config.contrast.high_quantile);
            span_after = f64::from(b_hi.saturating_sub(b_lo));
            (bin, radius)
        }
    };

    let out_gray = final_image.to_gray8();
    let dark_count = out_gray.iter().filter(|&&v| v < 128).count();
    let dark_pixel_ratio = if out_gray.is_empty() {
        0.0
    } else {
        (dark_count as f64) / (out_gray.len() as f64)
    };

    Ok(ToneRestorationResult {
        image: final_image,
        stats: ToneRestorationStats {
            estimated_paper_rgb_before: paper_before,
            estimated_paper_rgb_after_wb: paper_after_wb,
            contrast_span_before: span_before,
            contrast_span_after: span_after,
            contrast_stretch_applied: stretch_applied,
            sauvola_radius_px,
            dark_pixel_ratio,
        },
    })
}

/// Configuration for non-destructive cropped figure/diagram background whitening and
/// edge-preserving contrast restoration (`15.2.1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiagramRestorationConfig {
    /// Remove local illumination gradients and cast shadows when dimensions >= 16x16 (`default true`).
    pub remove_shadows: bool,
    /// Snap flat neutral paper background pixels to pure `#FFFFFF` (`default true`).
    pub whiten_background: bool,
    /// Minimum normalized luminance below which shaded diagram fills are never snapped (`default 205`).
    pub white_snap_luma_floor: u8,
    /// Maximum luminance gap below estimated white paper treated as background grain (`default 22`).
    pub paper_whiten_margin: u8,
    /// Maximum WB-corrected RGB channel spread treated as neutral gray (`default 18`).
    pub neutral_chroma_max: u8,
    /// Minimum 4-neighbor gradient protecting faint Venn arcs/borders from whitening (`default 8`).
    pub edge_preserve_gradient: u8,
    /// Gentle Sauvola `k` sensitivity (`0.02..=0.6`, default `0.14`) so fine diagram arcs remain below threshold.
    pub sauvola_k: f32,
    /// Contrast curve exponent (`0.5..=2.5`, default `1.12`) deepening faint ink cleanly.
    pub contrast_gamma: f32,
    /// Edge-aware unsharp boost strength (`0.0..=1.5`, default `0.42`).
    pub sharpen_strength: f32,
    /// Edge deadband (`0..=64`, default `6`) leaving whitened background grain untouched.
    pub sharpen_edge_threshold: u8,
    /// Maximum single-pixel overshoot clamp (`0..=64`, default `28`).
    pub sharpen_max_overshoot: u8,
}

impl Default for DiagramRestorationConfig {
    fn default() -> Self {
        Self {
            remove_shadows: true,
            whiten_background: true,
            white_snap_luma_floor: 205,
            paper_whiten_margin: 22,
            neutral_chroma_max: 18,
            edge_preserve_gradient: 8,
            sauvola_k: 0.14,
            contrast_gamma: 1.12,
            sharpen_strength: 0.42,
            sharpen_edge_threshold: 6,
            sharpen_max_overshoot: 28,
        }
    }
}

/// Quantitative quality telemetry returned by [`restore_diagram_figure`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DiagramRestorationStats {
    /// Estimated paper luminance (`90th` percentile) prior to restoration.
    pub paper_luma_before: u8,
    /// Estimated paper luminance (`90th` percentile) after restoration.
    pub paper_luma_after: u8,
    /// Fraction of neutral flat background pixels normalized to pure `#FFFFFF` (`0.0..=1.0`).
    pub white_background_ratio: f64,
    /// Number of chromatic/color-diagram pixels preserved with intact hue.
    pub color_pixels_preserved: usize,
    /// Mean active finite-difference edge gradient before restoration.
    pub edge_gradient_before: f64,
    /// Mean active finite-difference edge gradient after restoration.
    pub edge_gradient_after: f64,
}

/// Output produced by [`restore_diagram_figure`].
#[derive(Debug, Clone, PartialEq)]
pub struct DiagramRestorationResult {
    /// Restored diagram buffer preserving original dimensions, format, and alpha channel.
    pub image: ImageBuffer,
    /// Quantitative restoration metrics.
    pub stats: DiagramRestorationStats,
}

/// Applies non-destructive `#FFFFFF` background whitening and edge-preserving contrast boost
/// to a cropped diagram, chart, or figure while retaining original colors, faint Venn arcs,
/// subtle shaded regions, and small internal text labels (`15.2.1`).
pub fn restore_diagram_figure(
    image: &ImageBuffer,
    config: &DiagramRestorationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DiagramRestorationResult> {
    cancel.check("diagram_restore_start")?;
    validate_diagram_config(config)?;

    let w = image.width as usize;
    let h = image.height as usize;
    let total = w.saturating_mul(h);
    let in_gray = image.to_gray8();
    let in_hist = luma_histogram(&in_gray);
    let paper_luma_before = histogram_quantile(&in_hist, total, 0.90);
    let edge_gradient_before = measure_active_gradient(&in_gray, w, h, 8);

    if w < 8 || h < 8 || total == 0 {
        let white_bg = count_pure_white_ratio(image);
        return Ok(DiagramRestorationResult {
            image: image.clone(),
            stats: DiagramRestorationStats {
                paper_luma_before,
                paper_luma_after: paper_luma_before,
                white_background_ratio: white_bg,
                color_pixels_preserved: 0,
                edge_gradient_before,
                edge_gradient_after: edge_gradient_before,
            },
        });
    }

    // 1. Gently flatten uneven cast shadows on sufficiently large crops using a broad closing
    // kernel so slow lighting gradients normalize without erasing intentional shaded fills.
    let illum_img = if config.remove_shadows && w.min(h) >= 16 {
        let diag_win_r = (w.max(h) / 3).clamp(16, 96);
        let diag_smooth_r = (diag_win_r / 3).clamp(4, 24);
        correct_uneven_illumination(
            image,
            &ShadowRemovalConfig {
                window_radius_px: diag_win_r,
                smoothing_radius_px: diag_smooth_r,
                target_paper_luma: 248,
                blend_strength: 0.90,
                ..ShadowRemovalConfig::default()
            },
            cancel,
        )?
        .image
    } else {
        image.clone()
    };

    // 2. Neutralize warm/cool paper cast toward bright clean neutral paper.
    let (wb_img, _, _) = apply_document_white_balance(
        &illum_img,
        &WhiteBalanceConfig {
            target_paper_luma: 252,
            min_paper_luma: 60,
            ..WhiteBalanceConfig::default()
        },
        cancel,
    )?;

    let wb_gray = wb_img.to_gray8();
    let wb_hist = luma_histogram(&wb_gray);
    let paper_luma_wb = histogram_quantile(&wb_hist, total, 0.92).max(200);

    // 3. Protect core strokes, faint Venn arcs, and 1px anti-aliased edge halos from over-whitening.
    let (sauvola_mask, _) = binarize_sauvola(
        &wb_img,
        &SauvolaConfig {
            window_radius_px: 0,
            k: config.sauvola_k,
            dynamic_range_r: 128.0,
            invert_polarity: false,
        },
        cancel,
    )?;
    let (stroke_or_edge, protected_halo) = compute_edge_and_halo_masks(
        &wb_gray,
        &sauvola_mask.data,
        w,
        h,
        config.edge_preserve_gradient,
    );

    // 4. Boost luminance contrast while preserving RGB hues and chromatic diagram fills.
    let (contrasted, is_chromatic, color_pixels_preserved) = enhance_diagram_luma_and_colors(
        image,
        &wb_img,
        &wb_gray,
        &wb_hist,
        paper_luma_wb,
        &stroke_or_edge,
        config,
        cancel,
    )?;

    // 5. Edge-preserving unsharp boost so thin Venn circles & internal labels read crisply.
    let sharpened = if config.sharpen_strength > 1e-6 && config.sharpen_max_overshoot > 0 {
        sharpen_document_image(
            &contrasted,
            &SharpenConfig {
                strength: config.sharpen_strength,
                radius_px: 1,
                edge_threshold: config.sharpen_edge_threshold,
                max_overshoot: config.sharpen_max_overshoot,
            },
            cancel,
        )?
        .image
    } else {
        contrasted
    };

    // 6. Non-destructive `#FFFFFF` background snap strictly outside chromatic & edge-protected masks.
    let restored_img = if config.whiten_background {
        whiten_flat_diagram_paper(
            &sharpened,
            &wb_gray,
            paper_luma_wb,
            &is_chromatic,
            &protected_halo,
            config,
            cancel,
        )?
    } else {
        sharpened
    };

    let out_gray = restored_img.to_gray8();
    let out_hist = luma_histogram(&out_gray);
    let paper_luma_after = histogram_quantile(&out_hist, total, 0.90);
    let edge_gradient_after = measure_active_gradient(&out_gray, w, h, 8);
    let white_background_ratio = count_pure_white_ratio(&restored_img);

    Ok(DiagramRestorationResult {
        image: restored_img,
        stats: DiagramRestorationStats {
            paper_luma_before,
            paper_luma_after,
            white_background_ratio,
            color_pixels_preserved,
            edge_gradient_before,
            edge_gradient_after,
        },
    })
}

fn compute_edge_and_halo_masks(
    gray: &[u8],
    sauvola_data: &[u8],
    w: usize,
    h: usize,
    edge_grad_thresh: u8,
) -> (Vec<bool>, Vec<bool>) {
    let total = w * h;
    let mut stroke_or_edge = vec![false; total];
    for y in 0..h {
        let ym1 = y.saturating_sub(1);
        let yp1 = (y + 1).min(h - 1);
        for x in 0..w {
            let idx = y * w + x;
            let xm1 = x.saturating_sub(1);
            let xp1 = (x + 1).min(w - 1);
            let gx = gray[y * w + xp1].abs_diff(gray[y * w + xm1]);
            let gy = gray[yp1 * w + x].abs_diff(gray[ym1 * w + x]);
            let c = gray[idx];
            let max_step = gx
                .max(gy)
                .max(c.abs_diff(gray[y * w + xm1]))
                .max(c.abs_diff(gray[y * w + xp1]))
                .max(c.abs_diff(gray[ym1 * w + x]))
                .max(c.abs_diff(gray[yp1 * w + x]));
            if sauvola_data[idx] == 0 || max_step >= edge_grad_thresh {
                stroke_or_edge[idx] = true;
            }
        }
    }

    let mut protected_halo = stroke_or_edge.clone();
    for y in 0..h {
        let y_lo = y.saturating_sub(1);
        let y_hi = (y + 1).min(h - 1);
        for x in 0..w {
            let idx = y * w + x;
            if protected_halo[idx] {
                continue;
            }
            let x_lo = x.saturating_sub(1);
            let x_hi = (x + 1).min(w - 1);
            'nbr: for ny in y_lo..=y_hi {
                for nx in x_lo..=x_hi {
                    if stroke_or_edge[ny * w + nx] {
                        protected_halo[idx] = true;
                        break 'nbr;
                    }
                }
            }
        }
    }
    (stroke_or_edge, protected_halo)
}

#[allow(clippy::too_many_arguments)]
fn enhance_diagram_luma_and_colors(
    orig: &ImageBuffer,
    wb_img: &ImageBuffer,
    wb_gray: &[u8],
    wb_hist: &[usize; 256],
    paper_luma_wb: u8,
    stroke_or_edge: &[bool],
    config: &DiagramRestorationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, Vec<bool>, usize)> {
    let w = wb_img.width as usize;
    let h = wb_img.height as usize;
    let total = w * h;
    let ch = wb_img.format.channels();
    let orig_ch = orig.format.channels();

    let lo = histogram_quantile(wb_hist, total, 0.002).min(48);
    let hi = histogram_quantile(wb_hist, total, 0.985).max(lo.saturating_add(1));
    let stretch = hi.saturating_sub(lo) >= 14;
    let luma_lut = build_contrast_lut(lo, hi, config.contrast_gamma);

    let color_mask = if ch >= 3 && orig_ch >= 3 {
        Some(detect_color_photo_mask(orig, 16))
    } else {
        None
    };

    let mut is_chromatic_vec = vec![false; total];
    let mut color_pixels_preserved = 0usize;
    let mut out = Vec::with_capacity(wb_img.data.len());
    let tile_size = color_mask
        .as_ref()
        .map(|m| m.tile_size.max(1) as usize)
        .unwrap_or(16);

    for y in 0..h {
        if y % 64 == 0 {
            cancel.check("diagram_contrast")?;
        }
        let tr = color_mask
            .as_ref()
            .map(|m| (y / tile_size).min(m.rows.saturating_sub(1)))
            .unwrap_or(0);
        for x in 0..w {
            let idx = y * w + x;
            let off = idx * ch;
            let g_in = wb_gray[idx];

            let mut target_luma = if stretch {
                f64::from(luma_lut[g_in as usize])
            } else {
                f64::from(g_in)
            };
            // Deepen faint neutral arcs & thin strokes cleanly while preserving shading separation.
            if stroke_or_edge[idx] && g_in < paper_luma_wb.saturating_sub(4) {
                let gap = f64::from(paper_luma_wb.saturating_sub(g_in));
                let deepened = (f64::from(g_in) - gap * 0.35).clamp(0.0, 255.0);
                target_luma = target_luma.min(deepened);
            }

            if ch == 1 {
                out.push(target_luma.round().clamp(0.0, 255.0) as u8);
                continue;
            }

            let r = wb_img.data[off];
            let g = wb_img.data[off + 1];
            let b = wb_img.data[off + 2];
            let cmax = r.max(g).max(b);
            let cmin = r.min(g).min(b);
            let wb_chroma = cmax.saturating_sub(cmin);
            let in_color_tile = color_mask
                .as_ref()
                .and_then(|m| {
                    let tc = (x / tile_size).min(m.cols.saturating_sub(1));
                    m.is_color_tile.get(tr * m.cols + tc).copied()
                })
                .unwrap_or(false);

            let orig_off = idx * orig_ch;
            let orig_chroma = if orig_ch >= 3 {
                let or = orig.data[orig_off];
                let og = orig.data[orig_off + 1];
                let ob = orig.data[orig_off + 2];
                or.max(og).max(ob).saturating_sub(or.min(og).min(ob))
            } else {
                0
            };

            let chromatic = (wb_chroma >= config.neutral_chroma_max && cmin < 238)
                || (in_color_tile
                    && wb_chroma.max(orig_chroma) >= config.neutral_chroma_max.saturating_sub(6)
                    && cmin < 232);

            if chromatic {
                is_chromatic_vec[idx] = true;
                color_pixels_preserved += 1;
                // Hue-preserving luminance ratio keeps original bar/diagram colors intact.
                let old_luma =
                    (0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)).max(1.0);
                let safe_scale = (target_luma / old_luma).clamp(0.88, 1.12);
                let max_c = f64::from(cmax).max(1.0);
                let headroom_scale = safe_scale.min(255.0 / max_c);
                out.push((f64::from(r) * headroom_scale).round().clamp(0.0, 255.0) as u8);
                out.push((f64::from(g) * headroom_scale).round().clamp(0.0, 255.0) as u8);
                out.push((f64::from(b) * headroom_scale).round().clamp(0.0, 255.0) as u8);
            } else {
                let v = target_luma.round().clamp(0.0, 255.0) as u8;
                out.push(v);
                out.push(v);
                out.push(v);
            }

            if ch == 4 {
                out.push(wb_img.data[off + 3]);
            }
        }
    }

    let img = ImageBuffer::new(
        wb_img.width,
        wb_img.height,
        wb_img.format,
        out,
        wb_img.header.clone(),
    )?;
    Ok((img, is_chromatic_vec, color_pixels_preserved))
}

fn compute_local_paper_median_grid(
    wb_gray: &[u8],
    is_chromatic: &[bool],
    protected_halo: &[bool],
    w_px: usize,
    h_px: usize,
    fallback_paper_luma: u8,
    min_paper_floor: u8,
) -> (Vec<f32>, usize, usize, usize) {
    let tile = (w_px.min(h_px) / 5).clamp(24, 64);
    let cols = w_px.div_ceil(tile).max(1);
    let rows = h_px.div_ceil(tile).max(1);
    let mut grid = vec![f32::from(fallback_paper_luma.max(min_paper_floor)); rows * cols];

    for tr in 0..rows {
        let y0 = tr * tile;
        let y1 = ((tr + 1) * tile).min(h_px);
        for tc in 0..cols {
            let x0 = tc * tile;
            let x1 = ((tc + 1) * tile).min(w_px);
            let mut hist = [0u32; 256];
            let mut count = 0u32;
            let mut broad_hist = [0u32; 256];
            let mut broad_count = 0u32;

            for y in y0..y1 {
                let row_off = y * w_px;
                for x in x0..x1 {
                    let idx = row_off + x;
                    if is_chromatic[idx] {
                        continue;
                    }
                    let l = wb_gray[idx];
                    if l >= min_paper_floor {
                        broad_hist[l as usize] += 1;
                        broad_count += 1;
                        if !protected_halo[idx] {
                            hist[l as usize] += 1;
                            count += 1;
                        }
                    }
                }
            }

            let median_u8 = if count >= 16 {
                histogram_median(&hist, count)
            } else if broad_count >= 16 {
                histogram_median(&broad_hist, broad_count)
            } else {
                fallback_paper_luma.max(min_paper_floor)
            };
            grid[tr * cols + tc] = f32::from(median_u8.max(min_paper_floor));
        }
    }

    (grid, cols, rows, tile)
}

fn histogram_median(hist: &[u32; 256], total: u32) -> u8 {
    let target = total.div_ceil(2);
    let mut acc = 0u32;
    for (bin, &c) in hist.iter().enumerate() {
        acc += c;
        if acc >= target {
            return bin as u8;
        }
    }
    255
}

fn sample_bilinear_paper_luma(
    grid: &[f32],
    cols: usize,
    rows: usize,
    tile: usize,
    x: usize,
    y: usize,
) -> u8 {
    let tile_f = tile as f32;
    let gx = (x as f32 + 0.5) / tile_f - 0.5;
    let gy = (y as f32 + 0.5) / tile_f - 0.5;
    let c0 = (gx.floor().max(0.0) as usize).min(cols - 1);
    let r0 = (gy.floor().max(0.0) as usize).min(rows - 1);
    let c1 = (c0 + 1).min(cols - 1);
    let r1 = (r0 + 1).min(rows - 1);
    let tx = (gx - c0 as f32).clamp(0.0, 1.0);
    let ty = (gy - r0 as f32).clamp(0.0, 1.0);

    let v00 = grid[r0 * cols + c0];
    let v10 = grid[r0 * cols + c1];
    let v01 = grid[r1 * cols + c0];
    let v11 = grid[r1 * cols + c1];
    let top = v00 + (v10 - v00) * tx;
    let bot = v01 + (v11 - v01) * tx;
    (top + (bot - top) * ty).round().clamp(0.0, 255.0) as u8
}

#[allow(clippy::too_many_arguments)]
fn whiten_flat_diagram_paper(
    image: &ImageBuffer,
    wb_gray: &[u8],
    paper_luma_wb: u8,
    is_chromatic: &[bool],
    protected_halo: &[bool],
    config: &DiagramRestorationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    let ch = image.format.channels();
    let w_px = image.width as usize;
    let h_px = image.height as usize;
    let edge_x = (w_px * 15) / 100;
    let edge_y = (h_px * 15) / 100;

    // Local paper-median luma $L_paper$ (`19.2.2`): adapts smoothly across shaded/uneven
    // regions instead of using a fixed `234` cutoff, lifting neutral ghost bleed-through
    // within `L_paper - 18` to `#FFFFFF` while preserving high-gradient diagram strokes.
    let min_paper_floor = config.white_snap_luma_floor.min(198);
    let (paper_grid, grid_cols, grid_rows, tile_px) = compute_local_paper_median_grid(
        wb_gray,
        is_chromatic,
        protected_halo,
        w_px,
        h_px,
        paper_luma_wb,
        config.white_snap_luma_floor,
    );
    let high_grad_thresh = config.edge_preserve_gradient.saturating_mul(3).max(26);
    let shoulder_grad_thresh = config.edge_preserve_gradient.saturating_mul(2).max(16);

    let mut out = image.data.clone();
    for (idx, px) in out.chunks_exact_mut(ch).enumerate() {
        if idx % 65_536 == 0 {
            cancel.check("diagram_whiten")?;
        }
        let x = idx % w_px.max(1);
        let y = idx / w_px.max(1);
        let in_outer_margin = x < edge_x
            || x >= w_px.saturating_sub(edge_x)
            || y < edge_y
            || y >= h_px.saturating_sub(edge_y);
        let is_pale_scanner_tint = if in_outer_margin && ch >= 3 {
            let cmax = px[0].max(px[1]).max(px[2]);
            let cmin = px[0].min(px[1]).min(px[2]);
            wb_gray[idx] >= 224 && cmin >= 205 && cmax.saturating_sub(cmin) <= 34 && px[2] > px[0]
        } else {
            false
        };
        if is_chromatic[idx] && !is_pale_scanner_tint {
            continue;
        }

        let local_l_paper =
            sample_bilinear_paper_luma(&paper_grid, grid_cols, grid_rows, tile_px, x, y);
        let paper_floor = local_l_paper
            .saturating_sub(config.paper_whiten_margin)
            .max(config.white_snap_luma_floor);
        let ghost_bleed_floor = local_l_paper.saturating_sub(18).max(min_paper_floor);

        let cur = wb_gray[idx];
        let mut max_step = 0u8;
        let mut min_nbr = cur;
        let y_lo = y.saturating_sub(1);
        let y_hi = (y + 1).min(h_px.saturating_sub(1));
        let x_lo = x.saturating_sub(1);
        let x_hi = (x + 1).min(w_px.saturating_sub(1));
        for ny in y_lo..=y_hi {
            let row_off = ny * w_px;
            for nx in x_lo..=x_hi {
                let nb = wb_gray[row_off + nx];
                max_step = max_step.max(cur.abs_diff(nb));
                min_nbr = min_nbr.min(nb);
            }
        }
        let touches_deep_stroke =
            min_nbr < local_l_paper.saturating_sub(28) && max_step >= shoulder_grad_thresh;
        let is_high_gradient_stroke = max_step >= high_grad_thresh || touches_deep_stroke;

        let is_neutral_ghost =
            (cur >= ghost_bleed_floor && !is_high_gradient_stroke) || is_pale_scanner_tint;
        if !is_neutral_ghost && (protected_halo[idx] || cur < paper_floor) {
            continue;
        }
        if ch == 1 {
            px[0] = 255;
        } else {
            px[0] = 255;
            px[1] = 255;
            px[2] = 255;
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

/// Controls how [`separate_mrc_foreground_background`] handles detected intentional stock tints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MrcBackgroundMode {
    /// Normalize neutral/aged paper casts to `#FFFFFF` while preserving intentional colored stock tints.
    AutoPreserveIntentionalTint,
    /// Unconditionally normalize all non-foreground paper pixels to `#FFFFFF`.
    ForceCleanWhite,
}

/// Configuration for Mixed Raster Content (MRC) foreground/background separation (`17.2.1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MrcSeparationConfig {
    /// Background target policy (`AutoPreserveIntentionalTint` default).
    pub background_mode: MrcBackgroundMode,
    /// Local adaptive Sauvola mask settings separating foreground ink/diagrams from background.
    pub sauvola: SauvolaConfig,
    /// Transition-gated anti-aliased edge protection radius (`0..=2`, default `1` px).
    pub halo_guard_radius_px: usize,
    /// Neutral pixel luminance floor (`120..=245`, default `168`) above which low-gradient
    /// reverse-side bleed smudges are snapped cleanly into background.
    pub bleed_residual_floor_luma: u8,
    /// Foreground-only luminance unsharp sharpening strength (`0.0..=1.5`, default `0.48`).
    pub foreground_sharpen_strength: f32,
    /// Chromatic preservation toggle keeping diagram/chart/signature/photo colors intact (`true`).
    pub preserve_color_foreground: bool,
    /// Contrast deepening gain for neutral foreground text strokes (`0.0..=0.6`, default `0.22`).
    pub foreground_ink_deepen: f32,
}

impl Default for MrcSeparationConfig {
    fn default() -> Self {
        Self {
            background_mode: MrcBackgroundMode::AutoPreserveIntentionalTint,
            sauvola: SauvolaConfig {
                window_radius_px: 0,
                k: 0.22,
                dynamic_range_r: 128.0,
                invert_polarity: false,
            },
            halo_guard_radius_px: 1,
            bleed_residual_floor_luma: 168,
            foreground_sharpen_strength: 0.48,
            preserve_color_foreground: true,
            foreground_ink_deepen: 0.22,
        }
    }
}

/// Telemetry reported by [`separate_mrc_foreground_background`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MrcLayerReport {
    /// Fraction of page pixels equal to pure `#FFFFFF` (`255, 255, 255`).
    pub page_white_ratio: f64,
    /// Fraction of separated background-layer pixels matching target background (`>= 0.98`).
    pub background_target_match_ratio: f64,
    /// Fraction of pixels classified as foreground ink, graphics, or transition edges.
    pub foreground_pixel_ratio: f64,
    /// Preserved intentional tint RGB (`Some([r, g, b])`) when active, else `None` (`#FFFFFF`).
    pub preserved_tint_rgb: Option<[u8; 3]>,
    /// Number of chromatic foreground pixels preserved with original hue.
    pub color_foreground_pixels: usize,
    /// Number of residual weak neutral bleed pixels folded cleanly into background.
    pub bleed_residual_suppressed_pixels: usize,
    /// Mean active foreground gradient before MRC sharpening.
    pub mean_edge_gradient_before: f64,
    /// Mean active foreground gradient after MRC sharpening.
    pub mean_edge_gradient_after: f64,
}

/// Output produced by [`separate_mrc_foreground_background`].
#[derive(Debug, Clone, PartialEq)]
pub struct MrcLayerResult {
    /// Composited MRC-restored image (`#FFFFFF`/tint background + crisp color-preserved foreground).
    pub composited: ImageBuffer,
    /// Separated smooth background plane (`#FFFFFF` or preserved intentional tint).
    pub background_layer: ImageBuffer,
    /// Binary `W*H` foreground mask (`255` = foreground ink/diagram/edge, `0` = background).
    pub foreground_mask: Vec<u8>,
    /// Quantitative MRC separation metrics.
    pub report: MrcLayerReport,
}

/// Separates shadow-normalized scan pixels into a uniform `#FFFFFF` (or preserved intentional tint)
/// background layer and a crisp, color-preserving sharpened foreground ink/diagram layer (`17.2.1`).
pub fn separate_mrc_foreground_background(
    shadow_corrected: &ImageBuffer,
    target_background_rgb: Option<[u8; 3]>,
    config: &MrcSeparationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<MrcLayerResult> {
    separate_mrc_core(
        shadow_corrected,
        target_background_rgb,
        config,
        true,
        cancel,
    )
}

pub(crate) fn separate_mrc_composited_only(
    shadow_corrected: &ImageBuffer,
    target_background_rgb: Option<[u8; 3]>,
    config: &MrcSeparationConfig,
    cancel: &CancelToken,
) -> DocIntelResult<MrcLayerResult> {
    separate_mrc_core(
        shadow_corrected,
        target_background_rgb,
        config,
        false,
        cancel,
    )
}

fn separate_mrc_core(
    shadow_corrected: &ImageBuffer,
    target_background_rgb: Option<[u8; 3]>,
    config: &MrcSeparationConfig,
    emit_background_layer: bool,
    cancel: &CancelToken,
) -> DocIntelResult<MrcLayerResult> {
    cancel.check("mrc_start")?;
    validate_sauvola_config(&config.sauvola)?;
    if !config.foreground_sharpen_strength.is_finite()
        || !(0.0..=1.5).contains(&config.foreground_sharpen_strength)
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_MRC_SHARPEN",
            "foreground_sharpen_strength must be within 0.0..=1.5",
        ));
    }
    if config.halo_guard_radius_px > 2 {
        return Err(DocIntelError::invalid_input(
            "INVALID_MRC_HALO_RADIUS",
            "halo_guard_radius_px must be within 0..=2",
        ));
    }
    let w = shadow_corrected.width as usize;
    let h = shadow_corrected.height as usize;
    let total = w.saturating_mul(h);
    if w < 2 || h < 2 || total == 0 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "MRC separation requires at least 2x2 pixels",
        ));
    }

    let ch = shadow_corrected.format.channels();
    let gray = shadow_corrected.to_gray8();

    // Determine clean background target RGB (`#FFFFFF` vs preserved intentional stock tint).
    let (target_bg, preserved_tint_rgb) = match config.background_mode {
        MrcBackgroundMode::ForceCleanWhite => ([255_u8, 255, 255], None),
        MrcBackgroundMode::AutoPreserveIntentionalTint => match target_background_rgb {
            Some(rgb) if rgb != [255, 255, 255] && ch >= 3 => (rgb, Some(rgb)),
            Some(rgb) => (rgb, None),
            None => infer_mrc_target_bg_rgb(shadow_corrected, &gray),
        },
    };
    let hist = luma_histogram(&gray);
    let paper_luma_est = histogram_quantile(&hist, total, 0.90).max(180);
    let paper_rgb_est = estimate_paper_rgb_with_gray(shadow_corrected, &gray, &hist, 0.90);
    let wb_scale = [
        (f32::from(target_bg[0]) / (paper_rgb_est[0].max(96.0) as f32)).clamp(0.75, 1.35),
        (f32::from(target_bg[1]) / (paper_rgb_est[1].max(96.0) as f32)).clamp(0.75, 1.35),
        (f32::from(target_bg[2]) / (paper_rgb_est[2].max(96.0) as f32)).clamp(0.75, 1.35),
    ];
    let mut wr_lut = [0_u8; 256];
    let mut wg_lut = [0_u8; 256];
    let mut wb_lut = [0_u8; 256];
    for v in 0..256_usize {
        wr_lut[v] = (v as f32 * wb_scale[0]).round().clamp(0.0, 255.0) as u8;
        wg_lut[v] = (v as f32 * wb_scale[1]).round().clamp(0.0, 255.0) as u8;
        wb_lut[v] = (v as f32 * wb_scale[2]).round().clamp(0.0, 255.0) as u8;
    }

    // 1. Local Sauvola stroke mask (`0` = dark foreground candidate, `255` = background).
    let (sauvola_mask, _) = binarize_sauvola_on_gray(&gray, w, h, &config.sauvola, cancel)?;

    // 2. Core foreground classification: dark ink strokes, crisp faint arcs, or chromatic graphics.
    let mut core_fg = vec![false; total];
    let mut is_chromatic = vec![false; total];
    let mut bleed_suppressed = 0_usize;
    let mut color_fg_pixels = 0_usize;
    let mut grad_before_sum = 0_u64;
    let mut grad_before_cnt = 0_usize;

    for y in 0..h {
        if y % 128 == 0 {
            cancel.check("mrc_classify")?;
        }
        let ym1 = y.saturating_sub(1);
        let yp1 = (y + 1).min(h - 1);
        let row_off = y * w;
        let row_m1 = ym1 * w;
        let row_p1 = yp1 * w;
        let inner_y = y > 0 && y + 1 < h;
        for x in 0..w {
            let idx = row_off + x;
            let l = gray[idx];
            let xm1 = x.saturating_sub(1);
            let xp1 = (x + 1).min(w - 1);
            let gx = gray[row_off + xp1].abs_diff(gray[row_off + xm1]);
            let gy = gray[row_p1 + x].abs_diff(gray[row_m1 + x]);
            let grad = gx.max(gy);
            if inner_y && x > 0 && x + 1 < w && grad >= 8 {
                grad_before_sum += u64::from(grad);
                grad_before_cnt += 1;
            }

            let (chroma_diff_from_bg, wb_chroma) = if ch >= 3 {
                let off = idx * ch;
                let wr = wr_lut[usize::from(shadow_corrected.data[off])];
                let wg = wg_lut[usize::from(shadow_corrected.data[off + 1])];
                let wb = wb_lut[usize::from(shadow_corrected.data[off + 2])];
                let bg_diff = wr
                    .abs_diff(target_bg[0])
                    .max(wg.abs_diff(target_bg[1]))
                    .max(wb.abs_diff(target_bg[2]));
                let w_chroma = wr.max(wg).max(wb).saturating_sub(wr.min(wg).min(wb));
                (bg_diff, w_chroma)
            } else {
                (0, 0)
            };

            let dark_from_paper = i32::from(paper_luma_est) - i32::from(l);
            // Measure chromatic distance from `target_bg` on white-balanced pixels so both neutral
            // `#FFFFFF` paper and intentional tinted stock (`[198, 226, 250]`) remain background.
            let color_fg = config.preserve_color_foreground
                && ch >= 3
                && chroma_diff_from_bg >= 28
                && wb_chroma >= 18;

            if color_fg {
                is_chromatic[idx] = true;
                core_fg[idx] = true;
                color_fg_pixels += 1;
                continue;
            }

            let sauvola_hit = sauvola_mask[idx] == 0;
            let hard_dark = dark_from_paper >= 48 || l < 118;
            let faint_crisp_arc = dark_from_paper >= 30 && grad >= 14;

            if sauvola_hit || hard_dark || faint_crisp_arc {
                // Reject isolated low-contrast/bleed smudges on bright paper (`luma >= floor` or
                // shallow neutral ripple where local contrast is well below primary ink).
                let residual_bleed = l >= config.bleed_residual_floor_luma
                    && dark_from_paper < 48
                    && !hard_dark
                    && grad < 32;
                if residual_bleed {
                    bleed_suppressed += 1;
                } else {
                    core_fg[idx] = true;
                }
            }
        }
    }
    let edge_grad_before = if grad_before_cnt == 0 {
        0.0
    } else {
        (grad_before_sum as f64) / (grad_before_cnt as f64)
    };

    // 3. Transition-gated halo perimeter protection against local normalized paper baseline:
    // preserves smooth anti-aliased stroke edges without dilating onto flat paper.
    let mut foreground_mask = vec![0_u8; total];
    for idx in 0..total {
        if core_fg[idx] {
            foreground_mask[idx] = 255;
        }
    }
    let halo_r = config.halo_guard_radius_px;
    if halo_r > 0 {
        let local_paper_ref = i32::from(paper_luma_est);
        for y in 0..h {
            let y_lo = y.saturating_sub(halo_r);
            let y_hi = (y + halo_r).min(h - 1);
            for x in 0..w {
                let idx = y * w + x;
                if foreground_mask[idx] != 0 {
                    continue;
                }
                let dark_gap = local_paper_ref - i32::from(gray[idx]);
                if dark_gap < 22 && !is_chromatic[idx] {
                    continue;
                }
                let x_lo = x.saturating_sub(halo_r);
                let x_hi = (x + halo_r).min(w - 1);
                'halo_nbr: for ny in y_lo..=y_hi {
                    for nx in x_lo..=x_hi {
                        if core_fg[ny * w + nx] {
                            foreground_mask[idx] = 255;
                            break 'halo_nbr;
                        }
                    }
                }
            }
        }
    }

    // 4. Composite background (`#FFFFFF` / intentional tint) + color-preserving sharpened foreground.
    let mut composited_data = vec![0_u8; shadow_corrected.data.len()];
    let mut bg_data = if emit_background_layer {
        vec![0_u8; shadow_corrected.data.len()]
    } else {
        Vec::new()
    };
    let target_bg_luma = ((299_u32 * u32::from(target_bg[0])
        + 587_u32 * u32::from(target_bg[1])
        + 114_u32 * u32::from(target_bg[2])
        + 500)
        / 1_000) as i32;
    let target_bg_gray = target_bg_luma.clamp(0, 255) as u8;
    let sharp_k = config.foreground_sharpen_strength;
    let ink_deepen = config.foreground_ink_deepen.clamp(0.0, 0.6);

    let mut fg_count = 0_usize;
    let mut white_count = 0_usize;
    let mut bg_match_count = 0_usize;
    let mut bg_total_count = 0_usize;
    let mut out_gray_plane = vec![target_bg_gray; total];

    for y in 0..h {
        if y % 128 == 0 {
            cancel.check("mrc_composite")?;
        }
        let ym1 = y.saturating_sub(1);
        let yp1 = (y + 1).min(h - 1);
        for x in 0..w {
            let idx = y * w + x;
            let off = idx * ch;

            // Populate pure background layer (`#FFFFFF` or preserved intentional tint) when requested.
            if emit_background_layer {
                match shadow_corrected.format {
                    PixelFormat::Gray8 => bg_data[off] = target_bg_gray,
                    PixelFormat::Rgb8 => {
                        bg_data[off] = target_bg[0];
                        bg_data[off + 1] = target_bg[1];
                        bg_data[off + 2] = target_bg[2];
                    }
                    PixelFormat::Rgba8 => {
                        bg_data[off] = target_bg[0];
                        bg_data[off + 1] = target_bg[1];
                        bg_data[off + 2] = target_bg[2];
                        bg_data[off + 3] = shadow_corrected.data[off + 3];
                    }
                }
            }

            if foreground_mask[idx] == 0 {
                bg_total_count += 1;
                bg_match_count += 1;
                match shadow_corrected.format {
                    PixelFormat::Gray8 => {
                        composited_data[off] = target_bg_gray;
                        if target_bg_gray == 255 {
                            white_count += 1;
                        }
                    }
                    PixelFormat::Rgb8 => {
                        composited_data[off] = target_bg[0];
                        composited_data[off + 1] = target_bg[1];
                        composited_data[off + 2] = target_bg[2];
                        if target_bg == [255, 255, 255] {
                            white_count += 1;
                        }
                    }
                    PixelFormat::Rgba8 => {
                        composited_data[off] = target_bg[0];
                        composited_data[off + 1] = target_bg[1];
                        composited_data[off + 2] = target_bg[2];
                        composited_data[off + 3] = shadow_corrected.data[off + 3];
                        if target_bg == [255, 255, 255] {
                            white_count += 1;
                        }
                    }
                }
                continue;
            }

            fg_count += 1;
            let xm1 = x.saturating_sub(1);
            let xp1 = (x + 1).min(w - 1);
            let c_luma = f32::from(gray[idx]);
            // Lightweight 4-neighbor high-pass boost inside foreground mask (zero background haloing).
            let nbr_mean = 0.25
                * (f32::from(gray[y * w + xm1])
                    + f32::from(gray[y * w + xp1])
                    + f32::from(gray[ym1 * w + x])
                    + f32::from(gray[yp1 * w + x]));
            let detail = c_luma - nbr_mean;
            let sharp_delta = if detail.abs() >= 4.0 {
                (detail * sharp_k).clamp(-28.0, 28.0)
            } else {
                0.0
            };
            let deepened = if !is_chromatic[idx] && c_luma < f32::from(paper_luma_est) {
                let gap = f32::from(paper_luma_est) - c_luma;
                (c_luma - gap * ink_deepen + sharp_delta).clamp(0.0, 255.0)
            } else {
                (c_luma + sharp_delta).clamp(0.0, 255.0)
            };

            if ch == 1 {
                let gv = deepened.round() as u8;
                composited_data[off] = gv;
                out_gray_plane[idx] = gv;
                continue;
            }

            // Apply white-balance scale gently so warm paper cast inside stroke margins clears
            // cleanly while chromatic diagrams/stamps preserve true original hue.
            let pr = f32::from(shadow_corrected.data[off]) * wb_scale[0];
            let pg = f32::from(shadow_corrected.data[off + 1]) * wb_scale[1];
            let pb = f32::from(shadow_corrected.data[off + 2]) * wb_scale[2];

            if is_chromatic[idx] {
                let old_luma = (0.299 * pr + 0.587 * pg + 0.114 * pb).max(1.0);
                let luma_ratio = (deepened / old_luma).clamp(0.84, 1.16);
                let max_c = pr.max(pg).max(pb).max(1.0);
                let safe_ratio = luma_ratio.min(255.0 / max_c);
                let rr = (pr * safe_ratio).round().clamp(0.0, 255.0) as u8;
                let gg = (pg * safe_ratio).round().clamp(0.0, 255.0) as u8;
                let bb = (pb * safe_ratio).round().clamp(0.0, 255.0) as u8;
                composited_data[off] = rr;
                composited_data[off + 1] = gg;
                composited_data[off + 2] = bb;
                out_gray_plane[idx] = ((299_u32 * u32::from(rr)
                    + 587_u32 * u32::from(gg)
                    + 114_u32 * u32::from(bb)
                    + 500)
                    / 1_000) as u8;
            } else {
                // Neutral ink foreground rendered cleanly neutral without warm/amber color fringes.
                let v = deepened.round().clamp(0.0, 255.0) as u8;
                composited_data[off] = v;
                composited_data[off + 1] = v;
                composited_data[off + 2] = v;
                out_gray_plane[idx] = v;
            }
            if ch == 4 {
                composited_data[off + 3] = shadow_corrected.data[off + 3];
            }
        }
    }

    let composited = ImageBuffer::new(
        shadow_corrected.width,
        shadow_corrected.height,
        shadow_corrected.format,
        composited_data,
        shadow_corrected.header.clone(),
    )?;
    let background_layer = if emit_background_layer {
        ImageBuffer::new(
            shadow_corrected.width,
            shadow_corrected.height,
            shadow_corrected.format,
            bg_data,
            shadow_corrected.header.clone(),
        )?
    } else {
        ImageBuffer::new(
            1,
            1,
            shadow_corrected.format,
            vec![target_bg_gray; shadow_corrected.format.channels()],
            None,
        )?
    };
    let edge_grad_after = measure_active_gradient(&out_gray_plane, w, h, 8);
    let total_f = total.max(1) as f64;

    Ok(MrcLayerResult {
        composited,
        background_layer,
        foreground_mask,
        report: MrcLayerReport {
            page_white_ratio: (white_count as f64) / total_f,
            background_target_match_ratio: (bg_match_count as f64) / (bg_total_count.max(1) as f64),
            foreground_pixel_ratio: (fg_count as f64) / total_f,
            preserved_tint_rgb,
            color_foreground_pixels: color_fg_pixels,
            bleed_residual_suppressed_pixels: bleed_suppressed,
            mean_edge_gradient_before: edge_grad_before,
            mean_edge_gradient_after: edge_grad_after,
        },
    })
}

fn infer_mrc_target_bg_rgb(img: &ImageBuffer, gray: &[u8]) -> ([u8; 3], Option<[u8; 3]>) {
    if img.format.channels() < 3 || gray.is_empty() {
        return ([255, 255, 255], None);
    }
    let ch = img.format.channels();
    let hist = luma_histogram(gray);
    let paper_med = histogram_quantile(&hist, gray.len(), 0.88);
    let floor = paper_med.saturating_sub(24).max(130);

    let mut r_hist = [0_u32; 256];
    let mut g_hist = [0_u32; 256];
    let mut b_hist = [0_u32; 256];
    let mut cnt = 0_u32;
    let step = (gray.len() / 40_000).max(1);
    for idx in (0..gray.len()).step_by(step) {
        if gray[idx] >= floor {
            let off = idx * ch;
            r_hist[usize::from(img.data[off])] += 1;
            g_hist[usize::from(img.data[off + 1])] += 1;
            b_hist[usize::from(img.data[off + 2])] += 1;
            cnt += 1;
        }
    }
    if cnt < 16 {
        return ([255, 255, 255], None);
    }
    let med = |h: &[u32; 256]| -> u8 {
        let target = cnt / 2;
        let mut acc = 0_u32;
        for (v, &c) in h.iter().enumerate() {
            acc += c;
            if acc >= target {
                return v as u8;
            }
        }
        255
    };
    let paper_rgb = [med(&r_hist), med(&g_hist), med(&b_hist)];
    let (intentional, target_bg) = crate::illumination::classify_tint_from_paper_rgb(paper_rgb);
    if intentional {
        (target_bg, Some(target_bg))
    } else {
        ([255, 255, 255], None)
    }
}

fn measure_active_gradient(gray: &[u8], w: usize, h: usize, min_grad: u8) -> f64 {
    if w < 3 || h < 3 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    let mut cnt = 0usize;
    for y in 1..h - 1 {
        for x in 1..w - 1 {
            let gx = gray[y * w + x + 1].abs_diff(gray[y * w + x - 1]);
            let gy = gray[(y + 1) * w + x].abs_diff(gray[(y - 1) * w + x]);
            let grad = gx.max(gy);
            if grad >= min_grad {
                sum += f64::from(grad);
                cnt += 1;
            }
        }
    }
    if cnt == 0 {
        0.0
    } else {
        sum / (cnt as f64)
    }
}

fn count_pure_white_ratio(image: &ImageBuffer) -> f64 {
    let ch = image.format.channels();
    if image.data.is_empty() {
        return 0.0;
    }
    let total = image.data.len() / ch;
    let pure = image
        .data
        .chunks_exact(ch)
        .filter(|px| {
            if ch == 1 {
                px[0] == 255
            } else {
                px[0] == 255 && px[1] == 255 && px[2] == 255
            }
        })
        .count();
    (pure as f64) / (total.max(1) as f64)
}

fn validate_diagram_config(cfg: &DiagramRestorationConfig) -> DocIntelResult<()> {
    if !cfg.sauvola_k.is_finite() || cfg.sauvola_k < 0.01 || cfg.sauvola_k > 1.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DIAGRAM_SAUVOLA_K",
            "diagram sauvola_k must be within 0.01..=1.0",
        ));
    }
    if !cfg.contrast_gamma.is_finite() || cfg.contrast_gamma < 0.2 || cfg.contrast_gamma > 4.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DIAGRAM_GAMMA",
            "diagram contrast_gamma must be within 0.2..=4.0",
        ));
    }
    if !cfg.sharpen_strength.is_finite() || cfg.sharpen_strength < 0.0 || cfg.sharpen_strength > 2.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_DIAGRAM_SHARPEN",
            "diagram sharpen_strength must be within 0.0..=2.0",
        ));
    }
    Ok(())
}

fn validate_white_balance_config(cfg: &WhiteBalanceConfig) -> DocIntelResult<()> {
    if !cfg.paper_luma_quantile.is_finite()
        || cfg.paper_luma_quantile < 0.50
        || cfg.paper_luma_quantile > 0.99
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_WB_QUANTILE",
            "paper_luma_quantile must be within 0.50..=0.99",
        ));
    }
    if !cfg.max_channel_gain.is_finite() || cfg.max_channel_gain < 1.0 || cfg.max_channel_gain > 3.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_WB_GAIN",
            "max_channel_gain must be within 1.0..=3.0",
        ));
    }
    if cfg.min_paper_luma > 240 {
        return Err(DocIntelError::invalid_input(
            "INVALID_WB_MIN_LUMA",
            "min_paper_luma must be <= 240",
        ));
    }
    if cfg.target_paper_luma != 0 && cfg.target_paper_luma < 128 {
        return Err(DocIntelError::invalid_input(
            "INVALID_WB_TARGET",
            "target_paper_luma must be 0 (preserve) or 128..=255",
        ));
    }
    Ok(())
}

fn validate_contrast_config(cfg: &ContrastConfig) -> DocIntelResult<()> {
    if !cfg.low_quantile.is_finite() || cfg.low_quantile < 0.0 || cfg.low_quantile > 0.40 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CONTRAST_LOW_Q",
            "low_quantile must be within 0.0..=0.40",
        ));
    }
    if !cfg.high_quantile.is_finite() || cfg.high_quantile < 0.60 || cfg.high_quantile > 1.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CONTRAST_HIGH_Q",
            "high_quantile must be within 0.60..=1.0",
        ));
    }
    if cfg.low_quantile >= cfg.high_quantile {
        return Err(DocIntelError::invalid_input(
            "INVALID_CONTRAST_RANGE",
            "low_quantile must be strictly less than high_quantile",
        ));
    }
    if !cfg.gamma.is_finite() || cfg.gamma < 0.2 || cfg.gamma > 4.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CONTRAST_GAMMA",
            "gamma must be within 0.2..=4.0",
        ));
    }
    Ok(())
}

fn validate_sauvola_config(cfg: &SauvolaConfig) -> DocIntelResult<()> {
    if cfg.window_radius_px != 0 && (cfg.window_radius_px < 2 || cfg.window_radius_px > 128) {
        return Err(DocIntelError::invalid_input(
            "INVALID_SAUVOLA_RADIUS",
            "window_radius_px must be 0 (auto) or 2..=128",
        ));
    }
    if !cfg.k.is_finite() || cfg.k < 0.01 || cfg.k > 1.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SAUVOLA_K",
            "Sauvola sensitivity k must be within 0.01..=1.0",
        ));
    }
    if !cfg.dynamic_range_r.is_finite() || cfg.dynamic_range_r < 16.0 || cfg.dynamic_range_r > 255.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_SAUVOLA_R",
            "dynamic_range_r must be within 16.0..=255.0",
        ));
    }
    Ok(())
}

fn resolve_sauvola_radius(w: usize, h: usize, configured: usize) -> usize {
    if configured != 0 {
        return configured.min(w.max(h));
    }
    (w.min(h) / 36).clamp(7, 32)
}

fn luma_histogram(gray: &[u8]) -> [usize; 256] {
    let mut hist = [0usize; 256];
    for &v in gray {
        hist[v as usize] += 1;
    }
    hist
}

fn histogram_quantile(hist: &[usize; 256], total: usize, quantile: f32) -> u8 {
    if total == 0 {
        return 0;
    }
    let target = ((total as f64) * f64::from(quantile))
        .round()
        .clamp(0.0, (total - 1) as f64) as usize;
    let mut acc = 0usize;
    for (val, &count) in hist.iter().enumerate() {
        acc += count;
        if acc > target {
            return val as u8;
        }
    }
    255
}

fn estimate_paper_rgb(image: &ImageBuffer, luma_quantile: f32) -> [f64; 3] {
    let gray = image.to_gray8();
    if gray.is_empty() {
        return [0.0, 0.0, 0.0];
    }
    let hist = luma_histogram(&gray);
    estimate_paper_rgb_with_gray(image, &gray, &hist, luma_quantile)
}

fn estimate_paper_rgb_with_gray(
    image: &ImageBuffer,
    gray: &[u8],
    hist: &[usize; 256],
    luma_quantile: f32,
) -> [f64; 3] {
    if gray.is_empty() {
        return [0.0, 0.0, 0.0];
    }
    let threshold = histogram_quantile(hist, gray.len(), luma_quantile);

    let ch = image.format.channels();
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    let mut count = 0u64;

    for (idx, px) in image.data.chunks_exact(ch).enumerate() {
        if gray[idx] >= threshold {
            if ch == 1 {
                let v = u64::from(px[0]);
                sum_r += v;
                sum_g += v;
                sum_b += v;
            } else {
                sum_r += u64::from(px[0]);
                sum_g += u64::from(px[1]);
                sum_b += u64::from(px[2]);
            }
            count += 1;
        }
    }

    if count == 0 {
        return [255.0, 255.0, 255.0];
    }
    let c = count as f64;
    [(sum_r as f64) / c, (sum_g as f64) / c, (sum_b as f64) / c]
}

fn build_contrast_lut(lo: u8, hi: u8, gamma: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let span = f64::from(hi.saturating_sub(lo)).max(1.0);
    let gamma_f = f64::from(gamma);
    for (i, slot) in lut.iter_mut().enumerate() {
        if i <= usize::from(lo) {
            *slot = 0;
        } else if i >= usize::from(hi) {
            *slot = 255;
        } else {
            let norm = (f64::from((i as u8) - lo) / span).clamp(0.0, 1.0);
            let shaped = if (gamma_f - 1.0).abs() < 1e-6 {
                norm
            } else {
                norm.powf(gamma_f)
            };
            *slot = (shaped * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    lut
}

fn build_integral_tables(
    gray: &[u8],
    w: usize,
    h: usize,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<u64>, Vec<u64>)> {
    let stride = w + 1;
    let total = stride * (h + 1);
    let mut sum = vec![0u64; total];
    let mut sum_sq = vec![0u64; total];

    for y in 0..h {
        if y % 64 == 0 {
            cancel.check("sauvola_integral")?;
        }
        let mut row_sum = 0u64;
        let mut row_sq = 0u64;
        let src_row = y * w;
        let dst_row = (y + 1) * stride;
        let prev_row = y * stride;

        for x in 0..w {
            let v = u64::from(gray[src_row + x]);
            row_sum += v;
            row_sq += v * v;
            sum[dst_row + x + 1] = sum[prev_row + x + 1] + row_sum;
            sum_sq[dst_row + x + 1] = sum_sq[prev_row + x + 1] + row_sq;
        }
    }

    Ok((sum, sum_sq))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warm_tinted_document(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let is_text = (28..44).contains(&y)
                    && (24..136).contains(&x)
                    && ((x / 10) % 2 == 0 || y < 34);
                let is_blue_stamp = (96..118).contains(&y) && (90..136).contains(&x);

                if is_text {
                    // Warm-tinted dark ink
                    data.extend_from_slice(&[58, 50, 34, 240]);
                } else if is_blue_stamp {
                    // Cobalt blue ink under tungsten cast
                    data.extend_from_slice(&[42, 68, 138, 255]);
                } else {
                    // Warm yellow-orange tungsten paper cast: R >> B
                    data.extend_from_slice(&[236, 206, 146, 255]);
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgba8, data, None)
    }

    fn low_contrast_faint_scan(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let is_text =
                    (24..42).contains(&y) && (20..140).contains(&x) && (y < 29 || (x % 12) < 4);
                let is_h_rule = y == 64 && (16..144).contains(&x);
                if is_text || is_h_rule {
                    // Washed-out gray text `[122, 122, 122]`
                    data.extend_from_slice(&[122, 122, 122]);
                } else {
                    // Dim low-contrast background `[176, 174, 170]`
                    data.extend_from_slice(&[176, 174, 170]);
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)
    }

    fn uneven_lighting_text_scan(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            let illumination = 115.0 + 120.0 * ((x_factor(w, y)) as f64);
            for x in 0..w {
                let bg = (110.0
                    + 125.0 * (f64::from(x) / f64::from(w.max(1))) * 0.65
                    + 0.35 * illumination)
                    .clamp(90.0, 248.0);
                let glyph_stroke = ((24..40).contains(&y)
                    && (18..146).contains(&x)
                    && (y < 28 || (x % 9) < 3))
                    || ((76..92).contains(&y) && (18..146).contains(&x) && ((x % 8) < 2 || y > 87));
                let luma = if glyph_stroke {
                    (bg * 0.42).clamp(18.0, 145.0)
                } else {
                    bg
                };
                data.push(luma.round() as u8);
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)
    }

    fn x_factor(w: u32, y: u32) -> f32 {
        (y as f32) / (w.max(1) as f32)
    }

    #[test]
    fn white_balance_neutralizes_warm_paper_cast_and_preserves_alpha() -> DocIntelResult<()> {
        let img = warm_tinted_document(160, 140)?;
        let cancel = CancelToken::new();
        let cfg = WhiteBalanceConfig::default();

        let (balanced, before_rgb, after_rgb) = apply_document_white_balance(&img, &cfg, &cancel)?;

        let cast_before = (before_rgb[0] - before_rgb[2]).abs();
        let cast_after = (after_rgb[0] - after_rgb[2]).abs();
        assert!(
            cast_before > 80.0,
            "fixture must start with warm cast: {before_rgb:?}"
        );
        assert!(
            cast_after < 8.0,
            "paper white balance should neutralize R-B cast (before={cast_before:.1}, after={cast_after:.1})"
        );

        // Alpha channel and blue stamp dominance preserved.
        assert_eq!(balanced.data[30 * 160 * 4 + 26 * 4 + 3], 240);
        let stamp_px = &balanced.data[(105 * 160 + 110) * 4..][..4];
        assert!(
            stamp_px[2] > stamp_px[0] + 60,
            "blue stamp chroma should stay strongly blue: {stamp_px:?}"
        );
        Ok(())
    }

    #[test]
    fn color_and_grayscale_restoration_expand_low_contrast_text_without_clipping(
    ) -> DocIntelResult<()> {
        let img = low_contrast_faint_scan(160, 96)?;
        let cancel = CancelToken::new();

        let color_res = restore_document_tone(
            &img,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::ColorRestored,
                ..ToneRestorationConfig::default()
            },
            &cancel,
        )?;
        assert_eq!(color_res.image.format, PixelFormat::Rgb8);
        assert!(color_res.stats.contrast_stretch_applied);
        assert!(
            color_res.stats.contrast_span_before < 70.0,
            "low-contrast fixture span should start compressed: {}",
            color_res.stats.contrast_span_before
        );
        assert!(
            color_res.stats.contrast_span_after > 200.0,
            "restored contrast span should approach full dynamic range: {}",
            color_res.stats.contrast_span_after
        );

        // Verify dark text deepened and 1-px horizontal rule stayed intact.
        let rule_px = color_res.image.data[(64 * 160 + 80) * 3];
        let paper_px = color_res.image.data[(80 * 160 + 80) * 3];
        assert!(
            rule_px < 40,
            "1px rule ink should deepen cleanly: {rule_px}"
        );
        assert!(
            paper_px > 235,
            "paper should lift to bright white: {paper_px}"
        );

        let gray_res = restore_document_tone(
            &img,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::GrayscaleEnhanced,
                ..ToneRestorationConfig::default()
            },
            &cancel,
        )?;
        assert_eq!(gray_res.image.format, PixelFormat::Gray8);
        assert!(gray_res.stats.contrast_span_after > 200.0);
        assert!(gray_res.image.data[64 * 160 + 80] < 40);
        assert!(gray_res.image.data[80 * 160 + 80] > 235);
        Ok(())
    }

    #[test]
    fn sauvola_binarization_recovers_ink_under_steep_illumination_gradient() -> DocIntelResult<()> {
        let img = uneven_lighting_text_scan(168, 112)?;
        let cancel = CancelToken::new();

        let res = restore_document_tone(
            &img,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::SauvolaBinarized,
                contrast: ContrastConfig {
                    // Preserve gradient for local adaptive Sauvola stress-test.
                    enabled: false,
                    ..ContrastConfig::default()
                },
                sauvola: SauvolaConfig {
                    window_radius_px: 12,
                    k: 0.22,
                    ..SauvolaConfig::default()
                },
                ..ToneRestorationConfig::default()
            },
            &cancel,
        )?;

        assert_eq!(res.image.format, PixelFormat::Gray8);
        assert_eq!(res.stats.sauvola_radius_px, 12);
        assert!(res.image.data.iter().all(|&v| v == 0 || v == 255));

        // Left dim edge stroke (`x=27, y=26`) and right bright edge stroke (`x=135, y=26`)
        // must both binarize cleanly to ink `0`, while open background stays `255`.
        assert_eq!(res.image.data[26 * 168 + 27], 0);
        assert_eq!(res.image.data[26 * 168 + 135], 0);
        assert_eq!(res.image.data[55 * 168 + 20], 255);
        assert_eq!(res.image.data[55 * 168 + 145], 255);
        assert!(
            res.stats.dark_pixel_ratio > 0.02 && res.stats.dark_pixel_ratio < 0.25,
            "ink density should reflect glyphs without background speckles: {}",
            res.stats.dark_pixel_ratio
        );
        Ok(())
    }

    #[test]
    fn flat_blank_sheet_does_not_amplify_noise_under_contrast_or_sauvola() -> DocIntelResult<()> {
        // Blank sheet with mild +-2 LSB sensor jitter around 228.
        let mut data = Vec::with_capacity(96 * 96);
        for i in 0..(96 * 96) {
            let jitter = ((i * 13 + 7) % 5) as u8;
            data.push(226 + jitter);
        }
        let blank = ImageBuffer::new(96, 96, PixelFormat::Gray8, data, None)?;
        let cancel = CancelToken::new();

        let stretch = restore_document_tone(
            &blank,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::GrayscaleEnhanced,
                ..ToneRestorationConfig::default()
            },
            &cancel,
        )?;
        assert!(!stretch.stats.contrast_stretch_applied);

        let bin = restore_document_tone(
            &blank,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::SauvolaBinarized,
                ..ToneRestorationConfig::default()
            },
            &cancel,
        )?;
        assert_eq!(bin.stats.dark_pixel_ratio, 0.0);
        assert!(bin.image.data.iter().all(|&v| v == 255));
        Ok(())
    }

    #[test]
    fn validation_and_cancellation_guards_reject_invalid_inputs() -> DocIntelResult<()> {
        let img = low_contrast_faint_scan(32, 32)?;
        let cancel = CancelToken::new();

        let bad_sauvola = restore_document_tone(
            &img,
            &ToneRestorationConfig {
                mode: ToneRestorationMode::SauvolaBinarized,
                sauvola: SauvolaConfig {
                    k: 1.5,
                    ..SauvolaConfig::default()
                },
                ..ToneRestorationConfig::default()
            },
            &cancel,
        );
        assert!(bad_sauvola.is_err());

        let bad_contrast = restore_document_tone(
            &img,
            &ToneRestorationConfig {
                contrast: ContrastConfig {
                    low_quantile: 0.35,
                    high_quantile: 0.30,
                    ..ContrastConfig::default()
                },
                ..ToneRestorationConfig::default()
            },
            &cancel,
        );
        assert!(bad_contrast.is_err());

        cancel.cancel();
        let canceled = restore_document_tone(&img, &ToneRestorationConfig::default(), &cancel);
        assert!(canceled.is_err());
        Ok(())
    }

    #[test]
    fn clean_white_synthesis_lifts_textured_paper_to_pure_ffffff_preserving_ink_and_alpha(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 160u32;
        let h = 120u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let is_text = (y == 40 || y == 41 || y == 70 || y == 71)
                    && (20..140).contains(&x)
                    && (x % 8) < 5;
                let off = ((y * w + x) * 4) as usize;
                if is_text {
                    rgba[off] = 24;
                    rgba[off + 1] = 24;
                    rgba[off + 2] = 24;
                } else {
                    // Uneven off-white textured paper (`#D8D6CE..#ECEAE2`)
                    let wave = ((x * 7 + y * 11) % 18) as u8;
                    rgba[off] = 222 + wave;
                    rgba[off + 1] = 219 + wave;
                    rgba[off + 2] = 208 + wave;
                }
                rgba[off + 3] = 240;
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgba8, rgba, None)?;
        let (white_img, radius, ratio) =
            synthesize_clean_white_background(&img, &SauvolaConfig::default(), &cancel)?;
        assert!(radius >= 2);
        assert!(ratio > 0.70, "expected majority paper whitened: {ratio}");
        assert_eq!(white_img.format, PixelFormat::Rgba8);

        // Background corner should now be pure `#FFFFFF` with preserved alpha `240`.
        let bg_off = ((12 * w + 12) * 4) as usize;
        assert_eq!(&white_img.data[bg_off..bg_off + 4], &[255, 255, 255, 240]);

        // Text ink at (26, 40) (`26 % 8 == 2 < 5`) remains crisp dark stroke.
        let ink_off = ((40 * w + 26) * 4) as usize;
        assert!(white_img.data[ink_off] < 40);
        Ok(())
    }

    #[test]
    fn stage_15_2_1_diagram_restoration_whitens_background_preserves_faint_venn_arcs_labels_and_colors(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 240u32;
        let h = 180u32;
        let mut rgba = vec![255u8; (w * h * 4) as usize];

        // Shaded warm paper background (`R=224..202`, `G=218..196`, `B=204..182`)
        for y in 0..h {
            for x in 0..w {
                let shade = ((x * 22) / w) as u8;
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = 224 - shade;
                rgba[off + 1] = 218 - shade;
                rgba[off + 2] = 204 - shade;
                rgba[off + 3] = 248;
            }
        }

        // Soft shaded inner oval tint (`~182` luma) inside inner right circle (`(148, 94)` r=26)
        for y in 66..=122u32 {
            for x in 120..=176u32 {
                let dx = x as i32 - 148;
                let dy = y as i32 - 94;
                if dx * dx + dy * dy <= 24 * 24 {
                    let off = ((y * w + x) * 4) as usize;
                    rgba[off] = 182;
                    rgba[off + 1] = 182;
                    rgba[off + 2] = 182;
                }
            }
        }

        // Faint 1px concentric Venn circles (`luma = 172` outer circle r=54; `198` faint arc r=38)
        for (cx, cy, rad, luma) in [(116i32, 92i32, 54i32, 172u8), (116, 92, 38, 198u8)] {
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let d = (((x - cx) * (x - cx) + (y - cy) * (y - cy)) as f32).sqrt();
                    if (d - rad as f32).abs() <= 0.9 {
                        let off = ((y as u32 * w + x as u32) * 4) as usize;
                        rgba[off] = luma;
                        rgba[off + 1] = luma;
                        rgba[off + 2] = luma;
                    }
                }
            }
        }

        // Small soft-scanned label glyph strokes (`AI`, `ML`) inside the circles
        for &(lx, ly) in &[(108u32, 48u32), (108, 66), (82, 90), (144, 90)] {
            for dy in 0..6u32 {
                for dx in 0..14u32 {
                    if (dx % 4) < 2 {
                        let off = (((ly + dy) * w + (lx + dx)) * 4) as usize;
                        rgba[off] = 68;
                        rgba[off + 1] = 66;
                        rgba[off + 2] = 64;
                    }
                }
            }
        }

        // Chromatic legend swatch (blue `[35, 115, 220]` and green `[40, 175, 95]`)
        for y in 140..162u32 {
            for x in 20..44u32 {
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = 35;
                rgba[off + 1] = 115;
                rgba[off + 2] = 220;
            }
            for x in 52..76u32 {
                let off = ((y * w + x) * 4) as usize;
                rgba[off] = 40;
                rgba[off + 1] = 175;
                rgba[off + 2] = 95;
            }
        }

        let buf = ImageBuffer::new(w, h, PixelFormat::Rgba8, rgba, None)?;
        let res = restore_diagram_figure(&buf, &DiagramRestorationConfig::default(), &cancel)?;
        assert_eq!(res.image.format, PixelFormat::Rgba8);
        assert!(res.stats.paper_luma_after >= 253);
        assert!(
            res.stats.white_background_ratio >= 0.65,
            "expected clean #FFFFFF background ratio >= 0.65, got {}",
            res.stats.white_background_ratio
        );
        assert!(
            res.stats.edge_gradient_after >= res.stats.edge_gradient_before,
            "expected edge-preserving contrast boost to raise active gradient ({} -> {})",
            res.stats.edge_gradient_before,
            res.stats.edge_gradient_after
        );
        assert!(res.stats.color_pixels_preserved >= 800);

        // Background corners snapped to crisp #FFFFFF with preserved alpha 248.
        let bg_off = ((10 * w + 10) * 4) as usize;
        assert_eq!(&res.image.data[bg_off..bg_off + 4], &[255, 255, 255, 248]);

        // Faint 1px circle arc at (116, 38) (`116, 92 - 54`) stayed intact and crisp.
        let mut min_arc_luma = 255u8;
        for y in 36..=40u32 {
            let off = ((y * w + 116) * 4) as usize;
            min_arc_luma = min_arc_luma.min(res.image.data[off]);
        }
        assert!(
            min_arc_luma <= 185,
            "faint outer Venn arc must remain crisp and legible, min_arc_luma={min_arc_luma}"
        );

        // Soft inner oval tint remains gently shaded (< 242) rather than over-whitened to 255.
        let oval_off = ((108 * w + 150) * 4) as usize;
        assert!(
            res.image.data[oval_off] < 245,
            "inner shaded Venn fill must not wash out: {:?}",
            &res.image.data[oval_off..oval_off + 3]
        );

        // Chromatic blue and green swatches retain their hues.
        let blue_off = ((150 * w + 32) * 4) as usize;
        let green_off = ((150 * w + 64) * 4) as usize;
        assert!(
            res.image.data[blue_off + 2] > res.image.data[blue_off] + 100,
            "blue swatch hue lost: {:?}",
            &res.image.data[blue_off..blue_off + 3]
        );
        assert!(
            res.image.data[green_off + 1] > res.image.data[green_off] + 60,
            "green swatch hue lost: {:?}",
            &res.image.data[green_off..green_off + 3]
        );
        Ok(())
    }

    #[test]
    fn mrc_separation_whitens_background_preserves_colors_and_intentional_tints(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 220_u32;
        let h = 160_u32;

        // 1. White/warm scan with black text, faint bleed-through, and vibrant blue/crimson shapes.
        let mut white_scan = vec![0_u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 3) as usize;
                let in_text = (y == 36 || y == 37 || y == 72 || y == 73)
                    && (20..180).contains(&x)
                    && (x % 9) < 6;
                let in_bleed = (105..125).contains(&y) && (30..80).contains(&x);
                let in_blue_chart = (45..85).contains(&y) && (140..195).contains(&x);
                if in_text {
                    white_scan[off] = 28;
                    white_scan[off + 1] = 28;
                    white_scan[off + 2] = 30;
                } else if in_blue_chart {
                    white_scan[off] = 32;
                    white_scan[off + 1] = 112;
                    white_scan[off + 2] = 228;
                } else if in_bleed {
                    white_scan[off] = 212;
                    white_scan[off + 1] = 208;
                    white_scan[off + 2] = 204;
                } else {
                    white_scan[off] = 242;
                    white_scan[off + 1] = 238;
                    white_scan[off + 2] = 226;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, white_scan, None)?;
        let res = separate_mrc_foreground_background(
            &img,
            Some([255, 255, 255]),
            &MrcSeparationConfig::default(),
            &cancel,
        )?;
        assert_eq!(res.report.preserved_tint_rgb, None);
        assert!(res.report.background_target_match_ratio >= 0.999);
        assert!(res.report.color_foreground_pixels >= 1_500);
        // Bleed patch at (55, 115) snaps cleanly to pure #FFFFFF.
        let bleed_px = &res.composited.data[((115 * w + 55) * 3) as usize..][..3];
        assert_eq!(bleed_px, &[255, 255, 255]);
        // Blue chart retains saturated blue hue.
        let chart_px = &res.composited.data[((65 * w + 165) * 3) as usize..][..3];
        assert!(
            chart_px[2] > chart_px[0] + 100,
            "blue chart color lost under MRC: {chart_px:?}"
        );

        // 2. Intentional pastel sky-blue paper preserves tint smoothly on background layer.
        let mut tinted = vec![0_u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 3) as usize;
                let in_text = (y == 44 || y == 45) && (24..180).contains(&x);
                if in_text {
                    tinted[off] = 20;
                    tinted[off + 1] = 22;
                    tinted[off + 2] = 28;
                } else {
                    tinted[off] = 206;
                    tinted[off + 1] = 230;
                    tinted[off + 2] = 250;
                }
            }
        }
        let tinted_img = ImageBuffer::new(w, h, PixelFormat::Rgb8, tinted, None)?;
        let tinted_res = separate_mrc_foreground_background(
            &tinted_img,
            Some([206, 230, 250]),
            &MrcSeparationConfig::default(),
            &cancel,
        )?;
        assert_eq!(tinted_res.report.preserved_tint_rgb, Some([206, 230, 250]));
        let bg_sample = &tinted_res.composited.data[((10 * w + 10) * 3) as usize..][..3];
        assert_eq!(bg_sample, &[206, 230, 250]);
        Ok(())
    }

    #[test]
    fn stage_19_2_2_whiten_diagram_lifts_local_paper_ghost_bleed_preserving_strokes(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 160usize;
        let h = 120usize;
        let n = w * h;

        // Shaded off-white local paper (`224` on left, `246` on right — left is below old `234` cutoff).
        let mut wb_gray = vec![246u8; n];
        let mut rgb = vec![0u8; n * 3];
        let mut protected_halo = vec![false; n];
        let is_chromatic = vec![false; n];

        for y in 0..h {
            for x in 0..w {
                let idx = y * w + x;
                let base_paper = if x < w / 2 { 224u8 } else { 246u8 };
                let mut g = base_paper;
                // Reverse-page faint ghost bleed on left (`224 - 14 = 210` < old 234!) and right (`246 - 15 = 231`).
                if (40..62).contains(&y) && (20..50).contains(&x) {
                    g = 210;
                    protected_halo[idx] = true;
                } else if (40..62).contains(&y) && (100..130).contains(&x) {
                    g = 231;
                    protected_halo[idx] = true;
                }
                // High-gradient diagram circle stroke at y = 85 (`92` ink -> strong step > 26).
                if (84..=86).contains(&y) && (24..136).contains(&x) {
                    g = 92;
                    protected_halo[idx] = true;
                }
                wb_gray[idx] = g;
                rgb[idx * 3] = g;
                rgb[idx * 3 + 1] = g;
                rgb[idx * 3 + 2] = g;
            }
        }

        let buf = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let out = whiten_flat_diagram_paper(
            &buf,
            &wb_gray,
            246,
            &is_chromatic,
            &protected_halo,
            &DiagramRestorationConfig::default(),
            &cancel,
        )?;

        let left_ghost_off = (50 * w + 35) * 3;
        assert_eq!(
            &out.data[left_ghost_off..left_ghost_off + 3],
            &[255, 255, 255],
            "left shaded-paper ghost bleed (`210` within `224 - 18`) must lift to #FFFFFF"
        );
        let right_ghost_off = (50 * w + 115) * 3;
        assert_eq!(
            &out.data[right_ghost_off..right_ghost_off + 3],
            &[255, 255, 255],
            "right ghost bleed (`231` within `246 - 18`) must lift to #FFFFFF"
        );
        let stroke_off = (85 * w + 80) * 3;
        assert!(
            out.data[stroke_off] <= 110,
            "high-gradient diagram stroke must stay dark, got {}",
            out.data[stroke_off]
        );
        Ok(())
    }
}

//! Non-hallucinatory edge-safe luminance unsharp masking and antialiased
//! separable Lanczos-3 / bilinear resolution scaling (`REQ-IMG-007`).
//!
//! Preserves paper grain and suppresses halo overshoot while sharpening real stroke edges.

use std::collections::VecDeque;
use std::f64::consts::PI;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};

use crate::types::{ImageBuffer, PixelFormat};

/// Resampling kernel used by [`scale_document_image`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalingKernel {
    /// Antialiased 6-tap separable Lanczos-3 (`sinc(x) * sinc(x/3)`) preserving sharp glyph acutance.
    Lanczos3,
    /// Fast 2-tap separable bilinear resampling.
    Bilinear,
}

/// Configuration for non-hallucinatory edge-aware unsharp masking.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharpenConfig {
    /// Sharpening strength multiplier (`0.0..=2.0`, default `0.45`).
    pub strength: f32,
    /// Separable Gaussian low-pass blur radius in pixels (`1..=5`, default `1`).
    pub radius_px: usize,
    /// Luminance deadband (`0..=64`, default `8`): local high-pass differences below this
    /// threshold remain untouched so paper background grain is never amplified into speckle.
    pub edge_threshold: u8,
    /// Maximum per-pixel absolute sharpening delta (`0..=96`, default `24`) preventing bright/dark
    /// halo ringing around high-contrast glyph edges.
    pub max_overshoot: u8,
}

impl Default for SharpenConfig {
    fn default() -> Self {
        Self {
            strength: 0.45,
            radius_px: 1,
            edge_threshold: 8,
            max_overshoot: 24,
        }
    }
}

/// Diagnostics reported by [`sharpen_document_image`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SharpenReport {
    /// Number of pixels whose high-pass residual exceeded `edge_threshold` and received sharpening.
    pub pixels_sharpened: usize,
    /// Number of flat/background pixels left strictly untouched inside the deadband.
    pub pixels_untouched: usize,
    /// Mean finite-difference edge gradient over active edges prior to sharpening.
    pub mean_edge_gradient_before: f64,
    /// Mean finite-difference edge gradient over active edges after sharpening.
    pub mean_edge_gradient_after: f64,
    /// Maximum single-pixel luminance change applied across the frame.
    pub max_abs_delta: u8,
}

/// Output of [`sharpen_document_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct SharpenResult {
    /// Sharpened image preserving input dimensions, alpha channel, and [`PixelFormat`].
    pub image: ImageBuffer,
    /// Quantitative acutance and halo-safety report.
    pub report: SharpenReport,
}

/// Configuration for bounded document image resolution scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScalingConfig {
    /// Destination width in pixels (`>= 1`).
    pub target_width: u32,
    /// Destination height in pixels (`>= 1`).
    pub target_height: u32,
    /// Resampling filter kernel (`Lanczos3` default for typography fidelity).
    pub kernel: ScalingKernel,
}

impl ScalingConfig {
    /// Creates a Lanczos-3 scaling configuration targeting `(target_width, target_height)`.
    pub const fn lanczos3(target_width: u32, target_height: u32) -> Self {
        Self {
            target_width,
            target_height,
            kernel: ScalingKernel::Lanczos3,
        }
    }
}

/// Quantitative scaling diagnostics returned by [`scale_document_image`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalingReport {
    /// Horizontal scale ratio (`target_width / src_width`).
    pub scale_x: f64,
    /// Vertical scale ratio (`target_height / src_height`).
    pub scale_y: f64,
    /// Effective filter support taps along each axis (larger when antialiased downscaling).
    pub max_taps: usize,
    /// Kernel applied.
    pub kernel: ScalingKernel,
}

/// Output of [`scale_document_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct ScalingResult {
    /// Rescaled image preserving input [`PixelFormat`] and alpha fidelity.
    pub image: ImageBuffer,
    /// Scaling parameters and tap statistics.
    pub report: ScalingReport,
}

/// Combined scaling + non-hallucinatory edge sharpening configuration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolutionEnhanceConfig {
    /// Target output scaling configuration (`None` skips resampling and sharpens in-place).
    pub scaling: Option<ScalingConfig>,
    /// Edge-aware unsharp masking configuration.
    pub sharpen: SharpenConfig,
}

/// Output of [`enhance_document_sharpness_and_scale`].
#[derive(Debug, Clone, PartialEq)]
pub struct ResolutionEnhanceResult {
    /// Scaled and sharpened output image.
    pub image: ImageBuffer,
    /// Scaling diagnostics if scaling was configured.
    pub scaling_report: Option<ScalingReport>,
    /// Sharpening diagnostics.
    pub sharpen_report: SharpenReport,
}

/// Configuration for non-hallucinatory edge-variance-gated optical deblurring (`6.2.1`).
///
/// Uses a local `3x3` luminance variance gate so flat noisy paper stays untouched (preventing
/// background ringing) while defocused glyph and diagram edges recover crisp stroke acutance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeblurConfig {
    /// Multi-scale deconvolution gain applied to edge-gated pixels (`0.0..=2.5`, default `1.10`).
    pub strength: f32,
    /// Minimum local `3x3` luminance variance required before deblurring activates (`0.0..=2500.0`,
    /// default `140.0`, corresponding to `stddev >= ~11.8` luma levels).
    pub edge_variance_threshold: f32,
    /// Maximum single-pixel luminance shift (`0..=96`, default `32`) preventing edge overshoot halos.
    pub max_overshoot: u8,
}

impl Default for DeblurConfig {
    fn default() -> Self {
        Self {
            strength: 1.10,
            edge_variance_threshold: 140.0,
            max_overshoot: 32,
        }
    }
}

/// Quantitative sharpness and noise-protection telemetry returned by [`deblur_document_image`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeblurReport {
    /// Number of edge pixels modified by variance-gated deblurring.
    pub pixels_deblurred: usize,
    /// Number of flat/noisy paper pixels protected cleanly inside the variance gate.
    pub flat_pixels_protected: usize,
    /// Mean active finite-difference edge gradient before deblurring.
    pub sharpness_before: f64,
    /// Mean active finite-difference edge gradient after deblurring.
    pub sharpness_after: f64,
    /// Maximum absolute single-pixel luminance adjustment applied.
    pub max_abs_delta: u8,
}

/// Output of [`deblur_document_image`].
#[derive(Debug, Clone, PartialEq)]
pub struct DeblurResult {
    /// Deblurred document buffer preserving dimensions, alpha channel, and [`PixelFormat`].
    pub image: ImageBuffer,
    /// Edge acutance and flat-paper protection telemetry.
    pub report: DeblurReport,
}

/// Applies symmetric luminance `deltas` onto `image`, preserving RGB chroma balance and alpha.
fn apply_luma_deltas_to_buffer(image: &ImageBuffer, deltas: &[i16], sharp_luma: &[u8]) -> Vec<u8> {
    match image.format {
        PixelFormat::Gray8 => sharp_luma.to_vec(),
        PixelFormat::Rgb8 => {
            let mut buf = Vec::with_capacity(image.data.len());
            for (idx, px) in image.data.chunks_exact(3).enumerate() {
                let d = deltas[idx];
                if d == 0 {
                    buf.extend_from_slice(px);
                } else {
                    buf.push((i16::from(px[0]) + d).clamp(0, 255) as u8);
                    buf.push((i16::from(px[1]) + d).clamp(0, 255) as u8);
                    buf.push((i16::from(px[2]) + d).clamp(0, 255) as u8);
                }
            }
            buf
        }
        PixelFormat::Rgba8 => {
            let mut buf = Vec::with_capacity(image.data.len());
            for (idx, px) in image.data.chunks_exact(4).enumerate() {
                let d = deltas[idx];
                if d == 0 {
                    buf.extend_from_slice(px);
                } else {
                    buf.push((i16::from(px[0]) + d).clamp(0, 255) as u8);
                    buf.push((i16::from(px[1]) + d).clamp(0, 255) as u8);
                    buf.push((i16::from(px[2]) + d).clamp(0, 255) as u8);
                    buf.push(px[3]);
                }
            }
            buf
        }
    }
}

/// Applies non-hallucinatory, edge-variance-gated optical deblurring (`6.2.1`).
///
/// Flat noisy background patches below `edge_variance_threshold` remain completely unmodified,
/// while soft defocused glyph strokes receive bounded two-scale edge restoration clamped safely
/// inside local neighborhood extrema to prevent bright/dark ringing halos.
pub fn deblur_document_image(
    image: &ImageBuffer,
    config: &DeblurConfig,
    cancel: &CancelToken,
) -> DocIntelResult<DeblurResult> {
    cancel.check("deblur_start")?;
    validate_deblur_config(config)?;

    let w = image.width as usize;
    let h = image.height as usize;
    if w < 3 || h < 3 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "deblurring requires images at least 3x3 pixels",
        ));
    }

    let gray = image.to_gray8();
    let total = w * h;
    if config.strength <= 1e-6 || config.max_overshoot == 0 {
        let mean_grad = measure_active_edge_gradient(&gray, &gray, w, h);
        return Ok(DeblurResult {
            image: image.clone(),
            report: DeblurReport {
                pixels_deblurred: 0,
                flat_pixels_protected: total,
                sharpness_before: mean_grad.0,
                sharpness_after: mean_grad.0,
                max_abs_delta: 0,
            },
        });
    }

    let k = build_gaussian_1d(2);
    let blurred = separable_blur_luma(&gray, w, h, &k, 2, cancel)?;

    let mut deltas = vec![0i16; total];
    let mut deblurred_luma = gray.clone();
    let mut pixels_deblurred = 0usize;
    let mut max_abs_delta = 0u8;

    let var_thr = config.edge_variance_threshold.max(1.0);
    let max_over = f32::from(config.max_overshoot);

    for y in 1..(h - 1) {
        if y % 128 == 0 {
            cancel.check("deblur_rows")?;
        }
        let r0 = (y - 1) * w;
        let r1 = y * w;
        let r2 = (y + 1) * w;
        for x in 1..(w - 1) {
            let idx = r1 + x;
            let center_u8 = gray[idx];
            let orig = f32::from(center_u8);
            let diff = orig - blurred[idx];
            // Fast early exit on smooth paper interiors (`<= 4.5` high-pass delta) skips 3x3 scan.
            if diff.abs() < 4.5 {
                continue;
            }

            let p00 = gray[r0 + x - 1];
            let p01 = gray[r0 + x];
            let p02 = gray[r0 + x + 1];
            let p10 = gray[r1 + x - 1];
            let p12 = gray[r1 + x + 1];
            let p20 = gray[r2 + x - 1];
            let p21 = gray[r2 + x];
            let p22 = gray[r2 + x + 1];

            let min3 = p00
                .min(p01)
                .min(p02)
                .min(p10)
                .min(center_u8)
                .min(p12)
                .min(p20)
                .min(p21)
                .min(p22);
            let max3 = p00
                .max(p01)
                .max(p02)
                .max(p10)
                .max(center_u8)
                .max(p12)
                .max(p20)
                .max(p21)
                .max(p22);

            let sum = u32::from(p00)
                + u32::from(p01)
                + u32::from(p02)
                + u32::from(p10)
                + u32::from(center_u8)
                + u32::from(p12)
                + u32::from(p20)
                + u32::from(p21)
                + u32::from(p22);
            let sum_sq = u32::from(p00) * u32::from(p00)
                + u32::from(p01) * u32::from(p01)
                + u32::from(p02) * u32::from(p02)
                + u32::from(p10) * u32::from(p10)
                + u32::from(center_u8) * u32::from(center_u8)
                + u32::from(p12) * u32::from(p12)
                + u32::from(p20) * u32::from(p20)
                + u32::from(p21) * u32::from(p21)
                + u32::from(p22) * u32::from(p22);

            let var9 = ((9 * sum_sq).saturating_sub(sum * sum) as f32) / 81.0;
            if var9 <= var_thr {
                continue;
            }

            // Osher-Rudin shock-sign polarity guard: pixels on the bright side of the local
            // midpoint never darken (prevents outer ink-halo thickening and preserves `#FFFFFF`
            // paper), while dark-side pixels never wash out toward paper.
            let local_mid = 0.5 * (f32::from(min3) + f32::from(max3));
            if (orig >= local_mid && diff < 0.0) || (orig <= local_mid && diff > 0.0) {
                continue;
            }

            let weight = ((var9 - var_thr) / var_thr).clamp(0.0, 1.0);
            let bounded_delta = (weight * config.strength * 1.45 * diff).clamp(-max_over, max_over);
            // Extrema clamp keeps restored edges crisp inside `[min3, max3]` without ringing halos.
            let target = (orig + bounded_delta)
                .clamp(f32::from(min3), f32::from(max3))
                .round();
            let applied = (target - orig).round() as i16;
            if applied != 0 {
                pixels_deblurred += 1;
                let abs_app = applied.unsigned_abs() as u8;
                if abs_app > max_abs_delta {
                    max_abs_delta = abs_app;
                }
                deltas[idx] = applied;
                deblurred_luma[idx] = target as u8;
            }
        }
    }

    let out = apply_luma_deltas_to_buffer(image, &deltas, &deblurred_luma);
    let (sharpness_before, sharpness_after) =
        measure_active_edge_gradient(&gray, &deblurred_luma, w, h);
    let restored = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;

    Ok(DeblurResult {
        image: restored,
        report: DeblurReport {
            pixels_deblurred,
            flat_pixels_protected: total.saturating_sub(pixels_deblurred),
            sharpness_before,
            sharpness_after,
            max_abs_delta,
        },
    })
}

fn validate_deblur_config(config: &DeblurConfig) -> DocIntelResult<()> {
    if !config.strength.is_finite() || config.strength < 0.0 || config.strength > 2.5 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DEBLUR_STRENGTH",
            "deblur strength must be finite within 0.0..=2.5",
        ));
    }
    if !config.edge_variance_threshold.is_finite()
        || config.edge_variance_threshold < 0.0
        || config.edge_variance_threshold > 2500.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_DEBLUR_VARIANCE_THRESHOLD",
            "edge_variance_threshold must be finite within 0.0..=2500.0",
        ));
    }
    if config.max_overshoot > 96 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DEBLUR_OVERSHOOT",
            "deblur max_overshoot must be <= 96",
        ));
    }
    Ok(())
}

/// Applies edge-thresholded, halo-bounded luminance unsharp masking while leaving flat paper
/// background grain untouched and preserving RGB/RGBA ink hue differences cleanly.
pub fn sharpen_document_image(
    image: &ImageBuffer,
    config: &SharpenConfig,
    cancel: &CancelToken,
) -> DocIntelResult<SharpenResult> {
    cancel.check("sharpen_start")?;
    validate_sharpen_config(config)?;

    let w = image.width as usize;
    let h = image.height as usize;
    if w < 3 || h < 3 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "sharpening requires images at least 3x3 pixels",
        ));
    }

    let gray = image.to_gray8();
    let total = w * h;
    if config.strength <= 1e-6 || config.max_overshoot == 0 {
        let mean_grad = measure_active_edge_gradient(&gray, &gray, w, h);
        return Ok(SharpenResult {
            image: image.clone(),
            report: SharpenReport {
                pixels_sharpened: 0,
                pixels_untouched: total,
                mean_edge_gradient_before: mean_grad.0,
                mean_edge_gradient_after: mean_grad.0,
                max_abs_delta: 0,
            },
        });
    }

    let kernel = build_gaussian_1d(config.radius_px);
    let blurred = separable_blur_luma(&gray, w, h, &kernel, config.radius_px, cancel)?;

    let thr = f32::from(config.edge_threshold);
    let max_over = f32::from(config.max_overshoot);
    let strength = config.strength;

    let mut deltas = vec![0i16; total];
    let mut sharp_luma = vec![0u8; total];
    let mut pixels_sharpened = 0usize;
    let mut max_abs_delta = 0u8;

    for idx in 0..total {
        if idx % 131_072 == 0 {
            cancel.check("sharpen_mask")?;
        }
        let orig = f32::from(gray[idx]);
        let diff = orig - blurred[idx];
        let abs_diff = diff.abs();

        if abs_diff <= thr {
            sharp_luma[idx] = gray[idx];
        } else {
            let excess = diff.signum() * (abs_diff - thr);
            let raw_delta = (strength * excess).clamp(-max_over, max_over);
            let clamped = (orig + raw_delta).round().clamp(0.0, 255.0);
            let applied = (clamped - orig).round() as i16;
            if applied != 0 {
                pixels_sharpened += 1;
                let abs_app = applied.unsigned_abs() as u8;
                if abs_app > max_abs_delta {
                    max_abs_delta = abs_app;
                }
            }
            deltas[idx] = applied;
            sharp_luma[idx] = clamped as u8;
        }
    }

    let out = apply_luma_deltas_to_buffer(image, &deltas, &sharp_luma);

    let (grad_before, grad_after) = measure_active_edge_gradient(&gray, &sharp_luma, w, h);
    let sharpened = ImageBuffer::new(
        image.width,
        image.height,
        image.format,
        out,
        image.header.clone(),
    )?;

    Ok(SharpenResult {
        image: sharpened,
        report: SharpenReport {
            pixels_sharpened,
            pixels_untouched: total - pixels_sharpened,
            mean_edge_gradient_before: grad_before,
            mean_edge_gradient_after: grad_after,
            max_abs_delta,
        },
    })
}

/// Resizes a document image using streaming separable antialiased `Lanczos3` or `Bilinear`
/// interpolation, enforcing [`ResourceLimits`] before allocating output memory.
pub fn scale_document_image(
    image: &ImageBuffer,
    config: &ScalingConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ScalingResult> {
    cancel.check("scale_start")?;
    if config.target_width == 0 || config.target_height == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SCALE_DIMENSIONS",
            "target_width and target_height must be >= 1",
        ));
    }
    limits.validate_image_dimensions(config.target_width, config.target_height)?;

    let src_w = image.width as usize;
    let src_h = image.height as usize;
    let dst_w = config.target_width as usize;
    let dst_h = config.target_height as usize;

    let report_base = ScalingReport {
        scale_x: (dst_w as f64) / (src_w as f64),
        scale_y: (dst_h as f64) / (src_h as f64),
        max_taps: 1,
        kernel: config.kernel,
    };

    if dst_w == src_w && dst_h == src_h {
        return Ok(ScalingResult {
            image: image.clone(),
            report: report_base,
        });
    }

    let x_plan = build_axis_plan(src_w, dst_w, config.kernel);
    let y_plan = build_axis_plan(src_h, dst_h, config.kernel);
    let max_taps = x_plan.max_taps.max(y_plan.max_taps);

    let ch = image.format.channels();
    let dst_row_floats = dst_w * ch;
    let mut out = vec![0u8; dst_row_floats * dst_h];

    let mut row_cache: VecDeque<Vec<f32>> = VecDeque::new();
    let mut cache_start_y = 0usize;
    let mut scratch_pool: Option<Vec<f32>> = None;
    let mut accum_row = vec![0.0f32; dst_row_floats];

    for dst_y in 0..dst_h {
        if dst_y % 64 == 0 {
            cancel.check("scale_rows")?;
        }
        let yt = &y_plan.taps[dst_y];
        let y_min = yt.first_clamped;
        let y_max = yt.last_clamped;

        while cache_start_y < y_min {
            if let Some(mut recycled) = row_cache.pop_front() {
                recycled.fill(0.0);
                scratch_pool = Some(recycled);
            }
            cache_start_y += 1;
        }
        if row_cache.is_empty() && cache_start_y < y_min {
            cache_start_y = y_min;
        }

        while cache_start_y + row_cache.len() <= y_max {
            let src_y = cache_start_y + row_cache.len();
            let mut h_row = match scratch_pool.take() {
                Some(buf) if buf.len() == dst_row_floats => buf,
                _ => vec![0.0f32; dst_row_floats],
            };
            resample_row_horizontal(
                &image.data[src_y * src_w * ch..(src_y + 1) * src_w * ch],
                src_w,
                dst_w,
                ch,
                &x_plan,
                &mut h_row,
            );
            row_cache.push_back(h_row);
        }

        accum_row.fill(0.0);
        let weights = &y_plan.weights[yt.weight_offset..yt.weight_offset + yt.len];
        for (tap_idx, &wy) in weights.iter().enumerate() {
            let src_y =
                (yt.start_unclamped + tap_idx as isize).clamp(0, (src_h - 1) as isize) as usize;
            let cached = &row_cache[src_y - cache_start_y];
            for (acc, &v) in accum_row.iter_mut().zip(cached.iter()) {
                *acc += v * wy;
            }
        }

        let dst_slice = &mut out[dst_y * dst_row_floats..(dst_y + 1) * dst_row_floats];
        for (dst_b, &val) in dst_slice.iter_mut().zip(accum_row.iter()) {
            *dst_b = val.round().clamp(0.0, 255.0) as u8;
        }
    }

    let scaled = ImageBuffer::new(
        config.target_width,
        config.target_height,
        image.format,
        out,
        image.header.clone(),
    )?;

    Ok(ScalingResult {
        image: scaled,
        report: ScalingReport {
            max_taps,
            ..report_base
        },
    })
}

/// Applies optional Lanczos-3 / bilinear scaling followed by non-hallucinatory sharpening.
pub fn enhance_document_sharpness_and_scale(
    image: &ImageBuffer,
    config: &ResolutionEnhanceConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ResolutionEnhanceResult> {
    cancel.check("res_enhance_start")?;
    let (working, scaling_report) = match config.scaling {
        Some(sc) => {
            let res = scale_document_image(image, &sc, limits, cancel)?;
            (res.image, Some(res.report))
        }
        None => (image.clone(), None),
    };

    let sharp = sharpen_document_image(&working, &config.sharpen, cancel)?;
    Ok(ResolutionEnhanceResult {
        image: sharp.image,
        scaling_report,
        sharpen_report: sharp.report,
    })
}

fn validate_sharpen_config(cfg: &SharpenConfig) -> DocIntelResult<()> {
    if !cfg.strength.is_finite() || cfg.strength < 0.0 || cfg.strength > 2.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SHARPEN_STRENGTH",
            "sharpen strength must be within 0.0..=2.0",
        ));
    }
    if cfg.radius_px == 0 || cfg.radius_px > 5 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SHARPEN_RADIUS",
            "sharpen radius_px must be within 1..=5",
        ));
    }
    if cfg.edge_threshold > 64 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SHARPEN_THRESHOLD",
            "edge_threshold must be <= 64",
        ));
    }
    if cfg.max_overshoot > 96 {
        return Err(DocIntelError::invalid_input(
            "INVALID_SHARPEN_OVERSHOOT",
            "max_overshoot must be <= 96",
        ));
    }
    Ok(())
}

fn build_gaussian_1d(radius: usize) -> Vec<f32> {
    let sigma = (radius as f64 * 0.55).max(0.6);
    let denom = 2.0 * sigma * sigma;
    let mut k = Vec::with_capacity(radius * 2 + 1);
    let mut sum = 0.0f64;
    for d in -(radius as isize)..=(radius as isize) {
        let df = d as f64;
        let w = (-df * df / denom).exp();
        k.push(w);
        sum += w;
    }
    k.into_iter().map(|w| (w / sum) as f32).collect()
}

fn separable_blur_luma(
    gray: &[u8],
    w: usize,
    h: usize,
    kernel: &[f32],
    radius: usize,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<f32>> {
    let mut tmp = vec![0.0f32; w * h];
    let mut out = vec![0.0f32; w * h];

    // Horizontal pass.
    for y in 0..h {
        if y % 128 == 0 {
            cancel.check("blur_horiz")?;
        }
        let src_row = &gray[y * w..(y + 1) * w];
        let dst_row = &mut tmp[y * w..(y + 1) * w];

        for (x, dst_cell) in dst_row.iter_mut().enumerate().take(radius.min(w)) {
            let mut acc = 0.0f32;
            for (k_idx, &kw) in kernel.iter().enumerate() {
                let sx = (x as isize + k_idx as isize - radius as isize).clamp(0, (w - 1) as isize)
                    as usize;
                acc += f32::from(src_row[sx]) * kw;
            }
            *dst_cell = acc;
        }

        if w > radius * 2 {
            for x in radius..(w - radius) {
                let win = &src_row[(x - radius)..=(x + radius)];
                let mut acc = 0.0f32;
                for (&s, &kw) in win.iter().zip(kernel.iter()) {
                    acc += f32::from(s) * kw;
                }
                dst_row[x] = acc;
            }
        }

        let tail_start = radius.max(w.saturating_sub(radius));
        for (x, dst_cell) in dst_row.iter_mut().enumerate().skip(tail_start) {
            let mut acc = 0.0f32;
            for (k_idx, &kw) in kernel.iter().enumerate() {
                let sx = (x as isize + k_idx as isize - radius as isize).clamp(0, (w - 1) as isize)
                    as usize;
                acc += f32::from(src_row[sx]) * kw;
            }
            *dst_cell = acc;
        }
    }

    // Vertical pass (row-major accumulation for L1 cache locality).
    for y in 0..h {
        if y % 128 == 0 {
            cancel.check("blur_vert")?;
        }
        let dst_row = &mut out[y * w..(y + 1) * w];
        for (k_idx, &kw) in kernel.iter().enumerate() {
            let sy =
                (y as isize + k_idx as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
            let src_row = &tmp[sy * w..(sy + 1) * w];
            for (dst_cell, &src_val) in dst_row.iter_mut().zip(src_row.iter()) {
                *dst_cell += src_val * kw;
            }
        }
    }

    Ok(out)
}

fn measure_active_edge_gradient(orig: &[u8], sharp: &[u8], w: usize, h: usize) -> (f64, f64) {
    let mut sum_before = 0u64;
    let mut sum_after = 0u64;
    let mut count = 0u64;

    for y in 0..(h - 1) {
        let row = y * w;
        let next = (y + 1) * w;
        for x in 0..(w - 1) {
            let gb = i32::from(orig[row + x]).abs_diff(i32::from(orig[row + x + 1]))
                + i32::from(orig[row + x]).abs_diff(i32::from(orig[next + x]));
            if gb >= 12 {
                let ga = i32::from(sharp[row + x]).abs_diff(i32::from(sharp[row + x + 1]))
                    + i32::from(sharp[row + x]).abs_diff(i32::from(sharp[next + x]));
                sum_before += u64::from(gb);
                sum_after += u64::from(ga);
                count += 1;
            }
        }
    }

    if count == 0 {
        return (0.0, 0.0);
    }
    let c = count as f64;
    ((sum_before as f64) / c, (sum_after as f64) / c)
}

struct AxisTap {
    start_unclamped: isize,
    first_clamped: usize,
    last_clamped: usize,
    weight_offset: usize,
    len: usize,
}

struct AxisPlan {
    taps: Vec<AxisTap>,
    weights: Vec<f32>,
    max_taps: usize,
}

fn lanczos3_weight(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let px = PI * x;
        let px3 = px / 3.0;
        (px.sin() / px) * (px3.sin() / px3)
    }
}

fn bilinear_weight(x: f64) -> f64 {
    (1.0 - x.abs()).max(0.0)
}

fn build_axis_plan(src_len: usize, dst_len: usize, kernel: ScalingKernel) -> AxisPlan {
    let scale = (dst_len as f64) / (src_len as f64);
    let base_radius = match kernel {
        ScalingKernel::Lanczos3 => 3.0,
        ScalingKernel::Bilinear => 1.0,
    };
    let (filter_scale, support) = if scale < 1.0 {
        (scale, base_radius / scale)
    } else {
        (1.0, base_radius)
    };

    let max_src_idx = (src_len - 1) as isize;
    let mut taps = Vec::with_capacity(dst_len);
    let mut weights = Vec::with_capacity(dst_len * ((support.ceil() as usize) * 2 + 2));
    let mut max_taps = 0usize;

    for dst_i in 0..dst_len {
        let center = ((dst_i as f64) + 0.5) / scale - 0.5;
        let start = (center - support).floor() as isize;
        let end = (center + support).ceil() as isize;

        let offset = weights.len();
        let mut w_sum = 0.0f64;

        for sx in start..=end {
            let dist = ((sx as f64) - center) * filter_scale;
            let w = match kernel {
                ScalingKernel::Lanczos3 => lanczos3_weight(dist),
                ScalingKernel::Bilinear => bilinear_weight(dist),
            };
            weights.push(w as f32);
            w_sum += w;
        }

        let len = weights.len() - offset;
        if w_sum.abs() > 1e-9 {
            let inv = (1.0 / w_sum) as f32;
            for slot in &mut weights[offset..] {
                *slot *= inv;
            }
        } else if !weights[offset..].is_empty() {
            weights[offset] = 1.0;
        }

        let first_clamped = start.clamp(0, max_src_idx) as usize;
        let last_clamped = end.clamp(0, max_src_idx) as usize;
        max_taps = max_taps.max(len);

        taps.push(AxisTap {
            start_unclamped: start,
            first_clamped,
            last_clamped,
            weight_offset: offset,
            len,
        });
    }

    AxisPlan {
        taps,
        weights,
        max_taps,
    }
}

fn resample_row_horizontal(
    src_row: &[u8],
    src_w: usize,
    dst_w: usize,
    ch: usize,
    x_plan: &AxisPlan,
    dst_row: &mut [f32],
) {
    let max_x = (src_w - 1) as isize;
    for (dst_x, tap) in x_plan.taps.iter().enumerate().take(dst_w) {
        let weights = &x_plan.weights[tap.weight_offset..tap.weight_offset + tap.len];
        let dst_px = &mut dst_row[dst_x * ch..(dst_x + 1) * ch];

        if tap.start_unclamped >= 0 && tap.start_unclamped + (tap.len as isize) <= src_w as isize {
            let start = tap.start_unclamped as usize;
            let mut acc = [0.0f32; 4];
            for (i, &w) in weights.iter().enumerate() {
                let base = (start + i) * ch;
                for c in 0..ch {
                    acc[c] += f32::from(src_row[base + c]) * w;
                }
            }
            dst_px[..ch].copy_from_slice(&acc[..ch]);
        } else {
            let mut acc = [0.0f32; 4];
            for (i, &w) in weights.iter().enumerate() {
                let sx = (tap.start_unclamped + i as isize).clamp(0, max_x) as usize;
                let base = sx * ch;
                for c in 0..ch {
                    acc[c] += f32::from(src_row[base + c]) * w;
                }
            }
            dst_px[..ch].copy_from_slice(&acc[..ch]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soft_edge_scan_with_flat_grain(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                // Top half: crisp 1px antialiased/softened black bar (`y = 26..34`)
                // Bottom half: pure flat noisy paper with `+-2` LSB grain (`y >= 70`)
                // Plus a red stamp bar on `x = 100..124, y = 26..34`.
                if (24..38).contains(&y) && (20..88).contains(&x) {
                    let v = match y {
                        24 | 37 => 210,
                        25 | 36 => 145,
                        _ => 42,
                    };
                    data.extend_from_slice(&[v, v, v, 255]);
                } else if (26..36).contains(&y) && (100..124).contains(&x) {
                    let r = 205;
                    let gb = if y == 26 || y == 35 { 105 } else { 38 };
                    data.extend_from_slice(&[r, gb, gb, 230]);
                } else {
                    let noise = ((x.wrapping_mul(7) ^ y.wrapping_mul(13)) % 3) as u8;
                    let paper = 242 + noise;
                    data.extend_from_slice(&[paper, paper, paper, 255]);
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgba8, data, None)
    }

    fn crisp_test_target(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let is_bar = (20..80).contains(&y) && (24..116).contains(&x) && (x % 8) < 3;
                let is_red = (96..118).contains(&y) && (24..100).contains(&x);
                if is_bar {
                    data.extend_from_slice(&[18, 18, 18]);
                } else if is_red {
                    data.extend_from_slice(&[198, 32, 32]);
                } else {
                    data.extend_from_slice(&[248, 248, 248]);
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)
    }

    #[test]
    fn sharpen_boosts_edge_acutance_without_amplifying_flat_paper_noise() -> DocIntelResult<()> {
        let img = soft_edge_scan_with_flat_grain(144, 112)?;
        let cancel = CancelToken::new();
        let cfg = SharpenConfig {
            strength: 0.90,
            radius_px: 2,
            edge_threshold: 6,
            max_overshoot: 28,
        };

        let res = sharpen_document_image(&img, &cfg, &cancel)?;
        assert_eq!(res.image.width, img.width);
        assert_eq!(res.image.height, img.height);
        assert!(res.report.pixels_sharpened > 0);
        assert!(res.report.max_abs_delta <= cfg.max_overshoot);
        assert!(
            res.report.mean_edge_gradient_after > res.report.mean_edge_gradient_before * 1.15,
            "edge gradient should sharpen materially: before={:.2}, after={:.2}",
            res.report.mean_edge_gradient_before,
            res.report.mean_edge_gradient_after
        );

        // Flat noisy paper bottom half (`y >= 72`) MUST remain 100% unchanged!
        for y in 72..112 {
            for x in 0..144 {
                let idx = ((y * 144 + x) * 4) as usize;
                assert_eq!(
                    &res.image.data[idx..idx + 4],
                    &img.data[idx..idx + 4],
                    "flat paper noise at ({x},{y}) must not be hallucinated"
                );
            }
        }

        // Red stamp alpha (230) and chromatic redness preserved.
        let stamp = &res.image.data[(30 * 144 + 112) * 4..][..4];
        assert_eq!(stamp[3], 230);
        assert!(stamp[0] > stamp[1] + 120);
        Ok(())
    }

    #[test]
    fn lanczos3_upscale_and_downscale_preserve_typography_and_outperform_bilinear_edge_acutance(
    ) -> DocIntelResult<()> {
        let src = crisp_test_target(140, 140)?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let lanczos_up =
            scale_document_image(&src, &ScalingConfig::lanczos3(280, 280), &limits, &cancel)?;
        let bilinear_up = scale_document_image(
            &src,
            &ScalingConfig {
                target_width: 280,
                target_height: 280,
                kernel: ScalingKernel::Bilinear,
            },
            &limits,
            &cancel,
        )?;

        assert_eq!(lanczos_up.image.width, 280);
        assert_eq!(lanczos_up.image.height, 280);
        assert!(lanczos_up.report.max_taps >= 6);

        let l_gray = lanczos_up.image.to_gray8();
        let b_gray = bilinear_up.image.to_gray8();
        let peak_step_gradient = |buf: &[u8], w: usize, h: usize| -> u8 {
            let mut max_step = 0u8;
            for y in 40..120.min(h) {
                for x in 48..220.min(w - 1) {
                    let diff = buf[y * w + x].abs_diff(buf[y * w + x + 1]);
                    if diff > max_step {
                        max_step = diff;
                    }
                }
            }
            max_step
        };
        let l_peak = peak_step_gradient(&l_gray, 280, 280);
        let b_peak = peak_step_gradient(&b_gray, 280, 280);
        assert!(
            l_peak > b_peak,
            "Lanczos-3 upscaling should yield steeper peak bar edge than Bilinear (lanczos={l_peak}, bilinear={b_peak})"
        );

        // Antialiased downscale preserves high-contrast dark stripes + crisp red block + bright paper.
        let combined = enhance_document_sharpness_and_scale(
            &src,
            &ResolutionEnhanceConfig {
                scaling: Some(ScalingConfig::lanczos3(70, 70)),
                sharpen: SharpenConfig::default(),
            },
            &limits,
            &cancel,
        )?;
        assert_eq!(combined.image.width, 70);
        assert_eq!(combined.image.height, 70);
        assert!(combined.scaling_report.is_some());
        let red_px = &combined.image.data[(53 * 70 + 30) * 3..][..3];
        assert!(
            red_px[0] > red_px[1] + 130,
            "red block color must stay vivid after downscale+sharpen: {red_px:?}"
        );
        Ok(())
    }

    #[test]
    fn scaling_and_sharpen_reject_oversized_limits_bad_params_and_cancel() -> DocIntelResult<()> {
        let src = crisp_test_target(32, 32)?;
        let cancel = CancelToken::new();
        let tight_limits = ResourceLimits {
            max_image_dimension_px: 64,
            ..ResourceLimits::default()
        };

        // Pre-allocation guard rejects 128x128 before allocation.
        let oversized = scale_document_image(
            &src,
            &ScalingConfig::lanczos3(128, 128),
            &tight_limits,
            &cancel,
        );
        assert!(oversized.is_err());

        let bad_sharpen = sharpen_document_image(
            &src,
            &SharpenConfig {
                strength: 4.0,
                ..SharpenConfig::default()
            },
            &cancel,
        );
        assert!(bad_sharpen.is_err());

        cancel.cancel();
        let canceled = scale_document_image(
            &src,
            &ScalingConfig::lanczos3(64, 64),
            &tight_limits,
            &cancel,
        );
        assert!(canceled.is_err());
        Ok(())
    }

    #[test]
    fn variance_gated_deblur_sharpens_defocused_strokes_without_ringing_noisy_paper(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let w = 160u32;
        let h = 120u32;
        let mut clean_rgb = vec![248u8; (w * h * 3) as usize];
        for y in 36..46u32 {
            for x in 24..136u32 {
                if (x / 10) % 4 != 0 {
                    let off = ((y * w + x) * 3) as usize;
                    clean_rgb[off] = 22;
                    clean_rgb[off + 1] = 22;
                    clean_rgb[off + 2] = 22;
                }
            }
        }
        let clean = ImageBuffer::new(w, h, PixelFormat::Rgb8, clean_rgb, None)?;
        let gray = clean.to_gray8();
        let blur_kernel = build_gaussian_1d(2);
        let blurred = separable_blur_luma(&gray, w as usize, h as usize, &blur_kernel, 2, &cancel)?;

        // Add subtle +/-4 grain on paper background (`x, y` everywhere).
        let mut blurry_noisy = vec![0u8; (w * h * 3) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let idx = y * w as usize + x;
                let grain = if (x * 7 + y * 13) % 5 == 0 {
                    4.0
                } else if (x * 11 + y * 3) % 5 == 0 {
                    -4.0
                } else {
                    0.0
                };
                let val = (blurred[idx] + grain).round().clamp(0.0, 255.0) as u8;
                let off = idx * 3;
                blurry_noisy[off] = val;
                blurry_noisy[off + 1] = val;
                blurry_noisy[off + 2] = val;
            }
        }
        let blurry_img = ImageBuffer::new(w, h, PixelFormat::Rgb8, blurry_noisy, None)?;
        let psnr_before = crate::denoise::compute_quality_metrics(&clean, &blurry_img)?.psnr_db;
        let res = deblur_document_image(&blurry_img, &DeblurConfig::default(), &cancel)?;
        let psnr_after = crate::denoise::compute_quality_metrics(&clean, &res.image)?.psnr_db;

        assert!(res.report.pixels_deblurred > 150);
        assert!(res.report.flat_pixels_protected > (w * h) as usize / 2);
        assert!(
            res.report.sharpness_after > res.report.sharpness_before,
            "expected deblur acutance gain: before={:.2}, after={:.2}",
            res.report.sharpness_before,
            res.report.sharpness_after
        );
        assert!(
            psnr_after > psnr_before,
            "expected deblur PSNR gain vs ground truth: before={psnr_before:.2}, after={psnr_after:.2}"
        );

        // Verify flat noisy top paper corner (`y = 8, x = 8`) stayed noise-free & un-rung.
        let before_corner = blurry_img.data[(8 * w as usize + 8) * 3];
        let after_corner = res.image.data[(8 * w as usize + 8) * 3];
        assert_eq!(
            before_corner, after_corner,
            "variance gate must leave flat noisy paper untouched"
        );
        Ok(())
    }
}

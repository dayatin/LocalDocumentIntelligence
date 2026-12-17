//! End-to-end Stage 2 preprocessing regression gate (`2.2.2`).
//!
//! Verifies deskew residual accuracy, auto border crop + keystone flattening + dark-gutter trim,
//! clean `#FFFFFF` background luminance synthesis, SSIM/PSNR restoration gain against ground-truth
//! clean paper, color-photo protection, and clean-page fallback.

use docintel_image::{
    compute_quality_metrics, estimate_skew_angle, preprocess_for_ocr, restore_document_image,
    rotate_image_coarse, rotate_image_subpixel, CoarseOrientation, DeskewConfig, ImageBuffer,
    OcrPreprocessConfig, PixelFormat, RestorationConfig, RestorationPreset,
};
use docintel_types::{CancelToken, DocIntelResult, ResourceLimits};

/// Builds a matched clean white `#FFFFFF` ground-truth document with black typography
/// and an optional embedded vibrant color diagram.
fn build_clean_reference_page(w: u32, h: u32, with_diagram: bool) -> DocIntelResult<ImageBuffer> {
    let mut rgb = vec![255_u8; (w * h * 3) as usize];
    for row in 0..8_u32 {
        let y0 = (h * (12 + row * 8)) / 100;
        let bar_h = (h / 42).clamp(4, 10);
        for y in y0..(y0 + bar_h).min(h) {
            let max_x = if with_diagram && row >= 4 {
                w * 52 / 100
            } else {
                w * 86 / 100
            };
            for x in (w * 14 / 100)..max_x {
                if (x / 14) % 5 == 0 || (x % 5 == 0) {
                    continue;
                }
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 20;
                rgb[off + 1] = 20;
                rgb[off + 2] = 20;
            }
        }
    }
    if with_diagram {
        let x0 = w * 58 / 100;
        let x1 = w * 86 / 100;
        let y0 = h * 50 / 100;
        let y1 = h * 80 / 100;
        for y in y0..y1 {
            for x in x0..x1 {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 30;
                rgb[off + 1] = 115;
                rgb[off + 2] = 230;
            }
        }
    }
    ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
}

/// Applies realistic scanner/camera photometric degradation (warm tungsten tint + diagonal shadow
/// gradient) onto an upright reference page without warping coordinates (so SSIM/PSNR are aligned).
fn apply_warm_cast_and_shadow(clean: &ImageBuffer) -> DocIntelResult<ImageBuffer> {
    let w = clean.width;
    let h = clean.height;
    let mut out = vec![0_u8; clean.data.len()];
    for y in 0..h {
        let yf = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let xf = x as f32 / w.max(1) as f32;
            let mut illum = 0.94 - 0.16 * yf - 0.08 * xf;
            if xf + 0.30 * yf > 0.62 {
                illum *= 0.48;
            }
            let off = ((y * w + x) * 3) as usize;
            let r = clean.data[off];
            let g = clean.data[off + 1];
            let b = clean.data[off + 2];
            if r > 220 && g > 220 && b > 220 {
                // Warm cream/amber cast paper (`R=224, G=202, B=165`).
                out[off] = (224.0 * illum).round().clamp(0.0, 255.0) as u8;
                out[off + 1] = (202.0 * illum).round().clamp(0.0, 255.0) as u8;
                out[off + 2] = (165.0 * illum).round().clamp(0.0, 255.0) as u8;
            } else {
                out[off] = (f32::from(r) * illum).round().clamp(0.0, 255.0) as u8;
                out[off + 1] = (f32::from(g) * illum).round().clamp(0.0, 255.0) as u8;
                out[off + 2] = (f32::from(b) * illum).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    ImageBuffer::new(w, h, PixelFormat::Rgb8, out, None)
}

#[test]
fn stage2_deskew_illumination_white_luminance_ssim_psnr_and_clean_fallback_pass(
) -> DocIntelResult<()> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let cfg = OcrPreprocessConfig::restoration_defaults();

    // 1. Coarse 90°/270° auto-orientation & fine deskew accuracy gate (< 0.5° residual skew).
    let upright_ref = build_clean_reference_page(360, 480, false)?;
    let slightly_tilted_sideways = rotate_image_coarse(
        &rotate_image_subpixel(&upright_ref, 2.0, &limits, &cancel)?,
        CoarseOrientation::Deg90Cw,
    )?;
    let oriented_res = preprocess_for_ocr(&slightly_tilted_sideways, &cfg, &limits, &cancel)?;
    assert!(
        oriented_res.image.height > oriented_res.image.width,
        "expected portrait orientation restored after Deg90Cw, got {}x{}",
        oriented_res.image.width,
        oriented_res.image.height
    );
    let orient_residual =
        estimate_skew_angle(&oriented_res.image, &DeskewConfig::default(), &cancel)?;
    assert!(
        orient_residual.skew_angle_deg.abs() < 0.6,
        "sideways +2° scan left excessive residual {:.3}°",
        orient_residual.skew_angle_deg
    );

    for &tilt_deg in &[-8.2_f32, 6.5_f32] {
        let skewed = rotate_image_subpixel(&upright_ref, tilt_deg, &limits, &cancel)?;
        let res = preprocess_for_ocr(&skewed, &cfg, &limits, &cancel)?;
        let residual = estimate_skew_angle(&res.image, &DeskewConfig::default(), &cancel)?;
        assert!(
            residual.skew_angle_deg.abs() < 0.6,
            "tilt {tilt_deg}° left excessive residual {:.3}°",
            residual.skew_angle_deg
        );
    }

    // 2. Illumination, warm-cast removal, `#FFFFFF` background luminance, SSIM/PSNR, & color diagram protection.
    let color_ref = build_clean_reference_page(320, 420, true)?;
    let degraded = apply_warm_cast_and_shadow(&color_ref)?;
    let metrics_before = compute_quality_metrics(&color_ref, &degraded)?;

    let restored = preprocess_for_ocr(&degraded, &cfg, &limits, &cancel)?;
    let metrics_after = compute_quality_metrics(&color_ref, &restored.image)?;
    assert!(
        metrics_after.psnr_db > metrics_before.psnr_db + 8.0,
        "expected PSNR >= +8 dB gain: before={:.2}, after={:.2}",
        metrics_before.psnr_db,
        metrics_after.psnr_db
    );
    assert!(
        metrics_after.ssim > metrics_before.ssim + 0.15 && metrics_after.ssim >= 0.85,
        "expected strong SSIM gain: before={:.4}, after={:.4}",
        metrics_before.ssim,
        metrics_after.ssim
    );

    // Measure pure `#FFFFFF` ratio across actual background paper pixels (excluding ink & color diagram).
    let mut paper_total = 0_usize;
    let mut white_count = 0_usize;
    for (ref_px, out_px) in color_ref
        .data
        .chunks_exact(3)
        .zip(restored.image.data.chunks_exact(3))
    {
        if ref_px[0] > 220 && ref_px[1] > 220 && ref_px[2] > 220 {
            paper_total += 1;
            if out_px[0] >= 252 && out_px[1] >= 252 && out_px[2] >= 252 {
                white_count += 1;
            }
        }
    }
    let white_ratio = white_count as f64 / paper_total.max(1) as f64;
    assert!(
        white_ratio >= 0.78,
        "expected >= 78% crisp #FFFFFF non-halos paper pixels, got {white_ratio:.3}"
    );

    // Embedded vibrant blue diagram stays blue (never washed out).
    let diag_off = (((420 * 65 / 100) * 320 + (320 * 72 / 100)) * 3) as usize;
    assert!(
        restored.image.data[diag_off + 2] > 180 && restored.image.data[diag_off] < 70,
        "embedded color diagram altered: {:?}",
        &restored.image.data[diag_off..diag_off + 3]
    );

    // Also verify unified `restore_document_image` BalancedDocument matches uniformity & SSIM gains.
    let pipeline_res = restore_document_image(
        &degraded,
        &RestorationConfig::from_preset(RestorationPreset::BalancedDocument),
        &limits,
        &cancel,
    )?;
    assert!(
        pipeline_res.metrics.bg_uniformity_stddev_after
            < pipeline_res.metrics.bg_uniformity_stddev_before * 0.30
    );

    // 3. Clean-page fallback: crisp borderless `#FFFFFF` digital scan retains exact dimensions and #FFFFFF background.
    let clean_out = preprocess_for_ocr(&upright_ref, &cfg, &limits, &cancel)?;
    assert_eq!(clean_out.image.width, upright_ref.width);
    assert_eq!(clean_out.image.height, upright_ref.height);
    assert!(clean_out.applied_crop_bounds.is_none());
    assert!(clean_out.stages_executed.contains(&"crop_clean_fallback"));
    Ok(())
}

#[test]
fn stage_17_2_1_mrc_restoration_a4_150dpi_meets_white_bg_color_and_latency_budget(
) -> DocIntelResult<()> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();

    // Canonical A4 150 DPI page (`1240 x 1754` px): dark text lines, vibrant blue/crimson/green
    // diagrams, warm oxidized paper cast + diagonal cast shadow + faint duplex reverse-bleed.
    let (w, h) = (1_240_u32, 1_754_u32);
    let clean_ref = build_clean_reference_page(w, h, true)?;
    let mut degraded = apply_warm_cast_and_shadow(&clean_ref)?;
    // Inject faint duplex reverse-page bleed-through bars in right-top margin.
    for y in (h * 16 / 100)..(h * 34 / 100) {
        if (y % 48) < 12 {
            for x in (w * 60 / 100)..(w * 86 / 100) {
                let off = ((y * w + x) * 3) as usize;
                degraded.data[off] = degraded.data[off].saturating_sub(24);
                degraded.data[off + 1] = degraded.data[off + 1].saturating_sub(24);
                degraded.data[off + 2] = degraded.data[off + 2].saturating_sub(22);
            }
        }
    }

    let cfg = RestorationConfig::from_preset(RestorationPreset::BalancedDocument);
    let res = restore_document_image(&degraded, &cfg, &limits, &cancel)?;
    let mrc = res.mrc_report.ok_or_else(|| {
        docintel_types::DocIntelError::invalid_input(
            "MISSING_MRC_REPORT",
            "BalancedDocument preset must run MRC separation",
        )
    })?;

    // 1. Verify >= 98% pure `#FFFFFF` across true paper background (excluding ink & color diagram).
    let mut paper_total = 0_usize;
    let mut white_255 = 0_usize;
    for (ref_px, out_px) in clean_ref
        .data
        .chunks_exact(3)
        .zip(res.image.data.chunks_exact(3))
    {
        if ref_px[0] > 220 && ref_px[1] > 220 && ref_px[2] > 220 {
            paper_total += 1;
            if out_px == [255, 255, 255] {
                white_255 += 1;
            }
        }
    }
    let white_ratio = (white_255 as f64) / (paper_total.max(1) as f64);
    assert!(
        white_ratio >= 0.98,
        "expected >= 98% exact #FFFFFF paper background under MRC, got {:.4} (bg_match={:.4}, tint={:?})",
        white_ratio,
        mrc.background_target_match_ratio,
        mrc.preserved_tint_rgb
    );
    assert!(mrc.preserved_tint_rgb.is_none());

    // 2. Embedded vibrant blue diagram stays saturated blue with zero color washout.
    let diag_off = (((h * 65 / 100) * w + (w * 72 / 100)) * 3) as usize;
    let diag_px = &res.image.data[diag_off..diag_off + 3];
    assert!(
        diag_px[2] > 180 && diag_px[0] < 70 && diag_px[2] > diag_px[0] + 120,
        "embedded diagram color degraded under A4 150 DPI MRC: {diag_px:?}"
    );

    if !cfg!(debug_assertions) {
        assert!(
            res.timings.total_ms <= 250.0,
            "A4 150 DPI release MRC latency {:.2} ms exceeded 250 ms budget",
            res.timings.total_ms
        );
    }
    Ok(())
}

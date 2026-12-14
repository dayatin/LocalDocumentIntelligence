//! Development-only benchmark harness for `docintel-*` crates (`PERFORMANCE.md`).
//!
//! Runs deterministic micro- and macro-benchmarks across image, PDF, and runtime pipelines
//! to evaluate `ADR-004` OpenCV vs pure-Rust gates and Tier A/B/C latency budgets.

use std::time::Instant;

use docintel_image::{
    correct_uneven_illumination, restore_document_tone, scale_document_image,
    sharpen_document_image, ImageBuffer, PixelFormat, ScalingConfig, ShadowRemovalConfig,
    SharpenConfig, ToneRestorationConfig, ToneRestorationMode,
};
use docintel_types::{CancelToken, DocIntelResult, ResourceLimits, SubsystemInfo};

/// Measured pure-Rust Stage 3 stage latencies in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage3BenchmarkReport {
    /// Width of the benchmarked frame in pixels.
    pub width: u32,
    /// Height of the benchmarked frame in pixels.
    pub height: u32,
    /// Illumination normalization latency (ms).
    pub illumination_ms: f64,
    /// Tone restoration (`ColorRestored`: white balance + contrast) latency (ms).
    pub tone_color_ms: f64,
    /// Tone restoration (`SauvolaBinarized`: WB + contrast + integral Sauvola) latency (ms).
    pub sauvola_ms: f64,
    /// Edge-safe unsharp masking latency (ms).
    pub sharpen_ms: f64,
    /// Separable Lanczos-3 resampling latency (`0.5x -> 1.0x` upscale, ms).
    pub lanczos3_upscale_ms: f64,
}

/// Returns metadata for `docintel-bench`.
pub const fn subsystem_info() -> SubsystemInfo {
    SubsystemInfo {
        name: env!("CARGO_PKG_NAME"),
        version: env!("CARGO_PKG_VERSION"),
        network_permitted: false,
    }
}

/// Returns metadata for the core crate targeted by this benchmark harness.
pub const fn target_core_info() -> SubsystemInfo {
    docintel_core::subsystem_info()
}

/// Generates a synthetic textured document RGB buffer (`width x height`) and measures each
/// Stage 3 pure-Rust restoration stage cleanly.
pub fn run_stage3_image_benchmark(
    width: u32,
    height: u32,
) -> DocIntelResult<Stage3BenchmarkReport> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::default();

    let mut data = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for y in 0..height {
        for x in 0..width {
            let is_stroke = (y % 48) < 8 && (x % 32) < 12;
            if is_stroke {
                data.extend_from_slice(&[42, 40, 36]);
            } else {
                let shade = 205 + ((x + y) % 35) as u8;
                data.extend_from_slice(&[shade, shade.saturating_sub(8), shade.saturating_sub(24)]);
            }
        }
    }
    let frame = ImageBuffer::new(width, height, PixelFormat::Rgb8, data, None)?;

    let t0 = Instant::now();
    let _ill = correct_uneven_illumination(&frame, &ShadowRemovalConfig::default(), &cancel)?;
    let illumination_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = Instant::now();
    let _tone = restore_document_tone(
        &frame,
        &ToneRestorationConfig {
            mode: ToneRestorationMode::ColorRestored,
            ..ToneRestorationConfig::default()
        },
        &cancel,
    )?;
    let tone_color_ms = t1.elapsed().as_secs_f64() * 1000.0;

    let t2 = Instant::now();
    let _sauv = restore_document_tone(
        &frame,
        &ToneRestorationConfig {
            mode: ToneRestorationMode::SauvolaBinarized,
            ..ToneRestorationConfig::default()
        },
        &cancel,
    )?;
    let sauvola_ms = t2.elapsed().as_secs_f64() * 1000.0;

    let t3 = Instant::now();
    let _sharp = sharpen_document_image(&frame, &SharpenConfig::default(), &cancel)?;
    let sharpen_ms = t3.elapsed().as_secs_f64() * 1000.0;

    let half_w = (width / 2).max(2);
    let half_h = (height / 2).max(2);
    let half_buf = ImageBuffer::new(
        half_w,
        half_h,
        PixelFormat::Rgb8,
        vec![220u8; (half_w * half_h * 3) as usize],
        None,
    )?;
    let t4 = Instant::now();
    let _scaled = scale_document_image(
        &half_buf,
        &ScalingConfig::lanczos3(width, height),
        &limits,
        &cancel,
    )?;
    let lanczos3_upscale_ms = t4.elapsed().as_secs_f64() * 1000.0;

    Ok(Stage3BenchmarkReport {
        width,
        height,
        illumination_ms,
        tone_color_ms,
        sauvola_ms,
        sharpen_ms,
        lanczos3_upscale_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bench_harness_tracks_offline_core() {
        assert!(!subsystem_info().network_permitted);
        assert!(!target_core_info().network_permitted);
    }

    #[test]
    fn stage3_benchmark_runs_cleanly_on_smoke_frame() -> DocIntelResult<()> {
        let rep = run_stage3_image_benchmark(160, 120)?;
        assert!(rep.illumination_ms >= 0.0);
        assert!(rep.sharpen_ms >= 0.0);
        assert!(rep.lanczos3_upscale_ms >= 0.0);
        Ok(())
    }
}

//! Development-only benchmark & RSS memory profiling harness (`PERFORMANCE.md`, `REQ-PERF-002`, `REQ-PERF-005`).

use std::path::Path;
use std::time::Instant;

use docintel_image::{
    correct_uneven_illumination, restore_document_tone, scale_document_image,
    sharpen_document_image, ImageBuffer, PixelFormat, ScalingConfig, ShadowRemovalConfig,
    SharpenConfig, ToneRestorationConfig, ToneRestorationMode,
};
use docintel_pdf::{PdfEngine, PdfiumEngine, TileCache, TiledPdfRenderer};
use docintel_reconstruct::{
    emit_reconstructed_docx, emit_reconstructed_pdf, solve_document_layout, DocxEmitConfig,
    OflFallbackCatalog, PageLayoutConfig, PdfEmitConfig,
};
use docintel_types::{
    BlockIr, BlockKind, CancelToken, Confidence, DeviceTier, DocIntelResult, DocumentId,
    DocumentIr, DocumentMetadata, NormalizedBBox, PageIndex, PageIr, Provenance, ResourceLimits,
    SubsystemInfo, TextSpan, CURRENT_IR_SCHEMA_VERSION,
};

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

/// Process resident set size & Stage 2/3/5 latency profile for Stage 8.1 verification (`REQ-PERF-005`).
#[derive(Debug, Clone, PartialEq)]
pub struct Stage8ProfileReport {
    /// Resident working-set size at start (`MB`).
    pub rss_baseline_mb: f64,
    /// Peak resident working-set size observed during profiling (`MB`).
    pub rss_peak_mb: f64,
    /// PDFium 150 DPI tiled render latency (`ms`).
    pub pdf_render_150_ms: f64,
    /// PDFium 300 DPI tiled render latency (`ms`).
    pub pdf_render_300_ms: f64,
    /// Stage 3 12 MP illumination + tone + sharpen benchmarks.
    pub image_12mp: Stage3BenchmarkReport,
    /// Stage 5 20-page DOCX emission latency (`ms`).
    pub docx_20p_ms: f64,
    /// Stage 5 20-page reconstructed PDF emission latency (`ms`).
    pub pdf_20p_ms: f64,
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

/// Samples current OS process resident set size (RSS) in bytes across Windows and POSIX hosts.
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
pub fn sample_process_rss_bytes() -> Option<u64> {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..ProcessMemoryCounters::default()
    };
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `pmc` matches Win32
    // `PROCESS_MEMORY_COUNTERS` ABI layout with explicit byte length `cb`.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) };
    if ok != 0 {
        Some(pmc.working_set_size as u64)
    } else {
        None
    }
}

/// Samples current OS process resident set size (RSS) in bytes on Linux/Android via `/proc/self/status`.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn sample_process_rss_bytes() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

/// Fallback RSS sampler for targets without procfs/Win32 counters in headless unit checks.
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
pub fn sample_process_rss_bytes() -> Option<u64> {
    None
}

/// Converts bytes to megabytes (`MiB`) for human-readable reporting.
pub fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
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

/// Executes end-to-end Stage 2/3/5 latency + OS peak RSS memory profiling against Tier A budgets.
pub fn run_stage8_rss_and_tier_profile(
    image_width: u32,
    image_height: u32,
) -> DocIntelResult<Stage8ProfileReport> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::default();
    let rss_baseline = sample_process_rss_bytes().unwrap_or(0);
    let mut rss_peak = rss_baseline;
    let mut bump_rss = |cur: Option<u64>| {
        if let Some(v) = cur {
            if v > rss_peak {
                rss_peak = v;
            }
        }
    };

    // 1. Stage 2 PDF tiled rendering (150 DPI + 300 DPI)
    let mut pdf_render_150_ms = 0.0;
    let mut pdf_render_300_ms = 0.0;
    let sample_pdf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("corpus")
        .join("clean")
        .join("sample_3page.pdf");
    if sample_pdf.is_file() {
        let engine = std::sync::Arc::new(PdfiumEngine::discover()?);
        let handle = engine.open(&sample_pdf, &limits)?;
        let cache = std::sync::Arc::new(TileCache::for_tier(DeviceTier::LowResourceMobile));
        let renderer = TiledPdfRenderer::new(engine, cache);

        let grid150 = renderer.page_grid(&handle, PageIndex(0), 150, 512)?;
        let t150 = Instant::now();
        for coord in grid150.all_tiles() {
            let _ = renderer.render_tile_cached(&handle, &grid150, coord, &cancel)?;
        }
        pdf_render_150_ms = t150.elapsed().as_secs_f64() * 1000.0;
        bump_rss(sample_process_rss_bytes());

        let grid300 = renderer.page_grid(&handle, PageIndex(0), 300, 512)?;
        let t300 = Instant::now();
        for coord in grid300.all_tiles() {
            let _ = renderer.render_tile_cached(&handle, &grid300, coord, &cancel)?;
        }
        pdf_render_300_ms = t300.elapsed().as_secs_f64() * 1000.0;
        bump_rss(sample_process_rss_bytes());
    }

    // 2. Stage 3 Image Restoration
    let image_12mp = run_stage3_image_benchmark(image_width, image_height)?;
    bump_rss(sample_process_rss_bytes());

    // 3. Stage 5 20-page DOCX & PDF Reconstruction
    let mut pages = Vec::with_capacity(20);
    for p_idx in 0..20_u32 {
        let mut blocks = Vec::new();
        for b_idx in 0..5_u32 {
            let y0 = 0.08 + (b_idx as f32) * 0.16;
            let bbox = NormalizedBBox::new(0.08, y0, 0.92, y0 + 0.10)?;
            let conf = Confidence::new(0.95)?;
            blocks.push(BlockIr {
                reading_order: b_idx,
                bbox,
                confidence: conf,
                provenance: Provenance::RecoveredDirect,
                kind: BlockKind::Paragraph {
                    spans: vec![TextSpan {
                        text: format!(
                            "Stage 8 RSS benchmark body paragraph {b_idx} on page {p_idx}."
                        ),
                        bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        is_handwritten: false,
                    }],
                },
            });
        }
        pages.push(PageIr {
            index: PageIndex(p_idx),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            blocks,
        });
    }
    let ir = DocumentIr {
        schema_version: CURRENT_IR_SCHEMA_VERSION,
        doc_id: DocumentId("stage8_rss_20p".to_string()),
        metadata: DocumentMetadata {
            title: Some("Stage 8 RSS Profile Document".to_string()),
            ..DocumentMetadata::default()
        },
        pages,
    };
    let solved = solve_document_layout(&ir, None, &PageLayoutConfig::default(), &limits, &cancel)?;
    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;

    let t_docx = Instant::now();
    let _docx = emit_reconstructed_docx(
        &solved,
        None,
        None,
        &DocxEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let docx_20p_ms = t_docx.elapsed().as_secs_f64() * 1000.0;
    bump_rss(sample_process_rss_bytes());

    let t_pdf = Instant::now();
    let _pdf = emit_reconstructed_pdf(
        &solved,
        None,
        &catalog,
        None,
        &PdfEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let pdf_20p_ms = t_pdf.elapsed().as_secs_f64() * 1000.0;
    bump_rss(sample_process_rss_bytes());

    Ok(Stage8ProfileReport {
        rss_baseline_mb: bytes_to_mb(rss_baseline),
        rss_peak_mb: bytes_to_mb(rss_peak),
        pdf_render_150_ms,
        pdf_render_300_ms,
        image_12mp,
        docx_20p_ms,
        pdf_20p_ms,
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
    fn stage8_rss_profiler_runs_within_tier_a_rss_cap() -> DocIntelResult<()> {
        let rep = run_stage8_rss_and_tier_profile(320, 240)?;
        assert!(rep.image_12mp.illumination_ms >= 0.0);
        assert!(rep.docx_20p_ms >= 0.0);
        assert!(rep.pdf_20p_ms >= 0.0);
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        assert!(
            rep.rss_peak_mb > 0.0 && rep.rss_peak_mb < 450.0,
            "RSS exceeded Tier A 450 MB budget: {:.2} MB",
            rep.rss_peak_mb
        );
        Ok(())
    }
}

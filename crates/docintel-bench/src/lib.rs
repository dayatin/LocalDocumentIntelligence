//! Development-only benchmark & RSS memory profiling harness (`PERFORMANCE.md`, `REQ-PERF-002`, `REQ-PERF-005`).

use std::path::Path;
use std::time::Instant;

use docintel_ai::{
    build_ort_pruning_report, compare_tensor_maps, inspect_onnx_bytes, AdaptiveModelPolicy,
    EpWarmupSpec, ExecutionProviderKind, ExecutionProviderPref, InferenceRuntime, ModelTierPref,
    OrtOptimizedGraphReport, OrtPruningConfigReport, OrtRuntime, OrtSessionOptions, TensorMap,
    TensorValue, VerifiedModelRef,
};
use docintel_core::{
    evaluate_power_thermal_policy, ocr, pdf_ocr, storage, DevicePowerSnapshot, MemoryPressureLevel,
    ThermalState,
};
use docintel_image::{
    compute_quality_metrics, correct_uneven_illumination, encode_image_bytes, estimate_skew_angle,
    preprocess_for_ocr, restore_document_tone, rotate_image_subpixel, run_batch_restoration,
    scale_document_image, sharpen_document_image, BatchImageItem, BatchRestorationConfig,
    DeskewConfig, ImageBuffer, ImageFormatKind, OcrPreprocessConfig, PixelFormat,
    RestorationConfig, ScalingConfig, ShadowRemovalConfig, SharpenConfig, ToneRestorationConfig,
    ToneRestorationMode,
};
use docintel_pdf::tile_cache::TileKey;
use docintel_pdf::{
    build_searchable_pdf_from_rgb_pages, PdfEngine, PdfiumEngine, RgbaImageBuffer,
    SearchableRasterPage, TileCache, TiledPdfRenderer,
};
use docintel_reconstruct::{
    emit_reconstructed_docx, emit_reconstructed_pdf, solve_document_layout, DocxEmitConfig,
    OflFallbackCatalog, PageLayoutConfig, PdfEmitConfig,
};
use docintel_types::{
    BlockIr, BlockKind, CancelToken, Confidence, DeviceTier, DocIntelResult, DocumentId,
    DocumentIr, DocumentMetadata, NormalizedBBox, PageIndex, PageIr, Provenance, ResourceLimits,
    SubsystemInfo, TextSpan, CURRENT_IR_SCHEMA_VERSION,
};

pub mod fidelity_bench;
pub use fidelity_bench::{
    run_stage14_fidelity_corpus_benchmark, GenreFidelityBenchMetrics, Stage14FidelityCorpusReport,
};

/// Measured Stage 2 preprocessing benchmark report (`2.2.2`: deskew, `#FFFFFF` luminance,
/// SSIM/PSNR recovery, per-page latency, and Tier A RSS).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stage2PreprocessBenchReport {
    /// Width of the benchmarked page image in pixels.
    pub width: u32,
    /// Height of the benchmarked page image in pixels.
    pub height: u32,
    /// Synthetic clockwise tilt injected into the deskew test fixture (deg).
    pub tilt_input_deg: f32,
    /// Residual skew measured after full Stage 2 preprocessing (deg).
    pub deskew_residual_deg: f32,
    /// Mean paper background luminance prior to preprocessing (`0..=255`).
    pub bg_luma_before: f64,
    /// Mean paper background luminance after `#FFFFFF` synthesis (`0..=255`).
    pub bg_luma_after: f64,
    /// Fraction of pixels meeting crisp `#FFFFFF` (`>= 252`) after restoration (`0.0..=1.0`).
    pub pure_white_ratio: f64,
    /// PSNR (dB) between clean `#FFFFFF` reference and shadowed warm scan prior to preprocessing.
    pub psnr_before_db: f64,
    /// PSNR (dB) between clean `#FFFFFF` reference and restored scan after preprocessing.
    pub psnr_after_db: f64,
    /// Structural Similarity (SSIM) prior to preprocessing (`0.0..=1.0`).
    pub ssim_before: f64,
    /// Structural Similarity (SSIM) after preprocessing (`0.0..=1.0`).
    pub ssim_after: f64,
    /// End-to-end `preprocess_for_ocr` (`OcrPreprocessConfig::restoration_defaults`) latency (ms).
    pub preprocess_ms: f64,
    /// Process resident set size (`MB`) after running Stage 2 benchmark.
    pub rss_peak_mb: f64,
}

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

/// Stage 8.2.1 empirical ONNX Runtime EP optimization, operator pruning, and numerical parity report (`REQ-PERF-003`).
#[derive(Debug, Clone, PartialEq)]
pub struct Stage8EpOptimizationReport {
    /// Selected accelerated execution provider when `ExecutionProviderPref::Auto` was requested.
    pub auto_selected_provider: ExecutionProviderKind,
    /// Median inference latency (`ms`) for unoptimized single-thread CPU baseline (`Level0`, no prepack/mem-pattern).
    pub cpu_unoptimized_ms: f64,
    /// Median inference latency (`ms`) for tuned ORT CPU (`Level3`, tier threads, prepack + mem-pattern).
    pub cpu_optimized_ms: f64,
    /// Median inference latency (`ms`) for `Auto` EP (`DirectML` / `CoreML` / `Xnnpack` or CPU fallback).
    pub auto_ep_ms: f64,
    /// Speedup ratio of tuned CPU over unoptimized CPU (`cpu_unoptimized_ms / cpu_optimized_ms`).
    pub cpu_opt_speedup: f64,
    /// Speedup ratio of `Auto` EP over unoptimized CPU baseline (`cpu_unoptimized_ms / auto_ep_ms`).
    pub auto_vs_baseline_speedup: f64,
    /// Maximum absolute tensor output deviation between baseline CPU and tuned CPU (`0.0` target).
    pub cpu_opt_max_abs_diff: f32,
    /// Maximum absolute tensor output deviation between baseline CPU and `Auto` EP (`<= 1e-3`).
    pub auto_ep_max_abs_diff: f32,
    /// Process resident working-set size (`MB`) after running EP & pruning checks.
    pub rss_peak_mb: f64,
    /// ORT `Level3` graph optimization savings report.
    pub graph_opt: OrtOptimizedGraphReport,
    /// Reduced-operator ORT pruning report.
    pub pruning: OrtPruningConfigReport,
}

/// Stage 8.4.1 100+ page concurrent processing & Tier A RSS memory-pressure stress report (`REQ-PERF-001`).
#[derive(Debug, Clone, PartialEq)]
pub struct Stage8StressReport {
    /// Total pages processed in both the image batch and reconstructed PDF stress runs (`>= 100`).
    pub total_pages: usize,
    /// Resident working-set size at stress test entry (`MB`).
    pub rss_baseline_mb: f64,
    /// Peak resident working-set size observed across 100+ pages (`MB`).
    pub rss_peak_mb: f64,
    /// Resident working-set size after completing all 100+ pages and dropping intermediates (`MB`).
    pub rss_end_mb: f64,
    /// Succeeded items in the Tier A sequential batch restoration pass.
    pub batch_succeeded: usize,
    /// Elapsed wall time (`ms`) for `total_pages` image restoration batch under Tier A limits.
    pub batch_restore_ms: f64,
    /// Elapsed wall time (`ms`) for `total_pages` PDFium 150 DPI tiled render pass.
    pub pdf_render_ms: f64,
    /// Peak bytes held inside Tier A `TileCache` (`<= 96 MiB`).
    pub tile_cache_peak_bytes: usize,
    /// Number of LRU evictions triggered on a strict bounded cache during multi-page traversal.
    pub tile_cache_evictions: u64,
    /// Elapsed wall time (`ms`) to layout-solve and emit the `total_pages` PDF & DOCX outputs.
    pub reconstruct_emit_ms: f64,
    /// Total concurrent jobs run through `BoundedJobScheduler` SQLite checkpoints.
    pub scheduled_pages_completed: u32,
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

/// Samples current OS process resident set size (RSS) in bytes via [`docintel_core::sample_process_rss_bytes`].
pub fn sample_process_rss_bytes() -> Option<u64> {
    docintel_core::sample_process_rss_bytes()
}

/// Converts bytes to megabytes (`MiB`) for human-readable reporting.
pub fn bytes_to_mb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

fn synth_textured_scan_rgb(width: u32, height: u32) -> DocIntelResult<ImageBuffer> {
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
    ImageBuffer::new(width, height, PixelFormat::Rgb8, data, None)
}

/// Generates a synthetic textured document RGB buffer (`width x height`) and measures each
/// Stage 3 pure-Rust restoration stage cleanly.
pub fn run_stage3_image_benchmark(
    width: u32,
    height: u32,
) -> DocIntelResult<Stage3BenchmarkReport> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::default();
    let frame = synth_textured_scan_rgb(width, height)?;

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

/// Executes the Stage 2 preprocessing regression benchmark (`2.2.2`): deskew accuracy on a tilted
/// page plus illumination/white-balance/`#FFFFFF` synthesis luminance, PSNR/SSIM gain, per-page
/// latency, and process RSS on a `width x height` scan.
pub fn run_stage2_preprocess_benchmark(
    width: u32,
    height: u32,
) -> DocIntelResult<Stage2PreprocessBenchReport> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::desktop_default();
    let cfg = OcrPreprocessConfig::restoration_defaults();
    let tilt_input_deg = -6.4_f32;

    let mut clean_rgb = vec![255_u8; (width as usize) * (height as usize) * 3];
    for row in 0..10_u32 {
        let y0 = (height * (10 + row * 7)) / 100;
        let bar_h = (height / 55).clamp(4, 10);
        for y in y0..(y0 + bar_h).min(height) {
            for x in (width * 12 / 100)..(width * 88 / 100) {
                if (x / 16) % 5 == 0 || (x % 5 == 0) {
                    continue;
                }
                let off = ((y * width + x) * 3) as usize;
                clean_rgb[off] = 20;
                clean_rgb[off + 1] = 20;
                clean_rgb[off + 2] = 20;
            }
        }
    }
    let clean_ref = ImageBuffer::new(width, height, PixelFormat::Rgb8, clean_rgb, None)?;

    // 1. Deskew accuracy & residual skew measurement.
    let tilted = rotate_image_subpixel(&clean_ref, tilt_input_deg, &limits, &cancel)?;
    let tilted_pre = preprocess_for_ocr(&tilted, &cfg, &limits, &cancel)?;
    let residual = estimate_skew_angle(&tilted_pre.image, &DeskewConfig::default(), &cancel)?;
    let deskew_residual_deg = residual.skew_angle_deg.abs();

    // 2. Shadow + warm tungsten cast degradation (coordinate-aligned to `clean_ref` for PSNR/SSIM).
    let mut deg_rgb = vec![0_u8; clean_ref.data.len()];
    for y in 0..height {
        let yf = y as f32 / height.max(1) as f32;
        for x in 0..width {
            let xf = x as f32 / width.max(1) as f32;
            let mut illum = 0.94 - 0.16 * yf - 0.08 * xf;
            if xf + 0.30 * yf > 0.62 {
                illum *= 0.48;
            }
            let off = ((y * width + x) * 3) as usize;
            let r = clean_ref.data[off];
            if r > 220 {
                deg_rgb[off] = (224.0 * illum).round().clamp(0.0, 255.0) as u8;
                deg_rgb[off + 1] = (202.0 * illum).round().clamp(0.0, 255.0) as u8;
                deg_rgb[off + 2] = (165.0 * illum).round().clamp(0.0, 255.0) as u8;
            } else {
                deg_rgb[off] = (f32::from(r) * illum).round().clamp(0.0, 255.0) as u8;
                deg_rgb[off + 1] = (f32::from(clean_ref.data[off + 1]) * illum)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                deg_rgb[off + 2] = (f32::from(clean_ref.data[off + 2]) * illum)
                    .round()
                    .clamp(0.0, 255.0) as u8;
            }
        }
    }
    let degraded = ImageBuffer::new(width, height, PixelFormat::Rgb8, deg_rgb, None)?;
    let metrics_before = compute_quality_metrics(&clean_ref, &degraded)?;

    let t0 = Instant::now();
    let restored = preprocess_for_ocr(&degraded, &cfg, &limits, &cancel)?;
    let preprocess_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let metrics_after = compute_quality_metrics(&clean_ref, &restored.image)?;

    let bg_luma_before = {
        let mut sum = 0_u64;
        let mut cnt = 0_u64;
        for (idx, px) in degraded.data.chunks_exact(3).enumerate() {
            if clean_ref.data[idx * 3] > 220 {
                sum += u64::from((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3);
                cnt += 1;
            }
        }
        (sum as f64) / (cnt.max(1) as f64)
    };
    let (bg_luma_after, pure_white_count) = {
        let mut sum = 0_u64;
        let mut cnt = 0_u64;
        let mut pure = 0_u64;
        for (idx, px) in restored.image.data.chunks_exact(3).enumerate() {
            if clean_ref.data[idx * 3] > 220 {
                sum += u64::from((u16::from(px[0]) + u16::from(px[1]) + u16::from(px[2])) / 3);
                cnt += 1;
                if px[0] >= 252 && px[1] >= 252 && px[2] >= 252 {
                    pure += 1;
                }
            }
        }
        ((sum as f64) / (cnt.max(1) as f64), pure)
    };
    let pure_white_ratio = (pure_white_count as f64)
        / (clean_ref
            .data
            .chunks_exact(3)
            .filter(|p| p[0] > 220)
            .count()
            .max(1) as f64);

    let rss_peak_mb = sample_process_rss_bytes().map(bytes_to_mb).unwrap_or(0.0);

    Ok(Stage2PreprocessBenchReport {
        width,
        height,
        tilt_input_deg,
        deskew_residual_deg,
        bg_luma_before,
        bg_luma_after,
        pure_white_ratio,
        psnr_before_db: metrics_before.psnr_db,
        psnr_after_db: metrics_after.psnr_db,
        ssim_before: metrics_before.ssim,
        ssim_after: metrics_after.ssim,
        preprocess_ms,
        rss_peak_mb,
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
                lines: Vec::new(),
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

fn encode_varint_u64(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let mut b = (val & 0x7f) as u8;
        val >>= 7;
        if val != 0 {
            b |= 0x80;
        }
        out.push(b);
        if val == 0 {
            break;
        }
    }
}

fn encode_varint_field(out: &mut Vec<u8>, field: u32, val: u64) {
    encode_varint_u64(out, u64::from(field) << 3);
    encode_varint_u64(out, val);
}

fn encode_bytes_field(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    encode_varint_u64(out, (u64::from(field) << 3) | 2);
    encode_varint_u64(out, data.len() as u64);
    out.extend_from_slice(data);
}

fn encode_onnx_node(inputs: &[&str], outputs: &[&str], op: &str) -> Vec<u8> {
    let mut node = Vec::new();
    for inp in inputs {
        encode_bytes_field(&mut node, 1, inp.as_bytes());
    }
    for outp in outputs {
        encode_bytes_field(&mut node, 2, outp.as_bytes());
    }
    encode_bytes_field(&mut node, 4, op.as_bytes());
    node
}

fn encode_onnx_f32_tensor(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
    let mut tensor = Vec::new();
    for &d in dims {
        encode_varint_field(&mut tensor, 1, d);
    }
    encode_varint_field(&mut tensor, 2, 1); // FLOAT
    encode_bytes_field(&mut tensor, 8, name.as_bytes());
    let mut raw = Vec::with_capacity(values.len() * 4);
    for v in values {
        raw.extend_from_slice(&v.to_le_bytes());
    }
    encode_bytes_field(&mut tensor, 9, &raw);
    tensor
}

fn encode_onnx_value_info_f32(name: &str, dims: &[u64]) -> Vec<u8> {
    let mut shape = Vec::new();
    for &d in dims {
        let mut dim = Vec::new();
        encode_varint_field(&mut dim, 1, d);
        encode_bytes_field(&mut shape, 1, &dim);
    }
    let mut tensor_type = Vec::new();
    encode_varint_field(&mut tensor_type, 1, 1); // FLOAT
    encode_bytes_field(&mut tensor_type, 2, &shape);
    let mut type_proto = Vec::new();
    encode_bytes_field(&mut type_proto, 1, &tensor_type);
    let mut vi = Vec::new();
    encode_bytes_field(&mut vi, 1, name.as_bytes());
    encode_bytes_field(&mut vi, 2, &type_proto);
    vi
}

/// Builds a deterministic multi-layer CNN+MLP ONNX opset-17 workload (`[1, 16, H, W] -> [1, 16]`)
/// with realistic `Identity -> Conv -> Relu -> Conv -> Relu -> GlobalAveragePool -> Flatten -> MatMul -> Add -> Relu -> MatMul -> Identity` layers
/// for measuring ORT `Level3` fusion, operator pruning, and CPU vs hardware EP speedups.
pub fn build_stage8_conv_mlp_benchmark_onnx(height: u64, width: u64) -> Vec<u8> {
    let c_in = 16_usize;
    let c_mid = 32_usize;
    let c_out = 64_usize;
    let classes = 16_usize;

    let det_weights = |len: usize, scale: f32| -> Vec<f32> {
        (0..len)
            .map(|i| (((i * 37 + 13) % 97) as f32 / 97.0 - 0.5) * scale)
            .collect()
    };

    let w_conv1 = encode_onnx_f32_tensor(
        "W_conv1",
        &[c_mid as u64, c_in as u64, 3, 3],
        &det_weights(c_mid * c_in * 9, 0.2),
    );
    let b_conv1 = encode_onnx_f32_tensor("B_conv1", &[c_mid as u64], &det_weights(c_mid, 0.05));
    let w_conv2 = encode_onnx_f32_tensor(
        "W_conv2",
        &[c_out as u64, c_mid as u64, 3, 3],
        &det_weights(c_out * c_mid * 9, 0.15),
    );
    let b_conv2 = encode_onnx_f32_tensor("B_conv2", &[c_out as u64], &det_weights(c_out, 0.05));
    let w_fc1 = encode_onnx_f32_tensor(
        "W_fc1",
        &[c_out as u64, c_out as u64],
        &det_weights(c_out * c_out, 0.25),
    );
    let b_fc1 = encode_onnx_f32_tensor("B_fc1", &[1, c_out as u64], &det_weights(c_out, 0.05));
    let w_fc2 = encode_onnx_f32_tensor(
        "W_fc2",
        &[c_out as u64, classes as u64],
        &det_weights(c_out * classes, 0.25),
    );

    let mut graph = Vec::new();
    for node in [
        encode_onnx_node(&["X"], &["X_id"], "Identity"),
        encode_onnx_node(&["X_id", "W_conv1", "B_conv1"], &["c1"], "Conv"),
        encode_onnx_node(&["c1"], &["r1"], "Relu"),
        encode_onnx_node(&["r1", "W_conv2", "B_conv2"], &["c2"], "Conv"),
        encode_onnx_node(&["c2"], &["r2"], "Relu"),
        encode_onnx_node(&["r2"], &["gap"], "GlobalAveragePool"),
        encode_onnx_node(&["gap"], &["flat"], "Flatten"),
        encode_onnx_node(&["flat", "W_fc1"], &["m1"], "MatMul"),
        encode_onnx_node(&["m1", "B_fc1"], &["a1"], "Add"),
        encode_onnx_node(&["a1"], &["r3"], "Relu"),
        encode_onnx_node(&["r3", "W_fc2"], &["logits_pre"], "MatMul"),
        encode_onnx_node(&["logits_pre"], &["Y"], "Identity"),
    ] {
        encode_bytes_field(&mut graph, 1, &node);
    }

    encode_bytes_field(&mut graph, 2, b"docintel_stage8_conv_mlp");
    for init in [w_conv1, b_conv1, w_conv2, b_conv2, w_fc1, b_fc1, w_fc2] {
        encode_bytes_field(&mut graph, 5, &init);
    }
    encode_bytes_field(
        &mut graph,
        11,
        &encode_onnx_value_info_f32("X", &[1, c_in as u64, height, width]),
    );
    encode_bytes_field(
        &mut graph,
        12,
        &encode_onnx_value_info_f32("Y", &[1, classes as u64]),
    );

    let mut opset = Vec::new();
    encode_bytes_field(&mut opset, 1, b"");
    encode_varint_field(&mut opset, 2, 17);

    let mut model = Vec::new();
    encode_varint_field(&mut model, 1, 8);
    encode_bytes_field(&mut model, 2, b"docintel-bench");
    encode_bytes_field(&mut model, 8, &opset);
    encode_bytes_field(&mut model, 7, &graph);
    model
}

struct ScopedBenchDir(std::path::PathBuf);

impl Drop for ScopedBenchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn median_ms(samples: &mut [f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

/// Runs the Stage 8.2.1 GPU/NPU EP optimization, Level3 graph fusion, reduced-operator pruning,
/// and zero-accuracy-regression validation benchmark (`REQ-PERF-003`).
pub fn run_stage8_ep_and_pruning_benchmark(
    height: u64,
    width: u64,
    iterations: usize,
) -> DocIntelResult<Stage8EpOptimizationReport> {
    let runtime = OrtRuntime::discover()?;
    let cancel = CancelToken::new();

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_root = ScopedBenchDir(std::env::temp_dir().join(format!(
        "docintel_ep_bench_{}_{}",
        std::process::id(),
        stamp
    )));
    std::fs::create_dir_all(&temp_root.0).map_err(|e| {
        docintel_types::DocIntelError::invalid_input(
            "BENCH_TEMPDIR",
            format!("cannot create temp bench dir: {e}"),
        )
    })?;

    let raw_path = temp_root.0.join("conv_mlp_raw.onnx");
    let opt_path = temp_root.0.join("conv_mlp_opt.onnx");
    let onnx_bytes = build_stage8_conv_mlp_benchmark_onnx(height, width);
    std::fs::write(&raw_path, &onnx_bytes).map_err(|e| {
        docintel_types::DocIntelError::invalid_input(
            "BENCH_WRITE_ONNX",
            format!("cannot write temp ONNX model: {e}"),
        )
    })?;

    let graph_opt =
        runtime.optimize_model_graph(&raw_path, &opt_path, &OrtSessionOptions::default())?;
    let opt_bytes = std::fs::read(&opt_path).map_err(|e| {
        docintel_types::DocIntelError::invalid_input(
            "BENCH_READ_OPT_ONNX",
            format!("cannot read optimized ONNX model: {e}"),
        )
    })?;
    let raw_summary = inspect_onnx_bytes(&onnx_bytes)?;
    let opt_summary = inspect_onnx_bytes(&opt_bytes)?;
    let pruning = build_ort_pruning_report(&[raw_summary, opt_summary])?;

    let raw_ref = VerifiedModelRef {
        model_id: "stage8-conv-mlp-raw".to_owned(),
        version: "1.0.0".to_owned(),
        model_path: raw_path,
        expected_sha256: None,
        model_tier: None,
    };
    let opt_ref = VerifiedModelRef {
        model_id: "stage8-conv-mlp-opt".to_owned(),
        version: "1.0.0".to_owned(),
        model_path: opt_path,
        expected_sha256: None,
        model_tier: None,
    };

    let elem_count = 16_usize * height as usize * width as usize;
    let input_vec: Vec<f32> = (0..elem_count)
        .map(|i| ((i % 251) as f32) / 251.0 - 0.5)
        .collect();
    let mut inputs = TensorMap::new();
    inputs.insert(
        "X".to_owned(),
        TensorValue::from_f32(&[1, 16, height as usize, width as usize], input_vec)?,
    );

    let unopt_opts = OrtSessionOptions {
        intra_threads: 1,
        inter_threads: 1,
        enable_graph_optimizations: false,
        enable_memory_pattern: false,
        enable_prepacking: false,
        intra_op_spinning: Some(false),
        ..OrtSessionOptions::default()
    };
    let s_unopt =
        runtime.load_session_with_options(&raw_ref, ExecutionProviderPref::CpuOnly, &unopt_opts)?;
    let baseline_out = runtime.run(s_unopt, inputs.clone(), &cancel)?;
    let mut unopt_samples = Vec::with_capacity(iterations.max(1));
    for _ in 0..iterations.max(1) {
        let t0 = Instant::now();
        let _ = runtime.run(s_unopt, inputs.clone(), &cancel)?;
        unopt_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    runtime.unload_session(s_unopt)?;
    let cpu_unoptimized_ms = median_ms(&mut unopt_samples);

    let opt_opts = OrtSessionOptions::default();
    let s_cpu_opt =
        runtime.load_session_with_options(&opt_ref, ExecutionProviderPref::CpuOnly, &opt_opts)?;
    let cpu_opt_out = runtime.run(s_cpu_opt, inputs.clone(), &cancel)?;
    let mut cpu_opt_samples = Vec::with_capacity(iterations.max(1));
    for _ in 0..iterations.max(1) {
        let t0 = Instant::now();
        let _ = runtime.run(s_cpu_opt, inputs.clone(), &cancel)?;
        cpu_opt_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    runtime.unload_session(s_cpu_opt)?;
    let cpu_optimized_ms = median_ms(&mut cpu_opt_samples);
    let (_, cpu_opt_max_abs_diff, _, _) = compare_tensor_maps(&baseline_out, &cpu_opt_out, 1e-3)?;

    let ep_outcome = runtime.load_session_with_ep_outcome(
        &opt_ref,
        ExecutionProviderPref::Auto,
        &opt_opts,
        Some(&EpWarmupSpec {
            reference_inputs: inputs.clone(),
            warmup_runs: 2,
            bench_runs: 5,
            max_abs_diff_f32: 1e-3,
            max_slowdown_ratio: 100.0,
        }),
        &cancel,
    )?;
    let auto_selected_provider = ep_outcome.active_provider;
    let auto_ep_out = runtime.run(ep_outcome.session_id, inputs.clone(), &cancel)?;
    let mut auto_samples = Vec::with_capacity(iterations.max(1));
    for _ in 0..iterations.max(1) {
        let t0 = Instant::now();
        let _ = runtime.run(ep_outcome.session_id, inputs.clone(), &cancel)?;
        auto_samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    runtime.unload_session(ep_outcome.session_id)?;
    let auto_ep_ms = median_ms(&mut auto_samples);
    let (_, auto_ep_max_abs_diff, _, _) = compare_tensor_maps(&baseline_out, &auto_ep_out, 1e-3)?;

    let rss_peak_mb = sample_process_rss_bytes().map(bytes_to_mb).unwrap_or(0.0);

    let cpu_opt_speedup = if cpu_optimized_ms > 0.0 {
        cpu_unoptimized_ms / cpu_optimized_ms
    } else {
        1.0
    };
    let auto_vs_baseline_speedup = if auto_ep_ms > 0.0 {
        cpu_unoptimized_ms / auto_ep_ms
    } else {
        1.0
    };

    Ok(Stage8EpOptimizationReport {
        auto_selected_provider,
        cpu_unoptimized_ms,
        cpu_optimized_ms,
        auto_ep_ms,
        cpu_opt_speedup,
        auto_vs_baseline_speedup,
        cpu_opt_max_abs_diff,
        auto_ep_max_abs_diff,
        rss_peak_mb,
        graph_opt,
        pruning,
    })
}

/// Runs the Stage 8.4.1 100+ page concurrent & memory-pressure stress benchmark (`REQ-PERF-001`):
/// 1. Executes `total_pages` concurrent scheduled checkpoint tasks via `BoundedJobScheduler`.
/// 2. Restores `total_pages` PNG scan frames sequentially under Tier A (`LowResourceMobile`) caps via `run_batch_restoration`.
/// 3. Builds & renders a `total_pages` structured PDF via Stage 5 `DocumentIr` -> `emit_reconstructed_pdf` -> `PdfiumEngine` + `TileCache` (`4 MiB` eviction stress cap + Tier A `96 MiB` limit).
/// 4. Tracks OS working-set RSS across every stage verifying `rss_peak_mb <= 450 MB` with zero OOM.
pub fn run_stage8_100plus_page_stress_benchmark(
    total_pages: usize,
    frame_w: u32,
    frame_h: u32,
) -> DocIntelResult<Stage8StressReport> {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::for_tier(DeviceTier::LowResourceMobile);
    let pages_count = total_pages.max(100);

    let rss_baseline = sample_process_rss_bytes().unwrap_or(0);
    let mut rss_peak = rss_baseline;
    let mut bump_rss = |sample: Option<u64>| {
        if let Some(v) = sample {
            rss_peak = rss_peak.max(v);
        }
    };

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_root = ScopedBenchDir(std::env::temp_dir().join(format!(
        "docintel_stress_bench_{}_{}",
        std::process::id(),
        stamp
    )));
    let in_dir = temp_root.0.join("in");
    let out_dir = temp_root.0.join("out");
    std::fs::create_dir_all(&in_dir).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("STRESS_MKDIR", format!("{e}"))
    })?;
    std::fs::create_dir_all(&out_dir).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("STRESS_MKDIR", format!("{e}"))
    })?;

    // 1. Bounded multi-worker SQLite checkpoint stress across `pages_count` pages
    let db = docintel_core::storage::LocalDatabase::open_in_memory()?;
    let scheduler = docintel_core::BoundedJobScheduler::new(docintel_core::SchedulerConfig::new(
        DeviceTier::StandardMobileOrLaptop,
        8,
        false,
    ));
    let job_id = docintel_types::JobId("stress_100p_sched".to_owned());
    let monitor = docintel_core::OsPowerMonitor;
    let sched_rep = scheduler.run_pages_with_power_monitor(
        &db,
        &job_id,
        "stress_checkpoint",
        u32::try_from(pages_count).unwrap_or(u32::MAX),
        &cancel,
        &monitor,
        Some(std::time::Duration::ZERO),
        |_| {},
        |_page_idx, _token| Ok(()),
    )?;
    bump_rss(sample_process_rss_bytes());

    // 2. Build one noisy PNG template + batch of `pages_count` Tier A restoration inputs
    let template_img = synth_textured_scan_rgb(frame_w, frame_h)?;
    let template_png = encode_image_bytes(&template_img, ImageFormatKind::Png, 90)?;
    drop(template_img);
    let mut batch_items = Vec::with_capacity(pages_count);
    for i in 0..pages_count {
        let in_path = in_dir.join(format!("page_{i:04}.png"));
        let out_path = out_dir.join(format!("page_{i:04}_restored.png"));
        std::fs::write(&in_path, &template_png).map_err(|e| {
            docintel_types::DocIntelError::invalid_input("STRESS_WRITE_PNG", format!("{e}"))
        })?;
        batch_items.push(BatchImageItem {
            id: format!("p-{i:04}"),
            input_path: in_path,
            output_path: out_path,
            config_override: None,
        });
    }
    drop(template_png);

    let batch_cfg = BatchRestorationConfig {
        default_config: RestorationConfig::default(),
        tier: DeviceTier::LowResourceMobile,
        limits,
        max_workers: 1,
        default_output_format: ImageFormatKind::Png,
        jpeg_quality: 90,
        fail_fast: true,
    };
    let t_batch = Instant::now();
    let batch_summary = run_batch_restoration(&batch_items, &batch_cfg, &cancel, None)?;
    let batch_restore_ms = t_batch.elapsed().as_secs_f64() * 1000.0;
    bump_rss(sample_process_rss_bytes());

    // 3. Reconstruct a real `pages_count`-page DocumentIr -> PDF + DOCX under Tier A caps
    let mut ir_pages = Vec::with_capacity(pages_count);
    for p_idx in 0..pages_count {
        let p_u32 = u32::try_from(p_idx).unwrap_or(u32::MAX);
        let h_bbox = NormalizedBBox::new(0.08, 0.08, 0.92, 0.14)?;
        let p_bbox = NormalizedBBox::new(0.08, 0.18, 0.92, 0.34)?;
        let conf_h = Confidence::new(0.99)?;
        let conf_p = Confidence::new(0.98)?;
        ir_pages.push(PageIr {
            index: PageIndex(p_u32),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            blocks: vec![
                BlockIr {
                    reading_order: 0,
                    bbox: h_bbox,
                    confidence: conf_h,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: format!("Stress Benchmark Page {}", p_idx + 1),
                            bbox: h_bbox,
                            confidence: conf_h,
                            provenance: Provenance::RecoveredDirect,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                },
                BlockIr {
                    reading_order: 1,
                    bbox: p_bbox,
                    confidence: conf_p,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: format!(
                                "Stage 8.4.1 memory-pressure validation body text on page {}.",
                                p_idx + 1
                            ),
                            bbox: p_bbox,
                            confidence: conf_p,
                            provenance: Provenance::RecoveredDirect,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                },
            ],
        });
    }
    let ir = DocumentIr {
        schema_version: CURRENT_IR_SCHEMA_VERSION,
        doc_id: DocumentId("stage8_stress_100plus".to_owned()),
        metadata: DocumentMetadata {
            title: Some("Stage 8.4.1 100+ Page Stress Document".to_owned()),
            ..DocumentMetadata::default()
        },
        pages: ir_pages,
    };

    let t_rec = Instant::now();
    let solved = solve_document_layout(&ir, None, &PageLayoutConfig::default(), &limits, &cancel)?;
    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let pdf_artifact = emit_reconstructed_pdf(
        &solved,
        None,
        &catalog,
        None,
        &PdfEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let _docx_artifact = emit_reconstructed_docx(
        &solved,
        None,
        None,
        &DocxEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let reconstruct_emit_ms = t_rec.elapsed().as_secs_f64() * 1000.0;
    drop(_docx_artifact);
    drop(solved);
    drop(ir);
    bump_rss(sample_process_rss_bytes());

    let stress_pdf_path = temp_root.0.join("stress_100plus.pdf");
    std::fs::write(&stress_pdf_path, &pdf_artifact.pdf_bytes).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("STRESS_WRITE_PDF", format!("{e}"))
    })?;
    drop(pdf_artifact);

    // 4. Render all `pages_count` pages through PDFium + bounded `TileCache` (using tight 2 MiB budget to force real LRU evictions across 100+ pages!)
    let (pdf_render_ms, tile_cache_peak_bytes, tile_cache_evictions) =
        match PdfiumEngine::discover() {
            Ok(engine) => {
                let engine_arc = std::sync::Arc::new(engine);
                let handle = engine_arc.open(&stress_pdf_path, &limits)?;
                let tight_cache_bytes = 2 * 1024 * 1024;
                let cache_arc = std::sync::Arc::new(TileCache::new(tight_cache_bytes)?);
                let renderer = TiledPdfRenderer::new(engine_arc, cache_arc.clone());
                let mut peak_cache_bytes = 0_usize;

                let t_pdf = Instant::now();
                for p_idx in 0..pages_count {
                    let page = PageIndex(u32::try_from(p_idx).unwrap_or(u32::MAX));
                    let grid = renderer.page_grid(&handle, page, 150, 512)?;
                    for coord in grid.all_tiles() {
                        let _ = renderer.render_tile_cached(&handle, &grid, coord, &cancel)?;
                    }
                    let st = cache_arc.stats();
                    peak_cache_bytes = peak_cache_bytes.max(st.resident_bytes);
                    if p_idx % 10 == 0 {
                        bump_rss(sample_process_rss_bytes());
                    }
                }
                let ms = t_pdf.elapsed().as_secs_f64() * 1000.0;
                let stats = cache_arc.stats();
                (ms, peak_cache_bytes, stats.evictions)
            }
            Err(_) => (0.0, 0, 0),
        };

    let rss_end = sample_process_rss_bytes().unwrap_or(rss_baseline);
    bump_rss(Some(rss_end));

    Ok(Stage8StressReport {
        total_pages: pages_count,
        rss_baseline_mb: bytes_to_mb(rss_baseline),
        rss_peak_mb: bytes_to_mb(rss_peak),
        rss_end_mb: bytes_to_mb(rss_end),
        batch_succeeded: batch_summary.succeeded_count,
        batch_restore_ms,
        pdf_render_ms,
        tile_cache_peak_bytes,
        tile_cache_evictions,
        reconstruct_emit_ms,
        scheduled_pages_completed: sched_rep.base.newly_processed_pages,
    })
}

/// Measured Subphase `4.2.1` efficiency benchmark covering bounded tile/bitmap pressure eviction,
/// cached adaptive EP selection, thermal/CPU throttling, and live process RSS (`REQ-PERF-001`..`004`).
#[derive(Debug, Clone, PartialEq)]
pub struct Stage4EfficiencyReport {
    /// Bytes resident in the 351-page `TileCache` before windowed/pressure eviction.
    pub tile_bytes_before: usize,
    /// Bytes resident after `evict_far_pages(keep_radius = 4)`.
    pub tile_bytes_after_window: usize,
    /// Bytes resident after elevated RSS trim (`trim_to_budget_pct(25)`).
    pub tile_bytes_after_pressure: usize,
    /// Elapsed milliseconds for both eviction passes combined.
    pub eviction_elapsed_ms: f64,
    /// Fastest parity-verified EP cached by `OrtRuntime::run_ep_micro_benchmark`.
    pub cached_best_ep: ExecutionProviderKind,
    /// EP selected under nominal conditions.
    pub nominal_ep: ExecutionProviderPref,
    /// EP selected under serious thermal/RSS throttling.
    pub throttled_ep: ExecutionProviderPref,
    /// Model tier selected under nominal vs throttled conditions.
    pub throttled_model_tier: ModelTierPref,
    /// Intra-op thread cap under nominal conditions.
    pub nominal_ort_threads: usize,
    /// Intra-op thread cap under throttled conditions.
    pub throttled_ort_threads: usize,
    /// Worker cap computed by `evaluate_power_thermal_policy` under Serious thermal state.
    pub serious_max_workers: usize,
    /// Cooldown duration (ms) under Serious thermal state.
    pub serious_cooldown_ms: u64,
    /// Live process resident working-set memory in MiB.
    pub rss_peak_mb: f64,
}

/// Runs the Stage `4.2.1` peak RSS, tile eviction, adaptive EP, and thermal throttling benchmark.
pub fn run_stage4_2_1_efficiency_benchmark() -> DocIntelResult<Stage4EfficiencyReport> {
    let rss_start = sample_process_rss_bytes().unwrap_or(0);
    let mut rss_peak = rss_start;

    // 1. 351-page TileCache rapid jump & pressure eviction benchmark (`4096 B` synthetic tiles).
    let cache = TileCache::for_tier(DeviceTier::LowResourceMobile);
    let tile_buf = std::sync::Arc::new(RgbaImageBuffer {
        width: 32,
        height: 32,
        pixels_rgba: vec![255; 4096],
    });
    for p_idx in 0_u32..351 {
        let k = TileKey {
            document_key: 0x0421_u128,
            page_index: PageIndex(p_idx),
            dpi: 150,
            col: 0,
            row: 0,
            tile_size_px: 512,
        };
        let _ = cache.insert(k, std::sync::Arc::clone(&tile_buf));
    }
    let tile_bytes_before = cache.stats().resident_bytes;

    let t_evict = Instant::now();
    let _ = cache.evict_far_pages(0x0421_u128, 175, 4);
    let tile_bytes_after_window = cache.stats().resident_bytes;
    let _ = cache.trim_to_bytes(tile_bytes_after_window / 4);
    let tile_bytes_after_pressure = cache.stats().resident_bytes;
    let eviction_elapsed_ms = t_evict.elapsed().as_secs_f64() * 1000.0;

    if let Some(cur) = sample_process_rss_bytes() {
        rss_peak = rss_peak.max(cur);
    }

    // 2. Adaptive EP micro-benchmark cache & power/RSS throttling check.
    let runtime = OrtRuntime::discover()?;
    let cancel = CancelToken::new();
    let ep_report = runtime.run_ep_micro_benchmark(ExecutionProviderPref::Auto, None, &cancel)?;
    let cached_best_ep = runtime.cached_best_ep().unwrap_or(ep_report.best_ep);
    let (nominal_ep, _, nominal_ort_threads) = runtime.recommend_adaptive_ep_and_tier(
        ExecutionProviderPref::Auto,
        false,
        Some(64),
        &AdaptiveModelPolicy::default(),
    );
    let (throttled_ep, throttled_model_tier, throttled_ort_threads) = runtime
        .recommend_adaptive_ep_and_tier(
            ExecutionProviderPref::Auto,
            true,
            Some(360),
            &AdaptiveModelPolicy::default(),
        );

    // 3. Thermal/battery/RSS policy sweep via `docintel-core::power`.
    let serious = DevicePowerSnapshot {
        thermal_state: ThermalState::Serious,
        max_temp_celsius: Some(85.0),
        process_rss_bytes: Some(360 * 1024 * 1024),
        ..DevicePowerSnapshot::default()
    };
    let decision = evaluate_power_thermal_policy(&serious, DeviceTier::HighSpecDesktop, 8, None);
    debug_assert_eq!(decision.memory_pressure, MemoryPressureLevel::Normal);

    if let Some(cur) = sample_process_rss_bytes() {
        rss_peak = rss_peak.max(cur);
    }

    Ok(Stage4EfficiencyReport {
        tile_bytes_before,
        tile_bytes_after_window,
        tile_bytes_after_pressure,
        eviction_elapsed_ms,
        cached_best_ep,
        nominal_ep,
        throttled_ep,
        throttled_model_tier,
        nominal_ort_threads,
        throttled_ort_threads,
        serious_max_workers: decision.max_workers,
        serious_cooldown_ms: u64::try_from(decision.inter_page_cooldown.as_millis()).unwrap_or(50),
        rss_peak_mb: bytes_to_mb(rss_peak),
    })
}

/// Measured Stage `8.1.1` multi-threaded page OCR + ORT session pool + cache benchmark report.
#[derive(Debug, Clone, PartialEq)]
pub struct Stage8OcrPoolBenchReport {
    /// Number of scanned PDF pages processed.
    pub pages_count: usize,
    /// Width of each benchmark page in pixels.
    pub width: u32,
    /// Height of each benchmark page in pixels.
    pub height: u32,
    /// Logical CPU core count detected on host.
    pub logical_cores: u32,
    /// Elapsed wall time (`ms`) using single-threaded execution (`worker_threads=1`, `max_pool_replicas=1`).
    pub seq_elapsed_ms: f64,
    /// Sequential throughput (`pages/s`).
    pub seq_pages_per_sec: f64,
    /// Elapsed wall time (`ms`) using adaptive worker pool + pooled ORT sessions.
    pub par_elapsed_ms: f64,
    /// Parallel throughput (`pages/s`).
    pub par_pages_per_sec: f64,
    /// Multi-threaded wall-clock speedup factor (`seq_elapsed_ms / par_elapsed_ms`).
    pub speedup: f64,
    /// Elapsed wall time (`ms`) on warm SQLite `SHA-256` `ocr_page_cache` re-run.
    pub cached_elapsed_ms: f64,
    /// SQLite `SHA-256` cache hits observed on warm re-run.
    pub cache_hits: u32,
    /// Active pooled ORT session replicas created during parallel execution.
    pub ort_active_replicas: usize,
    /// Maximum pool replicas permitted for this ORT session pool.
    pub ort_max_replicas: usize,
    /// Peak simultaneous in-flight ORT inference calls observed.
    pub ort_peak_in_flight: usize,
    /// Total ORT checkouts served from warm pooled replicas.
    pub ort_pool_hits: u64,
    /// Total ORT replicas instantiated.
    pub ort_replicas_created: u64,
    /// OS process peak resident working set (`MiB`) sampled across the benchmark.
    pub rss_peak_mb: f64,
}

/// Runs the Stage `8.1.1` sequential vs. multi-threaded PDF OCR + ONNX Runtime session pool +
/// SQLite `ocr_page_cache` benchmark under Tier A RSS monitoring.
pub fn run_stage8_1_1_ocr_pool_benchmark(
    pages_count: usize,
    width: u32,
    height: u32,
) -> DocIntelResult<Stage8OcrPoolBenchReport> {
    let pages_count = pages_count.max(2);
    let rss_start = sample_process_rss_bytes().unwrap_or(0);
    let mut rss_peak = rss_start;
    let limits = ResourceLimits::desktop_default();
    let cancel = CancelToken::new();

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_root = ScopedBenchDir(std::env::temp_dir().join(format!(
        "docintel_stage8_ocr_pool_{}_{}",
        std::process::id(),
        stamp
    )));
    std::fs::create_dir_all(&temp_root.0).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("POOL_BENCH_MKDIR", format!("{e}"))
    })?;

    let runtime = std::sync::Arc::new(OrtRuntime::discover()?);
    let opt_path = temp_root.0.join("pool_conv_mlp.onnx");
    let raw_path = temp_root.0.join("pool_conv_mlp_raw.onnx");
    let onnx_bytes = build_stage8_conv_mlp_benchmark_onnx(64, 64);
    std::fs::write(&raw_path, &onnx_bytes).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("POOL_BENCH_WRITE_ONNX", format!("{e}"))
    })?;
    let _ = runtime.optimize_model_graph(&raw_path, &opt_path, &OrtSessionOptions::default())?;
    let opt_ref = VerifiedModelRef {
        model_id: "stage8-ocr-pool-probe".to_owned(),
        version: "1.0.0".to_owned(),
        model_path: opt_path,
        expected_sha256: None,
        model_tier: None,
    };

    // Synthesize `pages_count` unique degraded warm-paper A4-proportion scanned PDF pages.
    let mut page_rasters: Vec<Vec<u8>> = Vec::with_capacity(pages_count);
    let template = synth_textured_scan_rgb(width, height)?;
    for idx in 0..pages_count {
        let mut rgb = template.data.clone();
        // Vary top-corner index strip per page cleanly so every page hashes distinctly when cached.
        let stride = (width as usize) * 3;
        for row in 0..4usize {
            let off = row * stride + (idx + 1) * 6;
            if off + 2 < rgb.len() {
                rgb[off] = 28;
                rgb[off + 1] = 28;
                rgb[off + 2] = 32;
            }
        }
        page_rasters.push(rgb);
    }
    drop(template);
    let raster_refs: Vec<SearchableRasterPage<'_>> = page_rasters
        .iter()
        .map(|rgb| SearchableRasterPage {
            rgb_bytes: rgb,
            width_px: width,
            height_px: height,
            dpi: 150.0,
            words: &[],
        })
        .collect();
    let src_pdf_bytes = build_searchable_pdf_from_rgb_pages(&raster_refs, &cancel)?;
    drop(page_rasters);
    let src_pdf_path = temp_root.0.join("scanned_book.pdf");
    std::fs::write(&src_pdf_path, &src_pdf_bytes).map_err(|e| {
        docintel_types::DocIntelError::invalid_input("POOL_BENCH_WRITE_PDF", format!("{e}"))
    })?;
    drop(src_pdf_bytes);

    let probe_tensor = TensorValue::from_f32(
        &[1, 16, 64, 64],
        (0..(16 * 64 * 64))
            .map(|i| ((i % 251) as f32) / 251.0 - 0.5)
            .collect(),
    )?;

    struct PooledOrtBenchEngine {
        runtime: std::sync::Arc<OrtRuntime>,
        session_id: docintel_ai::SessionId,
        probe_tensor: TensorValue,
    }
    impl ocr::OcrEngine for PooledOrtBenchEngine {
        fn engine_id(&self) -> &'static str {
            "stage8_pooled_ort_bench_v1"
        }

        fn prewarm_for_workers(&self, workers: usize) {
            let c = CancelToken::new();
            let _ = self
                .runtime
                .prewarm_session_replicas(self.session_id, workers, &c);
        }

        fn recognize_page(
            &self,
            _img: &ImageBuffer,
            opts: &ocr::OcrOptions,
            cancel: &CancelToken,
        ) -> DocIntelResult<ocr::PageOcrResult> {
            let mut inputs = TensorMap::new();
            inputs.insert("X".to_owned(), self.probe_tensor.clone());
            let _out = self.runtime.run(self.session_id, inputs, cancel)?;
            let bbox = NormalizedBBox::new(0.08, 0.12, 0.88, 0.18)?;
            let conf = Confidence::new(0.95)?;
            let words = vec![ocr::OcrWord {
                text: "DocumentIntelligence".to_owned(),
                bbox,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                uncertain: false,
                handwriting_suspected: false,
            }];
            let line = ocr::OcrLine {
                text: "DocumentIntelligence".to_owned(),
                words,
                bbox,
                confidence: conf,
                reading_order: 0,
                uncertain: false,
            };
            let block = ocr::OcrBlock {
                block_id: "b0".to_owned(),
                kind: ocr::OcrBlockKind::Text,
                lines: vec![line],
                bbox,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            };
            Ok(ocr::PageOcrResult {
                page_index: PageIndex(0),
                engine_id: self.engine_id().to_owned(),
                languages_applied: opts.languages.clone(),
                full_text: "DocumentIntelligence".to_owned(),
                blocks: vec![block],
                tables: Vec::new(),
                formulas: Vec::new(),
                mean_confidence: conf,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: ocr::UncertaintyReport::default(),
                elapsed_ms: 0.0,
                provenance: Provenance::RecoveredOcr,
            })
        }
    }

    // 1. Sequential baseline: 1 page worker + 1 ORT session replica.
    let seq_opts = OrtSessionOptions {
        max_pool_replicas: 1,
        ..OrtSessionOptions::default()
    };
    let seq_sid =
        runtime.load_session_with_options(&opt_ref, ExecutionProviderPref::CpuOnly, &seq_opts)?;
    let seq_engine = PooledOrtBenchEngine {
        runtime: std::sync::Arc::clone(&runtime),
        session_id: seq_sid,
        probe_tensor: probe_tensor.clone(),
    };
    let mut seq_req =
        pdf_ocr::PdfOcrRequest::new(src_pdf_path.clone(), temp_root.0.join("out_seq"));
    seq_req.render_dpi = 150;
    seq_req.worker_threads = 1;
    seq_req.device_tier_hint = Some(DeviceTier::HighSpecDesktop);
    seq_req.validate_outputs = false;

    let t_seq = Instant::now();
    let _seq_art =
        pdf_ocr::run_pdf_ocr_service(&seq_req, &seq_engine, None, &limits, &cancel, |_| {})?;
    let seq_elapsed_ms = t_seq.elapsed().as_secs_f64() * 1000.0;
    let seq_pages_per_sec = pages_count as f64 / (seq_elapsed_ms / 1000.0).max(1e-6);
    if let Some(cur) = sample_process_rss_bytes() {
        rss_peak = rss_peak.max(cur);
    }
    runtime.unload_session(seq_sid)?;

    // 2. Pooled Parallel Run: adaptive CPU worker pool + pooled ORT session replicas.
    let par_opts = OrtSessionOptions {
        max_pool_replicas: 0,
        ..OrtSessionOptions::default()
    };
    let par_sid =
        runtime.load_session_with_options(&opt_ref, ExecutionProviderPref::CpuOnly, &par_opts)?;
    let par_engine = PooledOrtBenchEngine {
        runtime: std::sync::Arc::clone(&runtime),
        session_id: par_sid,
        probe_tensor,
    };
    let db = storage::LocalDatabase::open_in_memory()?;
    let mut par_req = pdf_ocr::PdfOcrRequest::new(src_pdf_path, temp_root.0.join("out_par"));
    par_req.render_dpi = 150;
    par_req.worker_threads = 0;
    par_req.device_tier_hint = Some(DeviceTier::HighSpecDesktop);
    par_req.validate_outputs = false;

    let t_par = Instant::now();
    let _par_art =
        pdf_ocr::run_pdf_ocr_service(&par_req, &par_engine, Some(&db), &limits, &cancel, |_| {})?;
    let par_elapsed_ms = t_par.elapsed().as_secs_f64() * 1000.0;
    let par_pages_per_sec = pages_count as f64 / (par_elapsed_ms / 1000.0).max(1e-6);
    if let Some(cur) = sample_process_rss_bytes() {
        rss_peak = rss_peak.max(cur);
    }
    let pool_stats = runtime.session_pool_stats(par_sid)?;

    // 3. Warm SQLite SHA-256 cached re-run.
    par_req.output_dir = temp_root.0.join("out_cached");
    let t_cached = Instant::now();
    let cached_art =
        pdf_ocr::run_pdf_ocr_service(&par_req, &par_engine, Some(&db), &limits, &cancel, |_| {})?;
    let cached_elapsed_ms = t_cached.elapsed().as_secs_f64() * 1000.0;
    if let Some(cur) = sample_process_rss_bytes() {
        rss_peak = rss_peak.max(cur);
    }
    runtime.unload_session(par_sid)?;

    let logical_cores = std::thread::available_parallelism()
        .map(|n| u32::try_from(n.get()).unwrap_or(1))
        .unwrap_or(1);

    Ok(Stage8OcrPoolBenchReport {
        pages_count,
        width,
        height,
        logical_cores,
        seq_elapsed_ms,
        seq_pages_per_sec,
        par_elapsed_ms,
        par_pages_per_sec,
        speedup: seq_elapsed_ms / par_elapsed_ms.max(1e-6),
        cached_elapsed_ms,
        cache_hits: cached_art.cache_hits,
        ort_active_replicas: pool_stats.active_replicas,
        ort_max_replicas: pool_stats.max_replicas,
        ort_peak_in_flight: pool_stats.peak_concurrent_in_flight,
        ort_pool_hits: pool_stats.pool_hits,
        ort_replicas_created: pool_stats.replicas_created,
        rss_peak_mb: bytes_to_mb(rss_peak),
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

    #[test]
    fn stage8_ep_optimization_benchmark_preserves_numerical_parity() -> DocIntelResult<()> {
        let rep = run_stage8_ep_and_pruning_benchmark(32, 32, 3)?;
        assert!(rep.graph_opt.nodes_eliminated >= 1);
        assert!(rep.pruning.operator_reduction_pct > 90.0);
        assert!(
            rep.cpu_opt_max_abs_diff <= 1e-4,
            "CPU Level3 drifted by {}",
            rep.cpu_opt_max_abs_diff
        );
        assert!(
            rep.auto_ep_max_abs_diff <= 1e-3,
            "Auto EP drifted by {}",
            rep.auto_ep_max_abs_diff
        );
        Ok(())
    }

    #[test]
    fn stage2_preprocess_benchmark_meets_deskew_white_luma_ssim_and_latency_budgets(
    ) -> DocIntelResult<()> {
        let rep = run_stage2_preprocess_benchmark(360, 480)?;
        assert!(
            rep.deskew_residual_deg < 0.6,
            "deskew residual {:.3} deg >= 0.6",
            rep.deskew_residual_deg
        );
        assert!(
            rep.bg_luma_after >= 250.0,
            "expected clean #FFFFFF paper >= 250, got {:.2}",
            rep.bg_luma_after
        );
        assert!(
            rep.pure_white_ratio >= 0.85,
            "expected >= 85% pure white background, got {:.3}",
            rep.pure_white_ratio
        );
        assert!(
            rep.psnr_after_db > rep.psnr_before_db + 8.0,
            "expected PSNR gain > 8 dB: before={:.2}, after={:.2}",
            rep.psnr_before_db,
            rep.psnr_after_db
        );
        assert!(
            rep.ssim_after > rep.ssim_before + 0.15 && rep.ssim_after >= 0.85,
            "expected SSIM gain: before={:.4}, after={:.4}",
            rep.ssim_before,
            rep.ssim_after
        );
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        assert!(
            rep.rss_peak_mb > 0.0 && rep.rss_peak_mb < 450.0,
            "Stage 2 benchmark RSS {:.2} MB exceeded Tier A cap",
            rep.rss_peak_mb
        );
        Ok(())
    }

    #[test]
    fn stage8_100plus_page_concurrent_stress_completes_under_tier_a_rss_cap() -> DocIntelResult<()>
    {
        let rep = run_stage8_100plus_page_stress_benchmark(105, 160, 120)?;
        assert!(rep.total_pages >= 100);
        assert_eq!(rep.batch_succeeded, rep.total_pages);
        assert_eq!(
            rep.scheduled_pages_completed,
            u32::try_from(rep.total_pages).unwrap_or(u32::MAX)
        );
        if rep.pdf_render_ms > 0.0 {
            assert!(
                rep.tile_cache_peak_bytes <= 2 * 1024 * 1024,
                "TileCache exceeded tight 2 MiB eviction cap: {}",
                rep.tile_cache_peak_bytes
            );
            assert!(
                rep.tile_cache_evictions > 0,
                "Expected LRU evictions over 105 PDF pages in 2 MiB cache"
            );
        }
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        assert!(
            rep.rss_peak_mb > 0.0 && rep.rss_peak_mb < 450.0,
            "105-page stress peak RSS {:.2} MB exceeded Tier A 450 MB cap",
            rep.rss_peak_mb
        );
        Ok(())
    }

    #[test]
    fn stage4_2_1_efficiency_benchmark_enforces_tile_eviction_ep_and_thermal_caps(
    ) -> DocIntelResult<()> {
        let rep = run_stage4_2_1_efficiency_benchmark()?;
        assert!(rep.tile_bytes_before > rep.tile_bytes_after_window);
        assert!(rep.tile_bytes_after_window > rep.tile_bytes_after_pressure);
        assert_eq!(rep.throttled_ep, ExecutionProviderPref::CpuOnly);
        assert_eq!(rep.throttled_model_tier, ModelTierPref::Tiny);
        assert_eq!(rep.throttled_ort_threads, 1);
        assert_eq!(rep.serious_max_workers, 1);
        assert_eq!(rep.serious_cooldown_ms, 50);
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        assert!(
            rep.rss_peak_mb > 0.0 && rep.rss_peak_mb < 450.0,
            "Stage 4.2.1 benchmark RSS {:.2} MB exceeded Tier A cap",
            rep.rss_peak_mb
        );
        Ok(())
    }

    #[test]
    fn stage8_1_1_ocr_pool_benchmark_achieves_parallel_speedup_within_tier_a_rss(
    ) -> DocIntelResult<()> {
        let rep = run_stage8_1_1_ocr_pool_benchmark(8, 360, 480)?;
        assert_eq!(rep.pages_count, 8);
        assert_eq!(rep.cache_hits, 8);
        if rep.logical_cores >= 4 {
            assert!(
                rep.ort_active_replicas >= 2,
                "expected >=2 ORT pool replicas on {}-core host, got {}",
                rep.logical_cores,
                rep.ort_active_replicas
            );
            assert!(
                rep.speedup >= 1.35,
                "expected parallel OCR pool speedup >=1.35x on 8p debug fixture, got {:.2}x ({:.1} ms vs {:.1} ms)",
                rep.speedup,
                rep.seq_elapsed_ms,
                rep.par_elapsed_ms
            );
        }
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        assert!(
            rep.rss_peak_mb > 0.0 && rep.rss_peak_mb < 450.0,
            "Stage 8.1.1 benchmark RSS {:.2} MB exceeded Tier A cap",
            rep.rss_peak_mb
        );
        Ok(())
    }
}

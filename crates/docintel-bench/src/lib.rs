//! Development-only benchmark & RSS memory profiling harness (`PERFORMANCE.md`, `REQ-PERF-002`, `REQ-PERF-005`).

use std::path::Path;
use std::time::Instant;

use docintel_ai::{
    build_ort_pruning_report, compare_tensor_maps, inspect_onnx_bytes, EpWarmupSpec,
    ExecutionProviderKind, ExecutionProviderPref, InferenceRuntime, OrtOptimizedGraphReport,
    OrtPruningConfigReport, OrtRuntime, OrtSessionOptions, TensorMap, TensorValue,
    VerifiedModelRef,
};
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
}

//! CPU benchmarking (`criterion`) and process RSS profiling for `docintel-*` crates.
#![allow(missing_docs)]

use std::path::Path;
use std::time::{Duration, Instant};

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use docintel_image::{
    correct_uneven_illumination, restore_document_tone, sharpen_document_image, ImageBuffer,
    PixelFormat, ShadowRemovalConfig, SharpenConfig, ToneRestorationConfig, ToneRestorationMode,
};
use docintel_pdf::{PdfEngine, PdfiumEngine, RenderRequest};
use docintel_reconstruct::{
    emit_reconstructed_docx, emit_reconstructed_pdf, solve_document_layout, DocxEmitConfig,
    OflFallbackCatalog, PageLayoutConfig, PdfEmitConfig,
};
use docintel_types::{
    BlockIr, BlockKind, CancelToken, Confidence, DocumentId, DocumentIr, DocumentMetadata,
    NormalizedBBox, PageIndex, PageIr, Provenance, ResourceLimits, TextSpan,
    CURRENT_IR_SCHEMA_VERSION,
};

fn synth_doc_frame(width: u32, height: u32) -> Option<ImageBuffer> {
    let mut data = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for y in 0..height {
        for x in 0..width {
            let is_stroke = (y % 48) < 8 && (x % 32) < 12;
            if is_stroke {
                data.extend_from_slice(&[38, 36, 34]);
            } else {
                let shade = 205 + ((x + y) % 35) as u8;
                data.extend_from_slice(&[shade, shade.saturating_sub(8), shade.saturating_sub(24)]);
            }
        }
    }
    ImageBuffer::new(width, height, PixelFormat::Rgb8, data, None).ok()
}

fn bench_image_restoration(c: &mut Criterion) {
    let cancel = CancelToken::new();
    let Some(frame_2k) = synth_doc_frame(1600, 1200) else {
        return;
    };
    let mut group = c.benchmark_group("stage3_image");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(4));

    group.bench_with_input(
        BenchmarkId::new("illumination_correction", "1600x1200"),
        &frame_2k,
        |b, img| {
            b.iter(|| {
                let _ = correct_uneven_illumination(img, &ShadowRemovalConfig::default(), &cancel);
            });
        },
    );

    group.bench_with_input(
        BenchmarkId::new("sauvola_tone_restore", "1600x1200"),
        &frame_2k,
        |b, img| {
            let cfg = ToneRestorationConfig {
                mode: ToneRestorationMode::SauvolaBinarized,
                ..ToneRestorationConfig::default()
            };
            b.iter(|| {
                let _ = restore_document_tone(img, &cfg, &cancel);
            });
        },
    );

    group.bench_with_input(
        BenchmarkId::new("sharpen", "1600x1200"),
        &frame_2k,
        |b, img| {
            b.iter(|| {
                let _ = sharpen_document_image(img, &SharpenConfig::default(), &cancel);
            });
        },
    );

    group.finish();
}

fn bench_pdf_and_reconstruction(c: &mut Criterion) {
    let cancel = CancelToken::new();
    let limits = ResourceLimits::default();
    let sample_pdf = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("corpus")
        .join("clean")
        .join("sample_3page.pdf");

    if sample_pdf.is_file() {
        if let Ok(engine) = PdfiumEngine::discover() {
            if let Ok(handle) = engine.open(&sample_pdf, &limits) {
                let mut group = c.benchmark_group("stage2_pdf_render");
                group.sample_size(10);
                group.measurement_time(Duration::from_secs(3));
                for dpi in [150_u16, 300_u16] {
                    group.bench_with_input(BenchmarkId::new("page0_dpi", dpi), &dpi, |b, &d| {
                        let req = RenderRequest::at_dpi(PageIndex(0), d);
                        b.iter(|| {
                            let _ = engine.render_page(&handle, &req, &cancel);
                        });
                    });
                }
                group.finish();
            }
        }
    }

    let mut pages = Vec::with_capacity(20);
    for p_idx in 0..20_u32 {
        let mut blocks = Vec::new();
        for b_idx in 0..5_u32 {
            let y0 = 0.08 + (b_idx as f32) * 0.16;
            if let (Ok(bbox), Ok(conf)) = (
                NormalizedBBox::new(0.08, y0, 0.92, y0 + 0.10),
                Confidence::new(0.95),
            ) {
                blocks.push(BlockIr {
                    reading_order: b_idx,
                    bbox,
                    confidence: conf,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: format!(
                                "Benchmark paragraph {b_idx} on page {p_idx} validating layout & emit throughput."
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
        doc_id: DocumentId("bench_doc_20p".to_string()),
        metadata: DocumentMetadata {
            title: Some("Stage 8 20-Page Benchmark".to_string()),
            ..DocumentMetadata::default()
        },
        pages,
    };
    if let (Ok(solved), Ok(catalog)) = (
        solve_document_layout(&ir, None, &PageLayoutConfig::default(), &limits, &cancel),
        OflFallbackCatalog::with_builtin_ofl_fallbacks(),
    ) {
        let mut group = c.benchmark_group("stage5_reconstruct_20p");
        group.sample_size(10);
        group.measurement_time(Duration::from_secs(3));
        group.bench_function("docx_20pages", |b| {
            b.iter(|| {
                let _ = emit_reconstructed_docx(
                    &solved,
                    None,
                    None,
                    &DocxEmitConfig::default(),
                    &limits,
                    &cancel,
                );
            });
        });
        group.bench_function("pdf_20pages", |b| {
            b.iter(|| {
                let _ = emit_reconstructed_pdf(
                    &solved,
                    None,
                    &catalog,
                    None,
                    &PdfEmitConfig::default(),
                    &limits,
                    &cancel,
                );
            });
        });
        group.finish();
    }

    let t = Instant::now();
    let _ = t.elapsed();
}

fn bench_onnx_ep_optimization(c: &mut Criterion) {
    let cancel = CancelToken::new();
    let Ok(runtime) = docintel_ai::OrtRuntime::discover() else {
        return;
    };
    let Ok(dir) = tempfile::tempdir() else {
        return;
    };
    let raw_path = dir.path().join("crit_conv_mlp.onnx");
    let opt_path = dir.path().join("crit_conv_mlp.opt.onnx");
    let onnx_bytes = docintel_bench::build_stage8_conv_mlp_benchmark_onnx(64, 64);
    if std::fs::write(&raw_path, &onnx_bytes).is_err() {
        return;
    }
    if runtime
        .optimize_model_graph(
            &raw_path,
            &opt_path,
            &docintel_ai::OrtSessionOptions::default(),
        )
        .is_err()
    {
        return;
    }
    let opt_ref = docintel_ai::VerifiedModelRef {
        model_id: "crit-conv-mlp".to_owned(),
        version: "1.0.0".to_owned(),
        model_path: opt_path,
        expected_sha256: None,
        model_tier: None,
    };
    let elem_count = 16 * 64 * 64;
    let input_vec: Vec<f32> = (0..elem_count)
        .map(|i| ((i % 251) as f32) / 251.0 - 0.5)
        .collect();
    let Ok(tensor) = docintel_ai::TensorValue::from_f32(&[1, 16, 64, 64], input_vec) else {
        return;
    };
    let mut inputs = docintel_ai::TensorMap::new();
    inputs.insert("X".to_owned(), tensor);

    let mut group = c.benchmark_group("stage6_ort_ep");
    group.sample_size(10);
    group.measurement_time(Duration::from_secs(4));

    if let Ok(sess_cpu) = runtime.load_session_with_options(
        &opt_ref,
        docintel_ai::ExecutionProviderPref::CpuOnly,
        &docintel_ai::OrtSessionOptions::default(),
    ) {
        group.bench_function("cpu_level3_64x64_cnn", |b| {
            b.iter(|| {
                let _ =
                    docintel_ai::InferenceRuntime::run(&runtime, sess_cpu, inputs.clone(), &cancel);
            });
        });
        let _ = docintel_ai::InferenceRuntime::unload_session(&runtime, sess_cpu);
    }

    if let Ok(sess_auto) = runtime.load_session_with_options(
        &opt_ref,
        docintel_ai::ExecutionProviderPref::Auto,
        &docintel_ai::OrtSessionOptions::default(),
    ) {
        let ep_label = match docintel_ai::InferenceRuntime::describe_session(&runtime, sess_auto) {
            Ok(desc) => format!("auto_{:?}_64x64_cnn", desc.active_provider),
            Err(_) => "auto_ep_64x64_cnn".to_owned(),
        };
        group.bench_function(&ep_label, |b| {
            b.iter(|| {
                let _ = docintel_ai::InferenceRuntime::run(
                    &runtime,
                    sess_auto,
                    inputs.clone(),
                    &cancel,
                );
            });
        });
        let _ = docintel_ai::InferenceRuntime::unload_session(&runtime, sess_auto);
    }

    group.finish();
}

criterion_group!(
    benches,
    bench_image_restoration,
    bench_pdf_and_reconstruction,
    bench_onnx_ep_optimization
);
criterion_main!(benches);

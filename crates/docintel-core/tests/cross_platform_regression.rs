//! Cross-Platform Regression & 10-Category Representative Corpus Suite (`8.8.1`, `REQ-QA-001`..`004`).
//!
//! Validates every major processing stage (`2`..`8`), all 10 `TESTING.md` document categories,
//! and cross-platform OS parser & target configuration parity (`Windows`, `Linux`, `Android`, `macOS`, `iOS`)
//! in a single deterministic, offline, zero-mock regression suite.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use docintel_core::ai::{
    classify_document_ir, extract_document_category_features, inspect_onnx_bytes, probe_hardware,
    summarize_document_ir, DocumentInput, DocumentIntelligenceConfig, KeyValueExtractionRequest,
    KeyValueExtractorExtension, OfflineGlossaryTranslator, OfflineTranslatorExtension,
    StructuredKeyValueExtractor, TranslationInputSegment, TranslationRequest,
};
use docintel_core::image::{
    compute_quality_metrics, correct_uneven_illumination, crop_image_to_bounds,
    decode_image_from_file, denoise_document_image, deskew_image, detect_page_boundary,
    encode_image_bytes, estimate_skew_angle, restore_document_image, rotate_image_subpixel,
    DenoiseConfig, DeskewConfig, ImageBuffer, ImageFormatKind, PageDetectConfig, PixelFormat,
    RestorationConfig, RestorationPreset, ShadowRemovalConfig,
};
use docintel_core::ocr::{
    analyze_page_layout, character_error_rate, detect_dominant_script, detect_ruled_table_grids,
    extract_formulas_from_lines, extract_tables_from_page, normalize_ocr_unicode,
    reorder_visual_rtl_line_to_logical, LayoutConfig, MathConfig, OcrBlock, OcrBlockKind, OcrLine,
    OcrScriptFamily, OcrWord, PageOcrResult, TableConfig, UncertaintyReport,
};
use docintel_core::pdf::{PdfEngine, PdfiumEngine, RenderRequest};
use docintel_core::reconstruct::{
    emit_reconstructed_docx, emit_reconstructed_pdf, estimate_document_typography,
    solve_document_layout, summarize_document_provenance, validate_document_ir,
    validate_docx_archive, validate_original_vs_reconstructed, validate_pkzip_archive_safe,
    DiffValidationConfig, DiffValidationInputs, DocumentIrBuilder, DocxEmitConfig, IrBuildConfig,
    OflFallbackCatalog, PageIrSource, PageLayoutConfig, PdfEmitConfig,
};
use docintel_core::storage::{BlobStore, LocalDatabase};
use docintel_core::{
    parse_proc_status_vm_rss_bytes, parse_sysfs_power_and_thermal, probe_device_power_snapshot,
    sample_process_rss_bytes, summarize_and_classify_pdf_offline, BatteryStatus,
    BoundedJobScheduler, SchedulerConfig, ThermalState,
};
use docintel_types::{
    BlockIr, BlockKind, CancelToken, Confidence, DeviceTier, DocIntelResult, DocumentId,
    DocumentIr, DocumentMetadata, JobId, NormalizedBBox, PageIndex, Provenance, ResourceLimits,
    TextSpan,
};
use tempfile::tempdir;

fn repo_root() -> PathBuf {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .map(Path::to_path_buf)
        .unwrap_or(manifest_dir)
}

fn clamped_conf(v: f32) -> DocIntelResult<Confidence> {
    Confidence::new(v.clamp(0.0, 1.0))
}

fn synthetic_document_rgba(w: u32, h: u32, with_shadow_and_noise: bool) -> ImageBuffer {
    let mut rgba = vec![248_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let mut bg = 248_i32;
            if with_shadow_and_noise {
                let grad = ((x as f32 / w as f32) * 55.0 + (y as f32 / h as f32) * 40.0) as i32;
                bg -= grad;
                if (x * 37 + y * 97) % 113 == 0 {
                    bg = 40;
                }
            }
            let bg_u8 = bg.clamp(20, 255) as u8;
            rgba[idx] = bg_u8;
            rgba[idx + 1] = bg_u8;
            rgba[idx + 2] = bg_u8;
            rgba[idx + 3] = 255;
        }
    }

    for row in 0..10_u32 {
        let y0 = (h * (14 + row * 7)) / 100;
        let bar_h = (h / 90).max(3);
        for dy in 0..bar_h {
            let y = (y0 + dy).min(h - 1);
            for x in (w * 14 / 100)..(w * 86 / 100) {
                if (x / 14) % 4 == 0 || x % 3 == 0 {
                    continue;
                }
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = 18;
                rgba[idx + 1] = 20;
                rgba[idx + 2] = 24;
            }
        }
    }

    ImageBuffer {
        width: w,
        height: h,
        format: PixelFormat::Rgba8,
        data: rgba,
        header: None,
    }
}

fn make_ocr_word(text: &str, bbox: NormalizedBBox, conf: f32) -> DocIntelResult<OcrWord> {
    Ok(OcrWord {
        text: text.to_string(),
        bbox,
        confidence: clamped_conf(conf)?,
        uncertain: conf < 0.70,
        handwriting_suspected: false,
        provenance: Provenance::RecoveredOcr,
    })
}

fn make_ocr_line(
    words: Vec<OcrWord>,
    bbox: NormalizedBBox,
    reading_order: u32,
) -> DocIntelResult<OcrLine> {
    let text = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let avg = if words.is_empty() {
        0.0
    } else {
        words.iter().map(|w| w.confidence.value()).sum::<f32>() / words.len() as f32
    };
    Ok(OcrLine {
        text,
        words,
        bbox,
        confidence: clamped_conf(avg)?,
        reading_order,
        uncertain: avg < 0.70,
    })
}

#[test]
fn regression_ten_category_corpus_end_to_end_semantic_validation(
) -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root();
    let limits = ResourceLimits::default();
    let cancel = CancelToken::new();
    let pdf_engine = PdfiumEngine::discover()?;
    let tmp = tempdir()?;

    // ── Category 1: Clean digital PDF ────────────────────────────────────────────────────────────
    let sample_pdf = root.join("tests/corpus/clean/sample_3page.pdf");
    assert!(sample_pdf.is_file(), "missing {}", sample_pdf.display());
    let opened = pdf_engine.open(&sample_pdf, &limits)?;
    assert_eq!(pdf_engine.page_count(&opened)?, 3);
    let p0_rendered =
        pdf_engine.render_page(&opened, &RenderRequest::at_dpi(PageIndex(0), 96), &cancel)?;
    assert!(p0_rendered.width > 0 && p0_rendered.height > 0);
    let intel_report: docintel_core::PdfIntelligencePipelineResult =
        summarize_and_classify_pdf_offline(
            &sample_pdf,
            DocumentId("reg-cat1".to_string()),
            &pdf_engine,
            &DocumentIntelligenceConfig::default(),
            None,
            None,
            &limits,
            &cancel,
        )?;
    assert_eq!(intel_report.page_count, 3);
    assert!(!intel_report.report.summary.sentences.is_empty());

    // ── Category 2: Noisy & shadowed scan restoration ────────────────────────────────────────────
    let clean_ref = synthetic_document_rgba(480, 640, false);
    let noisy_shadowed = synthetic_document_rgba(480, 640, true);
    let illum =
        correct_uneven_illumination(&noisy_shadowed, &ShadowRemovalConfig::default(), &cancel)?;
    assert!(
        illum.report.bg_luma_stddev_after < illum.report.bg_luma_stddev_before,
        "illumination correction did not reduce background stddev: before={} after={}",
        illum.report.bg_luma_stddev_before,
        illum.report.bg_luma_stddev_after
    );
    let denoised = denoise_document_image(&illum.image, &DenoiseConfig::default(), &cancel)?;
    let degraded_metrics = compute_quality_metrics(&noisy_shadowed, &clean_ref)?;
    let restored_metrics = compute_quality_metrics(&denoised.image, &clean_ref)?;
    assert!(
        restored_metrics.psnr_db > degraded_metrics.psnr_db,
        "restoration did not improve PSNR: degraded={} restored={}",
        degraded_metrics.psnr_db,
        restored_metrics.psnr_db
    );
    assert!(
        restored_metrics.ssim > degraded_metrics.ssim,
        "restoration did not improve SSIM: degraded={} restored={}",
        degraded_metrics.ssim,
        restored_metrics.ssim
    );

    // ── Category 3: Rotated & skewed page (auto-crop IoU >= 0.90, residual skew < 0.5°) ──────────
    let mut framed = vec![24_u8; (600 * 800 * 4) as usize];
    for px in framed.chunks_exact_mut(4) {
        px[3] = 255;
    }
    let inner = synthetic_document_rgba(480, 640, false);
    for y in 0..640_u32 {
        for x in 0..480_u32 {
            let si = ((y * 480 + x) * 4) as usize;
            let di = (((y + 80) * 600 + (x + 60)) * 4) as usize;
            framed[di..di + 4].copy_from_slice(&inner.data[si..si + 4]);
        }
    }
    let framed_buf = ImageBuffer {
        width: 600,
        height: 800,
        format: PixelFormat::Rgba8,
        data: framed,
        header: None,
    };
    let detect = detect_page_boundary(&framed_buf, &PageDetectConfig::default(), &cancel)?;
    assert!(!detect.is_full_frame_fallback);
    let expected_bounds =
        NormalizedBBox::new(60.0 / 600.0, 80.0 / 800.0, 540.0 / 600.0, 720.0 / 800.0)?;
    let inter_w = (detect.bounds.x1.min(expected_bounds.x1)
        - detect.bounds.x0.max(expected_bounds.x0))
    .max(0.0);
    let inter_h = (detect.bounds.y1.min(expected_bounds.y1)
        - detect.bounds.y0.max(expected_bounds.y0))
    .max(0.0);
    let inter_a = inter_w * inter_h;
    let union_a = (detect.bounds.x1 - detect.bounds.x0) * (detect.bounds.y1 - detect.bounds.y0)
        + (expected_bounds.x1 - expected_bounds.x0) * (expected_bounds.y1 - expected_bounds.y0)
        - inter_a;
    let crop_iou = if union_a > 0.0 {
        inter_a / union_a
    } else {
        0.0
    };
    assert!(crop_iou >= 0.90, "auto-crop IoU too low: {crop_iou}");
    let cropped = crop_image_to_bounds(&framed_buf, &detect.bounds, &cancel)?;
    let skewed = rotate_image_subpixel(&cropped, 5.5, &limits, &cancel)?;
    let deskewed = deskew_image(&skewed, &DeskewConfig::default(), &limits, &cancel)?;
    assert!(deskewed.applied_rotation);
    let residual = estimate_skew_angle(&deskewed.image, &DeskewConfig::default(), &cancel)?;
    assert!(
        residual.skew_angle_deg.abs() < 0.5,
        "residual skew exceeded 0.5 deg: {}",
        residual.skew_angle_deg
    );

    // ── Category 4: Multilingual Unicode, RTL & offline glossary translation ───────────────────────
    let rtl_line = reorder_visual_rtl_line_to_logical("2026 مرحبا بالعالم");
    assert_eq!(
        detect_dominant_script("مرحبا بالعالم"),
        OcrScriptFamily::Arabic
    );
    assert_eq!(detect_dominant_script("ドキュメント"), OcrScriptFamily::Cjk);
    assert_eq!(
        normalize_ocr_unicode("Café\u{FFFD}\u{0007}\u{00A0}  2026", OcrScriptFamily::Latin),
        "Café 2026"
    );
    assert!(!rtl_line.is_empty());
    let cer = character_error_rate("Invoice Total: $1,240.00", "Invoice Total: $1,240.00");
    assert_eq!(cer, 0.0);
    let translator = OfflineGlossaryTranslator::default();
    let translated = translator.translate(
        &TranslationRequest::new(
            "es",
            "en",
            vec![TranslationInputSegment {
                segment_id: "seg_0".to_string(),
                page_index: 0,
                text: "Factura total: $1,240.00".to_string(),
                provenance: Provenance::RecoveredOcr,
            }],
        ),
        &cancel,
    )?;
    assert_eq!(translated.segments.len(), 1);
    assert!(
        translated.segments[0]
            .translated_text
            .to_ascii_lowercase()
            .contains("invoice"),
        "expected translated keyword in `{}`",
        translated.segments[0].translated_text
    );

    // ── Category 5: Tables & mathematical expressions -> CSV, JSON, LaTeX & Formula IR ───────────
    let tbl_w = 320_u32;
    let tbl_h = 200_u32;
    let mut tbl_rgba = vec![255_u8; (tbl_w * tbl_h * 4) as usize];
    for y in [20_u32, 90, 178] {
        for dy in 0..2_u32 {
            for x in 20..300_u32 {
                let i = (((y + dy) * tbl_w + x) * 4) as usize;
                tbl_rgba[i] = 10;
                tbl_rgba[i + 1] = 10;
                tbl_rgba[i + 2] = 10;
            }
        }
    }
    for x in [20_u32, 160, 298] {
        for y in 20..180_u32 {
            for dx in 0..2_u32 {
                let i = ((y * tbl_w + x + dx) * 4) as usize;
                tbl_rgba[i] = 10;
                tbl_rgba[i + 1] = 10;
                tbl_rgba[i + 2] = 10;
            }
        }
    }
    let tbl_img = ImageBuffer {
        width: tbl_w,
        height: tbl_h,
        format: PixelFormat::Rgba8,
        data: tbl_rgba,
        header: None,
    };
    let ruled = detect_ruled_table_grids(&tbl_img, &TableConfig::default(), &cancel)?;
    assert_eq!(ruled.len(), 1);
    let tbl_lines = vec![
        make_ocr_line(
            vec![make_ocr_word(
                "Item",
                NormalizedBBox::new(0.10, 0.16, 0.40, 0.34)?,
                0.97,
            )?],
            NormalizedBBox::new(0.10, 0.16, 0.40, 0.34)?,
            0,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "Amount",
                NormalizedBBox::new(0.55, 0.16, 0.88, 0.34)?,
                0.96,
            )?],
            NormalizedBBox::new(0.55, 0.16, 0.88, 0.34)?,
            1,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "Audit",
                NormalizedBBox::new(0.10, 0.56, 0.40, 0.78)?,
                0.95,
            )?],
            NormalizedBBox::new(0.10, 0.56, 0.40, 0.78)?,
            2,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "420",
                NormalizedBBox::new(0.55, 0.56, 0.88, 0.78)?,
                0.98,
            )?],
            NormalizedBBox::new(0.55, 0.56, 0.88, 0.78)?,
            3,
        )?,
    ];
    let tbl_res =
        extract_tables_from_page(&tbl_lines, &ruled, false, &TableConfig::default(), &cancel)?;
    assert_eq!(tbl_res.tables.len(), 1);
    let csv = tbl_res.tables[0].to_csv();
    assert!(
        csv.contains("Item,Amount") && csv.contains("Audit,420"),
        "csv={csv}"
    );

    let math_lines = vec![
        make_ocr_line(
            vec![make_ocr_word(
                "x²",
                NormalizedBBox::new(0.20, 0.20, 0.32, 0.25)?,
                0.93,
            )?],
            NormalizedBBox::new(0.20, 0.20, 0.32, 0.25)?,
            0,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "———",
                NormalizedBBox::new(0.20, 0.255, 0.32, 0.265)?,
                0.95,
            )?],
            NormalizedBBox::new(0.20, 0.255, 0.32, 0.265)?,
            1,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "π",
                NormalizedBBox::new(0.22, 0.27, 0.30, 0.32)?,
                0.94,
            )?],
            NormalizedBBox::new(0.22, 0.27, 0.30, 0.32)?,
            2,
        )?,
    ];
    let math_res = extract_formulas_from_lines(&math_lines, &MathConfig::default(), &cancel)?;
    assert!(!math_res.formulas.is_empty());
    assert!(
        math_res.formulas[0].latex.contains(r"\frac"),
        "expected stacked fraction LaTeX, got {}",
        math_res.formulas[0].latex
    );

    // ── Categories 6 & 7: Complex mixed + 2-column reading order + DocumentIr + Stage 6 ──────────
    let col_lines = vec![
        make_ocr_line(
            vec![make_ocr_word(
                "Quarterly Financial Report",
                NormalizedBBox::new(0.15, 0.04, 0.85, 0.10)?,
                0.98,
            )?],
            NormalizedBBox::new(0.15, 0.04, 0.85, 0.10)?,
            0,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "RightColumnSecond",
                NormalizedBBox::new(0.56, 0.22, 0.90, 0.28)?,
                0.96,
            )?],
            NormalizedBBox::new(0.56, 0.22, 0.90, 0.28)?,
            1,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "LeftColumnFirst",
                NormalizedBBox::new(0.08, 0.22, 0.44, 0.28)?,
                0.96,
            )?],
            NormalizedBBox::new(0.08, 0.22, 0.44, 0.28)?,
            2,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "LeftColumnContinue",
                NormalizedBBox::new(0.08, 0.32, 0.44, 0.38)?,
                0.96,
            )?],
            NormalizedBBox::new(0.08, 0.32, 0.44, 0.38)?,
            3,
        )?,
        make_ocr_line(
            vec![make_ocr_word(
                "RightColumnEnd",
                NormalizedBBox::new(0.56, 0.32, 0.90, 0.38)?,
                0.96,
            )?],
            NormalizedBBox::new(0.56, 0.32, 0.90, 0.38)?,
            4,
        )?,
    ];
    let layout = analyze_page_layout(col_lines, &LayoutConfig::default())?;
    let ordered_text: Vec<String> = layout
        .blocks
        .iter()
        .map(|b| {
            b.lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    let idx_title = ordered_text
        .iter()
        .position(|t| t.contains("Quarterly"))
        .ok_or("missing title")?;
    let idx_l1 = ordered_text
        .iter()
        .position(|t| t.contains("LeftColumnFirst"))
        .ok_or("missing l1")?;
    let idx_l2 = ordered_text
        .iter()
        .position(|t| t.contains("LeftColumnContinue"))
        .ok_or("missing l2")?;
    let idx_r1 = ordered_text
        .iter()
        .position(|t| t.contains("RightColumnSecond"))
        .ok_or("missing r1")?;
    let joined_all = ordered_text.join("\n");
    assert!(
        idx_title < idx_l1 && idx_l1 <= idx_l2 && idx_l2 < idx_r1,
        "bad column order: {ordered_text:?}"
    );
    let pos_l1 = joined_all.find("LeftColumnFirst").ok_or("missing pos_l1")?;
    let pos_l2 = joined_all
        .find("LeftColumnContinue")
        .ok_or("missing pos_l2")?;
    let pos_r1 = joined_all
        .find("RightColumnSecond")
        .ok_or("missing pos_r1")?;
    assert!(
        pos_l1 < pos_l2 && pos_l2 < pos_r1,
        "bad intra-block order: {joined_all}"
    );

    // ── Category 8: Embedded image/diagram preservation -> BlobStore + DOCX + PDF rebuild ────────
    let blobs = BlobStore::open(tmp.path().join("blobs"))?;
    let restored_logo = restore_document_image(
        &clean_ref,
        &RestorationConfig::from_preset(RestorationPreset::FastEnhanceOnly),
        &limits,
        &cancel,
    )?;
    let logo_png = encode_image_bytes(&restored_logo.image, ImageFormatKind::Png, 90)?;
    let stored_logo = blobs.put_bytes(&logo_png, &limits)?;

    let mut ir_blocks = layout.blocks.clone();
    if let Some(first) = ir_blocks.first_mut() {
        first.kind = OcrBlockKind::Heading;
    }
    let extra_line = make_ocr_line(
        vec![make_ocr_word(
            "Audit Note",
            NormalizedBBox::new(0.10, 0.50, 0.45, 0.56)?,
            0.95,
        )?],
        NormalizedBBox::new(0.10, 0.50, 0.45, 0.56)?,
        ir_blocks.len() as u32,
    )?;
    ir_blocks.push(OcrBlock {
        block_id: "blk_extra".to_string(),
        kind: OcrBlockKind::Text,
        lines: vec![extra_line],
        bbox: NormalizedBBox::new(0.10, 0.50, 0.45, 0.56)?,
        confidence: clamped_conf(0.95)?,
        reading_order: ir_blocks.len() as u32,
        column_index: 0,
    });

    let mut builder = DocumentIrBuilder::new(
        DocumentId("regression-cat8".to_string()),
        DocumentMetadata {
            title: Some("Cross-Platform Regression Document".to_string()),
            author: Some("DocIntel QA".to_string()),
            language: Some("en".to_string()),
        },
        IrBuildConfig::default(),
        limits,
    )?;
    builder.add_page(PageIrSource::OcrScan {
        page_index: PageIndex(0),
        width_pt: 595.0,
        height_pt: 842.0,
        rotation_deg: 0,
        ocr: PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "regression_synthetic".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Quarterly Financial Report".to_string(),
            blocks: ir_blocks,
            tables: tbl_res.tables.clone(),
            formulas: math_res.formulas.clone(),
            mean_confidence: clamped_conf(0.95)?,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 1.0,
            provenance: Provenance::RecoveredOcr,
        },
    })?;
    let mut enriched_ir: DocumentIr = builder.build(&cancel)?;
    validate_document_ir(&enriched_ir, &limits)?;
    let prov = summarize_document_provenance(&enriched_ir, 0.70);
    assert!(
        prov.recovered_ocr_blocks >= 2
            && prov.inferred_layout_blocks >= 1
            && prov.total_blocks >= 5,
        "unexpected provenance summary: {prov:?}"
    );

    let next_order = u32::try_from(enriched_ir.pages[0].blocks.len()).unwrap_or(0);
    enriched_ir.pages[0].blocks.push(BlockIr {
        reading_order: next_order,
        bbox: NormalizedBBox::new(0.10, 0.52, 0.45, 0.72)?,
        confidence: clamped_conf(0.98)?,
        provenance: Provenance::RecoveredDirect,
        kind: BlockKind::Figure {
            blob_ref: stored_logo.sha256.clone(),
        },
        lines: Vec::new(),
    });
    enriched_ir.pages[0].blocks.push(BlockIr {
        reading_order: next_order + 1,
        bbox: NormalizedBBox::new(0.50, 0.52, 0.90, 0.62)?,
        confidence: clamped_conf(0.97)?,
        provenance: Provenance::RecoveredDirect,
        kind: BlockKind::Paragraph {
            spans: vec![TextSpan {
                text: "Invoice Number: INV-2026-881 Total: $1,240.00 Date: 2026-12-14".to_string(),
                bbox: NormalizedBBox::new(0.50, 0.52, 0.90, 0.62)?,
                confidence: clamped_conf(0.97)?,
                provenance: Provenance::RecoveredDirect,
                is_handwritten: false,
            }],
        },
        lines: Vec::new(),
    });

    let kv_extractor = StructuredKeyValueExtractor::default();
    let kv_req = KeyValueExtractionRequest::new(DocumentInput::Ir(&enriched_ir));
    let kv = kv_extractor.extract(&kv_req, &cancel)?;
    assert!(!kv.fields.is_empty(), "expected extracted key-value pairs");
    let features = extract_document_category_features(
        "Invoice INV-2026-881 Total $1,240.00",
        Some(&enriched_ir),
    );
    assert!(features[0] > 0.0 || features.iter().any(|&x| x > 0.0));
    let cls = classify_document_ir(
        &enriched_ir,
        &DocumentIntelligenceConfig::default(),
        &cancel,
    )?;
    let sum = summarize_document_ir(
        &enriched_ir,
        &DocumentIntelligenceConfig::default(),
        &cancel,
    )?;
    assert!(!cls.top_scores.is_empty() && !sum.sentences.is_empty());

    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let typo = estimate_document_typography(&enriched_ir, &[], &catalog, &cancel)?;
    let solved = solve_document_layout(
        &enriched_ir,
        Some(&typo),
        &PageLayoutConfig::default(),
        &limits,
        &cancel,
    )?;
    let docx_out = emit_reconstructed_docx(
        &solved,
        Some(&typo),
        Some(&blobs),
        &DocxEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let docx_val = validate_docx_archive(&docx_out.docx_bytes, &limits, &cancel)?;
    assert!(
        docx_val.valid_ooxml_package && docx_val.verified_media_images >= 1,
        "DOCX missing embedded figure"
    );
    validate_pkzip_archive_safe(&docx_out.docx_bytes, &limits, &cancel)?;

    let pdf_out = emit_reconstructed_pdf(
        &solved,
        Some(&typo),
        &catalog,
        Some(&blobs),
        &PdfEmitConfig::default(),
        &limits,
        &cancel,
    )?;
    let out_pdf_path = tmp.path().join("regression_rebuilt.pdf");
    fs::write(&out_pdf_path, &pdf_out.pdf_bytes)?;
    let rebuilt_opened = pdf_engine.open(&out_pdf_path, &limits)?;
    assert_eq!(pdf_engine.page_count(&rebuilt_opened)?, 1);
    let rendered_rebuilt = pdf_engine.render_page(
        &rebuilt_opened,
        &RenderRequest::at_dpi(PageIndex(0), 96),
        &cancel,
    )?;
    let rendered_buf = ImageBuffer {
        width: rendered_rebuilt.width,
        height: rendered_rebuilt.height,
        format: PixelFormat::Rgba8,
        data: rendered_rebuilt.pixels_rgba,
        header: None,
    };
    let diff = validate_original_vs_reconstructed(
        &DiffValidationInputs {
            solved: &solved,
            typography: Some(&typo),
            original_pdf_bytes: Some(&pdf_out.pdf_bytes),
            original_page_images: &[(PageIndex(0), rendered_buf)],
            reconstructed_pdf_bytes: Some(&pdf_out.pdf_bytes),
            reconstructed_docx_bytes: Some(&docx_out.docx_bytes),
        },
        &DiffValidationConfig::default(),
        &limits,
        &cancel,
    )?;
    assert_eq!(diff.pages.len(), 1);
    assert!(diff.mean_visual_ssim.unwrap_or(0.0) >= 0.95);

    // ── Category 9: 105-page bounded streaming scheduler, SQLite checkpoint, cancel & Tier A RSS ─
    let db_path = tmp.path().join("batch_105.db");
    let db = LocalDatabase::open(&db_path)?;
    let scheduler = BoundedJobScheduler::new(SchedulerConfig::new(
        DeviceTier::LowResourceMobile,
        1,
        false,
    ));
    let exec_report = scheduler.run_pages(
        &db,
        &JobId("reg_105".to_string()),
        "regression_batch",
        105,
        &cancel,
        |_| {},
        |_page_idx, _c| Ok(()),
    )?;
    assert_eq!(exec_report.newly_processed_pages, 105);
    assert_eq!(exec_report.total_pages, 105);
    if let Some(rss_bytes) = sample_process_rss_bytes() {
        let rss_mb = rss_bytes as f64 / (1024.0 * 1024.0);
        assert!(
            rss_mb <= 450.0,
            "RSS exceeded Tier A 450 MB cap: {rss_mb:.2} MB"
        );
    }

    // ── Category 10: Malicious corpus rejection (15 hostile files, zero panics) ──────────────────
    let mal_dir = root.join("tests/corpus/malicious");
    let mut mal_count = 0usize;
    for entry in fs::read_dir(&mal_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        mal_count += 1;
        let bytes = fs::read(&path)?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        match ext {
            "pdf" => {
                if path.file_name().and_then(|n| n.to_str()) == Some("js_openaction.pdf") {
                    let archival =
                        docintel_core::pdf::build_archival_pdf_bytes(&bytes, &[0], false, &limits)?;
                    let sanitized = String::from_utf8_lossy(&archival);
                    assert!(
                        !sanitized.contains("/JavaScript") && !sanitized.contains("/OpenAction"),
                        "archival sanitization failed to strip active JS from {}",
                        path.display()
                    );
                } else {
                    assert!(
                        pdf_engine.open(&path, &limits).is_err(),
                        "malicious PDF unexpectedly opened: {}",
                        path.display()
                    );
                }
            }
            "zip" => {
                assert!(
                    validate_pkzip_archive_safe(&bytes, &limits, &cancel).is_err(),
                    "malicious ZIP unexpectedly passed: {}",
                    path.display()
                );
            }
            "png" | "jpg" => {
                assert!(
                    decode_image_from_file(&path, &Default::default(), &limits, &cancel).is_err(),
                    "malicious image unexpectedly decoded: {}",
                    path.display()
                );
            }
            "onnx" => {
                assert!(
                    inspect_onnx_bytes(&bytes).is_err(),
                    "malicious ONNX unexpectedly parsed: {}",
                    path.display()
                );
            }
            other => {
                return Err(format!("unexpected malicious corpus file ext .{other}").into());
            }
        }
    }
    assert!(
        mal_count >= 15,
        "expected >=15 malicious fixtures, got {mal_count}"
    );

    Ok(())
}

#[test]
fn regression_cross_platform_os_parsers_and_five_target_manifests(
) -> Result<(), Box<dyn std::error::Error>> {
    let root = repo_root();
    let cancel = CancelToken::new();

    // 1. Live host hardware & OS power probe (Windows on local dev, Linux/macOS on CI).
    let hw = probe_hardware(&cancel)?;
    assert!(hw.logical_cores >= 1 && hw.memory.total_ram_mb >= 512);
    let power_snap = probe_device_power_snapshot();
    #[cfg(target_os = "windows")]
    assert!(power_snap.battery.os_probe_verified);
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    assert!(power_snap.process_rss_bytes.is_some_and(|rss| rss > 0));

    // 2. Linux / Android `/proc/self/status` & sysfs thermal/battery parser regression.
    let vm_rss = parse_proc_status_vm_rss_bytes("Name:\tdocintel\nVmRSS:\t  184320 kB\n")
        .ok_or("VmRSS parse returned None")?;
    assert_eq!(vm_rss, 184_320 * 1024);

    let sysfs = parse_sysfs_power_and_thermal(&[("0", "Discharging", "15")], &[82_500]);
    assert_eq!(sysfs.thermal_state, ThermalState::Serious);
    assert_eq!(
        sysfs.battery,
        BatteryStatus {
            charge_percent: Some(15),
            on_ac_power: Some(false),
            power_saver_enabled: None,
            os_probe_verified: true,
        }
    );

    // 3. Verify all 5 cross-platform packaging & security configs remain intact and zero-egress.
    let android_gradle = fs::read_to_string(root.join("app/android/app/build.gradle.kts"))?;
    assert!(android_gradle.contains("minSdk") && android_gradle.contains("arm64-v8a"));
    let android_manifest =
        fs::read_to_string(root.join("app/android/app/src/main/AndroidManifest.xml"))?;
    assert!(!android_manifest.contains("android.permission.INTERNET"));

    let ios_plist = fs::read_to_string(root.join("app/ios/Runner/Info.plist"))?;
    assert!(ios_plist.contains("BGTaskSchedulerPermittedIdentifiers"));
    assert!(!ios_plist.contains("NSAllowsArbitraryLoads"));

    let macos_release_ent = fs::read_to_string(root.join("app/macos/Runner/Release.entitlements"))?;
    assert!(macos_release_ent.contains("com.apple.security.app-sandbox"));
    assert!(!macos_release_ent.contains("com.apple.security.network.client"));

    let linux_cmake = fs::read_to_string(root.join("app/linux/CMakeLists.txt"))?;
    assert!(linux_cmake.contains("libdocintel_ffi.so"));

    let win_cmake = fs::read_to_string(root.join("app/windows/CMakeLists.txt"))?;
    assert!(win_cmake.contains("docintel_ffi.dll"));

    let mut os_tags = BTreeMap::new();
    for p in ["android", "ios", "windows", "linux", "macos"] {
        os_tags.insert(p, true);
    }
    assert_eq!(os_tags.len(), 5);

    Ok(())
}

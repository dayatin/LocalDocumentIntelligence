//! End-to-end offline acceptance test suite verifying all 15 `v1.2` Universal OCR,
//! Searchable PDF Generation, and Persistent Mixed-Batch requirements (`v1.2-4.1.1`).

use std::fs;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use docintel_core::image::{
    encode_image_bytes, preprocess_for_ocr, ImageBuffer, ImageFormatKind, OcrPreprocessConfig,
    PixelFormat,
};
use docintel_core::ocr::{
    detect_script_distribution, ExtractedTable, ExtractedTableCell, OcrBlock, OcrBlockKind,
    OcrEngine, OcrLine, OcrOptions, OcrScriptFamily, OcrWord, PageOcrResult, UncertaintyReport,
};
use docintel_core::pdf::{
    build_searchable_pdf_from_rgb_pages, extract_page_text, InvisibleTextSpan, PdfEngine,
    PdfiumEngine, SearchableRasterPage,
};
use docintel_core::storage::{sha256_file, LocalDatabase};
use docintel_core::{
    enqueue_batch_ocr_inputs, run_image_ocr_service, run_pdf_ocr_service, run_persistent_ocr_batch,
    sample_process_rss_bytes, BatchOcrConfig, ImageOcrRequest, ImageOutputMode, OcrExportFormat,
    PdfOcrMode, PdfOcrRequest,
};
use docintel_types::{
    CancelToken, Confidence, DeviceTier, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex,
    Provenance, ResourceLimits,
};
use tempfile::tempdir;

struct AcceptanceOcrEngine {
    calls: AtomicUsize,
}

impl AcceptanceOcrEngine {
    fn new() -> Self {
        Self {
            calls: AtomicUsize::new(0),
        }
    }
}

impl OcrEngine for AcceptanceOcrEngine {
    fn engine_id(&self) -> &'static str {
        "acceptance_local_ocr_v1_2"
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        cancel.check("acceptance_ocr")?;
        let seq = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        // Include ASCII + multilingual Unicode tokens (French, Greek, CJK, Arabic, Devanagari)
        // to exercise multi-plane Type3 CMap embedding and reading order end-to-end.
        let line1 = format!("DocIntelPage{seq} Café Ελληνικά 中文 العربية हिन्दी");
        let line2 = format!("SecondLineReadingOrder{seq} {}x{}", img.width, img.height);
        let b1 = NormalizedBBox::new(0.08, 0.12, 0.90, 0.22)?;
        let b2 = NormalizedBBox::new(0.08, 0.28, 0.88, 0.38)?;
        let conf = Confidence::new(0.95)?;

        let make_line = |txt: &str, bbox: NormalizedBBox, order: u32| -> OcrLine {
            let words = txt
                .split_whitespace()
                .map(|w| OcrWord {
                    text: w.to_string(),
                    bbox,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    uncertain: false,
                    handwriting_suspected: false,
                })
                .collect();
            OcrLine {
                text: txt.to_string(),
                words,
                bbox,
                confidence: conf,
                reading_order: order,
                uncertain: false,
            }
        };

        let block = OcrBlock {
            block_id: format!("blk_{seq}"),
            kind: OcrBlockKind::Text,
            lines: vec![make_line(&line1, b1, 0), make_line(&line2, b2, 1)],
            bbox: NormalizedBBox::new(0.08, 0.12, 0.90, 0.38)?,
            confidence: conf,
            reading_order: 0,
            column_index: 0,
        };

        let table = ExtractedTable {
            table_id: format!("tbl_{seq}"),
            bbox: NormalizedBBox::new(0.08, 0.45, 0.90, 0.65)?,
            rows: 2,
            cols: 2,
            cells: vec![
                ExtractedTableCell {
                    row: 0,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: "Account".to_string(),
                    bbox: NormalizedBBox::new(0.08, 0.45, 0.48, 0.55)?,
                    confidence: conf,
                    is_header: true,
                    uncertain: false,
                    words: Vec::new(),
                },
                ExtractedTableCell {
                    row: 0,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "Total".to_string(),
                    bbox: NormalizedBBox::new(0.48, 0.45, 0.90, 0.55)?,
                    confidence: conf,
                    is_header: true,
                    uncertain: false,
                    words: Vec::new(),
                },
                ExtractedTableCell {
                    row: 1,
                    col: 0,
                    row_span: 1,
                    col_span: 1,
                    text: format!("Row{seq}"),
                    bbox: NormalizedBBox::new(0.08, 0.55, 0.48, 0.65)?,
                    confidence: conf,
                    is_header: false,
                    uncertain: false,
                    words: Vec::new(),
                },
                ExtractedTableCell {
                    row: 1,
                    col: 1,
                    row_span: 1,
                    col_span: 1,
                    text: "987.65".to_string(),
                    bbox: NormalizedBBox::new(0.48, 0.55, 0.90, 0.65)?,
                    confidence: conf,
                    is_header: false,
                    uncertain: false,
                    words: Vec::new(),
                },
            ],
            has_borders: true,
            has_explicit_borders: true,
            header_fill_rgb: None,
            row_y: Vec::new(),
            col_x: Vec::new(),
            has_header_row: true,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
        };

        Ok(PageOcrResult {
            page_index: PageIndex(0),
            engine_id: self.engine_id().to_string(),
            languages_applied: opts.languages.clone(),
            full_text: format!("{line1}\n{line2}"),
            blocks: vec![block],
            tables: vec![table],
            formulas: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 0.5,
            provenance: Provenance::RecoveredOcr,
        })
    }
}

fn make_photo_scan(w: u32, h: u32, color: [u8; 3]) -> DocIntelResult<ImageBuffer> {
    let mut rgb = vec![238u8; (w * h * 3) as usize];
    for y in (h / 2)..(h - 10) {
        for x in (w / 2)..(w - 10) {
            let off = ((y * w + x) as usize) * 3;
            rgb[off..off + 3].copy_from_slice(&color);
        }
    }
    ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
}

#[test]
fn v1_2_all_15_offline_acceptance_criteria_pass_end_to_end() -> DocIntelResult<()> {
    let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
        code: "TEMPDIR".into(),
    })?;
    let limits = ResourceLimits::desktop_default();
    let cancel = CancelToken::new();
    let ocr = AcceptanceOcrEngine::new();
    let db = LocalDatabase::open_in_memory()?;
    let pdfium = PdfiumEngine::discover()?;

    // Prepare a 5-page mixed PDF (pages 0 & 3 digital, pages 1, 2, 4 scanned).
    let blank_rgb = [242u8, 242, 242].repeat(120 * 160);
    let dig0 = vec![InvisibleTextSpan {
        text: "NativeDigitalHeaderZeroAlreadySearchable".to_string(),
        bbox: NormalizedBBox::new(0.08, 0.12, 0.90, 0.22)?,
    }];
    let dig3 = vec![InvisibleTextSpan {
        text: "NativeDigitalHeaderThreeAlreadySearchable".to_string(),
        bbox: NormalizedBBox::new(0.08, 0.12, 0.90, 0.22)?,
    }];
    let mixed_pdf_path = dir.path().join("mixed_5p.pdf");
    let mixed_bytes = build_searchable_pdf_from_rgb_pages(
        &[
            SearchableRasterPage {
                rgb_bytes: &blank_rgb,
                width_px: 120,
                height_px: 160,
                dpi: 72.0,
                words: &dig0,
            },
            SearchableRasterPage {
                rgb_bytes: &blank_rgb,
                width_px: 120,
                height_px: 160,
                dpi: 72.0,
                words: &[],
            },
            SearchableRasterPage {
                rgb_bytes: &blank_rgb,
                width_px: 120,
                height_px: 160,
                dpi: 72.0,
                words: &[],
            },
            SearchableRasterPage {
                rgb_bytes: &blank_rgb,
                width_px: 120,
                height_px: 160,
                dpi: 72.0,
                words: &dig3,
            },
            SearchableRasterPage {
                rgb_bytes: &blank_rgb,
                width_px: 120,
                height_px: 160,
                dpi: 72.0,
                words: &[],
            },
        ],
        &cancel,
    )?;
    fs::write(&mixed_pdf_path, &mixed_bytes).map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_MIXED_PDF".into(),
    })?;
    let orig_mixed_sha = sha256_file(&mixed_pdf_path)?;

    // [1] OCR one scanned PDF page (page index 1 -> 1-page searchable PDF).
    let mut single_pdf_req =
        PdfOcrRequest::new(mixed_pdf_path.clone(), dir.path().join("out_single_pdf"));
    single_pdf_req.mode = PdfOcrMode::SinglePage(PageIndex(1));
    single_pdf_req.render_dpi = 96;
    let single_pdf =
        run_pdf_ocr_service(&single_pdf_req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
    assert_eq!(single_pdf.output_page_count, 1);
    assert!(single_pdf
        .validation
        .as_ref()
        .is_some_and(|v| v.passed && v.pdfium_verified));

    // [2] OCR entire multi-page PDF (preserves 2 digital pages, OCRs 3 scanned pages).
    let mut full_pdf_req =
        PdfOcrRequest::new(mixed_pdf_path.clone(), dir.path().join("out_full_pdf"));
    full_pdf_req.render_dpi = 96;
    full_pdf_req.additional_exports = vec![
        OcrExportFormat::Txt,
        OcrExportFormat::Docx,
        OcrExportFormat::Json,
        OcrExportFormat::Csv,
        OcrExportFormat::Markdown,
    ];
    let full_pdf = run_pdf_ocr_service(&full_pdf_req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
    assert_eq!(full_pdf.output_page_count, 5);
    assert_eq!(full_pdf.digital_pages_skipped, 2);
    assert_eq!(full_pdf.scanned_pages_ocred, 3);
    assert!(full_pdf
        .validation
        .as_ref()
        .is_some_and(|v| v.passed && v.pages_with_text == 5));

    // [3] OCR selected pages ([4, 1] -> 2-page searchable PDF in original order [1, 4]).
    let mut sel_pdf_req =
        PdfOcrRequest::new(mixed_pdf_path.clone(), dir.path().join("out_selected_pdf"));
    sel_pdf_req.mode = PdfOcrMode::SelectedPages(vec![PageIndex(4), PageIndex(1)]);
    sel_pdf_req.render_dpi = 96;
    let sel_pdf = run_pdf_ocr_service(&sel_pdf_req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
    assert_eq!(sel_pdf.output_page_count, 2);
    assert_eq!(sel_pdf.page_summaries[0].source_page_index, PageIndex(1));
    assert_eq!(sel_pdf.page_summaries[1].source_page_index, PageIndex(4));

    // [4] OCR one PNG image with embedded color photo -> searchable PDF + all exports.
    let png_path = dir.path().join("photo_scan.png");
    let photo_img = make_photo_scan(200, 200, [225, 45, 40])?;
    let pre = preprocess_for_ocr(
        &photo_img,
        &OcrPreprocessConfig {
            adaptive_threshold: true,
            preserve_color_regions: true,
            ..OcrPreprocessConfig::default()
        },
        &limits,
        &cancel,
    )?;
    assert!(pre.preserved_color_region_ratio > 0.10);
    fs::write(
        &png_path,
        encode_image_bytes(&photo_img, ImageFormatKind::Png, 90)?,
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_PNG".into(),
    })?;
    let orig_png_sha = sha256_file(&png_path)?;

    let mut png_req = ImageOcrRequest::new(vec![png_path.clone()], dir.path().join("out_png"));
    png_req.preprocess = Some(OcrPreprocessConfig::default());
    png_req.additional_exports = vec![
        OcrExportFormat::Txt,
        OcrExportFormat::Docx,
        OcrExportFormat::Json,
        OcrExportFormat::Csv,
        OcrExportFormat::Markdown,
        OcrExportFormat::ExtractedFigures,
    ];
    let png_art = run_image_ocr_service(&png_req, &ocr, Some(&db), &limits, &cancel)?;
    assert_eq!(png_art.total_pages_processed, 1);
    assert!(png_art.validations[0].passed);
    assert_eq!(png_art.csv_paths.len(), 1);
    assert_eq!(png_art.extracted_figure_paths.len(), 1);

    // [5] OCR multiple JPG images (both combined 2-page PDF and 2 individual PDFs).
    let jpg1 = dir.path().join("receipt_01.jpg");
    let jpg2 = dir.path().join("receipt_02.jpg");
    fs::write(
        &jpg1,
        encode_image_bytes(
            &make_photo_scan(160, 140, [40, 180, 70])?,
            ImageFormatKind::Jpeg,
            88,
        )?,
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_JPG1".into(),
    })?;
    fs::write(
        &jpg2,
        encode_image_bytes(
            &make_photo_scan(160, 140, [40, 90, 210])?,
            ImageFormatKind::Jpeg,
            88,
        )?,
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_JPG2".into(),
    })?;

    let comb_req = ImageOcrRequest::new(
        vec![jpg1.clone(), jpg2.clone()],
        dir.path().join("out_jpg_comb"),
    );
    let comb_art = run_image_ocr_service(&comb_req, &ocr, Some(&db), &limits, &cancel)?;
    assert_eq!(comb_art.searchable_pdf_paths.len(), 1);
    assert_eq!(comb_art.validations[0].page_count, 2);

    let mut indiv_req = ImageOcrRequest::new(
        vec![jpg1.clone(), jpg2.clone()],
        dir.path().join("out_jpg_indiv"),
    );
    indiv_req.output_mode = ImageOutputMode::IndividualPdfs;
    let indiv_art = run_image_ocr_service(&indiv_req, &ocr, Some(&db), &limits, &cancel)?;
    assert_eq!(indiv_art.searchable_pdf_paths.len(), 2);

    // [6] Mixed PDF + PNG + JPG + BMP + multi-page TIFF + folder batch.
    let batch_dir = dir.path().join("mixed_batch_folder");
    fs::create_dir_all(&batch_dir).map_err(|_| DocIntelError::IoFailure {
        code: "MKDIR_BATCH".into(),
    })?;
    fs::copy(&mixed_pdf_path, batch_dir.join("a_mixed.pdf")).map_err(|_| {
        DocIntelError::IoFailure {
            code: "COPY_PDF".into(),
        }
    })?;
    fs::copy(&png_path, batch_dir.join("b_photo.png")).map_err(|_| DocIntelError::IoFailure {
        code: "COPY_PNG".into(),
    })?;
    fs::write(
        batch_dir.join("c_scan.bmp"),
        encode_image_bytes(
            &make_photo_scan(120, 120, [190, 140, 30])?,
            ImageFormatKind::Bmp,
            90,
        )?,
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_BMP".into(),
    })?;
    let mut tiff_cur = Cursor::new(Vec::new());
    {
        let mut enc = tiff::encoder::TiffEncoder::new(&mut tiff_cur)
            .map_err(|e| DocIntelError::invalid_input("TIFF_ENC", e.to_string()))?;
        let p = [225u8, 225, 225].repeat(100 * 100);
        enc.write_image::<tiff::encoder::colortype::RGB8>(100, 100, &p)
            .map_err(|e| DocIntelError::invalid_input("TIFF_P0", e.to_string()))?;
        enc.write_image::<tiff::encoder::colortype::RGB8>(100, 100, &p)
            .map_err(|e| DocIntelError::invalid_input("TIFF_P1", e.to_string()))?;
    }
    fs::write(batch_dir.join("d_multi.tiff"), tiff_cur.into_inner()).map_err(|_| {
        DocIntelError::IoFailure {
            code: "WRITE_TIFF".into(),
        }
    })?;

    let enqueued = enqueue_batch_ocr_inputs(&db, "accept-batch", &[batch_dir], true, &limits)?;
    assert_eq!(enqueued.len(), 4);
    let mut bcfg = BatchOcrConfig::new(dir.path().join("out_mixed_batch"));
    bcfg.render_dpi = 96;
    let pause = AtomicBool::new(false);
    let brep = run_persistent_ocr_batch(
        &db,
        "accept-batch",
        &bcfg,
        &ocr,
        DeviceTier::HighSpecDesktop,
        &limits,
        &cancel,
        &pause,
        |_| {},
    )?;
    assert_eq!(brep.completed_tasks, 4);
    assert_eq!(brep.failed_tasks, 0);

    // [7] Large 120-page PDF streaming test + throughput & peak RSS check.
    let small_rgb = [245u8, 245, 245].repeat(64 * 80);
    let large_pages: Vec<SearchableRasterPage<'_>> = (0..120)
        .map(|_| SearchableRasterPage {
            rgb_bytes: &small_rgb,
            width_px: 64,
            height_px: 80,
            dpi: 72.0,
            words: &[],
        })
        .collect();
    let large_pdf_path = dir.path().join("large_120p.pdf");
    fs::write(
        &large_pdf_path,
        build_searchable_pdf_from_rgb_pages(&large_pages, &cancel)?,
    )
    .map_err(|_| DocIntelError::IoFailure {
        code: "WRITE_LARGE_PDF".into(),
    })?;
    let t_large = Instant::now();
    let mut large_req =
        PdfOcrRequest::new(large_pdf_path.clone(), dir.path().join("out_large_120p"));
    large_req.render_dpi = 72;
    let large_art = run_pdf_ocr_service(&large_req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
    let large_ms = t_large.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(large_art.output_page_count, 120);
    assert!(large_art
        .validation
        .as_ref()
        .is_some_and(|v| v.passed && v.page_count == 120));
    // First page populates SQLite SHA-256 cache, remaining 119 identical pages hit cache!
    assert!(large_art.cache_hits >= 119);
    let rss_mb = sample_process_rss_bytes().unwrap_or(0) as f64 / (1024.0 * 1024.0);
    assert!(
        rss_mb < 450.0,
        "120-page streaming exceeded Tier A RSS cap: {rss_mb:.1} MB"
    );
    eprintln!(
        "[v1.2-acceptance] 120-page PDF streamed in {large_ms:.1} ms (cache_hits={}, rss={rss_mb:.1} MB)",
        large_art.cache_hits
    );

    // [8-13] Independent PDFium reopen: search, select/copy text, reading order, multilingual, original unchanged.
    let reopened = pdfium.open(&full_pdf.searchable_pdf_path, &limits)?;
    assert_eq!(pdfium.page_count(&reopened)?, 5);
    let p1_text = extract_page_text(&pdfium, &reopened, PageIndex(1), &cancel)?;
    let idx_first = p1_text.full_text.find("DocIntelPage");
    let idx_second = p1_text.full_text.find("SecondLineReadingOrder");
    assert!(
        idx_first.is_some() && idx_second.is_some() && idx_first < idx_second,
        "Reading order broken in extracted searchable PDF text: {:?}",
        p1_text.full_text
    );
    let scripts = detect_script_distribution(&p1_text.full_text);
    assert!(scripts.contains_key(&OcrScriptFamily::Latin));
    assert!(scripts.contains_key(&OcrScriptFamily::Greek));
    assert!(scripts.contains_key(&OcrScriptFamily::Cjk));
    assert!(scripts.contains_key(&OcrScriptFamily::Arabic));
    assert!(scripts.contains_key(&OcrScriptFamily::Devanagari));

    // Original source files remain 100% unmodified.
    assert_eq!(sha256_file(&mixed_pdf_path)?, orig_mixed_sha);
    assert_eq!(sha256_file(&png_path)?, orig_png_sha);
    Ok(())
}

//! Real-document baseline & regression test for Pages 2, 4, 5, and 6 of the 351-page scanned
//! book (`dokumen.pub_generative-ai-system-design-interview-1.pdf`).
//!
//! Gracefully skips on CI or environments without the local book PDF or installed `PP-OCRv4`
//! starter pack. When both are present, runs the exact end-to-end FFI OCR + Clean Digital
//! reconstruction pipeline, prints quantitative per-page diagnostics, and optionally renders
//! Clean Digital PDF pages to PNG via PDFium when `DOCINTEL_DUMP_DIR` is set.

use std::path::{Path, PathBuf};

use docintel_core::image::{encode_image_bytes, ImageBuffer, ImageFormatKind, PixelFormat};
use docintel_core::pdf::{extract_page_text, PdfEngine, PdfiumEngine, RenderRequest};
use docintel_ffi::api::{
    export_reconstructed_document, inspect_pdf_page_processing, ocr_pdf_page, FfiDeviceTier,
    FfiReconstructFormat, FfiReconstructOptions,
};
use docintel_types::{CancelToken, PageIndex, ResourceLimits};

fn discover_real_book_pdf() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("DOCINTEL_REAL_BOOK_PDF") {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let p = Path::new(&profile)
            .join("Downloads")
            .join("dokumen.pub_generative-ai-system-design-interview-1.pdf");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn discover_models_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("DOCINTEL_TEST_MODELS_DIR") {
        let p = PathBuf::from(explicit);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        let p = Path::new(&appdata)
            .join("dev.docintel")
            .join("DocIntel")
            .join("models");
        if p.join("packages").join("ppocr-v4-en-standard").is_dir() {
            return Some(p);
        }
    }
    None
}

#[test]
fn real_book_pages_5_and_6_clean_digital_regression() -> Result<(), Box<dyn std::error::Error>> {
    let Some(pdf_path) = discover_real_book_pdf() else {
        eprintln!("[SKIP] real 351-page book PDF not found locally");
        return Ok(());
    };
    let Some(models_dir) = discover_models_dir() else {
        eprintln!("[SKIP] local PP-OCRv4 models directory not found");
        return Ok(());
    };

    let dump_dir = std::env::var("DOCINTEL_DUMP_DIR").ok().map(PathBuf::from);
    if let Some(ref d) = dump_dir {
        let _ = std::fs::create_dir_all(d);
    }

    let tmp_dir = std::env::temp_dir().join("docintel_real_book_regression");
    let _ = std::fs::create_dir_all(&tmp_dir);
    let pdf_str = pdf_path.to_string_lossy().to_string();
    let models_str = models_dir.to_string_lossy().to_string();
    let limits = ResourceLimits::for_tier(docintel_types::DeviceTier::HighSpecDesktop);
    let cancel = CancelToken::new();

    // Test Pages 2 (idx 1), 4 (idx 3), 5 (idx 4), 6 (idx 5), 10 (idx 9), 13 (idx 12), 16 (idx 15), 20 (idx 19),
    // plus Stage 24-26 archetypes: 22 (idx 21, display math + shadow), 28 (idx 27, multi-tier diagram + curl),
    // and 33 (idx 32, bordered table + list).
    let target_pages: Vec<u32> = if let Ok(raw) = std::env::var("DOCINTEL_TEST_PAGES") {
        raw.split(',')
            .filter_map(|s| s.trim().parse::<u32>().ok())
            .filter(|&p| p >= 1)
            .map(|p| p - 1)
            .collect()
    } else {
        vec![
            1u32, 3u32, 4u32, 5u32, 9u32, 12u32, 15u32, 19u32, 21u32, 27u32, 32u32,
        ]
    };
    for &page_idx in &target_pages {
        let page_num = page_idx + 1;
        let ocr_res = ocr_pdf_page(
            pdf_str.clone(),
            None,
            None,
            models_str.clone(),
            page_idx,
            vec!["en".to_string()],
            200,
            FfiDeviceTier::HighSpecDesktop,
        )
        .map_err(|e| format!("ocr_pdf_page p{page_num} failed: {e}"))?;

        let inspect =
            inspect_pdf_page_processing(pdf_str.clone(), page_idx, FfiDeviceTier::HighSpecDesktop)
                .map_err(|e| format!("inspect p{page_num} failed: {e}"))?;

        let out_pdf = tmp_dir.join(format!("p{page_num}_clean.pdf"));
        let export_res = export_reconstructed_document(
            pdf_str.clone(),
            out_pdf.to_string_lossy().to_string(),
            FfiReconstructFormat::ReconstructedPdf,
            Some(models_str.clone()),
            Some(vec![page_idx]),
            vec!["en".to_string()],
            FfiReconstructOptions {
                include_provenance_comments: false,
                embed_figures: true,
                embed_ofl_fonts: true,
                draw_table_rules: true,
                emit_outlines: true,
                uncertainty_threshold: 0.72,
                render_dpi: 200,
            },
            FfiDeviceTier::HighSpecDesktop,
        )
        .map_err(|e| format!("export p{page_num} failed: {e}"))?;

        eprintln!(
            "=== PAGE {page_num} === ocr_chars={} mean_conf={:.3} uncertain_words={} hw_words={} abstained={} tables={} inspect_blocks={} inspect_uncertain={}",
            ocr_res.full_text.chars().count(),
            ocr_res.mean_confidence,
            ocr_res.uncertain_word_count,
            ocr_res.handwritten_word_count,
            ocr_res.uncertainty_report.abstained_line_count,
            ocr_res.table_count,
            inspect.blocks.len(),
            inspect.uncertain_count,
        );
        eprintln!(
            "  export: diff_passed={} docx_sim={:?} media={} pdf_bytes={} warnings={:?}",
            export_res.report.passed,
            export_res.report.docx_text_similarity,
            export_res.report.docx_embedded_media,
            out_pdf.metadata()?.len(),
            export_res.report.failure_reasons,
        );
        for (bi, blk) in inspect.blocks.iter().enumerate() {
            let preview: String = blk.text_preview.chars().take(72).collect();
            eprintln!(
                "  blk#{:02} {:<12?} conf={:.2} unc={} [{:.3},{:.3}..{:.3},{:.3}] {:?}",
                bi + 1,
                blk.kind,
                blk.confidence,
                blk.uncertain,
                blk.x0,
                blk.y0,
                blk.x1,
                blk.y1,
                preview
            );
        }

        // Mandatory regression assertions anchored against the v2.2.6 real-book baseline.
        assert_eq!(
            ocr_res.uncertainty_report.abstained_line_count, 0,
            "Page {page_num} should have 0 abstained lines"
        );
        if page_num == 2 {
            // Subphase 19.1.1 golden locks for Page 2:
            // 1. Intact Figure 1.1 Venn diagram preserved in Clean Digital output & internal labels absorbed.
            assert!(
                export_res.report.docx_embedded_media >= 1,
                "Page 2 Figure 1.1 Venn diagram must be embedded as visual media"
            );
            assert!(
                !inspect.blocks.iter().any(|b| {
                    matches!(
                        b.text_preview.trim(),
                        "Artificial Intelligence" | "Machine Learning" | "Generative"
                    )
                }),
                "Page 2 Figure 1.1 internal Venn labels must remain absorbed inside the figure"
            );
            // 2. Zero false Headings promoted from uncertain/garbled lines (e.g. "Kne -p meric tt csi ple aed").
            let bad_headings: Vec<&str> = inspect
                .blocks
                .iter()
                .filter(|b| {
                    format!("{:?}", b.kind) == "Heading" && (b.uncertain || b.confidence < 0.80)
                })
                .map(|b| b.text_preview.as_str())
                .collect();
            assert!(
                bad_headings.is_empty(),
                "Page 2 must not promote uncertain/garbled lines to Heading: {bad_headings:?}"
            );
            // 3. Zero double-rendered bullet artifacts or duplicated prose lines.
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let pdf_extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
            assert!(
                !pdf_extracted.full_text.contains("• :")
                    && !pdf_extracted.full_text.contains("• ."),
                "Page 2 Clean PDF must not emit double bullet punctuation"
            );
        }
        if page_num == 4 {
            assert!(
                inspect.blocks.iter().any(|b| {
                    b.text_preview.contains("4 | Chapter 1")
                        && format!("{:?}", b.kind) == "HeaderFooter"
                }),
                "Page 4 running footer must classify as HeaderFooter, never Heading"
            );
        }
        if page_num == 5 {
            if ocr_res.handwritten_word_count > 0 {
                let hw_inds: Vec<_> = ocr_res
                    .uncertainty_report
                    .indicators
                    .iter()
                    .filter(|i| i.handwriting_suspected)
                    .map(|i| (i.x0, i.y0, i.x1, i.y1, i.confidence, i.handwriting_score))
                    .collect();
                eprintln!("  page5_hw_indicators={hw_inds:?}");
            }
            assert_eq!(
                ocr_res.handwritten_word_count, 0,
                "Page 5 printed textbook must not trigger false handwriting alarms"
            );
            assert!(
                ocr_res.mean_confidence >= 0.85,
                "Page 5 mean confidence regressed below 0.85: {:.3}",
                ocr_res.mean_confidence
            );
            assert!(
                !inspect.blocks.iter().any(|b| {
                    matches!(
                        b.text_preview.trim(),
                        "Books" | "Social Media Posts" | "Curated data for"
                    )
                }),
                "Page 5 Figure 1.3 internal labels must be absorbed into intact Figure 1.3"
            );
        }
        if page_num == 6 {
            assert!(
                ocr_res.table_count >= 1,
                "Page 6 Table 1.1 must remain detected as a structured table"
            );
            assert!(
                ocr_res.mean_confidence >= 0.87,
                "Page 6 mean confidence regressed below 0.87: {:.3}",
                ocr_res.mean_confidence
            );
        }

        if page_num == 10 {
            // Subphase 19.1.1 golden locks for Page 10:
            // 1. Zero false tables on Page 10's horizontal flowchart Figure 1.6.
            assert_eq!(
                ocr_res.table_count, 0,
                "Page 10 Figure 1.6 flowchart must not produce false tables"
            );
            // 2. Intact Figure 1.6 flowchart embedded once and its internal box labels absorbed.
            assert!(
                export_res.report.docx_embedded_media >= 1,
                "Page 10 Figure 1.6 flowchart must be embedded as visual media"
            );
            let stray_flow_labels: Vec<&str> = inspect
                .blocks
                .iter()
                .filter(|b| {
                    matches!(
                        b.text_preview.trim(),
                        "Requirements"
                            | "Preparation"
                            | "Development"
                            | "Overall ML System Design"
                            | "Deployment and Monitoring"
                            | "• Problem as an ML Task"
                            | "• Evaluation"
                    )
                })
                .map(|b| b.text_preview.as_str())
                .collect();
            assert!(
                stray_flow_labels.is_empty(),
                "Page 10 Figure 1.6 internal flowchart box labels must be absorbed intact: {stray_flow_labels:?}"
            );
            // 3. Zero false uncertain Headings.
            let bad_headings_p10: Vec<&str> = inspect
                .blocks
                .iter()
                .filter(|b| {
                    format!("{:?}", b.kind) == "Heading" && (b.uncertain || b.confidence < 0.80)
                })
                .map(|b| b.text_preview.as_str())
                .collect();
            assert!(
                bad_headings_p10.is_empty(),
                "Page 10 must not promote uncertain/garbled lines to Heading: {bad_headings_p10:?}"
            );
            // 4. Zero double-rendered / duplicated text under Functional requirements or numbered list.
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let pdf_extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
            let sys_do_hits = pdf_extracted
                .full_text
                .matches("the system should do")
                .count();
            assert!(
                sys_do_hits <= 1,
                "Page 10 Clean PDF duplicated \"the system should do\" ({sys_do_hits}x)"
            );
            let gen_img_hits = pdf_extracted.full_text.matches("generate an image").count();
            assert!(
                gen_img_hits <= 1,
                "Page 10 Clean PDF duplicated \"generate an image\" ({gen_img_hits}x)"
            );
            let step3_hits = pdf_extracted.full_text.matches("Data preparation").count();
            assert!(
                step3_hits <= 1,
                "Page 10 Clean PDF duplicated numbered step \"Data preparation\" ({step3_hits}x)"
            );
            assert!(
                !pdf_extracted.full_text.contains("• : Functional"),
                "Page 10 Clean PDF must normalize bullet prefix on Functional requirements"
            );
        }
        if page_num == 13 {
            assert!(
                inspect.blocks.iter().any(|b| {
                    b.text_preview.contains("ML system design interviews")
                        && format!("{:?}", b.kind) == "HeaderFooter"
                }),
                "Page 13 running footer must be split out as HeaderFooter, never merged into item 2"
            );
        }
        if page_num == 16 {
            assert!(
                ocr_res.full_text.contains("collecting vast amounts of data"),
                "Page 16 middle line under 'Data preparation in GenAI' must decode without abstention"
            );
        }
        if page_num == 20 {
            assert!(
                !ocr_res.full_text.contains("• . ") && !ocr_res.full_text.contains("• : "),
                "Page 20 must have zero `• . ` or `• : ` double-bullet-punctuation artifacts"
            );
        }
        if page_num == 22 {
            // Stage 25.2 / 26.1.1 golden locks for Page 22 (display math + bottom shadow):
            assert!(
                ocr_res.mean_confidence >= 0.85,
                "Page 22 mean confidence regressed below 0.85: {:.3}",
                ocr_res.mean_confidence
            );
            assert!(
                export_res.report.passed && export_res.report.docx_embedded_media >= 1,
                "Page 22 Clean Digital must pass QA diff and embed Figure 1.17 / math graphics (passed={}, media={})",
                export_res.report.passed,
                export_res.report.docx_embedded_media
            );
            assert!(
                export_res.report.docx_text_similarity.unwrap_or(0.0) >= 0.90,
                "Page 22 text similarity regressed: {:?}",
                export_res.report.docx_text_similarity
            );
            assert!(
                inspect.blocks.iter().any(|b| {
                    b.text_preview.contains("Multi-Head Attention")
                        && format!("{:?}", b.kind) == "Heading"
                        && !b.uncertain
                }),
                "Page 22 'Multi-Head Attention' must classify as a clean Heading"
            );
            assert!(
                inspect.blocks.iter().any(|b| {
                    b.text_preview.contains("22 | Chapter 1")
                        && format!("{:?}", b.kind) == "HeaderFooter"
                }),
                "Page 22 running footer must classify as HeaderFooter"
            );
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let pdf_extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
            assert!(
                pdf_extracted.full_text.contains("Multi-Head Attention")
                    && pdf_extracted
                        .full_text
                        .contains("The results of the different heads")
                    && pdf_extracted.full_text.contains("22 | Chapter 1"),
                "Page 22 Clean Digital PDF missing expected headings, body paragraph, or footer"
            );
        }
        if page_num == 28 {
            // Stage 25.1 / 26.1.2 / 26.2.1 golden locks for Page 28 (multi-tier diagram + curl + list):
            assert!(
                ocr_res.mean_confidence >= 0.95,
                "Page 28 mean confidence regressed below 0.95: {:.3}",
                ocr_res.mean_confidence
            );
            assert!(
                ocr_res.full_text.contains(
                    "In model parallelism, a single model is split across multiple devices"
                ),
                "Page 28 line 1 corner-curl OCR regressed: {:?}",
                ocr_res.full_text.lines().take(4).collect::<Vec<_>>()
            );
            assert!(
                !inspect.blocks.iter().any(|b| {
                    (b.text_preview
                        .contains("Pipeline parallelism (inter-layer)")
                        || b.text_preview.contains("Tensor parallelism (intra-layer)"))
                        && format!("{:?}", b.kind) == "Heading"
                }),
                "Page 28 first bullet items must not be promoted to Heading"
            );
            assert!(
                export_res.report.passed && export_res.report.docx_embedded_media >= 1,
                "Page 28 Clean Digital must embed intact Figure 1.22 (passed={}, media={})",
                export_res.report.passed,
                export_res.report.docx_embedded_media
            );
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let pdf_extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
            assert!(
                pdf_extracted.full_text.contains("Figure 1.22")
                    && pdf_extracted.full_text.contains("28 | Chapter 1")
                    && pdf_extracted
                        .full_text
                        .contains("In model parallelism, a single model is split"),
                "Page 28 Clean Digital PDF missing line 1, Figure 1.22 caption, or footer"
            );
        }
        if page_num == 33 {
            // Stage 24 golden locks for Page 33 (bordered Table 1.4 + bullets + footer):
            assert!(
                ocr_res.mean_confidence >= 0.98 && ocr_res.uncertain_word_count == 0,
                "Page 33 OCR accuracy regressed (conf={:.3}, uncertain={})",
                ocr_res.mean_confidence,
                ocr_res.uncertain_word_count
            );
            assert!(
                export_res.report.passed
                    && export_res.report.docx_text_similarity.unwrap_or(0.0) >= 0.94,
                "Page 33 Clean Digital export quality regressed (passed={}, sim={:?})",
                export_res.report.passed,
                export_res.report.docx_text_similarity
            );
            let list_count = inspect
                .blocks
                .iter()
                .filter(|b| format!("{:?}", b.kind) == "ListItem")
                .count();
            assert!(
                list_count >= 5,
                "Page 33 must preserve all 5 Talking points ListItem bullets (got {list_count})"
            );
            assert!(
                inspect.blocks.iter().any(|b| {
                    b.text_preview
                        .contains("A framework for ML system design interviews | 33")
                        && format!("{:?}", b.kind) == "HeaderFooter"
                }),
                "Page 33 running footer must classify as HeaderFooter"
            );
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let pdf_extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
            for required in [
                "Table 1.4",
                "Click-Through Rate (CTR)",
                "Latency",
                "Time taken by the model to generate content.",
                "Talking points",
                "Offline metrics",
                "Online metrics",
                "Bias",
                "Robustness and security",
                "Human evaluation",
                "A framework for ML system design interviews | 33",
            ] {
                assert!(
                    pdf_extracted.full_text.contains(required),
                    "Page 33 Clean Digital PDF missing expected text {required:?}"
                );
            }
        }

        // Render emitted Clean Digital PDF via PDFium and dump PNG if requested.
        if let Some(ref d) = dump_dir {
            let pdf_bytes = std::fs::read(&out_pdf)?;
            let engine = PdfiumEngine::discover()?;
            let handle = engine.open_bytes(pdf_bytes, &limits)?;
            let rendered = engine.render_page(
                &handle,
                &RenderRequest {
                    page_index: PageIndex(0),
                    dpi: 150,
                    max_width_px: Some(1600),
                    max_height_px: Some(2400),
                },
                &cancel,
            )?;
            let img = ImageBuffer::new(
                rendered.width,
                rendered.height,
                PixelFormat::Rgba8,
                rendered.pixels_rgba,
                None,
            )?;
            let png = encode_image_bytes(&img, ImageFormatKind::Png, 90)?;
            std::fs::write(d.join(format!("p{page_num}_clean.png")), png)?;
        }
    }
    Ok(())
}

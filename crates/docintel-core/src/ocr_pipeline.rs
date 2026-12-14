//! End-to-end local OCR indexing, searchable PDF generation (`3 Tr`), and structured
//! JSON/Markdown export orchestration (`REQ-OCR-008`).

use docintel_ocr::PageOcrResult;
use docintel_pdf::{
    build_searchable_pdf_from_rgb_pages, overlay_invisible_text_layer_on_pdf, InvisibleTextSpan,
    SearchablePageTextLayer, SearchableRasterPage,
};
use docintel_storage::{LocalDatabase, PageRecord};
use docintel_types::{CancelToken, DocIntelResult, DocumentId, PageIndex, ResourceLimits};

/// Converts recognized words (and non-empty fallback lines) inside a [`PageOcrResult`] into a
/// positioned [`SearchablePageTextLayer`] for invisible PDF embedding (`3 Tr`).
pub fn ocr_page_to_searchable_layer(page: &PageOcrResult) -> SearchablePageTextLayer {
    let mut words = Vec::new();
    for block in &page.blocks {
        for line in &block.lines {
            if line.words.is_empty() {
                let trimmed = line.text.trim();
                if !trimmed.is_empty() {
                    words.push(InvisibleTextSpan {
                        text: trimmed.to_string(),
                        bbox: line.bbox,
                    });
                }
            } else {
                for w in &line.words {
                    let trimmed = w.text.trim();
                    if !trimmed.is_empty() {
                        words.push(InvisibleTextSpan {
                            text: trimmed.to_string(),
                            bbox: w.bbox,
                        });
                    }
                }
            }
        }
    }
    SearchablePageTextLayer {
        page_index: page.page_index,
        words,
    }
}

/// Builds a standalone searchable multi-page PDF directly from RGB8 scanned images + OCR pages.
pub fn build_searchable_pdf_with_ocr(
    pages: &[(&[u8], u32, u32, f32, &PageOcrResult)],
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("core_searchable_build")?;
    let layers: Vec<SearchablePageTextLayer> = pages
        .iter()
        .map(|(_, _, _, _, ocr)| ocr_page_to_searchable_layer(ocr))
        .collect();
    let raster_pages: Vec<SearchableRasterPage<'_>> = pages
        .iter()
        .zip(&layers)
        .map(|(&(rgb, w, h, dpi, _), layer)| SearchableRasterPage {
            rgb_bytes: rgb,
            width_px: w,
            height_px: h,
            dpi,
            words: &layer.words,
        })
        .collect();
    build_searchable_pdf_from_rgb_pages(&raster_pages, cancel)
}

/// Overlays aligned invisible (`3 Tr`) OCR text layers onto an existing image-only PDF document.
pub fn add_ocr_text_layer_to_existing_pdf(
    src_pdf_bytes: &[u8],
    ocr_pages: &[PageOcrResult],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    let layers: Vec<SearchablePageTextLayer> =
        ocr_pages.iter().map(ocr_page_to_searchable_layer).collect();
    overlay_invisible_text_layer_on_pdf(src_pdf_bytes, &layers, limits, cancel)
}

/// Indexes recognized [`PageOcrResult`] pages locally into SQLite FTS5 (`ocr_fts`) and updates
/// per-page OCR confidence status (`ocr_done`). Returns count of indexed pages.
pub fn index_ocr_pages_into_fts5(
    db: &mut LocalDatabase,
    doc_id: &DocumentId,
    pages: &[PageOcrResult],
    page_dims_pt: &[(f64, f64)],
) -> DocIntelResult<usize> {
    let mut indexed = 0usize;
    for (idx, page) in pages.iter().enumerate() {
        let mut searchable_text = page.full_text.clone();
        for tbl in &page.tables {
            let flat = tbl.to_csv();
            if !flat.trim().is_empty() {
                if !searchable_text.is_empty() {
                    searchable_text.push('\n');
                }
                searchable_text.push_str(&flat);
            }
        }
        db.index_page_text(doc_id, page.page_index, &searchable_text)?;

        let (w_pt, h_pt) = page_dims_pt.get(idx).copied().unwrap_or((595.0, 842.0));
        db.upsert_page(&PageRecord {
            doc_id: doc_id.clone(),
            page_index: PageIndex(page.page_index.0),
            width_pt: w_pt,
            height_pt: h_pt,
            rotation: 0,
            ocr_status: "ocr_done".to_string(),
            ir_blob_path: None,
            avg_confidence: Some(f64::from(page.mean_confidence.value())),
        })?;
        indexed += 1;
    }
    Ok(indexed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_ocr::math::{ExtractedFormula, FormulaKind};
    use docintel_ocr::{
        export_ocr_to_json_pretty, export_ocr_to_markdown, OcrBlock, OcrBlockKind, OcrLine,
        OcrWord, UncertaintyReport, OCR_JSON_EXPORT_SCHEMA_VERSION,
    };
    use docintel_pdf::{extract_page_text, PdfEngine, PdfiumEngine, RenderRequest};
    use docintel_storage::DocumentRecord;
    use docintel_types::{Confidence, NormalizedBBox, Provenance};

    #[test]
    fn end_to_end_searchable_pdf_fts5_and_structured_exports_align_and_search() -> DocIntelResult<()>
    {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let pdfium = PdfiumEngine::discover()?;

        // Prepare scanned RGB page (`320x200`) + simulated recovered OCR structure.
        let w = 320u32;
        let h = 200u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for y in 28..60 {
            for x in 24..220 {
                let off = (y * (w as usize) + x) * 3;
                rgb[off] = 18;
                rgb[off + 1] = 18;
                rgb[off + 2] = 18;
            }
        }

        let b1 = NormalizedBBox::new(24.0 / 320.0, 28.0 / 200.0, 120.0 / 320.0, 60.0 / 200.0)?;
        let b2 = NormalizedBBox::new(136.0 / 320.0, 28.0 / 200.0, 220.0 / 320.0, 60.0 / 200.0)?;
        let line_box =
            NormalizedBBox::new(24.0 / 320.0, 28.0 / 200.0, 220.0 / 320.0, 60.0 / 200.0)?;
        let conf = Confidence::new(0.94)?;

        let ocr_page = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Patent 2026".to_string(),
            blocks: vec![OcrBlock {
                block_id: "blk_0".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![OcrLine {
                    text: "Patent 2026".to_string(),
                    words: vec![
                        OcrWord {
                            text: "Patent".to_string(),
                            bbox: b1,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                        OcrWord {
                            text: "2026".to_string(),
                            bbox: b2,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                    ],
                    bbox: line_box,
                    confidence: conf,
                    reading_order: 0,
                    uncertain: false,
                }],
                bbox: line_box,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            }],
            tables: Vec::new(),
            formulas: vec![ExtractedFormula {
                formula_id: "eq_0".to_string(),
                kind: FormulaKind::Inline,
                bbox: b2,
                raw_text: "x = 2026".to_string(),
                latex: "x = 2026".to_string(),
                confidence: conf,
                uncertain: false,
                provenance: Provenance::RecoveredOcr,
            }],
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 8.4,
            provenance: Provenance::RecoveredOcr,
        };

        // 1. Build standalone searchable PDF + image-only reference PDF.
        let empty_ocr = PageOcrResult {
            blocks: Vec::new(),
            full_text: String::new(),
            ..ocr_page.clone()
        };
        let baseline_pdf =
            build_searchable_pdf_with_ocr(&[(&rgb, w, h, 150.0, &empty_ocr)], &cancel)?;
        let searchable_pdf = add_ocr_text_layer_to_existing_pdf(
            &baseline_pdf,
            std::slice::from_ref(&ocr_page),
            &limits,
            &cancel,
        )?;

        // Verify via live PDFium extraction & visual pixel identity!
        let handle = pdfium.open_bytes(searchable_pdf, &limits)?;
        let extracted = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;
        assert!(extracted.full_text.contains("Patent"));
        assert!(extracted.full_text.contains("2026"));
        let pat_span = extracted
            .spans
            .iter()
            .find(|s| s.text.contains("Patent"))
            .ok_or_else(|| docintel_types::DocIntelError::invalid_input("TEST", "missing span"))?;
        assert!(pat_span.bbox.iou(&b1) > 0.35);

        let base_handle = pdfium.open_bytes(baseline_pdf, &limits)?;
        let base_render = pdfium.render_page(
            &base_handle,
            &RenderRequest::at_dpi(PageIndex(0), 150),
            &cancel,
        )?;
        let srch_render =
            pdfium.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;
        assert_eq!(base_render.pixels_rgba, srch_render.pixels_rgba);

        // 2. Index into SQLite FTS5 & verify BM25 local query returns scanned OCR content!
        let mut db = LocalDatabase::open_in_memory()?;
        let doc_id = DocumentId("doc-scan-48".to_string());
        db.upsert_document(&DocumentRecord {
            id: doc_id.clone(),
            title: "Scanned Patent".to_string(),
            source_hash_sha256: "abc".repeat(21) + "a",
            blob_path: "blobs/doc.pdf".to_string(),
            page_count: 1,
            mime_type: "application/pdf".to_string(),
            created_at: 1_700_000_000,
            updated_at: 1_700_000_000,
            tags_json: "[\"ocr\"]".to_string(),
        })?;
        let indexed = index_ocr_pages_into_fts5(
            &mut db,
            &doc_id,
            std::slice::from_ref(&ocr_page),
            &[(153.6, 96.0)],
        )?;
        assert_eq!(indexed, 1);

        let hits = db.search_fts("Patent", 5)?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].doc_id, doc_id);
        assert!(hits[0].snippet.contains("Patent"));

        // 3. Structured JSON + Markdown exports validate cleanly.
        let json = export_ocr_to_json_pretty(std::slice::from_ref(&ocr_page), Some("scan.pdf"))?;
        assert!(json.contains(OCR_JSON_EXPORT_SCHEMA_VERSION));
        assert!(json.contains("Patent 2026"));

        let md = export_ocr_to_markdown(&[ocr_page], true);
        assert!(md.contains("## Page 1"));
        assert!(md.contains("Patent 2026"));
        Ok(())
    }
}

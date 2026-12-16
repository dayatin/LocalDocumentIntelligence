//! End-to-end 100% offline PDF -> Document IR -> Classification & Extractive Summarization
//! orchestration (`REQ-AI-007`, `REQ-SEC-002`).

use std::collections::HashMap;
use std::path::Path;

use docintel_ai::{
    analyze_document_ir, analyze_document_with_runtime, DocumentInput, DocumentIntelligenceConfig,
    DocumentIntelligenceReport, InferenceRuntime, IntelligenceExtensionRegistry,
    KeyValueExtractionRequest, KeyValueExtractionResult, OnnxDocumentModelsSpec,
    TranslationInputSegment, TranslationRequest, TranslationResult,
};
use docintel_pdf::{extract_document_text, PdfEngine, PdfiumEngine};
use docintel_reconstruct::{DocumentIrBuilder, IrBuildConfig, PageIrSource};
use docintel_types::{
    BlockKind, CancelToken, DocIntelError, DocIntelResult, DocumentId, DocumentIr,
    DocumentMetadata, ResourceLimits,
};

/// Result bundle combining the constructed provenance-aware [`docintel_types::DocumentIr`]
/// summary statistics with [`DocumentIntelligenceReport`].
#[derive(Debug, Clone, PartialEq)]
pub struct PdfIntelligencePipelineResult {
    /// Source document identifier assigned during IR assembly.
    pub doc_id: DocumentId,
    /// Number of pages processed locally.
    pub page_count: u32,
    /// Extracted total character count across all PDF pages.
    pub extracted_chars: usize,
    /// Grounded local classification and extractive summary report.
    pub report: DocumentIntelligenceReport,
}

/// Optional configuration for [`extract_pdf_key_values_and_translate_offline`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfExtensionOptions {
    /// Optional extractor extension identifier (defaults to registry default extractor).
    pub extractor_id: Option<String>,
    /// Optional translator extension identifier (defaults to auto-matched language pair).
    pub translator_id: Option<String>,
    /// Optional canonical key allowlist passed to key-value extraction.
    pub target_keys: Vec<String>,
    /// Optional `(source_lang, target_lang)` pair for offline document translation.
    pub translate_pair: Option<(String, String)>,
}

/// Output bundle returned by [`extract_pdf_key_values_and_translate_offline`].
#[derive(Debug, Clone, PartialEq)]
pub struct PdfExtensionPipelineResult {
    /// Source document identifier assigned during IR assembly.
    pub doc_id: DocumentId,
    /// Number of PDF pages processed locally.
    pub page_count: u32,
    /// Extracted total character count across all PDF pages.
    pub extracted_chars: usize,
    /// Structured key-value fields recovered locally with page bounds and provenance.
    pub kv_result: KeyValueExtractionResult,
    /// Optional offline translation output when `translate_pair` was specified.
    pub translation: Option<TranslationResult>,
}

fn build_pdf_document_ir(
    pdf_path: &Path,
    doc_id: &DocumentId,
    pdf_engine: &PdfiumEngine,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(DocumentIr, u32, usize)> {
    cancel.check("core_intelligence_open_pdf")?;
    let handle = pdf_engine.open(pdf_path, limits)?;
    let pdf_meta = pdf_engine.extract_metadata(&handle)?;
    let extracted_pages = extract_document_text(pdf_engine, &handle, cancel)?;
    let sizes_pt = handle.page_sizes_pt();

    let ir_meta = DocumentMetadata {
        title: pdf_meta.title.clone(),
        author: pdf_meta.author.clone(),
        language: None,
    };

    let mut builder =
        DocumentIrBuilder::new(doc_id.clone(), ir_meta, IrBuildConfig::default(), *limits)?;

    let mut extracted_chars = 0usize;
    for (idx, page_text) in extracted_pages.into_iter().enumerate() {
        cancel.check("core_intelligence_build_ir")?;
        extracted_chars = extracted_chars.saturating_add(page_text.total_chars);
        let size = sizes_pt.get(idx).copied();
        let width_pt = size.map_or(595.0, |s| s.width_pt);
        let height_pt = size.map_or(842.0, |s| s.height_pt);
        let page_index = page_text.page_index;

        builder.add_page(PageIrSource::NativePdf {
            page_index,
            width_pt,
            height_pt,
            rotation_deg: 0,
            text: page_text,
            images: Vec::new(),
            figure_blob_refs: HashMap::new(),
        })?;
    }

    let page_count = sizes_pt.len().try_into().unwrap_or(pdf_meta.page_count);
    let ir = builder.build(cancel)?;
    let final_pages = page_count.max(u32::try_from(ir.pages.len()).unwrap_or(0));
    Ok((ir, final_pages, extracted_chars))
}

/// Runs 100% offline local classification and extractive summarization on an arbitrary PDF file:
///
/// 1. Opens and validates `pdf_path` locally under `limits` via [`PdfiumEngine`].
/// 2. Extracts embedded page text streams (`docintel_pdf::extract_document_text`) and document metadata.
/// 3. Assembles a canonical provenance-tagged [`docintel_types::DocumentIr`] via [`DocumentIrBuilder`].
/// 4. Executes either deterministic TextRank + domain classification or optional local ONNX
///    sessions provided via `(runtime, models)` inside [`docintel_ai`], without any network egress.
#[allow(clippy::too_many_arguments)]
pub fn summarize_and_classify_pdf_offline(
    pdf_path: &Path,
    doc_id: DocumentId,
    pdf_engine: &PdfiumEngine,
    cfg: &DocumentIntelligenceConfig,
    runtime_opt: Option<&dyn InferenceRuntime>,
    models_opt: Option<&OnnxDocumentModelsSpec>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<PdfIntelligencePipelineResult> {
    cfg.validate()?;
    let (ir, page_count, extracted_chars) =
        build_pdf_document_ir(pdf_path, &doc_id, pdf_engine, limits, cancel)?;

    let report = match (runtime_opt, models_opt) {
        (Some(runtime), Some(models)) => {
            analyze_document_with_runtime(runtime, models, DocumentInput::Ir(&ir), cfg, cancel)?
        }
        _ => analyze_document_ir(&ir, cfg, cancel)?,
    };

    if report.summary.sentences.is_empty() && extracted_chars == 0 {
        return Err(DocIntelError::invalid_input(
            "PDF_CONTAINS_NO_TEXT",
            "PDF contains no embedded text; run Stage 4 OCR pipeline before summarization",
        ));
    }

    Ok(PdfIntelligencePipelineResult {
        doc_id,
        page_count,
        extracted_chars,
        report,
    })
}

/// Runs registered offline key-value extraction and optional offline translation extensions on a
/// PDF file via [`IntelligenceExtensionRegistry`] (`REQ-AI-008`, zero network egress).
pub fn extract_pdf_key_values_and_translate_offline(
    pdf_path: &Path,
    doc_id: DocumentId,
    pdf_engine: &PdfiumEngine,
    registry: &IntelligenceExtensionRegistry,
    options: &PdfExtensionOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<PdfExtensionPipelineResult> {
    let (ir, page_count, extracted_chars) =
        build_pdf_document_ir(pdf_path, &doc_id, pdf_engine, limits, cancel)?;

    let mut kv_req = KeyValueExtractionRequest::new(DocumentInput::Ir(&ir));
    kv_req.target_keys = options.target_keys.clone();
    let kv_result =
        registry.extract_key_values(options.extractor_id.as_deref(), &kv_req, cancel)?;

    let translation = if let Some((src_lang, dst_lang)) = &options.translate_pair {
        let mut segments = Vec::new();
        for page in &ir.pages {
            for blk in &page.blocks {
                let text_opt = match &blk.kind {
                    BlockKind::Paragraph { spans }
                    | BlockKind::Heading { spans, .. }
                    | BlockKind::ListItem { spans, .. } => {
                        let joined: String = spans
                            .iter()
                            .map(|s| s.text.trim())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if joined.is_empty() {
                            None
                        } else {
                            Some(joined)
                        }
                    }
                    BlockKind::HeaderFooter { .. }
                    | BlockKind::Table { .. }
                    | BlockKind::Formula { .. }
                    | BlockKind::Figure { .. } => None,
                };
                if let Some(txt) = text_opt {
                    segments.push(TranslationInputSegment {
                        segment_id: format!("p{}_b{}", page.index.0, blk.reading_order),
                        page_index: page.index.0,
                        text: txt,
                        provenance: blk.provenance,
                    });
                }
            }
        }
        if segments.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TRANSLATION_PDF",
                "PDF contains no translatable text blocks",
            ));
        }
        let tr_req = TranslationRequest::new(src_lang, dst_lang, segments);
        Some(registry.translate_offline(options.translator_id.as_deref(), &tr_req, cancel)?)
    } else {
        None
    };

    Ok(PdfExtensionPipelineResult {
        doc_id,
        page_count,
        extracted_chars,
        kv_result,
        translation,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use docintel_ai::{DocumentCategory, InferenceBackendMode};
    use docintel_pdf::{corpus::build_outlined_multipage_pdf, PdfiumEngine};
    use docintel_reconstruct::{
        emit_reconstructed_pdf, solve_document_layout, OflFallbackCatalog, PageLayoutConfig,
        PdfEmitConfig,
    };
    use docintel_types::{
        BlockIr, BlockKind, Confidence, DocumentId, DocumentIr, DocumentMetadata, NormalizedBBox,
        PageIndex, PageIr, Provenance, ResourceLimits, TextSpan,
    };

    use super::*;

    fn load_test_pdfium() -> DocIntelResult<PdfiumEngine> {
        let lib = PdfiumEngine::locate_library(None).ok_or_else(|| {
            DocIntelError::invalid_input("PDFIUM_MISSING", "pdfium library not found")
        })?;
        PdfiumEngine::from_library_path(&lib)
    }

    fn write_bytes_checked(path: &Path, bytes: &[u8]) -> DocIntelResult<()> {
        std::fs::write(path, bytes)
            .map_err(|e| DocIntelError::invalid_input("WRITE_TEST_PDF", format!("{e}")))
    }

    fn ir_to_pdf_bytes(
        ir: &DocumentIr,
        catalog: &OflFallbackCatalog,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<Vec<u8>> {
        let solved = solve_document_layout(ir, None, &PageLayoutConfig::default(), limits, cancel)?;
        let emitted = emit_reconstructed_pdf(
            &solved,
            None,
            catalog,
            None,
            &PdfEmitConfig::default(),
            limits,
            cancel,
        )?;
        Ok(emitted.pdf_bytes)
    }

    #[test]
    fn offline_pdf_corpus_sample_and_multi_genre_pdfs_classify_and_summarize() -> DocIntelResult<()>
    {
        let pdf_engine = load_test_pdfium()?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let cfg = DocumentIntelligenceConfig {
            max_summary_sentences: 3,
            min_sentence_chars: 20,
            ..DocumentIntelligenceConfig::default()
        };

        // 1. Validate against checked-in workspace corpus sample: tests/corpus/clean/sample_3page.pdf
        let corpus_pdf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("corpus")
            .join("clean")
            .join("sample_3page.pdf");
        assert!(
            corpus_pdf.is_file(),
            "missing checked-in corpus fixture at {}",
            corpus_pdf.display()
        );
        let corpus_res = summarize_and_classify_pdf_offline(
            &corpus_pdf,
            DocumentId("corpus-sample-3page".to_string()),
            &pdf_engine,
            &cfg,
            None,
            None,
            &limits,
            &cancel,
        )?;
        assert_eq!(corpus_res.page_count, 3);
        assert!(corpus_res.extracted_chars > 30);
        assert!(!corpus_res.report.summary.sentences.is_empty());
        assert_eq!(
            corpus_res.report.classification.backend,
            InferenceBackendMode::OfflineDeterministicExtractive
        );
        let prob_sum: f32 = corpus_res
            .report
            .classification
            .top_scores
            .iter()
            .map(|s| s.probability)
            .sum();
        assert!((prob_sum - 1.0).abs() < 1e-3);

        let scratch_dir =
            std::env::temp_dir().join(format!("docintel_core_intel_test_{}", std::process::id()));
        std::fs::create_dir_all(&scratch_dir)
            .map_err(|e| DocIntelError::invalid_input("MKDIR_TEST", format!("{e}")))?;

        // 2. Validate against multi-page outlined PDF from docintel-pdf corpus builder
        let outlined_path = scratch_dir.join("architecture_spec_outlined.pdf");
        let outlined_bytes = build_outlined_multipage_pdf(
            3,
            "System Architecture Specification Benchmark",
            "Platform Engineering",
        );
        write_bytes_checked(&outlined_path, &outlined_bytes)?;
        let spec_res = summarize_and_classify_pdf_offline(
            &outlined_path,
            DocumentId("outlined-3page".to_string()),
            &pdf_engine,
            &cfg,
            None,
            None,
            &limits,
            &cancel,
        )?;
        assert_eq!(spec_res.page_count, 3);
        assert!(!spec_res.report.summary.sentences.is_empty());

        // 3. Validate Invoice PDF and Legal NDA PDF generated on disk via OFL PDF emitter
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let bbox1 = NormalizedBBox::new(0.08, 0.08, 0.92, 0.25)?;
        let bbox2 = NormalizedBBox::new(0.08, 0.28, 0.92, 0.48)?;
        let conf = Confidence::new(0.95)?;

        let invoice_ir = DocumentIr {
            schema_version: 1,
            doc_id: DocumentId("corp-inv-2026".to_string()),
            metadata: DocumentMetadata {
                title: Some("Tax Invoice INV-2026-4410".to_string()),
                author: Some("Offline Billing".to_string()),
                language: Some("en".to_string()),
            },
            pages: vec![
                PageIr {
                    index: PageIndex(0),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![BlockIr {
                        reading_order: 0,
                        bbox: bbox1,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Paragraph {
                            spans: vec![
                                TextSpan {
                                    text: "Invoice Number INV-2026-4410 for Purchase Order PO-9910 specifies Net 30 payment terms. ".to_string(),
                                    bbox: bbox1,
                                    confidence: conf,
                                    provenance: Provenance::RecoveredDirect,
                                    is_handwritten: false,
                                },
                                TextSpan {
                                    text: "Subtotal USD 2400.00 plus tax VAT 240.00 yields Total Amount Due 2640.00 payable to vendor.".to_string(),
                                    bbox: bbox2,
                                    confidence: conf,
                                    provenance: Provenance::RecoveredDirect,
                                    is_handwritten: false,
                                },
                            ],
                        },
                        lines: Vec::new(),
                    }],
                },
                PageIr {
                    index: PageIndex(1),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![BlockIr {
                        reading_order: 0,
                        bbox: bbox1,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Billing remittance instructions apply to wire transfers referencing Invoice Number INV-2026-4410.".to_string(),
                                bbox: bbox1,
                                confidence: conf,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    }],
                },
            ],
        };
        let invoice_pdf = ir_to_pdf_bytes(&invoice_ir, &catalog, &limits, &cancel)?;
        let invoice_path = scratch_dir.join("vendor_invoice.pdf");
        write_bytes_checked(&invoice_path, &invoice_pdf)?;
        let invoice_res = summarize_and_classify_pdf_offline(
            &invoice_path,
            DocumentId("corp-inv-2026".to_string()),
            &pdf_engine,
            &cfg,
            None,
            None,
            &limits,
            &cancel,
        )?;
        assert_eq!(invoice_res.page_count, 2);
        assert_eq!(
            invoice_res.report.classification.primary_category,
            DocumentCategory::InvoiceOrReceipt
        );
        assert!(!invoice_res.report.summary.sentences.is_empty());

        // 4. Legal NDA PDF roundtrip
        let legal_ir = DocumentIr {
            schema_version: 1,
            doc_id: DocumentId("nda-contract-01".to_string()),
            metadata: DocumentMetadata {
                title: Some("Mutual Non-Disclosure Agreement".to_string()),
                author: None,
                language: Some("en".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: bbox1,
                    confidence: conf,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Paragraph {
                        spans: vec![
                            TextSpan {
                                text: "This Mutual Non-Disclosure Agreement hereby governs all Confidential Information disclosed between the Parties. ".to_string(),
                                bbox: bbox1,
                                confidence: conf,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            },
                            TextSpan {
                                text: "Recipient shall indemnify Disclosing Party against unauthorized breach and submit disputes to arbitration under governing law.".to_string(),
                                bbox: bbox2,
                                confidence: conf,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            },
                        ],
                    },
                    lines: Vec::new(),
                }],
            }],
        };
        let legal_pdf = ir_to_pdf_bytes(&legal_ir, &catalog, &limits, &cancel)?;
        let legal_path = scratch_dir.join("nda_reconstructed.pdf");
        write_bytes_checked(&legal_path, &legal_pdf)?;
        let legal_res = summarize_and_classify_pdf_offline(
            &legal_path,
            DocumentId("nda-contract-01".to_string()),
            &pdf_engine,
            &cfg,
            None,
            None,
            &limits,
            &cancel,
        )?;
        assert_eq!(
            legal_res.report.classification.primary_category,
            DocumentCategory::ContractOrLegal
        );
        assert!(!legal_res.report.summary.sentences.is_empty());

        // 5. Validate Spanish invoice PDF key-value extraction + offline es->en translation
        let es_invoice_ir = DocumentIr {
            schema_version: 1,
            doc_id: DocumentId("es-inv-502".to_string()),
            metadata: DocumentMetadata {
                title: Some("Factura INV-502".to_string()),
                author: None,
                language: Some("es".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: bbox1,
                    confidence: conf,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Paragraph {
                        spans: vec![
                            TextSpan {
                                text: "Numero de factura: INV-502 ".to_string(),
                                bbox: bbox1,
                                confidence: conf,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            },
                            TextSpan {
                                text: "Importe total: $780.00 Condiciones de pago: Neto 30 dias"
                                    .to_string(),
                                bbox: bbox2,
                                confidence: conf,
                                provenance: Provenance::RecoveredDirect,
                                is_handwritten: false,
                            },
                        ],
                    },
                    lines: Vec::new(),
                }],
            }],
        };
        let es_pdf = ir_to_pdf_bytes(&es_invoice_ir, &catalog, &limits, &cancel)?;
        let es_path = scratch_dir.join("factura_es.pdf");
        write_bytes_checked(&es_path, &es_pdf)?;

        let reg = IntelligenceExtensionRegistry::with_builtin_defaults()?;
        let ext_res = extract_pdf_key_values_and_translate_offline(
            &es_path,
            DocumentId("es-inv-502".to_string()),
            &pdf_engine,
            &reg,
            &PdfExtensionOptions {
                translate_pair: Some(("es".to_string(), "en".to_string())),
                ..PdfExtensionOptions::default()
            },
            &limits,
            &cancel,
        )?;
        assert!(ext_res
            .kv_result
            .fields
            .iter()
            .any(|f| f.key == "invoice_number" && f.value.contains("INV-502")));
        let tr = ext_res
            .translation
            .as_ref()
            .ok_or_else(|| DocIntelError::invalid_input("MISSING_TR", "missing translation"))?;
        let translated_all: String = tr
            .segments
            .iter()
            .map(|s| s.translated_text.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(translated_all.contains("invoice number"));
        assert!(translated_all.contains("$780.00"));
        assert!(translated_all.contains("payment terms"));

        let _ = std::fs::remove_dir_all(&scratch_dir);
        Ok(())
    }
}

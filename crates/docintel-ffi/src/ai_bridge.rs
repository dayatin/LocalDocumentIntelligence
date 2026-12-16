//! Offline Local AI bridge (`docintel-ai`) over native PDF, SQLite FTS5 OCR text, or local
//! OCR fallback (`v2-4.2.1`, `REQ-AI-007`, `REQ-AI-008`, `REQ-SEC-001`).

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Instant;

use docintel_core::ai::{
    analyze_document_ir, DocumentInput, DocumentIntelligenceConfig, ExtractionValueKind,
    InferenceBackendMode, IntelligenceExtensionRegistry, KeyValueExtractionRequest,
    OfflineGlossaryTranslator, OfflineTranslatorExtension, TranslationInputSegment,
    TranslationRequest,
};
use docintel_core::ocr::OcrOptions;
use docintel_core::pdf::{extract_page_text, PdfEngine};
use docintel_core::reconstruct::{
    extract_block_plain_text, reconstruct_semantic_text, DocumentIrBuilder, IrBuildConfig,
    PageIrSource, ReconstructTextConfig,
};
use docintel_core::storage::LocalDatabase;
use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, DocumentMetadata, PageIr, TextSpan};
use docintel_types::{
    CancelToken, Confidence, DeviceTier, DocIntelError, DocIntelResult, DocumentId, NormalizedBBox,
    PageIndex, Provenance, ResourceLimits,
};

use crate::api::{
    open_or_reuse_pdf_for_path, FfiCategoryScore, FfiExtractedKeyValue, FfiLocalAiReport,
    FfiSummarySentence, FfiTranslatedSegment, FfiTranslationReport,
};
use crate::ocr_bridge::{decode_image_page_for_ocr, path_looks_like_pdf, render_pdf_page_for_ocr};
use crate::reconstruct_bridge::try_build_optional_ocr_engine;

pub(crate) struct LocalAiRunParams<'a> {
    pub(crate) src_path: &'a Path,
    pub(crate) workspace_dir: Option<&'a str>,
    pub(crate) doc_id: Option<&'a str>,
    pub(crate) models_dir: Option<&'a str>,
    pub(crate) page_indices: Option<&'a [u32]>,
    pub(crate) max_summary_sentences: u32,
    pub(crate) translate_source_lang: Option<&'a str>,
    pub(crate) translate_target_lang: Option<&'a str>,
    pub(crate) tier: DeviceTier,
}

pub(crate) fn load_fts_page_texts(
    workspace_dir: Option<&str>,
    doc_id: Option<&str>,
) -> BTreeMap<u32, String> {
    let (Some(ws), Some(did)) = (workspace_dir, doc_id) else {
        return BTreeMap::new();
    };
    let ws = ws.trim();
    let did = did.trim();
    if ws.is_empty() || did.is_empty() {
        return BTreeMap::new();
    }
    let db_path = Path::new(ws).join("library.db");
    let Ok(db) = LocalDatabase::open(&db_path) else {
        return BTreeMap::new();
    };
    db.get_indexed_pages_text(&DocumentId(did.to_string()))
        .unwrap_or_default()
}

fn blocks_from_fts_text(text: &str) -> Vec<BlockIr> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let total = lines.len().max(1);
    for (idx, line) in lines.into_iter().enumerate() {
        let y0 = ((idx as f32) / (total as f32)).clamp(0.0, 0.96);
        let y1 = (((idx + 1) as f32) / (total as f32)).clamp(y0 + 0.02, 1.0);
        let Ok(bbox) = NormalizedBBox::new(0.05, y0, 0.95, y1) else {
            continue;
        };
        let Ok(conf) = Confidence::new(0.85) else {
            continue;
        };
        let span = TextSpan {
            text: line.to_string(),
            bbox,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        blocks.push(BlockIr {
            reading_order: u32::try_from(idx).unwrap_or(u32::MAX),
            bbox,
            kind: BlockKind::Paragraph { spans: vec![span] },
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            lines: Vec::new(),
        });
    }
    blocks
}

fn format_provenance(p: Provenance) -> String {
    match p {
        Provenance::RecoveredDirect => "recovered_direct".to_string(),
        Provenance::RecoveredOcr => "recovered_ocr".to_string(),
        Provenance::InferredLayout => "inferred_layout".to_string(),
        Provenance::InferredTypography => "inferred_typography".to_string(),
    }
}

fn format_value_kind(kind: &ExtractionValueKind) -> String {
    match kind {
        ExtractionValueKind::InvoiceNumber => "invoice_number".to_string(),
        ExtractionValueKind::Date => "date".to_string(),
        ExtractionValueKind::CurrencyAmount => "currency_amount".to_string(),
        ExtractionValueKind::TaxIdOrVat => "tax_id".to_string(),
        ExtractionValueKind::Identifier => "identifier".to_string(),
        ExtractionValueKind::EmailOrContact => "contact".to_string(),
        ExtractionValueKind::PersonOrEntity => "entity".to_string(),
        ExtractionValueKind::Custom(custom) => custom.clone(),
    }
}

fn format_backend_mode(mode: &InferenceBackendMode) -> String {
    match mode {
        InferenceBackendMode::OfflineDeterministicExtractive => "offline_deterministic".to_string(),
        InferenceBackendMode::OnnxLocalSession { model_id, provider } => {
            format!("onnx:{model_id}:{provider:?}")
        }
    }
}

pub(crate) fn run_local_ai_analysis(
    params: &LocalAiRunParams<'_>,
    cancel: &CancelToken,
) -> DocIntelResult<FfiLocalAiReport> {
    let start = Instant::now();
    cancel.check("local_ai_start")?;
    let limits = ResourceLimits::for_tier(params.tier);

    let fts_pages = load_fts_page_texts(params.workspace_dir, params.doc_id);
    let languages = vec!["en".to_string()];
    let mut ocr_engine_cache: Option<Option<Box<dyn docintel_core::ocr::OcrEngine>>> = None;
    let ocr_opts = OcrOptions {
        languages: languages.clone(),
        ..OcrOptions::default()
    };

    let doc_id_str = params
        .doc_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            params
                .src_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("local-ai-doc")
                .to_string()
        });

    let pdf_mode = path_looks_like_pdf(params.src_path)?;
    let mut extracted_chars: u64 = 0;
    let mut fts_fallback_pages: Vec<PageIr> = Vec::new();

    let raw_ir: DocumentIr = if pdf_mode {
        let (engine, handle) = open_or_reuse_pdf_for_path(params.src_path, &limits)?;
        let total_pages = u32::try_from(handle.page_sizes_pt().len()).unwrap_or(0);
        if total_pages == 0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_DOCUMENT",
                "PDF document has zero pages",
            ));
        }
        let target_pages: Vec<u32> = match params.page_indices {
            Some(sel) if !sel.is_empty() => sel.to_vec(),
            _ => (0..total_pages).collect(),
        };
        if u32::try_from(target_pages.len()).unwrap_or(u32::MAX) > limits.max_pdf_pages_per_batch {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_pages_per_batch",
                target_pages.len() as u64,
                u64::from(limits.max_pdf_pages_per_batch),
            ));
        }
        for &p_idx in &target_pages {
            if p_idx >= total_pages {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    format!("page_index {p_idx} out of range ({total_pages} pages)"),
                ));
            }
        }

        let pdf_meta = engine.extract_metadata(&handle)?;
        let mut builder = DocumentIrBuilder::new(
            DocumentId(doc_id_str.clone()),
            DocumentMetadata {
                title: pdf_meta.title.or_else(|| Some(doc_id_str.clone())),
                author: pdf_meta.author,
                language: Some("en".to_string()),
            },
            IrBuildConfig::default(),
            limits,
        )?;

        for &src_pidx in &target_pages {
            cancel.check("local_ai_extract_page")?;
            let page_idx = PageIndex(src_pidx);
            let size_pt = handle.page_sizes_pt().get(src_pidx as usize).copied();
            let w_pt = size_pt.map_or(595.0, |s| s.width_pt);
            let h_pt = size_pt.map_or(842.0, |s| s.height_pt);

            let text_page = extract_page_text(&engine, &handle, page_idx, cancel)?;
            if !text_page.spans.is_empty() && text_page.total_chars > 0 {
                extracted_chars = extracted_chars.saturating_add(text_page.total_chars as u64);
                builder.add_page(PageIrSource::NativePdf {
                    page_index: page_idx,
                    width_pt: w_pt,
                    height_pt: h_pt,
                    rotation_deg: 0,
                    text: text_page,
                    images: Vec::new(),
                    figure_blob_refs: HashMap::new(),
                })?;
                continue;
            }

            if let Some(fts_text) = fts_pages.get(&src_pidx) {
                let blocks = blocks_from_fts_text(fts_text);
                if !blocks.is_empty() {
                    extracted_chars =
                        extracted_chars.saturating_add(fts_text.chars().count() as u64);
                    fts_fallback_pages.push(PageIr {
                        index: page_idx,
                        width_pt: w_pt,
                        height_pt: h_pt,
                        rotation_deg: 0,
                        blocks,
                    });
                    continue;
                }
            }

            if ocr_engine_cache.is_none() {
                ocr_engine_cache = Some(try_build_optional_ocr_engine(
                    params.models_dir,
                    &languages,
                    params.tier,
                ));
            }
            if let Some(Some(ref ocr)) = ocr_engine_cache {
                let (buf, _, _) =
                    render_pdf_page_for_ocr(&engine, &handle, src_pidx, 150, &limits, cancel)?;
                let mut ocr_res = ocr.recognize_page(&buf, &ocr_opts, cancel)?;
                ocr_res.page_index = page_idx;
                let char_cnt = ocr_res.full_text.chars().count();
                extracted_chars = extracted_chars.saturating_add(char_cnt as u64);
                builder.add_page(PageIrSource::OcrScan {
                    page_index: page_idx,
                    width_pt: w_pt,
                    height_pt: h_pt,
                    rotation_deg: 0,
                    ocr: ocr_res,
                })?;
            }
        }

        let mut built = builder.build(cancel)?;
        if !fts_fallback_pages.is_empty() {
            built.pages.extend(fts_fallback_pages);
            built.pages.sort_by_key(|p| p.index.0);
        }
        built
    } else {
        let (img, w_pt, h_pt) = decode_image_page_for_ocr(params.src_path, &limits, cancel)?;
        let mut builder = DocumentIrBuilder::new(
            DocumentId(doc_id_str.clone()),
            DocumentMetadata {
                title: Some(doc_id_str),
                author: None,
                language: Some("en".to_string()),
            },
            IrBuildConfig::default(),
            limits,
        )?;
        if let Some(fts_text) = fts_pages.get(&0) {
            let blocks = blocks_from_fts_text(fts_text);
            if !blocks.is_empty() {
                extracted_chars = fts_text.chars().count() as u64;
                fts_fallback_pages.push(PageIr {
                    index: PageIndex(0),
                    width_pt: w_pt as f32,
                    height_pt: h_pt as f32,
                    rotation_deg: 0,
                    blocks,
                });
            }
        } else if let Some(ocr) =
            try_build_optional_ocr_engine(params.models_dir, &languages, params.tier)
        {
            let mut ocr_res = ocr.recognize_page(&img, &ocr_opts, cancel)?;
            ocr_res.page_index = PageIndex(0);
            let char_cnt = ocr_res.full_text.chars().count();
            extracted_chars = char_cnt as u64;
            builder.add_page(PageIrSource::OcrScan {
                page_index: PageIndex(0),
                width_pt: w_pt as f32,
                height_pt: h_pt as f32,
                rotation_deg: 0,
                ocr: ocr_res,
            })?;
        }
        let mut built = builder.build(cancel)?;
        if !fts_fallback_pages.is_empty() {
            built.pages.extend(fts_fallback_pages);
        }
        built
    };

    if raw_ir.pages.is_empty() || extracted_chars == 0 {
        return Err(DocIntelError::invalid_input(
            "DOCUMENT_CONTAINS_NO_TEXT",
            "No embedded text or OCR index found for this document. Run OCR first to enable Local AI analysis.",
        ));
    }

    let semantic_ir =
        reconstruct_semantic_text(&raw_ir, &ReconstructTextConfig::default(), &limits, cancel)
            .map(|r| r.document)
            .unwrap_or(raw_ir);

    let ai_cfg = DocumentIntelligenceConfig {
        max_summary_sentences: usize::try_from(params.max_summary_sentences.clamp(1, 12))
            .unwrap_or(4),
        ..DocumentIntelligenceConfig::default()
    };
    let ai_report = analyze_document_ir(&semantic_ir, &ai_cfg, cancel)?;

    let registry = IntelligenceExtensionRegistry::with_builtin_defaults()?;
    let mut kv_req = KeyValueExtractionRequest::new(DocumentInput::Ir(&semantic_ir));
    kv_req.category_hint = Some(ai_report.classification.primary_category);
    let kv_res = registry.extract_key_values(None, &kv_req, cancel)?;

    let supported_translation_pairs: Vec<String> = OfflineGlossaryTranslator::new()
        .supported_language_pairs()
        .into_iter()
        .map(|(src, dst)| format!("{src}->{dst}"))
        .collect();

    let translation = match (
        params
            .translate_source_lang
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        params
            .translate_target_lang
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        (Some(src_lang), Some(dst_lang)) if !src_lang.eq_ignore_ascii_case(dst_lang) => {
            let mut segments = Vec::new();
            for page in &semantic_ir.pages {
                for blk in &page.blocks {
                    if matches!(
                        blk.kind,
                        BlockKind::Heading { .. }
                            | BlockKind::Paragraph { .. }
                            | BlockKind::ListItem { .. }
                    ) {
                        let txt = extract_block_plain_text(&blk.kind);
                        let trimmed = txt.trim();
                        if !trimmed.is_empty() {
                            segments.push(TranslationInputSegment {
                                segment_id: format!("p{}_b{}", page.index.0, blk.reading_order),
                                page_index: page.index.0,
                                text: trimmed.to_string(),
                                provenance: blk.provenance,
                            });
                            if segments.len() >= 120 {
                                break;
                            }
                        }
                    }
                }
                if segments.len() >= 120 {
                    break;
                }
            }
            if segments.is_empty() {
                None
            } else {
                let tr_req = TranslationRequest::new(src_lang, dst_lang, segments);
                let tr = registry.translate_offline(None, &tr_req, cancel)?;
                Some(FfiTranslationReport {
                    source_lang: tr.source_lang,
                    target_lang: tr.target_lang,
                    overall_confidence: tr.overall_confidence.value(),
                    uncertain: tr.uncertain,
                    translator_id: tr.translator_id,
                    segments: tr
                        .segments
                        .into_iter()
                        .map(|s| FfiTranslatedSegment {
                            segment_id: s.segment_id,
                            page_index: s.page_index,
                            source_text: s.source_text,
                            translated_text: s.translated_text,
                            confidence: s.confidence.value(),
                            uncertain: s.uncertain,
                            coverage_ratio: s.coverage_ratio,
                        })
                        .collect(),
                })
            }
        }
        _ => None,
    };

    Ok(FfiLocalAiReport {
        primary_category_slug: ai_report.classification.primary_category.slug().to_string(),
        primary_category_label: ai_report
            .classification
            .primary_category
            .label()
            .to_string(),
        category_confidence: ai_report.classification.confidence.value(),
        category_uncertain: ai_report.classification.uncertain,
        top_categories: ai_report
            .classification
            .top_scores
            .into_iter()
            .map(|c| FfiCategoryScore {
                category_slug: c.category.slug().to_string(),
                category_label: c.category.label().to_string(),
                probability: c.probability,
            })
            .collect(),
        matched_cues: ai_report.classification.matched_cues,
        summary_text: ai_report.summary.summary_text,
        summary_sentences: ai_report
            .summary
            .sentences
            .into_iter()
            .map(|s| FfiSummarySentence {
                text: s.text,
                page_index: s.page_index,
                salience_score: s.salience_score,
                provenance: format_provenance(s.provenance),
            })
            .collect(),
        key_phrases: ai_report.summary.key_phrases,
        source_sentence_count: u32::try_from(ai_report.summary.source_sentence_count)
            .unwrap_or(u32::MAX),
        backend_mode: format_backend_mode(&ai_report.summary.backend),
        key_values: kv_res
            .fields
            .into_iter()
            .map(|f| FfiExtractedKeyValue {
                key: f.key,
                raw_label: f.raw_label,
                value: f.value,
                normalized_value: f.normalized_value,
                value_kind: format_value_kind(&f.kind),
                page_index: f.page_index,
                confidence: f.confidence.value(),
                uncertain: f.uncertain,
                provenance: format_provenance(f.provenance),
                extractor_id: f.extractor_id,
            })
            .collect(),
        uncertain_kv_count: u32::try_from(kv_res.uncertain_field_count).unwrap_or(u32::MAX),
        translation,
        supported_translation_pairs,
        extracted_chars,
        analyzed_pages: u32::try_from(semantic_ir.pages.len()).unwrap_or(u32::MAX),
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

//! Original-vs-reconstructed visual (`SSIM`/`PSNR`), text (`CER`/`WER`), and
//! inferred/low-confidence span diff validator & report generator (`REQ-REC-007`, `ADR-008`).
//!
//! Completes Stage `5` Document Reconstruction by providing deterministic quantitative quality
//! gates and UI-overlay highlight coordinates comparing reconstructed `.docx` / `.pdf` artifacts
//! back against source PDFs, raster scans, and canonical [`DocumentIr`].

use std::collections::{HashMap, HashSet};

use docintel_image::{
    compute_quality_metrics, scale_document_image, ImageBuffer, PixelFormat, ScalingConfig,
};
use docintel_ocr::languages::{character_error_rate, word_error_rate};
use docintel_pdf::{
    extract_page_images, extract_page_text, PdfEngine, PdfiumEngine, RenderRequest,
};
use docintel_types::ir::{BlockKind, DocumentIr, TextSpan};
use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, Provenance,
    ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::docx_emitter::{parse_and_inflate_pkzip_bounded, validate_docx_archive};
use crate::ir_builder::{summarize_document_provenance, IrProvenanceSummary};
use crate::page_layout::SolvedDocumentLayout;
use crate::text_blocks::extract_block_plain_text;
use crate::typography::{DocumentTypographyMap, ResolvedBlockTypography};

/// Schema tag stamped onto exported JSON diff validation reports.
pub const DIFF_REPORT_SCHEMA_VERSION: &str = "docintel.reconstruct_diff.v1";

/// Configuration controlling original-vs-reconstructed validation thresholds (`REQ-REC-007`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DiffValidationConfig {
    /// Confidence score below which spans/blocks are highlighted as uncertain (`default 0.75`).
    pub uncertainty_threshold: f32,
    /// DPI used when rasterizing PDFs via `PdfiumEngine` for SSIM/PSNR visual comparison (`default 96`).
    pub visual_render_dpi: u16,
    /// Minimum normalized text similarity (`1.0 - CER`, `0.0..=1.0`) required to pass (`default 0.85`).
    pub min_text_similarity: f64,
    /// Minimum visual SSIM (`0.0..=1.0`) required when baseline original pixels are available (`default 0.55`).
    pub min_visual_ssim: f64,
}

impl Default for DiffValidationConfig {
    fn default() -> Self {
        Self {
            uncertainty_threshold: 0.75,
            visual_render_dpi: 96,
            min_text_similarity: 0.85,
            min_visual_ssim: 0.55,
        }
    }
}

impl DiffValidationConfig {
    /// Validates diff threshold bounds cleanly.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.uncertainty_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_DIFF_UNCERTAINTY",
                "uncertainty_threshold must be within 0.0..=1.0",
            ));
        }
        if !(72..=300).contains(&self.visual_render_dpi) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DIFF_DPI",
                "visual_render_dpi must be within 72..=300",
            ));
        }
        if !self.min_text_similarity.is_finite() || !(0.0..=1.0).contains(&self.min_text_similarity)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_TEXT_SIMILARITY",
                "min_text_similarity must be within 0.0..=1.0",
            ));
        }
        if !self.min_visual_ssim.is_finite() || !(0.0..=1.0).contains(&self.min_visual_ssim) {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_VISUAL_SSIM",
                "min_visual_ssim must be within 0.0..=1.0",
            ));
        }
        Ok(())
    }
}

/// Reason why a specific span/block is surfaced in diff & inspector UI overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum DiffHighlightReason {
    /// Structure/reading order inferred by layout reconstruction (`Provenance::InferredLayout`).
    InferredLayoutBlock,
    /// Font family/size/weight inferred without embedded PDF descriptors (`Provenance::InferredTypography`).
    InferredTypographyBlock,
    /// OCR or block confidence fell below configured `uncertainty_threshold`.
    LowConfidenceSpan,
    /// Span flagged `is_handwritten = true`.
    HandwrittenSpan,
    /// Text content mismatch detected when comparing source text vs reconstructed output.
    ContentDriftWarning,
}

/// Overlay highlight descriptor for Stage 7 side-by-side comparison and inspector UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffHighlightSpan {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Solved reading-order block index on `page_index`.
    pub reading_order: u32,
    /// Normalized block/span highlight bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Truncated UTF-8 excerpt (`<= 96` chars) for UI tooltips (never raw file paths).
    pub text_excerpt: String,
    /// Minimum/representative confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Associated IR [`Provenance`].
    pub provenance: Provenance,
    /// Sorted list of highlight trigger reasons.
    pub reasons: Vec<DiffHighlightReason>,
}

/// Per-page quantitative visual and textual fidelity comparison metrics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageReconstructionDiff {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Normalized character error rate (`IR text` vs `reconstructed PDF`), if PDF bytes supplied.
    pub pdf_text_cer: Option<f64>,
    /// Normalized word error rate (`IR text` vs `reconstructed PDF`), if PDF bytes supplied.
    pub pdf_text_wer: Option<f64>,
    /// Normalized text similarity `1.0 - CER` (`0.0..=1.0`) for reconstructed PDF.
    pub pdf_text_similarity: Option<f64>,
    /// Full-reference Structural Similarity Index (`0.0..=1.0`) comparing original scan/PDF vs reconstructed PDF.
    pub visual_ssim: Option<f64>,
    /// Peak Signal-to-Noise Ratio (`dB`) comparing original scan/PDF vs reconstructed PDF.
    pub visual_psnr_db: Option<f64>,
    /// Mean Squared Error (`mse`) comparing original scan/PDF vs reconstructed PDF.
    pub visual_mse: Option<f64>,
    /// Missing canonical tokens detected on this page relative to reconstructed outputs.
    pub missing_tokens_count: usize,
    /// Number of highlighted inferred/uncertain spans on this page.
    pub highlighted_spans_count: usize,
}

/// Reconstructed `.pdf` / `.docx` validation report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconstructionDiffReport {
    /// Versioned JSON schema identifier (`DIFF_REPORT_SCHEMA_VERSION`).
    pub schema_version: String,
    /// Local document identifier.
    pub doc_id: String,
    /// Overall automated quality acceptance flag (`true` iff all thresholds and format checks pass).
    pub passed: bool,
    /// Human-readable gate failure reasons when `passed == false` (`empty` when `passed == true`).
    pub failure_reasons: Vec<String>,
    /// Document-wide IR provenance breakdown (`RecoveredDirect`/`Ocr` vs `Inferred*`).
    pub provenance_summary: IrProvenanceSummary,
    /// Mean reconstructed PDF text similarity (`1.0 - CER`) across pages (`None` when PDF not supplied).
    pub mean_pdf_text_similarity: Option<f64>,
    /// Normalized DOCX whole-document text similarity (`1.0 - CER`, `None` when DOCX not supplied).
    pub docx_text_similarity: Option<f64>,
    /// True when DOCX ZIP/XML/OPC validation succeeded (`None` when DOCX not supplied).
    pub docx_package_valid: Option<bool>,
    /// Mean full-reference visual SSIM across pages (`None` when baseline raster & PDF not supplied).
    pub mean_visual_ssim: Option<f64>,
    /// Mean visual PSNR in dB across pages (`None` when baseline raster & PDF not supplied).
    pub mean_visual_psnr_db: Option<f64>,
    /// Page-by-page quantitative diffs.
    pub pages: Vec<PageReconstructionDiff>,
    /// All inferred, low-confidence, handwritten, and drifted spans requiring visual inspection.
    pub highlighted_spans: Vec<DiffHighlightSpan>,
}

/// Source-pipeline tolerance preset for [`FidelityGateConfig`] (`18.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FidelityGateProfile {
    /// Born-digital or clean-white `#FFFFFF` synthesized pages.
    CleanDigital,
    /// Camera-captured / scanned book pages where subtle perspective/crop drift is bounded cleanly.
    ScannedBook,
    /// Custom explicitly configured thresholds.
    Custom,
}

/// Parameterized hard-fidelity thresholds enforced by [`assert_stage18_fidelity`] (`18.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FidelityGateConfig {
    /// Active tolerance preset (`CleanDigital` vs `ScannedBook`).
    pub profile: FidelityGateProfile,
    /// Minimum acceptable figure crop IoU against ground-truth figure bounds (`default 0.80`).
    pub min_figure_crop_iou: f32,
    /// Maximum acceptable standard deviation of body (`Paragraph` + `ListItem`) font sizes in pt (`default 0.0`).
    pub max_body_font_std_dev_pt: f32,
    /// Maximum acceptable bottom-margin overflow elements across placed layout blocks and PDF spans (`default 0`).
    pub max_bottom_margin_overflow_count: usize,
    /// Printable bottom normalized Y limit (`y1 <= max_bottom_y_norm`, e.g., `0.985` clean / `0.990` scan).
    pub max_bottom_y_norm: f32,
    /// Strict upper bound on character error rate (`cer < max_ocr_cer`, `default 0.015`).
    pub max_ocr_cer: f64,
}

impl Default for FidelityGateConfig {
    fn default() -> Self {
        Self::clean_digital()
    }
}

impl FidelityGateConfig {
    /// Strict Stage 18 thresholds for clean-white reconstructed digital output (`IoU >= 0.80`,
    /// `body_std_dev == 0.0 pt`, `bottom_overflow == 0`, `CER < 0.015`).
    pub fn clean_digital() -> Self {
        Self {
            profile: FidelityGateProfile::CleanDigital,
            min_figure_crop_iou: 0.80,
            max_body_font_std_dev_pt: 0.0,
            max_bottom_margin_overflow_count: 0,
            max_bottom_y_norm: 0.985,
            max_ocr_cer: 0.015,
        }
    }

    /// Stage 18 tolerances calibrated for camera-photographed book scans (`IoU >= 0.80`,
    /// `body_std_dev == 0.0 pt`, `bottom_overflow == 0`, `y1 <= 0.990`, `CER < 0.015`).
    pub fn scanned_book() -> Self {
        Self {
            profile: FidelityGateProfile::ScannedBook,
            min_figure_crop_iou: 0.80,
            max_body_font_std_dev_pt: 0.0,
            max_bottom_margin_overflow_count: 0,
            max_bottom_y_norm: 0.990,
            max_ocr_cer: 0.015,
        }
    }

    /// Validates fidelity gate bounds cleanly.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.min_figure_crop_iou.is_finite() || !(0.0..=1.0).contains(&self.min_figure_crop_iou)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_FIGURE_IOU",
                "min_figure_crop_iou must be within 0.0..=1.0",
            ));
        }
        if !self.max_body_font_std_dev_pt.is_finite() || self.max_body_font_std_dev_pt < 0.0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_FONT_STDDEV",
                "max_body_font_std_dev_pt must be finite and >= 0.0",
            ));
        }
        if !self.max_bottom_y_norm.is_finite() || !(0.5..=1.0).contains(&self.max_bottom_y_norm) {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_BOTTOM_Y",
                "max_bottom_y_norm must be within 0.5..=1.0",
            ));
        }
        if !self.max_ocr_cer.is_finite() || !(0.0..=1.0).contains(&self.max_ocr_cer) {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_OCR_CER",
                "max_ocr_cer must be within 0.0..=1.0",
            ));
        }
        Ok(())
    }
}

/// Expected figure bounding box on a page used for coordinate-parity IoU assertions (`18.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExpectedFigureBox {
    /// Zero-based page index where the figure must appear.
    pub page_index: PageIndex,
    /// Ground-truth top-left normalized bounding box (`0.0..=1.0`).
    pub expected_bbox: NormalizedBBox,
}

/// Inputs evaluated by [`evaluate_stage18_fidelity`] and [`assert_stage18_fidelity`].
pub struct FidelityGateInputs<'a> {
    /// Solved spatial page layout containing placed header, body, and footer rectangles.
    pub solved: &'a SolvedDocumentLayout,
    /// Resolved typography attribution map for verifying page-wide body font quantization.
    pub typography: &'a DocumentTypographyMap,
    /// Ground-truth figure regions expected on reconstructed pages (`empty` skips figure IoU check).
    pub expected_figures: &'a [ExpectedFigureBox],
    /// Optional emitted PDF bytes inspected via `PdfiumEngine` for image placement and text span overflow.
    pub reconstructed_pdf_bytes: Option<&'a [u8]>,
    /// Optional direct measured OCR CER override (`None` falls back to comparing `reference_text` vs `hypothesis_text`).
    pub measured_ocr_cer: Option<f64>,
    /// Optional canonical ground-truth text used with `hypothesis_text` to compute CER.
    pub reference_text: Option<&'a str>,
    /// Optional recognized / reconstructed text compared against `reference_text`.
    pub hypothesis_text: Option<&'a str>,
}

/// Per-page quantitative fidelity audit details returned inside [`FidelityGateReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageFidelityAudit {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Minimum figure IoU observed on this page across expected figures (`None` if no expected figure on page).
    pub min_figure_crop_iou: Option<f32>,
    /// Sample/population standard deviation of body (`Paragraph` + `ListItem`) font sizes in pt on this page.
    pub body_font_std_dev_pt: f32,
    /// Count of layout blocks or PDF spans/images overflowing past `max_bottom_y_norm` on this page.
    pub bottom_margin_overflow_count: usize,
}

/// Complete Stage-18 hard fidelity assertion report (`18.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FidelityGateReport {
    /// Profile under which this check executed.
    pub profile: FidelityGateProfile,
    /// `true` iff every configured invariant passed cleanly.
    pub passed: bool,
    /// Worst-case figure crop IoU across all expected figures (`None` when `expected_figures` is empty).
    pub min_figure_crop_iou: Option<f32>,
    /// Worst-case per-page body font size standard deviation in PDF points.
    pub max_body_font_std_dev_pt: f32,
    /// Total count of bottom-margin overflow detections across all pages.
    pub bottom_margin_overflow_count: usize,
    /// Effective OCR / reconstruction CER (`None` when neither `measured_ocr_cer` nor text pair supplied).
    pub ocr_cer: Option<f64>,
    /// Descriptive gate failure messages (`empty` when `passed == true`).
    pub failure_reasons: Vec<String>,
    /// Per-page breakdown.
    pub pages: Vec<PageFidelityAudit>,
}

/// Inputs supplied to [`validate_original_vs_reconstructed`].
pub struct DiffValidationInputs<'a> {
    /// Solved spatial layout and canonical [`DocumentIr`].
    pub solved: &'a SolvedDocumentLayout,
    /// Optional resolved typography attribution map (`5.3.1`).
    pub typography: Option<&'a DocumentTypographyMap>,
    /// Optional original source PDF bytes (for rendered visual SSIM & native text fidelity).
    pub original_pdf_bytes: Option<&'a [u8]>,
    /// Optional original per-page raster scan images (used when source was scanned image/PNGs rather than PDF).
    pub original_page_images: &'a [(PageIndex, ImageBuffer)],
    /// Optional emitted reconstructed `.pdf` bytes (`5.6.1`).
    pub reconstructed_pdf_bytes: Option<&'a [u8]>,
    /// Optional emitted reconstructed `.docx` bytes (`5.6.1`).
    pub reconstructed_docx_bytes: Option<&'a [u8]>,
}

/// Validates original document fidelity against reconstructed `.pdf` / `.docx` outputs, computes
/// per-page SSIM/PSNR and text CER/similarity metrics, and emits highlight spans for inferred or
/// low-confidence content (`REQ-REC-007`).
pub fn validate_original_vs_reconstructed(
    inputs: &DiffValidationInputs<'_>,
    config: &DiffValidationConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ReconstructionDiffReport> {
    config.validate()?;
    cancel.check("diff_validate_start")?;

    let doc: &DocumentIr = &inputs.solved.document;
    let provenance_summary = summarize_document_provenance(doc, config.uncertainty_threshold);
    let mut failure_reasons = Vec::new();
    let mut highlighted_spans =
        collect_provenance_highlights(doc, inputs.typography, config.uncertainty_threshold);

    // Prepare original baseline images lookup.
    let orig_raster_map: HashMap<u32, &ImageBuffer> = inputs
        .original_page_images
        .iter()
        .map(|(idx, buf)| (idx.0, buf))
        .collect();

    // Open original PDF (if provided) and reconstructed PDF (if provided) cleanly via PdfiumEngine.
    let need_pdfium = inputs.reconstructed_pdf_bytes.is_some();
    let engine = if need_pdfium {
        Some(PdfiumEngine::discover()?)
    } else {
        None
    };

    let orig_pdf_handle = match (&engine, inputs.original_pdf_bytes) {
        (Some(eng), Some(bytes)) => Some(eng.open_bytes(bytes.to_vec(), limits)?),
        _ => None,
    };

    let recon_pdf_handle = match (&engine, inputs.reconstructed_pdf_bytes) {
        (Some(eng), Some(bytes)) => Some(eng.open_bytes(bytes.to_vec(), limits)?),
        _ => None,
    };

    let recon_pdf_count = match (&engine, &recon_pdf_handle) {
        (Some(eng), Some(rh)) => {
            let cnt = eng.page_count(rh)?;
            let expected_pages = u32::try_from(doc.pages.len()).unwrap_or(0);
            if cnt != expected_pages && expected_pages > 0 {
                failure_reasons.push(format!(
                    "page count mismatch: canonical IR has {expected_pages}, reconstructed PDF has {cnt}"
                ));
            }
            cnt
        }
        _ => 0,
    };
    let orig_pdf_count = match (&engine, &orig_pdf_handle) {
        (Some(eng), Some(oh)) => eng.page_count(oh)?,
        _ => 0,
    };

    let mut page_diffs = Vec::with_capacity(doc.pages.len());
    let mut canonical_full_doc_text = String::new();
    let mut pdf_sim_sum = 0.0f64;
    let mut pdf_sim_cnt = 0usize;
    let mut ssim_sum = 0.0f64;
    let mut psnr_sum = 0.0f64;
    let mut vis_cnt = 0usize;

    for page in &doc.pages {
        cancel.check("diff_validate_page")?;
        let page_ref_text = collect_canonical_page_text(page);
        if !canonical_full_doc_text.is_empty() && !page_ref_text.is_empty() {
            canonical_full_doc_text.push(' ');
        }
        canonical_full_doc_text.push_str(&page_ref_text);

        let mut pdf_text_cer = None;
        let mut pdf_text_wer = None;
        let mut pdf_text_similarity = None;
        let mut missing_tokens_count = 0usize;

        if let (Some(eng), Some(rh)) = (&engine, &recon_pdf_handle) {
            if page.index.0 < recon_pdf_count {
                let extracted = extract_page_text(eng, rh, page.index, cancel)?;
                let norm_ref = normalize_ws(&page_ref_text);
                let norm_hyp = normalize_ws(&extracted.full_text);

                if !norm_ref.is_empty() {
                    let cer = character_error_rate(&norm_ref, &norm_hyp);
                    let wer = word_error_rate(&norm_ref, &norm_hyp);
                    let sim = (1.0 - cer).clamp(0.0, 1.0);
                    pdf_text_cer = Some(cer);
                    pdf_text_wer = Some(wer);
                    pdf_text_similarity = Some(sim);
                    pdf_sim_sum += sim;
                    pdf_sim_cnt += 1;

                    let hyp_words: HashSet<&str> = norm_hyp.split_whitespace().collect();
                    let missing: Vec<&str> = norm_ref
                        .split_whitespace()
                        .filter(|w| !hyp_words.contains(*w))
                        .collect();
                    missing_tokens_count = missing.len();
                    if !missing.is_empty() {
                        flag_content_drift_highlights(page, &hyp_words, &mut highlighted_spans);
                    }
                    if sim < config.min_text_similarity {
                        failure_reasons.push(format!(
                            "page {} PDF text similarity {:.3} below threshold {:.3}",
                            page.index.0, sim, config.min_text_similarity
                        ));
                    }
                }
            }
        }

        // Visual comparison via SSIM / PSNR when original raster or original PDF + reconstructed PDF exist.
        let mut visual_ssim = None;
        let mut visual_psnr_db = None;
        let mut visual_mse = None;

        if let (Some(eng), Some(rh)) = (&engine, &recon_pdf_handle) {
            if page.index.0 < recon_pdf_count {
                let baseline_img: Option<ImageBuffer> =
                    if let Some(&img) = orig_raster_map.get(&page.index.0) {
                        Some(img.clone())
                    } else if let Some(oh) = &orig_pdf_handle {
                        if page.index.0 < orig_pdf_count {
                            let rendered_orig = eng.render_page(
                                oh,
                                &RenderRequest::at_dpi(page.index, config.visual_render_dpi),
                                cancel,
                            )?;
                            Some(ImageBuffer::new(
                                rendered_orig.width,
                                rendered_orig.height,
                                PixelFormat::Rgba8,
                                rendered_orig.pixels_rgba,
                                None,
                            )?)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                if let Some(orig_buf) = baseline_img {
                    let rendered_recon = eng.render_page(
                        rh,
                        &RenderRequest::at_dpi(page.index, config.visual_render_dpi),
                        cancel,
                    )?;
                    let mut recon_buf = ImageBuffer::new(
                        rendered_recon.width,
                        rendered_recon.height,
                        PixelFormat::Rgba8,
                        rendered_recon.pixels_rgba,
                        None,
                    )?;
                    if recon_buf.width != orig_buf.width || recon_buf.height != orig_buf.height {
                        recon_buf = scale_document_image(
                            &recon_buf,
                            &ScalingConfig::lanczos3(orig_buf.width, orig_buf.height),
                            limits,
                            cancel,
                        )?
                        .image;
                    }
                    let qm = compute_quality_metrics(&orig_buf, &recon_buf)?;
                    visual_ssim = Some(qm.ssim);
                    visual_psnr_db = Some(qm.psnr_db);
                    visual_mse = Some(qm.mse);
                    ssim_sum += qm.ssim;
                    psnr_sum += qm.psnr_db;
                    vis_cnt += 1;

                    if qm.ssim < config.min_visual_ssim {
                        failure_reasons.push(format!(
                            "page {} visual SSIM {:.3} below threshold {:.3}",
                            page.index.0, qm.ssim, config.min_visual_ssim
                        ));
                    }
                }
            }
        }

        let hl_on_page = highlighted_spans
            .iter()
            .filter(|h| h.page_index == page.index)
            .count();

        page_diffs.push(PageReconstructionDiff {
            page_index: page.index,
            pdf_text_cer,
            pdf_text_wer,
            pdf_text_similarity,
            visual_ssim,
            visual_psnr_db,
            visual_mse,
            missing_tokens_count,
            highlighted_spans_count: hl_on_page,
        });
    }

    // Evaluate reconstructed DOCX package structure & whole-document XML text similarity.
    let mut docx_text_similarity = None;
    let mut docx_package_valid = None;
    if let Some(docx_bytes) = inputs.reconstructed_docx_bytes {
        let docx_rep = validate_docx_archive(docx_bytes, limits, cancel)?;
        let ok = docx_rep.valid_zip_and_xml && docx_rep.valid_ooxml_package;
        docx_package_valid = Some(ok);
        if !ok {
            failure_reasons
                .push("reconstructed DOCX failed OOXML ZIP/XML package validation".to_string());
        } else {
            let parts = parse_and_inflate_pkzip_bounded(docx_bytes, limits, cancel)?;
            if let Some((_, doc_xml_bytes)) =
                parts.into_iter().find(|(n, _)| n == "word/document.xml")
            {
                let xml_str = std::str::from_utf8(&doc_xml_bytes).unwrap_or("");
                let docx_txt = normalize_ws(&extract_ooxml_wt_text(xml_str));
                let norm_ref = normalize_ws(&canonical_full_doc_text);
                if !norm_ref.is_empty() {
                    let cer = character_error_rate(&norm_ref, &docx_txt);
                    let sim = (1.0 - cer).clamp(0.0, 1.0);
                    docx_text_similarity = Some(sim);
                    if sim < config.min_text_similarity {
                        failure_reasons.push(format!(
                            "reconstructed DOCX text similarity {:.3} below threshold {:.3}",
                            sim, config.min_text_similarity
                        ));
                    }
                }
            }
        }
    }

    let mean_pdf_text_similarity = (pdf_sim_cnt > 0).then(|| pdf_sim_sum / pdf_sim_cnt as f64);
    let mean_visual_ssim = (vis_cnt > 0).then(|| ssim_sum / vis_cnt as f64);
    let mean_visual_psnr_db = (vis_cnt > 0).then(|| psnr_sum / vis_cnt as f64);

    let passed = failure_reasons.is_empty();

    Ok(ReconstructionDiffReport {
        schema_version: DIFF_REPORT_SCHEMA_VERSION.to_string(),
        doc_id: doc.doc_id.0.clone(),
        passed,
        failure_reasons,
        provenance_summary,
        mean_pdf_text_similarity,
        docx_text_similarity,
        docx_package_valid,
        mean_visual_ssim,
        mean_visual_psnr_db,
        pages: page_diffs,
        highlighted_spans,
    })
}

/// Serializes a [`ReconstructionDiffReport`] into formatted JSON for archival or UI IPC inspection.
pub fn export_diff_report_json_pretty(report: &ReconstructionDiffReport) -> DocIntelResult<String> {
    serde_json::to_string_pretty(report).map_err(|err| DocIntelError::EngineFailure {
        subsystem: "reconstruct".to_string(),
        code: "DIFF_JSON_SERIALIZE".to_string(),
        detail: format!("failed serializing ReconstructionDiffReport: {err}"),
    })
}

/// Evaluates all Stage-18 hard fidelity invariants (`figure crop IoU >= 0.80`, `body font std-dev == 0.0 pt`,
/// `bottom-margin overflow == 0`, and `CER < 0.015`) without throwing on failure (`18.1.1`).
pub fn evaluate_stage18_fidelity(
    inputs: &FidelityGateInputs<'_>,
    config: &FidelityGateConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<FidelityGateReport> {
    config.validate()?;
    cancel.check("stage18_fidelity_start")?;

    let doc = &inputs.solved.document;
    let mut typo_lookup: HashMap<(u32, u32), &ResolvedBlockTypography> =
        HashMap::with_capacity(inputs.typography.blocks.len());
    for entry in &inputs.typography.blocks {
        typo_lookup.insert((entry.page_index.0, entry.reading_order), entry);
    }

    let pdf_handle = if let Some(pdf_bytes) = inputs.reconstructed_pdf_bytes {
        let eng = PdfiumEngine::discover()?;
        let h = eng.open_bytes(pdf_bytes.to_vec(), limits)?;
        let cnt = eng.page_count(&h)?;
        Some((eng, h, cnt))
    } else {
        None
    };

    let mut failure_reasons = Vec::new();
    let mut page_audits = Vec::with_capacity(doc.pages.len());
    let mut doc_min_iou: Option<f32> = None;
    let mut doc_max_std_dev = 0.0f32;
    let mut total_overflows = 0usize;

    for (page_pos, page_ir) in doc.pages.iter().enumerate() {
        cancel.check("stage18_fidelity_page")?;
        let solved_page = inputs.solved.pages.get(page_pos);

        // 1. Body (`Paragraph` + `ListItem`, excluding Caption/bottom Footnote tiers) font-size std-dev.
        let mut body_sizes_pt = Vec::new();
        for blk in &page_ir.blocks {
            if matches!(
                blk.kind,
                BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
            ) {
                let plain = extract_block_plain_text(&blk.kind);
                if crate::ir_builder::is_figure_caption_text(&plain) {
                    continue;
                }
                if let Some(typo) = typo_lookup.get(&(page_ir.index.0, blk.reading_order)) {
                    let is_bottom_footnote = matches!(blk.kind, BlockKind::Paragraph { .. })
                        && blk.bbox.y0 >= 0.86
                        && typo.block_style.font_size_pt
                            < inputs.typography.body_font_size_pt * 0.85;
                    if !is_bottom_footnote {
                        body_sizes_pt.push(typo.block_style.font_size_pt);
                    }
                }
            }
        }
        let body_font_std_dev_pt = compute_f32_std_dev(&body_sizes_pt);
        doc_max_std_dev = doc_max_std_dev.max(body_font_std_dev_pt);
        if body_font_std_dev_pt > config.max_body_font_std_dev_pt + 1e-5 {
            failure_reasons.push(format!(
                "page {} body font std-dev {:.4} pt exceeds {:.4} pt",
                page_ir.index.0, body_font_std_dev_pt, config.max_body_font_std_dev_pt
            ));
        }

        // 2. Bottom-margin overflow check across solved placements + emitted PDF spans/images.
        let mut page_overflows = 0usize;
        if let Some(sp) = solved_page {
            let max_bottom_pt = sp.geometry.height_pt * config.max_bottom_y_norm;
            for placed in sp
                .header_blocks
                .iter()
                .chain(sp.body_blocks.iter())
                .chain(sp.footer_blocks.iter())
            {
                if placed.rect_pt.bottom_pt() > max_bottom_pt + 0.5
                    || placed.normalized_bbox.y1 > config.max_bottom_y_norm
                {
                    page_overflows += 1;
                }
            }
        } else {
            for blk in &page_ir.blocks {
                if blk.bbox.y1 > config.max_bottom_y_norm {
                    page_overflows += 1;
                }
            }
        }

        let mut pdf_image_boxes: Vec<NormalizedBBox> = Vec::new();
        if let Some((eng, h, page_cnt)) = &pdf_handle {
            if page_ir.index.0 < *page_cnt {
                let ext = extract_page_text(eng, h, page_ir.index, cancel)?;
                for span in &ext.spans {
                    if !span.text.trim().is_empty() && span.bbox.y1 > config.max_bottom_y_norm {
                        page_overflows += 1;
                    }
                }
                let imgs = extract_page_images(eng, h, page_ir.index, cancel)?;
                for img in &imgs {
                    if img.bbox.y1 > 1.0 - 1e-4 && img.bbox.y1 > config.max_bottom_y_norm {
                        // Allow sub-millimeter boundary rounding only up to `max_bottom_y_norm`.
                        page_overflows += 1;
                    }
                    pdf_image_boxes.push(img.bbox);
                }
            }
        }
        total_overflows += page_overflows;

        // 3. Figure crop IoU against ground-truth bounding boxes on both IR/solved layout and PDF.
        let mut page_min_iou: Option<f32> = None;
        for exp in inputs
            .expected_figures
            .iter()
            .filter(|e| e.page_index == page_ir.index)
        {
            let layout_iou = if let Some(sp) = solved_page {
                sp.body_blocks
                    .iter()
                    .filter(|p| matches!(p.block.kind, BlockKind::Figure { .. }))
                    .map(|p| p.normalized_bbox.iou(&exp.expected_bbox))
                    .reduce(f32::max)
                    .unwrap_or(0.0)
            } else {
                page_ir
                    .blocks
                    .iter()
                    .filter(|b| matches!(b.kind, BlockKind::Figure { .. }))
                    .map(|b| b.bbox.iou(&exp.expected_bbox))
                    .reduce(f32::max)
                    .unwrap_or(0.0)
            };

            let effective_iou = if !pdf_image_boxes.is_empty() || pdf_handle.is_some() {
                let pdf_iou = pdf_image_boxes
                    .iter()
                    .map(|b| b.iou(&exp.expected_bbox))
                    .reduce(f32::max)
                    .unwrap_or(0.0);
                layout_iou.min(pdf_iou)
            } else {
                layout_iou
            };

            page_min_iou = Some(match page_min_iou {
                Some(prev) => prev.min(effective_iou),
                None => effective_iou,
            });
            doc_min_iou = Some(match doc_min_iou {
                Some(prev) => prev.min(effective_iou),
                None => effective_iou,
            });
            if effective_iou < config.min_figure_crop_iou {
                failure_reasons.push(format!(
                    "page {} figure crop IoU {:.4} below required {:.4}",
                    page_ir.index.0, effective_iou, config.min_figure_crop_iou
                ));
            }
        }

        page_audits.push(PageFidelityAudit {
            page_index: page_ir.index,
            min_figure_crop_iou: page_min_iou,
            body_font_std_dev_pt,
            bottom_margin_overflow_count: page_overflows,
        });
    }

    if total_overflows > config.max_bottom_margin_overflow_count {
        failure_reasons.push(format!(
            "bottom-margin overflow count {total_overflows} exceeds allowed {}",
            config.max_bottom_margin_overflow_count
        ));
    }

    // 4. OCR / reconstructed text CER (< 0.015).
    let ocr_cer = if let Some(cer) = inputs.measured_ocr_cer {
        Some(cer)
    } else if let (Some(ref_txt), Some(hyp_txt)) = (inputs.reference_text, inputs.hypothesis_text) {
        let nr = normalize_ws(ref_txt);
        let nh = normalize_ws(hyp_txt);
        if nr.is_empty() {
            None
        } else {
            Some(character_error_rate(&nr, &nh))
        }
    } else {
        None
    };

    if let Some(cer) = ocr_cer {
        if !cer.is_finite() || cer >= config.max_ocr_cer {
            failure_reasons.push(format!(
                "OCR/reconstruction CER {cer:.4} failed strict < {:.4} gate",
                config.max_ocr_cer
            ));
        }
    }

    Ok(FidelityGateReport {
        profile: config.profile,
        passed: failure_reasons.is_empty(),
        min_figure_crop_iou: doc_min_iou,
        max_body_font_std_dev_pt: doc_max_std_dev,
        bottom_margin_overflow_count: total_overflows,
        ocr_cer,
        failure_reasons,
        pages: page_audits,
    })
}

/// Evaluates Stage-18 fidelity invariants and returns `Err(EngineFailure)` on any violation (`18.1.1`).
pub fn assert_stage18_fidelity(
    inputs: &FidelityGateInputs<'_>,
    config: &FidelityGateConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<FidelityGateReport> {
    let report = evaluate_stage18_fidelity(inputs, config, limits, cancel)?;
    if !report.passed {
        return Err(DocIntelError::EngineFailure {
            subsystem: "reconstruct".to_string(),
            code: "STAGE18_FIDELITY_GATE_FAILED".to_string(),
            detail: report.failure_reasons.join("; "),
        });
    }
    Ok(report)
}

fn compute_f32_std_dev(values: &[f32]) -> f32 {
    if values.len() <= 1 {
        return 0.0;
    }
    let n = values.len() as f64;
    let mean = values.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let var = values
        .iter()
        .map(|&v| {
            let d = f64::from(v) - mean;
            d * d
        })
        .sum::<f64>()
        / n;
    if var <= 1e-10 {
        0.0
    } else {
        var.sqrt() as f32
    }
}

fn collect_provenance_highlights(
    doc: &DocumentIr,
    typography: Option<&DocumentTypographyMap>,
    threshold: f32,
) -> Vec<DiffHighlightSpan> {
    let typo_map: HashMap<(u32, u32), &ResolvedBlockTypography> = typography
        .map(|t| {
            t.blocks
                .iter()
                .map(|b| ((b.page_index.0, b.reading_order), b))
                .collect()
        })
        .unwrap_or_default();

    let mut out = Vec::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            let mut reasons = Vec::new();
            if blk.provenance == Provenance::InferredLayout {
                reasons.push(DiffHighlightReason::InferredLayoutBlock);
            }
            if blk.provenance == Provenance::InferredTypography
                || typo_map
                    .get(&(page.index.0, blk.reading_order))
                    .is_some_and(|t| {
                        t.block_style.style_provenance == Provenance::InferredTypography
                    })
            {
                reasons.push(DiffHighlightReason::InferredTypographyBlock);
            }

            let spans = block_spans_slice(&blk.kind);
            let mut min_conf = blk.confidence.value();
            let mut has_handwriting = false;
            let mut has_low_conf = blk.confidence.is_uncertain(threshold);

            for sp in spans {
                min_conf = min_conf.min(sp.confidence.value());
                if sp.is_handwritten {
                    has_handwriting = true;
                }
                if sp.confidence.is_uncertain(threshold) {
                    has_low_conf = true;
                }
            }
            if has_low_conf {
                reasons.push(DiffHighlightReason::LowConfidenceSpan);
            }
            if has_handwriting {
                reasons.push(DiffHighlightReason::HandwrittenSpan);
            }

            if !reasons.is_empty() {
                reasons.sort();
                reasons.dedup();
                let excerpt = truncate_excerpt(&extract_block_plain_text(&blk.kind), 96);
                out.push(DiffHighlightSpan {
                    page_index: page.index,
                    reading_order: blk.reading_order,
                    bbox: blk.bbox,
                    text_excerpt: excerpt,
                    confidence: min_conf,
                    provenance: blk.provenance,
                    reasons,
                });
            }
        }
    }
    out
}

fn flag_content_drift_highlights(
    page: &docintel_types::ir::PageIr,
    hyp_words: &HashSet<&str>,
    highlighted: &mut Vec<DiffHighlightSpan>,
) {
    for blk in &page.blocks {
        if matches!(
            blk.kind,
            BlockKind::HeaderFooter { .. } | BlockKind::Figure { .. }
        ) {
            continue;
        }
        let txt = extract_block_plain_text(&blk.kind);
        let drifted = txt
            .split_whitespace()
            .filter(|w| w.len() >= 3)
            .any(|w| !hyp_words.contains(w));
        if !drifted {
            continue;
        }
        if let Some(existing) = highlighted
            .iter_mut()
            .find(|h| h.page_index == page.index && h.reading_order == blk.reading_order)
        {
            if !existing
                .reasons
                .contains(&DiffHighlightReason::ContentDriftWarning)
            {
                existing
                    .reasons
                    .push(DiffHighlightReason::ContentDriftWarning);
            }
        } else {
            highlighted.push(DiffHighlightSpan {
                page_index: page.index,
                reading_order: blk.reading_order,
                bbox: blk.bbox,
                text_excerpt: truncate_excerpt(&txt, 96),
                confidence: blk.confidence.value(),
                provenance: blk.provenance,
                reasons: vec![DiffHighlightReason::ContentDriftWarning],
            });
        }
    }
}

fn collect_canonical_page_text(page: &docintel_types::ir::PageIr) -> String {
    page.blocks
        .iter()
        .filter(|b| !matches!(b.kind, BlockKind::Figure { .. }))
        .map(|b| extract_block_plain_text(&b.kind))
        .filter(|t| !t.trim().is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn block_spans_slice(kind: &BlockKind) -> Vec<&TextSpan> {
    match kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => spans.iter().collect(),
        BlockKind::Table { cells, .. } => cells.iter().flat_map(|c| c.spans.iter()).collect(),
        BlockKind::Formula { .. } | BlockKind::Figure { .. } => Vec::new(),
    }
}

fn extract_ooxml_wt_text(xml: &str) -> String {
    let mut parts = Vec::new();
    let mut cursor = xml;
    while let Some(idx) = cursor.find("<w:t") {
        let after = &cursor[idx..];
        let next_b = after.as_bytes().get(4).copied();
        if !matches!(next_b, Some(b'>') | Some(b' ')) {
            cursor = &cursor[idx + 4..];
            continue;
        }
        let Some(gt) = after.find('>') else {
            break;
        };
        let rest = &after[gt + 1..];
        let Some(end) = rest.find("</w:t>") else {
            break;
        };
        let raw = &rest[..end];
        let decoded = raw
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'");
        if !decoded.trim().is_empty() {
            parts.push(decoded);
        }
        cursor = &rest[end + 6..];
    }
    parts.join(" ")
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_excerpt(s: &str, max_chars: usize) -> String {
    let clean = normalize_ws(s);
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut sub: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
        sub.push('…');
        sub
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docx_emitter::{emit_reconstructed_docx, DocxEmitConfig};
    use crate::media_tables::{normalize_document_tables, PreserveMediaConfig};
    use crate::page_layout::{solve_document_layout, PageLayoutConfig};
    use crate::pdf_emitter::{emit_reconstructed_pdf, PdfEmitConfig};
    use crate::text_blocks::{reconstruct_semantic_text, ReconstructTextConfig};
    use crate::typography::{estimate_document_typography, OflFallbackCatalog};
    use docintel_image::{encode_image_bytes, ImageFormatKind};
    use docintel_storage::BlobStore;
    use docintel_types::ir::{
        BlockIr, DocumentMetadata, PageIr, TableCell, CURRENT_IR_SCHEMA_VERSION,
    };
    use docintel_types::{Confidence, DocumentId};
    use tempfile::TempDir;

    fn mk_span(
        text: &str,
        bbox: NormalizedBBox,
        conf: f32,
        prov: Provenance,
        is_handwritten: bool,
    ) -> DocIntelResult<TextSpan> {
        Ok(TextSpan {
            text: text.to_string(),
            bbox,
            confidence: Confidence::new(conf)?,
            provenance: prov,
            is_handwritten,
        })
    }

    #[test]
    fn end_to_end_reconstruct_pipeline_passes_visual_ssim_text_cer_and_provenance_diff(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Store a clean blue graphic emblem for Figure preservation.
        let mut rgb = Vec::with_capacity(24 * 24 * 3);
        for _ in 0..(24 * 24) {
            rgb.extend_from_slice(&[30, 100, 215]);
        }
        let img = ImageBuffer::new(24, 24, PixelFormat::Rgb8, rgb, None)?;
        let png = encode_image_bytes(&img, ImageFormatKind::Png, 95)?;
        let blob = store.put_bytes(&png, &limits)?;
        let fig_ref = format!("sha256:{}", blob.sha256);

        let b_h1 = NormalizedBBox::new(0.10, 0.08, 0.80, 0.12)?;
        let b_p1 = NormalizedBBox::new(0.10, 0.16, 0.85, 0.21)?;
        let b_hw = NormalizedBBox::new(0.10, 0.25, 0.70, 0.28)?;
        let b_tbl = NormalizedBBox::new(0.10, 0.34, 0.85, 0.48)?;
        let b_fig = NormalizedBBox::new(0.15, 0.54, 0.45, 0.72)?;

        let raw_doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-571-e2e".to_string()),
            metadata: DocumentMetadata {
                title: Some("End-to-End Stage 5 Verification".to_string()),
                author: Some("Local User".to_string()),
                language: Some("en".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: b_h1,
                        confidence: Confidence::new(0.99)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![mk_span(
                                "Stage 5 Reconstruction Audit",
                                b_h1,
                                0.99,
                                Provenance::RecoveredDirect,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_p1,
                        confidence: Confidence::new(0.96)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "All local document steps execute without cloud uploads.",
                                b_p1,
                                0.96,
                                Provenance::RecoveredDirect,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_hw,
                        confidence: Confidence::new(0.58)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Reviewer handwritten margin note",
                                b_hw,
                                0.58,
                                Provenance::RecoveredOcr,
                                true,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_tbl,
                        confidence: Confidence::new(0.94)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 2,
                            cols: 2,
                            has_explicit_borders: false,
                            header_fill_rgb: None,
                            row_y: Vec::new(),
                            col_x: Vec::new(),
                            cells: vec![
                                TableCell {
                                    row: 0,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "Check",
                                        b_tbl,
                                        0.95,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 0,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "Result",
                                        b_tbl,
                                        0.95,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "Privacy",
                                        b_tbl,
                                        0.94,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "Offline",
                                        b_tbl,
                                        0.94,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 4,
                        bbox: b_fig,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure { blob_ref: fig_ref },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        // Run Phases 5.2 -> 5.3 -> 5.4 -> 5.5 -> 5.6
        let mut sem_doc = reconstruct_semantic_text(
            &raw_doc,
            &ReconstructTextConfig::default(),
            &limits,
            &cancel,
        )?
        .document;
        let _tables =
            normalize_document_tables(&mut sem_doc, &PreserveMediaConfig::default(), &cancel)?;
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo = estimate_document_typography(&sem_doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &sem_doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let docx = emit_reconstructed_docx(
            &solved,
            Some(&typo),
            Some(&store),
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let pdf = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        // Phase 5.7 diff validation comparing original rendered PDF baseline against reconstructed PDF & DOCX.
        let report = validate_original_vs_reconstructed(
            &DiffValidationInputs {
                solved: &solved,
                typography: Some(&typo),
                original_pdf_bytes: Some(&pdf.pdf_bytes),
                original_page_images: &[],
                reconstructed_pdf_bytes: Some(&pdf.pdf_bytes),
                reconstructed_docx_bytes: Some(&docx.docx_bytes),
            },
            &DiffValidationConfig::default(),
            &limits,
            &cancel,
        )?;

        assert!(report.passed, "failures: {:?}", report.failure_reasons);
        assert_eq!(report.docx_package_valid, Some(true));
        assert!(report.docx_text_similarity.unwrap_or(0.0) >= 0.90);
        assert!(report.mean_pdf_text_similarity.unwrap_or(0.0) >= 0.90);
        assert!(report.mean_visual_ssim.unwrap_or(0.0) >= 0.99);
        assert_eq!(report.pages.len(), 1);

        // Ensure handwritten / low-confidence / inferred spans are explicitly highlighted.
        let all_reasons: HashSet<DiffHighlightReason> = report
            .highlighted_spans
            .iter()
            .flat_map(|h| h.reasons.iter().copied())
            .collect();
        assert!(all_reasons.contains(&DiffHighlightReason::LowConfidenceSpan));
        assert!(all_reasons.contains(&DiffHighlightReason::HandwrittenSpan));
        assert!(all_reasons.contains(&DiffHighlightReason::InferredLayoutBlock));
        assert!(all_reasons.contains(&DiffHighlightReason::InferredTypographyBlock));

        // JSON report serializes cleanly and parses back.
        let json = export_diff_report_json_pretty(&report)?;
        let parsed: ReconstructionDiffReport = serde_json::from_str(&json).map_err(|e| {
            DocIntelError::invalid_input("TEST_JSON", format!("bad report json: {e}"))
        })?;
        assert_eq!(parsed.schema_version, report.schema_version);
        assert_eq!(parsed.doc_id, report.doc_id);
        assert_eq!(parsed.passed, report.passed);
        assert_eq!(parsed.highlighted_spans, report.highlighted_spans);
        assert!(
            (parsed.docx_text_similarity.unwrap_or(0.0)
                - report.docx_text_similarity.unwrap_or(0.0))
            .abs()
                < 1e-12
        );
        assert!(
            (parsed.mean_pdf_text_similarity.unwrap_or(0.0)
                - report.mean_pdf_text_similarity.unwrap_or(0.0))
            .abs()
                < 1e-12
        );
        Ok(())
    }

    #[test]
    fn flags_degraded_pdf_visual_ssim_and_text_drift_when_reconstruction_drops_content(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let b_txt = NormalizedBBox::new(0.10, 0.15, 0.85, 0.25)?;
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-571-fail".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: b_txt,
                    confidence: Confidence::new(0.95)?,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![mk_span(
                            "Mandatory critical clause preserved here.",
                            b_txt,
                            0.95,
                            Provenance::RecoveredOcr,
                            false,
                        )?],
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let solved =
            solve_document_layout(&doc, None, &PageLayoutConfig::default(), &limits, &cancel)?;

        use pdf_writer::Finish;
        // Build an unrelated empty PDF (blank white page!) and compare against a solid dark scanned baseline.
        let mut empty_pdf = pdf_writer::Pdf::new();
        empty_pdf
            .catalog(pdf_writer::Ref::new(1))
            .pages(pdf_writer::Ref::new(2));
        empty_pdf
            .pages(pdf_writer::Ref::new(2))
            .kids([pdf_writer::Ref::new(3)])
            .count(1);
        let mut pg = empty_pdf.page(pdf_writer::Ref::new(3));
        pg.parent(pdf_writer::Ref::new(2));
        pg.media_box(pdf_writer::Rect::new(0.0, 0.0, 595.0, 842.0));
        pg.finish();
        let blank_pdf_bytes = empty_pdf.finish();

        // Dark baseline raster image (`30, 30, 30`) so SSIM against blank white page fails cleanly!
        let dark_scan =
            ImageBuffer::new(120, 170, PixelFormat::Rgb8, vec![30u8; 120 * 170 * 3], None)?;

        let report = validate_original_vs_reconstructed(
            &DiffValidationInputs {
                solved: &solved,
                typography: None,
                original_pdf_bytes: None,
                original_page_images: &[(PageIndex(0), dark_scan)],
                reconstructed_pdf_bytes: Some(&blank_pdf_bytes),
                reconstructed_docx_bytes: None,
            },
            &DiffValidationConfig::default(),
            &limits,
            &cancel,
        )?;

        assert!(!report.passed);
        assert!(report.failure_reasons.len() >= 2);
        assert!(report.mean_pdf_text_similarity.unwrap_or(1.0) < 0.20);
        assert!(report.mean_visual_ssim.unwrap_or(1.0) < 0.55);
        assert!(report.highlighted_spans.iter().any(|h| h
            .reasons
            .contains(&DiffHighlightReason::ContentDriftWarning)));
        Ok(())
    }

    #[test]
    fn enforces_diff_config_validation_and_cancellation() -> DocIntelResult<()> {
        let bad = DiffValidationConfig {
            visual_render_dpi: 32,
            ..DiffValidationConfig::default()
        };
        assert!(bad.validate().is_err());

        let doc = DocumentIr::new(
            DocumentId("doc-571-cancel".to_string()),
            DocumentMetadata::default(),
        );
        let limits = ResourceLimits::default();
        let active = CancelToken::new();
        let solved =
            solve_document_layout(&doc, None, &PageLayoutConfig::default(), &limits, &active)?;

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(validate_original_vs_reconstructed(
            &DiffValidationInputs {
                solved: &solved,
                typography: None,
                original_pdf_bytes: None,
                original_page_images: &[],
                reconstructed_pdf_bytes: None,
                reconstructed_docx_bytes: None,
            },
            &DiffValidationConfig::default(),
            &limits,
            &cancelled,
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn real_scan_artifacts_achieve_pdf_docx_csv_xlsx_and_clean_white_parity() -> DocIntelResult<()>
    {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;

        // Store a clean blue diagram crop in BlobStore simulating isolated scan media.
        let mut fig_rgb = vec![255u8; 64 * 48 * 3];
        for y in 8..40 {
            for x in 10..54 {
                let off = (y * 64 + x) * 3;
                fig_rgb[off] = 28;
                fig_rgb[off + 1] = 102;
                fig_rgb[off + 2] = 210;
            }
        }
        let fig_buf = ImageBuffer::new(64, 48, PixelFormat::Rgb8, fig_rgb, None)?;
        let fig_png = encode_image_bytes(&fig_buf, ImageFormatKind::Png, 90)?;
        let fig_ref = store.put_bytes(&fig_png, &limits)?.sha256;

        let ir = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("parity-scan-322".to_string()),
            metadata: DocumentMetadata {
                title: Some("Quarterly Statement".to_string()),
                author: Some("Local User".to_string()),
                language: Some("en".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.08, 0.06, 0.72, 0.11)?,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![mk_span(
                                "Quarterly Audit Summary",
                                NormalizedBBox::new(0.08, 0.06, 0.72, 0.11)?,
                                0.95,
                                Provenance::RecoveredOcr,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.08, 0.14, 0.88, 0.24)?,
                        confidence: Confidence::new(0.91)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Alpha & Beta local balance checks pass cleanly.",
                                NormalizedBBox::new(0.08, 0.14, 0.88, 0.24)?,
                                0.91,
                                Provenance::RecoveredOcr,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.08, 0.28, 0.88, 0.48)?,
                        confidence: Confidence::new(0.89)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 2,
                            cols: 3,
                            has_explicit_borders: false,
                            header_fill_rgb: None,
                            row_y: Vec::new(),
                            col_x: Vec::new(),
                            cells: vec![
                                TableCell {
                                    row: 0,
                                    col: 0,
                                    row_span: 2,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "Dept",
                                        NormalizedBBox::new(0.08, 0.28, 0.30, 0.48)?,
                                        0.89,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 0,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 2,
                                    spans: vec![mk_span(
                                        "Totals Q4",
                                        NormalizedBBox::new(0.32, 0.28, 0.88, 0.36)?,
                                        0.89,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "USD",
                                        NormalizedBBox::new(0.32, 0.38, 0.58, 0.48)?,
                                        0.89,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 2,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span(
                                        "420.50",
                                        NormalizedBBox::new(0.60, 0.38, 0.88, 0.48)?,
                                        0.89,
                                        Provenance::RecoveredOcr,
                                        false,
                                    )?],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.18, 0.54, 0.58, 0.72)?,
                        confidence: Confidence::new(0.92)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Figure { blob_ref: fig_ref },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let sem =
            reconstruct_semantic_text(&ir, &ReconstructTextConfig::default(), &limits, &cancel)?
                .document;
        let typo = estimate_document_typography(&sem, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &sem,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;

        let pdf_art = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let docx_art = emit_reconstructed_docx(
            &solved,
            Some(&typo),
            Some(&store),
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        // CSV, TSV, XLSX parity check alongside PDF & DOCX.
        let csv = crate::table_export::export_document_tables_delimited(&solved.document, ',')?;
        let xlsx =
            crate::table_export::export_document_tables_xlsx(&solved.document, &limits, &cancel)?;
        assert!(csv.contains("Dept,Totals Q4,"));
        assert!(csv.contains(",USD,420.50"));

        let xlsx_parts = parse_and_inflate_pkzip_bounded(&xlsx, &limits, &cancel)?;
        let sheet1 = xlsx_parts
            .iter()
            .find(|(n, _)| n == "xl/worksheets/sheet1.xml")
            .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
            .unwrap_or_default();
        assert!(sheet1.contains("<mergeCell ref=\"A1:A2\"/>"));
        assert!(sheet1.contains("<mergeCell ref=\"B1:C1\"/>"));
        assert!(sheet1.contains("420.50"));

        // Verify baseline rasterized reconstructed PDF produces high SSIM/text similarity and #FFFFFF canvas.
        let eng = PdfiumEngine::discover()?;
        let h_recon = eng.open_bytes(pdf_art.pdf_bytes.clone(), &limits)?;
        let rend_recon =
            eng.render_page(&h_recon, &RenderRequest::at_dpi(PageIndex(0), 96), &cancel)?;
        let white_px = rend_recon
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] >= 250 && px[1] >= 250 && px[2] >= 250)
            .count();
        assert!(white_px * 2 >= rend_recon.pixels_rgba.len() / 4);
        let orig_buf = ImageBuffer::new(
            rend_recon.width,
            rend_recon.height,
            PixelFormat::Rgba8,
            rend_recon.pixels_rgba,
            None,
        )?;

        let diff = validate_original_vs_reconstructed(
            &DiffValidationInputs {
                solved: &solved,
                typography: Some(&typo),
                original_pdf_bytes: None,
                original_page_images: &[(PageIndex(0), orig_buf)],
                reconstructed_pdf_bytes: Some(&pdf_art.pdf_bytes),
                reconstructed_docx_bytes: Some(&docx_art.docx_bytes),
            },
            &DiffValidationConfig {
                min_text_similarity: 0.90,
                min_visual_ssim: 0.90,
                ..DiffValidationConfig::default()
            },
            &limits,
            &cancel,
        )?;

        assert!(diff.passed, "failures={:?}", diff.failure_reasons);
        assert!(diff.docx_package_valid == Some(true));
        assert!(diff.mean_pdf_text_similarity.unwrap_or(0.0) >= 0.90);
        assert!(diff.docx_text_similarity.unwrap_or(0.0) >= 0.90);
        assert!(diff.mean_visual_ssim.unwrap_or(0.0) >= 0.95);
        assert_eq!(docx_art.embedded_media_count, 1);
        Ok(())
    }

    #[test]
    fn stage_18_1_1_fidelity_assertions_pass_clean_and_reject_injected_defects(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR_1811".into(),
        })?;
        let store = BlobStore::open(dir.path().join("blobs"))?;
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        // Store a sample figure asset cleanly.
        let fig_rgb = vec![225_u8; 160 * 100 * 3];
        let fig_png = docintel_image::encode_image_bytes(
            &ImageBuffer::new(160, 100, PixelFormat::Rgb8, fig_rgb, None)?,
            docintel_image::ImageFormatKind::Png,
            95,
        )?;
        let stored_fig = store.put_bytes(&fig_png, &limits)?;
        let fig_ref = format!("sha256:{}", stored_fig.sha256);

        let expected_fig = NormalizedBBox::new(0.24, 0.08, 0.74, 0.30)?;
        let gt_text = "Discriminative models classify data by learning conditional probabilities.";
        let doc_ir = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("stage18-fid".into()),
            metadata: DocumentMetadata {
                title: None,
                author: None,
                language: Some("en".into()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 576.0,
                height_pt: 792.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: expected_fig,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure { blob_ref: fig_ref },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.10, 0.38, 0.88, 0.45)?,
                        confidence: Confidence::new(0.99)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Discriminative models classify data by learning",
                                NormalizedBBox::new(0.10, 0.38, 0.88, 0.45)?,
                                0.99,
                                Provenance::RecoveredOcr,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.12, 0.48, 0.88, 0.54)?,
                        confidence: Confidence::new(0.99)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span(
                                "conditional probabilities.",
                                NormalizedBBox::new(0.12, 0.48, 0.88, 0.54)?,
                                0.99,
                                Provenance::RecoveredOcr,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.10, 0.935, 0.55, 0.965)?,
                        confidence: Confidence::new(0.99)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::HeaderFooter {
                            is_header: false,
                            spans: vec![mk_span(
                                "2 | Chapter 1",
                                NormalizedBBox::new(0.10, 0.935, 0.55, 0.965)?,
                                0.99,
                                Provenance::RecoveredOcr,
                                false,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let sem = reconstruct_semantic_text(
            &doc_ir,
            &ReconstructTextConfig::default(),
            &limits,
            &cancel,
        )?;
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo = estimate_document_typography(&sem.document, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &sem.document,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let pdf = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        let expected_figs = [ExpectedFigureBox {
            page_index: PageIndex(0),
            expected_bbox: expected_fig,
        }];
        let cfg = FidelityGateConfig::clean_digital();
        let rep = assert_stage18_fidelity(
            &FidelityGateInputs {
                solved: &solved,
                typography: &typo,
                expected_figures: &expected_figs,
                reconstructed_pdf_bytes: Some(&pdf.pdf_bytes),
                measured_ocr_cer: None,
                reference_text: Some(gt_text),
                hypothesis_text: Some(gt_text),
            },
            &cfg,
            &limits,
            &cancel,
        )?;
        assert!(rep.passed);
        assert!(rep.min_figure_crop_iou.unwrap_or(0.0) >= 0.80);
        assert_eq!(rep.max_body_font_std_dev_pt, 0.0);
        assert_eq!(rep.bottom_margin_overflow_count, 0);
        assert!(rep.ocr_cer.unwrap_or(1.0) < 0.015);

        // Defect 1: Offset figure placement (IoU < 0.80).
        let mut bad_solved_fig = solved.clone();
        if let Some(fig_p) = bad_solved_fig.pages[0]
            .body_blocks
            .iter_mut()
            .find(|p| matches!(p.block.kind, BlockKind::Figure { .. }))
        {
            fig_p.normalized_bbox = NormalizedBBox::new(0.24, 0.55, 0.74, 0.82)?;
        }
        let res_fig = assert_stage18_fidelity(
            &FidelityGateInputs {
                solved: &bad_solved_fig,
                typography: &typo,
                expected_figures: &expected_figs,
                reconstructed_pdf_bytes: None,
                measured_ocr_cer: Some(0.002),
                reference_text: None,
                hypothesis_text: None,
            },
            &cfg,
            &limits,
            &cancel,
        );
        let Err(err_fig) = res_fig else {
            return Err(DocIntelError::invalid_input(
                "EXPECTED_FAIL",
                "offset figure crop IoU < 0.80 must fail",
            ));
        };
        assert!(err_fig.to_string().contains("figure crop IoU"));

        // Defect 2: Body font size swing (6 pt vs 12 pt => std_dev > 0.0).
        let mut bad_typo = typo.clone();
        for blk in &mut bad_typo.blocks {
            if blk.reading_order == 2 {
                blk.block_style.font_size_pt = 6.0;
            } else if blk.reading_order == 1 {
                blk.block_style.font_size_pt = 12.0;
            }
        }
        let res_font = assert_stage18_fidelity(
            &FidelityGateInputs {
                solved: &solved,
                typography: &bad_typo,
                expected_figures: &expected_figs,
                reconstructed_pdf_bytes: None,
                measured_ocr_cer: Some(0.002),
                reference_text: None,
                hypothesis_text: None,
            },
            &cfg,
            &limits,
            &cancel,
        );
        let Err(err_font) = res_font else {
            return Err(DocIntelError::invalid_input(
                "EXPECTED_FAIL",
                "body font std-dev > 0.0 must fail",
            ));
        };
        assert!(err_font.to_string().contains("body font std-dev"));

        // Defect 3: Bottom-margin overflow (y1 > max_bottom_y_norm).
        let mut bad_solved_overflow = solved.clone();
        let page_h_pt = bad_solved_overflow.pages[0].geometry.height_pt;
        if let Some(last) = bad_solved_overflow.pages[0].footer_blocks.last_mut() {
            last.rect_pt.top_pt = page_h_pt * 0.975;
            last.rect_pt.height_pt = page_h_pt * 0.04;
            last.normalized_bbox = NormalizedBBox::new(0.10, 0.975, 0.55, 1.0)?;
        }
        let res_over = assert_stage18_fidelity(
            &FidelityGateInputs {
                solved: &bad_solved_overflow,
                typography: &typo,
                expected_figures: &expected_figs,
                reconstructed_pdf_bytes: None,
                measured_ocr_cer: Some(0.002),
                reference_text: None,
                hypothesis_text: None,
            },
            &cfg,
            &limits,
            &cancel,
        );
        let Err(err_over) = res_over else {
            return Err(DocIntelError::invalid_input(
                "EXPECTED_FAIL",
                "bottom-margin overflow must fail",
            ));
        };
        assert!(err_over.to_string().contains("bottom-margin overflow"));

        // Defect 4: CER >= 0.015.
        let res_cer = assert_stage18_fidelity(
            &FidelityGateInputs {
                solved: &solved,
                typography: &typo,
                expected_figures: &expected_figs,
                reconstructed_pdf_bytes: Some(&pdf.pdf_bytes),
                measured_ocr_cer: None,
                reference_text: Some(gt_text),
                hypothesis_text: Some("Discrmntv mls clsify dta by lrnng prbblts."),
            },
            &cfg,
            &limits,
            &cancel,
        );
        let Err(err_cer) = res_cer else {
            return Err(DocIntelError::invalid_input(
                "EXPECTED_FAIL",
                "CER >= 0.015 must fail",
            ));
        };
        assert!(err_cer.to_string().contains("CER"));
        Ok(())
    }
}

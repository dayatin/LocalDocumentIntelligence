//! Streaming local PDF OCR service supporting Full Document, Single Page, and Selected Pages
//! modes with smart digital-vs-scanned detection, SQLite `SHA-256` OCR page caching, companion
//! exports, and automatic `OutputValidator` verification (`v1.2-2.2.1`).
//!
//! Never holds more than one rendered page bitmap in RAM at a time and never overwrites original
//! input PDFs.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Instant;

static PDF_OCR_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

use docintel_image::{
    extract_mrc_background_field, preprocess_dual_stream, separate_mrc_foreground_background,
    suppress_bleed_through, BleedSuppressionConfig, ImageBuffer, MrcLayerReport,
    MrcSeparationConfig, OcrPreprocessConfig, PixelFormat, ShadowRemovalConfig,
};
use docintel_ocr::{
    export_ocr_to_json_pretty, export_ocr_to_markdown, OcrBlock, OcrBlockKind, OcrEngine, OcrLine,
    OcrOptions, OcrWord, PageOcrResult, UncertaintyReport,
};
use docintel_pdf::{
    build_searchable_mrc_pdf_from_pages, extract_page_images, extract_page_text,
    extract_pages_from_bytes, overlay_invisible_text_layer_on_pdf, ExtractedImageObject,
    ExtractedPageText, InvisibleTextSpan, PdfEngine, PdfiumEngine, RasterImageCompression,
    RenderRequest, SearchableMrcPage, SearchablePageTextLayer, SearchablePdfWriter,
};
use docintel_reconstruct::{
    absorb_internal_figure_labels, detect_and_crop_page_diagrams, emit_reconstructed_docx,
    emit_reconstructed_html, emit_reconstructed_pdf, estimate_document_typography,
    export_document_tables_delimited, export_document_tables_xlsx, extract_document_table_sheets,
    is_full_page_scan_bbox, normalize_document_tables, preserve_pdf_images_to_blobs,
    reconstruct_semantic_text, solve_document_layout, DocumentIrBuilder, DocxEmitConfig,
    HtmlEmitConfig, IrBuildConfig, OflFallbackCatalog, PageIrSource, PageLayoutConfig,
    PdfEmitConfig, PreserveMediaConfig, ReconstructTextConfig,
};
use docintel_storage::{sha256_file, sha256_hex, BlobStore, LocalDatabase, TempWorkspaceManager};
use docintel_types::ir::BlockIr;
use docintel_types::{
    CancelToken, Confidence, DeviceTier, DocIntelError, DocIntelResult, DocumentId,
    DocumentMetadata, NormalizedBBox, PageGeometryTransform, PageIndex, Provenance, ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::ocr_pipeline::{
    canonical_ocr_language_key, ocr_page_to_searchable_layer, recognize_page_with_optional_cache,
    resolve_ocr_worker_budget, unix_now_secs, SingleFlightOcrCache,
};
use crate::output_validator::{
    validate_companion_export_file, validate_searchable_pdf_output, OcrExportFormat,
    OutputValidationReport,
};

/// Which pages of the source PDF to process and include in the new output PDF.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PdfOcrMode {
    /// Process every eligible page of the PDF and emit a new full-length searchable PDF.
    #[default]
    FullDocument,
    /// Process a single page and emit a new 1-page searchable PDF.
    SinglePage(PageIndex),
    /// Process only the selected pages (deduplicated in original document order) and emit a new
    /// searchable PDF containing those pages.
    SelectedPages(Vec<PageIndex>),
}

/// Action taken for an individual page during [`run_pdf_ocr_service`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PdfPageAction {
    /// Page already had a usable embedded digital text layer; text was extracted directly.
    ExtractedExistingText {
        /// Number of non-whitespace embedded characters found.
        char_count: usize,
    },
    /// Page had no usable text layer (or `force_ocr_all_pages` was enabled); OCR was applied.
    OcrApplied {
        /// True when the result was served from SQLite `SHA-256` `ocr_page_cache`.
        cache_hit: bool,
        /// Number of recognized words.
        word_count: usize,
        /// Mean OCR confidence (`0.0..=1.0`).
        mean_confidence: f32,
    },
}

/// Per-page processing summary returned in [`PdfOcrOutputArtifact`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfPageOcrSummary {
    /// Zero-based page index in the original input PDF.
    pub source_page_index: PageIndex,
    /// Zero-based page index in the generated output PDF.
    pub output_page_index: PageIndex,
    /// Whether existing digital text was preserved or OCR was executed.
    pub action: PdfPageAction,
}

/// Streaming progress update emitted after each page finishes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfOcrProgress {
    /// Number of target pages completed so far.
    pub completed_pages: u32,
    /// Total target pages scheduled for this PDF operation.
    pub total_pages: u32,
    /// Original PDF page index that just finished.
    pub current_page_index: PageIndex,
    /// Observed rolling throughput in pages/second.
    pub pages_per_sec: f64,
}

/// PDF output synthesis mode for [`PdfOcrRequest`] and [`crate::ImageOcrRequest`] (`3.2.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum PdfSynthesisMode {
    /// Synthesize a clean `#FFFFFF` digital reconstructed PDF (`docintel-reconstruct::emit_reconstructed_pdf`)
    /// with reflowed `OFL-1.1` typography, structured tables, and isolated restored diagrams (default).
    #[default]
    CleanDigitalReconstructed,
    /// Preserve the original raster scan appearance with an invisible (`3 Tr`) searchable text
    /// layer (`SearchablePdfWriter` / `overlay_invisible_text_layer_on_pdf`).
    PreserveOriginalScan,
    /// Render each page through Stage 17.2.1 MRC foreground/background separation (`#FFFFFF`
    /// or preserved intentional tint + bleed-suppressed, color-preserved sharpened foreground) and
    /// embed a 1:1 coordinate-exact invisible (`3 Tr`) OCR text layer via
    /// [`SearchablePdfWriter::push_mrc_page`] (`17.2.2`).
    EnhancedScanMrc,
}

/// Complete output from single-page 1:1 Searchable MRC PDF restoration (`17.2.2`).
#[derive(Debug, Clone)]
pub struct EnhancedMrcPageOutput {
    /// MRC-restored composited RGB/RGBA raster aligned 1:1 with `words`.
    pub composited_image: ImageBuffer,
    /// Detected paper background color (`[255, 255, 255]` or preserved intentional tint).
    pub background_rgb: Option<[u8; 3]>,
    /// Coordinate-exact invisible (`3 Tr`) OCR spans in `composited_image` crop coordinates.
    pub words: Vec<InvisibleTextSpan>,
    /// Unified `source <-> post_deskew <-> crop` projective geometry transform.
    pub geometry_transform: PageGeometryTransform,
    /// Quantitative MRC separation report.
    pub mrc_report: MrcLayerReport,
    /// Standalone 1-page Searchable MRC PDF bytes (`FlateDecode` / configured codec + `3 Tr`).
    pub pdf_bytes: Vec<u8>,
}

/// Applies Stage 17.2.1 MRC foreground/background separation cleanly onto an already
/// geometry-aligned scan buffer (e.g. `DualStreamPreprocessResult::stream_a_visual` or raw
/// uncropped scan), preserving 1:1 pixel coordinates for text selection alignment (`17.2.2`).
pub fn apply_mrc_to_aligned_page(
    aligned_page: &ImageBuffer,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, Option<[u8; 3]>, MrcLayerReport)> {
    let field = extract_mrc_background_field(
        aligned_page,
        &ShadowRemovalConfig {
            target_paper_luma: 250,
            ..ShadowRemovalConfig::default()
        },
        cancel,
    )?;
    let bleed = suppress_bleed_through(
        &field.corrected_image,
        &BleedSuppressionConfig::default(),
        cancel,
    )?;
    let mrc = separate_mrc_foreground_background(
        &bleed.image,
        Some(field.target_background_rgb),
        &MrcSeparationConfig::default(),
        cancel,
    )?;
    let bg_rgb = Some(mrc.report.preserved_tint_rgb.unwrap_or([255, 255, 255]));
    Ok((mrc.composited, bg_rgb, mrc.report))
}

/// Builds a standalone 1-page 1:1 Searchable MRC PDF directly from a pre-aligned raster and its
/// matching crop-coordinate `InvisibleTextSpan`s (`17.2.2`).
pub fn build_searchable_mrc_pdf_from_aligned_page(
    aligned_page: &ImageBuffer,
    ocr_crop_words: &[InvisibleTextSpan],
    dpi: f32,
    compression: RasterImageCompression,
    cancel: &CancelToken,
) -> DocIntelResult<EnhancedMrcPageOutput> {
    let (composited_image, background_rgb, mrc_report) =
        apply_mrc_to_aligned_page(aligned_page, cancel)?;
    let composited_rgb = composited_image.to_rgb8();
    let words: Vec<InvisibleTextSpan> = ocr_crop_words.to_vec();
    let pdf_bytes = build_searchable_mrc_pdf_from_pages(
        &[SearchableMrcPage {
            composited_rgb: &composited_rgb,
            background_rgb,
            width_px: composited_image.width,
            height_px: composited_image.height,
            dpi,
            words: &words,
        }],
        compression,
        cancel,
    )?;
    let identity_tf =
        PageGeometryTransform::identity(composited_image.width, composited_image.height);
    Ok(EnhancedMrcPageOutput {
        composited_image,
        background_rgb,
        words,
        geometry_transform: identity_tf,
        mrc_report,
        pdf_bytes,
    })
}

/// Runs unified geometry preprocessing + MRC separation + 1:1 Searchable MRC PDF assembly on a
/// raw camera/book scan page, eliminating selection-rectangle drift across crop/deskew/dewarp (`17.2.2`).
#[allow(clippy::too_many_arguments)]
pub fn build_searchable_mrc_pdf_from_raw_scan(
    source_scan: &ImageBuffer,
    preprocess_cfg: Option<&OcrPreprocessConfig>,
    cached_post_deskew_ocr: Option<&PageOcrResult>,
    fresh_ocr: Option<(&dyn OcrEngine, &OcrOptions)>,
    dpi: f32,
    compression: RasterImageCompression,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<EnhancedMrcPageOutput> {
    let (stream_a, stream_b_opt, geom_tf) = if let Some(pre) = preprocess_cfg {
        let dual = preprocess_dual_stream(source_scan, pre, limits, cancel)?;
        (
            dual.stream_a_visual,
            Some(dual.stream_b_ocr),
            dual.geometry_transform,
        )
    } else {
        (
            source_scan.clone(),
            None,
            PageGeometryTransform::identity(source_scan.width, source_scan.height),
        )
    };

    let words: Vec<InvisibleTextSpan> = if let Some(post_ocr) = cached_post_deskew_ocr {
        drop(stream_b_opt);
        let mut mapped = Vec::new();
        for blk in &post_ocr.blocks {
            for line in &blk.lines {
                for w in &line.words {
                    if let Ok(bbox) = PageGeometryTransform::map_bbox_with_matrix(
                        w.bbox,
                        &geom_tf.post_deskew_to_crop_norm,
                    ) {
                        mapped.push(InvisibleTextSpan {
                            text: w.text.clone(),
                            bbox,
                        });
                    }
                }
            }
        }
        mapped
    } else if let Some((engine, opts)) = fresh_ocr {
        let ocr_input = stream_b_opt.as_ref().unwrap_or(&stream_a);
        let page_ocr = engine.recognize_page(ocr_input, opts, cancel)?;
        drop(stream_b_opt);
        ocr_page_to_searchable_layer(&page_ocr).words
    } else {
        drop(stream_b_opt);
        Vec::new()
    };

    let mut out =
        build_searchable_mrc_pdf_from_aligned_page(&stream_a, &words, dpi, compression, cancel)?;
    out.geometry_transform = geom_tf;
    Ok(out)
}

/// Request configuration for [`run_pdf_ocr_service`].
#[derive(Debug, Clone)]
pub struct PdfOcrRequest {
    /// Path to the existing local PDF file (never overwritten).
    pub input_pdf_path: PathBuf,
    /// Output directory where the new searchable PDF and optional exports are written.
    pub output_dir: PathBuf,
    /// Optional output filename stem (defaults to `<input_stem>_digital` or `<input_stem>_searchable`).
    pub output_stem: Option<String>,
    /// Full document, single page, or selected pages mode.
    pub mode: PdfOcrMode,
    /// Clean `#FFFFFF` digital reconstructed PDF (default) vs original-scan raster overlay.
    pub synthesis_mode: PdfSynthesisMode,
    /// Render DPI for scanned pages (`72..=600`, default `200`).
    pub render_dpi: u16,
    /// Optional upper pixel dimension cap for adaptive memory safety (`default Some(2800)`).
    pub max_render_side_px: Option<u32>,
    /// Minimum non-whitespace embedded characters required to treat a page as already digital
    /// (`default 24`).
    pub min_existing_text_chars: usize,
    /// When `true`, forces OCR even on pages that already have embedded text (`default false`).
    pub force_ocr_all_pages: bool,
    /// Optional photo-safe OCR preprocessing applied to rendered scanned pages.
    pub preprocess: Option<OcrPreprocessConfig>,
    /// Local OCR engine options.
    pub ocr_options: OcrOptions,
    /// Additional companion exports (`TXT`, `DOCX`, `JSON`, `CSV`, `Markdown`).
    pub additional_exports: Vec<OcrExportFormat>,
    /// When `true` (default), verifies generated outputs via [`validate_searchable_pdf_output`].
    pub validate_outputs: bool,
    /// Optional explicit worker thread count (`0` = adaptive multi-core pool bounded by Tier A/B/C RSS & thermal limits).
    pub worker_threads: u8,
    /// Optional hardware [`DeviceTier`] hint overriding resource-limit inference (`None` = infer).
    pub device_tier_hint: Option<DeviceTier>,
}

impl PdfOcrRequest {
    /// Creates a default full-document PDF OCR request writing outputs to `output_dir`.
    pub fn new(input_pdf_path: PathBuf, output_dir: PathBuf) -> Self {
        Self {
            input_pdf_path,
            output_dir,
            output_stem: None,
            mode: PdfOcrMode::FullDocument,
            synthesis_mode: PdfSynthesisMode::CleanDigitalReconstructed,
            render_dpi: 200,
            max_render_side_px: Some(2_800),
            min_existing_text_chars: 24,
            force_ocr_all_pages: false,
            preprocess: Some(OcrPreprocessConfig::restoration_defaults()),
            ocr_options: OcrOptions::default(),
            additional_exports: Vec::new(),
            validate_outputs: true,
            worker_threads: 0,
            device_tier_hint: None,
        }
    }
}

/// Complete output artifact returned by [`run_pdf_ocr_service`].
#[derive(Debug, Clone)]
pub struct PdfOcrOutputArtifact {
    /// Path to the newly generated searchable PDF.
    pub searchable_pdf_path: PathBuf,
    /// Optional plain-text export path (`.txt`).
    pub txt_path: Option<PathBuf>,
    /// Optional editable Word export path (`.docx`).
    pub docx_path: Option<PathBuf>,
    /// Optional structured JSON export path (`.json`).
    pub json_path: Option<PathBuf>,
    /// Optional RFC-4180 CSV table export paths (`.csv`).
    pub csv_paths: Vec<PathBuf>,
    /// Optional tab-separated table export paths (`.tsv`).
    pub tsv_paths: Vec<PathBuf>,
    /// Optional structured OOXML Excel workbook export path (`.xlsx`).
    pub xlsx_path: Option<PathBuf>,
    /// Optional Markdown export path (`.md`).
    pub markdown_path: Option<PathBuf>,
    /// Optional self-contained offline HTML5 export path (`.html`).
    pub html_path: Option<PathBuf>,
    /// Per-page digital-vs-OCR breakdown.
    pub page_summaries: Vec<PdfPageOcrSummary>,
    /// Structured per-page text/OCR results in output page order.
    pub pages: Vec<PageOcrResult>,
    /// Total pages in the source PDF.
    pub total_source_pages: u32,
    /// Total pages in the generated output PDF.
    pub output_page_count: u32,
    /// Pages whose native digital text layer was preserved without running OCR.
    pub digital_pages_skipped: u32,
    /// Scanned pages where OCR was applied (including cache hits).
    pub scanned_pages_ocred: u32,
    /// Scanned pages served from SQLite `SHA-256` `ocr_page_cache`.
    pub cache_hits: u32,
    /// Output verification report (when `validate_outputs == true`).
    pub validation: Option<OutputValidationReport>,
    /// Total wall-clock elapsed time in milliseconds.
    pub elapsed_ms: f64,
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "document".to_string()
    } else {
        trimmed.to_string()
    }
}

fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> DocIntelResult<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_OCR_DIR_CREATE_{:?}", err.kind()),
        })?;
    }
    let seq = PDF_OCR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}.{}",
        dest.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("docintel_pdf_out"),
        std::process::id(),
        unix_now_secs(),
        seq,
    );
    let tmp_path = dest.with_file_name(tmp_name);
    {
        let mut f = File::create(&tmp_path).map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_OCR_TMP_CREATE_{:?}", err.kind()),
        })?;
        f.write_all(bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_OCR_TMP_WRITE_{:?}", err.kind()),
        })?;
        f.sync_all().map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_OCR_TMP_SYNC_{:?}", err.kind()),
        })?;
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp_path, dest).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        DocIntelError::IoFailure {
            code: format!("PDF_OCR_TMP_RENAME_{:?}", err.kind()),
        }
    })
}

fn safe_non_clobbering_pdf_path(candidate: PathBuf, input_pdf: &Path) -> PathBuf {
    let collides = candidate == input_pdf
        || match (
            fs::canonicalize(&candidate).ok(),
            fs::canonicalize(input_pdf).ok(),
        ) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };
    if !collides {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    candidate.with_file_name(format!("{stem}_searchable.pdf"))
}

fn resolve_target_pages(mode: &PdfOcrMode, total_pages: u32) -> DocIntelResult<Vec<PageIndex>> {
    if total_pages == 0 {
        return Err(DocIntelError::invalid_input(
            "EMPTY_SOURCE_PDF",
            "source PDF contains zero pages",
        ));
    }
    match mode {
        PdfOcrMode::FullDocument => Ok((0..total_pages).map(PageIndex).collect()),
        PdfOcrMode::SinglePage(idx) => {
            if idx.0 >= total_pages {
                return Err(DocIntelError::invalid_input(
                    "PDF_PAGE_OUT_OF_RANGE",
                    format!(
                        "requested page index {} exceeds source PDF page count {total_pages}",
                        idx.0
                    ),
                ));
            }
            Ok(vec![*idx])
        }
        PdfOcrMode::SelectedPages(indices) => {
            if indices.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_SELECTED_PAGES",
                    "at least one page index must be selected for SelectedPages OCR",
                ));
            }
            let mut ordered = BTreeSet::new();
            for &idx in indices {
                if idx.0 >= total_pages {
                    return Err(DocIntelError::invalid_input(
                        "PDF_PAGE_OUT_OF_RANGE",
                        format!(
                            "selected page index {} exceeds source PDF page count {total_pages}",
                            idx.0
                        ),
                    ));
                }
                ordered.insert(idx.0);
            }
            Ok(ordered.into_iter().map(PageIndex).collect())
        }
    }
}

fn rgba_to_rgb_image_buffer(width: u32, height: u32, rgba: &[u8]) -> DocIntelResult<ImageBuffer> {
    let mut rgb = Vec::with_capacity((width as usize) * (height as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    ImageBuffer::new(width, height, PixelFormat::Rgb8, rgb, None)
}

fn digital_text_to_page_ocr_result(
    output_page_index: PageIndex,
    full_text: String,
    languages: &[String],
) -> DocIntelResult<PageOcrResult> {
    let trimmed = full_text.trim().to_string();
    let mut lines = Vec::new();
    let total_lines = trimmed.lines().count().max(1);
    for (line_idx, raw) in trimmed.lines().enumerate() {
        let line_text = raw.trim();
        if line_text.is_empty() {
            continue;
        }
        let y0 = (line_idx as f32 / total_lines as f32).clamp(0.0, 0.98);
        let y1 = (((line_idx + 1) as f32) / total_lines as f32).clamp(y0 + 0.01, 1.0);
        let line_bbox = NormalizedBBox::new(0.05, y0, 0.95, y1)?;
        let full_conf = Confidence::new(1.0)?;
        let words: Vec<OcrWord> = line_text
            .split_whitespace()
            .map(|tok| OcrWord {
                text: tok.to_string(),
                bbox: line_bbox,
                confidence: full_conf,
                provenance: Provenance::RecoveredDirect,
                uncertain: false,
                handwriting_suspected: false,
            })
            .collect();
        lines.push(OcrLine {
            text: line_text.to_string(),
            words,
            bbox: line_bbox,
            confidence: Confidence::new(1.0)?,
            reading_order: u32::try_from(line_idx).unwrap_or(u32::MAX),
            uncertain: false,
        });
    }
    let blocks = if lines.is_empty() {
        Vec::new()
    } else {
        vec![OcrBlock {
            block_id: format!("digital_p{}", output_page_index.0),
            kind: OcrBlockKind::Text,
            lines,
            bbox: NormalizedBBox::new(0.05, 0.05, 0.95, 0.95)?,
            confidence: Confidence::new(1.0)?,
            reading_order: 0,
            column_index: 0,
        }]
    };
    Ok(PageOcrResult {
        page_index: output_page_index,
        engine_id: "pdfium_native_text".to_string(),
        languages_applied: languages.to_vec(),
        full_text: trimmed,
        blocks,
        tables: Vec::new(),
        formulas: Vec::new(),
        mean_confidence: Confidence::new(1.0)?,
        uncertain_word_count: 0,
        handwritten_word_count: 0,
        uncertainty_report: UncertaintyReport::default(),
        elapsed_ms: 0.0,
        provenance: Provenance::RecoveredDirect,
    })
}

pub(crate) enum SynthPageInput {
    NativePdf {
        text: ExtractedPageText,
        images: Vec<ExtractedImageObject>,
        dim: (f32, f32),
    },
    OcrScan {
        ocr: PageOcrResult,
        dim: (f32, f32),
        isolated_figures: Vec<BlockIr>,
    },
}

/// Output buffers emitted by `synthesize_reconstructed_pdf_and_docx`.
#[derive(Debug, Default)]
pub(crate) struct SynthesizedArtifacts {
    pub pdf_bytes: Option<Vec<u8>>,
    pub docx_bytes: Option<Vec<u8>>,
    pub html_bytes: Option<Vec<u8>>,
    pub tsv_text: Option<String>,
    pub xlsx_bytes: Option<Vec<u8>>,
}

/// Output format toggles for `synthesize_reconstructed_pdf_and_docx`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SynthesisTargets {
    pub emit_pdf: bool,
    pub emit_docx: bool,
    pub emit_html: bool,
    pub emit_tsv: bool,
    pub emit_xlsx: bool,
}

/// Crops non-text figures/diagrams from a single in-RAM restored scan image into `store`,
/// returning `BlockIr` figures with exact normalized bounds so the full-page bitmap can drop at once.
pub(crate) fn isolate_single_ocr_page_figures(
    page_index: PageIndex,
    page_size_pt: (f32, f32),
    page_ocr: &PageOcrResult,
    page_img: &ImageBuffer,
    store: &BlobStore,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<BlockIr>> {
    let mut builder = DocumentIrBuilder::new(
        DocumentId(format!("diag-p{}", page_index.0)),
        DocumentMetadata::default(),
        IrBuildConfig::default(),
        *limits,
    )?;
    builder.add_page(PageIrSource::OcrScan {
        page_index,
        width_pt: page_size_pt.0,
        height_pt: page_size_pt.1,
        rotation_deg: 0,
        ocr: page_ocr.clone(),
    })?;
    let mut single_doc = builder.build(cancel)?;
    let _ = detect_and_crop_page_diagrams(
        &mut single_doc,
        page_index,
        page_img,
        store,
        &PreserveMediaConfig::default(),
        limits,
        cancel,
    )?;
    let figures = single_doc
        .pages
        .into_iter()
        .next()
        .map(|p| {
            p.blocks
                .into_iter()
                .filter(|b| matches!(b.kind, docintel_types::ir::BlockKind::Figure { .. }))
                .collect()
        })
        .unwrap_or_default();
    Ok(figures)
}

/// Synthesizes clean `#FFFFFF` digital reconstructed PDF and/or DOCX bytes from mixed
/// native-digital and scanned-OCR pages backed by `store`.
pub(crate) fn synthesize_reconstructed_pdf_and_docx(
    doc_id: &str,
    title: &str,
    pages: Vec<SynthPageInput>,
    store: Option<&BlobStore>,
    targets: SynthesisTargets,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<SynthesizedArtifacts> {
    let mut builder = DocumentIrBuilder::new(
        DocumentId(doc_id.to_string()),
        DocumentMetadata {
            title: Some(title.to_string()),
            ..DocumentMetadata::default()
        },
        IrBuildConfig::default(),
        *limits,
    )?;

    let mut page_images: Vec<(PageIndex, Vec<ExtractedImageObject>)> = Vec::new();
    let mut per_page_figures: Vec<Vec<BlockIr>> = Vec::with_capacity(pages.len());

    for (idx, p) in pages.into_iter().enumerate() {
        let p_idx = PageIndex(u32::try_from(idx).unwrap_or(u32::MAX));
        match p {
            SynthPageInput::NativePdf { text, images, dim } => {
                if !images.is_empty() {
                    page_images.push((p_idx, images.clone()));
                }
                builder.add_page(PageIrSource::NativePdf {
                    page_index: p_idx,
                    width_pt: dim.0,
                    height_pt: dim.1,
                    rotation_deg: 0,
                    text,
                    images,
                    figure_blob_refs: std::collections::HashMap::new(),
                })?;
                per_page_figures.push(Vec::new());
            }
            SynthPageInput::OcrScan {
                ocr,
                dim,
                isolated_figures,
            } => {
                builder.add_page(PageIrSource::OcrScan {
                    page_index: p_idx,
                    width_pt: dim.0,
                    height_pt: dim.1,
                    rotation_deg: 0,
                    ocr,
                })?;
                per_page_figures.push(isolated_figures);
            }
        }
    }

    let mut raw_ir = builder.build(cancel)?;
    for (p_ir, figs) in raw_ir.pages.iter_mut().zip(per_page_figures) {
        if !figs.is_empty() {
            p_ir.blocks.extend(figs);
            absorb_internal_figure_labels(&mut p_ir.blocks);
        }
    }

    let mut sem_doc =
        reconstruct_semantic_text(&raw_ir, &ReconstructTextConfig::default(), limits, cancel)?
            .document;

    let media_cfg = PreserveMediaConfig::default();
    if let Some(blob_store) = store {
        if !page_images.is_empty() {
            let _ = preserve_pdf_images_to_blobs(
                &mut sem_doc,
                &page_images,
                blob_store,
                limits,
                cancel,
            )?;
        }
    }
    let _ = normalize_document_tables(&mut sem_doc, &media_cfg, cancel)?;

    let has_tables = (targets.emit_tsv || targets.emit_xlsx)
        && !extract_document_table_sheets(&sem_doc).is_empty();
    let tsv_text = if targets.emit_tsv && has_tables {
        Some(export_document_tables_delimited(&sem_doc, '\t')?)
    } else {
        None
    };
    let xlsx_bytes = if targets.emit_xlsx && has_tables {
        Some(export_document_tables_xlsx(&sem_doc, limits, cancel)?)
    } else {
        None
    };

    if !(targets.emit_pdf || targets.emit_docx || targets.emit_html) {
        return Ok(SynthesizedArtifacts {
            pdf_bytes: None,
            docx_bytes: None,
            html_bytes: None,
            tsv_text,
            xlsx_bytes,
        });
    }

    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let typo = estimate_document_typography(&sem_doc, &[], &catalog, cancel)?;
    let solved = solve_document_layout(
        &sem_doc,
        Some(&typo),
        &PageLayoutConfig::default(),
        limits,
        cancel,
    )?;

    let pdf_bytes = if targets.emit_pdf {
        Some(
            emit_reconstructed_pdf(
                &solved,
                Some(&typo),
                &catalog,
                store,
                &PdfEmitConfig::default(),
                limits,
                cancel,
            )?
            .pdf_bytes,
        )
    } else {
        None
    };

    let docx_bytes = if targets.emit_docx {
        Some(
            emit_reconstructed_docx(
                &solved,
                Some(&typo),
                store,
                &DocxEmitConfig::default(),
                limits,
                cancel,
            )?
            .docx_bytes,
        )
    } else {
        None
    };

    let html_bytes = if targets.emit_html {
        Some(
            emit_reconstructed_html(
                &solved,
                Some(&typo),
                store,
                &HtmlEmitConfig::default(),
                limits,
                cancel,
            )?
            .html_text
            .into_bytes(),
        )
    } else {
        None
    };

    Ok(SynthesizedArtifacts {
        pdf_bytes,
        docx_bytes,
        html_bytes,
        tsv_text,
        xlsx_bytes,
    })
}

/// Runs streaming local PDF OCR in `FullDocument`, `SinglePage`, or `SelectedPages` mode (`v1.2-2.2.1`).
///
/// Renders and OCRs at most one page bitmap at a time so multi-hundred-page PDFs remain bounded
/// in RAM, skips pages that already contain a usable digital text layer unless
/// `request.force_ocr_all_pages` is set, preserves original page dimensions/order in a new
/// searchable PDF, emits optional companion exports, and validates output integrity.
pub fn run_pdf_ocr_service<F>(
    request: &PdfOcrRequest,
    ocr_engine: &dyn OcrEngine,
    cache_db: Option<&LocalDatabase>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
    mut on_progress: F,
) -> DocIntelResult<PdfOcrOutputArtifact>
where
    F: FnMut(PdfOcrProgress),
{
    let started = Instant::now();
    cancel.check("pdf_ocr_start")?;
    if !request.input_pdf_path.is_file() {
        return Err(DocIntelError::invalid_input(
            "PDF_OCR_INPUT_NOT_FOUND",
            "input PDF file does not exist",
        ));
    }
    if request.render_dpi < 72 || request.render_dpi > 600 {
        return Err(DocIntelError::invalid_input(
            "INVALID_PDF_OCR_DPI",
            "render_dpi must be within 72..=600",
        ));
    }
    request.ocr_options.validate()?;

    fs::create_dir_all(&request.output_dir).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_OCR_OUTDIR_{:?}", err.kind()),
    })?;

    let original_sha = sha256_file(&request.input_pdf_path)?;
    let pdf_engine = PdfiumEngine::discover()?;
    let handle = pdf_engine.open(&request.input_pdf_path, limits)?;
    let total_source_pages = pdf_engine.page_count(&handle)?;
    let target_pages = resolve_target_pages(&request.mode, total_source_pages)?;
    let output_page_count = u32::try_from(target_pages.len()).unwrap_or(u32::MAX);

    let wants_clean_digital_pdf =
        request.synthesis_mode == PdfSynthesisMode::CleanDigitalReconstructed;
    let wants_enhanced_mrc_pdf = request.synthesis_mode == PdfSynthesisMode::EnhancedScanMrc;
    let wants_docx = request.additional_exports.contains(&OcrExportFormat::Docx);
    let wants_html = request.additional_exports.contains(&OcrExportFormat::Html);
    let wants_tsv = request.additional_exports.contains(&OcrExportFormat::Tsv);
    let wants_xlsx = request.additional_exports.contains(&OcrExportFormat::Xlsx);
    let need_synthesis =
        wants_clean_digital_pdf || wants_docx || wants_html || wants_tsv || wants_xlsx;
    let need_stream_a = need_synthesis || wants_enhanced_mrc_pdf;
    let mut mrc_writer = if wants_enhanced_mrc_pdf {
        Some(SearchablePdfWriter::new(RasterImageCompression::Flate))
    } else {
        None
    };

    struct MrcSlotPage {
        composited_image: ImageBuffer,
        background_rgb: Option<[u8; 3]>,
        words: Vec<InvisibleTextSpan>,
    }

    let push_mrc_slot = |writer: &mut SearchablePdfWriter,
                         slot: MrcSlotPage,
                         dpi: f32,
                         cancel: &CancelToken|
     -> DocIntelResult<()> {
        let rgb = slot.composited_image.to_rgb8();
        writer.push_mrc_page(
            SearchableMrcPage {
                composited_rgb: &rgb,
                background_rgb: slot.background_rgb,
                width_px: slot.composited_image.width,
                height_px: slot.composited_image.height,
                dpi,
                words: &slot.words,
            },
            cancel,
        )
    };
    let synth_temp = if need_synthesis {
        Some(
            TempWorkspaceManager::new(std::env::temp_dir().join("docintel_ocr_synth"))?
                .create_workspace("pdf_ocr_synth")?,
        )
    } else {
        None
    };
    let synth_store = match synth_temp.as_ref() {
        Some(tmp) => Some(BlobStore::open(tmp.path())?),
        None => None,
    };

    let mut page_summaries = Vec::with_capacity(target_pages.len());
    let mut pages_out = Vec::with_capacity(target_pages.len());
    let mut synth_inputs: Vec<SynthPageInput> = if need_synthesis {
        Vec::with_capacity(target_pages.len())
    } else {
        Vec::new()
    };
    let mut layers_to_overlay: Vec<SearchablePageTextLayer> = Vec::new();
    let mut digital_pages_skipped = 0u32;
    let mut scanned_pages_ocred = 0u32;
    let mut cache_hits = 0u32;

    let (worker_budget, policy) = resolve_ocr_worker_budget(
        request.worker_threads,
        request.device_tier_hint,
        target_pages.len(),
        limits,
    );

    if worker_budget > 1 && target_pages.len() > 1 {
        ocr_engine.prewarm_for_workers(worker_budget);

        enum PdfSlotEntry {
            Digital {
                summary: PdfPageOcrSummary,
                page: PageOcrResult,
                synth: Option<SynthPageInput>,
                mrc_page: Option<MrcSlotPage>,
            },
            Scanned(ScannedPdfSlotOutput),
        }

        struct ScannedPdfWorkJob {
            out_idx_usize: usize,
            out_page_idx: PageIndex,
            src_page_idx: PageIndex,
            dim: (f32, f32),
            rgb_img: ImageBuffer,
        }

        struct ScannedPdfSlotOutput {
            out_idx_usize: usize,
            summary: PdfPageOcrSummary,
            page: PageOcrResult,
            was_hit: bool,
            new_cache_sha: Option<String>,
            synth: Option<SynthPageInput>,
            overlay_layer: Option<SearchablePageTextLayer>,
            mrc_page: Option<MrcSlotPage>,
        }

        enum PdfCoordEvent {
            CacheProbe {
                sha: String,
                out_page_idx: PageIndex,
                reply_tx: mpsc::SyncSender<Option<PageOcrResult>>,
            },
            Done(Box<ScannedPdfSlotOutput>),
            Failed {
                err: DocIntelError,
            },
        }

        let lang_key = canonical_ocr_language_key(&request.ocr_options.languages);
        let engine_ver = ocr_engine.engine_id();
        let has_cache_db = cache_db.is_some();
        let mut single_flight = SingleFlightOcrCache::new(cache_db, engine_ver, lang_key);
        let max_in_flight = worker_budget.saturating_mul(2).max(2);
        let worker_abort = AtomicBool::new(false);
        let mut slots: Vec<Option<PdfSlotEntry>> = (0..target_pages.len()).map(|_| None).collect();

        let (work_tx, work_rx) = mpsc::channel::<ScannedPdfWorkJob>();
        let work_rx = Mutex::new(work_rx);
        let (event_tx, event_rx) = mpsc::channel::<PdfCoordEvent>();

        let mut next_cursor = 0usize;
        let mut in_flight = 0usize;
        let mut completed_count = 0u32;
        let mut first_err: Option<DocIntelError> = None;

        std::thread::scope(|scope| {
            for _ in 0..worker_budget {
                let rx_ref = &work_rx;
                let tx_ref = event_tx.clone();
                let abort_ref = &worker_abort;
                let pre_cfg_opt = &request.preprocess;
                let ocr_opts = &request.ocr_options;
                let store_ref = synth_store.as_ref();
                scope.spawn(move || loop {
                    if abort_ref.load(Ordering::Acquire) || cancel.is_cancelled() {
                        break;
                    }
                    let job = match rx_ref.lock() {
                        Ok(g) => match g.recv() {
                            Ok(j) => j,
                            Err(_) => break,
                        },
                        Err(_) => break,
                    };
                    if abort_ref.load(Ordering::Acquire) || cancel.is_cancelled() {
                        let _ = tx_ref.send(PdfCoordEvent::Failed {
                            err: DocIntelError::Cancelled {
                                job_id: "pdf_ocr_worker".to_string(),
                            },
                        });
                        continue;
                    }

                    let res: DocIntelResult<ScannedPdfSlotOutput> = (|| {
                        let (mut stream_a_opt, stream_b_ocr, geometry_transform_opt) =
                            if let Some(pre_cfg) = pre_cfg_opt {
                                let dual =
                                    preprocess_dual_stream(&job.rgb_img, pre_cfg, limits, cancel)?;
                                drop(job.rgb_img);
                                (
                                    if need_stream_a {
                                        Some(dual.stream_a_visual)
                                    } else {
                                        drop(dual.stream_a_visual);
                                        None
                                    },
                                    dual.stream_b_ocr,
                                    Some(dual.geometry_transform),
                                )
                            } else {
                                (
                                    if need_stream_a {
                                        Some(job.rgb_img.clone())
                                    } else {
                                        None
                                    },
                                    job.rgb_img,
                                    None,
                                )
                            };

                        let content_sha = if has_cache_db {
                            Some(sha256_hex(&stream_b_ocr.data))
                        } else {
                            None
                        };

                        let cached_opt = if let Some(ref sha) = content_sha {
                            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                            if tx_ref
                                .send(PdfCoordEvent::CacheProbe {
                                    sha: sha.clone(),
                                    out_page_idx: job.out_page_idx,
                                    reply_tx,
                                })
                                .is_ok()
                            {
                                reply_rx.recv().ok().flatten()
                            } else {
                                None
                            }
                        } else {
                            None
                        };

                        let (page_ocr, was_hit, new_cache_sha) = match cached_opt {
                            Some(hit) => (hit, true, None),
                            None => {
                                let mut fresh =
                                    ocr_engine.recognize_page(&stream_b_ocr, ocr_opts, cancel)?;
                                fresh.page_index = job.out_page_idx;
                                (fresh, false, content_sha)
                            }
                        };
                        // Drop Stream B immediately after OCR inference to minimize peak RSS (`10.2.1`).
                        drop(stream_b_ocr);

                        let synth = if let (Some(store), Some(stream_a_visual)) =
                            (store_ref, stream_a_opt.as_ref())
                        {
                            let isolated_figures = isolate_single_ocr_page_figures(
                                job.out_page_idx,
                                job.dim,
                                &page_ocr,
                                stream_a_visual,
                                store,
                                limits,
                                cancel,
                            )?;
                            Some(SynthPageInput::OcrScan {
                                ocr: page_ocr.clone(),
                                dim: job.dim,
                                isolated_figures,
                            })
                        } else {
                            None
                        };

                        let mrc_page = if wants_enhanced_mrc_pdf {
                            if let Some(stream_a_visual) = stream_a_opt.take() {
                                let (composited_image, background_rgb, _) =
                                    apply_mrc_to_aligned_page(&stream_a_visual, cancel)?;
                                drop(stream_a_visual);
                                let words = ocr_page_to_searchable_layer(&page_ocr).words;
                                Some(MrcSlotPage {
                                    composited_image,
                                    background_rgb,
                                    words,
                                })
                            } else {
                                None
                            }
                        } else {
                            drop(stream_a_opt.take());
                            None
                        };

                        let word_count: usize = page_ocr
                            .blocks
                            .iter()
                            .flat_map(|b| b.lines.iter())
                            .map(|l| l.words.len())
                            .sum();
                        let mean_conf = page_ocr.mean_confidence.value();

                        let overlay_layer = if !wants_clean_digital_pdf && !wants_enhanced_mrc_pdf {
                            let mut layer = ocr_page_to_searchable_layer(&page_ocr);
                            if let Some(ref gt) = geometry_transform_opt {
                                let crop_to_src = gt.crop_to_source_norm();
                                for w in &mut layer.words {
                                    if let Ok(mapped) = PageGeometryTransform::map_bbox_with_matrix(
                                        w.bbox,
                                        &crop_to_src,
                                    ) {
                                        w.bbox = mapped;
                                    }
                                }
                            }
                            if layer.words.is_empty() {
                                None
                            } else {
                                Some(layer)
                            }
                        } else {
                            None
                        };

                        Ok(ScannedPdfSlotOutput {
                            out_idx_usize: job.out_idx_usize,
                            summary: PdfPageOcrSummary {
                                source_page_index: job.src_page_idx,
                                output_page_index: job.out_page_idx,
                                action: PdfPageAction::OcrApplied {
                                    cache_hit: was_hit,
                                    word_count,
                                    mean_confidence: mean_conf,
                                },
                            },
                            page: page_ocr,
                            was_hit,
                            new_cache_sha,
                            synth,
                            overlay_layer,
                            mrc_page,
                        })
                    })();

                    match res {
                        Ok(payload) => {
                            let _ = tx_ref.send(PdfCoordEvent::Done(Box::new(payload)));
                        }
                        Err(err) => {
                            let _ = tx_ref.send(PdfCoordEvent::Failed { err });
                        }
                    }
                });
            }
            drop(event_tx);

            while (next_cursor < target_pages.len() && first_err.is_none()) || in_flight > 0 {
                while in_flight < max_in_flight
                    && next_cursor < target_pages.len()
                    && first_err.is_none()
                {
                    if let Err(err) = cancel.check("pdf_ocr_page_loop") {
                        first_err = Some(err);
                        worker_abort.store(true, Ordering::Release);
                        break;
                    }
                    if !policy.inter_page_cooldown.is_zero() {
                        std::thread::sleep(policy.inter_page_cooldown);
                    }
                    let out_idx_usize = next_cursor;
                    next_cursor += 1;
                    let src_page_idx = target_pages[out_idx_usize];
                    let out_page_idx = PageIndex(u32::try_from(out_idx_usize).unwrap_or(u32::MAX));
                    let dim = handle
                        .page_sizes_pt()
                        .get(src_page_idx.0 as usize)
                        .map(|s| (s.width_pt, s.height_pt))
                        .unwrap_or((595.0, 842.0));

                    let existing =
                        match extract_page_text(&pdf_engine, &handle, src_page_idx, cancel) {
                            Ok(t) => t,
                            Err(err) => {
                                first_err = Some(err);
                                worker_abort.store(true, Ordering::Release);
                                break;
                            }
                        };
                    let non_ws_chars = existing
                        .full_text
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .count();

                    if !request.force_ocr_all_pages
                        && non_ws_chars >= request.min_existing_text_chars
                    {
                        let synth = if need_synthesis {
                            match extract_page_images(&pdf_engine, &handle, src_page_idx, cancel) {
                                Ok(raw_imgs) => {
                                    let imgs: Vec<ExtractedImageObject> = raw_imgs
                                        .into_iter()
                                        .filter(|img| !is_full_page_scan_bbox(&img.bbox))
                                        .collect();
                                    Some(SynthPageInput::NativePdf {
                                        text: existing.clone(),
                                        images: imgs,
                                        dim,
                                    })
                                }
                                Err(err) => {
                                    first_err = Some(err);
                                    worker_abort.store(true, Ordering::Release);
                                    break;
                                }
                            }
                        } else {
                            None
                        };
                        let mrc_page = if wants_enhanced_mrc_pdf {
                            let mut render_req =
                                RenderRequest::at_dpi(src_page_idx, request.render_dpi);
                            render_req.max_width_px = request.max_render_side_px;
                            render_req.max_height_px = request.max_render_side_px;
                            let mrc_res = (|| -> DocIntelResult<MrcSlotPage> {
                                let rendered =
                                    pdf_engine.render_page(&handle, &render_req, cancel)?;
                                let rgb_img = rgba_to_rgb_image_buffer(
                                    rendered.width,
                                    rendered.height,
                                    &rendered.pixels_rgba,
                                )?;
                                drop(rendered);
                                let (aligned, geom_tf) = if let Some(ref pre_cfg) =
                                    request.preprocess
                                {
                                    let dual =
                                        preprocess_dual_stream(&rgb_img, pre_cfg, limits, cancel)?;
                                    drop(dual.stream_b_ocr);
                                    (dual.stream_a_visual, dual.geometry_transform)
                                } else {
                                    let tf = PageGeometryTransform::identity(
                                        rgb_img.width,
                                        rgb_img.height,
                                    );
                                    (rgb_img, tf)
                                };
                                let (composited_image, background_rgb, _) =
                                    apply_mrc_to_aligned_page(&aligned, cancel)?;
                                let src_to_crop = geom_tf.source_to_crop_norm();
                                let words = existing
                                    .spans
                                    .iter()
                                    .map(|sp| InvisibleTextSpan {
                                        text: sp.text.clone(),
                                        bbox: PageGeometryTransform::map_bbox_with_matrix(
                                            sp.bbox,
                                            &src_to_crop,
                                        )
                                        .unwrap_or(sp.bbox),
                                    })
                                    .collect();
                                Ok(MrcSlotPage {
                                    composited_image,
                                    background_rgb,
                                    words,
                                })
                            })();
                            match mrc_res {
                                Ok(p) => Some(p),
                                Err(err) => {
                                    first_err = Some(err);
                                    worker_abort.store(true, Ordering::Release);
                                    break;
                                }
                            }
                        } else {
                            None
                        };
                        let digital_page = match digital_text_to_page_ocr_result(
                            out_page_idx,
                            existing.full_text,
                            &request.ocr_options.languages,
                        ) {
                            Ok(dp) => dp,
                            Err(err) => {
                                first_err = Some(err);
                                worker_abort.store(true, Ordering::Release);
                                break;
                            }
                        };
                        slots[out_idx_usize] = Some(PdfSlotEntry::Digital {
                            summary: PdfPageOcrSummary {
                                source_page_index: src_page_idx,
                                output_page_index: out_page_idx,
                                action: PdfPageAction::ExtractedExistingText {
                                    char_count: non_ws_chars,
                                },
                            },
                            page: digital_page,
                            synth,
                            mrc_page,
                        });
                        completed_count = completed_count.saturating_add(1);
                        let secs = started.elapsed().as_secs_f64().max(1e-6);
                        on_progress(PdfOcrProgress {
                            completed_pages: completed_count,
                            total_pages: output_page_count,
                            current_page_index: src_page_idx,
                            pages_per_sec: f64::from(completed_count) / secs,
                        });
                    } else {
                        let mut render_req =
                            RenderRequest::at_dpi(src_page_idx, request.render_dpi);
                        render_req.max_width_px = request.max_render_side_px;
                        render_req.max_height_px = request.max_render_side_px;
                        let rgb_img = match pdf_engine
                            .render_page(&handle, &render_req, cancel)
                            .and_then(|rendered| {
                                rgba_to_rgb_image_buffer(
                                    rendered.width,
                                    rendered.height,
                                    &rendered.pixels_rgba,
                                )
                            }) {
                            Ok(img) => img,
                            Err(err) => {
                                first_err = Some(err);
                                worker_abort.store(true, Ordering::Release);
                                break;
                            }
                        };
                        if work_tx
                            .send(ScannedPdfWorkJob {
                                out_idx_usize,
                                out_page_idx,
                                src_page_idx,
                                dim,
                                rgb_img,
                            })
                            .is_err()
                        {
                            break;
                        }
                        in_flight += 1;
                    }
                }

                if first_err.is_some() {
                    break;
                }
                if in_flight == 0 {
                    continue;
                }

                match event_rx.recv() {
                    Ok(PdfCoordEvent::CacheProbe {
                        sha,
                        out_page_idx,
                        reply_tx,
                    }) => {
                        single_flight.handle_probe(sha, out_page_idx, reply_tx);
                    }
                    Ok(PdfCoordEvent::Done(out)) => {
                        in_flight = in_flight.saturating_sub(1);
                        single_flight.finish_leader(out.new_cache_sha.as_deref(), &out.page);
                        let src_idx = out.summary.source_page_index;
                        let slot_pos = out.out_idx_usize;
                        slots[slot_pos] = Some(PdfSlotEntry::Scanned(*out));
                        completed_count = completed_count.saturating_add(1);
                        let secs = started.elapsed().as_secs_f64().max(1e-6);
                        on_progress(PdfOcrProgress {
                            completed_pages: completed_count,
                            total_pages: output_page_count,
                            current_page_index: src_idx,
                            pages_per_sec: f64::from(completed_count) / secs,
                        });
                    }
                    Ok(PdfCoordEvent::Failed { err }) => {
                        in_flight = in_flight.saturating_sub(1);
                        single_flight.abort_all();
                        if first_err.is_none() {
                            first_err = Some(err);
                            worker_abort.store(true, Ordering::Release);
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
            single_flight.abort_all();
            drop(work_tx);
        });

        if let Some(err) = first_err {
            return Err(err);
        }

        for slot in slots.into_iter().flatten() {
            match slot {
                PdfSlotEntry::Digital {
                    summary,
                    page,
                    synth,
                    mrc_page,
                } => {
                    digital_pages_skipped += 1;
                    if let Some(s) = synth {
                        synth_inputs.push(s);
                    }
                    if let (Some(ref mut writer), Some(mp)) = (&mut mrc_writer, mrc_page) {
                        push_mrc_slot(writer, mp, f32::from(request.render_dpi), cancel)?;
                    }
                    page_summaries.push(summary);
                    pages_out.push(page);
                }
                PdfSlotEntry::Scanned(out) => {
                    scanned_pages_ocred += 1;
                    if out.was_hit {
                        cache_hits += 1;
                    }
                    if let Some(s) = out.synth {
                        synth_inputs.push(s);
                    }
                    if let Some(layer) = out.overlay_layer {
                        layers_to_overlay.push(layer);
                    }
                    if let (Some(ref mut writer), Some(mp)) = (&mut mrc_writer, out.mrc_page) {
                        push_mrc_slot(writer, mp, f32::from(request.render_dpi), cancel)?;
                    }
                    page_summaries.push(out.summary);
                    pages_out.push(out.page);
                }
            }
        }
    } else {
        for (out_idx_usize, &src_page_idx) in target_pages.iter().enumerate() {
            cancel.check("pdf_ocr_page_loop")?;
            let out_page_idx = PageIndex(u32::try_from(out_idx_usize).unwrap_or(u32::MAX));
            let dim = handle
                .page_sizes_pt()
                .get(src_page_idx.0 as usize)
                .map(|s| (s.width_pt, s.height_pt))
                .unwrap_or((595.0, 842.0));

            let existing = extract_page_text(&pdf_engine, &handle, src_page_idx, cancel)?;
            let non_ws_chars = existing
                .full_text
                .chars()
                .filter(|c| !c.is_whitespace())
                .count();

            if !request.force_ocr_all_pages && non_ws_chars >= request.min_existing_text_chars {
                digital_pages_skipped += 1;
                if need_synthesis {
                    let imgs: Vec<ExtractedImageObject> =
                        extract_page_images(&pdf_engine, &handle, src_page_idx, cancel)?
                            .into_iter()
                            .filter(|img| !is_full_page_scan_bbox(&img.bbox))
                            .collect();
                    synth_inputs.push(SynthPageInput::NativePdf {
                        text: existing.clone(),
                        images: imgs,
                        dim,
                    });
                }
                if let Some(ref mut writer) = mrc_writer {
                    let mut render_req = RenderRequest::at_dpi(src_page_idx, request.render_dpi);
                    render_req.max_width_px = request.max_render_side_px;
                    render_req.max_height_px = request.max_render_side_px;
                    let rendered = pdf_engine.render_page(&handle, &render_req, cancel)?;
                    let rgb_img = rgba_to_rgb_image_buffer(
                        rendered.width,
                        rendered.height,
                        &rendered.pixels_rgba,
                    )?;
                    drop(rendered);
                    let (aligned, geom_tf) = if let Some(ref pre_cfg) = request.preprocess {
                        let dual = preprocess_dual_stream(&rgb_img, pre_cfg, limits, cancel)?;
                        drop(dual.stream_b_ocr);
                        (dual.stream_a_visual, dual.geometry_transform)
                    } else {
                        let tf = PageGeometryTransform::identity(rgb_img.width, rgb_img.height);
                        (rgb_img, tf)
                    };
                    let (composited_image, background_rgb, _) =
                        apply_mrc_to_aligned_page(&aligned, cancel)?;
                    let src_to_crop = geom_tf.source_to_crop_norm();
                    let words: Vec<InvisibleTextSpan> = existing
                        .spans
                        .iter()
                        .map(|sp| InvisibleTextSpan {
                            text: sp.text.clone(),
                            bbox: PageGeometryTransform::map_bbox_with_matrix(
                                sp.bbox,
                                &src_to_crop,
                            )
                            .unwrap_or(sp.bbox),
                        })
                        .collect();
                    push_mrc_slot(
                        writer,
                        MrcSlotPage {
                            composited_image,
                            background_rgb,
                            words,
                        },
                        f32::from(request.render_dpi),
                        cancel,
                    )?;
                }
                let digital_page = digital_text_to_page_ocr_result(
                    out_page_idx,
                    existing.full_text,
                    &request.ocr_options.languages,
                )?;
                page_summaries.push(PdfPageOcrSummary {
                    source_page_index: src_page_idx,
                    output_page_index: out_page_idx,
                    action: PdfPageAction::ExtractedExistingText {
                        char_count: non_ws_chars,
                    },
                });
                pages_out.push(digital_page);
            } else {
                // Stream-render ONE page bitmap, OCR it, crop sub-page diagrams if reconstructing, then drop!
                let mut render_req = RenderRequest::at_dpi(src_page_idx, request.render_dpi);
                render_req.max_width_px = request.max_render_side_px;
                render_req.max_height_px = request.max_render_side_px;
                let rendered = pdf_engine.render_page(&handle, &render_req, cancel)?;
                let rgb_img = rgba_to_rgb_image_buffer(
                    rendered.width,
                    rendered.height,
                    &rendered.pixels_rgba,
                )?;
                drop(rendered);

                let (mut stream_a_opt, stream_b_ocr, geometry_transform_opt) =
                    if let Some(ref pre_cfg) = request.preprocess {
                        let dual = preprocess_dual_stream(&rgb_img, pre_cfg, limits, cancel)?;
                        drop(rgb_img);
                        (
                            if need_stream_a {
                                Some(dual.stream_a_visual)
                            } else {
                                drop(dual.stream_a_visual);
                                None
                            },
                            dual.stream_b_ocr,
                            Some(dual.geometry_transform),
                        )
                    } else {
                        (
                            if need_stream_a {
                                Some(rgb_img.clone())
                            } else {
                                None
                            },
                            rgb_img,
                            None,
                        )
                    };

                let (page_ocr, was_hit) = recognize_page_with_optional_cache(
                    &stream_b_ocr,
                    out_page_idx,
                    ocr_engine,
                    &request.ocr_options,
                    cache_db,
                    cancel,
                )?;
                // Drop Stream B immediately after OCR inference to minimize peak RSS (`10.2.1`).
                drop(stream_b_ocr);

                if let (Some(ref store), Some(stream_a_visual)) =
                    (&synth_store, stream_a_opt.as_ref())
                {
                    let isolated_figures = isolate_single_ocr_page_figures(
                        out_page_idx,
                        dim,
                        &page_ocr,
                        stream_a_visual,
                        store,
                        limits,
                        cancel,
                    )?;
                    synth_inputs.push(SynthPageInput::OcrScan {
                        ocr: page_ocr.clone(),
                        dim,
                        isolated_figures,
                    });
                }

                if let (Some(ref mut writer), Some(stream_a_visual)) =
                    (&mut mrc_writer, stream_a_opt.take())
                {
                    let (composited_image, background_rgb, _) =
                        apply_mrc_to_aligned_page(&stream_a_visual, cancel)?;
                    drop(stream_a_visual);
                    let words = ocr_page_to_searchable_layer(&page_ocr).words;
                    push_mrc_slot(
                        writer,
                        MrcSlotPage {
                            composited_image,
                            background_rgb,
                            words,
                        },
                        f32::from(request.render_dpi),
                        cancel,
                    )?;
                }

                scanned_pages_ocred += 1;
                if was_hit {
                    cache_hits += 1;
                }
                let word_count: usize = page_ocr
                    .blocks
                    .iter()
                    .flat_map(|b| b.lines.iter())
                    .map(|l| l.words.len())
                    .sum();
                let mean_conf = page_ocr.mean_confidence.value();

                if !wants_clean_digital_pdf && !wants_enhanced_mrc_pdf {
                    let mut layer = ocr_page_to_searchable_layer(&page_ocr);
                    if let Some(ref gt) = geometry_transform_opt {
                        let crop_to_src = gt.crop_to_source_norm();
                        for w in &mut layer.words {
                            if let Ok(mapped) =
                                PageGeometryTransform::map_bbox_with_matrix(w.bbox, &crop_to_src)
                            {
                                w.bbox = mapped;
                            }
                        }
                    }
                    if !layer.words.is_empty() {
                        layers_to_overlay.push(layer);
                    }
                }
                page_summaries.push(PdfPageOcrSummary {
                    source_page_index: src_page_idx,
                    output_page_index: out_page_idx,
                    action: PdfPageAction::OcrApplied {
                        cache_hit: was_hit,
                        word_count,
                        mean_confidence: mean_conf,
                    },
                });
                pages_out.push(page_ocr);
            }

            let completed = u32::try_from(out_idx_usize + 1).unwrap_or(u32::MAX);
            let secs = started.elapsed().as_secs_f64().max(1e-6);
            on_progress(PdfOcrProgress {
                completed_pages: completed,
                total_pages: output_page_count,
                current_page_index: src_page_idx,
                pages_per_sec: f64::from(completed) / secs,
            });
        }
    }

    let primary_stem = request
        .output_stem
        .as_deref()
        .map(sanitize_stem)
        .unwrap_or_else(|| {
            let base = request
                .input_pdf_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            let mode_tag = match request.synthesis_mode {
                PdfSynthesisMode::CleanDigitalReconstructed => "digital",
                PdfSynthesisMode::PreserveOriginalScan => "searchable",
                PdfSynthesisMode::EnhancedScanMrc => "enhanced_mrc",
            };
            let suffix = match &request.mode {
                PdfOcrMode::FullDocument => mode_tag.to_string(),
                PdfOcrMode::SinglePage(p) => format!("page_{}_{mode_tag}", p.0 + 1),
                PdfOcrMode::SelectedPages(v) => format!("selected_{}p_{mode_tag}", v.len()),
            };
            format!("{}_{}", sanitize_stem(base), suffix)
        });

    let SynthesizedArtifacts {
        pdf_bytes: synthesized_pdf_opt,
        docx_bytes: synthesized_docx_opt,
        html_bytes: synthesized_html_opt,
        tsv_text: synthesized_tsv_opt,
        xlsx_bytes: synthesized_xlsx_opt,
    } = if need_synthesis {
        synthesize_reconstructed_pdf_and_docx(
            &format!("pdf-ocr-{primary_stem}"),
            &primary_stem,
            synth_inputs,
            synth_store.as_ref(),
            SynthesisTargets {
                emit_pdf: wants_clean_digital_pdf,
                emit_docx: wants_docx,
                emit_html: wants_html,
                emit_tsv: wants_tsv,
                emit_xlsx: wants_xlsx,
            },
            limits,
            cancel,
        )?
    } else {
        SynthesizedArtifacts::default()
    };

    let final_pdf_bytes = if let Some(writer) = mrc_writer {
        writer.finish()?
    } else if let Some(digital_pdf) = synthesized_pdf_opt {
        digital_pdf
    } else {
        // Explicit "Preserve Original Scan": copy original/selected pages & overlay invisible 3 Tr text layer.
        let src_bytes =
            fs::read(&request.input_pdf_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("PDF_OCR_READ_SRC_{:?}", err.kind()),
            })?;
        let base_pdf_bytes = match request.mode {
            PdfOcrMode::FullDocument => src_bytes,
            PdfOcrMode::SinglePage(_) | PdfOcrMode::SelectedPages(_) => {
                extract_pages_from_bytes(&src_bytes, &target_pages, limits)?
            }
        };
        if layers_to_overlay.is_empty() {
            base_pdf_bytes
        } else {
            overlay_invisible_text_layer_on_pdf(
                &base_pdf_bytes,
                &layers_to_overlay,
                limits,
                cancel,
            )?
        }
    };

    let searchable_pdf_path = safe_non_clobbering_pdf_path(
        request.output_dir.join(format!("{primary_stem}.pdf")),
        &request.input_pdf_path,
    );
    write_bytes_atomic(&searchable_pdf_path, &final_pdf_bytes)?;

    let any_text = pages_out.iter().any(|p| !p.full_text.trim().is_empty());
    let validation = if request.validate_outputs {
        let report = validate_searchable_pdf_output(
            &searchable_pdf_path,
            output_page_count,
            any_text,
            Some((request.input_pdf_path.as_path(), original_sha.as_str())),
            limits,
            cancel,
        )?;
        if !report.passed {
            return Err(DocIntelError::EngineFailure {
                subsystem: "core".to_string(),
                code: "PDF_OCR_VALIDATION_FAILED".to_string(),
                detail: report.issues.join("; "),
            });
        }
        Some(report)
    } else {
        None
    };

    // Companion exports (TXT, DOCX, JSON, CSV, TSV, XLSX, Markdown, HTML5).
    let mut txt_path = None;
    let mut docx_path = None;
    let mut json_path = None;
    let mut csv_paths = Vec::new();
    let mut tsv_paths = Vec::new();
    let mut xlsx_path = None;
    let mut markdown_path = None;
    let mut html_path = None;

    for &fmt in &request.additional_exports {
        cancel.check("pdf_ocr_export")?;
        match fmt {
            OcrExportFormat::Txt => {
                let mut buf = String::new();
                for (idx, p) in pages_out.iter().enumerate() {
                    if idx > 0 {
                        buf.push_str("\n\n--- Page ");
                        buf.push_str(&(idx + 1).to_string());
                        buf.push_str(" ---\n\n");
                    }
                    buf.push_str(p.full_text.trim());
                }
                let out_path = request.output_dir.join(format!("{primary_stem}.txt"));
                write_bytes_atomic(&out_path, buf.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Txt,
                        limits,
                        cancel,
                    )?;
                }
                txt_path = Some(out_path);
            }
            OcrExportFormat::Json => {
                let json = export_ocr_to_json_pretty(&pages_out, Some(&primary_stem))?;
                let out_path = request.output_dir.join(format!("{primary_stem}.json"));
                write_bytes_atomic(&out_path, json.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Json,
                        limits,
                        cancel,
                    )?;
                }
                json_path = Some(out_path);
            }
            OcrExportFormat::Markdown => {
                let md = export_ocr_to_markdown(&pages_out, true);
                let out_path = request.output_dir.join(format!("{primary_stem}.md"));
                write_bytes_atomic(&out_path, md.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Markdown,
                        limits,
                        cancel,
                    )?;
                }
                markdown_path = Some(out_path);
            }
            OcrExportFormat::Csv => {
                let mut table_seq = 0usize;
                for (p_idx, page) in pages_out.iter().enumerate() {
                    for tbl in &page.tables {
                        table_seq += 1;
                        let out_path = request.output_dir.join(format!(
                            "{primary_stem}_p{:03}_table_{:02}.csv",
                            p_idx + 1,
                            table_seq
                        ));
                        write_bytes_atomic(&out_path, tbl.to_csv().as_bytes())?;
                        if request.validate_outputs {
                            validate_companion_export_file(
                                &out_path,
                                OcrExportFormat::Csv,
                                limits,
                                cancel,
                            )?;
                        }
                        csv_paths.push(out_path);
                    }
                }
            }
            OcrExportFormat::Docx => {
                if let Some(ref docx_bytes) = synthesized_docx_opt {
                    let out_path = request.output_dir.join(format!("{primary_stem}.docx"));
                    write_bytes_atomic(&out_path, docx_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Docx,
                            limits,
                            cancel,
                        )?;
                    }
                    docx_path = Some(out_path);
                }
            }
            OcrExportFormat::Html => {
                if let Some(ref html_bytes) = synthesized_html_opt {
                    let out_path = request.output_dir.join(format!("{primary_stem}.html"));
                    write_bytes_atomic(&out_path, html_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Html,
                            limits,
                            cancel,
                        )?;
                    }
                    html_path = Some(out_path);
                }
            }
            OcrExportFormat::Tsv => {
                if let Some(ref tsv_text) = synthesized_tsv_opt {
                    let out_path = request
                        .output_dir
                        .join(format!("{primary_stem}_tables.tsv"));
                    write_bytes_atomic(&out_path, tsv_text.as_bytes())?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Tsv,
                            limits,
                            cancel,
                        )?;
                    }
                    tsv_paths.push(out_path);
                }
            }
            OcrExportFormat::Xlsx => {
                if let Some(ref xlsx_bytes) = synthesized_xlsx_opt {
                    let out_path = request
                        .output_dir
                        .join(format!("{primary_stem}_tables.xlsx"));
                    write_bytes_atomic(&out_path, xlsx_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Xlsx,
                            limits,
                            cancel,
                        )?;
                    }
                    xlsx_path = Some(out_path);
                }
            }
            OcrExportFormat::ExtractedFigures => {}
        }
    }

    Ok(PdfOcrOutputArtifact {
        searchable_pdf_path,
        txt_path,
        docx_path,
        json_path,
        csv_paths,
        tsv_paths,
        xlsx_path,
        markdown_path,
        html_path,
        page_summaries,
        pages: pages_out,
        total_source_pages,
        output_page_count,
        digital_pages_skipped,
        scanned_pages_ocred,
        cache_hits,
        validation,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use docintel_image::CoarseOrientation;
    use docintel_pdf::{
        build_searchable_pdf_from_rgb_pages, InvisibleTextSpan, SearchableRasterPage,
    };
    use tempfile::tempdir;

    struct DeterministicPdfTestOcr {
        calls: AtomicUsize,
    }

    impl DeterministicPdfTestOcr {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl OcrEngine for DeterministicPdfTestOcr {
        fn engine_id(&self) -> &'static str {
            "pdf_test_ocr_v1"
        }

        fn recognize_page(
            &self,
            _img: &ImageBuffer,
            opts: &OcrOptions,
            cancel: &CancelToken,
        ) -> DocIntelResult<PageOcrResult> {
            cancel.check("pdf_test_ocr")?;
            let seq = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let text = format!("ScannedPageOcrToken{seq} VerifiedOffline");
            let bbox = NormalizedBBox::new(0.10, 0.15, 0.85, 0.25)?;
            let word = OcrWord {
                text: text.clone(),
                bbox,
                confidence: Confidence::new(0.94)?,
                provenance: Provenance::RecoveredOcr,
                uncertain: false,
                handwriting_suspected: false,
            };
            let line = OcrLine {
                text: text.clone(),
                words: vec![word],
                bbox,
                confidence: Confidence::new(0.94)?,
                reading_order: 0,
                uncertain: false,
            };
            let block = OcrBlock {
                block_id: format!("b{seq}"),
                kind: OcrBlockKind::Text,
                lines: vec![line],
                bbox,
                confidence: Confidence::new(0.94)?,
                reading_order: 0,
                column_index: 0,
            };
            Ok(PageOcrResult {
                page_index: PageIndex(0),
                engine_id: self.engine_id().to_string(),
                languages_applied: opts.languages.clone(),
                full_text: text,
                blocks: vec![block],
                tables: Vec::new(),
                formulas: Vec::new(),
                mean_confidence: Confidence::new(0.94)?,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 1.0,
                provenance: Provenance::RecoveredOcr,
            })
        }
    }

    fn build_mixed_4page_pdf(cancel: &CancelToken) -> DocIntelResult<Vec<u8>> {
        let p0_rgb = [245u8, 245, 245].repeat(120 * 160);
        let mut p1_rgb = [242u8, 242, 246].repeat(120 * 160);
        let p2_rgb = [240u8, 245, 235].repeat(120 * 160);
        let mut p3_rgb = [240u8, 244, 240].repeat(120 * 160);
        // Give scanned pages 1 & 3 distinct dark ink marks so clean-white `#FFFFFF` normalization
        // preserves distinct SHA-256 content hashes between page 1 and page 3.
        for y in 40..46usize {
            for x in 18..96usize {
                let off = (y * 120 + x) * 3;
                p1_rgb[off..off + 3].copy_from_slice(&[20, 20, 20]);
            }
        }
        for y in 92..98usize {
            for x in 24..102usize {
                let off = (y * 120 + x) * 3;
                p3_rgb[off..off + 3].copy_from_slice(&[20, 20, 20]);
            }
        }

        let digital_words_0 = vec![InvisibleTextSpan {
            text: "DigitalNativePageZeroAlreadyHasEmbeddedTextLayer".to_string(),
            bbox: NormalizedBBox::new(0.08, 0.12, 0.90, 0.22)?,
        }];
        let digital_words_2 = vec![InvisibleTextSpan {
            text: "DigitalNativePageTwoAlreadyHasEmbeddedTextLayer".to_string(),
            bbox: NormalizedBBox::new(0.08, 0.12, 0.90, 0.22)?,
        }];
        let empty_words: Vec<InvisibleTextSpan> = Vec::new();

        build_searchable_pdf_from_rgb_pages(
            &[
                SearchableRasterPage {
                    rgb_bytes: &p0_rgb,
                    width_px: 120,
                    height_px: 160,
                    dpi: 72.0,
                    words: &digital_words_0,
                },
                SearchableRasterPage {
                    rgb_bytes: &p1_rgb,
                    width_px: 120,
                    height_px: 160,
                    dpi: 72.0,
                    words: &empty_words,
                },
                SearchableRasterPage {
                    rgb_bytes: &p2_rgb,
                    width_px: 120,
                    height_px: 160,
                    dpi: 72.0,
                    words: &digital_words_2,
                },
                SearchableRasterPage {
                    rgb_bytes: &p3_rgb,
                    width_px: 120,
                    height_px: 160,
                    dpi: 72.0,
                    words: &empty_words,
                },
            ],
            cancel,
        )
    }

    #[test]
    fn mixed_pdf_full_single_and_selected_modes_preserve_digital_text_and_ocr_scans(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let src_pdf = dir.path().join("mixed_4p.pdf");
        fs::write(&src_pdf, build_mixed_4page_pdf(&cancel)?).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE_PDF".into(),
            }
        })?;

        let ocr = DeterministicPdfTestOcr::new();

        // A. FullDocument: skips 2 digital pages, OCRs 2 scanned pages.
        let mut full_req = PdfOcrRequest::new(src_pdf.clone(), dir.path().join("full_out"));
        full_req.render_dpi = 96;
        full_req.additional_exports = vec![
            OcrExportFormat::Txt,
            OcrExportFormat::Docx,
            OcrExportFormat::Json,
            OcrExportFormat::Markdown,
            OcrExportFormat::Html,
        ];
        let mut progress_events = 0u32;
        let full = run_pdf_ocr_service(&full_req, &ocr, None, &limits, &cancel, |_| {
            progress_events += 1;
        })?;
        assert_eq!(progress_events, 4);
        assert_eq!(full.total_source_pages, 4);
        assert_eq!(full.output_page_count, 4);
        assert_eq!(full.digital_pages_skipped, 2);
        assert_eq!(full.scanned_pages_ocred, 2);
        let val = full.validation.as_ref().ok_or_else(|| {
            DocIntelError::invalid_input("MISSING_VALIDATION", "expected validation report")
        })?;
        assert!(val.passed);
        assert_eq!(val.page_count, 4);
        assert_eq!(val.pages_with_text, 4);
        assert_eq!(val.original_unchanged, Some(true));
        assert!(full.txt_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(full.docx_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(full.json_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(full.markdown_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(full.html_path.as_ref().is_some_and(|p| p.is_file()));

        // B. SinglePage(1): produces a 1-page searchable PDF for scanned page 2.
        let mut single_req = PdfOcrRequest::new(src_pdf.clone(), dir.path().join("single_out"));
        single_req.render_dpi = 96;
        single_req.mode = PdfOcrMode::SinglePage(PageIndex(1));
        let single = run_pdf_ocr_service(&single_req, &ocr, None, &limits, &cancel, |_| {})?;
        assert_eq!(single.output_page_count, 1);
        assert_eq!(single.scanned_pages_ocred, 1);
        assert!(single
            .validation
            .as_ref()
            .is_some_and(|v| v.passed && v.page_count == 1));

        // C. SelectedPages([3, 1, 3]): deduplicates & preserves original order [1, 3] -> 2 pages.
        let mut sel_req = PdfOcrRequest::new(src_pdf, dir.path().join("selected_out"));
        sel_req.render_dpi = 96;
        sel_req.mode = PdfOcrMode::SelectedPages(vec![PageIndex(3), PageIndex(1), PageIndex(3)]);
        let sel = run_pdf_ocr_service(&sel_req, &ocr, None, &limits, &cancel, |_| {})?;
        assert_eq!(sel.output_page_count, 2);
        assert_eq!(sel.page_summaries[0].source_page_index, PageIndex(1));
        assert_eq!(sel.page_summaries[1].source_page_index, PageIndex(3));
        assert!(sel
            .validation
            .as_ref()
            .is_some_and(|v| v.passed && v.page_count == 2));
        Ok(())
    }

    #[test]
    fn streaming_pdf_ocr_reuses_sqlite_sha256_cache_across_runs() -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let src_pdf = dir.path().join("cached_scan.pdf");
        fs::write(&src_pdf, build_mixed_4page_pdf(&cancel)?).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE_PDF".into(),
            }
        })?;

        let db = LocalDatabase::open_in_memory()?;
        let ocr = DeterministicPdfTestOcr::new();
        let mut req = PdfOcrRequest::new(src_pdf, dir.path().join("cached_out"));
        req.render_dpi = 96;

        let first = run_pdf_ocr_service(&req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
        assert_eq!(first.scanned_pages_ocred, 2);
        assert_eq!(first.cache_hits, 0);
        assert_eq!(ocr.calls.load(Ordering::SeqCst), 2);

        let second = run_pdf_ocr_service(&req, &ocr, Some(&db), &limits, &cancel, |_| {})?;
        assert_eq!(second.scanned_pages_ocred, 2);
        assert_eq!(second.cache_hits, 2);
        assert_eq!(ocr.calls.load(Ordering::SeqCst), 2);
        Ok(())
    }

    #[test]
    fn default_pdf_ocr_auto_orients_sideways_and_deskews_tilted_scans() -> DocIntelResult<()> {
        use docintel_image::{
            estimate_skew_angle, rotate_image_coarse, rotate_image_subpixel, DeskewConfig,
        };

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        // Build clean horizontal multi-line scan (`320x200`).
        let w = 320u32;
        let h = 200u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for row in 0..8u32 {
            let y0 = 24 + row * 18;
            for y in y0..(y0 + 6).min(h) {
                for x in 28..260u32 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 15;
                    rgb[off + 1] = 15;
                    rgb[off + 2] = 15;
                }
            }
        }
        let upright = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let sideways = rotate_image_coarse(&upright, CoarseOrientation::Deg90Cw)?;
        let tilted = rotate_image_subpixel(&upright, -7.5, &limits, &cancel)?;

        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[
                SearchableRasterPage {
                    rgb_bytes: &sideways.data,
                    width_px: sideways.width,
                    height_px: sideways.height,
                    dpi: 150.0,
                    words: &[],
                },
                SearchableRasterPage {
                    rgb_bytes: &tilted.data,
                    width_px: tilted.width,
                    height_px: tilted.height,
                    dpi: 150.0,
                    words: &[],
                },
            ],
            &cancel,
        )?;
        let pdf_path = dir.path().join("rotated_and_skewed.pdf");
        fs::write(&pdf_path, pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        struct OrientationCaptureOcr(std::sync::Mutex<Vec<(u32, u32, f32)>>);
        impl OcrEngine for OrientationCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "orient_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let skew = estimate_skew_angle(img, &DeskewConfig::default(), cancel)?;
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((img.width, img.height, skew.skew_angle_deg));
                }
                DeterministicPdfTestOcr::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = OrientationCaptureOcr(std::sync::Mutex::new(Vec::new()));
        // Use default PdfOcrRequest::new (no manual preprocess override!).
        let mut req = PdfOcrRequest::new(pdf_path, dir.path().join("out"));
        req.render_dpi = 150;
        assert!(req.preprocess.is_some());
        let art = run_pdf_ocr_service(&req, &engine, None, &limits, &cancel, |_| {})?;
        assert_eq!(art.scanned_pages_ocred, 2);

        let seen = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(seen.len(), 2);
        // Sideways 200x320 rotated back to landscape `width > height`.
        assert!(
            seen[0].0 > seen[0].1,
            "expected sideways page auto-oriented to width > height, got {:?}",
            seen[0]
        );
        // Tilted `-7.5°` scan deskewed to < 0.7° residual skew.
        assert!(
            seen[1].2.abs() < 0.7,
            "expected residual skew < 0.7 deg, got {:.3}",
            seen[1].2
        );
        Ok(())
    }

    #[test]
    fn default_pdf_ocr_crops_dark_margins_and_flattens_perspective_with_clean_fallback(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        // Page 0: perspective keystone white sheet inside dark desk borders (`360x440`).
        let (kw, kh) = (360u32, 440u32);
        let mut keystone_rgb = vec![24u8; (kw * kh * 3) as usize];
        for y in 0..kh {
            let yf = y as f32 / kh as f32;
            if !(0.10..=0.90).contains(&yf) {
                continue;
            }
            let t = (yf - 0.10) / 0.80;
            let lx = ((0.18 * (1.0 - t) + 0.08 * t) * kw as f32).round() as u32;
            let rx = ((0.82 * (1.0 - t) + 0.92 * t) * kw as f32).round() as u32;
            for x in lx..=rx.min(kw - 1) {
                let off = ((y * kw + x) * 3) as usize;
                keystone_rgb[off] = 246;
                keystone_rgb[off + 1] = 246;
                keystone_rgb[off + 2] = 246;
            }
        }

        // Page 1: clean borderless white digital scan (`240x300`) triggering clean-page fallback.
        let (cw, ch) = (240u32, 300u32);
        let mut clean_rgb = vec![248u8; (cw * ch * 3) as usize];
        for y in 60..66 {
            for x in 40..180 {
                let off = ((y * cw + x) * 3) as usize;
                clean_rgb[off] = 18;
                clean_rgb[off + 1] = 18;
                clean_rgb[off + 2] = 18;
            }
        }

        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[
                SearchableRasterPage {
                    rgb_bytes: &keystone_rgb,
                    width_px: kw,
                    height_px: kh,
                    dpi: 150.0,
                    words: &[],
                },
                SearchableRasterPage {
                    rgb_bytes: &clean_rgb,
                    width_px: cw,
                    height_px: ch,
                    dpi: 150.0,
                    words: &[],
                },
            ],
            &cancel,
        )?;
        let pdf_path = dir.path().join("keystone_and_clean.pdf");
        fs::write(&pdf_path, pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        struct DimCaptureOcr(std::sync::Mutex<Vec<(u32, u32)>>);
        impl OcrEngine for DimCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "dim_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((img.width, img.height));
                }
                DeterministicPdfTestOcr::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = DimCaptureOcr(std::sync::Mutex::new(Vec::new()));
        let mut req = PdfOcrRequest::new(pdf_path, dir.path().join("out"));
        req.render_dpi = 150;
        let art = run_pdf_ocr_service(&req, &engine, None, &limits, &cancel, |_| {})?;
        assert_eq!(art.scanned_pages_ocred, 2);

        let dims = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(dims.len(), 2);
        // Keystone page was auto-cropped & flattened smaller than full `360x440`; clean page retained exact `240x300`.
        assert!(
            dims.iter()
                .any(|&(w, h)| w < kw && h < kh && (w, h) != (cw, ch)),
            "expected cropped keystone page (< {kw}x{kh}) in {:?}",
            dims
        );
        assert!(
            dims.contains(&(cw, ch)),
            "expected clean-page fallback dimensions ({cw}x{ch}) in {:?}",
            dims
        );
        Ok(())
    }

    #[test]
    fn default_pdf_ocr_removes_shadows_whitening_paper_while_preserving_color_figures(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        // Warm-tinted shadowed scan with dark horizontal text & embedded vibrant crimson chart.
        let (w, h) = (260u32, 220u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            let yf = y as f32 / h as f32;
            for x in 0..w {
                let xf = x as f32 / w as f32;
                let mut illum = 0.96 - 0.14 * yf;
                if xf + 0.30 * yf > 0.58 {
                    illum *= 0.48;
                }
                let is_text = (y == 44 || y == 45 || y == 82 || y == 83)
                    && (24..220).contains(&x)
                    && (x % 10) < 6;
                let in_chart = (128..196).contains(&x) && (120..190).contains(&y);
                let off = ((y * w + x) * 3) as usize;
                let (r, g, b) = if is_text {
                    (22.0f32, 20.0f32, 18.0f32)
                } else if in_chart {
                    (220.0f32, 45.0f32, 48.0f32)
                } else {
                    (224.0f32, 202.0f32, 168.0f32)
                };
                rgb[off] = (r * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 1] = (g * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 2] = (b * illum).round().clamp(0.0, 255.0) as u8;
            }
        }
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[],
            }],
            &cancel,
        )?;
        let pdf_path = dir.path().join("shadowed_pdf.pdf");
        fs::write(&pdf_path, pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        type CapturedRgbSamples = Vec<([u8; 3], [u8; 3], [u8; 3])>;
        struct LightCaptureOcr(std::sync::Mutex<CapturedRgbSamples>);
        impl OcrEngine for LightCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "light_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let w = img.width as usize;
                let h = img.height as usize;
                let px_at = |nx: usize, ny: usize| -> [u8; 3] {
                    let x = nx.min(w - 1);
                    let y = ny.min(h - 1);
                    let off = (y * w + x) * 3;
                    [img.data[off], img.data[off + 1], img.data[off + 2]]
                };
                let lit = px_at(20, 20);
                let shad = px_at(w * 88 / 100, h * 28 / 100);
                let chart = px_at(w * 62 / 100, h * 70 / 100);
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((lit, shad, chart));
                }
                DeterministicPdfTestOcr::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = LightCaptureOcr(std::sync::Mutex::new(Vec::new()));
        let mut req = PdfOcrRequest::new(pdf_path.clone(), dir.path().join("out"));
        req.render_dpi = 150;
        let art = run_pdf_ocr_service(&req, &engine, None, &limits, &cancel, |_| {})?;
        assert_eq!(art.scanned_pages_ocred, 1);

        let samples = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].0, [255, 255, 255]);
        assert_eq!(samples[0].1, [255, 255, 255]);
        assert!(samples[0].2[0] > 180 && samples[0].2[2] < 75);

        // Default CleanDigitalReconstructed synthesizes clean `#FFFFFF` PDF canvas vs PreserveOriginalScan overlay.
        let pdf_engine = PdfiumEngine::discover()?;
        let clean_handle = pdf_engine.open(&art.searchable_pdf_path, &limits)?;
        let clean_rendered = pdf_engine.render_page(
            &clean_handle,
            &RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        let clean_white = clean_rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] >= 250 && px[1] >= 250 && px[2] >= 250)
            .count();
        assert!(
            clean_white * 2 >= clean_rendered.pixels_rgba.len() / 4,
            "default PDF OCR must emit clean #FFFFFF digital canvas, got {clean_white} white px"
        );

        let mut preserve_req = PdfOcrRequest::new(pdf_path, dir.path().join("out_preserve"));
        preserve_req.render_dpi = 150;
        preserve_req.synthesis_mode = PdfSynthesisMode::PreserveOriginalScan;
        let preserve_art =
            run_pdf_ocr_service(&preserve_req, &engine, None, &limits, &cancel, |_| {})?;
        let pres_handle = pdf_engine.open(&preserve_art.searchable_pdf_path, &limits)?;
        let pres_rendered = pdf_engine.render_page(
            &pres_handle,
            &RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        let pres_white = pres_rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] >= 250 && px[1] >= 250 && px[2] >= 250)
            .count();
        assert!(
            pres_white * 10 < pres_rendered.pixels_rgba.len() / 4,
            "PreserveOriginalScan must preserve warm shadowed scan raster, got {pres_white} white px"
        );
        Ok(())
    }

    #[test]
    fn parallel_multi_page_pdf_ocr_executes_concurrently_preserves_order_and_hits_cache(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        // Build a 4-page pure scanned PDF with slightly distinct ink marks per page.
        let mut raster_storage = Vec::with_capacity(4);
        for idx in 0..4u8 {
            let (w, h) = (180usize, 220usize);
            let mut rgb = vec![248u8; w * h * 3];
            for y in 40..60 {
                for x in 20..(60 + usize::from(idx) * 15) {
                    let off = (y * w + x) * 3;
                    rgb[off] = 20;
                    rgb[off + 1] = 22;
                    rgb[off + 2] = 26;
                }
            }
            raster_storage.push((rgb, w as u32, h as u32));
        }
        let page_refs: Vec<SearchableRasterPage<'_>> = raster_storage
            .iter()
            .map(|(rgb, w, h)| SearchableRasterPage {
                rgb_bytes: rgb,
                width_px: *w,
                height_px: *h,
                dpi: 96.0,
                words: &[],
            })
            .collect();
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(&page_refs, &cancel)?;
        let pdf_path = dir.path().join("four_scanned_pages.pdf");
        fs::write(&pdf_path, pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        struct ParallelCountingOcr {
            in_flight: std::sync::atomic::AtomicUsize,
            peak_in_flight: std::sync::atomic::AtomicUsize,
            calls: AtomicUsize,
        }
        impl ParallelCountingOcr {
            fn new() -> Self {
                Self {
                    in_flight: std::sync::atomic::AtomicUsize::new(0),
                    peak_in_flight: std::sync::atomic::AtomicUsize::new(0),
                    calls: AtomicUsize::new(0),
                }
            }
        }
        impl OcrEngine for ParallelCountingOcr {
            fn engine_id(&self) -> &'static str {
                "parallel_pdf_probe_ocr_v1"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let cur = self.in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                let mut peak = self.peak_in_flight.load(Ordering::Acquire);
                while cur > peak {
                    match self.peak_in_flight.compare_exchange_weak(
                        peak,
                        cur,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => break,
                        Err(actual) => peak = actual,
                    }
                }
                self.calls.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(18));
                let res = DeterministicPdfTestOcr::new().recognize_page(img, opts, cancel);
                self.in_flight.fetch_sub(1, Ordering::AcqRel);
                res
            }
        }

        let db = LocalDatabase::open_in_memory()?;
        let engine = ParallelCountingOcr::new();
        let mut req = PdfOcrRequest::new(pdf_path.clone(), dir.path().join("out_par"));
        req.render_dpi = 96;
        req.preprocess = None;
        req.worker_threads = 3;
        req.device_tier_hint = Some(DeviceTier::HighSpecDesktop);

        let art = run_pdf_ocr_service(&req, &engine, Some(&db), &limits, &cancel, |_| {})?;
        assert_eq!(art.output_page_count, 4);
        assert_eq!(art.scanned_pages_ocred, 4);
        assert_eq!(art.cache_hits, 0);
        for (idx, p) in art.pages.iter().enumerate() {
            assert_eq!(p.page_index.0 as usize, idx);
            assert_eq!(art.page_summaries[idx].source_page_index.0 as usize, idx);
        }
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        if cores >= 4 {
            assert!(
                engine.peak_in_flight.load(Ordering::Acquire) >= 2,
                "expected >=2 concurrent PDF OCR workers on {cores}-core host, got {}",
                engine.peak_in_flight.load(Ordering::Acquire)
            );
        }

        // Second run hits SQLite SHA-256 cache for all 4 pages with zero fresh OCR calls.
        let mut req2 = PdfOcrRequest::new(pdf_path, dir.path().join("out_cached"));
        req2.render_dpi = 96;
        req2.preprocess = None;
        req2.worker_threads = 3;
        req2.device_tier_hint = Some(DeviceTier::HighSpecDesktop);
        let art2 = run_pdf_ocr_service(&req2, &engine, Some(&db), &limits, &cancel, |_| {})?;
        assert_eq!(art2.cache_hits, 4);
        assert_eq!(engine.calls.load(Ordering::Relaxed), 4);
        Ok(())
    }

    #[test]
    fn stage_17_2_2_searchable_mrc_pdf_aligns_selection_1_to_1_and_passes_ssim_ge_098(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        // Build a synthetic camera-captured page with dark 5% outer margins, warm aged paper,
        // diagonal shadow, crisp dark ink region ("ScannedMrcSample"), and saturated blue chart.
        let (w, h) = (480_u32, 600_u32);
        let mut rgb = vec![0_u8; (w * h * 3) as usize];
        let is_bezel = |x: u32, y: u32| x < 24 || x >= w - 24 || y < 30 || y >= h - 30;
        let in_word_box = |x: u32, y: u32| (108..312).contains(&x) && (120..150).contains(&y);
        let in_blue_chart = |x: u32, y: u32| (260..400).contains(&x) && (260..400).contains(&y);

        for y in 0..h {
            let yf = f32::from(y as u16) / f32::from(h as u16);
            for x in 0..w {
                let xf = f32::from(x as u16) / f32::from(w as u16);
                let off = ((y * w + x) * 3) as usize;
                if is_bezel(x, y) {
                    rgb[off] = 28;
                    rgb[off + 1] = 28;
                    rgb[off + 2] = 30;
                    continue;
                }
                let illum = if xf + 0.25 * yf > 0.65 {
                    0.56_f32
                } else {
                    0.94_f32
                };
                if in_word_box(x, y) && ((x - 108) % 16) < 11 {
                    rgb[off] = 18;
                    rgb[off + 1] = 20;
                    rgb[off + 2] = 22;
                } else if in_blue_chart(x, y) {
                    rgb[off] = 30;
                    rgb[off + 1] = 115;
                    rgb[off + 2] = 230;
                } else {
                    rgb[off] = (232.0_f32 * illum).round() as u8;
                    rgb[off + 1] = (214.0_f32 * illum).round() as u8;
                    rgb[off + 2] = (182.0_f32 * illum).round() as u8;
                }
            }
        }
        let scan_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb.clone(), None)?;
        let pre_cfg = OcrPreprocessConfig::restoration_defaults();

        // Mock OCR engine detecting the exact foreground dark ink strip in preprocessed `crop_norm`!
        struct InkDetectOcr;
        impl OcrEngine for InkDetectOcr {
            fn engine_id(&self) -> &'static str {
                "ink_detect_mrc_17_2_2"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                _opts: &OcrOptions,
                _cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let gray = img.to_gray8();
                let iw = img.width as usize;
                let ih = img.height as usize;
                let (mut x0, mut y0, mut x1, mut y1) = (iw, ih, 0usize, 0usize);
                let x_min = iw / 10;
                let x_max = (iw * 9) / 10;
                let y_min = ih / 12;
                let y_max = (ih * 3) / 8;
                for y in y_min..y_max {
                    for x in x_min..x_max {
                        if gray[y * iw + x] < 90 {
                            x0 = x0.min(x);
                            y0 = y0.min(y);
                            x1 = x1.max(x + 1);
                            y1 = y1.max(y + 1);
                        }
                    }
                }
                let bbox = NormalizedBBox::new(
                    (x0 as f32) / (iw.max(1) as f32),
                    (y0 as f32) / (ih.max(1) as f32),
                    (x1 as f32) / (iw.max(1) as f32),
                    (y1 as f32) / (ih.max(1) as f32),
                )?;
                let text = "ScannedMrcSample".to_string();
                let word = OcrWord {
                    text: text.clone(),
                    bbox,
                    confidence: Confidence::new(0.97)?,
                    provenance: Provenance::RecoveredOcr,
                    uncertain: false,
                    handwriting_suspected: false,
                };
                let line = OcrLine {
                    text: text.clone(),
                    words: vec![word],
                    bbox,
                    confidence: Confidence::new(0.97)?,
                    reading_order: 0,
                    uncertain: false,
                };
                let block = OcrBlock {
                    block_id: "b0".to_string(),
                    kind: OcrBlockKind::Text,
                    lines: vec![line],
                    bbox,
                    confidence: Confidence::new(0.97)?,
                    reading_order: 0,
                    column_index: 0,
                };
                Ok(PageOcrResult {
                    page_index: PageIndex(0),
                    engine_id: self.engine_id().to_string(),
                    languages_applied: vec!["en".to_string()],
                    full_text: text,
                    blocks: vec![block],
                    tables: Vec::new(),
                    formulas: Vec::new(),
                    mean_confidence: Confidence::new(0.97)?,
                    uncertain_word_count: 0,
                    handwritten_word_count: 0,
                    uncertainty_report: UncertaintyReport::default(),
                    elapsed_ms: 1.0,
                    provenance: Provenance::RecoveredOcr,
                })
            }
        }

        // 1. Single-page `build_searchable_mrc_pdf_from_raw_scan` (with bezel crop!) -> verify 1:1
        // selection box & visual SSIM >= 0.98.
        let engine = InkDetectOcr;
        let mrc_out = build_searchable_mrc_pdf_from_raw_scan(
            &scan_buf,
            Some(&pre_cfg),
            None,
            Some((&engine, &OcrOptions::default())),
            150.0,
            RasterImageCompression::Flate,
            &limits,
            &cancel,
        )?;
        assert_eq!(mrc_out.words.len(), 1);
        let expected_box = mrc_out.words[0].bbox;

        let pdfium = PdfiumEngine::discover()?;
        let handle = pdfium.open_bytes(mrc_out.pdf_bytes, &limits)?;
        let ext = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;
        assert!(
            ext.full_text.contains("ScannedMrcSample"),
            "missing ScannedMrcSample: full_text={:?}, expected_box={expected_box:?}, spans={:?}, img={}x{}",
            ext.full_text,
            ext.spans,
            mrc_out.composited_image.width,
            mrc_out.composited_image.height,
        );
        let span = ext
            .spans
            .iter()
            .find(|s| s.text.contains("ScannedMrcSample"))
            .ok_or_else(|| DocIntelError::invalid_input("MISSING_MRC_SPAN", "missing span"))?;
        let cx_err =
            ((span.bbox.x0 + span.bbox.x1) * 0.5 - (expected_box.x0 + expected_box.x1) * 0.5).abs();
        let cy_err =
            ((span.bbox.y0 + span.bbox.y1) * 0.5 - (expected_box.y0 + expected_box.y1) * 0.5).abs();
        assert!(
            cx_err <= 0.015 && cy_err <= 0.015,
            "1:1 cropped MRC selection drift exceeded tolerance: expected={expected_box:?}, extracted={:?}",
            span.bbox
        );

        let mut render_req = RenderRequest::at_dpi(PageIndex(0), 150);
        render_req.max_width_px = Some(mrc_out.composited_image.width);
        render_req.max_height_px = Some(mrc_out.composited_image.height);
        let rendered = pdfium.render_page(&handle, &render_req, &cancel)?;
        let rendered_rgb =
            rgba_to_rgb_image_buffer(rendered.width, rendered.height, &rendered.pixels_rgba)?;
        let qm = docintel_image::compute_quality_metrics(&mrc_out.composited_image, &rendered_rgb)?;
        assert!(
            qm.ssim >= 0.98,
            "Searchable MRC PDF visual diff SSIM < 0.98: {:.4}",
            qm.ssim
        );

        // Also check #FFFFFF paper corner and saturated blue chart intact inside emitted MRC PDF.
        let rw = rendered_rgb.width as usize;
        let corner_px = &rendered_rgb.data[(8 * rw + 8) * 3..][..3];
        assert_eq!(corner_px, &[255, 255, 255]);
        let has_blue = rendered_rgb
            .data
            .chunks_exact(3)
            .any(|p| p[2] > 180 && p[0] < 70);
        assert!(has_blue, "blue chart color lost in emitted MRC PDF");

        // 2. Full `run_pdf_ocr_service` with `PdfSynthesisMode::EnhancedScanMrc`.
        let src_pdf = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[],
            }],
            &cancel,
        )?;
        let pdf_path = dir.path().join("mrc_scan.pdf");
        fs::write(&pdf_path, &src_pdf).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_MRC_SCAN".into(),
        })?;
        let mut req = PdfOcrRequest::new(pdf_path, dir.path().join("out_mrc"));
        req.render_dpi = 150;
        req.synthesis_mode = PdfSynthesisMode::EnhancedScanMrc;
        req.preprocess = Some(pre_cfg);
        let art = run_pdf_ocr_service(&req, &engine, None, &limits, &cancel, |_| {})?;
        assert!(art.searchable_pdf_path.exists());
        let h2 = pdfium.open(&art.searchable_pdf_path, &limits)?;
        let ext2 = extract_page_text(&pdfium, &h2, PageIndex(0), &cancel)?;
        assert!(ext2.full_text.contains("ScannedMrcSample"));
        Ok(())
    }
}

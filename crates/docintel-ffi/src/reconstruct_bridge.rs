//! Offline bridge orchestrating `docintel-pdf` / `docintel-ocr` -> `docintel-reconstruct`
//! (IR construction, layout solver, DOCX/PDF/Markdown emitters, and SSIM/CER/provenance diff)
//! with RAII temporary blob staging (`v2-4.1.1`, `REQ-REC-001`..`REQ-REC-007`).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::Instant;

use docintel_core::ai::{InferenceRuntime, OrtRuntime, OrtSessionOptions};
use docintel_core::image::{
    apply_document_white_balance, correct_uneven_illumination, crop_image_to_bounds,
    dewarp_book_spine, encode_image_bytes, preprocess_dual_stream, restore_diagram_figure,
    rotate_image_coarse, rotate_image_subpixel, BookDewarpConfig, CoarseOrientation,
    DiagramRestorationConfig, ImageBuffer, ImageFormatKind, OcrPreprocessConfig,
    ShadowRemovalConfig, WhiteBalanceConfig,
};
use docintel_core::ocr::{
    build_class_map_from_labels, build_ocr_pipeline_diagnostics, remap_page_result_to_post_deskew,
    remap_page_result_to_source, DetectedLayoutRegion, DiagnosticOverlayBox, LayoutDetectorConfig,
    OcrEngine, OcrOptions, OcrPipelineDiagnostics, OnnxLayoutDetector, PageOcrResult,
};
use docintel_core::pdf::{
    extract_page_images, extract_page_text, read_pdf_file_bounded, ExtractedImageObject, PdfEngine,
};
use docintel_core::reconstruct::{
    detect_and_crop_page_diagrams_aligned, emit_reconstructed_docx, emit_reconstructed_html,
    emit_reconstructed_pdf, estimate_document_typography_with_rasters,
    export_diff_report_json_pretty, extract_block_plain_text, extract_document_table_sheets,
    is_figure_caption_text, is_full_page_scan_bbox, normalize_document_tables,
    preserve_pdf_images_to_blobs, reconstruct_semantic_text,
    reconstruct_semantic_text_with_bold_signals, recover_page_span_bold_weights,
    solve_document_layout, validate_docx_archive, validate_original_vs_reconstructed,
    DiffValidationConfig, DiffValidationInputs, DocumentIrBuilder, DocxEmitConfig, HtmlEmitConfig,
    IrBuildConfig, OflFallbackCatalog, PageIrSource, PageLayoutConfig, PdfEmitConfig,
    PreserveMediaConfig, ReconstructTextConfig, ReconstructionDiffReport,
};
use docintel_core::storage::{BlobStore, TempWorkspaceManager};
use docintel_models::{discover_installed_layout_model_spec, LocalModelCatalog};
use docintel_types::ir::{BlockKind, DocumentIr, DocumentMetadata, PageIr};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, DocumentId, NormalizedBBox,
    PageGeometryTransform, PageIndex, ReconstructionStrategy, ResourceLimits,
};

use crate::api::open_or_reuse_pdf_for_path;
use crate::ocr_bridge::{
    build_local_ocr_engine, decode_image_page_for_ocr, get_cached_page_artifacts,
    path_looks_like_pdf, put_cached_page_artifacts, render_pdf_page_for_ocr, CachedOcrArtifacts,
};

fn build_post_deskew_pre_crop_diagram_source(
    source_img: &ImageBuffer,
    transform: &PageGeometryTransform,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    let coarse = match transform.coarse_rotation_deg {
        90 => CoarseOrientation::Deg90Cw,
        180 => CoarseOrientation::Deg180,
        270 => CoarseOrientation::Deg270Cw,
        _ => CoarseOrientation::Deg0,
    };
    let mut aligned = if coarse == CoarseOrientation::Deg0 {
        source_img.clone()
    } else {
        rotate_image_coarse(source_img, coarse)?
    };
    if transform.deskew_angle_deg.is_finite() && transform.deskew_angle_deg.abs() >= 1e-6 {
        aligned = rotate_image_subpixel(&aligned, -transform.deskew_angle_deg, limits, cancel)?;
    }
    let flat = correct_uneven_illumination(
        &aligned,
        &ShadowRemovalConfig {
            target_paper_luma: 250,
            ..ShadowRemovalConfig::default()
        },
        cancel,
    )
    .map(|r| r.image)
    .unwrap_or(aligned);
    let wb = apply_document_white_balance(
        &flat,
        &WhiteBalanceConfig {
            target_paper_luma: 250,
            ..WhiteBalanceConfig::default()
        },
        cancel,
    )
    .map(|(wb, _, _)| wb)
    .unwrap_or(flat);
    Ok(
        dewarp_book_spine(&wb, &BookDewarpConfig::default(), limits, cancel)
            .map(|d| d.image)
            .unwrap_or(wb),
    )
}

/// Options controlling offline reconstruction and diff validation.
#[derive(Debug, Clone)]
pub(crate) struct ReconstructRunConfig {
    pub(crate) include_provenance_comments: bool,
    pub(crate) embed_figures: bool,
    pub(crate) embed_ofl_fonts: bool,
    pub(crate) draw_table_rules: bool,
    pub(crate) emit_outlines: bool,
    pub(crate) uncertainty_threshold: f32,
    pub(crate) render_dpi: u16,
    pub(crate) strategy: ReconstructionStrategy,
}

impl Default for ReconstructRunConfig {
    fn default() -> Self {
        Self {
            include_provenance_comments: true,
            embed_figures: true,
            embed_ofl_fonts: true,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.75,
            render_dpi: 150,
            strategy: ReconstructionStrategy::BalancedReconstruction,
        }
    }
}

/// Complete artifacts and quantitative diff metrics generated by offline reconstruction.
pub(crate) struct ExecutedReconstruction {
    pub(crate) markdown_text: String,
    pub(crate) html_text: String,
    pub(crate) docx_bytes: Vec<u8>,
    pub(crate) docx_body_elements: u32,
    pub(crate) docx_embedded_media: u32,
    pub(crate) docx_comments: u32,
    pub(crate) table_count: u32,
    pub(crate) normalized_ir: DocumentIr,
    pub(crate) pdf_bytes: Vec<u8>,
    pub(crate) pdf_page_count: u32,
    pub(crate) pdf_embedded_fonts: u32,
    pub(crate) pdf_outlines_count: u32,
    pub(crate) diff_report: ReconstructionDiffReport,
    pub(crate) json_diff_report: String,
    pub(crate) elapsed_ms: f64,
}

pub(crate) fn try_build_optional_ocr_engine(
    models_dir: Option<&str>,
    languages: &[String],
    tier: DeviceTier,
) -> Option<Box<dyn OcrEngine>> {
    let dir = models_dir?.trim();
    if dir.is_empty() {
        return None;
    }
    build_local_ocr_engine(dir, languages, tier).ok()
}

/// Runs optional offline `PP-DocLayout` / `DocLayout-YOLO` ONNX layout inference over Stream A
/// page images when an installed `LayoutOrTable` bundle exists in `models_dir`, falling back
/// transparently to empty hints in air-gapped setups (`12.1.1`).
pub(crate) fn try_detect_layout_hints_for_pages(
    models_dir: Option<&str>,
    page_sources: &[(PageIndex, ImageBuffer)],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> HashMap<PageIndex, Vec<DetectedLayoutRegion>> {
    let mut hints_by_page = HashMap::new();
    let Some(dir) = models_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return hints_by_page;
    };
    if page_sources.is_empty() {
        return hints_by_page;
    }
    let Ok(catalog) = LocalModelCatalog::open(Path::new(dir)) else {
        return hints_by_page;
    };
    let Some(spec) = discover_installed_layout_model_spec(&catalog) else {
        return hints_by_page;
    };
    let Some(ort_path) = OrtRuntime::locate_library(None) else {
        return hints_by_page;
    };
    let Ok(runtime) = OrtRuntime::from_library_path(&ort_path, OrtSessionOptions::default()) else {
        return hints_by_page;
    };
    let rt_arc: std::sync::Arc<dyn InferenceRuntime> = std::sync::Arc::new(runtime);
    let cfg = LayoutDetectorConfig {
        input_width: spec.input_width,
        input_height: spec.input_height,
        ..LayoutDetectorConfig::default()
    };
    let Ok(mut detector) =
        OnnxLayoutDetector::from_file(rt_arc, &spec.onnx_path, spec.input_name, cfg, *limits)
    else {
        return hints_by_page;
    };
    if !spec.class_labels.is_empty() {
        detector = detector.with_class_map(build_class_map_from_labels(&spec.class_labels));
    }
    for (pidx, img) in page_sources {
        if let Ok(dets) = detector.detect_layout(img, cancel) {
            if !dets.is_empty() {
                hints_by_page.insert(*pidx, dets);
            }
        }
    }
    hints_by_page
}

/// Formats semantic reconstructed [`DocumentIr`] blocks as structured GitHub-Flavored Markdown.
pub(crate) fn format_semantic_ir_to_markdown(doc: &DocumentIr) -> String {
    let mut out = String::new();
    if let Some(ref title) = doc.metadata.title {
        let trimmed = title.trim();
        if !trimmed.is_empty() {
            let _ = writeln!(out, "# {trimmed}\n");
        }
    }

    for (p_idx, page) in doc.pages.iter().enumerate() {
        if doc.pages.len() > 1 {
            let _ = writeln!(out, "## Page {}\n", p_idx + 1);
        }
        for block in &page.blocks {
            match &block.kind {
                BlockKind::Heading { level, .. } => {
                    let txt = extract_block_plain_text(&block.kind);
                    if !txt.is_empty() {
                        let hashes = "#".repeat((*level).clamp(1, 6) as usize);
                        let _ = writeln!(out, "{hashes} {txt}\n");
                    }
                }
                BlockKind::Paragraph { .. } | BlockKind::HeaderFooter { .. } => {
                    let txt = extract_block_plain_text(&block.kind);
                    if !txt.is_empty() {
                        let _ = writeln!(out, "{txt}\n");
                    }
                }
                BlockKind::ListItem { ordered, .. } => {
                    let txt = extract_block_plain_text(&block.kind);
                    if !txt.is_empty() {
                        let bullet = if *ordered { "1." } else { "-" };
                        let _ = writeln!(out, "{bullet} {txt}");
                    }
                }
                BlockKind::Table {
                    rows, cols, cells, ..
                } => {
                    let n_rows = (*rows).max(1) as usize;
                    let n_cols = (*cols).max(1) as usize;
                    let mut grid = vec![vec![String::new(); n_cols]; n_rows];
                    for cell in cells {
                        let r = cell.row as usize;
                        let c = cell.col as usize;
                        if r < n_rows && c < n_cols {
                            let joined: Vec<&str> = cell
                                .spans
                                .iter()
                                .map(|s| s.text.trim())
                                .filter(|s| !s.is_empty())
                                .collect();
                            grid[r][c] = joined
                                .join(" ")
                                .replace(['\r', '\n'], " ")
                                .replace('|', "\\|");
                        }
                    }
                    for (r_idx, row) in grid.iter().enumerate() {
                        let _ = writeln!(out, "| {} |", row.join(" | "));
                        if r_idx == 0 {
                            let sep = vec!["---"; n_cols].join(" | ");
                            let _ = writeln!(out, "| {sep} |");
                        }
                    }
                    out.push('\n');
                }
                BlockKind::Formula { latex, .. } => {
                    let trimmed = latex.trim();
                    if !trimmed.is_empty() {
                        let _ = writeln!(out, "$$\n{trimmed}\n$$\n");
                    }
                }
                BlockKind::Figure { blob_ref } => {
                    let _ = writeln!(out, "![Figure ({blob_ref})]()\n");
                }
            }
        }
    }

    if out.trim().is_empty() {
        out.push_str("_No extractable text or structural blocks detected._\n");
    }
    out
}

/// Executes end-to-end offline reconstruction and diff validation for `src_path` (PDF or raster scan).
pub(crate) fn run_reconstruction_pipeline(
    src_path: &Path,
    models_dir: Option<&str>,
    page_indices: Option<&[u32]>,
    languages: &[String],
    tier: DeviceTier,
    run_cfg: &ReconstructRunConfig,
    cancel: &CancelToken,
) -> DocIntelResult<ExecutedReconstruction> {
    let start = Instant::now();
    cancel.check("reconstruct_start")?;
    let limits = ResourceLimits::for_tier(tier);
    let unc_thresh = if run_cfg.uncertainty_threshold.is_finite() {
        run_cfg.uncertainty_threshold.clamp(0.0, 1.0)
    } else {
        0.75
    };
    let render_dpi = run_cfg.render_dpi.clamp(72, 300);

    let temp_mgr =
        TempWorkspaceManager::new(std::env::temp_dir().join("docintel_reconstruct_tmp"))?;
    let temp_dir = temp_mgr.create_workspace("reconstruct")?;
    let store = BlobStore::open(temp_dir.path().join("blobs"))?;
    let mut ocr_engine: Option<Box<dyn OcrEngine>> = None;
    let ocr_opts = OcrOptions {
        languages: if languages.is_empty() {
            vec!["en".to_string()]
        } else {
            languages.to_vec()
        },
        ..OcrOptions::default()
    };

    let pdf_mode = path_looks_like_pdf(src_path)?;
    let doc_id_str = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("reconstruct-doc")
        .to_string();

    let mut orig_pdf_bytes: Option<Vec<u8>> = None;
    let mut orig_page_images: Vec<(PageIndex, ImageBuffer)> = Vec::new();
    let mut extracted_page_images: Vec<(PageIndex, Vec<ExtractedImageObject>)> = Vec::new();
    let mut page_diagram_sources: Vec<(PageIndex, ImageBuffer, Option<PageGeometryTransform>)> =
        Vec::new();
    let mut page_ocr_quality: HashMap<PageIndex, (f32, u32)> = HashMap::new();
    let raw_ir: DocumentIr;

    if pdf_mode {
        let (engine, handle) = open_or_reuse_pdf_for_path(src_path, &limits)?;
        let total_pages = u32::try_from(handle.page_sizes_pt().len()).unwrap_or(0);
        if total_pages == 0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_DOCUMENT",
                "PDF document has zero pages",
            ));
        }
        let target_pages: Vec<u32> = match page_indices {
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

        // Read bounded original PDF bytes for visual SSIM/PSNR comparison in diff validator.
        if target_pages.len() == total_pages as usize {
            if let Ok(bytes) = read_pdf_file_bounded(src_path, &limits) {
                orig_pdf_bytes = Some(bytes);
            }
        }

        let pdf_meta = engine.extract_metadata(&handle)?;
        let mut builder = DocumentIrBuilder::new(
            DocumentId(doc_id_str.clone()),
            DocumentMetadata {
                title: pdf_meta.title.or_else(|| Some(doc_id_str.clone())),
                author: pdf_meta.author,
                language: ocr_opts.languages.first().cloned(),
            },
            IrBuildConfig {
                uncertainty_threshold: unc_thresh,
                ..IrBuildConfig::default()
            },
            limits,
        )?;

        for (out_page_ord, &src_pidx) in target_pages.iter().enumerate() {
            cancel.check("reconstruct_pdf_page")?;
            let page_idx = PageIndex(u32::try_from(out_page_ord).unwrap_or(u32::MAX));
            let size_pt = handle.page_sizes_pt().get(src_pidx as usize).copied();
            let w_pt = size_pt.map_or(595.0, |s| s.width_pt);
            let h_pt = size_pt.map_or(842.0, |s| s.height_pt);

            let text_page = extract_page_text(&engine, &handle, PageIndex(src_pidx), cancel)?;
            let needs_ocr = text_page.spans.is_empty();

            // Render the page bitmap BEFORE `extract_page_images` (and reuse it for
            // `orig_page_images` when needed) so OCR / diagram crops always read an
            // unmutated page render.
            let pre_rendered_buf = if needs_ocr || orig_pdf_bytes.is_none() {
                render_pdf_page_for_ocr(
                    &engine,
                    &handle,
                    src_pidx,
                    u32::from(render_dpi),
                    &limits,
                    cancel,
                )
                .ok()
                .map(|(buf, _, _)| buf)
            } else {
                None
            };

            let imgs = extract_page_images(&engine, &handle, PageIndex(src_pidx), cancel)?;
            let embedded_imgs: Vec<ExtractedImageObject> = imgs
                .iter()
                .filter(|img| !is_full_page_scan_bbox(&img.bbox))
                .cloned()
                .collect();
            if !embedded_imgs.is_empty() {
                extracted_page_images.push((page_idx, embedded_imgs));
            }

            if orig_pdf_bytes.is_none() {
                if let Some(rendered) = pre_rendered_buf.as_ref() {
                    orig_page_images.push((page_idx, rendered.clone()));
                }
            }

            if needs_ocr {
                let buf = match pre_rendered_buf {
                    Some(b) => b,
                    None => {
                        render_pdf_page_for_ocr(
                            &engine,
                            &handle,
                            src_pidx,
                            u32::from(render_dpi),
                            &limits,
                            cancel,
                        )?
                        .0
                    }
                };
                let (resolved_ocr, diag_transform, cached_stream_a) = if let Some(cached) =
                    get_cached_page_artifacts(src_path, src_pidx, &ocr_opts.languages)
                {
                    (
                        Some(cached.post_deskew_ocr),
                        cached.geometry_transform,
                        None,
                    )
                } else {
                    if ocr_engine.is_none() {
                        ocr_engine = try_build_optional_ocr_engine(models_dir, languages, tier);
                    }
                    if let Some(ref ocr) = ocr_engine {
                        let dual = preprocess_dual_stream(
                            &buf,
                            &OcrPreprocessConfig::restoration_defaults(),
                            &limits,
                            cancel,
                        )?;
                        let (raw_ocr, raw_regions) =
                            ocr.recognize_page_with_regions(&dual.stream_b_ocr, &ocr_opts, cancel)?;
                        // Drop Stream B immediately after OCR inference (`10.2.1`).
                        drop(dual.stream_b_ocr);
                        let mut post_deskew_res = raw_ocr.clone();
                        remap_page_result_to_post_deskew(
                            &mut post_deskew_res,
                            &dual.geometry_transform,
                        )?;
                        post_deskew_res.page_index = PageIndex(src_pidx);
                        let mut source_res = raw_ocr;
                        remap_page_result_to_source(&mut source_res, &dual.geometry_transform)?;
                        source_res.page_index = PageIndex(src_pidx);
                        let diag = build_ocr_pipeline_diagnostics(
                            &post_deskew_res,
                            &raw_regions,
                            Some(&dual.geometry_transform.crop_to_post_deskew_norm),
                            Some(&dual.geometry_transform),
                            &dual.stages_executed,
                            "post_deskew_pre_crop_norm",
                            None,
                        );
                        let gt = dual.geometry_transform;
                        put_cached_page_artifacts(
                            src_path,
                            src_pidx,
                            &ocr_opts.languages,
                            CachedOcrArtifacts {
                                source_ocr: source_res,
                                post_deskew_ocr: post_deskew_res.clone(),
                                geometry_transform: gt.clone(),
                                diagnostics: diag,
                            },
                        );
                        (
                            Some(post_deskew_res),
                            gt.clone(),
                            Some((dual.stream_a_visual, Some(gt))),
                        )
                    } else {
                        (
                            None,
                            PageGeometryTransform::identity(buf.width, buf.height),
                            None,
                        )
                    }
                };
                // Crop diagrams in exact top-left `[0..1]` pixel coordinates on the aligned Stream A
                // visual buffer (`15.1.2`), projecting `DocumentIr` back via `geometry_transform`
                // whenever `stream_a_visual` was border-cropped.
                let (diag_src, diag_gt) = match cached_stream_a {
                    Some((stream_a, gt_opt)) => {
                        drop(buf);
                        (stream_a, gt_opt)
                    }
                    None => (
                        build_post_deskew_pre_crop_diagram_source(
                            &buf,
                            &diag_transform,
                            &limits,
                            cancel,
                        )?,
                        None,
                    ),
                };
                page_diagram_sources.push((page_idx, diag_src, diag_gt));
                if let Some(mut ocr_res) = resolved_ocr {
                    let (out_w_pt, out_h_pt) = match diag_transform.coarse_rotation_deg {
                        90 | 270 => (h_pt, w_pt),
                        _ => (w_pt, h_pt),
                    };
                    page_ocr_quality.insert(
                        page_idx,
                        (
                            ocr_res.mean_confidence.value(),
                            ocr_res.uncertainty_report.abstained_line_count,
                        ),
                    );
                    ocr_res.page_index = page_idx;
                    deduplicate_double_scanned_lines_in_ocr_result(&mut ocr_res);
                    builder.add_page(PageIrSource::HybridPdfAndOcr {
                        page_index: page_idx,
                        width_pt: out_w_pt,
                        height_pt: out_h_pt,
                        rotation_deg: 0,
                        native_text: text_page,
                        images: imgs,
                        figure_blob_refs: HashMap::new(),
                        ocr: ocr_res,
                    })?;
                    continue;
                }
            }

            builder.add_page(PageIrSource::NativePdf {
                page_index: page_idx,
                width_pt: w_pt,
                height_pt: h_pt,
                rotation_deg: 0,
                text: text_page,
                images: imgs,
                figure_blob_refs: HashMap::new(),
            })?;
        }

        raw_ir = builder.build(cancel)?;
    } else {
        let (img, w_pt, h_pt) = decode_image_page_for_ocr(src_path, &limits, cancel)?;
        let (resolved_single, diag_transform, cached_stream_a) = if let Some(cached_single) =
            get_cached_page_artifacts(src_path, 0, &ocr_opts.languages)
        {
            (
                Some(cached_single.post_deskew_ocr),
                cached_single.geometry_transform,
                None,
            )
        } else {
            let dual = preprocess_dual_stream(
                &img,
                &OcrPreprocessConfig::restoration_defaults(),
                &limits,
                cancel,
            )?;
            if ocr_engine.is_none() {
                ocr_engine = try_build_optional_ocr_engine(models_dir, languages, tier);
            }
            if let Some(ref ocr) = ocr_engine {
                let (raw_ocr, raw_regions) =
                    ocr.recognize_page_with_regions(&dual.stream_b_ocr, &ocr_opts, cancel)?;
                drop(dual.stream_b_ocr);
                let mut post_deskew_res = raw_ocr.clone();
                remap_page_result_to_post_deskew(&mut post_deskew_res, &dual.geometry_transform)?;
                post_deskew_res.page_index = PageIndex(0);
                let mut source_res = raw_ocr;
                remap_page_result_to_source(&mut source_res, &dual.geometry_transform)?;
                source_res.page_index = PageIndex(0);
                let diag = build_ocr_pipeline_diagnostics(
                    &post_deskew_res,
                    &raw_regions,
                    Some(&dual.geometry_transform.crop_to_post_deskew_norm),
                    Some(&dual.geometry_transform),
                    &dual.stages_executed,
                    "post_deskew_pre_crop_norm",
                    None,
                );
                let gt = dual.geometry_transform;
                put_cached_page_artifacts(
                    src_path,
                    0,
                    &ocr_opts.languages,
                    CachedOcrArtifacts {
                        source_ocr: source_res,
                        post_deskew_ocr: post_deskew_res.clone(),
                        geometry_transform: gt.clone(),
                        diagnostics: diag,
                    },
                );
                (
                    Some(post_deskew_res),
                    gt.clone(),
                    Some((dual.stream_a_visual, Some(gt))),
                )
            } else {
                drop(dual.stream_b_ocr);
                let gt = dual.geometry_transform;
                (None, gt.clone(), Some((dual.stream_a_visual, Some(gt))))
            }
        };
        let (diag_src, diag_gt) = match cached_stream_a {
            Some((stream_a, gt_opt)) => (stream_a, gt_opt),
            None => (
                build_post_deskew_pre_crop_diagram_source(&img, &diag_transform, &limits, cancel)?,
                None,
            ),
        };
        page_diagram_sources.push((PageIndex(0), diag_src.clone(), diag_gt));
        orig_page_images.push((PageIndex(0), diag_src));
        let (out_w_pt, out_h_pt) = match diag_transform.coarse_rotation_deg {
            90 | 270 => (h_pt, w_pt),
            _ => (w_pt, h_pt),
        };
        if let Some(mut ocr_res) = resolved_single {
            ocr_res.page_index = PageIndex(0);
            deduplicate_double_scanned_lines_in_ocr_result(&mut ocr_res);
            let mut builder = DocumentIrBuilder::new(
                DocumentId(doc_id_str.clone()),
                DocumentMetadata {
                    title: Some(doc_id_str.clone()),
                    author: None,
                    language: ocr_opts.languages.first().cloned(),
                },
                IrBuildConfig {
                    uncertainty_threshold: unc_thresh,
                    ..IrBuildConfig::default()
                },
                limits,
            )?;
            builder.add_page(PageIrSource::OcrScan {
                page_index: PageIndex(0),
                width_pt: out_w_pt as f32,
                height_pt: out_h_pt as f32,
                rotation_deg: 0,
                ocr: ocr_res,
            })?;
            raw_ir = builder.build(cancel)?;
        } else {
            raw_ir = DocumentIr {
                schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
                doc_id: DocumentId(doc_id_str.clone()),
                metadata: DocumentMetadata {
                    title: Some(doc_id_str.clone()),
                    author: None,
                    language: ocr_opts.languages.first().cloned(),
                },
                pages: vec![PageIr {
                    index: PageIndex(0),
                    width_pt: out_w_pt as f32,
                    height_pt: out_h_pt as f32,
                    rotation_deg: 0,
                    blocks: Vec::new(),
                }],
            };
        }
    }

    // Recover span-level bold weights (`> 1.25x` page median ink density) from aligned
    // post-deskew page rasters so headings (`"Discriminative"`) and bullet lead-ins
    // (`"Logistic regression:"`, `"Neural networks:"`) preserve true inline bold styling (`16.2.1`).
    let aligned_bold_rasters: Vec<(PageIndex, &ImageBuffer)> = page_diagram_sources
        .iter()
        .filter(|(_, _, gt_opt)| {
            gt_opt.as_ref().is_none_or(|gt| {
                gt.cropped_width_px == gt.post_deskew_width_px
                    && gt.cropped_height_px == gt.post_deskew_height_px
            })
        })
        .map(|(pidx, img, _)| (*pidx, img))
        .collect();
    let mut raw_span_weights = Vec::new();
    for (pidx, raster) in &aligned_bold_rasters {
        if let Some(page) = raw_ir.pages.iter().find(|p| p.index == *pidx) {
            raw_span_weights.extend(recover_page_span_bold_weights(page, raster));
        }
    }

    let mut sem_doc = reconstruct_semantic_text_with_bold_signals(
        &raw_ir,
        &ReconstructTextConfig::default(),
        &raw_span_weights,
        &limits,
        cancel,
    )?
    .document;

    let media_cfg = PreserveMediaConfig::default();
    if !extracted_page_images.is_empty() && run_cfg.embed_figures {
        let _ = preserve_pdf_images_to_blobs(
            &mut sem_doc,
            &extracted_page_images,
            &store,
            &limits,
            cancel,
        )?;
    }
    if !page_diagram_sources.is_empty() && run_cfg.embed_figures {
        let hint_inputs: Vec<(PageIndex, ImageBuffer)> = page_diagram_sources
            .iter()
            .map(|(p, img, _)| (*p, img.clone()))
            .collect();
        let layout_hints_by_page =
            try_detect_layout_hints_for_pages(models_dir, &hint_inputs, &limits, cancel);
        for (diag_pidx, diag_img, diag_gt_opt) in &page_diagram_sources {
            let has_subpage_figure = sem_doc
                .pages
                .iter()
                .find(|p| p.index == *diag_pidx)
                .is_some_and(|p| {
                    p.blocks
                        .iter()
                        .any(|b| matches!(b.kind, BlockKind::Figure { .. }))
                });
            if !has_subpage_figure {
                let page_hints = layout_hints_by_page
                    .get(diag_pidx)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let _ = detect_and_crop_page_diagrams_aligned(
                    &mut sem_doc,
                    *diag_pidx,
                    diag_img,
                    &store,
                    page_hints,
                    diag_gt_opt.as_ref(),
                    &media_cfg,
                    &limits,
                    cancel,
                )?;
            }
        }
    }
    let _tables = normalize_document_tables(&mut sem_doc, &media_cfg, cancel)?;

    // Page-level Clean Digital completeness & quality gate:
    // if an OCR'd page lost >= 65% of its visible foreground ink (critical content omission)
    // or the majority of its text blocks are severely garbled/low-confidence, automatically
    // fall back that page to its clean `#FFFFFF` Enhanced Scan image so broken Clean Digital
    // output is never presented as a successful reconstruction.
    let quality_gate_warnings = apply_clean_digital_quality_gate(
        &mut sem_doc,
        &page_diagram_sources,
        &page_ocr_quality,
        run_cfg.strategy,
        &store,
        &limits,
        cancel,
    )?;

    let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
    let typo = estimate_document_typography_with_rasters(
        &sem_doc,
        &[],
        &aligned_bold_rasters,
        &catalog,
        cancel,
    )?;
    let solved = solve_document_layout(
        &sem_doc,
        Some(&typo),
        &PageLayoutConfig::default(),
        &limits,
        cancel,
    )?;

    let markdown_text = format_semantic_ir_to_markdown(&solved.document);

    let html_cfg = HtmlEmitConfig {
        embed_figures: run_cfg.embed_figures,
        ..HtmlEmitConfig::default()
    };
    let html_artifact = emit_reconstructed_html(
        &solved,
        Some(&typo),
        Some(&store),
        &html_cfg,
        &limits,
        cancel,
    )?;

    let docx_cfg = DocxEmitConfig {
        include_provenance_comments: run_cfg.include_provenance_comments,
        uncertainty_comment_threshold: unc_thresh,
        embed_figures: run_cfg.embed_figures,
        ..DocxEmitConfig::default()
    };
    let docx = emit_reconstructed_docx(
        &solved,
        Some(&typo),
        Some(&store),
        &docx_cfg,
        &limits,
        cancel,
    )?;
    let docx_val = validate_docx_archive(&docx.docx_bytes, &limits, cancel)?;
    if !docx_val.valid_zip_and_xml || !docx_val.valid_ooxml_package {
        return Err(DocIntelError::EngineFailure {
            subsystem: "reconstruct".to_string(),
            code: "DOCX_VALIDATION_FAILED".to_string(),
            detail: "generated DOCX failed strict OPC/XML archive integrity validation".to_string(),
        });
    }

    let pdf_cfg = PdfEmitConfig {
        embed_ofl_fonts: run_cfg.embed_ofl_fonts,
        emit_outlines: run_cfg.emit_outlines,
        embed_figures: run_cfg.embed_figures,
        draw_table_rules: run_cfg.draw_table_rules,
        preserve_document_metadata: true,
    };
    let pdf = emit_reconstructed_pdf(
        &solved,
        Some(&typo),
        &catalog,
        Some(&store),
        &pdf_cfg,
        &limits,
        cancel,
    )?;

    let diff_cfg = DiffValidationConfig {
        uncertainty_threshold: unc_thresh,
        visual_render_dpi: 96,
        min_text_similarity: 0.70,
        min_visual_ssim: 0.0,
    };
    let mut diff_report = validate_original_vs_reconstructed(
        &DiffValidationInputs {
            solved: &solved,
            typography: Some(&typo),
            original_pdf_bytes: orig_pdf_bytes.as_deref(),
            original_page_images: &orig_page_images,
            reconstructed_pdf_bytes: Some(&pdf.pdf_bytes),
            reconstructed_docx_bytes: Some(&docx.docx_bytes),
        },
        &diff_cfg,
        &limits,
        cancel,
    )?;
    if !quality_gate_warnings.is_empty() {
        diff_report.passed = false;
        diff_report.failure_reasons.extend(quality_gate_warnings);
    }
    let json_diff_report = export_diff_report_json_pretty(&diff_report)?;
    let table_count =
        u32::try_from(extract_document_table_sheets(&solved.document).len()).unwrap_or(u32::MAX);

    Ok(ExecutedReconstruction {
        markdown_text,
        html_text: html_artifact.html_text,
        docx_bytes: docx.docx_bytes,
        docx_body_elements: docx.body_elements_emitted,
        docx_embedded_media: docx.embedded_media_count,
        docx_comments: docx.provenance_comments_emitted,
        table_count,
        normalized_ir: solved.document,
        pdf_bytes: pdf.pdf_bytes,
        pdf_page_count: pdf.page_count,
        pdf_embedded_fonts: pdf.embedded_fonts_count,
        pdf_outlines_count: pdf.outlines_count,
        diff_report,
        json_diff_report,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}

/// Appends reconstructed sub-page `figure` and `table` overlays into `diag.visual_overlays` in
/// unified `post_deskew_pre_crop_norm` coordinates for Viewer diagnostic overlay inspection (`13.2.1`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_reconstructed_figure_and_table_overlays(
    diag: &mut OcrPipelineDiagnostics,
    page_index: u32,
    w_pt: f64,
    h_pt: f64,
    post_deskew_ocr: &PageOcrResult,
    stream_a_visual: Option<&ImageBuffer>,
    geometry_transform: &PageGeometryTransform,
    models_dir: Option<&str>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) {
    let mut builder = match DocumentIrBuilder::new(
        DocumentId("diag-overlay".to_string()),
        DocumentMetadata::default(),
        IrBuildConfig::default(),
        *limits,
    ) {
        Ok(b) => b,
        Err(_) => return,
    };
    let (out_w, out_h) = match geometry_transform.coarse_rotation_deg {
        90 | 270 => (h_pt, w_pt),
        _ => (w_pt, h_pt),
    };
    if builder
        .add_page(PageIrSource::OcrScan {
            page_index: PageIndex(page_index),
            width_pt: out_w.max(64.0) as f32,
            height_pt: out_h.max(64.0) as f32,
            rotation_deg: 0,
            ocr: post_deskew_ocr.clone(),
        })
        .is_err()
    {
        return;
    }
    let Ok(raw_ir) = builder.build(cancel) else {
        return;
    };
    let Ok(mut sem_doc) =
        reconstruct_semantic_text(&raw_ir, &ReconstructTextConfig::default(), limits, cancel)
            .map(|r| r.document)
    else {
        return;
    };

    let media_cfg = PreserveMediaConfig::default();
    let _ = normalize_document_tables(&mut sem_doc, &media_cfg, cancel);

    if let Some(stream_a) = stream_a_visual {
        if let Ok(temp_mgr) =
            TempWorkspaceManager::new(std::env::temp_dir().join("docintel_diag_tmp"))
        {
            if let Ok(temp_dir) = temp_mgr.create_workspace("diag") {
                let blob_dir = temp_dir.path().join("blobs");
                if let Ok(store) = BlobStore::open(&blob_dir) {
                    let sources = vec![(PageIndex(page_index), stream_a.clone())];
                    let hints_map =
                        try_detect_layout_hints_for_pages(models_dir, &sources, limits, cancel);
                    let hints = hints_map
                        .get(&PageIndex(page_index))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    if let Ok(cropped_figs) = detect_and_crop_page_diagrams_aligned(
                        &mut sem_doc,
                        PageIndex(page_index),
                        stream_a,
                        &store,
                        hints,
                        Some(geometry_transform),
                        &media_cfg,
                        limits,
                        cancel,
                    ) {
                        for (fig_idx, fig) in cropped_figs.iter().enumerate() {
                            if is_full_page_scan_bbox(&fig.bbox) {
                                continue;
                            }
                            diag.visual_overlays.push(DiagnosticOverlayBox {
                                label: format!("Fig {}", fig_idx + 1),
                                role: "figure".to_string(),
                                reading_order: u32::try_from(fig_idx).unwrap_or(0),
                                x0: fig.bbox.x0,
                                y0: fig.bbox.y0,
                                x1: fig.bbox.x1,
                                y1: fig.bbox.y1,
                                confidence: 0.90,
                                tag: format!("visual_asset {}x{}", fig.width_px, fig.height_px),
                            });
                        }
                    }
                }
            }
        }
    }

    if let Some(page) = sem_doc.pages.first() {
        let mut tbl_idx = 0u32;
        for blk in &page.blocks {
            if let BlockKind::Table { rows, cols, .. } = &blk.kind {
                tbl_idx = tbl_idx.saturating_add(1);
                diag.visual_overlays.push(DiagnosticOverlayBox {
                    label: format!("T{tbl_idx}"),
                    role: "table".to_string(),
                    reading_order: blk.reading_order,
                    x0: blk.bbox.x0,
                    y0: blk.bbox.y0,
                    x1: blk.bbox.x1,
                    y1: blk.bbox.y1,
                    confidence: blk.confidence.value(),
                    tag: format!("{rows}x{cols} table"),
                });
            }
        }
    }
}

/// Deduplicates vertically overlapping or duplicate double-scanned OCR lines (e.g.
/// when DBNet emits two overlapping crops for one curved line like `"Functional requirements..."`)
/// prior to `DocumentIrBuilder`, keeping whichever line has higher recognition quality (`19.1.2`).
fn deduplicate_double_scanned_lines_in_ocr_result(ocr: &mut PageOcrResult) {
    let line_tokens = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .map(|w| {
                w.chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|w| w.len() >= 3)
            .collect()
    };
    let line_quality = |text: &str, conf: f32, unc: bool| -> f32 {
        let toks: Vec<&str> = text.split_whitespace().collect();
        let clean_words = toks
            .iter()
            .filter(|t| t.chars().filter(|c| c.is_alphabetic()).count() >= 2)
            .count();
        let single_letters = toks
            .iter()
            .filter(|t| {
                let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
                letters.len() == 1 && !matches!(letters[0], 'a' | 'A' | 'I' | 'X' | 'Y' | 'P' | 'N')
            })
            .count();
        let penalty = if unc { 0.85 } else { 1.0 } - (single_letters as f32 * 0.04).min(0.45);
        conf * penalty + (clean_words as f32 * 0.02).min(0.25)
    };

    // Flatten `(block_idx, line_idx)` to catch duplicates both within one block and across blocks.
    let mut flat: Vec<(usize, usize, NormalizedBBox, String, f32)> = Vec::new();
    for (bi, blk) in ocr.blocks.iter().enumerate() {
        for (li, ln) in blk.lines.iter().enumerate() {
            flat.push((
                bi,
                li,
                ln.bbox,
                ln.text.clone(),
                line_quality(&ln.text, ln.confidence.value(), ln.uncertain),
            ));
        }
    }
    if flat.len() < 2 {
        return;
    }

    let mut drop_flags = vec![false; flat.len()];
    for i in 0..flat.len() {
        if drop_flags[i] {
            continue;
        }
        let ti = line_tokens(&flat[i].3);
        for j in (i + 1)..flat.len() {
            if drop_flags[j] {
                continue;
            }
            let bi = flat[i].2;
            let bj = flat[j].2;
            let min_h = bi.height().min(bj.height()).max(1e-4);
            let min_w = bi.width().min(bj.width()).max(1e-4);
            let y_ov = (bi.y1.min(bj.y1) - bi.y0.max(bj.y0)).max(0.0);
            let x_ov = (bi.x1.min(bj.x1) - bi.x0.max(bj.x0)).max(0.0);
            let y_ratio = y_ov / min_h;
            let x_ratio = x_ov / min_w;
            if x_ratio < 0.45 {
                continue;
            }
            let tj = line_tokens(&flat[j].3);
            let shared = if !ti.is_empty() && !tj.is_empty() {
                let min_toks = ti.len().min(tj.len()).max(1);
                let hits = ti.iter().filter(|w| tj.contains(w)).count();
                (hits * 100) / min_toks
            } else {
                0
            };
            let vertically_close = y_ratio >= 0.12
                || (flat[j].0 == flat[i].0
                    && j == i + 1
                    && (bj.y0 - bi.y1) <= min_h * 0.45
                    && shared >= 60);
            if !vertically_close {
                continue;
            }
            let is_dup = (y_ratio >= 0.35 && x_ratio >= 0.50) || (shared >= 55 && x_ratio >= 0.55);
            if is_dup {
                let keep_i = if (flat[i].4 - flat[j].4).abs() > 0.04 {
                    flat[i].4 >= flat[j].4
                } else {
                    flat[i].3.chars().count() >= flat[j].3.chars().count()
                };
                if keep_i {
                    drop_flags[j] = true;
                } else {
                    drop_flags[i] = true;
                    break;
                }
            }
        }
    }

    if !drop_flags.iter().any(|&d| d) {
        return;
    }
    let mut keep_map = vec![Vec::new(); ocr.blocks.len()];
    for (idx, &(bi, li, _, _, _)) in flat.iter().enumerate() {
        if idx < drop_flags.len() && !drop_flags[idx] {
            if keep_map[bi].len() <= li {
                keep_map[bi].resize(li + 1, true);
            }
        } else if bi < keep_map.len() {
            if keep_map[bi].len() <= li {
                keep_map[bi].resize(li + 1, false);
            }
            keep_map[bi][li] = false;
        }
    }
    for (bi, blk) in ocr.blocks.iter_mut().enumerate() {
        let flags = &keep_map[bi];
        let mut li = 0usize;
        blk.lines.retain(|_| {
            let k = flags.get(li).copied().unwrap_or(true);
            li += 1;
            k
        });
        if !blk.lines.is_empty() {
            let mut x0 = 1.0f32;
            let mut y0 = 1.0f32;
            let mut x1 = 0.0f32;
            let mut y1 = 0.0f32;
            for ln in &blk.lines {
                x0 = x0.min(ln.bbox.x0);
                y0 = y0.min(ln.bbox.y0);
                x1 = x1.max(ln.bbox.x1);
                y1 = y1.max(ln.bbox.y1);
            }
            if let Ok(nb) = NormalizedBBox::new(x0, y0, x1, y1) {
                blk.bbox = nb;
            }
        }
    }
    ocr.blocks.retain(|b| !b.lines.is_empty());
    ocr.full_text = ocr
        .blocks
        .iter()
        .flat_map(|b| b.lines.iter().map(|l| l.text.trim()))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
}

/// Evaluates each OCR'd page in `sem_doc` against its clean `#FFFFFF` Stream-A raster
/// (`page_diagram_sources`) for critical content omission (`< 35%` foreground ink coverage)
/// or severe garbled OCR (`mean_conf < 0.62` with `>= 50%` uncertain blocks).
///
/// Any page failing the Clean Digital quality gate is automatically replaced with its
/// clean `#FFFFFF` Enhanced Scan image so broken or incomplete Clean Digital output is
/// never presented as a successful reconstruction.
fn apply_clean_digital_quality_gate(
    sem_doc: &mut DocumentIr,
    page_diagram_sources: &[(PageIndex, ImageBuffer, Option<PageGeometryTransform>)],
    page_ocr_quality: &HashMap<PageIndex, (f32, u32)>,
    strategy: ReconstructionStrategy,
    store: &BlobStore,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<String>> {
    use docintel_types::ir::BlockIr;
    use docintel_types::{Confidence, NormalizedBBox, Provenance};

    let mut warnings = Vec::new();
    for (pidx, diag_img, gt_opt) in page_diagram_sources {
        cancel.check("clean_digital_quality_gate")?;
        let Some(page) = sem_doc.pages.iter_mut().find(|p| p.index == *pidx) else {
            continue;
        };
        if diag_img.width < 32 || diag_img.height < 32 {
            continue;
        }

        // Project IR block bboxes into `diag_img` normalized space when `diag_img` is cropped.
        let to_img_box = |b: NormalizedBBox| -> NormalizedBBox {
            match gt_opt {
                Some(gt) => {
                    PageGeometryTransform::map_bbox_with_matrix(b, &gt.post_deskew_to_crop_norm)
                        .unwrap_or(b)
                }
                None => b,
            }
        };

        let mut text_block_count = 0usize;
        let mut uncertain_text_blocks = 0usize;
        let mut text_conf_sum = 0.0f32;
        let mut covered_boxes: Vec<NormalizedBBox> = Vec::with_capacity(page.blocks.len());
        for blk in &page.blocks {
            let mb = to_img_box(blk.bbox);
            if matches!(blk.kind, BlockKind::Figure { .. }) {
                covered_boxes.push(mb);
            } else {
                text_block_count += 1;
                let c = blk.confidence.value();
                text_conf_sum += c;
                if c < 0.72 {
                    uncertain_text_blocks += 1;
                }
                // Only count readable blocks (`conf >= 0.55`) toward foreground ink coverage so
                // a giant 27%-40% garbled box cannot mask omitted paragraphs!
                if c >= 0.55 {
                    covered_boxes.push(mb);
                }
            }
        }
        let block_mean_conf = if text_block_count > 0 {
            text_conf_sum / (text_block_count as f32)
        } else {
            0.0
        };
        let (ocr_mean_conf, abstained_lines) = page_ocr_quality
            .get(pidx)
            .copied()
            .unwrap_or((block_mean_conf, 0));
        let mean_text_conf = if text_block_count > 0 {
            block_mean_conf.min(ocr_mean_conf)
        } else {
            ocr_mean_conf
        };
        let uncertain_ratio = if text_block_count > 0 {
            (uncertain_text_blocks as f32) / (text_block_count as f32)
        } else {
            0.0
        };

        // Coarse 48x64 foreground-ink coverage check over main page body [0.06..0.94].
        let gray = diag_img.to_gray8();
        let iw = diag_img.width as usize;
        let ih = diag_img.height as usize;
        let mut hist = [0u32; 256];
        for &v in gray.iter().step_by(4) {
            hist[usize::from(v)] = hist[usize::from(v)].saturating_add(1);
        }
        let total_s: u32 = hist.iter().sum();
        let mut acc = 0u32;
        let mut paper_luma = 245u8;
        let target_p90 = (total_s.saturating_mul(9)) / 10;
        for (luma, &cnt) in hist.iter().enumerate() {
            acc = acc.saturating_add(cnt);
            if acc >= target_p90 {
                paper_luma = (luma as u8).max(180);
                break;
            }
        }
        let ink_thresh = paper_luma.saturating_sub(36);

        const GW: usize = 48;
        const GH: usize = 64;
        let mut total_ink_cells = 0usize;
        let mut covered_ink_cells = 0usize;
        for gy in 0..GH {
            let cy = (gy as f32 + 0.5) / (GH as f32);
            if !(0.06..=0.94).contains(&cy) {
                continue;
            }
            let py0 = (gy * ih) / GH;
            let py1 = (((gy + 1) * ih) / GH).max(py0 + 1).min(ih);
            for gx in 0..GW {
                let cx = (gx as f32 + 0.5) / (GW as f32);
                if !(0.06..=0.94).contains(&cx) {
                    continue;
                }
                let px0 = (gx * iw) / GW;
                let px1 = (((gx + 1) * iw) / GW).max(px0 + 1).min(iw);
                let mut dark = 0usize;
                let mut samples = 0usize;
                for y in (py0..py1).step_by(2) {
                    let row = y * iw;
                    for x in (px0..px1).step_by(2) {
                        samples += 1;
                        if gray[row + x] < ink_thresh {
                            dark += 1;
                        }
                    }
                }
                if samples > 0 && dark * 12 >= samples {
                    total_ink_cells += 1;
                    let is_covered = covered_boxes.iter().any(|b| {
                        cx >= b.x0 - 0.025
                            && cx <= b.x1 + 0.025
                            && cy >= b.y0 - 0.025
                            && cy <= b.y1 + 0.025
                    });
                    if is_covered {
                        covered_ink_cells += 1;
                    }
                }
            }
        }

        let ink_coverage = if total_ink_cells > 0 {
            (covered_ink_cells as f32) / (total_ink_cells as f32)
        } else {
            1.0
        };

        let severe_omission = total_ink_cells >= 24 && ink_coverage < 0.35;
        let has_abstained_regions = abstained_lines >= 2;
        let severe_garble =
            text_block_count >= 3 && mean_text_conf < 0.72 && uncertain_ratio >= 0.50;

        if severe_omission || has_abstained_regions || severe_garble {
            let png = encode_image_bytes(diag_img, ImageFormatKind::Png, 95)?;
            let blob = store.put_bytes(&png, limits)?;
            let fallback_bbox = NormalizedBBox::new(0.02, 0.02, 0.98, 0.98)?;
            page.blocks = vec![BlockIr {
                reading_order: 0,
                bbox: fallback_bbox,
                confidence: Confidence::new(mean_text_conf.clamp(0.25, 0.74))?,
                provenance: Provenance::InferredLayout,
                kind: BlockKind::Figure {
                    blob_ref: format!("sha256:{}", blob.sha256),
                },
                lines: Vec::new(),
            }];
            warnings.push(format!(
                "Page {} failed Clean Digital quality gate (ink_coverage={:.0}%, mean_conf={:.0}%, uncertain={:.0}%, abstained={}); fell back to Enhanced #FFFFFF Scan to prevent content loss.",
                pidx.0 + 1,
                ink_coverage * 100.0,
                mean_text_conf * 100.0,
                uncertain_ratio * 100.0,
                abstained_lines
            ));
        } else if strategy != ReconstructionStrategy::FullyEditable {
            // Region-level adaptive recovery: preserve individual severely degraded/garbled
            // text blocks in-place as crisp `#FFFFFF` Stream-A raster crops strictly clamped
            // away from neighboring clean digital blocks so adjacent lines are never clipped
            // or duplicated (`Page 16`, `Page 20`).
            let region_conf_thresh = match strategy {
                ReconstructionStrategy::FidelityFirst => 0.68,
                ReconstructionStrategy::BalancedReconstruction => 0.45,
                ReconstructionStrategy::FullyEditable => 0.0,
            };
            let neighbor_boxes: Vec<(usize, NormalizedBBox, f32)> = page
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    !matches!(b.kind, BlockKind::Figure { .. }) && b.confidence.value() >= 0.48
                })
                .map(|(i, b)| (i, b.bbox, b.confidence.value()))
                .collect();

            let mut drop_indices: Vec<usize> = Vec::new();
            let mut emitted_fallback_boxes: Vec<NormalizedBBox> = Vec::new();
            for (blk_idx, blk) in page.blocks.iter_mut().enumerate() {
                if !matches!(
                    blk.kind,
                    BlockKind::Paragraph { .. }
                        | BlockKind::Heading { .. }
                        | BlockKind::ListItem { .. }
                ) {
                    continue;
                }
                let txt = extract_block_plain_text(&blk.kind);
                let tokens: Vec<&str> = txt.split_whitespace().collect();
                let single_letter_toks = tokens
                    .iter()
                    .filter(|t| {
                        let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
                        letters.len() == 1
                            && !matches!(letters[0], 'a' | 'A' | 'I' | 'X' | 'Y' | 'P' | 'N')
                    })
                    .count();
                let is_garbled_region = (tokens.len() >= 3
                    && single_letter_toks * 100 / tokens.len() >= 35)
                    || (tokens.len() >= 8
                        && blk.confidence.value() < 0.72
                        && single_letter_toks * 100 / tokens.len() >= 22)
                    || (tokens.len() == 1
                        && txt.trim().chars().count() <= 2
                        && blk.bbox.width() >= 0.35);
                let low_conf_region = blk.confidence.value() < region_conf_thresh;
                if !low_conf_region && !is_garbled_region {
                    continue;
                }

                // Clamp strictly away from overlapping neighboring digital blocks in IR space
                // so preserved crops never slice into headings above or duplicate lines below.
                let mut clamped_y0 = blk.bbox.y0;
                let mut clamped_y1 = blk.bbox.y1;
                let blk_yc = (clamped_y0 + clamped_y1) * 0.5;
                for &(other_idx, ob, other_conf) in &neighbor_boxes {
                    if other_idx == blk_idx {
                        continue;
                    }
                    let h_ov = (blk.bbox.x1.min(ob.x1) - blk.bbox.x0.max(ob.x0)).max(0.0);
                    if h_ov < blk.bbox.width().min(ob.width()) * 0.25 {
                        continue;
                    }
                    // Do not clamp against a heavily-overlapping duplicate/nested low-to-mid
                    // confidence fragment inside `blk`; let the fallback patch absorb/mask it.
                    let v_ov = (blk.bbox.y1.min(ob.y1) - blk.bbox.y0.max(ob.y0)).max(0.0);
                    if v_ov >= ob.height().min(blk.bbox.height()) * 0.55 && other_conf < 0.75 {
                        continue;
                    }
                    if ob.y0 < blk_yc && ob.y1 > clamped_y0 - 0.002 {
                        clamped_y0 = clamped_y0.max(ob.y1 + 0.002);
                    }
                    if ob.y1 > blk_yc && ob.y0 < clamped_y1 + 0.002 {
                        clamped_y1 = clamped_y1.min(ob.y0 - 0.002);
                    }
                }
                if clamped_y1 <= clamped_y0 + 0.010 {
                    // Entirely redundant garbled overlap between cleaner neighboring blocks: drop it.
                    drop_indices.push(blk_idx);
                    continue;
                }
                let Ok(clamped_ir_box) =
                    NormalizedBBox::new(blk.bbox.x0, clamped_y0, blk.bbox.x1, clamped_y1)
                else {
                    continue;
                };
                let crop_box = to_img_box(clamped_ir_box);
                let padded = NormalizedBBox::new(
                    (crop_box.x0 - 0.004).clamp(0.0, 0.99),
                    crop_box.y0.clamp(0.0, 0.99),
                    (crop_box.x1 + 0.004).clamp(0.01, 1.0),
                    crop_box.y1.clamp(0.01, 1.0),
                );
                if let Ok(pb) = padded {
                    if pb.width() >= 0.05 && pb.height() >= 0.010 {
                        if let Ok(cropped) = crop_image_to_bounds(diag_img, &pb, cancel) {
                            let restored = restore_diagram_figure(
                                &cropped,
                                &DiagramRestorationConfig::default(),
                                cancel,
                            )
                            .map(|r| r.image)
                            .unwrap_or(cropped);
                            if let Ok(png) = encode_image_bytes(&restored, ImageFormatKind::Png, 95)
                            {
                                if let Ok(blob) = store.put_bytes(&png, limits) {
                                    blk.bbox = clamped_ir_box;
                                    blk.kind = BlockKind::Figure {
                                        blob_ref: format!("sha256:{}", blob.sha256),
                                    };
                                    blk.lines.clear();
                                    blk.provenance = Provenance::InferredLayout;
                                    emitted_fallback_boxes.push(clamped_ir_box);
                                }
                            }
                        }
                    }
                }
            }
            if !drop_indices.is_empty() {
                let mut idx = 0usize;
                page.blocks.retain(|_| {
                    let keep = !drop_indices.contains(&idx);
                    idx += 1;
                    keep
                });
            }

            // Strict mutual exclusion (`19.1.2`): whenever any in-place `#FFFFFF` raster
            // fallback patch was emitted, remove or mask every overlapping `DocumentIr` text
            // block (or overlapping `TextLine`) inside those fallback bounding boxes before
            // downstream PDF/DOCX/HTML emission.
            if !emitted_fallback_boxes.is_empty() {
                let overlaps_fallback = |b: NormalizedBBox, fb: NormalizedBBox| -> bool {
                    let ix0 = b.x0.max(fb.x0);
                    let iy0 = b.y0.max(fb.y0);
                    let ix1 = b.x1.min(fb.x1);
                    let iy1 = b.y1.min(fb.y1);
                    if ix1 <= ix0 || iy1 <= iy0 {
                        return false;
                    }
                    let inter = (ix1 - ix0) * (iy1 - iy0);
                    let b_area = (b.width() * b.height()).max(1e-6);
                    let cx = (b.x0 + b.x1) * 0.5;
                    let cy = (b.y0 + b.y1) * 0.5;
                    let center_in = cx >= fb.x0 - 0.002
                        && cx <= fb.x1 + 0.002
                        && cy >= fb.y0 - 0.002
                        && cy <= fb.y1 + 0.002;
                    center_in || (inter / b_area) >= 0.25
                };

                page.blocks.retain_mut(|blk| {
                    if matches!(blk.kind, BlockKind::Figure { .. })
                        || blk.provenance == Provenance::RecoveredDirect
                    {
                        return true;
                    }
                    let plain = extract_block_plain_text(&blk.kind);
                    if is_figure_caption_text(plain.trim()) {
                        return true;
                    }
                    if emitted_fallback_boxes
                        .iter()
                        .any(|&fb| overlaps_fallback(blk.bbox, fb))
                    {
                        return false;
                    }
                    // Also prune individual lines inside an adjacent block that fall inside a fallback box.
                    if !blk.lines.is_empty() {
                        let orig_len = blk.lines.len();
                        blk.lines.retain(|ln| {
                            !emitted_fallback_boxes
                                .iter()
                                .any(|&fb| overlaps_fallback(ln.bbox, fb))
                        });
                        if blk.lines.len() != orig_len {
                            if blk.lines.is_empty() {
                                return false;
                            }
                            let rem_spans: Vec<_> =
                                blk.lines.iter().flat_map(|l| l.spans.clone()).collect();
                            if rem_spans.is_empty() {
                                return false;
                            }
                            if let Some((x0, y0, x1, y1)) =
                                rem_spans.iter().fold(None, |acc, s| match acc {
                                    None => Some((s.bbox.x0, s.bbox.y0, s.bbox.x1, s.bbox.y1)),
                                    Some((ax0, ay0, ax1, ay1)) => Some((
                                        ax0.min(s.bbox.x0),
                                        ay0.min(s.bbox.y0),
                                        ax1.max(s.bbox.x1),
                                        ay1.max(s.bbox.y1),
                                    )),
                                })
                            {
                                if x1 > x0 && y1 > y0 {
                                    if let Ok(nb) = NormalizedBBox::new(x0, y0, x1, y1) {
                                        blk.bbox = nb;
                                    }
                                }
                            }
                            match &mut blk.kind {
                                BlockKind::Paragraph { spans }
                                | BlockKind::Heading { spans, .. }
                                | BlockKind::ListItem { spans, .. }
                                | BlockKind::HeaderFooter { spans, .. } => *spans = rem_spans,
                                _ => {}
                            }
                        }
                    }
                    true
                });
            }
            for (ord, blk) in page.blocks.iter_mut().enumerate() {
                blk.reading_order = u32::try_from(ord).unwrap_or(u32::MAX);
            }
        }
    }

    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_core::image::PixelFormat;

    #[test]
    fn layout_hints_bridge_falls_back_gracefully_when_layout_onnx_absent_12_1_1(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let img = ImageBuffer::new(64, 64, PixelFormat::Rgb8, vec![250u8; 64 * 64 * 3], None)?;
        let pages = vec![(PageIndex(0), img)];
        let empty = try_detect_layout_hints_for_pages(None, &pages, &limits, &cancel);
        assert!(empty.is_empty());

        let missing = try_detect_layout_hints_for_pages(
            Some("H:\\nonexistent_layout_models_dir_1211"),
            &pages,
            &limits,
            &cancel,
        );
        assert!(missing.is_empty());
        Ok(())
    }

    #[test]
    fn clean_digital_quality_gate_falls_back_on_severe_omission_and_passes_complete_page(
    ) -> DocIntelResult<()> {
        use docintel_types::ir::{BlockIr, TextSpan};
        use docintel_types::{Confidence, NormalizedBBox, Provenance};

        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let tmp_mgr = TempWorkspaceManager::new(std::env::temp_dir().join("docintel_qgate_root"))?;
        let tmp = tmp_mgr.create_workspace("qgate_test")?;
        let store = BlobStore::open(tmp.path().join("blobs"))?;

        // Build a synthetic dense text page (240x320) with 4 dark text bands across y=[0.15..0.85].
        let w = 240u32;
        let h = 320u32;
        let mut rgb = vec![252u8; (w * h * 3) as usize];
        for &(y0, y1) in &[(48u32, 85u32), (105, 155), (175, 225), (240, 280)] {
            for y in y0..y1 {
                for x in 24..216 {
                    if (y % 4) < 2 {
                        let off = ((y * w + x) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[30, 30, 30]);
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let conf = Confidence::new(0.92)?;

        // Case 1: Severely omitted page (only 1 tiny box recovered out of 4 full paragraphs) -> MUST fall back!
        let mut omitted_doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("qgate-omitted".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: NormalizedBBox::new(0.10, 0.15, 0.40, 0.19)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: "Only one fragment".to_string(),
                            bbox: NormalizedBBox::new(0.10, 0.15, 0.40, 0.19)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                }],
            }],
        };
        let sources = vec![(PageIndex(0), img.clone(), None)];
        let empty_quality: HashMap<PageIndex, (f32, u32)> = HashMap::new();
        let warns = apply_clean_digital_quality_gate(
            &mut omitted_doc,
            &sources,
            &empty_quality,
            ReconstructionStrategy::BalancedReconstruction,
            &store,
            &limits,
            &cancel,
        )?;
        assert_eq!(
            warns.len(),
            1,
            "severely omitted page must trigger Clean Digital quality gate warning"
        );
        assert!(
            matches!(
                omitted_doc.pages[0].blocks[0].kind,
                BlockKind::Figure { .. }
            ),
            "failed page must fall back to Enhanced #FFFFFF Scan Figure"
        );

        // Case 2: Page 5 failure state (63% mean confidence + 2 abstained unreadable regions) -> MUST fall back!
        let mut page5_garbled_doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("qgate-page5-abstained".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.08, 0.14, 0.92, 0.40)?,
                        confidence: Confidence::new(0.40)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![TextSpan {
                                text: "C".to_string(),
                                bbox: NormalizedBBox::new(0.08, 0.14, 0.92, 0.40)?,
                                confidence: Confidence::new(0.40)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.08, 0.42, 0.92, 0.65)?,
                        confidence: Confidence::new(0.65)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Dtadel apacit".to_string(),
                                bbox: NormalizedBBox::new(0.08, 0.42, 0.92, 0.65)?,
                                confidence: Confidence::new(0.65)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.08, 0.66, 0.92, 0.88)?,
                        confidence: Confidence::new(0.68)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Internet data fo cha ween training".to_string(),
                                bbox: NormalizedBBox::new(0.08, 0.66, 0.92, 0.88)?,
                                confidence: Confidence::new(0.68)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };
        let mut page5_quality = HashMap::new();
        page5_quality.insert(PageIndex(0), (0.63f32, 2u32));
        let warns_p5 = apply_clean_digital_quality_gate(
            &mut page5_garbled_doc,
            &sources,
            &page5_quality,
            ReconstructionStrategy::BalancedReconstruction,
            &store,
            &limits,
            &cancel,
        )?;
        assert_eq!(
            warns_p5.len(),
            1,
            "63% confidence + 2 abstained regions must trigger Clean Digital fallback"
        );
        assert!(matches!(
            page5_garbled_doc.pages[0].blocks[0].kind,
            BlockKind::Figure { .. }
        ));

        // Case 3: Complete page covering all 4 paragraphs -> MUST pass cleanly!
        let mut complete_doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("qgate-complete".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: NormalizedBBox::new(0.08, 0.14, 0.92, 0.89)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: "Complete recovered text".to_string(),
                            bbox: NormalizedBBox::new(0.08, 0.14, 0.92, 0.89)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                }],
            }],
        };
        let warns_ok = apply_clean_digital_quality_gate(
            &mut complete_doc,
            &sources,
            &empty_quality,
            ReconstructionStrategy::BalancedReconstruction,
            &store,
            &limits,
            &cancel,
        )?;
        assert!(
            warns_ok.is_empty(),
            "complete page must pass Clean Digital quality gate without fallback, got {warns_ok:?}"
        );
        assert!(matches!(
            complete_doc.pages[0].blocks[0].kind,
            BlockKind::Paragraph { .. }
        ));

        // Case 4 (19.1.2): Strict mutual exclusion removes overlapping low-conf text blocks inside
        // any emitted in-place `#FFFFFF` raster fallback patch while keeping non-overlapping text intact.
        let hi_conf = Confidence::new(0.96)?;
        let mut mutual_excl_doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("qgate-mutual-excl".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.10, 0.10, 0.90, 0.20)?,
                        confidence: hi_conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Clean non-overlapping upper paragraph".to_string(),
                                bbox: NormalizedBBox::new(0.10, 0.10, 0.90, 0.20)?,
                                confidence: hi_conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.10, 0.24, 0.90, 0.34)?,
                        confidence: hi_conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Second clean non-overlapping paragraph".to_string(),
                                bbox: NormalizedBBox::new(0.10, 0.24, 0.90, 0.34)?,
                                confidence: hi_conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.10, 0.56, 0.90, 0.72)?,
                        confidence: Confidence::new(0.38)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Garbled rasterized block".to_string(),
                                bbox: NormalizedBBox::new(0.10, 0.56, 0.90, 0.72)?,
                                confidence: Confidence::new(0.38)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.12, 0.58, 0.88, 0.70)?,
                        confidence: Confidence::new(0.62)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Duplicate overlapping text inside fallback patch"
                                    .to_string(),
                                bbox: NormalizedBBox::new(0.12, 0.58, 0.88, 0.70)?,
                                confidence: Confidence::new(0.62)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };
        let warns_me = apply_clean_digital_quality_gate(
            &mut mutual_excl_doc,
            &sources,
            &empty_quality,
            ReconstructionStrategy::BalancedReconstruction,
            &store,
            &limits,
            &cancel,
        )?;
        assert!(warns_me.is_empty(), "unexpected warns_me: {warns_me:?}");
        assert_eq!(
            mutual_excl_doc.pages[0].blocks.len(),
            3,
            "overlapping text block inside emitted raster fallback patch must be removed"
        );
        assert!(matches!(
            mutual_excl_doc.pages[0].blocks[0].kind,
            BlockKind::Paragraph { .. }
        ));
        assert!(matches!(
            mutual_excl_doc.pages[0].blocks[1].kind,
            BlockKind::Paragraph { .. }
        ));
        assert!(matches!(
            mutual_excl_doc.pages[0].blocks[2].kind,
            BlockKind::Figure { .. }
        ));
        Ok(())
    }

    #[test]
    fn stage_19_1_2_page10_functional_requirements_zero_overlap() -> Result<(), String> {
        let pdf_path = std::path::PathBuf::from(
            r"C:\Users\dayan\Downloads\dokumen.pub_generative-ai-system-design-interview-1.pdf",
        );
        let models_path = std::path::PathBuf::from(
            r"C:\Users\dayan\AppData\Roaming\dev.docintel\DocIntel\models",
        );
        if !pdf_path.is_file()
            || !models_path
                .join("packages")
                .join("ppocr-v4-en-standard")
                .is_dir()
        {
            return Ok(());
        }

        let pdf_str = pdf_path.to_string_lossy().to_string();
        let models_str = models_path.to_string_lossy().to_string();
        let tier = crate::api::FfiDeviceTier::HighSpecDesktop;
        let page_idx = 9u32;

        let ocr_res = crate::api::ocr_pdf_page(
            pdf_str.clone(),
            None,
            None,
            models_str.clone(),
            page_idx,
            vec!["en".to_string()],
            200,
            tier,
        )?;
        let inspect = crate::api::inspect_pdf_page_processing(pdf_str.clone(), page_idx, tier)?;
        for (i, blk) in inspect.blocks.iter().enumerate() {
            eprintln!(
                "  [P10] blk#{:02} {:?} conf={:.2} unc={} [{:.3},{:.3}..{:.3},{:.3}] {:?}",
                i + 1,
                blk.kind,
                blk.confidence,
                blk.uncertain,
                blk.x0,
                blk.y0,
                blk.x1,
                blk.y1,
                blk.text_preview
            );
        }

        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let mgr = TempWorkspaceManager::new(std::env::temp_dir().join("docintel_19_1_2"))
            .map_err(|e| e.to_string())?;
        let out_dir = mgr.create_workspace("p10").map_err(|e| e.to_string())?;
        let out_pdf = out_dir.path().join("p10_clean_19_1_2.pdf");
        let export_res = crate::api::export_reconstructed_document(
            pdf_str,
            out_pdf.to_string_lossy().to_string(),
            crate::api::FfiReconstructFormat::ReconstructedPdf,
            Some(models_str),
            Some(vec![page_idx]),
            vec!["en".to_string()],
            crate::api::FfiReconstructOptions {
                include_provenance_comments: false,
                embed_figures: true,
                embed_ofl_fonts: true,
                draw_table_rules: true,
                emit_outlines: true,
                render_dpi: 150,
                uncertainty_threshold: 0.72,
            },
            tier,
        )?;
        eprintln!(
            "  [P10] export diff_passed={} media={} warnings={:?}",
            export_res.report.passed,
            export_res.report.docx_embedded_media,
            export_res.report.failure_reasons
        );

        let pdf_bytes = std::fs::read(&out_pdf).map_err(|e| e.to_string())?;
        let engine = docintel_core::pdf::PdfiumEngine::discover().map_err(|e| e.to_string())?;
        let handle = engine
            .open_bytes(pdf_bytes, &limits)
            .map_err(|e| e.to_string())?;
        let extracted =
            docintel_core::pdf::extract_page_text(&engine, &handle, PageIndex(0), &cancel)
                .map_err(|e| e.to_string())?;
        eprintln!("  [P10 EXTRACTED FULL TEXT]\n{}", extracted.full_text);

        if let Ok(dump) = std::env::var("DOCINTEL_DUMP_DIR") {
            let dump_dir = std::path::PathBuf::from(dump);
            std::fs::create_dir_all(&dump_dir).map_err(|e| e.to_string())?;
            let rendered = engine
                .render_page(
                    &handle,
                    &docintel_core::pdf::RenderRequest {
                        page_index: PageIndex(0),
                        dpi: 150,
                        max_width_px: Some(1600),
                        max_height_px: Some(2400),
                    },
                    &cancel,
                )
                .map_err(|e| e.to_string())?;
            let img = ImageBuffer::new(
                rendered.width,
                rendered.height,
                PixelFormat::Rgba8,
                rendered.pixels_rgba,
                None,
            )
            .map_err(|e| e.to_string())?;
            let png = docintel_core::image::encode_image_bytes(
                &img,
                docintel_core::image::ImageFormatKind::Png,
                90,
            )
            .map_err(|e| e.to_string())?;
            std::fs::write(dump_dir.join("p10_clean.png"), png).map_err(|e| e.to_string())?;
        }

        let _ = ocr_res;
        let sys_do_hits = extracted.full_text.matches("the system should do").count();
        assert!(
            sys_do_hits <= 1,
            "Page 10 Clean PDF duplicated \"the system should do\" ({sys_do_hits}x)"
        );
        let gen_img_hits = extracted.full_text.matches("generate an image").count();
        assert!(
            gen_img_hits <= 1,
            "Page 10 Clean PDF duplicated \"generate an image\" ({gen_img_hits}x)"
        );
        let step3_hits = extracted.full_text.matches("Data preparation").count();
        assert!(
            step3_hits <= 1,
            "Page 10 Clean PDF duplicated numbered step \"Data preparation\" ({step3_hits}x)"
        );
        Ok(())
    }
}

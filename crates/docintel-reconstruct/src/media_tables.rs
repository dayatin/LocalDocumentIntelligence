//! Embedded image extraction, scanned diagram/figure cropping, SHA-256 blob registration,
//! structured table normalization, and clip-free validation (`REQ-REC-004`, `ADR-008`).
//!
//! Zero network dependencies permitted.

use std::collections::{BTreeSet, VecDeque};

use docintel_image::{
    crop_image_to_bounds, decode_image_from_bytes, encode_image_bytes, estimate_skew_angle,
    restore_diagram_figure, rotate_image_subpixel, DeskewConfig, DiagramRestorationConfig,
    ImageBuffer, ImageDecodeOptions, ImageFormatKind, PixelFormat,
};
use docintel_ocr::table::{refine_table_from_visual_stream, TableConfig};
use docintel_ocr::{DetectedLayoutRegion, OcrLine, OcrWord};
use docintel_pdf::ExtractedImageObject;
use docintel_storage::BlobStore;
use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, TableCell};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, PageGeometryTransform,
    PageIndex, Provenance, ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::ir_builder::{
    is_figure_caption_text, is_full_page_scan_bbox, sort_and_index_blocks,
    suppress_text_blocks_inside_figures, validate_document_ir,
};

/// Configuration governing embedded figure preservation, scanned diagram cropping, and table layout (`REQ-REC-004`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PreserveMediaConfig {
    /// Safety margin added around detected diagram crops (`0.0..=0.08`, default `0.008`).
    pub crop_padding_frac: f32,
    /// Minimum normalized width fraction for a non-text ink region to qualify as a diagram/figure (`default 0.06`).
    pub min_diagram_width_frac: f32,
    /// Minimum normalized height fraction for a non-text ink region to qualify as a diagram/figure (`default 0.04`).
    pub min_diagram_height_frac: f32,
    /// Luminance drop below estimated paper white treated as dark ink (`5..=160`, default `36`).
    pub diagram_ink_margin_luma: u8,
    /// Maximum normalized gap across which nearby non-text diagram clusters coalesce (`0.0..=0.10`, default `0.025`).
    pub diagram_merge_gap_frac: f32,
    /// Maximum allowable IoU between a detected diagram and existing text/table/formula blocks (`default 0.30`).
    pub max_figure_text_overlap_iou: f32,
    /// Minimum normalized width weight enforced per table column (`0.005..=0.25`, default `0.05`).
    pub min_table_col_width_frac: f32,
    /// Minimum normalized height weight enforced per table row (`0.005..=0.25`, default `0.04`).
    pub min_table_row_height_frac: f32,
    /// Hard cap on newly cropped scanned figures added per page (`1..=256`, default `32`).
    pub max_figures_per_page: usize,
}

impl Default for PreserveMediaConfig {
    fn default() -> Self {
        Self {
            crop_padding_frac: 0.008,
            min_diagram_width_frac: 0.06,
            min_diagram_height_frac: 0.04,
            diagram_ink_margin_luma: 36,
            diagram_merge_gap_frac: 0.025,
            max_figure_text_overlap_iou: 0.30,
            min_table_col_width_frac: 0.05,
            min_table_row_height_frac: 0.04,
            max_figures_per_page: 32,
        }
    }
}

impl PreserveMediaConfig {
    /// Validates preservation thresholds before running.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.crop_padding_frac.is_finite() || !(0.0..=0.08).contains(&self.crop_padding_frac) {
            return Err(DocIntelError::invalid_input(
                "INVALID_CROP_PADDING",
                "crop_padding_frac must be within 0.0..=0.08",
            ));
        }
        if !self.min_diagram_width_frac.is_finite()
            || !(0.01..=0.50).contains(&self.min_diagram_width_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_DIAGRAM_MIN_WIDTH",
                "min_diagram_width_frac must be within 0.01..=0.50",
            ));
        }
        if !self.min_diagram_height_frac.is_finite()
            || !(0.01..=0.50).contains(&self.min_diagram_height_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_DIAGRAM_MIN_HEIGHT",
                "min_diagram_height_frac must be within 0.01..=0.50",
            ));
        }
        if self.diagram_ink_margin_luma < 5 || self.diagram_ink_margin_luma > 160 {
            return Err(DocIntelError::invalid_input(
                "INVALID_INK_MARGIN",
                "diagram_ink_margin_luma must be within 5..=160",
            ));
        }
        if !self.min_table_col_width_frac.is_finite()
            || !(0.005..=0.25).contains(&self.min_table_col_width_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_COL_WIDTH",
                "min_table_col_width_frac must be within 0.005..=0.25",
            ));
        }
        if !self.min_table_row_height_frac.is_finite()
            || !(0.005..=0.25).contains(&self.min_table_row_height_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_ROW_HEIGHT",
                "min_table_row_height_frac must be within 0.005..=0.25",
            ));
        }
        if self.max_figures_per_page == 0 || self.max_figures_per_page > 256 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_FIGURES",
                "max_figures_per_page must be within 1..=256",
            ));
        }
        Ok(())
    }
}

/// Content-addressed preserved embedded figure or cropped diagram record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreservedFigure {
    /// Canonical blob reference string (`"sha256:<64-hex>"`).
    pub blob_ref: String,
    /// Lowercase 64-char SHA-256 hex digest inside [`BlobStore`].
    pub sha256: String,
    /// Encoded image MIME type (`"image/png"`).
    pub mime_type: String,
    /// Zero-based page index where this figure appears.
    pub page_index: PageIndex,
    /// Normalized clip-free placement bounding box on the page (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Intrinsic pixel width.
    pub width_px: u32,
    /// Intrinsic pixel height.
    pub height_px: u32,
    /// Whether this entry originated as a cropped non-text diagram (`true`) vs native PDF XObject (`false`).
    pub cropped_diagram: bool,
    /// Attribution (`RecoveredDirect` for native PDF images, `InferredLayout` for scanned diagram crops).
    pub provenance: Provenance,
    /// Aggregate preservation confidence.
    pub confidence: Confidence,
}

/// Normalized structured table geometry descriptor produced for downstream DOCX/PDF layout emitters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PreservedTableDescriptor {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Block reading order within the page.
    pub reading_order: u32,
    /// Outer normalized table bounding box expanded to avoid cell clipping.
    pub bbox: NormalizedBBox,
    /// Grid row count (`>= 1`).
    pub rows: u32,
    /// Grid column count (`>= 1`).
    pub cols: u32,
    /// True when row `0` holds header text suitable for repeating table headers.
    pub has_header_row: bool,
    /// Normalized column width weights summing to `1.0`.
    pub col_widths_frac: Vec<f32>,
    /// Normalized row height weights summing to `1.0`.
    pub row_heights_frac: Vec<f32>,
    /// Total valid non-overlapping cells stored.
    pub cell_count: usize,
    /// Number of merged cells with `row_span > 1` or `col_span > 1`.
    pub merged_cell_count: usize,
    /// Attribution (`RecoveredDirect` / `RecoveredOcr` / `InferredLayout`).
    pub provenance: Provenance,
}

/// Audit verdict confirming zero figure/table clipping and intact blob references.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaPreservationAudit {
    /// Total `BlockKind::Figure` blocks verified against [`BlobStore`].
    pub verified_figures: u32,
    /// Total `BlockKind::Table` blocks verified.
    pub verified_tables: u32,
    /// Number of table bounding boxes expanded to enclose all cell text spans cleanly.
    pub clipped_table_boxes_repaired: u32,
    /// True when all figures decoded cleanly and all tables passed grid/clip invariants.
    pub clip_free: bool,
}

/// Encodes all embedded PDF [`ExtractedImageObject`] items into lossless PNG blobs inside [`BlobStore`],
fn strip_full_page_scan_figure_blocks(blocks: &mut Vec<BlockIr>) {
    blocks.retain(|b| {
        !matches!(b.kind, BlockKind::Figure { .. }) || !is_full_page_scan_bbox(&b.bbox)
    });
}

fn restore_cropped_figure_background(
    cropped: &ImageBuffer,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    if cropped.width < 8 || cropped.height < 8 {
        return Ok(cropped.clone());
    }
    let working = if cropped.width >= 48 && cropped.height >= 24 {
        let micro_cfg = DeskewConfig {
            max_abs_angle_deg: 3.0,
            min_apply_angle_deg: 0.25,
            analysis_max_edge_px: 384,
        };
        if let Ok(est) = estimate_skew_angle(cropped, &micro_cfg, cancel) {
            if est.foreground_samples >= 48
                && est.confidence >= 0.25
                && est.skew_angle_deg.abs() >= micro_cfg.min_apply_angle_deg
                && est.skew_angle_deg.abs() <= micro_cfg.max_abs_angle_deg
            {
                let limits = ResourceLimits::desktop_default();
                rotate_image_subpixel(cropped, -est.skew_angle_deg, &limits, cancel)
                    .unwrap_or_else(|_| cropped.clone())
            } else {
                cropped.clone()
            }
        } else {
            cropped.clone()
        }
    } else {
        cropped.clone()
    };
    Ok(restore_diagram_figure(&working, &DiagramRestorationConfig::default(), cancel)?.image)
}

/// linking/updating [`BlockKind::Figure`] `blob_ref` handles (`"sha256:<digest>"`) in [`DocumentIr`].
pub fn preserve_pdf_images_to_blobs(
    doc: &mut DocumentIr,
    page_images: &[(PageIndex, Vec<ExtractedImageObject>)],
    blob_store: &BlobStore,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedFigure>> {
    cancel.check("preserve_pdf_images_start")?;
    let mut preserved = Vec::new();

    for (page_idx, imgs) in page_images {
        cancel.check("preserve_pdf_images_page")?;
        let Some(page) = doc.pages.iter_mut().find(|p| p.index == *page_idx) else {
            continue;
        };
        strip_full_page_scan_figure_blocks(&mut page.blocks);

        for img in imgs {
            cancel.check("preserve_pdf_images_item")?;
            if is_full_page_scan_bbox(&img.bbox) {
                continue;
            }
            limits.validate_image_dimensions(img.width_px, img.height_px)?;

            let buf = ImageBuffer::new(
                img.width_px,
                img.height_px,
                PixelFormat::Rgba8,
                img.pixels_rgba.clone(),
                None,
            )?;
            let png_bytes = encode_image_bytes(&buf, ImageFormatKind::Png, 95)?;
            let stored = blob_store.put_bytes(&png_bytes, limits)?;
            let canonical_ref = format!("sha256:{}", stored.sha256);

            // Rewrite matching existing placeholder or bbox-aligned Figure block, else insert new Figure.
            let placeholder = format!("pdf:{}:img_{}", page_idx.0, img.object_index);
            if let Some(existing) = page.blocks.iter_mut().find(|b| match &b.kind {
                BlockKind::Figure { blob_ref } => {
                    blob_ref == &placeholder || b.bbox.iou(&img.bbox) >= 0.50
                }
                _ => false,
            }) {
                existing.kind = BlockKind::Figure {
                    blob_ref: canonical_ref.clone(),
                };
                existing.bbox = img.bbox;
                existing.provenance = Provenance::RecoveredDirect;
                existing.confidence = Confidence::new(1.0)?;
            } else {
                let next_ord = u32::try_from(page.blocks.len()).unwrap_or(u32::MAX);
                page.blocks.push(BlockIr {
                    reading_order: next_ord,
                    bbox: img.bbox,
                    confidence: Confidence::new(1.0)?,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Figure {
                        blob_ref: canonical_ref.clone(),
                    },
                    lines: Vec::new(),
                });
            }

            preserved.push(PreservedFigure {
                blob_ref: canonical_ref,
                sha256: stored.sha256,
                mime_type: "image/png".to_string(),
                page_index: *page_idx,
                bbox: img.bbox,
                width_px: img.width_px,
                height_px: img.height_px,
                cropped_diagram: false,
                provenance: Provenance::RecoveredDirect,
                confidence: Confidence::new(1.0)?,
            });
        }

        absorb_internal_figure_labels(&mut page.blocks);
    }

    Ok(preserved)
}

/// Detects non-text visual figures/diagrams on a scanned or rendered page image (outside confirmed
/// prose, table, caption, and formula regions), preserving figures with internal text labels
/// (e.g., Venn diagrams, flowcharts, labeled charts, handwritten signatures), encoding lossless PNGs
/// into [`BlobStore`], absorbing redundant internal label blocks, and appending `BlockKind::Figure`
/// entries inside `doc`.
pub fn detect_and_crop_page_diagrams(
    doc: &mut DocumentIr,
    page_index: PageIndex,
    page_image: &ImageBuffer,
    blob_store: &BlobStore,
    config: &PreserveMediaConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedFigure>> {
    detect_and_crop_page_diagrams_with_hints(
        doc,
        page_index,
        page_image,
        blob_store,
        &[],
        config,
        limits,
        cancel,
    )
}

/// Same as [`detect_and_crop_page_diagrams`], accepting optional neural ONNX layout detections
/// (`PP-DocLayout` / [`DetectedLayoutRegion`]) to guide figure/signature/chart localization (`6.1.1`).
#[allow(clippy::too_many_arguments)]
pub fn detect_and_crop_page_diagrams_with_hints(
    doc: &mut DocumentIr,
    page_index: PageIndex,
    page_image: &ImageBuffer,
    blob_store: &BlobStore,
    layout_hints: &[DetectedLayoutRegion],
    config: &PreserveMediaConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedFigure>> {
    detect_and_crop_page_diagrams_aligned(
        doc,
        page_index,
        page_image,
        blob_store,
        layout_hints,
        None,
        config,
        limits,
        cancel,
    )
}

/// Detects, crops, and stores non-text figures/diagrams/charts/signatures strictly in **top-left
/// normalized `[0.0..1.0]`** pixel coordinates of the exact shadow-flattened raster buffer (`15.1.2`).
///
/// When `geometry_transform` is supplied (e.g. `page_image` is `DualStreamPreprocessResult::stream_a_visual`
/// cropped to `crop_bounds`, while `doc` holds canonical `post_deskew` pre-crop coordinates), existing
/// blocks and `layout_hints` are projected via `post_deskew_to_crop_norm` prior to masking/cropping and
/// emitted `BlockKind::Figure` / `PreservedFigure` bounds are mapped back cleanly via
/// `crop_to_post_deskew_norm` (`0%` body-text bleed into figures; bottom-left PDF conversion happens
/// solely inside `pdf_emitter`).
#[allow(clippy::too_many_arguments)]
pub fn detect_and_crop_page_diagrams_aligned(
    doc: &mut DocumentIr,
    page_index: PageIndex,
    page_image: &ImageBuffer,
    blob_store: &BlobStore,
    layout_hints: &[DetectedLayoutRegion],
    geometry_transform: Option<&PageGeometryTransform>,
    config: &PreserveMediaConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedFigure>> {
    config.validate()?;
    cancel.check("diagram_detect_start")?;
    limits.validate_image_dimensions(page_image.width, page_image.height)?;

    let to_crop_box = |b: NormalizedBBox| -> NormalizedBBox {
        match geometry_transform {
            Some(gt) => {
                PageGeometryTransform::map_bbox_with_matrix(b, &gt.post_deskew_to_crop_norm)
                    .unwrap_or(b)
            }
            None => b,
        }
    };
    let to_ir_box = |b: NormalizedBBox| -> NormalizedBBox {
        match geometry_transform {
            Some(gt) => {
                PageGeometryTransform::map_bbox_with_matrix(b, &gt.crop_to_post_deskew_norm)
                    .unwrap_or(b)
            }
            None => b,
        }
    };

    let page = doc
        .pages
        .iter_mut()
        .find(|p| p.index == page_index)
        .ok_or_else(|| {
            DocIntelError::invalid_input(
                "MISSING_PAGE_FOR_DIAGRAMS",
                format!("page index {} does not exist in DocumentIr", page_index.0),
            )
        })?;

    strip_full_page_scan_figure_blocks(&mut page.blocks);

    // Prevent false flowchart-to-table conversion above Figure/Diagram/Chart captions:
    // if a `BlockKind::Table` sits directly above a `Figure`/`Diagram`/`Chart` caption
    // (not a `Table X.Y` caption) with no full-width prose paragraph between them, it is
    // a diagram node grid (e.g. flowchart boxes) and must be absorbed into the intact figure.
    let figure_caption_ir_boxes: Vec<NormalizedBBox> = page
        .blocks
        .iter()
        .filter(|b| is_figure_caption_text(&extract_block_text(b)))
        .map(|b| b.bbox)
        .collect();
    if !figure_caption_ir_boxes.is_empty() {
        let prose_ir_boxes: Vec<NormalizedBBox> = page
            .blocks
            .iter()
            .filter(|b| {
                !matches!(b.kind, BlockKind::Table { .. } | BlockKind::Figure { .. })
                    && !is_figure_caption_text(&extract_block_text(b))
                    && !is_short_candidate_diagram_label(b)
            })
            .map(|b| b.bbox)
            .collect();
        page.blocks.retain(|blk| {
            let BlockKind::Table { .. } = &blk.kind else {
                return true;
            };
            let is_flowchart_under_figure_caption = figure_caption_ir_boxes.iter().any(|cap| {
                // Any Table node grid sitting in the figure corridor above a Figure/Diagram/Chart
                // caption (even tall multi-tier flowcharts spanning up to 65% of page height like
                // Figure 1.8) with NO intervening full-width prose paragraph is part of that diagram.
                let above_cap =
                    blk.bbox.y1 <= cap.y0 + 0.025 && blk.bbox.y0 >= (cap.y0 - 0.65).max(0.0);
                if !above_cap {
                    return false;
                }
                // Confirm no full-width body prose separates this node grid from the Figure caption.
                let prose_between = prose_ir_boxes.iter().any(|pb| {
                    pb.y0 >= blk.bbox.y1 - 0.005 && pb.y1 <= cap.y0 + 0.005 && pb.width() >= 0.35
                });
                !prose_between
            });
            !is_flowchart_under_figure_caption
        });
        for (ord, blk) in page.blocks.iter_mut().enumerate() {
            blk.reading_order = u32::try_from(ord).unwrap_or(u32::MAX);
        }
    }

    // Scale-invariant graphic grid (~5px/cell min, up to 360x480) suppresses 1px scanner paper
    // grain on small renders while preserving thin 1-2px circles/axes on full-res 200+ DPI scans.
    let gw = (page_image.width as usize / 5)
        .clamp(48, 360)
        .min((page_image.width as usize).max(16));
    let gh = (page_image.height as usize / 5)
        .clamp(48, 480)
        .min((page_image.height as usize).max(16));
    let gray = page_image.to_gray8();
    let paper_luma = estimate_paper_luma(&gray);
    let ink_thresh = paper_luma.saturating_sub(config.diagram_ink_margin_luma);
    let corridor_ink_thresh =
        paper_luma.saturating_sub((config.diagram_ink_margin_luma / 2).max(10));
    let ch = page_image.format.channels();
    let has_color = matches!(page_image.format, PixelFormat::Rgb8 | PixelFormat::Rgba8);

    // Partition page blocks in exact `page_image` top-left [0..1] raster coordinates:
    // confirmed prose/captions/lists/tables/formulas stay masked during ink grouping,
    // whereas short isolated candidate diagram labels AND any compact labels inside a
    // `Figure X.Y` caption corridor are preserved inside the graphic and later absorbed cleanly.
    let mut all_text_boxes: Vec<NormalizedBBox> = Vec::with_capacity(page.blocks.len());
    let mut confirmed_excluded_boxes: Vec<NormalizedBBox> = Vec::with_capacity(page.blocks.len());
    let mut caption_boxes: Vec<NormalizedBBox> = Vec::new();
    let mut short_label_boxes: Vec<NormalizedBBox> = Vec::new();

    // First pass: walk upward from each Figure/Diagram/Chart caption `y_cap` (`25.1.1`) using
    // line/block-level halting predicates (ignoring short isolated diagram labels `width < 0.40`
    // or `<= 4` words without sentence punctuation; halting on full-width prose `width > 0.65`,
    // multi-line body paragraphs, sequential numbered/bulleted lists, tables/formulas/footers,
    // or the top page margin).
    let (confirmed_numbered_list_mask, confirmed_bullet_list_mask) =
        classify_sequential_corridor_lists(&page.blocks, &to_crop_box);

    let mut full_prose_crop_boxes: Vec<NormalizedBBox> = Vec::new();
    let mut pure_text_line_boxes: Vec<NormalizedBBox> = Vec::new();
    let mut is_ceiling_block = vec![false; page.blocks.len()];
    for (idx, blk) in page.blocks.iter().enumerate() {
        let crop_bbox = to_crop_box(blk.bbox);
        let txt = extract_block_text(blk);
        if !matches!(
            blk.kind,
            BlockKind::Table { .. } | BlockKind::Figure { .. } | BlockKind::Formula { .. }
        ) {
            if blk.lines.is_empty() {
                pure_text_line_boxes.push(crop_bbox);
            } else {
                for ln in &blk.lines {
                    pure_text_line_boxes.push(to_crop_box(ln.bbox));
                }
            }
        }
        if is_figure_caption_text(&txt) {
            caption_boxes.push(crop_bbox);
        } else if is_corridor_ceiling_block(
            blk,
            crop_bbox,
            confirmed_numbered_list_mask[idx],
            confirmed_bullet_list_mask[idx],
            &to_crop_box,
        ) {
            is_ceiling_block[idx] = true;
            full_prose_crop_boxes.push(crop_bbox);
        }
    }
    let caption_corridors: Vec<(f32, NormalizedBBox)> = caption_boxes
        .iter()
        .map(|cap| {
            let res = walk_upward_from_caption_corridor(
                &page.blocks,
                *cap,
                &confirmed_numbered_list_mask,
                &confirmed_bullet_list_mask,
                &to_crop_box,
            );
            (res.corridor_top, *cap)
        })
        .collect();

    // 25.2.1: Detect horizontally centered, wide-margin display-math bands separated from
    // surrounding prose (`>= 1.2 * median_line_gap`), crop cleanly from `stream_a_visual`,
    // whiten background to `#FFFFFF`, split any merged paragraph prose cleanly, and emit as
    // `BlockKind::Figure` carrying original OCR lines for invisible `3 Tr` PDF searchability.
    let mut preserved = extract_display_math_bands_to_figures(
        page,
        page_index,
        page_image,
        &gray,
        paper_luma,
        &caption_corridors,
        &to_crop_box,
        &to_ir_box,
        blob_store,
        limits,
        cancel,
    )?;

    for (idx, blk) in page.blocks.iter().enumerate() {
        let crop_bbox = to_crop_box(blk.bbox);
        all_text_boxes.push(crop_bbox);
        if matches!(blk.kind, BlockKind::Figure { .. }) {
            confirmed_excluded_boxes.push(crop_bbox);
            continue;
        }
        let txt = extract_block_text(blk);
        let is_ceiling = is_figure_caption_text(&txt)
            || is_ceiling_block.get(idx).copied().unwrap_or_else(|| {
                is_corridor_ceiling_block(blk, crop_bbox, false, false, &to_crop_box)
            });
        if is_ceiling {
            confirmed_excluded_boxes.push(crop_bbox);
        } else {
            let inside_figure_corridor = caption_corridors
                .iter()
                .any(|(top, cap)| crop_bbox.y0 >= *top - 0.004 && crop_bbox.y1 <= cap.y0 - 0.002);
            if is_short_candidate_diagram_label(blk) || inside_figure_corridor {
                short_label_boxes.push(crop_bbox);
            } else {
                confirmed_excluded_boxes.push(crop_bbox);
            }
        }
    }

    // 20.1.1: Scan the band above each `Figure X.Y` caption for disconnected bordered rectangles
    // connected by horizontal/vertical arrows or connectors so multi-box flowcharts (e.g. Page 10
    // `Figure 1.6` 7-box chain) classify as one unified `BlockKind::Figure` with intact internal
    // node labels rather than getting sliced at an interior `ListItem`/label block.
    let flowchart_cluster_boxes = detect_box_and_arrow_flowcharts_above_captions(
        &gray,
        page_image.width as usize,
        page_image.height as usize,
        paper_luma,
        &caption_corridors,
        &full_prose_crop_boxes,
        &caption_boxes,
        config,
        cancel,
    )?;
    // 25.1.2: Extract pixel-exact multi-tier graphic union (`luma < L_paper - 22`, excluding
    // pure-text line masks outside graphic bounds) inside each `[y_ceiling..y_cap]` corridor so
    // connected diagram tiers (e.g. Page 28 `GPU 0..2` + `Model: Layer 0..N`) unify cleanly.
    let mut corridor_union_boxes: Vec<(NormalizedBBox, f32, NormalizedBBox)> = Vec::new();
    for &(corridor_top, cap) in &caption_corridors {
        if let Some(u) = extract_corridor_multitier_graphic_union(
            page_image,
            &gray,
            paper_luma,
            corridor_top,
            cap,
            &confirmed_excluded_boxes,
            &pure_text_line_boxes,
            &short_label_boxes,
            cancel,
        )? {
            corridor_union_boxes.push((u, corridor_top, cap));
        }
    }
    if !flowchart_cluster_boxes.is_empty() {
        let mut kept_excluded = Vec::with_capacity(confirmed_excluded_boxes.len());
        for eb in confirmed_excluded_boxes {
            let xc = (eb.x0 + eb.x1) * 0.5;
            let yc = (eb.y0 + eb.y1) * 0.5;
            let is_flowchart_internal_node = flowchart_cluster_boxes.iter().any(|fc| {
                xc >= fc.x0 - 0.008
                    && xc <= fc.x1 + 0.008
                    && yc >= fc.y0 - 0.008
                    && yc <= fc.y1 + 0.008
                    && eb.width() <= 0.45
                    && eb.height() <= 0.14
            });
            if is_flowchart_internal_node {
                short_label_boxes.push(eb);
            } else {
                kept_excluded.push(eb);
            }
        }
        confirmed_excluded_boxes = kept_excluded;
    }

    let neural_visual_hints: Vec<(DetectedLayoutRegion, NormalizedBBox)> = layout_hints
        .iter()
        .filter_map(|hint| {
            let mapped_bbox = to_crop_box(hint.bbox);
            if hint.class_kind.is_visual_asset()
                && hint.confidence >= 0.45
                && !is_full_page_scan_bbox(&mapped_bbox)
                && !confirmed_excluded_boxes
                    .iter()
                    .any(|eb| eb.iou(&mapped_bbox) >= config.max_figure_text_overlap_iou)
            {
                Some((hint.clone(), mapped_bbox))
            } else {
                None
            }
        })
        .collect();

    let mut grid = vec![false; gw * gh];
    let mut all_text_mask = vec![false; gw * gh];
    let img_w = page_image.width as usize;
    let img_h = page_image.height as usize;
    // Skip outer ~3% scanner/camera-bezel trim so curved book spines and edge shadows cannot
    // form a perimeter loop connecting top-to-bottom across prose corridors (`6.1.1`).
    let border_gx = (gw * 3 / 100).max(2);
    let border_gy = (gh * 3 / 100).max(2);

    // High-sensitivity ink margin inside caption corridors & neural visual hints so faint 1px
    // gray Venn/diagram contours on Stream A ~250 white paper are never dropped (`12.1.1`).
    let faint_corridor_thresh =
        paper_luma.saturating_sub((config.diagram_ink_margin_luma / 3).clamp(8, 14));

    for gy in 0..gh {
        if gy % 64 == 0 {
            cancel.check("diagram_grid_scan")?;
        }
        if gy < border_gy || gy + border_gy >= gh {
            continue;
        }
        let py0 = gy * img_h / gh;
        let py1 = ((gy + 1) * img_h / gh).max(py0 + 1).min(img_h);
        let cy_norm = (gy as f32 + 0.5) / gh as f32;

        for gx in border_gx..gw.saturating_sub(border_gx) {
            let cx_norm = (gx as f32 + 0.5) / gw as f32;
            let cell_idx = gy * gw + gx;
            if is_inside_excluded(cx_norm, cy_norm, &all_text_boxes, 0.003) {
                all_text_mask[cell_idx] = true;
            }
            if is_inside_excluded(cx_norm, cy_norm, &confirmed_excluded_boxes, 0.006) {
                continue;
            }
            let px0 = gx * img_w / gw;
            let px1 = ((gx + 1) * img_w / gw).max(px0 + 1).min(img_w);
            let mut dark_hits = 0usize;
            let mut total_samples = 0usize;
            let in_caption_corridor = caption_corridors
                .iter()
                .any(|(top, cap)| cy_norm >= *top && cy_norm < cap.y0);
            let in_neural_visual = neural_visual_hints.iter().any(|(_, hb)| {
                cx_norm >= hb.x0 && cx_norm <= hb.x1 && cy_norm >= hb.y0 && cy_norm <= hb.y1
            });
            let local_ink_thresh = if in_neural_visual {
                faint_corridor_thresh
            } else if in_caption_corridor {
                corridor_ink_thresh.max(faint_corridor_thresh)
            } else {
                ink_thresh
            };
            for py in py0..py1 {
                let row_off = py * img_w;
                for px in px0..px1 {
                    total_samples += 1;
                    let idx = row_off + px;
                    let is_dark = gray[idx] < local_ink_thresh;
                    let (chroma_diff_thresh, chroma_max_cmin) =
                        if in_neural_visual || in_caption_corridor {
                            (24u8, 244u8)
                        } else {
                            (30u8, 240u8)
                        };
                    let is_chromatic = if has_color {
                        let c = idx * ch;
                        let r = page_image.data[c];
                        let g = page_image.data[c + 1];
                        let b = page_image.data[c + 2];
                        let cmax = r.max(g).max(b);
                        let cmin = r.min(g).min(b);
                        cmax.saturating_sub(cmin) >= chroma_diff_thresh && cmin < chroma_max_cmin
                    } else {
                        false
                    };
                    if is_dark || is_chromatic {
                        dark_hits += 1;
                    }
                }
            }
            let min_cell_hit_passed = if in_caption_corridor || in_neural_visual {
                dark_hits * 16 >= total_samples
            } else {
                dark_hits * 12 >= total_samples
            };
            if total_samples > 0 && min_cell_hit_passed {
                grid[cell_idx] = true;
            }
        }
    }

    // Scale dilation radius to grid resolution so high-res Venn/diagram arcs bridge clean gaps
    // without causing coarse-grid grain to bleed into neighboring margins.
    let dilate_radius = if gw >= 180 { 2 } else { 1 };
    let dilated = dilate_binary_grid(&grid, gw, gh, dilate_radius);
    let mut visited = vec![false; gw * gh];
    let mut raw_boxes: Vec<NormalizedBBox> = Vec::new();

    for sy in 0..gh {
        for sx in 0..gw {
            let start_idx = sy * gw + sx;
            if !dilated[start_idx] || visited[start_idx] {
                continue;
            }
            let mut queue = VecDeque::new();
            queue.push_back((sx, sy));
            visited[start_idx] = true;

            let mut min_gx = sx;
            let mut max_gx = sx;
            let mut min_gy = sy;
            let mut max_gy = sy;
            let mut core_ink_cells = 0usize;
            let mut non_text_ink_cells = 0usize;

            while let Some((cx, cy)) = queue.pop_front() {
                min_gx = min_gx.min(cx);
                max_gx = max_gx.max(cx);
                min_gy = min_gy.min(cy);
                max_gy = max_gy.max(cy);
                let cidx = cy * gw + cx;
                if grid[cidx] {
                    core_ink_cells += 1;
                    if !all_text_mask[cidx] {
                        non_text_ink_cells += 1;
                    }
                }

                for ny in cy.saturating_sub(1)..=(cy + 1).min(gh - 1) {
                    for nx in cx.saturating_sub(1)..=(cx + 1).min(gw - 1) {
                        let nidx = ny * gw + nx;
                        if dilated[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            if core_ink_cells < 6 || non_text_ink_cells < 8 {
                continue;
            }
            let bbox = NormalizedBBox::new(
                (min_gx as f32 / gw as f32).clamp(0.0, 1.0),
                (min_gy as f32 / gh as f32).clamp(0.0, 1.0),
                (((max_gx + 1) as f32) / gw as f32).clamp(0.0, 1.0),
                (((max_gy + 1) as f32) / gh as f32).clamp(0.0, 1.0),
            )?;
            let w = bbox.width();
            let h = bbox.height();
            let above_any_caption = caption_boxes
                .iter()
                .any(|cap| bbox.y1 <= cap.y0 + 0.02 && bbox.y0 >= (cap.y0 - 0.65).max(0.0));
            let is_edge_sliver = (w < 0.035 && h > 0.35)
                || (w < 0.085 && h > w * 2.4)
                || (h < 0.015 && w > 0.55)
                || (h < 0.028 && w < 0.35 && (bbox.y0 >= 0.84 || bbox.y1 <= 0.10))
                || (!above_any_caption
                    && h <= 0.085
                    && w >= 0.38
                    && (bbox.y0 >= 0.87 || bbox.y1 <= 0.09))
                || (h <= 0.05 && w >= 0.45 && (bbox.y0 >= 0.93 || bbox.y1 <= 0.07))
                || (w <= 0.05 && h >= 0.45 && (bbox.x0 <= 0.07 || bbox.x1 >= 0.93));
            let standard_size =
                w >= config.min_diagram_width_frac && h >= config.min_diagram_height_frac;
            let signature_size = w >= 0.08 && h >= 0.024 && non_text_ink_cells >= 10;
            if !is_edge_sliver && (standard_size || signature_size) {
                raw_boxes.push(bbox);
            }
        }
    }

    // Incorporate optional neural ONNX Figure/Diagram/Chart/Signature detections that overlap
    // genuine Stream-A ink without swallowing confirmed body prose (`12.1.1`).
    let mut neural_hint_boxes: Vec<NormalizedBBox> = Vec::new();
    for (_, hb) in &neural_visual_hints {
        if count_non_text_ink_in_box(&grid, &all_text_mask, gw, gh, hb) >= 4 {
            neural_hint_boxes.push(*hb);
            raw_boxes.push(*hb);
        }
    }
    // Coalesce closely adjacent diagram parts and corridor components above Figure captions
    // without merging across confirmed body prose corridors, then replace any coarse
    // dilated grid overlap with pixel-exact detected flowchart clusters.
    let mut merged_boxes =
        coalesce_adjacent_diagram_boxes(raw_boxes, &confirmed_excluded_boxes, config)?;
    merged_boxes = coalesce_caption_corridor_boxes(
        merged_boxes,
        &caption_boxes,
        &confirmed_excluded_boxes,
        config,
    )?;
    for &fc in &flowchart_cluster_boxes {
        let mut subsumed_into_taller_corridor = false;
        merged_boxes.retain(|mb| {
            let ix0 = mb.x0.max(fc.x0);
            let iy0 = mb.y0.max(fc.y0);
            let ix1 = mb.x1.min(fc.x1);
            let iy1 = mb.y1.min(fc.y1);
            if ix1 <= ix0 || iy1 <= iy0 {
                return true;
            }
            let inter = (ix1 - ix0) * (iy1 - iy0);
            let mb_area = (mb.width() * mb.height()).max(1e-6);
            let fc_area = (fc.width() * fc.height()).max(1e-6);
            // If an existing caption-corridor figure already spans noticeably taller (e.g. root
            // node + multi-tier branches above this box row) WITHOUT crossing any upward corridor
            // ceiling, keep the taller intact graphic.
            let crosses_ceiling = full_prose_crop_boxes
                .iter()
                .any(|pb| pb.y1 <= fc.y0 + 0.01 && mb.y0 < pb.y1 - 0.004);
            if !crosses_ceiling && mb.height() > fc.height() * 1.45 && (inter / fc_area) >= 0.65 {
                subsumed_into_taller_corridor = true;
                return true;
            }
            let min_a = mb_area.min(fc_area);
            mb.iou(&fc) < 0.30 && (inter / min_a) < 0.55
        });
        if !subsumed_into_taller_corridor {
            merged_boxes.push(fc);
        }
    }

    // Subsume fragmented corridor boxes inside any unified multi-tier graphic envelope (`25.1.2`)
    // when a corridor contains graphic tiers taller/wider than a single flowchart row (`fc`),
    // keeping `flowchart_cluster_boxes` tight bounds when they already match a single-row diagram.
    let mut active_pre_padded_unions: Vec<NormalizedBBox> = Vec::new();
    for &(union_box, corridor_top, cap) in &corridor_union_boxes {
        let matched_fc = merged_boxes.iter().any(|mb| {
            flowchart_cluster_boxes.iter().any(|fc| fc.iou(mb) >= 0.45)
                && union_box.y0 >= fc_margin_min_y(mb, 0.015, corridor_top)
                && (union_box.height() - mb.height()).abs() <= 0.018
                && (union_box.width() - mb.width()).abs() <= 0.025
        });
        let single_enclosing_existing = {
            let mut in_corr_count = 0usize;
            let mut encloses = false;
            for mb in &merged_boxes {
                let cy = (mb.y0 + mb.y1) * 0.5;
                let cx = (mb.x0 + mb.x1) * 0.5;
                if cy >= corridor_top - 0.01
                    && cy <= cap.y0 + 0.01
                    && cx >= union_box.x0 - 0.08
                    && cx <= union_box.x1 + 0.08
                {
                    in_corr_count += 1;
                    encloses = mb.x0 <= union_box.x0 + 0.008
                        && mb.x1 >= union_box.x1 - 0.008
                        && mb.y0 <= union_box.y0 + 0.008
                        && mb.y1 >= union_box.y1 - 0.008;
                }
            }
            in_corr_count == 1 && encloses
        };
        if matched_fc || single_enclosing_existing {
            continue;
        }
        merged_boxes.retain(|mb| {
            let cy = (mb.y0 + mb.y1) * 0.5;
            let cx = (mb.x0 + mb.x1) * 0.5;
            let in_corr = cy >= corridor_top - 0.01
                && cy <= cap.y0 + 0.01
                && cx >= union_box.x0 - 0.08
                && cx <= union_box.x1 + 0.08;
            !in_corr
        });
        merged_boxes.push(union_box);
        active_pre_padded_unions.push(union_box);
    }

    // Expand any detected figure inside a `Figure X.Y` caption corridor to enclose all
    // internal corridor labels (`Books`, `GitHub`, `Internet data for chatbot`, etc.) down
    // to just above the caption so partial graphic crops never detach lower diagram labels.
    // For tight pixel-detected flowchart clusters, only absorb labels inside/adjacent to the
    // cluster band so unrelated prose/lists above the flowchart cannot stretch its top border.
    for (corridor_top, cap) in &caption_corridors {
        let corridor_labels: Vec<NormalizedBBox> = short_label_boxes
            .iter()
            .copied()
            .filter(|lb| lb.y0 >= *corridor_top - 0.004 && lb.y1 <= cap.y0 - 0.002)
            .collect();
        if corridor_labels.is_empty() {
            continue;
        }
        for mb in &mut merged_boxes {
            let matching_fc = flowchart_cluster_boxes.iter().find(|fc| fc.iou(mb) >= 0.45);
            if mb.y0 >= *corridor_top - 0.015
                && mb.y1 <= cap.y0 + 0.02
                && mb.width() >= 0.15
                && (mb.height() >= 0.06 || matching_fc.is_some())
            {
                let mut nx0 = mb.x0;
                let mut ny0 = mb.y0;
                let mut nx1 = mb.x1;
                let mut ny1 = mb.y1;
                for lb in &corridor_labels {
                    if let Some(fc) = matching_fc {
                        let lc_x = (lb.x0 + lb.x1) * 0.5;
                        let lc_y = (lb.y0 + lb.y1) * 0.5;
                        if lc_y < fc.y0 - 0.015 || lc_x < fc.x0 - 0.04 || lc_x > fc.x1 + 0.04 {
                            continue;
                        }
                        if lb.x0 >= fc.x0 && lb.x1 <= fc.x1 && lb.y0 >= fc.y0 && lb.y1 <= fc.y1 {
                            continue;
                        }
                    }
                    nx0 = nx0.min(lb.x0 - 0.008).max(0.03);
                    ny0 = ny0.min(lb.y0 - 0.006).max(*corridor_top + 0.002);
                    nx1 = nx1.max(lb.x1 + 0.008).min(0.97);
                    ny1 = ny1.max(lb.y1 + 0.008).min(cap.y0 - 0.004);
                }
                if ny1 > ny0 + 0.04 && nx1 > nx0 + 0.08 {
                    if let Ok(expanded) = NormalizedBBox::new(nx0, ny0, nx1, ny1) {
                        if !is_full_page_scan_bbox(&expanded) {
                            *mb = expanded;
                        }
                    }
                }
            }
        }
    }

    // Caption-corridor label-anchored fallback: when a `Figure X.Y` caption has `>= 2` short
    // isolated diagram labels floating in the open corridor directly above it (e.g. faint gray
    // Venn circles whose 1px lines fall below global ink threshold), synthesize the enclosing
    // corridor bbox around those labels so the intact diagram is cropped and labels absorbed.
    let mut caption_fallback_boxes: Vec<NormalizedBBox> = Vec::new();
    for cap in &caption_boxes {
        let already_covered = merged_boxes.iter().any(|b| {
            b.y1 <= cap.y0 + 0.03
                && b.y0 >= (cap.y0 - 0.55).max(0.0)
                && b.width() >= 0.15
                && (b.height() >= 0.08
                    || flowchart_cluster_boxes.iter().any(|fc| fc.iou(b) >= 0.45))
        });
        if already_covered {
            continue;
        }
        let corridor_top = confirmed_excluded_boxes
            .iter()
            .filter(|eb| eb.y1 <= cap.y0 - 0.03)
            .map(|eb| eb.y1)
            .fold(0.03f32, f32::max);
        let corridor_labels: Vec<NormalizedBBox> = short_label_boxes
            .iter()
            .copied()
            .filter(|lb| lb.y0 >= corridor_top && lb.y1 <= cap.y0)
            .collect();
        if corridor_labels.len() >= 2 {
            let mut ux0 = 1.0f32;
            let mut uy0 = 1.0f32;
            let mut ux1 = 0.0f32;
            let mut uy1 = 0.0f32;
            for lb in &corridor_labels {
                ux0 = ux0.min(lb.x0);
                uy0 = uy0.min(lb.y0);
                ux1 = ux1.max(lb.x1);
                uy1 = uy1.max(lb.y1);
            }
            let pad_x = ((ux1 - ux0) * 0.45).clamp(0.08, 0.18);
            let pad_y_top = ((uy1 - uy0) * 0.25).clamp(0.03, 0.07);
            let pad_y_bot = ((uy1 - uy0) * 0.40).clamp(0.04, 0.12);
            let bx0 = (ux0 - pad_x).clamp(0.06, 0.90);
            let bx1 = (ux1 + pad_x).clamp(bx0 + 0.15, 0.94);
            let by0 = (uy0 - pad_y_top)
                .max(corridor_top + 0.005)
                .clamp(0.03, 0.90);
            let by1 = (uy1 + pad_y_bot).min(cap.y0 - 0.006).max(by0 + 0.08);
            if by1 > by0 + 0.06 && bx1 > bx0 + 0.12 {
                if let Ok(fb) = NormalizedBBox::new(bx0, by0, bx1, by1) {
                    if !is_full_page_scan_bbox(&fb) {
                        caption_fallback_boxes.push(fb);
                        merged_boxes.push(fb);
                    }
                }
            }
        }
    }

    // Deduplicate/union any overlapping `merged_boxes` (including caption-fallback boxes)
    // so a multi-part flowchart (e.g. Page 13 Figure 1.8) is emitted ONCE, never duplicated!
    if merged_boxes.len() >= 2 {
        let mut deduped: Vec<NormalizedBBox> = Vec::with_capacity(merged_boxes.len());
        for cand in merged_boxes {
            if let Some(existing) = deduped.iter_mut().find(|e| {
                let ix0 = e.x0.max(cand.x0);
                let iy0 = e.y0.max(cand.y0);
                let ix1 = e.x1.min(cand.x1);
                let iy1 = e.y1.min(cand.y1);
                if ix1 <= ix0 || iy1 <= iy0 {
                    return false;
                }
                let inter = (ix1 - ix0) * (iy1 - iy0);
                let min_area = (e.width() * e.height())
                    .min(cand.width() * cand.height())
                    .max(1e-6);
                e.iou(&cand) >= 0.30 || (inter / min_area) >= 0.55
            }) {
                if let Ok(u) = if let Some(&fc) = flowchart_cluster_boxes
                    .iter()
                    .find(|fc| fc.iou(existing) >= 0.45 || fc.iou(&cand) >= 0.45)
                {
                    let base = if flowchart_cluster_boxes.contains(existing) {
                        *existing
                    } else if flowchart_cluster_boxes.contains(&cand) {
                        cand
                    } else {
                        fc
                    };
                    // Keep pixel-exact flowchart bounds instead of bloating them with coarse `grid` dilation margins.
                    let _ = base;
                    Ok(fc)
                } else {
                    NormalizedBBox::new(
                        existing.x0.min(cand.x0),
                        existing.y0.min(cand.y0),
                        existing.x1.max(cand.x1),
                        existing.y1.max(cand.y1),
                    )
                } {
                    if !is_full_page_scan_bbox(&u) {
                        *existing = u;
                    }
                }
            } else {
                deduped.push(cand);
            }
        }
        merged_boxes = deduped;
    }

    let remaining_figure_slots = config.max_figures_per_page.saturating_sub(preserved.len());
    for raw_bbox in merged_boxes.into_iter().take(remaining_figure_slots) {
        cancel.check("diagram_crop_item")?;
        let is_caption_fallback = caption_fallback_boxes.contains(&raw_bbox);
        // Strictly clamp raw candidate edges out of confirmed prose/caption corridors so zero
        // neighboring body text lines bleed into cropped figures (`15.1.2`).
        let trimmed_bbox =
            clamp_box_away_from_excluded(&raw_bbox, &confirmed_excluded_boxes, &caption_boxes)?;
        if is_full_page_scan_bbox(&trimmed_bbox)
            || trimmed_bbox.width() < 0.04
            || trimmed_bbox.height() < 0.02
        {
            continue;
        }
        let raw_area = (trimmed_bbox.width() * trimmed_bbox.height()).max(1e-6);
        let max_text_coverage = confirmed_excluded_boxes
            .iter()
            .map(|eb| {
                let ix0 = trimmed_bbox.x0.max(eb.x0);
                let iy0 = trimmed_bbox.y0.max(eb.y0);
                let ix1 = trimmed_bbox.x1.min(eb.x1);
                let iy1 = trimmed_bbox.y1.min(eb.y1);
                if ix1 > ix0 && iy1 > iy0 {
                    ((ix1 - ix0) * (iy1 - iy0)) / raw_area
                } else {
                    0.0
                }
            })
            .fold(0.0f32, f32::max);
        let in_prose_band_sliver = !is_caption_fallback
            && (trimmed_bbox.height() < 0.09 || trimmed_bbox.width() < 0.25)
            && !caption_boxes.iter().any(|cap| {
                trimmed_bbox.y1 <= cap.y0 + 0.02 && trimmed_bbox.y0 >= (cap.y0 - 0.45).max(0.0)
            })
            && confirmed_excluded_boxes.iter().any(|eb| {
                let y_ov = (trimmed_bbox.y1.min(eb.y1) - trimmed_bbox.y0.max(eb.y0)).max(0.0);
                eb.width() >= 0.45 && y_ov >= trimmed_bbox.height() * 0.45
            });
        let is_neural_hint = neural_hint_boxes
            .iter()
            .any(|hb| hb.iou(&trimmed_bbox) >= 0.35);
        let min_ink_cells = if is_neural_hint { 4 } else { 10 };
        let overlapping_prose_blocks = confirmed_excluded_boxes
            .iter()
            .filter(|eb| {
                let ix0 = trimmed_bbox.x0.max(eb.x0);
                let iy0 = trimmed_bbox.y0.max(eb.y0);
                let ix1 = trimmed_bbox.x1.min(eb.x1);
                let iy1 = trimmed_bbox.y1.min(eb.y1);
                ix1 > ix0 && iy1 > iy0 && (((ix1 - ix0) * (iy1 - iy0)) / raw_area) >= 0.04
            })
            .count();
        if max_text_coverage >= 0.12
            || (!is_caption_fallback
                && !is_neural_hint
                && overlapping_prose_blocks >= 2
                && max_text_coverage >= 0.06)
            || in_prose_band_sliver
            || confirmed_excluded_boxes
                .iter()
                .any(|eb| eb.iou(&trimmed_bbox) >= config.max_figure_text_overlap_iou)
            || (!is_caption_fallback
                && count_non_text_ink_in_box(&grid, &all_text_mask, gw, gh, &trimmed_bbox)
                    < min_ink_cells)
        {
            continue;
        }

        let is_flowchart_cluster = flowchart_cluster_boxes
            .iter()
            .any(|fc| fc.iou(&trimmed_bbox) >= 0.45);
        // Enforce hard upward corridor ceiling for every figure inside a `Figure X.Y` caption
        // corridor so it can never cross normal-width prose or sequential numbered lists (`20.1.2`).
        let mut final_trimmed = trimmed_bbox;
        for &(corridor_top, cap) in &caption_corridors {
            let cy = (final_trimmed.y0 + final_trimmed.y1) * 0.5;
            if cy < cap.y0
                && final_trimmed.y1 <= cap.y0 + 0.025
                && final_trimmed.y0 < corridor_top + 0.002
            {
                let ny0 = (corridor_top + 0.002).min(final_trimmed.y1 - 0.015);
                if ny0 > final_trimmed.y0 && final_trimmed.y1 > ny0 + 0.015 {
                    if let Ok(clamped) = NormalizedBBox::new(
                        final_trimmed.x0,
                        ny0,
                        final_trimmed.x1,
                        final_trimmed.y1,
                    ) {
                        final_trimmed = clamped;
                    }
                }
            }
        }
        let trimmed_bbox = final_trimmed;
        let is_pre_padded_union = active_pre_padded_unions
            .iter()
            .any(|ub| ub.iou(&trimmed_bbox) >= 0.85);
        let pad_frac = if is_pre_padded_union {
            0.0
        } else if is_flowchart_cluster {
            (config.crop_padding_frac * 0.12).min(0.0015)
        } else if is_neural_hint {
            (config.crop_padding_frac * 0.25).min(0.003)
        } else {
            config.crop_padding_frac
        };
        let padded_crop = if pad_frac <= 0.0 {
            trimmed_bbox
        } else {
            pad_without_clipping(&trimmed_bbox, pad_frac, &confirmed_excluded_boxes)?
        };
        if is_full_page_scan_bbox(&padded_crop) {
            continue;
        }
        // Crop strictly using top-left [0.0..1.0] normalized pixel coordinates on `page_image`.
        let cropped = crop_image_to_bounds(page_image, &padded_crop, cancel)?;
        let restored = restore_cropped_figure_background(&cropped, cancel)?;
        let png_bytes = encode_image_bytes(&restored, ImageFormatKind::Png, 95)?;
        let stored = blob_store.put_bytes(&png_bytes, limits)?;
        let canonical_ref = format!("sha256:{}", stored.sha256);

        let ir_bbox = to_ir_box(padded_crop);
        let next_ord = u32::try_from(page.blocks.len()).unwrap_or(u32::MAX);
        page.blocks.push(BlockIr {
            reading_order: next_ord,
            bbox: ir_bbox,
            confidence: Confidence::new(0.88)?,
            provenance: Provenance::InferredLayout,
            kind: BlockKind::Figure {
                blob_ref: canonical_ref.clone(),
            },
            lines: Vec::new(),
        });

        preserved.push(PreservedFigure {
            blob_ref: canonical_ref,
            sha256: stored.sha256,
            mime_type: "image/png".to_string(),
            page_index,
            bbox: ir_bbox,
            width_px: cropped.width,
            height_px: cropped.height,
            cropped_diagram: true,
            provenance: Provenance::InferredLayout,
            confidence: Confidence::new(0.88)?,
        });
    }

    absorb_internal_figure_labels(&mut page.blocks);
    Ok(preserved)
}

/// Removes standalone OCR/inferred label blocks (e.g., `"Artificial Intelligence"`,
/// `"Discriminative"`, node names, axis ticks) whose centers or majority area sit inside an
/// emitted [`BlockKind::Figure`] image so clean reconstructed pages do not duplicate internal
/// diagram labels outside the graphic, then sorts and re-indexes `blocks` in top-to-bottom
/// reading order (`6.1.1`, `15.2.2`).
pub fn absorb_internal_figure_labels(blocks: &mut Vec<BlockIr>) {
    let removed = suppress_text_blocks_inside_figures(blocks);
    if removed == 0 {
        sort_and_index_blocks(blocks);
    }
}

/// Normalizes every `BlockKind::Table` in `doc` so cell spans (`row_span`/`col_span`) fit cleanly
/// inside `(rows, cols)`, no cells collide, outer block bounds never clip child text spans, and
/// normalized proportional column widths / row heights sum cleanly to `1.0`.
fn normalize_single_table_block(
    page_index: PageIndex,
    blk: &mut BlockIr,
    config: &PreserveMediaConfig,
) -> DocIntelResult<Option<PreservedTableDescriptor>> {
    let BlockKind::Table {
        rows, cols, cells, ..
    } = &mut blk.kind
    else {
        return Ok(None);
    };
    if *rows == 0 || *cols == 0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_IR_TABLE_DIMS",
            "table rows and cols must be >= 1",
        ));
    }

    let r_cnt = usize::try_from(*rows).unwrap_or(1);
    let c_cnt = usize::try_from(*cols).unwrap_or(1);
    let mut occupied = vec![vec![false; c_cnt]; r_cnt];
    let mut cleaned_cells: Vec<TableCell> = Vec::with_capacity(cells.len());

    cells.sort_by_key(|c| (c.row, c.col));
    for mut cell in std::mem::take(cells) {
        if cell.row >= *rows || cell.col >= *cols {
            continue;
        }
        cell.row_span = cell.row_span.max(1).min(*rows - cell.row);
        cell.col_span = cell.col_span.max(1).min(*cols - cell.col);

        // Trim span if it would collide with an already placed merged cell.
        let mut valid_c_span = 0u32;
        'col_check: for dc in 0..cell.col_span {
            for dr in 0..cell.row_span {
                let rr = (cell.row + dr) as usize;
                let cc = (cell.col + dc) as usize;
                if occupied[rr][cc] {
                    break 'col_check;
                }
            }
            valid_c_span += 1;
        }
        if valid_c_span == 0 {
            continue;
        }
        cell.col_span = valid_c_span;

        for dr in 0..cell.row_span {
            for dc in 0..cell.col_span {
                occupied[(cell.row + dr) as usize][(cell.col + dc) as usize] = true;
            }
        }
        cleaned_cells.push(cell);
    }

    // Expand table outer bbox cleanly inside [0.0, 1.0] so no child span is ever clipped.
    let mut x0 = blk.bbox.x0;
    let mut y0 = blk.bbox.y0;
    let mut x1 = blk.bbox.x1;
    let mut y1 = blk.bbox.y1;
    let mut merged_cnt = 0usize;
    let mut row0_non_empty = false;

    let mut col_weights = vec![0.0f32; c_cnt];
    let mut row_weights = vec![0.0f32; r_cnt];

    for c in &cleaned_cells {
        if c.row_span > 1 || c.col_span > 1 {
            merged_cnt += 1;
        }
        let cell_text_len: usize = c.spans.iter().map(|s| s.text.trim().chars().count()).sum();
        if c.row == 0 && cell_text_len > 0 {
            row0_non_empty = true;
        }

        // Distribute spatial/character demand across spanned columns/rows.
        let col_share = (cell_text_len.max(1) as f32) / (c.col_span as f32);
        for dc in 0..c.col_span {
            let idx = (c.col + dc) as usize;
            col_weights[idx] = col_weights[idx].max(col_share);
        }

        let mut max_span_h = 0.0f32;
        for sp in &c.spans {
            x0 = x0.min(sp.bbox.x0);
            y0 = y0.min(sp.bbox.y0);
            x1 = x1.max(sp.bbox.x1);
            y1 = y1.max(sp.bbox.y1);
            max_span_h = max_span_h.max(sp.bbox.height());
        }
        let row_demand = (max_span_h * 1.4).max(0.02) / (c.row_span as f32);
        for dr in 0..c.row_span {
            let idx = (c.row + dr) as usize;
            row_weights[idx] = row_weights[idx].max(row_demand);
        }
    }

    blk.bbox = NormalizedBBox::new(
        x0.clamp(0.0, 1.0),
        y0.clamp(0.0, 1.0),
        x1.clamp(0.0, 1.0),
        y1.clamp(0.0, 1.0),
    )?;

    let col_widths_frac =
        normalize_weights_with_floor(&col_weights, config.min_table_col_width_frac);
    let row_heights_frac =
        normalize_weights_with_floor(&row_weights, config.min_table_row_height_frac);

    let has_header_row = *rows >= 2 && row0_non_empty;
    let cell_count = cleaned_cells.len();
    *cells = cleaned_cells;

    Ok(Some(PreservedTableDescriptor {
        page_index,
        reading_order: blk.reading_order,
        bbox: blk.bbox,
        rows: *rows,
        cols: *cols,
        has_header_row,
        col_widths_frac,
        row_heights_frac,
        cell_count,
        merged_cell_count: merged_cnt,
        provenance: blk.provenance,
    }))
}

fn is_explicit_table_caption_text(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.to_ascii_lowercase().starts_with("table ") && trimmed.len() <= 160
}

fn is_table_caption_text_prefix(text: &str) -> bool {
    is_explicit_table_caption_text(text) || is_figure_caption_text(text.trim_start())
}

fn map_table_axis_edges(
    edges: &[f32],
    ortho_mid: f32,
    is_vertical_axis: bool,
    gt_opt: Option<&PageGeometryTransform>,
) -> Vec<f32> {
    let mut mapped: Vec<f32> = edges
        .iter()
        .map(|&v| match gt_opt {
            Some(gt) => {
                let (px, py) = if is_vertical_axis {
                    (f64::from(ortho_mid), f64::from(v))
                } else {
                    (f64::from(v), f64::from(ortho_mid))
                };
                gt.crop_to_post_deskew_norm
                    .transform_point(px, py)
                    .map(|(mx, my)| {
                        let out = if is_vertical_axis { my } else { mx };
                        (out as f32).clamp(0.0, 1.0)
                    })
                    .unwrap_or_else(|| v.clamp(0.0, 1.0))
            }
            None => v.clamp(0.0, 1.0),
        })
        .collect();
    for i in 1..mapped.len() {
        if mapped[i] <= mapped[i - 1] {
            mapped[i] = (mapped[i - 1] + 1e-4).min(1.0);
        }
    }
    mapped
}

fn push_ir_spans_as_ocr_words(
    spans: &[docintel_types::ir::TextSpan],
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
    out: &mut Vec<OcrWord>,
) {
    for sp in spans {
        let t = sp.text.trim();
        if t.is_empty() {
            continue;
        }
        out.push(OcrWord {
            text: t.to_string(),
            bbox: to_crop_box(sp.bbox),
            confidence: sp.confidence,
            uncertain: sp.confidence.value() < 0.72,
            handwriting_suspected: sp.is_handwritten,
            provenance: sp.provenance,
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_neighbor_lines_for_table_roi(
    blocks: &[BlockIr],
    skip_blk_idx: Option<usize>,
    search_crop_bbox: NormalizedBBox,
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
    crop_lines: &mut Vec<OcrLine>,
    line_origin: &mut Vec<Option<(usize, usize)>>,
    next_order: &mut u32,
) {
    for (other_idx, other_blk) in blocks.iter().enumerate() {
        if skip_blk_idx == Some(other_idx)
            || matches!(
                other_blk.kind,
                BlockKind::Table { .. } | BlockKind::Figure { .. } | BlockKind::HeaderFooter { .. }
            )
        {
            continue;
        }
        let full_txt = extract_block_text(other_blk);
        if is_table_caption_text_prefix(&full_txt) {
            continue;
        }
        let other_crop = to_crop_box(other_blk.bbox);
        if other_crop.x1 < search_crop_bbox.x0
            || other_crop.x0 > search_crop_bbox.x1
            || other_crop.y1 < search_crop_bbox.y0
            || other_crop.y0 > search_crop_bbox.y1
        {
            continue;
        }
        if other_blk.lines.is_empty() {
            let block_spans: Vec<&docintel_types::ir::TextSpan> = match &other_blk.kind {
                BlockKind::Paragraph { spans }
                | BlockKind::Heading { spans, .. }
                | BlockKind::ListItem { spans, .. } => spans.iter().collect(),
                _ => Vec::new(),
            };
            if block_spans.is_empty() {
                continue;
            }
            let owned_spans: Vec<docintel_types::ir::TextSpan> =
                block_spans.into_iter().cloned().collect();
            let mut words = Vec::with_capacity(owned_spans.len());
            push_ir_spans_as_ocr_words(&owned_spans, to_crop_box, &mut words);
            if !words.is_empty() {
                crop_lines.push(OcrLine {
                    text: full_txt,
                    words,
                    bbox: other_crop,
                    confidence: other_blk.confidence,
                    reading_order: *next_order,
                    uncertain: false,
                });
                line_origin.push(Some((other_idx, usize::MAX)));
                *next_order = next_order.saturating_add(1);
            }
        } else {
            for (ln_idx, ln) in other_blk.lines.iter().enumerate() {
                let ln_crop = to_crop_box(ln.bbox);
                let lc_x = (ln_crop.x0 + ln_crop.x1) * 0.5;
                let lc_y = (ln_crop.y0 + ln_crop.y1) * 0.5;
                if lc_x < search_crop_bbox.x0
                    || lc_x > search_crop_bbox.x1
                    || lc_y < search_crop_bbox.y0
                    || lc_y > search_crop_bbox.y1
                {
                    continue;
                }
                let ln_txt: String = ln
                    .spans
                    .iter()
                    .map(|s| s.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if ln_txt.is_empty() || is_table_caption_text_prefix(&ln_txt) {
                    continue;
                }
                let mut words = Vec::with_capacity(ln.spans.len());
                push_ir_spans_as_ocr_words(&ln.spans, to_crop_box, &mut words);
                if words.is_empty() {
                    continue;
                }
                crop_lines.push(OcrLine {
                    text: ln_txt,
                    words,
                    bbox: ln_crop,
                    confidence: ln.confidence,
                    reading_order: *next_order,
                    uncertain: false,
                });
                line_origin.push(Some((other_idx, ln_idx)));
                *next_order = next_order.saturating_add(1);
            }
        }
    }
}

fn build_refined_ir_table_block_data(
    refined: &docintel_ocr::ExtractedTable,
    gt_opt: Option<&PageGeometryTransform>,
    to_ir_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
) -> (NormalizedBBox, BlockKind) {
    let crop_mid_x = (refined.bbox.x0 + refined.bbox.x1) * 0.5;
    let crop_mid_y = (refined.bbox.y0 + refined.bbox.y1) * 0.5;
    let ir_bbox = to_ir_box(refined.bbox);
    let ir_row_y = map_table_axis_edges(&refined.row_y, crop_mid_x, true, gt_opt);
    let ir_col_x = map_table_axis_edges(&refined.col_x, crop_mid_y, false, gt_opt);
    let ir_cells: Vec<TableCell> = refined
        .cells
        .iter()
        .map(|c| {
            let spans = if c.words.is_empty() && !c.text.is_empty() {
                vec![docintel_types::ir::TextSpan {
                    text: c.text.clone(),
                    bbox: to_ir_box(c.bbox),
                    confidence: c.confidence,
                    provenance: refined.provenance,
                    is_handwritten: false,
                }]
            } else {
                c.words
                    .iter()
                    .map(|w| docintel_types::ir::TextSpan {
                        text: w.text.clone(),
                        bbox: to_ir_box(w.bbox),
                        confidence: w.confidence,
                        provenance: w.provenance,
                        is_handwritten: w.handwriting_suspected,
                    })
                    .collect()
            };
            TableCell {
                row: c.row,
                col: c.col,
                row_span: c.row_span.max(1),
                col_span: c.col_span.max(1),
                spans,
            }
        })
        .collect();

    (
        ir_bbox,
        BlockKind::Table {
            rows: refined.rows,
            cols: refined.cols,
            cells: ir_cells,
            has_explicit_borders: refined.has_explicit_borders || refined.has_borders,
            header_fill_rgb: refined.header_fill_rgb,
            row_y: ir_row_y,
            col_x: ir_col_x,
        },
    )
}

fn refine_page_tables_with_stream_a(
    page: &mut docintel_types::ir::PageIr,
    raster: &ImageBuffer,
    gt_opt: Option<&PageGeometryTransform>,
    cancel: &CancelToken,
) -> DocIntelResult<()> {
    let to_crop_box = |b: NormalizedBBox| -> NormalizedBBox {
        match gt_opt {
            Some(gt) => {
                PageGeometryTransform::map_bbox_with_matrix(b, &gt.post_deskew_to_crop_norm)
                    .unwrap_or(b)
            }
            None => b,
        }
    };
    let to_ir_box = |b: NormalizedBBox| -> NormalizedBBox {
        match gt_opt {
            Some(gt) => {
                PageGeometryTransform::map_bbox_with_matrix(b, &gt.crop_to_post_deskew_norm)
                    .unwrap_or(b)
            }
            None => b,
        }
    };

    let table_indices: Vec<usize> = page
        .blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, blk)| matches!(blk.kind, BlockKind::Table { .. }).then_some(idx))
        .collect();

    let table_cfg = TableConfig::default();
    let mut consumed_neighbor_lines: Vec<(usize, usize)> = Vec::new();
    let mut absorbed_neighbor_whole_blocks: BTreeSet<usize> = BTreeSet::new();
    let mut covered_table_crops: Vec<NormalizedBBox> = Vec::new();

    for (tbl_ordinal, &tbl_blk_idx) in table_indices.iter().enumerate() {
        cancel.check("normalize_tables_refine_block")?;
        let (orig_tbl_bbox, cell_spans_snapshot) = {
            let blk = &page.blocks[tbl_blk_idx];
            let BlockKind::Table { cells, .. } = &blk.kind else {
                continue;
            };
            let spans: Vec<(NormalizedBBox, Vec<docintel_types::ir::TextSpan>)> = cells
                .iter()
                .map(|c| {
                    let mut ux0 = 1.0f32;
                    let mut uy0 = 1.0f32;
                    let mut ux1 = 0.0f32;
                    let mut uy1 = 0.0f32;
                    for sp in &c.spans {
                        let cb = to_crop_box(sp.bbox);
                        ux0 = ux0.min(cb.x0);
                        uy0 = uy0.min(cb.y0);
                        ux1 = ux1.max(cb.x1);
                        uy1 = uy1.max(cb.y1);
                    }
                    let cb = if ux1 > ux0 && uy1 > uy0 {
                        NormalizedBBox::new(ux0, uy0, ux1, uy1)
                            .unwrap_or_else(|_| to_crop_box(blk.bbox))
                    } else {
                        to_crop_box(blk.bbox)
                    };
                    (cb, c.spans.clone())
                })
                .collect();
            (to_crop_box(blk.bbox), spans)
        };

        let mut sx0 = orig_tbl_bbox.x0;
        let mut sy0 = orig_tbl_bbox.y0;
        let mut sx1 = orig_tbl_bbox.x1;
        let mut sy1 = orig_tbl_bbox.y1;
        for (cb, _) in &cell_spans_snapshot {
            sx0 = sx0.min(cb.x0);
            sy0 = sy0.min(cb.y0);
            sx1 = sx1.max(cb.x1);
            sy1 = sy1.max(cb.y1);
        }
        let search_crop_bbox = NormalizedBBox::new(
            (sx0 - 0.020).clamp(0.0, 0.96),
            (sy0 - 0.030).clamp(0.0, 0.96),
            (sx1 + 0.020).clamp(0.04, 1.0),
            (sy1 + 0.030).clamp(0.04, 1.0),
        )?;

        let mut crop_lines: Vec<OcrLine> = Vec::new();
        let mut line_origin: Vec<Option<(usize, usize)>> = Vec::new();
        let mut next_order = 0u32;

        for (cb, spans) in &cell_spans_snapshot {
            let mut ocr_words: Vec<OcrWord> = Vec::with_capacity(spans.len());
            let mut joined = String::new();
            let mut conf_sum = 0.0f64;
            push_ir_spans_as_ocr_words(spans, &to_crop_box, &mut ocr_words);
            for w in &ocr_words {
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(&w.text);
                conf_sum += f64::from(w.confidence.value());
            }
            if ocr_words.is_empty() {
                continue;
            }
            let avg_conf =
                Confidence::new((conf_sum / (ocr_words.len() as f64)).clamp(0.0, 1.0) as f32)?;
            let unc = ocr_words.iter().any(|w| w.uncertain);
            crop_lines.push(OcrLine {
                text: joined,
                words: ocr_words,
                bbox: *cb,
                confidence: avg_conf,
                reading_order: next_order,
                uncertain: unc,
            });
            line_origin.push(None);
            next_order = next_order.saturating_add(1);
        }

        collect_neighbor_lines_for_table_roi(
            &page.blocks,
            Some(tbl_blk_idx),
            search_crop_bbox,
            &to_crop_box,
            &mut crop_lines,
            &mut line_origin,
            &mut next_order,
        );

        let Some((refined, consumed)) = refine_table_from_visual_stream(
            raster,
            search_crop_bbox,
            &crop_lines,
            false,
            tbl_ordinal,
            &table_cfg,
            cancel,
        )?
        else {
            covered_table_crops.push(orig_tbl_bbox);
            continue;
        };

        if refined.rows < 2 || refined.cols < 2 || refined.cells.is_empty() {
            covered_table_crops.push(orig_tbl_bbox);
            continue;
        }

        for line_idx in &consumed {
            if let Some(Some((other_idx, ln_idx))) = line_origin.get(*line_idx) {
                if *ln_idx == usize::MAX {
                    absorbed_neighbor_whole_blocks.insert(*other_idx);
                } else {
                    consumed_neighbor_lines.push((*other_idx, *ln_idx));
                }
            }
        }

        let (ir_bbox, new_kind) = build_refined_ir_table_block_data(&refined, gt_opt, &to_ir_box);
        covered_table_crops.push(refined.bbox);

        if let Some(blk) = page.blocks.get_mut(tbl_blk_idx) {
            blk.bbox = ir_bbox;
            blk.confidence = refined.confidence;
            blk.kind = new_kind;
        }
    }

    // Pass 2: Recover genuine bordered/ruled tables from Stream A that borderless OCR missed
    // completely (e.g., Page 33 `Table 1.4` split into Heading/Paragraph cells), excluding any
    // emitted `BlockKind::Figure` or `Figure`/`Diagram`/`Chart` caption corridor.
    let mut figure_exclusion_crops: Vec<NormalizedBBox> = page
        .blocks
        .iter()
        .filter(|b| matches!(b.kind, BlockKind::Figure { .. }))
        .map(|b| to_crop_box(b.bbox))
        .collect();
    for blk in &page.blocks {
        let txt = extract_block_text(blk);
        if is_figure_caption_text(&txt) && !is_explicit_table_caption_text(&txt) {
            let cap_crop = to_crop_box(blk.bbox);
            let top = (cap_crop.y0 - 0.55).max(0.0);
            if let Ok(corr) = NormalizedBBox::new(0.0, top, 1.0, cap_crop.y1) {
                figure_exclusion_crops.push(corr);
            }
        }
    }

    let mut candidate_rois: Vec<NormalizedBBox> = Vec::new();
    for blk in &page.blocks {
        let txt = extract_block_text(blk);
        if !is_explicit_table_caption_text(&txt) {
            continue;
        }
        let cap_crop = to_crop_box(blk.bbox);
        let already_covered = covered_table_crops
            .iter()
            .any(|tc| tc.y1 <= cap_crop.y0 + 0.03 && tc.y0 >= (cap_crop.y0 - 0.60).max(0.0));
        if already_covered {
            continue;
        }
        let floor_y = page
            .blocks
            .iter()
            .filter(|b| !matches!(b.kind, BlockKind::HeaderFooter { .. }))
            .map(|b| to_crop_box(b.bbox))
            .filter(|cb| cb.y1 <= cap_crop.y0 - 0.005)
            .filter(|cb| cb.y0 >= (cap_crop.y0 - 0.65).max(0.0) && cb.y1 <= cap_crop.y0 + 0.01)
            .fold(0.02f32, |acc, cb| acc.min(cb.y0));
        if let Ok(roi) = NormalizedBBox::new(
            0.02,
            (floor_y - 0.025).clamp(0.01, cap_crop.y0),
            0.98,
            (cap_crop.y0 + 0.008).clamp(0.04, 0.99),
        ) {
            candidate_rois.push(roi);
        }
    }

    if table_indices.is_empty() && candidate_rois.is_empty() {
        let mut min_y = 1.0f32;
        let mut max_y = 0.0f32;
        for blk in &page.blocks {
            if matches!(
                blk.kind,
                BlockKind::Figure { .. } | BlockKind::HeaderFooter { .. }
            ) {
                continue;
            }
            let cb = to_crop_box(blk.bbox);
            let cy = (cb.y0 + cb.y1) * 0.5;
            if figure_exclusion_crops
                .iter()
                .any(|fc| cy >= fc.y0 && cy <= fc.y1)
            {
                continue;
            }
            min_y = min_y.min(cb.y0);
            max_y = max_y.max(cb.y1);
        }
        if max_y > min_y + 0.08 {
            if let Ok(roi) = NormalizedBBox::new(
                0.02,
                (min_y - 0.025).clamp(0.01, 0.94),
                0.98,
                (max_y + 0.025).clamp(0.06, 0.99),
            ) {
                candidate_rois.push(roi);
            }
        }
    }

    let mut new_table_blocks: Vec<BlockIr> = Vec::new();
    for (roi_ord, search_crop_bbox) in candidate_rois.into_iter().enumerate() {
        cancel.check("normalize_tables_pass2_roi")?;
        let mut crop_lines: Vec<OcrLine> = Vec::new();
        let mut line_origin: Vec<Option<(usize, usize)>> = Vec::new();
        let mut next_order = 0u32;
        collect_neighbor_lines_for_table_roi(
            &page.blocks,
            None,
            search_crop_bbox,
            &to_crop_box,
            &mut crop_lines,
            &mut line_origin,
            &mut next_order,
        );
        if crop_lines.len() < 4 {
            continue;
        }
        let tbl_ordinal = table_indices.len() + roi_ord;
        let Some((refined, consumed)) = refine_table_from_visual_stream(
            raster,
            search_crop_bbox,
            &crop_lines,
            false,
            tbl_ordinal,
            &table_cfg,
            cancel,
        )?
        else {
            continue;
        };
        if refined.rows < 2 || refined.cols < 2 || consumed.len() < 2 {
            continue;
        }
        let r_cx = (refined.bbox.x0 + refined.bbox.x1) * 0.5;
        let r_cy = (refined.bbox.y0 + refined.bbox.y1) * 0.5;
        let inside_fig = figure_exclusion_crops
            .iter()
            .any(|fc| r_cx >= fc.x0 && r_cx <= fc.x1 && r_cy >= fc.y0 && r_cy <= fc.y1);
        let overlaps_existing = covered_table_crops
            .iter()
            .any(|tc| tc.iou(&refined.bbox) >= 0.25);
        if inside_fig || overlaps_existing {
            continue;
        }

        for line_idx in &consumed {
            if let Some(Some((other_idx, ln_idx))) = line_origin.get(*line_idx) {
                if *ln_idx == usize::MAX {
                    absorbed_neighbor_whole_blocks.insert(*other_idx);
                } else {
                    consumed_neighbor_lines.push((*other_idx, *ln_idx));
                }
            }
        }

        let (ir_bbox, new_kind) = build_refined_ir_table_block_data(&refined, gt_opt, &to_ir_box);
        covered_table_crops.push(refined.bbox);
        new_table_blocks.push(BlockIr {
            reading_order: 0,
            bbox: ir_bbox,
            confidence: refined.confidence,
            provenance: refined.provenance,
            kind: new_kind,
            lines: Vec::new(),
        });
    }

    if !new_table_blocks.is_empty()
        || !absorbed_neighbor_whole_blocks.is_empty()
        || !consumed_neighbor_lines.is_empty()
    {
        let mut retained = Vec::with_capacity(page.blocks.len() + new_table_blocks.len());
        for (idx, mut blk) in std::mem::take(&mut page.blocks).into_iter().enumerate() {
            if absorbed_neighbor_whole_blocks.contains(&idx) {
                continue;
            }
            let drop_lines: BTreeSet<usize> = consumed_neighbor_lines
                .iter()
                .filter_map(|&(b_i, l_i)| (b_i == idx).then_some(l_i))
                .collect();
            if !drop_lines.is_empty() && !blk.lines.is_empty() {
                blk.lines = blk
                    .lines
                    .into_iter()
                    .enumerate()
                    .filter_map(|(l_i, ln)| (!drop_lines.contains(&l_i)).then_some(ln))
                    .collect();
                if blk.lines.is_empty() {
                    continue;
                }
                let remaining_spans: Vec<docintel_types::ir::TextSpan> = blk
                    .lines
                    .iter()
                    .flat_map(|l| l.spans.iter().cloned())
                    .collect();
                if remaining_spans.is_empty() {
                    continue;
                }
                match &mut blk.kind {
                    BlockKind::Paragraph { spans }
                    | BlockKind::Heading { spans, .. }
                    | BlockKind::ListItem { spans, .. } => *spans = remaining_spans,
                    _ => {}
                }
            }
            retained.push(blk);
        }
        retained.extend(new_table_blocks);
        page.blocks = retained;
        sort_and_index_blocks(&mut page.blocks);
    }

    Ok(())
}

/// Refines every `BlockKind::Table` against its aligned Stream A page raster (`28.1.1`) so
/// bordered/ruled tables recover morphological horizontal/vertical gridlines (`row_y`, `col_x`,
/// `has_explicit_borders`, `header_fill_rgb`) before normalizing cell spans and proportional weights.
pub fn normalize_document_tables_with_rasters(
    doc: &mut DocumentIr,
    page_diagram_sources: &[(PageIndex, ImageBuffer, Option<PageGeometryTransform>)],
    config: &PreserveMediaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedTableDescriptor>> {
    config.validate()?;
    cancel.check("normalize_tables_with_rasters_start")?;
    let mut descriptors = Vec::new();

    for page in &mut doc.pages {
        cancel.check("normalize_tables_with_rasters_page")?;
        if let Some((_, raster, gt_opt)) = page_diagram_sources
            .iter()
            .find(|(pidx, _, _)| *pidx == page.index)
        {
            refine_page_tables_with_stream_a(page, raster, gt_opt.as_ref(), cancel)?;
        }
        for blk in &mut page.blocks {
            if let Some(desc) = normalize_single_table_block(page.index, blk, config)? {
                descriptors.push(desc);
            }
        }
    }

    Ok(descriptors)
}

/// Normalizes every `BlockKind::Table` in `doc` so cell spans (`row_span`/`col_span`) fit cleanly
/// inside `(rows, cols)`, no cells collide, outer block bounds never clip child text spans, and
/// normalized proportional column widths / row heights sum cleanly to `1.0`.
pub fn normalize_document_tables(
    doc: &mut DocumentIr,
    config: &PreserveMediaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedTableDescriptor>> {
    config.validate()?;
    cancel.check("normalize_tables_start")?;
    let mut descriptors = Vec::new();

    for page in &mut doc.pages {
        cancel.check("normalize_tables_page")?;
        for blk in &mut page.blocks {
            if let Some(desc) = normalize_single_table_block(page.index, blk, config)? {
                descriptors.push(desc);
            }
        }
    }

    Ok(descriptors)
}

/// Audits `doc` against `blob_store` confirming zero figure/table clipping, valid non-empty
/// PNG blobs on disk, valid cell bounds, and canonical IR invariants.
pub fn verify_media_and_table_preservation(
    doc: &DocumentIr,
    blob_store: &BlobStore,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<MediaPreservationAudit> {
    cancel.check("verify_media_tables_start")?;
    validate_document_ir(doc, limits)?;

    let mut verified_figures = 0u32;
    let mut verified_tables = 0u32;
    let mut clip_free = true;

    for page in &doc.pages {
        for blk in &page.blocks {
            match &blk.kind {
                BlockKind::Figure { blob_ref } => {
                    let digest = blob_ref
                        .strip_prefix("sha256:")
                        .unwrap_or(blob_ref.as_str());
                    let bytes = blob_store.get_bytes(digest, limits)?;
                    let decoded = decode_image_from_bytes(
                        &bytes,
                        &ImageDecodeOptions::default(),
                        limits,
                        cancel,
                    )?;
                    if decoded.width == 0
                        || decoded.height == 0
                        || blk.bbox.width() <= 0.0
                        || blk.bbox.height() <= 0.0
                    {
                        clip_free = false;
                    }
                    verified_figures = verified_figures.saturating_add(1);
                }
                BlockKind::Table {
                    rows, cols, cells, ..
                } => {
                    verified_tables = verified_tables.saturating_add(1);
                    for cell in cells {
                        if cell.row + cell.row_span > *rows || cell.col + cell.col_span > *cols {
                            clip_free = false;
                        }
                        for sp in &cell.spans {
                            if sp.bbox.x0 + 1e-4 < blk.bbox.x0
                                || sp.bbox.y0 + 1e-4 < blk.bbox.y0
                                || sp.bbox.x1 - 1e-4 > blk.bbox.x1
                                || sp.bbox.y1 - 1e-4 > blk.bbox.y1
                            {
                                clip_free = false;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    Ok(MediaPreservationAudit {
        verified_figures,
        verified_tables,
        clipped_table_boxes_repaired: 0,
        clip_free,
    })
}

fn estimate_paper_luma(gray: &[u8]) -> u8 {
    if gray.is_empty() {
        return 255;
    }
    let step = (gray.len() / 2048).max(1);
    let mut samples: Vec<u8> = gray.iter().step_by(step).copied().collect();
    samples.sort_unstable();
    samples[(samples.len() * 9 / 10).min(samples.len() - 1)]
}

fn extract_block_text(blk: &BlockIr) -> String {
    match &blk.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => spans
            .iter()
            .map(|s| s.text.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        BlockKind::Table { .. } | BlockKind::Formula { .. } | BlockKind::Figure { .. } => {
            String::new()
        }
    }
}

fn is_short_candidate_diagram_label(blk: &BlockIr) -> bool {
    if !matches!(
        blk.kind,
        BlockKind::Heading { .. } | BlockKind::Paragraph { .. }
    ) {
        return false;
    }
    let txt = extract_block_text(blk);
    let trimmed = txt.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > 42
        || trimmed.split_whitespace().count() > 5
        || is_figure_caption_text(trimmed)
    {
        return false;
    }
    if trimmed.starts_with("- ")
        || trimmed.starts_with("• ")
        || trimmed.starts_with("* ")
        || trimmed.ends_with(['.', '?', '!', ';', ':'])
    {
        return false;
    }
    blk.bbox.width() <= 0.38 && blk.bbox.height() <= 0.10
}

fn parse_sequential_list_ordinal(text: &str) -> Option<u32> {
    let trimmed = text.trim_start();
    let digit_end = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digit_end == 0 || digit_end > 2 {
        return None;
    }
    let after = &trimmed[digit_end..];
    if !(after.starts_with(". ") || after.starts_with(") ")) {
        return None;
    }
    let rest = after[2..].trim_start();
    if rest.chars().count() < 2 {
        return None;
    }
    trimmed[..digit_end].parse::<u32>().ok()
}

fn starts_with_bullet_list_marker(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("• ") || trimmed.starts_with("- ") || trimmed.starts_with("* ")
}

#[derive(Debug, Clone, PartialEq)]
struct CorridorWalkResult {
    corridor_top: f32,
    ignored_label_boxes: Vec<NormalizedBBox>,
    halted_by_block_idx: Option<usize>,
}

fn classify_sequential_corridor_lists(
    blocks: &[BlockIr],
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
) -> (Vec<bool>, Vec<bool>) {
    let mut seq_numbered_indices: Vec<(usize, u32, NormalizedBBox)> = Vec::new();
    let mut bullet_candidates: Vec<(usize, f32, usize, f32, usize)> = Vec::new();

    for (idx, blk) in blocks.iter().enumerate() {
        if matches!(blk.kind, BlockKind::Table { .. } | BlockKind::Figure { .. }) {
            continue;
        }
        let crop_bbox = to_crop_box(blk.bbox);
        let txt = extract_block_text(blk);
        if is_figure_caption_text(&txt) {
            continue;
        }
        if let Some(ord) = parse_sequential_list_ordinal(&txt) {
            seq_numbered_indices.push((idx, ord, crop_bbox));
        }
        let is_bullet_text = starts_with_bullet_list_marker(&txt)
            || matches!(blk.kind, BlockKind::ListItem { ordered: false, .. });
        if is_bullet_text {
            let wc = txt.split_whitespace().count();
            bullet_candidates.push((
                idx,
                crop_bbox.x0,
                wc,
                crop_bbox.width(),
                blk.lines.len().max(1),
            ));
        }
    }

    let mut confirmed_numbered = vec![false; blocks.len()];
    for &(idx, ord, _) in &seq_numbered_indices {
        let is_ordered_block =
            matches!(blocks[idx].kind, BlockKind::ListItem { ordered: true, .. });
        let has_seq_neighbor = seq_numbered_indices
            .iter()
            .any(|&(o_idx, o_ord, _)| o_idx != idx && ord.abs_diff(o_ord) <= 2);
        if is_ordered_block || has_seq_neighbor {
            confirmed_numbered[idx] = true;
        }
    }

    let mut confirmed_bulleted = vec![false; blocks.len()];
    for &(idx, x0, wc, w, lc) in &bullet_candidates {
        let has_indent_sibling = bullet_candidates
            .iter()
            .any(|&(o_idx, ox0, _, _, _)| o_idx != idx && (x0 - ox0).abs() <= 0.04);
        if has_indent_sibling || w > 0.40 || (wc > 5 && w >= 0.28) || (lc >= 2 && wc >= 6) {
            confirmed_bulleted[idx] = true;
        }
    }

    (confirmed_numbered, confirmed_bulleted)
}

/// Evaluates whether a single non-caption OCR text line is a short isolated diagram label that
/// upward corridor expansion MUST ignore (`25.1.1`).
fn is_corridor_ignored_label_line(text: &str, line_width_norm: f32) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_figure_caption_text(trimmed) {
        return false;
    }
    let wc = trimmed.split_whitespace().count();
    let ends_sentence = trimmed.ends_with(['.', '?', '!']);
    (line_width_norm < 0.40 || wc <= 4) && !ends_sentence
}

/// Evaluates whether a block halts upward corridor expansion from a `Figure`/`Diagram`/`Chart`
/// caption (`25.1.1`): halts ONLY on tables/formulas/footers, sequential numbered/bulleted lists,
/// any full-width prose line (`width_norm > 0.65`), or a genuine multi-line body paragraph.
fn is_corridor_ceiling_block(
    blk: &BlockIr,
    crop_bbox: NormalizedBBox,
    is_seq_numbered: bool,
    is_seq_bulleted: bool,
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
) -> bool {
    if matches!(
        blk.kind,
        BlockKind::Table { .. } | BlockKind::Formula { .. } | BlockKind::HeaderFooter { .. }
    ) || is_seq_numbered
        || is_seq_bulleted
    {
        return true;
    }
    if matches!(blk.kind, BlockKind::Figure { .. }) {
        return false;
    }
    let txt = extract_block_text(blk);
    let trimmed = txt.trim();
    if trimmed.is_empty() || is_figure_caption_text(trimmed) {
        return false;
    }

    let line_entries: Vec<(NormalizedBBox, String)> = if blk.lines.is_empty() {
        vec![(crop_bbox, trimmed.to_string())]
    } else {
        blk.lines
            .iter()
            .filter_map(|l| {
                let lt = l
                    .spans
                    .iter()
                    .map(|s| s.text.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if lt.trim().is_empty() {
                    None
                } else {
                    Some((to_crop_box(l.bbox), lt))
                }
            })
            .collect()
    };

    if line_entries.is_empty() {
        return false;
    }

    let any_full_width_line = line_entries
        .iter()
        .any(|(lb, lt)| lb.width() > 0.65 && !lt.trim().is_empty());
    if any_full_width_line {
        return true;
    }

    // Multi-line body paragraph check (ignores stacked tiny diagram labels such as `Layer\n0`).
    if line_entries.len() >= 2 {
        let total_words: usize = line_entries
            .iter()
            .map(|(_, lt)| lt.split_whitespace().count())
            .sum();
        let all_ignored = line_entries
            .iter()
            .all(|(lb, lt)| is_corridor_ignored_label_line(lt, lb.width()));
        let any_sentence_end = line_entries
            .iter()
            .any(|(_, lt)| lt.trim().ends_with(['.', '?', '!']));
        let max_line_w = line_entries
            .iter()
            .map(|(lb, _)| lb.width())
            .fold(0.0f32, f32::max);
        if !all_ignored && (total_words >= 6 || any_sentence_end || max_line_w >= 0.40) {
            return true;
        }
    }

    false
}

/// Walks upward through OCR blocks/lines from `cap.y0` ignoring short isolated diagram labels
/// and halting ONLY at full-width prose (`> 0.65`), multi-line body paragraphs, sequential lists,
/// structural non-prose blocks, or the top page margin (`0.03`).
fn walk_upward_from_caption_corridor(
    blocks: &[BlockIr],
    cap: NormalizedBBox,
    confirmed_numbered: &[bool],
    confirmed_bulleted: &[bool],
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
) -> CorridorWalkResult {
    let mut above: Vec<(usize, NormalizedBBox)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, blk)| {
            if matches!(blk.kind, BlockKind::Figure { .. }) {
                return None;
            }
            let txt = extract_block_text(blk);
            if is_figure_caption_text(&txt) {
                return None;
            }
            let cb = to_crop_box(blk.bbox);
            if cb.y1 <= cap.y0 - 0.004 {
                Some((idx, cb))
            } else {
                None
            }
        })
        .collect();

    // Sort bottom-up so the walk literally proceeds upward from `cap.y0`.
    above.sort_by(|a, b| b.1.y1.total_cmp(&a.1.y1));

    let mut ignored_label_boxes = Vec::new();
    for (idx, cb) in above {
        let blk = &blocks[idx];
        if is_corridor_ceiling_block(
            blk,
            cb,
            confirmed_numbered.get(idx).copied().unwrap_or(false),
            confirmed_bulleted.get(idx).copied().unwrap_or(false),
            to_crop_box,
        ) {
            return CorridorWalkResult {
                corridor_top: cb.y1.clamp(0.03, cap.y0 - 0.004),
                ignored_label_boxes,
                halted_by_block_idx: Some(idx),
            };
        }
        ignored_label_boxes.push(cb);
    }

    CorridorWalkResult {
        corridor_top: 0.03,
        ignored_label_boxes,
        halted_by_block_idx: None,
    }
}

fn count_non_text_ink_in_box(
    grid: &[bool],
    all_text_mask: &[bool],
    gw: usize,
    gh: usize,
    bbox: &NormalizedBBox,
) -> usize {
    let gx0 = ((bbox.x0 * gw as f32).floor() as usize).min(gw);
    let gx1 = ((bbox.x1 * gw as f32).ceil() as usize).min(gw);
    let gy0 = ((bbox.y0 * gh as f32).floor() as usize).min(gh);
    let gy1 = ((bbox.y1 * gh as f32).ceil() as usize).min(gh);
    let mut cnt = 0usize;
    for gy in gy0..gy1 {
        let row = gy * gw;
        for gx in gx0..gx1 {
            let idx = row + gx;
            if grid[idx] && !all_text_mask[idx] {
                cnt += 1;
            }
        }
    }
    cnt
}

#[derive(Clone, Copy)]
struct RectGridCellBox {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    comp_id: usize,
}

#[allow(clippy::too_many_arguments)]
fn detect_box_and_arrow_flowcharts_above_captions(
    gray: &[u8],
    img_w: usize,
    img_h: usize,
    paper_luma: u8,
    caption_corridors: &[(f32, NormalizedBBox)],
    full_prose_crop_boxes: &[NormalizedBBox],
    caption_boxes: &[NormalizedBBox],
    config: &PreserveMediaConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<NormalizedBBox>> {
    if caption_corridors.is_empty() || img_w < 32 || img_h < 32 {
        return Ok(Vec::new());
    }
    let stride = if img_w >= 800 { 2 } else { 1 };
    let box_ink_thresh =
        paper_luma.saturating_sub((config.diagram_ink_margin_luma / 2).clamp(10, 26));
    let margin_x0 = (img_w * 3 / 100).max(2);
    let margin_x1 = img_w.saturating_sub(margin_x0);
    if margin_x1 <= margin_x0 + 16 {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    for &(corridor_top, cap) in caption_corridors {
        cancel.check("flowchart_box_arrow_scan")?;
        let y0_norm = corridor_top.max(0.03);
        let y1_norm = (cap.y0 - 0.002).min(0.97);
        if y1_norm <= y0_norm + 0.025 {
            continue;
        }
        let y0_px = ((y0_norm * img_h as f32).floor() as usize).min(img_h - 1);
        let y1_px = ((y1_norm * img_h as f32).ceil() as usize).clamp(y0_px + 1, img_h);
        let bw = (margin_x1 - margin_x0).div_ceil(stride);
        let bh = (y1_px - y0_px).div_ceil(stride);
        if bw < 16 || bh < 8 {
            continue;
        }

        let mut dark = vec![false; bw * bh];
        for by in 0..bh {
            let py_start = y0_px + by * stride;
            let py_end = (py_start + stride).min(y1_px);
            let cy_norm = (py_start as f32 + 0.5 * stride as f32) / img_h as f32;
            for bx in 0..bw {
                let px_start = margin_x0 + bx * stride;
                let px_end = (px_start + stride).min(margin_x1);
                let cx_norm = (px_start as f32 + 0.5 * stride as f32) / img_w as f32;
                if is_inside_excluded(cx_norm, cy_norm, full_prose_crop_boxes, 0.002)
                    || is_inside_excluded(cx_norm, cy_norm, caption_boxes, 0.002)
                {
                    continue;
                }
                'cell: for py in py_start..py_end {
                    let row = py * img_w;
                    for px in px_start..px_end {
                        if gray[row + px] < box_ink_thresh {
                            dark[by * bw + bx] = true;
                            break 'cell;
                        }
                    }
                }
            }
        }

        // Seal 1-cell (<= 2px) anti-aliased gaps along thin rectangle borders without merging
        // distant regions, using a local copy for connected-component trace while measuring wall
        // coverage cleanly against `dark`.
        let mut dark_closed = dark.clone();
        for by in 1..(bh - 1) {
            for bx in 1..(bw - 1) {
                let idx = by * bw + bx;
                if !dark[idx]
                    && ((dark[idx - 1] && dark[idx + 1]) || (dark[idx - bw] && dark[idx + bw]))
                {
                    dark_closed[idx] = true;
                }
            }
        }

        // Extract 8-connected stroke components inside the band.
        let mut comp_map = vec![usize::MAX; bw * bh];
        let mut rects: Vec<RectGridCellBox> = Vec::new();
        let mut next_comp_id = 0usize;
        let min_rect_w = ((0.032 * img_w as f32) / stride as f32).round().max(8.0) as usize;
        let min_rect_h = ((0.018 * img_h as f32) / stride as f32).round().max(6.0) as usize;
        let max_rect_w = ((0.90 * img_w as f32) / stride as f32).round() as usize;
        let max_single_w = ((0.48 * img_w as f32) / stride as f32).round() as usize;
        let max_rect_h = ((0.35 * img_h as f32) / stride as f32).round() as usize;

        for sy in 0..bh {
            for sx in 0..bw {
                let sidx = sy * bw + sx;
                if !dark_closed[sidx] || comp_map[sidx] != usize::MAX {
                    continue;
                }
                let cid = next_comp_id;
                next_comp_id += 1;
                comp_map[sidx] = cid;
                let mut q = VecDeque::new();
                q.push_back((sx, sy));
                let mut cx0 = sx;
                let mut cy0 = sy;
                let mut cx1 = sx;
                let mut cy1 = sy;
                while let Some((x, y)) = q.pop_front() {
                    cx0 = cx0.min(x);
                    cy0 = cy0.min(y);
                    cx1 = cx1.max(x);
                    cy1 = cy1.max(y);
                    for ny in y.saturating_sub(1)..=(y + 1).min(bh - 1) {
                        for nx in x.saturating_sub(1)..=(x + 1).min(bw - 1) {
                            let nidx = ny * bw + nx;
                            if dark_closed[nidx] && comp_map[nidx] == usize::MAX {
                                comp_map[nidx] = cid;
                                q.push_back((nx, ny));
                            }
                        }
                    }
                }
                let cw = cx1 - cx0 + 1;
                let ch = cy1 - cy0 + 1;
                if cw < min_rect_w || ch < min_rect_h || cw > max_rect_w || ch > max_rect_h {
                    continue;
                }
                if cw <= max_single_w
                    && is_bordered_rect_cells(&dark_closed, bw, cx0, cy0, cx1, cy1)
                {
                    rects.push(RectGridCellBox {
                        x0: cx0,
                        y0: cy0,
                        x1: cx1,
                        y1: cy1,
                        comp_id: cid,
                    });
                } else if cw > min_rect_w * 2 {
                    // Multi-box horizontal chain (possibly fused by touching arrows or tilted):
                    // split at thin horizontal arrow columns where local top-to-bottom span collapses
                    // below box height (`< min_rect_h`), and allow boxes slightly merged across small
                    // arrow gaps when their local top/bottom/side border walls remain clear.
                    let mut col_spans: Vec<Option<(usize, usize)>> = vec![None; cw];
                    for (rel_x, slot) in col_spans.iter_mut().enumerate() {
                        let x = cx0 + rel_x;
                        let top_y = (cy0..=cy1).find(|&y| dark_closed[y * bw + x]);
                        let bot_y = (cy0..=cy1).rfind(|&y| dark_closed[y * bw + x]);
                        if let (Some(ty), Some(by)) = (top_y, bot_y) {
                            if by >= ty + min_rect_h.saturating_sub(1) {
                                *slot = Some((ty, by));
                            }
                        }
                    }
                    let mut in_col = false;
                    let mut run_x0 = 0usize;
                    let mut run_y0 = bw + bh;
                    let mut run_y1 = 0usize;
                    for rel_x in 0..=cw {
                        let span = if rel_x < cw { col_spans[rel_x] } else { None };
                        if let Some((ty, by)) = span {
                            if !in_col {
                                in_col = true;
                                run_x0 = cx0 + rel_x;
                                run_y0 = ty;
                                run_y1 = by;
                            } else {
                                run_y0 = run_y0.min(ty);
                                run_y1 = run_y1.max(by);
                            }
                        } else if in_col {
                            let rx1 = cx0 + rel_x - 1;
                            if rx1 >= run_x0 + min_rect_w.saturating_sub(1)
                                && rx1 - run_x0 < max_rect_w
                                && is_tilted_bordered_box_run(
                                    &dark_closed,
                                    bw,
                                    run_x0,
                                    rx1,
                                    &col_spans[(run_x0 - cx0)..=(rx1 - cx0)],
                                )
                            {
                                rects.push(RectGridCellBox {
                                    x0: run_x0,
                                    y0: run_y0,
                                    x1: rx1,
                                    y1: run_y1,
                                    comp_id: cid,
                                });
                            }
                            in_col = false;
                        }
                    }
                }
            }
        }

        if rects.len() < 2 {
            continue;
        }

        // Link disconnected bordered rectangles connected by horizontal or vertical arrow/connector
        // strokes (or belonging to the same touching arrow component).
        let n_r = rects.len();
        let mut parent: Vec<usize> = (0..n_r).collect();
        let max_h_gap = ((0.10 * img_w as f32) / stride as f32).round().max(8.0) as usize;
        let max_v_gap = ((0.14 * img_h as f32) / stride as f32).round().max(8.0) as usize;
        for i in 0..n_r {
            for j in (i + 1)..n_r {
                let a = rects[i];
                let b = rects[j];
                let mut linked = a.comp_id == b.comp_id;

                if !linked {
                    let vy0 = a.y0.max(b.y0);
                    let vy1 = a.y1.min(b.y1);
                    let min_h = (a.y1 - a.y0 + 1).min(b.y1 - b.y0 + 1);
                    if vy1 >= vy0 && (vy1 - vy0 + 1) * 100 >= min_h * 28 {
                        let (gx0, gx1) = if a.x1 < b.x0 {
                            (a.x1 + 1, b.x0)
                        } else if b.x1 < a.x0 {
                            (b.x1 + 1, a.x0)
                        } else {
                            (0, 0)
                        };
                        if gx1 > gx0 && (gx1 - gx0) <= max_h_gap {
                            let y_mid = (vy0 + vy1) / 2;
                            let band_r = (min_h / 3).max(3);
                            let by0 = y_mid.saturating_sub(band_r);
                            let by1 = (y_mid + band_r).min(bh - 1);
                            let hit_cols = (gx0..gx1)
                                .filter(|&x| (by0..=by1).any(|y| dark[y * bw + x]))
                                .count();
                            if hit_cols * 100 >= (gx1 - gx0) * 35 {
                                linked = true;
                            }
                        }
                    }
                }

                if !linked {
                    let hx0 = a.x0.max(b.x0);
                    let hx1 = a.x1.min(b.x1);
                    let min_w = (a.x1 - a.x0 + 1).min(b.x1 - b.x0 + 1);
                    let (gy0, gy1) = if a.y1 < b.y0 {
                        (a.y1 + 1, b.y0)
                    } else if b.y1 < a.y0 {
                        (b.y1 + 1, a.y0)
                    } else {
                        (0, 0)
                    };
                    if gy1 > gy0 && (gy1 - gy0) <= max_v_gap {
                        let direct_v_arrow = if hx1 >= hx0 && (hx1 - hx0 + 1) * 100 >= min_w * 20 {
                            let bx0 = hx0.saturating_sub(3);
                            let bx1 = (hx1 + 3).min(bw - 1);
                            let hit_rows = (gy0..gy1)
                                .filter(|&y| (bx0..=bx1).any(|x| dark[y * bw + x]))
                                .count();
                            hit_rows * 100 >= (gy1 - gy0) * 35
                        } else {
                            false
                        };
                        // Also allow T-branch / orthogonal tree connectors bridging rows.
                        let tree_branch_bridge = !direct_v_arrow && {
                            let sx0 = a.x0.min(b.x0);
                            let sx1 = a.x1.max(b.x1);
                            let branch_rows = (gy0..gy1)
                                .filter(|&y| (sx0..=sx1).any(|x| dark[y * bw + x]))
                                .count();
                            branch_rows * 100 >= (gy1 - gy0) * 30
                        };
                        if direct_v_arrow || tree_branch_bridge {
                            linked = true;
                        }
                    }
                }

                if linked {
                    let mut ri = i;
                    while parent[ri] != ri {
                        ri = parent[ri];
                    }
                    let mut rj = j;
                    while parent[rj] != rj {
                        rj = parent[rj];
                    }
                    if ri != rj {
                        parent[rj] = ri;
                    }
                }
            }
        }

        let mut clusters: std::collections::HashMap<usize, Vec<RectGridCellBox>> =
            std::collections::HashMap::new();
        for (i, r) in rects.into_iter().enumerate() {
            let mut root = i;
            while parent[root] != root {
                root = parent[root];
            }
            clusters.entry(root).or_default().push(r);
        }

        for (_, group) in clusters {
            if group.len() < 2 {
                continue;
            }
            let mut ux0 = bw;
            let mut uy0 = bh;
            let mut ux1 = 0usize;
            let mut uy1 = 0usize;
            for r in group {
                ux0 = ux0.min(r.x0);
                uy0 = uy0.min(r.y0);
                ux1 = ux1.max(r.x1);
                uy1 = uy1.max(r.y1);
            }
            let pad_norm = 0.002f32;
            let nx0 =
                (((margin_x0 + ux0 * stride) as f32 / img_w as f32) - pad_norm).clamp(0.03, 0.96);
            let ny0 = (((y0_px + uy0 * stride) as f32 / img_h as f32) - pad_norm)
                .max(corridor_top + 0.002)
                .clamp(0.03, cap.y0 - 0.01);
            let nx1 = (((margin_x0 + (ux1 + 1) * stride) as f32 / img_w as f32) + pad_norm)
                .clamp(nx0 + 0.05, 0.97);
            let ny1 = (((y0_px + (uy1 + 1) * stride) as f32 / img_h as f32) + pad_norm)
                .min(cap.y0 - 0.003)
                .max(ny0 + 0.02);
            if let Ok(fc_box) = NormalizedBBox::new(nx0, ny0, nx1, ny1) {
                let hits_prose = full_prose_crop_boxes
                    .iter()
                    .any(|pb| pb.iou(&fc_box) >= 0.35);
                if !hits_prose && !is_full_page_scan_bbox(&fc_box) {
                    out.push(fc_box);
                }
            }
        }
    }
    Ok(out)
}

fn fc_margin_min_y(mb: &NormalizedBBox, tol: f32, corridor_top: f32) -> f32 {
    (mb.y0 - tol).max(corridor_top)
}

/// Extracts the unified pixel-exact bounding box of all connected graphic components (boxes,
/// arrows, connector lines, arcs) inside `[corridor_top..cap.y0]` on `stream_a_visual` (`25.1.2`):
/// binarizes non-background ink (`luma < L_paper - 22`), excludes pure-text line masks that lie
/// outside graphic bounds, unions internal labels overlapping the graphic vertical span, and
/// pads by exact `6 px` clamped inside the corridor and page margins.
#[allow(clippy::too_many_arguments)]
fn extract_corridor_multitier_graphic_union(
    page_image: &ImageBuffer,
    gray: &[u8],
    paper_luma: u8,
    corridor_top: f32,
    cap: NormalizedBBox,
    confirmed_excluded: &[NormalizedBBox],
    pure_text_line_boxes: &[NormalizedBBox],
    short_label_boxes: &[NormalizedBBox],
    cancel: &CancelToken,
) -> DocIntelResult<Option<NormalizedBBox>> {
    let img_w = page_image.width as usize;
    let img_h = page_image.height as usize;
    if img_w < 32 || img_h < 32 || gray.len() < img_w * img_h {
        return Ok(None);
    }

    let margin_x0 = (img_w * 2 / 100).max(1);
    let margin_x1 = img_w.saturating_sub(margin_x0);
    let y0_px = ((corridor_top + 0.001) * img_h as f32)
        .floor()
        .clamp(0.0, (img_h - 1) as f32) as usize;
    let y1_px = ((cap.y0 - 0.002) * img_h as f32)
        .ceil()
        .clamp(y0_px as f32 + 1.0, img_h as f32) as usize;
    if margin_x1 <= margin_x0 + 16 || y1_px <= y0_px + 12 {
        return Ok(None);
    }

    let stride = if img_w > 1800 { 2 } else { 1 };
    let bw = (margin_x1 - margin_x0).div_ceil(stride);
    let bh = (y1_px - y0_px).div_ceil(stride);
    if bw < 8 || bh < 6 {
        return Ok(None);
    }

    let ink_thresh = paper_luma.saturating_sub(22);
    let ch = page_image.format.channels();
    let has_color = matches!(page_image.format, PixelFormat::Rgb8 | PixelFormat::Rgba8);

    let mut ink = vec![false; bw * bh];
    let mut text_mask = vec![false; bw * bh];

    for by in 0..bh {
        if by % 128 == 0 {
            cancel.check("corridor_union_scan")?;
        }
        let py_start = y0_px + by * stride;
        let py_end = (py_start + stride).min(y1_px);
        let cy_norm = (py_start as f32 + 0.5 * stride as f32) / img_h as f32;
        for bx in 0..bw {
            let px_start = margin_x0 + bx * stride;
            let px_end = (px_start + stride).min(margin_x1);
            let cx_norm = (px_start as f32 + 0.5 * stride as f32) / img_w as f32;

            if is_inside_excluded(cx_norm, cy_norm, confirmed_excluded, 0.002) {
                continue;
            }
            let idx = by * bw + bx;
            if is_inside_excluded(cx_norm, cy_norm, pure_text_line_boxes, 0.001) {
                text_mask[idx] = true;
            }

            'px_scan: for py in py_start..py_end {
                let row = py * img_w;
                for px in px_start..px_end {
                    let pidx = row + px;
                    let is_dark = gray[pidx] < ink_thresh;
                    let is_chrom = if has_color {
                        let c = pidx * ch;
                        let r = page_image.data[c];
                        let g = page_image.data[c + 1];
                        let b = page_image.data[c + 2];
                        let cmax = r.max(g).max(b);
                        let cmin = r.min(g).min(b);
                        cmax.saturating_sub(cmin) >= 24 && cmin < 244
                    } else {
                        false
                    };
                    if is_dark || is_chrom {
                        ink[idx] = true;
                        break 'px_scan;
                    }
                }
            }
        }
    }

    // Bridge 1-cell anti-aliased gaps on graphic strokes outside pure-text boxes.
    let mut closed = ink.clone();
    for by in 1..bh.saturating_sub(1) {
        for bx in 1..bw.saturating_sub(1) {
            let idx = by * bw + bx;
            if !ink[idx]
                && !text_mask[idx]
                && ((ink[idx - 1] && ink[idx + 1]) || (ink[idx - bw] && ink[idx + bw]))
            {
                closed[idx] = true;
            }
        }
    }

    let mut visited = vec![false; bw * bh];
    let mut gx0 = usize::MAX;
    let mut gy0 = usize::MAX;
    let mut gx1 = 0usize;
    let mut gy1 = 0usize;
    let mut found_any = false;

    for sy in 0..bh {
        for sx in 0..bw {
            let start = sy * bw + sx;
            if !closed[start] || visited[start] {
                continue;
            }
            visited[start] = true;
            let mut q = VecDeque::new();
            q.push_back((sx, sy));

            let mut cx0 = sx;
            let mut cy0 = sy;
            let mut cx1 = sx;
            let mut cy1 = sy;
            let mut total_px = 0usize;
            let mut non_text_px = 0usize;

            while let Some((x, y)) = q.pop_front() {
                cx0 = cx0.min(x);
                cy0 = cy0.min(y);
                cx1 = cx1.max(x);
                cy1 = cy1.max(y);
                let idx = y * bw + x;
                total_px += 1;
                if !text_mask[idx] {
                    non_text_px += 1;
                }
                for ny in y.saturating_sub(1)..=(y + 1).min(bh - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(bw - 1) {
                        let nidx = ny * bw + nx;
                        if closed[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            q.push_back((nx, ny));
                        }
                    }
                }
            }

            let cw_px = (cx1 - cx0 + 1) * stride;
            let ch_px = (cy1 - cy0 + 1) * stride;
            if total_px < 10 || (cw_px < 8 && ch_px < 8) {
                continue;
            }
            // Reject outer vertical scan-border slivers glued to corridor sides.
            if (cx0 == 0 || cx1 + 1 == bw) && cw_px < 12 && ch_px > 60 {
                continue;
            }
            // Keep components carrying genuine graphic strokes (boxes, arrows, lines, arcs) and
            // exclude pure-text line masks lying outside graphic bounds (`non_text_px < 8`).
            let is_graphic_comp = non_text_px >= 8
                && (non_text_px * 100 >= total_px * 25 || cw_px >= 14 || ch_px >= 14);
            if !is_graphic_comp {
                continue;
            }

            let px0 = margin_x0 + cx0 * stride;
            let py0 = y0_px + cy0 * stride;
            let px1 = (margin_x0 + (cx1 + 1) * stride).min(margin_x1);
            let py1 = (y0_px + (cy1 + 1) * stride).min(y1_px);
            gx0 = gx0.min(px0);
            gy0 = gy0.min(py0);
            gx1 = gx1.max(px1);
            gy1 = gy1.max(py1);
            found_any = true;
        }
    }

    if !found_any || gx1 <= gx0 + 16 || gy1 <= gy0 + 12 {
        return Ok(None);
    }

    // Union any internal diagram labels whose vertical range lies inside the graphic span.
    let gfx_norm_x0 = gx0 as f32 / img_w as f32;
    let gfx_norm_y0 = gy0 as f32 / img_h as f32;
    let gfx_norm_x1 = gx1 as f32 / img_w as f32;
    let gfx_norm_y1 = gy1 as f32 / img_h as f32;
    let mut ux0 = gx0;
    let mut uy0 = gy0;
    let mut ux1 = gx1;
    let mut uy1 = gy1;

    for lb in short_label_boxes {
        if lb.y0 < corridor_top - 0.004 || lb.y1 > cap.y0 - 0.002 {
            continue;
        }
        let lb_yc = (lb.y0 + lb.y1) * 0.5;
        let v_overlap = (lb_yc >= gfx_norm_y0 - 0.006 && lb_yc <= gfx_norm_y1 + 0.006)
            || (lb.y1.min(gfx_norm_y1) > lb.y0.max(gfx_norm_y0));
        let h_near = lb.x1 >= gfx_norm_x0 - 0.12 && lb.x0 <= gfx_norm_x1 + 0.12;
        if v_overlap && h_near {
            ux0 = ux0.min(((lb.x0 * img_w as f32).floor() as usize).max(margin_x0));
            uy0 = uy0.min(((lb.y0 * img_h as f32).floor() as usize).max(y0_px));
            ux1 = ux1.max(((lb.x1 * img_w as f32).ceil() as usize).min(margin_x1));
            uy1 = uy1.max(((lb.y1 * img_h as f32).ceil() as usize).min(y1_px));
        }
    }

    // Pad by exact `6 px` clamped inside `[margin_x0..margin_x1, y0_px..y1_px]`.
    let px0 = ux0.saturating_sub(6).max(margin_x0);
    let py0 = uy0.saturating_sub(6).max(y0_px);
    let px1 = (ux1 + 6).min(margin_x1);
    let py1 = (uy1 + 6).min(y1_px);

    let union_box = NormalizedBBox::new(
        (px0 as f32 / img_w as f32).clamp(0.0, 0.999),
        (py0 as f32 / img_h as f32).clamp(0.0, 0.999),
        (px1 as f32 / img_w as f32).clamp(0.001, 1.0),
        (py1 as f32 / img_h as f32).clamp(0.001, 1.0),
    )?;
    if is_full_page_scan_bbox(&union_box) {
        return Ok(None);
    }
    Ok(Some(union_box))
}

#[derive(Clone)]
struct DisplayMathLineRef {
    blk_idx: usize,
    line_idx: usize,
    crop_bbox: NormalizedBBox,
    line: docintel_types::ir::TextLine,
    text: String,
    is_formula_block: bool,
    eligible_for_display_math: bool,
}

fn line_is_wide_margin_centered_math_member(crop_bbox: NormalizedBBox, text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || is_figure_caption_text(trimmed) {
        return false;
    }
    let cx = (crop_bbox.x0 + crop_bbox.x1) * 0.5;
    crop_bbox.x0 > 0.14 && crop_bbox.x1 < 0.86 && (cx - 0.5).abs() < 0.14
}

fn is_non_prose_math_call(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != b'(' && b != b'[' {
            continue;
        }
        let close = if b == b'(' { b')' } else { b']' };
        let Some(rel_end) = bytes[idx + 1..].iter().position(|&c| c == close) else {
            continue;
        };
        let inside = text[idx + 1..idx + 1 + rel_end].trim();
        if inside.is_empty() {
            continue;
        }
        let lower_in = inside.to_ascii_lowercase();
        if matches!(
            lower_in.as_str(),
            "opt." | "opt" | "pp" | "tp" | "ctr" | "inter-layer" | "intra-layer"
        ) || (inside.len() <= 4 && inside.chars().all(|c| c.is_ascii_digit()))
        {
            continue;
        }
        let has_comma_vars = inside.contains(',')
            && inside
                .split(',')
                .all(|seg| !seg.trim().is_empty() && seg.split_whitespace().count() <= 3);
        let has_math_inner = inside.chars().any(|c| {
            matches!(
                c,
                '=' | '+' | '-' | '*' | '/' | '^' | '_' | '|' | '<' | '>' | '√' | '∑' | '∫'
            )
        });
        let preceded_by_ident =
            idx > 0 && bytes[idx - 1].is_ascii_alphanumeric() && !inside.ends_with('.');
        if has_comma_vars || has_math_inner || (preceded_by_ident && inside.len() <= 16) {
            return true;
        }
    }
    false
}

fn cluster_matches_display_math(
    cluster: &[&DisplayMathLineRef],
    gap_above: Option<f32>,
    gap_below: Option<f32>,
    min_sep_gap: f32,
) -> bool {
    if cluster.is_empty() {
        return false;
    }
    if let Some(ga) = gap_above {
        if ga < min_sep_gap {
            return false;
        }
    }
    if let Some(gb) = gap_below {
        if gb < min_sep_gap {
            return false;
        }
    }

    let mut ux0 = 1.0f32;
    let mut uy0 = 1.0f32;
    let mut ux1 = 0.0f32;
    let mut uy1 = 0.0f32;
    let mut parts = Vec::with_capacity(cluster.len());
    for item in cluster {
        ux0 = ux0.min(item.crop_bbox.x0);
        uy0 = uy0.min(item.crop_bbox.y0);
        ux1 = ux1.max(item.crop_bbox.x1);
        uy1 = uy1.max(item.crop_bbox.y1);
        parts.push(item.text.trim());
    }

    let center_x = (ux0 + ux1) * 0.5;
    if (center_x - 0.5).abs() >= 0.12 || ux0 <= 0.14 || ux1 >= 0.86 {
        return false;
    }

    let joined = parts.join(" ");
    let word_count = joined.split_whitespace().count();
    if word_count == 0 || word_count > 12 {
        return false;
    }
    if cluster.iter().all(|m| m.is_formula_block) {
        return true;
    }

    let has_math_op = joined.chars().any(|c| {
        matches!(
            c,
            '=' | '∑'
                | '∫'
                | '√'
                | '≈'
                | '≠'
                | '≤'
                | '≥'
                | '×'
                | '÷'
                | '±'
                | '→'
                | '↔'
                | '∏'
                | '∂'
                | '∇'
                | '∈'
                | '∀'
                | '∃'
        )
    });
    let has_stacked_frac_pair = cluster.len() >= 2
        && cluster.windows(2).any(|pair| {
            let a = &pair[0];
            let b = &pair[1];
            let a_w = a.crop_bbox.width();
            let b_w = b.crop_bbox.width();
            let narrow_sub = a_w.min(b_w) <= 0.36;
            let h_overlap = a.crop_bbox.x1.min(b.crop_bbox.x1) > a.crop_bbox.x0.max(b.crop_bbox.x0);
            narrow_sub && h_overlap
        })
        && (has_math_op || joined.contains('/') || joined.contains('^') || joined.contains('('));
    let has_math_call = is_non_prose_math_call(&joined);

    if !has_math_op && !has_stacked_frac_pair && !has_math_call {
        return false;
    }

    let prose_stopwords = [
        "the", "is", "are", "was", "were", "this", "that", "with", "from", "for", "and", "can",
        "will", "which", "into", "here", "these", "those", "because", "between",
    ];
    let stop_hits = joined
        .split_whitespace()
        .filter(|w| {
            let clean: String = w
                .chars()
                .filter(|c| c.is_ascii_alphabetic())
                .collect::<String>()
                .to_ascii_lowercase();
            prose_stopwords.contains(&clean.as_str())
        })
        .count();
    if stop_hits >= 3 && !has_math_op {
        return false;
    }
    if joined.ends_with(':') && !has_math_op {
        return false;
    }
    if joined.ends_with('.') && !has_math_op && !has_stacked_frac_pair {
        return false;
    }

    true
}

fn refine_display_math_ink_bounds(
    page_image: &ImageBuffer,
    gray: &[u8],
    paper_luma: u8,
    cluster_crop: NormalizedBBox,
    y_floor: f32,
    y_ceil: f32,
) -> DocIntelResult<Option<NormalizedBBox>> {
    let img_w = page_image.width as usize;
    let img_h = page_image.height as usize;
    if img_w < 32 || img_h < 32 || gray.len() < img_w * img_h {
        return Ok(None);
    }

    let sx0 = (((cluster_crop.x0 - 0.04).max(0.12)) * img_w as f32).floor() as usize;
    let sx1 = (((cluster_crop.x1 + 0.04).min(0.88)) * img_w as f32).ceil() as usize;
    let safe_y0 = (cluster_crop.y0 - 0.015).max(y_floor + 0.002);
    let safe_y1 = (cluster_crop.y1 + 0.015).min(y_ceil - 0.002);
    let sy0 = ((safe_y0.clamp(0.0, 0.995)) * img_h as f32).floor() as usize;
    let sy1 = ((safe_y1.clamp(safe_y0 + 0.004, 1.0)) * img_h as f32).ceil() as usize;
    if sx1 <= sx0 + 8 || sy1 <= sy0 + 4 {
        return Ok(None);
    }

    let ink_thresh = paper_luma.saturating_sub(22);
    let ch = page_image.format.channels();
    let has_color = matches!(page_image.format, PixelFormat::Rgb8 | PixelFormat::Rgba8);

    let mut min_x = usize::MAX;
    let mut min_y = usize::MAX;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut hits = 0usize;

    for py in sy0..sy1 {
        let row = py * img_w;
        for px in sx0..sx1 {
            let pidx = row + px;
            let is_dark = gray[pidx] < ink_thresh;
            let is_chrom = if has_color {
                let c = pidx * ch;
                let r = page_image.data[c];
                let g = page_image.data[c + 1];
                let b = page_image.data[c + 2];
                let cmax = r.max(g).max(b);
                let cmin = r.min(g).min(b);
                cmax.saturating_sub(cmin) >= 24 && cmin < 244
            } else {
                false
            };
            if is_dark || is_chrom {
                min_x = min_x.min(px);
                min_y = min_y.min(py);
                max_x = max_x.max(px);
                max_y = max_y.max(py);
                hits += 1;
            }
        }
    }

    if hits < 12 || max_x <= min_x + 8 || max_y <= min_y + 4 {
        return Ok(None);
    }

    let min_allowed_y = (y_floor * img_h as f32).ceil() as usize;
    let max_allowed_y = ((y_ceil * img_h as f32).floor() as usize).min(img_h);
    let px0 = min_x
        .saturating_sub(5)
        .max((cluster_crop.x0 * img_w as f32).floor() as usize)
        .min(min_x.saturating_sub(5))
        .max(1);
    let px1 = (max_x + 6).min(img_w);
    let py0 = min_y.saturating_sub(4).max(min_allowed_y);
    let py1 = (max_y + 5).min(max_allowed_y);
    if px1 <= px0 + 8 || py1 <= py0 + 4 {
        return Ok(None);
    }

    Ok(Some(NormalizedBBox::new(
        (px0 as f32 / img_w as f32).clamp(0.0, 0.999),
        (py0 as f32 / img_h as f32).clamp(0.0, 0.999),
        (px1 as f32 / img_w as f32).clamp(0.001, 1.0),
        (py1 as f32 / img_h as f32).clamp(0.001, 1.0),
    )?))
}

#[allow(clippy::too_many_arguments)]
fn extract_display_math_bands_to_figures(
    page: &mut docintel_types::ir::PageIr,
    page_index: PageIndex,
    page_image: &ImageBuffer,
    gray: &[u8],
    paper_luma: u8,
    caption_corridors: &[(f32, NormalizedBBox)],
    to_crop_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
    to_ir_box: &dyn Fn(NormalizedBBox) -> NormalizedBBox,
    blob_store: &BlobStore,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<PreservedFigure>> {
    use docintel_types::ir::TextSpan;

    let mut all_lines: Vec<DisplayMathLineRef> = Vec::new();
    for (blk_idx, blk) in page.blocks.iter().enumerate() {
        let is_eligible_kind = matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::Formula { .. }
        ) && blk.provenance != Provenance::RecoveredDirect;
        let is_context_line_kind = matches!(
            blk.kind,
            BlockKind::Paragraph { .. }
                | BlockKind::Formula { .. }
                | BlockKind::Heading { .. }
                | BlockKind::ListItem { .. }
        );
        if !is_context_line_kind {
            continue;
        }
        let blk_txt = extract_block_text(blk);
        let is_caption = is_figure_caption_text(&blk_txt);

        if !blk.lines.is_empty() {
            for (li, tl) in blk.lines.iter().enumerate() {
                let txt = tl.plain_text();
                if txt.trim().is_empty() {
                    continue;
                }
                let crop_b = to_crop_box(tl.bbox);
                let in_fig_corridor = caption_corridors
                    .iter()
                    .any(|(top, cap)| crop_b.y0 >= *top - 0.004 && crop_b.y1 <= cap.y0 - 0.002);
                all_lines.push(DisplayMathLineRef {
                    blk_idx,
                    line_idx: li,
                    crop_bbox: crop_b,
                    line: tl.clone(),
                    text: txt,
                    is_formula_block: matches!(blk.kind, BlockKind::Formula { .. }),
                    eligible_for_display_math: is_eligible_kind && !is_caption && !in_fig_corridor,
                });
            }
        } else if !blk_txt.trim().is_empty() {
            let crop_b = to_crop_box(blk.bbox);
            let in_fig_corridor = caption_corridors
                .iter()
                .any(|(top, cap)| crop_b.y0 >= *top - 0.004 && crop_b.y1 <= cap.y0 - 0.002);
            let spans = match &blk.kind {
                BlockKind::Paragraph { spans }
                | BlockKind::Heading { spans, .. }
                | BlockKind::ListItem { spans, .. } => spans.clone(),
                BlockKind::Formula { latex } => vec![TextSpan {
                    text: latex.clone(),
                    bbox: blk.bbox,
                    confidence: blk.confidence,
                    provenance: blk.provenance,
                    is_handwritten: false,
                }],
                _ => Vec::new(),
            };
            if !spans.is_empty() {
                let tl = docintel_types::ir::TextLine::new(
                    blk.bbox,
                    blk.reading_order,
                    blk.confidence,
                    spans,
                );
                all_lines.push(DisplayMathLineRef {
                    blk_idx,
                    line_idx: 0,
                    crop_bbox: crop_b,
                    line: tl,
                    text: blk_txt,
                    is_formula_block: matches!(blk.kind, BlockKind::Formula { .. }),
                    eligible_for_display_math: is_eligible_kind && !is_caption && !in_fig_corridor,
                });
            }
        }
    }

    if all_lines.is_empty() {
        return Ok(Vec::new());
    }

    all_lines.sort_by(|a, b| {
        a.crop_bbox
            .y0
            .total_cmp(&b.crop_bbox.y0)
            .then_with(|| a.crop_bbox.x0.total_cmp(&b.crop_bbox.x0))
    });

    let mut gaps: Vec<f32> = Vec::new();
    for pair in all_lines.windows(2) {
        let g = pair[1].crop_bbox.y0 - pair[0].crop_bbox.y1;
        if g > 0.0005 && g < 0.045 {
            gaps.push(g);
        }
    }
    let median_line_gap = if gaps.is_empty() {
        0.008
    } else {
        gaps.sort_by(f32::total_cmp);
        gaps[(gaps.len() - 1) / 2].clamp(0.004, 0.025)
    };
    let min_sep_gap = median_line_gap * 1.2;
    let max_internal_stack_gap = (median_line_gap * 1.15).max(0.004);

    let mut removed_block_lines: std::collections::HashMap<usize, Vec<usize>> =
        std::collections::HashMap::new();
    let mut emitted_figures: Vec<BlockIr> = Vec::new();
    let mut preserved: Vec<PreservedFigure> = Vec::new();

    let n = all_lines.len();
    let mut i = 0usize;
    while i < n {
        cancel.check("display_math_scan")?;
        let item = &all_lines[i];
        if !item.eligible_for_display_math
            || !line_is_wide_margin_centered_math_member(item.crop_bbox, &item.text)
        {
            i += 1;
            continue;
        }

        let mut j = i;
        while j + 1 < n {
            let next = &all_lines[j + 1];
            let v_gap = next.crop_bbox.y0 - all_lines[j].crop_bbox.y1;
            if next.eligible_for_display_math
                && v_gap <= max_internal_stack_gap
                && line_is_wide_margin_centered_math_member(next.crop_bbox, &next.text)
            {
                j += 1;
            } else {
                break;
            }
        }

        let cluster: Vec<&DisplayMathLineRef> = all_lines[i..=j].iter().collect();
        let uy0 = cluster
            .iter()
            .map(|c| c.crop_bbox.y0)
            .fold(1.0f32, f32::min);
        let uy1 = cluster
            .iter()
            .map(|c| c.crop_bbox.y1)
            .fold(0.0f32, f32::max);

        let prev_line = all_lines[..i]
            .iter()
            .rfind(|prev| prev.crop_bbox.y1 <= uy0 + 0.002);
        let next_line = all_lines[(j + 1)..]
            .iter()
            .find(|nxt| nxt.crop_bbox.y0 >= uy1 - 0.002);

        let gap_above = prev_line.map(|p| uy0 - p.crop_bbox.y1);
        let gap_below = next_line.map(|nx| nx.crop_bbox.y0 - uy1);

        if cluster_matches_display_math(&cluster, gap_above, gap_below, min_sep_gap) {
            let mut ux0 = 1.0f32;
            let mut ux1 = 0.0f32;
            for c in &cluster {
                ux0 = ux0.min(c.crop_bbox.x0);
                ux1 = ux1.max(c.crop_bbox.x1);
            }
            let cluster_crop = NormalizedBBox::new(ux0, uy0, ux1, uy1)?;
            let y_floor = prev_line.map(|p| p.crop_bbox.y1).unwrap_or(0.02).max(0.02);
            let y_ceil = next_line
                .map(|nx| nx.crop_bbox.y0)
                .unwrap_or(0.98)
                .min(0.98);

            let crop_box = refine_display_math_ink_bounds(
                page_image,
                gray,
                paper_luma,
                cluster_crop,
                y_floor,
                y_ceil,
            )?
            .unwrap_or(cluster_crop);

            let cropped = crop_image_to_bounds(page_image, &crop_box, cancel)?;
            let whitened =
                restore_diagram_figure(&cropped, &DiagramRestorationConfig::default(), cancel)?
                    .image;
            let png_bytes = encode_image_bytes(&whitened, ImageFormatKind::Png, 95)?;
            let stored = blob_store.put_bytes(&png_bytes, limits)?;
            let canonical_ref = format!("sha256:{}", stored.sha256);

            let ir_bbox = to_ir_box(crop_box);
            let mean_conf = {
                let sum: f32 = cluster.iter().map(|c| c.line.confidence.value()).sum();
                Confidence::new((sum / cluster.len() as f32).clamp(0.1, 0.99))?
            };
            let ir_lines: Vec<docintel_types::ir::TextLine> =
                cluster.iter().map(|c| c.line.clone()).collect();

            emitted_figures.push(BlockIr {
                reading_order: 0,
                bbox: ir_bbox,
                confidence: mean_conf,
                provenance: Provenance::InferredLayout,
                kind: BlockKind::Figure {
                    blob_ref: canonical_ref.clone(),
                },
                lines: ir_lines,
            });
            preserved.push(PreservedFigure {
                blob_ref: canonical_ref,
                sha256: stored.sha256,
                mime_type: "image/png".to_string(),
                page_index,
                bbox: ir_bbox,
                width_px: whitened.width,
                height_px: whitened.height,
                cropped_diagram: true,
                provenance: Provenance::InferredLayout,
                confidence: mean_conf,
            });

            for c in &cluster {
                removed_block_lines
                    .entry(c.blk_idx)
                    .or_default()
                    .push(c.line_idx);
            }
            i = j + 1;
        } else {
            i += 1;
        }
    }

    if emitted_figures.is_empty() {
        return Ok(Vec::new());
    }

    // Rewrite blocks: remove full math blocks cleanly, and split any Paragraph that contained
    // both display-math lines and prose lines into clean separated prose blocks.
    let mut updated_blocks: Vec<BlockIr> =
        Vec::with_capacity(page.blocks.len() + emitted_figures.len());
    for (blk_idx, blk) in page.blocks.iter().enumerate() {
        let Some(removed_indices) = removed_block_lines.get(&blk_idx) else {
            updated_blocks.push(blk.clone());
            continue;
        };
        if matches!(blk.kind, BlockKind::Formula { .. }) || blk.lines.is_empty() {
            continue;
        }

        let mut cur_group: Vec<docintel_types::ir::TextLine> = Vec::new();
        let flush_group = |grp: &mut Vec<docintel_types::ir::TextLine>, out: &mut Vec<BlockIr>| {
            if grp.is_empty() {
                return;
            }
            let lines_out = std::mem::take(grp);
            let mut spans_out: Vec<TextSpan> = Vec::new();
            let mut bx0 = 1.0f32;
            let mut by0 = 1.0f32;
            let mut bx1 = 0.0f32;
            let mut by1 = 0.0f32;
            for tl in &lines_out {
                bx0 = bx0.min(tl.bbox.x0);
                by0 = by0.min(tl.bbox.y0);
                bx1 = bx1.max(tl.bbox.x1);
                by1 = by1.max(tl.bbox.y1);
                spans_out.extend(tl.spans.iter().cloned());
            }
            if spans_out.is_empty() || bx1 <= bx0 || by1 <= by0 {
                return;
            }
            if let Ok(new_bbox) = NormalizedBBox::new(bx0, by0, bx1, by1) {
                out.push(BlockIr {
                    reading_order: blk.reading_order,
                    bbox: new_bbox,
                    confidence: blk.confidence,
                    provenance: blk.provenance,
                    kind: BlockKind::Paragraph { spans: spans_out },
                    lines: lines_out,
                });
            }
        };

        for (li, tl) in blk.lines.iter().enumerate() {
            if removed_indices.contains(&li) {
                flush_group(&mut cur_group, &mut updated_blocks);
            } else {
                cur_group.push(tl.clone());
            }
        }
        flush_group(&mut cur_group, &mut updated_blocks);
    }

    updated_blocks.extend(emitted_figures);
    sort_and_index_blocks(&mut updated_blocks);
    page.blocks = updated_blocks;
    Ok(preserved)
}

fn is_bordered_rect_cells(
    dark: &[bool],
    bw: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    let w = x1 - x0 + 1;
    let h = y1 - y0 + 1;
    if w < 6 || h < 5 {
        return false;
    }
    // Tolerance of 3 cells along each border absorbs slight ~1-2 deg scan skew.
    let tol_x = (w / 6).clamp(2, 4);
    let tol_y = (h / 5).clamp(2, 4);
    let top_cov = (x0..=x1)
        .filter(|&x| (y0..=(y0 + tol_y).min(y1)).any(|y| dark[y * bw + x]))
        .count();
    let bot_cov = (x0..=x1)
        .filter(|&x| (y1.saturating_sub(tol_y)..=y1).any(|y| dark[y * bw + x]))
        .count();
    let left_cov = (y0..=y1)
        .filter(|&y| (x0..=(x0 + tol_x).min(x1)).any(|x| dark[y * bw + x]))
        .count();
    let right_cov = (y0..=y1)
        .filter(|&y| (x1.saturating_sub(tol_x)..=x1).any(|x| dark[y * bw + x]))
        .count();
    if top_cov * 100 < w * 60
        || bot_cov * 100 < w * 60
        || left_cov * 100 < h * 55
        || right_cov * 100 < h * 55
    {
        return false;
    }
    // Reject solid dark filled ink blocks without hollow box interior.
    let iy0 = y0 + tol_y.min(h / 3);
    let iy1 = y1.saturating_sub(tol_y.min(h / 3));
    let ix0 = x0 + tol_x.min(w / 3);
    let ix1 = x1.saturating_sub(tol_x.min(w / 3));
    if ix1 > ix0 && iy1 > iy0 {
        let mut dark_in = 0usize;
        let mut total_in = 0usize;
        for y in iy0..=iy1 {
            for x in ix0..=ix1 {
                total_in += 1;
                if dark[y * bw + x] {
                    dark_in += 1;
                }
            }
        }
        if total_in > 0 && dark_in * 100 > total_in * 65 {
            return false;
        }
    }
    true
}

fn is_tilted_bordered_box_run(
    dark: &[bool],
    bw: usize,
    run_x0: usize,
    run_x1: usize,
    spans: &[Option<(usize, usize)>],
) -> bool {
    let rw = run_x1.saturating_sub(run_x0) + 1;
    if rw < 6 || spans.len() != rw {
        return false;
    }
    // Check that interior columns predominantly exhibit hollow paper between top/bottom borders
    // and that vertical box walls exist near both left and right quarters of the run (absorbing
    // slight scan tilt and small overhanging connector arrowheads).
    let mut hollow_cols = 0usize;
    let mut valid_cols = 0usize;
    let q_end = (rw / 4).max(3);
    let mut max_left_wall_pct = 0usize;
    let mut max_right_wall_pct = 0usize;

    for (rel_x, span_opt) in spans.iter().enumerate() {
        let Some((ty, by)) = *span_opt else {
            continue;
        };
        let span_h = by.saturating_sub(ty) + 1;
        if span_h < 5 {
            continue;
        }
        valid_cols += 1;
        let x = run_x0 + rel_x;
        let filled_y = (ty..=by).filter(|&y| dark[y * bw + x]).count();
        let wall_pct = (filled_y * 100) / span_h;
        if rel_x < q_end {
            max_left_wall_pct = max_left_wall_pct.max(wall_pct);
        }
        if rel_x + q_end >= rw {
            max_right_wall_pct = max_right_wall_pct.max(wall_pct);
        }
        if wall_pct <= 75 {
            hollow_cols += 1;
        }
    }
    valid_cols >= 6
        && hollow_cols * 100 >= valid_cols * 45
        && max_left_wall_pct >= 55
        && max_right_wall_pct >= 55
}

fn coalesce_caption_corridor_boxes(
    mut boxes: Vec<NormalizedBBox>,
    caption_boxes: &[NormalizedBBox],
    confirmed_excluded: &[NormalizedBBox],
    config: &PreserveMediaConfig,
) -> DocIntelResult<Vec<NormalizedBBox>> {
    for cap in caption_boxes {
        let corridor_top = confirmed_excluded
            .iter()
            .filter(|eb| eb.y1 <= cap.y0 - 0.012 && *eb != cap)
            .map(|eb| eb.y1)
            .fold(0.0_f32, f32::max);
        let corridor_x0 = (cap.x0 - 0.25).max(0.0);
        let corridor_x1 = (cap.x1 + 0.25).min(1.0);
        let in_corridor: Vec<usize> = boxes
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| {
                let yc = (b.y0 + b.y1) * 0.5;
                let xc = (b.x0 + b.x1) * 0.5;
                if yc >= corridor_top
                    && yc <= cap.y0 + 0.015
                    && xc >= corridor_x0
                    && xc <= corridor_x1
                {
                    Some(idx)
                } else {
                    None
                }
            })
            .collect();
        if in_corridor.len() >= 2 {
            let mut merged = boxes[in_corridor[0]];
            for &idx in &in_corridor[1..] {
                merged = union_boxes(&merged, &boxes[idx])?;
            }
            let hits_prose = confirmed_excluded
                .iter()
                .any(|eb| eb.iou(&merged) >= config.max_figure_text_overlap_iou);
            if !hits_prose {
                for &idx in in_corridor.iter().rev() {
                    boxes.remove(idx);
                }
                boxes.push(merged);
            }
        }
    }
    Ok(boxes)
}

fn is_inside_excluded(x: f32, y: f32, excluded: &[NormalizedBBox], margin: f32) -> bool {
    excluded.iter().any(|b| {
        x >= b.x0 - margin && x <= b.x1 + margin && y >= b.y0 - margin && y <= b.y1 + margin
    })
}

fn dilate_binary_grid(src: &[bool], gw: usize, gh: usize, radius: usize) -> Vec<bool> {
    let mut dst = vec![false; gw * gh];
    for y in 0..gh {
        for x in 0..gw {
            if !src[y * gw + x] {
                continue;
            }
            for ny in y.saturating_sub(radius)..=(y + radius).min(gh - 1) {
                for nx in x.saturating_sub(radius)..=(x + radius).min(gw - 1) {
                    dst[ny * gw + nx] = true;
                }
            }
        }
    }
    dst
}

fn coalesce_adjacent_diagram_boxes(
    mut boxes: Vec<NormalizedBBox>,
    excluded: &[NormalizedBBox],
    config: &PreserveMediaConfig,
) -> DocIntelResult<Vec<NormalizedBBox>> {
    let mut changed = true;
    while changed {
        changed = false;
        'outer: for i in 0..boxes.len() {
            for j in (i + 1)..boxes.len() {
                if boxes_within_gap(&boxes[i], &boxes[j], config.diagram_merge_gap_frac) {
                    let cand = union_boxes(&boxes[i], &boxes[j])?;
                    let hits_text = excluded
                        .iter()
                        .any(|eb| eb.iou(&cand) >= config.max_figure_text_overlap_iou);
                    if !hits_text {
                        boxes[i] = cand;
                        boxes.remove(j);
                        changed = true;
                        break 'outer;
                    }
                }
            }
        }
    }
    Ok(boxes)
}

fn boxes_within_gap(a: &NormalizedBBox, b: &NormalizedBBox, gap: f32) -> bool {
    let h_gap = (a.x0.max(b.x0) - a.x1.min(b.x1)).max(0.0);
    let v_gap = (a.y0.max(b.y0) - a.y1.min(b.y1)).max(0.0);
    h_gap <= gap && v_gap <= gap
}

fn union_boxes(a: &NormalizedBBox, b: &NormalizedBBox) -> DocIntelResult<NormalizedBBox> {
    NormalizedBBox::new(
        a.x0.min(b.x0),
        a.y0.min(b.y0),
        a.x1.max(b.x1),
        a.y1.max(b.y1),
    )
}

fn clamp_box_away_from_excluded(
    bbox: &NormalizedBBox,
    excluded: &[NormalizedBBox],
    captions: &[NormalizedBBox],
) -> DocIntelResult<NormalizedBBox> {
    let x0 = bbox.x0;
    let mut y0 = bbox.y0;
    let x1 = bbox.x1;
    let mut y1 = bbox.y1;
    let yc = (y0 + y1) * 0.5;
    let gap = 0.003_f32;

    // If the candidate sits inside a figure corridor above a caption, never extend across the
    // caption or body blocks beneath it (`15.1.2`).
    for cap in captions {
        if yc < cap.y0 && y1 > cap.y0 - gap && x1 > cap.x0 - 0.15 && x0 < cap.x1 + 0.15 {
            y1 = (cap.y0 - gap).max(y0 + 1e-4);
        }
    }

    for eb in excluded {
        let h_ov = x1 > eb.x0 && x0 < eb.x1;
        let v_ov = y1 > eb.y0 && y0 < eb.y1;
        if h_ov && v_ov {
            if eb.y0 > yc && eb.y0 - gap > y0 + 0.02 {
                y1 = y1.min(eb.y0 - gap);
            } else if eb.y1 < yc && eb.y1 + gap < y1 - 0.02 {
                y0 = y0.max(eb.y1 + gap);
            }
        }
    }

    NormalizedBBox::new(
        x0.clamp(0.0, 0.999),
        y0.clamp(0.0, 0.999),
        x1.max(x0 + 1e-4).clamp(1e-4, 1.0),
        y1.max(y0 + 1e-4).clamp(1e-4, 1.0),
    )
}

fn pad_without_clipping(
    bbox: &NormalizedBBox,
    padding: f32,
    excluded: &[NormalizedBBox],
) -> DocIntelResult<NormalizedBBox> {
    let mut x0 = (bbox.x0 - padding).max(0.0);
    let mut y0 = (bbox.y0 - padding).max(0.0);
    let mut x1 = (bbox.x1 + padding).min(1.0);
    let mut y1 = (bbox.y1 + padding).min(1.0);

    // Clamp padded edges cleanly away from neighboring text blocks (`0.002` clearance).
    let clearance = 0.002_f32;
    for eb in excluded {
        let v_overlap = y1 > eb.y0 && y0 < eb.y1;
        let h_overlap = x1 > eb.x0 && x0 < eb.x1;
        if v_overlap && eb.x1 <= bbox.x0 + clearance && x0 < eb.x1 + clearance {
            x0 = (eb.x1 + clearance).min(bbox.x0);
        }
        if v_overlap && eb.x0 >= bbox.x1 - clearance && x1 > eb.x0 - clearance {
            x1 = (eb.x0 - clearance).max(bbox.x1);
        }
        if h_overlap && eb.y1 <= bbox.y0 + clearance && y0 < eb.y1 + clearance {
            y0 = (eb.y1 + clearance).min(bbox.y0);
        }
        if h_overlap && eb.y0 >= bbox.y1 - clearance && y1 > eb.y0 - clearance {
            y1 = (eb.y0 - clearance).max(bbox.y1);
        }
    }

    NormalizedBBox::new(
        x0,
        y0,
        x1.max(x0 + 1e-4).min(1.0),
        y1.max(y0 + 1e-4).min(1.0),
    )
}

fn normalize_weights_with_floor(raw: &[f32], floor: f32) -> Vec<f32> {
    if raw.is_empty() {
        return Vec::new();
    }
    let effective_floor = floor.min(1.0 / (raw.len() as f32)).max(0.001);
    let mut w: Vec<f32> = raw
        .iter()
        .map(|&v| {
            if v.is_finite() {
                v.max(effective_floor)
            } else {
                effective_floor
            }
        })
        .collect();
    let sum: f32 = w.iter().sum();
    if sum > 0.0 {
        for val in &mut w {
            *val /= sum;
        }
    } else {
        let uniform = 1.0 / (w.len() as f32);
        w.fill(uniform);
    }
    w
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_ocr::LayoutRegionClass;
    use docintel_pdf::PdfRectPt;
    use docintel_types::ir::{DocumentMetadata, PageIr, TextSpan, CURRENT_IR_SCHEMA_VERSION};
    use docintel_types::DocumentId;
    use tempfile::TempDir;

    fn make_white_page_rgb(w: u32, h: u32) -> Vec<u8> {
        vec![255u8; (w as usize) * (h as usize) * 3]
    }

    fn draw_rgb_rect(buf: &mut [u8], size: [u32; 2], rect: [u32; 4], rgb: [u8; 3]) {
        let [w, h] = size;
        let [x0, y0, x1, y1] = rect;
        for y in y0.min(h)..y1.min(h) {
            for x in x0.min(w)..x1.min(w) {
                let off = ((y * w + x) * 3) as usize;
                buf[off] = rgb[0];
                buf[off + 1] = rgb[1];
                buf[off + 2] = rgb[2];
            }
        }
    }

    #[test]
    fn preserves_embedded_pdf_images_to_sha256_blob_store_without_loss() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // 24x16 RGBA emblem with distinct color quadrants.
        let mut rgba = Vec::with_capacity(24 * 16 * 4);
        for y in 0..16u32 {
            for x in 0..24u32 {
                if x < 12 && y < 8 {
                    rgba.extend_from_slice(&[20, 90, 200, 255]);
                } else {
                    rgba.extend_from_slice(&[240, 180, 30, 255]);
                }
            }
        }

        let img_obj = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 24,
            height_px: 16,
            bbox: NormalizedBBox::new(0.15, 0.25, 0.55, 0.45)?,
            bounds_pt: PdfRectPt {
                left: 89.0,
                bottom: 463.0,
                right: 327.0,
                top: 631.0,
            },
            pixels_rgba: rgba.clone(),
        };

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-541-pdf-img".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: img_obj.bbox,
                    confidence: Confidence::new(1.0)?,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Figure {
                        blob_ref: "pdf:0:img_0".to_string(),
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let saved = preserve_pdf_images_to_blobs(
            &mut doc,
            &[(PageIndex(0), vec![img_obj])],
            &store,
            &limits,
            &cancel,
        )?;
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].provenance, Provenance::RecoveredDirect);
        assert_eq!(saved[0].width_px, 24);
        assert_eq!(saved[0].height_px, 16);

        let BlockKind::Figure { blob_ref } = &doc.pages[0].blocks[0].kind else {
            return Err(DocIntelError::invalid_input("TEST", "expected Figure"));
        };
        assert_eq!(blob_ref, &saved[0].blob_ref);
        assert!(blob_ref.starts_with("sha256:"));

        let audit = verify_media_and_table_preservation(&doc, &store, &limits, &cancel)?;
        assert!(audit.clip_free);
        assert_eq!(audit.verified_figures, 1);

        // Verify stored PNG decodes cleanly back to the exact original quadrant colors!
        let stored_bytes = store.get_bytes(&saved[0].sha256, &limits)?;
        let decoded = decode_image_from_bytes(
            &stored_bytes,
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(decoded.width, 24);
        assert_eq!(decoded.height, 16);
        let ch = decoded.format.channels();
        assert_eq!(decoded.data[0], 20);
        assert_eq!(decoded.data[1], 90);
        assert_eq!(decoded.data[2], 200);
        let last_off = (15 * 24 + 23) * ch;
        assert_eq!(decoded.data[last_off], 240);
        assert_eq!(decoded.data[last_off + 1], 180);
        assert_eq!(decoded.data[last_off + 2], 30);
        Ok(())
    }

    #[test]
    fn preserve_pdf_images_skips_full_page_scan_and_retains_subpage_figure() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let full_scan = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 100,
            height_px: 140,
            bbox: NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?,
            bounds_pt: PdfRectPt {
                left: 0.0,
                bottom: 0.0,
                right: 595.0,
                top: 842.0,
            },
            pixels_rgba: vec![220u8; 100 * 140 * 4],
        };
        let sub_fig = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 1,
            width_px: 24,
            height_px: 16,
            bbox: NormalizedBBox::new(0.20, 0.25, 0.70, 0.50)?,
            bounds_pt: PdfRectPt {
                left: 119.0,
                bottom: 421.0,
                right: 416.5,
                top: 631.5,
            },
            pixels_rgba: vec![120u8; 24 * 16 * 4],
        };

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-311-skip-fullscan".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: full_scan.bbox,
                    confidence: Confidence::new(1.0)?,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Figure {
                        blob_ref: "pdf:0:img_0".to_string(),
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let saved = preserve_pdf_images_to_blobs(
            &mut doc,
            &[(PageIndex(0), vec![full_scan, sub_fig])],
            &store,
            &limits,
            &cancel,
        )?;
        assert_eq!(saved.len(), 1);
        assert_eq!(doc.pages[0].blocks.len(), 1);
        assert!(!is_full_page_scan_bbox(&doc.pages[0].blocks[0].bbox));
        Ok(())
    }

    #[test]
    fn isolates_and_restores_color_diagram_while_stripping_full_page_scan_figure(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = PreserveMediaConfig::default();

        let w = 400u32;
        let h = 500u32;
        let mut rgb = vec![214u8; (w as usize) * (h as usize) * 3];
        for i in (0..rgb.len()).step_by(3) {
            rgb[i + 1] = 208;
            rgb[i + 2] = 196;
        }

        // Top and bottom text regions matching recognized IR text blocks.
        draw_rgb_rect(&mut rgb, [w, h], [40, 36, 350, 62], [28, 28, 28]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 428, 340, 456], [28, 28, 28]);

        // Genuine colorful diagram in the middle corridor (pastel/chromatic + axes).
        draw_rgb_rect(&mut rgb, [w, h], [96, 172, 200, 290], [60, 130, 215]);
        draw_rgb_rect(&mut rgb, [w, h], [176, 195, 296, 315], [45, 175, 110]);
        draw_rgb_rect(&mut rgb, [w, h], [94, 170, 98, 318], [30, 30, 30]);

        let page_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let top_box = NormalizedBBox::new(0.08, 0.06, 0.90, 0.14)?;
        let bot_box = NormalizedBBox::new(0.08, 0.84, 0.88, 0.92)?;

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-311-diagram-restore".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    // Stale full-page Figure that used to mask out the entire page!
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure {
                            blob_ref: "pdf:0:img_0".to_string(),
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: top_box,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Figure 1.2 ML tasks diagram.".to_string(),
                                bbox: top_box,
                                confidence: Confidence::new(0.95)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: bot_box,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "What is GenAI and why is it gaining popularity?".to_string(),
                                bbox: bot_box,
                                confidence: Confidence::new(0.95)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &page_buf,
            &store,
            &config,
            &limits,
            &cancel,
        )?;
        assert_eq!(figs.len(), 1);
        assert!(!is_full_page_scan_bbox(&figs[0].bbox));
        assert!(figs[0].bbox.y0 >= 0.25 && figs[0].bbox.y1 <= 0.75);
        assert_eq!(doc.pages[0].blocks.len(), 3); // 2 Paragraphs + 1 isolated Figure

        // Cropped diagram blob must have light paper normalized toward white and preserve colors.
        let stored_bytes = store.get_bytes(&figs[0].sha256, &limits)?;
        let decoded = decode_image_from_bytes(
            &stored_bytes,
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        let paper_luma = estimate_paper_luma(&decoded.to_gray8());
        assert!(
            paper_luma >= 248,
            "expected cropped scan diagram paper restored near #FFFFFF, got {paper_luma}"
        );
        Ok(())
    }

    #[test]
    fn detects_and_crops_scanned_diagram_without_clipping_adjacent_text() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = PreserveMediaConfig::default();

        let w = 400u32;
        let h = 500u32;
        let mut rgb = make_white_page_rgb(w, h);

        // 1. Paint text bands at top (y=40..70) and bottom (y=420..450) matching Paragraph blocks.
        draw_rgb_rect(&mut rgb, [w, h], [40, 42, 340, 66], [25, 25, 25]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 422, 330, 446], [25, 25, 25]);

        // 2. Paint a structured bar chart / diagram in the clear middle corridor (x=80..300, y=160..340).
        draw_rgb_rect(&mut rgb, [w, h], [80, 160, 86, 340], [10, 10, 10]); // Y-axis
        draw_rgb_rect(&mut rgb, [w, h], [80, 334, 300, 340], [10, 10, 10]); // X-axis
        draw_rgb_rect(&mut rgb, [w, h], [110, 230, 150, 334], [40, 90, 180]); // Bar 1
        draw_rgb_rect(&mut rgb, [w, h], [180, 180, 220, 334], [40, 90, 180]); // Bar 2
        draw_rgb_rect(&mut rgb, [w, h], [250, 260, 290, 334], [40, 90, 180]); // Bar 3

        let page_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;

        let p_top_box = NormalizedBBox::new(0.08, 0.075, 0.88, 0.14)?;
        let p_bot_box = NormalizedBBox::new(0.08, 0.835, 0.85, 0.90)?;

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-541-diagram".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: p_top_box,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Figure 1 revenue growth trend.".to_string(),
                                bbox: p_top_box,
                                confidence: Confidence::new(0.95)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: p_bot_box,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "End of quarterly analysis section.".to_string(),
                                bbox: p_bot_box,
                                confidence: Confidence::new(0.95)?,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &page_buf,
            &store,
            &config,
            &limits,
            &cancel,
        )?;
        assert_eq!(figs.len(), 1);
        assert!(figs[0].cropped_diagram);
        assert_eq!(figs[0].provenance, Provenance::InferredLayout);
        // Diagram crop bounds cover chart region (x around 0.20..0.75, y around 0.32..0.68) with 0 text IoU!
        assert!(figs[0].bbox.iou(&p_top_box) < 0.01);
        assert!(figs[0].bbox.iou(&p_bot_box) < 0.01);
        assert!(figs[0].bbox.x0 <= 0.21 && figs[0].bbox.x1 >= 0.74);
        assert!(figs[0].bbox.y0 <= 0.33 && figs[0].bbox.y1 >= 0.67);

        let audit = verify_media_and_table_preservation(&doc, &store, &limits, &cancel)?;
        assert!(audit.clip_free);
        assert_eq!(audit.verified_figures, 1);
        Ok(())
    }

    #[test]
    fn normalizes_merged_cell_tables_repairs_clipped_bounds_and_computes_col_weights(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = PreserveMediaConfig::default();

        // Construct a 2x3 table where cell (0,0) spans cols 0..2, a spurious colliding cell at (0,1)
        // must be dropped, and a child span on col 2 extends beyond initial table right edge `0.70 -> 0.88`.
        let tight_outer = NormalizedBBox::new(0.10, 0.30, 0.70, 0.50)?;
        let clipped_span_box = NormalizedBBox::new(0.65, 0.42, 0.88, 0.48)?;

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-541-table".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 612.0,
                height_pt: 792.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: tight_outer,
                    confidence: Confidence::new(0.93)?,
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
                                row_span: 1,
                                col_span: 2,
                                spans: vec![TextSpan {
                                    text: "Summary".to_string(),
                                    bbox: NormalizedBBox::new(0.12, 0.31, 0.45, 0.38)?,
                                    confidence: Confidence::new(0.94)?,
                                    provenance: Provenance::RecoveredOcr,
                                    is_handwritten: false,
                                }],
                            },
                            // Colliding cell overlapping merged span (0,0 col_span=2)
                            TableCell {
                                row: 0,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![],
                            },
                            TableCell {
                                row: 1,
                                col: 2,
                                row_span: 1,
                                col_span: 2, // exceeds cols=3 -> must clamp to 1!
                                spans: vec![TextSpan {
                                    text: "Detailed Long Column Entry".to_string(),
                                    bbox: clipped_span_box,
                                    confidence: Confidence::new(0.92)?,
                                    provenance: Provenance::RecoveredOcr,
                                    is_handwritten: false,
                                }],
                            },
                        ],
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let tables = normalize_document_tables(&mut doc, &config, &cancel)?;
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].cell_count, 2);
        assert_eq!(tables[0].merged_cell_count, 1);
        assert!(tables[0].has_header_row);
        // Outer table bbox repaired outward to 0.88 so `clipped_span_box` is unclipped!
        assert!((doc.pages[0].blocks[0].bbox.x1 - 0.88).abs() < 1e-4);

        let col_sum: f32 = tables[0].col_widths_frac.iter().sum();
        let row_sum: f32 = tables[0].row_heights_frac.iter().sum();
        assert!((col_sum - 1.0).abs() < 1e-4);
        assert!((row_sum - 1.0).abs() < 1e-4);
        // Column 2 holds longer text than columns 0..1 -> gets larger proportional width weight.
        assert!(tables[0].col_widths_frac[2] > tables[0].col_widths_frac[0]);

        let audit = verify_media_and_table_preservation(&doc, &store, &limits, &cancel)?;
        assert!(audit.clip_free);
        assert_eq!(audit.verified_tables, 1);
        Ok(())
    }

    #[test]
    fn enforces_config_bounds_and_cancellation_for_media_and_tables() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();

        let bad = PreserveMediaConfig {
            crop_padding_frac: 0.25,
            ..PreserveMediaConfig::default()
        };
        assert!(bad.validate().is_err());

        let mut doc = DocumentIr::new(
            DocumentId("doc-541-cancel".to_string()),
            DocumentMetadata::default(),
        );
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(preserve_pdf_images_to_blobs(&mut doc, &[], &store, &limits, &cancelled).is_err());
        assert!(
            normalize_document_tables(&mut doc, &PreserveMediaConfig::default(), &cancelled)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn preserves_venn_diagram_with_internal_labels_and_absorbs_redundant_text() -> DocIntelResult<()>
    {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let w = 400u32;
        let h = 600u32;
        let mut rgb = make_white_page_rgb(w, h);

        let draw_ellipse = |buf: &mut [u8], cx: f32, cy: f32, rx: f32, ry: f32, col: [u8; 3]| {
            for py in 0..h {
                for px in 0..w {
                    let dx = (px as f32 - cx) / rx;
                    let dy = (py as f32 - cy) / ry;
                    let r2 = dx * dx + dy * dy;
                    if (0.90..=1.08).contains(&r2) {
                        let off = ((py as usize) * (w as usize) + (px as usize)) * 3;
                        buf[off] = col[0];
                        buf[off + 1] = col[1];
                        buf[off + 2] = col[2];
                    }
                }
            }
        };
        draw_ellipse(&mut rgb, 200.0, 115.0, 100.0, 82.0, [40, 40, 40]);
        draw_ellipse(&mut rgb, 200.0, 128.0, 74.0, 56.0, [45, 70, 140]);
        draw_ellipse(&mut rgb, 165.0, 142.0, 32.0, 26.0, [50, 110, 80]);
        draw_ellipse(&mut rgb, 235.0, 142.0, 32.0, 26.0, [130, 70, 50]);

        let label_ai = NormalizedBBox::new(0.42, 0.08, 0.62, 0.11)?;
        let label_ml = NormalizedBBox::new(0.43, 0.14, 0.60, 0.17)?;
        let label_disc = NormalizedBBox::new(0.36, 0.22, 0.48, 0.25)?;
        let label_gen = NormalizedBBox::new(0.55, 0.22, 0.66, 0.25)?;
        let caption_box = NormalizedBBox::new(0.28, 0.35, 0.78, 0.38)?;
        let standalone_heading_box = NormalizedBBox::new(0.10, 0.41, 0.26, 0.44)?;
        let prose_box = NormalizedBBox::new(0.10, 0.46, 0.92, 0.56)?;

        draw_rgb_rect(&mut rgb, [w, h], [112, 212, 312, 224], [30, 30, 30]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 248, 104, 262], [20, 20, 20]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 278, 368, 330], [20, 20, 20]);

        let page_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let mk_para = |text: &str, bbox: NormalizedBBox, ord: u32, is_h: bool| -> BlockIr {
            let span = TextSpan {
                text: text.to_string(),
                bbox,
                confidence: Confidence::new(0.95).unwrap_or_else(|_| unreachable!()),
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            BlockIr {
                reading_order: ord,
                bbox,
                confidence: Confidence::new(0.95).unwrap_or_else(|_| unreachable!()),
                provenance: Provenance::RecoveredOcr,
                kind: if is_h {
                    BlockKind::Heading {
                        level: 2,
                        spans: vec![span],
                    }
                } else {
                    BlockKind::Paragraph { spans: vec![span] }
                },
                lines: Vec::new(),
            }
        };

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-611-venn".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_para("Artificial Intelligence", label_ai, 0, true),
                    mk_para("Machine Learning", label_ml, 1, false),
                    mk_para("Discriminative", label_disc, 2, false),
                    mk_para("Generative", label_gen, 3, false),
                    mk_para(
                        "Figure 1.1: The relationship between AI and ML",
                        caption_box,
                        4,
                        false,
                    ),
                    mk_para("Discriminative", standalone_heading_box, 5, true),
                    mk_para(
                        "Discriminative models classify data by learning the differences between classes based on input features.",
                        prose_box,
                        6,
                        false,
                    ),
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &page_buf,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            1,
            "expected 1 unified Venn Figure, got {figs:?}"
        );
        assert!(figs[0].bbox.y0 <= 0.08 && figs[0].bbox.y1 >= 0.28);
        assert!(figs[0].bbox.x0 <= 0.28 && figs[0].bbox.x1 >= 0.72);
        assert_eq!(doc.pages[0].blocks.len(), 4);
        assert!(doc.pages[0]
            .blocks
            .iter()
            .any(|b| extract_block_text(b).contains("Figure 1.1")));
        assert!(doc.pages[0]
            .blocks
            .iter()
            .any(|b| extract_block_text(b) == "Discriminative"));
        assert!(doc.pages[0]
            .blocks
            .iter()
            .any(|b| extract_block_text(b).contains("Discriminative models classify")));
        Ok(())
    }

    #[test]
    fn isolates_signature_stroke_without_false_positiving_plain_heading() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let w = 400u32;
        let h = 500u32;
        let mut rgb = make_white_page_rgb(w, h);
        draw_rgb_rect(&mut rgb, [w, h], [40, 40, 140, 58], [20, 20, 20]);
        for step in 0..160u32 {
            let px = 60 + step;
            let py = (392.0 + 9.0 * ((step as f32) * 0.14).sin()) as u32;
            for dy in 0..3u32 {
                let off = (((py + dy) as usize) * (w as usize) + (px as usize)) * 3;
                rgb[off] = 15;
                rgb[off + 1] = 35;
                rgb[off + 2] = 110;
            }
        }
        let page_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let h_box = NormalizedBBox::new(0.09, 0.075, 0.36, 0.125)?;
        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-611-sig".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: h_box,
                    confidence: Confidence::new(0.95)?,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Heading {
                        level: 2,
                        spans: vec![TextSpan {
                            text: "Authorization".to_string(),
                            bbox: h_box,
                            confidence: Confidence::new(0.95)?,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &page_buf,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(figs.len(), 1);
        assert!(figs[0].bbox.y0 >= 0.74 && figs[0].bbox.y1 <= 0.85);
        assert_eq!(doc.pages[0].blocks.len(), 2);
        Ok(())
    }

    #[test]
    fn stream_a_faint_venn_diagram_chart_and_signature_extract_with_high_iou_and_zero_prose_crops_12_1_1(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Stream A neutral white paper (luma=250):
        // - Top: faint 1px gray Venn diagram (luma=236) at [0.22..0.78, 0.08..0.32]
        // - Middle: confirmed multi-word prose paragraph [0.10..0.90, 0.40..0.52] (0 prose crops!)
        // - Bottom-left: color bar chart [0.10..0.46, 0.62..0.82]
        // - Bottom-right: signature [0.58..0.88, 0.70..0.78]
        let w = 400u32;
        let h = 500u32;
        let mut rgb = vec![250u8; (w as usize) * (h as usize) * 3];

        // Faint gray circles (1px border, luma 236 on 250 paper) inside neural Diagram hint.
        for cy_px in [96i32, 108] {
            for (cx_px, rad) in [(165i32, 42i32), (235i32, 42i32)] {
                for y in (cy_px - rad - 1).max(0)..=(cy_px + rad + 1).min(h as i32 - 1) {
                    for x in (cx_px - rad - 1).max(0)..=(cx_px + rad + 1).min(w as i32 - 1) {
                        let d =
                            (((x - cx_px) * (x - cx_px) + (y - cy_px) * (y - cy_px)) as f32).sqrt();
                        if (d - rad as f32).abs() <= 1.2 {
                            let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
                            rgb[off] = 236;
                            rgb[off + 1] = 236;
                            rgb[off + 2] = 236;
                        }
                    }
                }
            }
        }
        // Prose bars in middle corridor (must stay masked as text).
        draw_rgb_rect(&mut rgb, [w, h], [40, 205, 360, 218], [20, 20, 20]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 232, 340, 245], [20, 20, 20]);
        // Color bar chart bottom-left.
        draw_rgb_rect(&mut rgb, [w, h], [48, 325, 76, 405], [30, 110, 220]);
        draw_rgb_rect(&mut rgb, [w, h], [92, 345, 120, 405], [220, 80, 45]);
        draw_rgb_rect(&mut rgb, [w, h], [136, 315, 164, 405], [40, 170, 95]);
        // Handwritten blue ink signature bottom-right.
        for step in 0..100u32 {
            let px = 240 + step;
            let py = (368.0 + 7.0 * ((step as f32) * 0.18).sin()) as u32;
            for dy in 0..2u32 {
                let off = (((py + dy) as usize) * (w as usize) + (px as usize)) * 3;
                rgb[off] = 15;
                rgb[off + 1] = 40;
                rgb[off + 2] = 150;
            }
        }

        let stream_a = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let prose_box = NormalizedBBox::new(0.09, 0.39, 0.91, 0.52)?;
        let prose_span = TextSpan {
            text: "This long prose paragraph explains system evaluation across benchmarks."
                .to_string(),
            bbox: prose_box,
            confidence: Confidence::new(0.96)?,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-1211-stream-a-assets".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: prose_box,
                    confidence: Confidence::new(0.96)?,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![prose_span],
                    },
                    lines: Vec::new(),
                }],
            }],
        };

        let gt_venn = NormalizedBBox::new(0.30, 0.10, 0.70, 0.32)?;
        let neural_hints = vec![
            DetectedLayoutRegion {
                class_kind: LayoutRegionClass::Diagram,
                bbox: gt_venn,
                confidence: 0.92,
            },
            DetectedLayoutRegion {
                class_kind: LayoutRegionClass::Chart,
                bbox: NormalizedBBox::new(0.11, 0.62, 0.43, 0.82)?,
                confidence: 0.90,
            },
            DetectedLayoutRegion {
                class_kind: LayoutRegionClass::Signature,
                bbox: NormalizedBBox::new(0.58, 0.70, 0.87, 0.79)?,
                confidence: 0.88,
            },
        ];

        let figs = detect_and_crop_page_diagrams_with_hints(
            &mut doc,
            PageIndex(0),
            &stream_a,
            &store,
            &neural_hints,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            3,
            "expected Diagram + Chart + Signature, got: {figs:?}"
        );
        assert!(
            figs.iter().any(|f| f.bbox.iou(&gt_venn) >= 0.85),
            "expected faint Stream A Venn diagram IoU >= 0.85, got: {figs:?}"
        );
        // Zero prose-fragment crops anywhere near the prose block!
        assert!(
            figs.iter().all(|f| f.bbox.iou(&prose_box) < 0.05),
            "prose fragment erroneously cropped as figure: {figs:?}"
        );
        Ok(())
    }

    #[test]
    fn stage_15_1_1_audit_page2_layout_box_vs_pixel_crop_coordinates() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Deterministic Page 2 geometry mirroring `dokumen.pub` Page 2 camera capture:
        // - Top-half Venn diagram `[0.24..0.72, 0.05..0.31]` (faint gray concentric arcs + fill)
        // - Caption `"Figure 1.1: The relationship between AI and ML"` at `[0.33..0.69, 0.34..0.365]`
        // - Section heading `"Discriminative"` + P1/P2 high-contrast text `[0.14..0.85, 0.38..0.56]`
        let w = 600u32;
        let h = 840u32;
        let mut rgb = vec![240u8; (w as usize) * (h as usize) * 3];

        // Faint gray Venn arcs + light tint fill inside top half (y0 = 0.05..0.31 -> py = 42..260).
        let outer = (288.0f32, 148.0f32, 130.0f32, 92.0f32);
        let ml = (288.0f32, 162.0f32, 95.0f32, 64.0f32);
        let disc = (242.0f32, 184.0f32, 42.0f32, 28.0f32);
        let gen = (334.0f32, 184.0f32, 42.0f32, 28.0f32);
        for y in 0..h {
            for x in 0..w {
                let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
                let xf = x as f32;
                let yf = y as f32;
                let d_o = (((xf - outer.0) / outer.2).powi(2) + ((yf - outer.1) / outer.3).powi(2))
                    .sqrt();
                let d_m = (((xf - ml.0) / ml.2).powi(2) + ((yf - ml.1) / ml.3).powi(2)).sqrt();
                let d_d =
                    (((xf - disc.0) / disc.2).powi(2) + ((yf - disc.1) / disc.3).powi(2)).sqrt();
                let d_g = (((xf - gen.0) / gen.2).powi(2) + ((yf - gen.1) / gen.3).powi(2)).sqrt();
                if (d_o - 1.0).abs() <= 0.025
                    || (d_m - 1.0).abs() <= 0.03
                    || (d_d - 1.0).abs() <= 0.045
                    || (d_g - 1.0).abs() <= 0.045
                {
                    rgb[off] = 188;
                    rgb[off + 1] = 190;
                    rgb[off + 2] = 194;
                }
            }
        }
        // Body paragraph strokes in middle corridor (y = 0.40..0.56 -> py = 336..470).
        draw_rgb_rect(&mut rgb, [w, h], [84, 342, 510, 354], [24, 24, 24]);
        draw_rgb_rect(&mut rgb, [w, h], [84, 362, 510, 374], [24, 24, 24]);
        draw_rgb_rect(&mut rgb, [w, h], [84, 396, 510, 408], [24, 24, 24]);
        draw_rgb_rect(&mut rgb, [w, h], [84, 418, 510, 430], [24, 24, 24]);
        draw_rgb_rect(&mut rgb, [w, h], [84, 440, 510, 452], [24, 24, 24]);

        let page_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let conf_hi = Confidence::new(0.97)?;
        let mk_para = |text: &str, bbox: NormalizedBBox, ord: u32| BlockIr {
            reading_order: ord,
            bbox,
            confidence: conf_hi,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![TextSpan {
                    text: text.to_string(),
                    bbox,
                    confidence: conf_hi,
                    provenance: Provenance::RecoveredOcr,
                    is_handwritten: false,
                }],
            },
            lines: Vec::new(),
        };

        let expected_venn_bounds = NormalizedBBox::new(0.24, 0.05, 0.72, 0.31)?;
        let caption_box = NormalizedBBox::new(0.32, 0.335, 0.70, 0.362)?;
        let p1_box = NormalizedBBox::new(0.14, 0.398, 0.86, 0.455)?;
        let p2_box = NormalizedBBox::new(0.14, 0.468, 0.86, 0.560)?;

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-1511-page2-audit".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 432.0,
                height_pt: 612.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_para(
                        "Artificial Intelligence",
                        NormalizedBBox::new(0.41, 0.09, 0.55, 0.115)?,
                        0,
                    ),
                    mk_para(
                        "Machine Learning",
                        NormalizedBBox::new(0.41, 0.15, 0.55, 0.175)?,
                        1,
                    ),
                    mk_para(
                        "Discriminative",
                        NormalizedBBox::new(0.36, 0.21, 0.45, 0.235)?,
                        2,
                    ),
                    mk_para(
                        "Generative",
                        NormalizedBBox::new(0.51, 0.21, 0.60, 0.235)?,
                        3,
                    ),
                    mk_para(
                        "Figure 1.1: The relationship between AI and ML",
                        caption_box,
                        4,
                    ),
                    mk_para(
                        "Discriminative models classify data by learning the differences between classes based on input features.",
                        p1_box,
                        5,
                    ),
                    mk_para(
                        "Discriminative models can be used for both classification and regression tasks.",
                        p2_box,
                        6,
                    ),
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &page_buf,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;

        assert_eq!(figs.len(), 1, "expected 1 isolated Figure, got {figs:?}");
        let fig = &figs[0];
        let px0 = (fig.bbox.x0 * w as f32).floor() as u32;
        let py0 = (fig.bbox.y0 * h as f32).floor() as u32;
        let px1 = (fig.bbox.x1 * w as f32).ceil() as u32;
        let py1 = (fig.bbox.y1 * h as f32).ceil() as u32;

        // Audit log: layout-box vs top-left pixel crop vs bottom-up PDF rect.
        let pdf_lly = (1.0 - fig.bbox.y1) * 612.0;
        let pdf_ury = (1.0 - fig.bbox.y0) * 612.0;
        // Recompute synthetic Y-flip bug (treating top-down `y0..y1` as bottom-up without `1.0 - y`
        // or applying double Y-flip in image crop space):
        let double_flipped_py0 = ((1.0 - fig.bbox.y1) * h as f32).floor() as u32;
        let double_flipped_py1 = ((1.0 - fig.bbox.y0) * h as f32).ceil() as u32;
        eprintln!(
            "[STAGE 15.1.1 AUDIT] layout_box=[{:.4}, {:.4}, {:.4}, {:.4}] crop_px=[{}, {}, {}, {}] size={}x{} pdf_bottom_up_y=[{:.2}..{:.2}] double_flipped_crop_px_y=[{}..{}] expected_venn=[{:.4}, {:.4}, {:.4}, {:.4}]",
            fig.bbox.x0,
            fig.bbox.y0,
            fig.bbox.x1,
            fig.bbox.y1,
            px0,
            py0,
            px1,
            py1,
            fig.width_px,
            fig.height_px,
            pdf_lly,
            pdf_ury,
            double_flipped_py0,
            double_flipped_py1,
            expected_venn_bounds.x0,
            expected_venn_bounds.y0,
            expected_venn_bounds.x1,
            expected_venn_bounds.y1,
        );

        assert!(
            expected_venn_bounds.y0 < 0.45 && fig.bbox.y0 < 0.45,
            "expected top-half Venn bounds (y0 < 0.45), got layout={:?}",
            fig.bbox
        );
        assert!(
            double_flipped_py0 > (h / 2),
            "reproduced Y-flip offset places crop in lower page half: [{double_flipped_py0}..{double_flipped_py1}]"
        );
        Ok(())
    }

    #[test]
    fn stage_15_1_2_coordinate_unification_crops_top_half_venn_with_zero_prose_bleed_and_iou_ge_085(
    ) -> DocIntelResult<()> {
        use docintel_types::ProjectiveMatrix3x3;

        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR_1512".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Simulate shadow-flattened cropped Stream A buffer (`560x760`, corresponding to
        // `crop_bounds = [0.05..0.95, 0.04..0.94]` inside a larger pre-crop `622x844` frame).
        let w = 560u32;
        let h = 760u32;
        let mut rgb = vec![248u8; (w as usize) * (h as usize) * 3];

        // Venn circles drawn in crop-space `[0.24..0.74, 0.07..0.33]` (`px: 134..414, py: 53..251`).
        for y in 45..256 {
            for x in 125..425 {
                let dx = x as f32 - 274.0;
                let dy = y as f32 - 152.0;
                let r_o = (dx * dx / (132.0 * 132.0) + dy * dy / (92.0 * 92.0)).sqrt();
                let r_m = (dx * dx / (96.0 * 96.0) + dy * dy / (64.0 * 64.0)).sqrt();
                if (r_o - 1.0).abs() < 0.03 || (r_m - 1.0).abs() < 0.04 {
                    let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
                    rgb[off] = 65;
                    rgb[off + 1] = 85;
                    rgb[off + 2] = 140;
                }
            }
        }
        // High-contrast body text bars strictly below caption (`py = 310..420`, crop y = 0.408..0.553)
        // colored pure black [10, 10, 10] to verify zero prose pixels enter Figure 1.1 crop.
        for py in [312u32, 336, 360, 384] {
            draw_rgb_rect(&mut rgb, [w, h], [44, py, 516, py + 12], [10, 10, 10]);
        }

        let stream_a = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let crop_bounds = NormalizedBBox::new(0.05, 0.04, 0.95, 0.94)?;
        let crop_to_post = ProjectiveMatrix3x3::from_scale_translate(
            f64::from(crop_bounds.width()),
            f64::from(crop_bounds.height()),
            f64::from(crop_bounds.x0),
            f64::from(crop_bounds.y0),
        );
        let post_to_crop = crop_to_post
            .invert()
            .unwrap_or_else(ProjectiveMatrix3x3::identity);
        let gt = PageGeometryTransform {
            source_width_px: 622,
            source_height_px: 844,
            post_deskew_width_px: 622,
            post_deskew_height_px: 844,
            cropped_width_px: w,
            cropped_height_px: h,
            coarse_rotation_deg: 0,
            deskew_angle_deg: 0.0,
            crop_bounds: Some(crop_bounds),
            applied_perspective: false,
            crop_to_post_deskew_norm: crop_to_post,
            post_deskew_to_crop_norm: post_to_crop,
            post_deskew_to_source_norm: ProjectiveMatrix3x3::identity(),
            source_to_post_deskew_norm: ProjectiveMatrix3x3::identity(),
        };

        // Pre-crop IR blocks mapped via `crop_to_post` (matching real `post_deskew_ocr`).
        let map_post = |b: NormalizedBBox| {
            PageGeometryTransform::map_bbox_with_matrix(b, &gt.crop_to_post_deskew_norm)
                .unwrap_or(b)
        };
        let conf = Confidence::new(0.97)?;
        let mk_p = |text: &str, crop_b: NormalizedBBox, ord: u32| {
            let pb = map_post(crop_b);
            BlockIr {
                reading_order: ord,
                bbox: pb,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Paragraph {
                    spans: vec![TextSpan {
                        text: text.to_string(),
                        bbox: pb,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        is_handwritten: false,
                    }],
                },
                lines: Vec::new(),
            }
        };

        let crop_venn_gt = NormalizedBBox::new(0.24, 0.07, 0.74, 0.33)?;
        let expected_ir_venn = map_post(crop_venn_gt);
        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-1512-unify".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 432.0,
                height_pt: 612.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_p(
                        "Artificial Intelligence",
                        NormalizedBBox::new(0.41, 0.11, 0.56, 0.14)?,
                        0,
                    ),
                    mk_p(
                        "Machine Learning",
                        NormalizedBBox::new(0.41, 0.17, 0.56, 0.20)?,
                        1,
                    ),
                    mk_p(
                        "Figure 1.1: The relationship between AI and ML",
                        NormalizedBBox::new(0.30, 0.355, 0.72, 0.382)?,
                        2,
                    ),
                    mk_p(
                        "Discriminative models classify data by learning the differences between classes.",
                        NormalizedBBox::new(0.07, 0.405, 0.93, 0.52)?,
                        3,
                    ),
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams_aligned(
            &mut doc,
            PageIndex(0),
            &stream_a,
            &store,
            &[],
            Some(&gt),
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            1,
            "expected 1 aligned Venn Figure, got {figs:?}"
        );
        let iou = figs[0].bbox.iou(&expected_ir_venn);
        assert!(
            iou >= 0.85,
            "expected Figure 1.1 IoU >= 0.85 against {:?}, got {:?} (IoU={iou:.4})",
            expected_ir_venn,
            figs[0].bbox
        );

        // Decode actual cropped PNG and verify zero pure-black prose pixels [10,10,10] leaked in!
        let cropped_png = decode_image_from_bytes(
            &store.get_bytes(&figs[0].sha256, &limits)?,
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        let cropped_rgb = cropped_png.to_rgb8();
        let leaked_black_px = cropped_rgb
            .chunks_exact(3)
            .filter(|px| px[0] < 25 && px[1] < 25 && px[2] < 25)
            .count();
        assert_eq!(
            leaked_black_px, 0,
            "expected 0 body-text pixels leaked inside Venn figure crop, got {leaked_black_px}"
        );
        Ok(())
    }

    #[test]
    fn stage_15_2_1_cropped_page2_venn_diagram_is_crisp_white_with_intact_circles_and_labels(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Warm shaded Page 2 paper (`R=242..226`, `G=236..220`, `B=224..208`) with Venn diagram at
        // top half containing outer & middle faint arcs, shaded Discriminative/Generative ovals,
        // and crisp internal label strokes (`AI`, `ML`, `Discriminative`, `Generative`),
        // plus caption and body prose below (`y >= 0.352`).
        let (w, h) = (500u32, 700u32);
        let mut rgb = vec![0u8; (w as usize) * (h as usize) * 3];
        for y in 0..h {
            for x in 0..w {
                let shade = ((x * 16) / w) as u8;
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 242 - shade;
                rgb[off + 1] = 236 - shade;
                rgb[off + 2] = 224 - shade;
            }
        }

        // Inner oval tints for Discriminative & Generative inside Venn (`(210, 148)` and `(290, 148)`).
        for (cx, cy, rx, ry) in [(210i32, 148i32, 28i32, 18i32), (290, 148, 28, 18)] {
            for y in (cy - ry)..=(cy + ry) {
                for x in (cx - rx)..=(cx + rx) {
                    let nx = (x - cx) as f32 / rx as f32;
                    let ny = (y - cy) as f32 / ry as f32;
                    if nx * nx + ny * ny <= 1.0 {
                        let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
                        rgb[off] = 186;
                        rgb[off + 1] = 186;
                        rgb[off + 2] = 186;
                    }
                }
            }
        }

        // Outer & middle faint Venn ellipses + inner circle borders.
        let paint_ellipse = |buf: &mut [u8], cx: i32, cy: i32, rx: i32, ry: i32, luma: u8| {
            for y in (cy - ry - 2).max(0)..=(cy + ry + 2).min(h as i32 - 1) {
                for x in (cx - rx - 2).max(0)..=(cx + rx + 2).min(w as i32 - 1) {
                    let nx = (x - cx) as f32 / rx as f32;
                    let ny = (y - cy) as f32 / ry as f32;
                    let r = (nx * nx + ny * ny).sqrt();
                    if (r - 1.0).abs() <= 0.025 {
                        let off = ((y as usize) * (w as usize) + (x as usize)) * 3;
                        buf[off] = luma;
                        buf[off + 1] = luma;
                        buf[off + 2] = luma;
                    }
                }
            }
        };
        paint_ellipse(&mut rgb, 250, 130, 125, 82, 118); // Outer AI ellipse
        paint_ellipse(&mut rgb, 250, 140, 96, 56, 132); // ML ellipse
        paint_ellipse(&mut rgb, 210, 148, 28, 18, 136); // Discriminative oval border
        paint_ellipse(&mut rgb, 290, 148, 28, 18, 136); // Generative oval border

        // Internal label glyph strokes (AI / ML / Discriminative / Generative).
        for &(lx, ly) in &[(226u32, 66u32), (226, 102), (194, 144), (274, 144)] {
            draw_rgb_rect(&mut rgb, [w, h], [lx, ly, lx + 34, ly + 8], [52, 50, 48]);
        }

        // Caption + body prose below figure.
        draw_rgb_rect(&mut rgb, [w, h], [150, 252, 350, 266], [30, 30, 30]);
        draw_rgb_rect(&mut rgb, [w, h], [40, 292, 460, 345], [22, 22, 22]);

        let page_img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let conf = Confidence::new(0.96)?;
        let mk_block = |text: &str, bbox: NormalizedBBox, ord: u32| BlockIr {
            reading_order: ord,
            bbox,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![TextSpan {
                    text: text.to_string(),
                    bbox,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    is_handwritten: false,
                }],
            },
            lines: Vec::new(),
        };

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-1521-venn-restore".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 432.0,
                height_pt: 612.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_block(
                        "Artificial Intelligence",
                        NormalizedBBox::new(0.43, 0.088, 0.56, 0.114)?,
                        0,
                    ),
                    mk_block(
                        "Machine Learning",
                        NormalizedBBox::new(0.43, 0.138, 0.56, 0.165)?,
                        1,
                    ),
                    mk_block(
                        "Figure 1.1: The relationship between AI and ML",
                        NormalizedBBox::new(0.28, 0.352, 0.72, 0.386)?,
                        2,
                    ),
                    mk_block(
                        "Discriminative models classify data by learning feature differences.",
                        NormalizedBBox::new(0.06, 0.405, 0.94, 0.505)?,
                        3,
                    ),
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams_aligned(
            &mut doc,
            PageIndex(0),
            &page_img,
            &store,
            &[],
            None,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(figs.len(), 1, "figs={figs:?}");
        assert!(
            figs[0].bbox.y0 < 0.15 && figs[0].bbox.y1 <= 0.35,
            "expected top-half Venn crop bounds, got {:?} (all={figs:?})",
            figs[0].bbox
        );

        let decoded = decode_image_from_bytes(
            &store.get_bytes(&figs[0].sha256, &limits)?,
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        let out_rgb = decoded.to_rgb8();
        let pure_white = out_rgb
            .chunks_exact(3)
            .filter(|p| p[0] == 255 && p[1] == 255 && p[2] == 255)
            .count();
        let total_px = (decoded.width as usize) * (decoded.height as usize);
        let white_ratio = pure_white as f64 / (total_px.max(1) as f64);
        assert!(
            white_ratio >= 0.70,
            "expected crisp #FFFFFF paper restoration inside Venn crop >= 0.70, got {white_ratio:.3}"
        );

        // Verify dark label strokes inside AI/ML region remain deep, crisp, and legible.
        let dark_ink = out_rgb
            .chunks_exact(3)
            .filter(|p| p[0] < 90 && p[1] < 90 && p[2] < 90)
            .count();
        assert!(
            dark_ink >= 400,
            "expected crisp internal Venn labels/arcs preserved, dark_ink={dark_ink}"
        );

        // Verify subtle shaded midtone fill (~150..235) inside inner Discriminative/Generative ovals survived.
        let shaded_midtones = out_rgb
            .chunks_exact(3)
            .filter(|p| (150..=238).contains(&p[0]) && p[0].abs_diff(p[2]) <= 8)
            .count();
        assert!(
            shaded_midtones >= 800,
            "expected shaded inner Venn oval fills & anti-aliased arcs intact, got {shaded_midtones}"
        );
        Ok(())
    }

    #[test]
    fn flowchart_above_figure_caption_is_never_split_into_table_and_crops_intact(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_TMPDIR_FAILED".to_string(),
        })?;
        let store = BlobStore::open(dir.path().join("blobs"))?;

        // Synthesize Page 4 layout (600x840):
        // - Top prose paragraph: y=[0.06..0.16]
        // - Flowchart (root box + branch arrows + 2x4 bottom node boxes): y=[0.20..0.60], x=[0.16..0.84]
        // - Caption: "Figure 1.2: Popular ML-powered tasks" at y=[0.63..0.66]
        // - False OCR BlockKind::Table covering the bottom node grid y=[0.42..0.60]
        let w = 600u32;
        let h = 840u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        let mut draw_box = |x0: u32, y0: u32, x1: u32, y1: u32| {
            for x in x0..=x1 {
                for y in [y0, y0 + 1, y1.saturating_sub(1), y1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 40;
                    rgb[off + 1] = 40;
                    rgb[off + 2] = 40;
                }
            }
            for y in y0..=y1 {
                for x in [x0, x0 + 1, x1.saturating_sub(1), x1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 40;
                    rgb[off + 1] = 40;
                    rgb[off + 2] = 40;
                }
            }
        };
        // Root node + 2 branch nodes + bottom 2x4 flowchart boxes (y=350..495)
        draw_box(220, 175, 380, 215);
        draw_box(130, 275, 240, 315);
        draw_box(360, 275, 470, 315);
        for col_x in [105u32, 200, 320, 415] {
            for row_y in [355u32, 405, 455] {
                draw_box(col_x, row_y, col_x + 80, row_y + 36);
            }
        }
        // Vertical & horizontal connectors
        for y in 215..275u32 {
            let off = ((y * w + 300) * 3) as usize;
            rgb[off..off + 3].copy_from_slice(&[40, 40, 40]);
        }
        for x in 180..420u32 {
            let off = ((245 * w + x) * 3) as usize;
            rgb[off..off + 3].copy_from_slice(&[40, 40, 40]);
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;

        let conf = Confidence::new(0.95)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        let mut doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("flowchart-page4".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.10, 0.06, 0.88, 0.16)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Discriminative and generative models are used for different purposes. Figure 1.2 shows popular tasks.",
                                0.10,
                                0.06,
                                0.88,
                                0.16,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    // False Table detected from bottom flowchart boxes
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.16, 0.42, 0.84, 0.59)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 3,
                            cols: 4,
                            has_explicit_borders: false,
                            header_fill_rgb: None,
                            row_y: Vec::new(),
                            col_x: Vec::new(),
                            cells: vec![TableCell {
                                row: 0,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![mk_span("Image Segmentation", 0.17, 0.43, 0.31, 0.46)?],
                            }],
                        },
                        lines: Vec::new(),
                    },
                    // Stray internal label below bottom box
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.20, 0.56, 0.32, 0.58)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span("Recognition", 0.20, 0.56, 0.32, 0.58)?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.32, 0.63, 0.68, 0.66)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Figure 1.2: Popular ML-powered tasks",
                                0.32,
                                0.63,
                                0.68,
                                0.66,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &img,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            1,
            "expected 1 intact flowchart figure, got {figs:?}"
        );
        assert!(
            figs[0].bbox.y0 <= 0.24 && figs[0].bbox.y1 >= 0.55,
            "intact flowchart figure must span root through bottom node grid, got {:?}",
            figs[0].bbox
        );
        let page = &doc.pages[0];
        assert!(
            !page
                .blocks
                .iter()
                .any(|b| matches!(b.kind, BlockKind::Table { .. })),
            "false flowchart Table must be removed above Figure caption"
        );
        assert!(
            page.blocks
                .iter()
                .any(|b| extract_block_text(b).contains("Figure 1.2")),
            "Figure 1.2 caption must remain intact"
        );
        Ok(())
    }

    #[test]
    fn stage_20_1_1_detects_7_box_horizontal_flowchart_above_figure_caption_with_iou_ge_085(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_TMPDIR_FAILED".to_string(),
        })?;
        let store = BlobStore::open(dir.path().join("blobs"))?;

        // Synthesize Page 10 layout (900x1200):
        // - Top prose + numbered list 1..2: y=[0.06..0.21]
        // - 7-box horizontal flowchart Figure 1.6 with arrow connectors:
        //   x=[0.11..0.95], y=[0.335..0.388] (disconnected boxes + 6 short arrows)
        // - Caption: "Figure 1.6: ML system design steps" at y=[0.400..0.425]
        let w = 900u32;
        let h = 1200u32;
        let mut rgb = vec![250u8; (w * h * 3) as usize];
        let mut draw_rect = |x0: u32, y0: u32, x1: u32, y1: u32| {
            for x in x0..=x1 {
                for y in [y0, y0 + 1, y1.saturating_sub(1), y1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[55, 55, 55]);
                }
            }
            for y in y0..=y1 {
                for x in [x0, x0 + 1, x1.saturating_sub(1), x1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[55, 55, 55]);
                }
            }
        };
        let box_coords: [(u32, u32, u32, u32); 7] = [
            (105, 405, 195, 463),
            (215, 405, 315, 463),
            (335, 405, 425, 463),
            (445, 405, 535, 463),
            (555, 405, 645, 463),
            (665, 405, 755, 463),
            (775, 405, 855, 463),
        ];
        for &(x0, y0, x1, y1) in &box_coords {
            draw_rect(x0, y0, x1, y1);
        }
        for (i, &(x0, y0, x1, _y1)) in box_coords.iter().enumerate() {
            // Draw small text strokes inside each box.
            for py in [y0 + 22, y0 + 23, y0 + 36, y0 + 37] {
                for px in (x0 + 14)..(x1 - 14) {
                    if px % 5 < 3 {
                        let off = ((py * w + px) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[42, 42, 42]);
                    }
                }
            }
            // Draw disconnected horizontal arrow between box i and box i+1 (2px gap each side).
            if let Some(&(nx0, _, _, _)) = box_coords.get(i + 1) {
                for px in (x1 + 2)..(nx0 - 2) {
                    for py in [433u32, 434] {
                        let off = ((py * w + px) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[50, 50, 50]);
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;

        let conf = Confidence::new(0.95)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        let mut doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("flowchart-page10-7box".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.12, 0.07, 0.94, 0.14)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "To succeed in a GenAI system design interview, follow this structured framework.",
                                0.12,
                                0.07,
                                0.94,
                                0.14,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    // Internal node label misclassified by OCR as a ListItem (the exact Page 10 defect!)
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.24, 0.352, 0.348, 0.382)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span("• Problem as an ML Task", 0.24, 0.352, 0.348, 0.382)?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.75, 0.342, 0.835, 0.384)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 3,
                            spans: vec![mk_span("Overall ML System Design", 0.75, 0.342, 0.835, 0.384)?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.38, 0.400, 0.72, 0.425)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Figure 1.6: ML system design steps",
                                0.38,
                                0.400,
                                0.72,
                                0.425,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &img,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            1,
            "expected 1 unified Figure 1.6 flowchart, got {figs:?}"
        );
        let gt = NormalizedBBox::new(105.0 / 900.0, 405.0 / 1200.0, 855.0 / 900.0, 463.0 / 1200.0)?;
        let iou = figs[0].bbox.iou(&gt);
        assert!(
            iou >= 0.85,
            "Page 10 7-box flowchart crop IoU must be >= 0.85, got {iou:.3} (bbox={:?}, gt={gt:?})",
            figs[0].bbox
        );
        Ok(())
    }

    #[test]
    fn stage_20_1_2_corridor_ceiling_halts_at_numbered_list_above_flowchart() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_TMPDIR_FAILED".to_string(),
        })?;
        let store = BlobStore::open(dir.path().join("blobs"))?;

        // 900x1200 Page 10 layout:
        // - Sequential numbered items 1..7 at y = [0.155..0.315], x = [0.13..0.44] (narrow!)
        // - 7-box horizontal flowchart at y = [0.338..0.386], x = [0.117..0.95]
        // - Caption "Figure 1.6: ML system design steps" at y = [0.400..0.425]
        let w = 900u32;
        let h = 1200u32;
        let mut rgb = vec![250u8; (w * h * 3) as usize];
        // Draw dark ink pixels for numbered items 1..7 (even if OCR missed or kept them short)
        for item in 0..7u32 {
            let py0 = 188 + item * 26;
            for py in py0..(py0 + 12) {
                for px in 120..360u32 {
                    if px % 5 < 3 {
                        let off = ((py * w + px) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[35, 35, 35]);
                    }
                }
            }
        }
        // Draw 7-box horizontal flowchart + arrows at y = 405..463 (0.3375..0.3858)
        let box_coords: [(u32, u32, u32, u32); 7] = [
            (105, 405, 195, 463),
            (215, 405, 315, 463),
            (335, 405, 425, 463),
            (445, 405, 535, 463),
            (555, 405, 645, 463),
            (665, 405, 755, 463),
            (775, 405, 855, 463),
        ];
        for (i, &(x0, y0, x1, y1)) in box_coords.iter().enumerate() {
            for x in x0..=x1 {
                for y in [y0, y0 + 1, y1 - 1, y1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[50, 50, 50]);
                }
            }
            for y in y0..=y1 {
                for x in [x0, x0 + 1, x1 - 1, x1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[50, 50, 50]);
                }
            }
            if let Some(&(nx0, _, _, _)) = box_coords.get(i + 1) {
                for px in (x1 + 2)..(nx0 - 2) {
                    for py in [433u32, 434] {
                        let off = ((py * w + px) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[50, 50, 50]);
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;

        let conf = Confidence::new(0.95)?;
        let mk_list = |ord: u32, text: &str, y0: f32, x1: f32| -> DocIntelResult<BlockIr> {
            let bb = NormalizedBBox::new(0.133, y0, x1, y0 + 0.018)?;
            Ok(BlockIr {
                reading_order: ord,
                bbox: bb,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::ListItem {
                    ordered: true,
                    spans: vec![TextSpan {
                        text: text.to_string(),
                        bbox: bb,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        is_handwritten: false,
                    }],
                },
                lines: Vec::new(),
            })
        };
        let mut blocks = vec![
            mk_list(0, "1. Clarifying requirements", 0.156, 0.39)?,
            mk_list(1, "2. Framing the problem as an ML task", 0.178, 0.44)?,
            mk_list(2, "3. Data preparation", 0.200, 0.27)?,
            mk_list(3, "4. Model development", 0.222, 0.27)?,
            mk_list(4, "5. Evaluation", 0.244, 0.24)?,
            mk_list(5, "6. Overall ML system design", 0.266, 0.28)?,
            mk_list(6, "7. Deployment and monitoring", 0.292, 0.28)?,
        ];
        blocks.push(BlockIr {
            reading_order: 7,
            bbox: NormalizedBBox::new(0.38, 0.400, 0.72, 0.425)?,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![TextSpan {
                    text: "Figure 1.6: ML system design steps".to_string(),
                    bbox: NormalizedBBox::new(0.38, 0.400, 0.72, 0.425)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    is_handwritten: false,
                }],
            },
            lines: Vec::new(),
        });

        let mut doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("corridor-ceiling-20-1-2".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks,
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &img,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(figs.len(), 1, "expected 1 Figure 1.6 above caption");
        assert!(
            figs[0].bbox.y0 >= 0.312,
            "hard upward ceiling must halt Figure 1.6 below item 7 (`y1=0.310`), got y0={:.3}",
            figs[0].bbox.y0
        );
        // All 7 numbered list items must stay preserved in DocumentIr.
        let kept_list_items: Vec<String> = doc.pages[0]
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { ordered: true, .. }))
            .map(extract_block_text)
            .collect();
        assert_eq!(
            kept_list_items.len(),
            7,
            "all 7 numbered items must stay outside Figure 1.6: {kept_list_items:?}"
        );
        Ok(())
    }

    #[test]
    fn stage_20_2_2_absorb_internal_figure_labels_suppresses_scattered_flowchart_nodes_and_keeps_caption(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.95)?;
        let mk_para =
            |ord: u32, text: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<BlockIr> {
                let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
                Ok(BlockIr {
                    reading_order: ord,
                    bbox,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: text.to_string(),
                            bbox,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                })
            };
        let mk_list = |ord: u32,
                       ordered: bool,
                       text: &str,
                       x0: f32,
                       y0: f32,
                       x1: f32,
                       y1: f32|
         -> DocIntelResult<BlockIr> {
            let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
            Ok(BlockIr {
                reading_order: ord,
                bbox,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::ListItem {
                    ordered,
                    spans: vec![TextSpan {
                        text: text.to_string(),
                        bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        is_handwritten: false,
                    }],
                },
                lines: Vec::new(),
            })
        };

        let mut blocks = vec![
            mk_list(
                0,
                true,
                "1. Clarifying requirements",
                0.135,
                0.158,
                0.394,
                0.178,
            )?,
            mk_list(
                1,
                true,
                "2. Framing the problem as an ML task",
                0.135,
                0.180,
                0.506,
                0.202,
            )?,
            mk_list(
                2,
                true,
                "7. Deployment and monitoring",
                0.132,
                0.295,
                0.442,
                0.314,
            )?,
            BlockIr {
                reading_order: 3,
                bbox: NormalizedBBox::new(0.120, 0.320, 0.945, 0.390)?,
                confidence: conf,
                provenance: Provenance::InferredLayout,
                kind: BlockKind::Figure {
                    blob_ref: "sha256:fig16flow".to_string(),
                },
                lines: Vec::new(),
            },
            mk_para(4, "Clarifying", 0.130, 0.335, 0.210, 0.355)?,
            mk_para(5, "Requirements", 0.130, 0.358, 0.220, 0.376)?,
            mk_list(
                6,
                false,
                "• Problem as an ML Task",
                0.240,
                0.335,
                0.340,
                0.375,
            )?,
            mk_para(7, "Data Preparation", 0.360, 0.338, 0.455, 0.374)?,
            mk_para(8, "Model Development", 0.475, 0.338, 0.570, 0.374)?,
            mk_list(9, false, "• Evaluation", 0.590, 0.340, 0.680, 0.368)?,
            mk_para(10, "Overall ML System Design", 0.700, 0.332, 0.805, 0.382)?,
            mk_para(11, "Deployment and Monitoring", 0.830, 0.332, 0.935, 0.382)?,
            mk_para(
                12,
                "Figure 1.6: ML system design steps",
                0.382,
                0.397,
                0.723,
                0.422,
            )?,
        ];

        absorb_internal_figure_labels(&mut blocks);

        let texts: Vec<String> = blocks.iter().map(extract_block_text).collect();
        assert_eq!(
            blocks.len(),
            5,
            "expected only 3 external list items + 1 Figure + 1 Caption, got: {texts:?}"
        );
        assert!(texts.contains(&"1. Clarifying requirements".to_string()));
        assert!(texts.contains(&"7. Deployment and monitoring".to_string()));
        assert!(blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Figure { .. })));
        assert!(texts.contains(&"Figure 1.6: ML system design steps".to_string()));
        for stray in [
            "Clarifying",
            "Requirements",
            "• Problem as an ML Task",
            "Data Preparation",
            "Model Development",
            "• Evaluation",
            "Overall ML System Design",
            "Deployment and Monitoring",
        ] {
            assert!(
                !texts.iter().any(|t| t == stray),
                "stray flowchart label {stray:?} was not absorbed: {texts:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn stage_21_2_2_figure_micro_deskew_straightens_tilted_flowchart_within_half_degree(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        // Paint an upright 5-box horizontal flowchart crop (`520x140`), tilt it by `+1.8°`,
        // then run `restore_cropped_figure_background` and assert residual tilt `< 0.5°` + #FFFFFF bg.
        let (w, h) = (520usize, 140usize);
        let mut rgb = vec![248u8; w * h * 3];
        for b in 0..5usize {
            let bx0 = 24 + b * 96;
            let bx1 = bx0 + 76;
            for x in bx0..=bx1 {
                for y in [34usize, 35, 104, 105] {
                    let off = (y * w + x) * 3;
                    rgb[off] = 24;
                    rgb[off + 1] = 24;
                    rgb[off + 2] = 28;
                }
            }
            for y in 34..=105 {
                for x in [bx0, bx0 + 1, bx1 - 1, bx1] {
                    let off = (y * w + x) * 3;
                    rgb[off] = 24;
                    rgb[off + 1] = 24;
                    rgb[off + 2] = 28;
                }
            }
        }
        let upright = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let tilted = rotate_image_subpixel(&upright, 1.8, &limits, &cancel)?;
        let restored = restore_cropped_figure_background(&tilted, &cancel)?;
        let residual = estimate_skew_angle(
            &restored,
            &DeskewConfig {
                max_abs_angle_deg: 5.0,
                min_apply_angle_deg: 0.15,
                analysis_max_edge_px: 384,
            },
            &cancel,
        )?;
        assert!(
            residual.skew_angle_deg.abs() < 0.5,
            "expected micro-deskewed figure residual < 0.5°, got {:.3}°",
            residual.skew_angle_deg
        );
        // Outer corners stay clean #FFFFFF after rotation + diagram restoration.
        assert_eq!(&restored.data[0..3], &[255, 255, 255]);
        Ok(())
    }

    #[test]
    fn stage_25_1_1_page28_upward_corridor_passes_diagram_labels_and_halts_below_prose(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.95)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };
        let mk_para =
            |ord: u32, lines_spec: &[(&str, f32, f32, f32, f32)]| -> DocIntelResult<BlockIr> {
                let mut x0 = 1.0f32;
                let mut y0 = 1.0f32;
                let mut x1 = 0.0f32;
                let mut y1 = 0.0f32;
                let mut spans = Vec::new();
                let mut lines = Vec::new();
                for &(lt, lx0, ly0, lx1, ly1) in lines_spec {
                    x0 = x0.min(lx0);
                    y0 = y0.min(ly0);
                    x1 = x1.max(lx1);
                    y1 = y1.max(ly1);
                    let sp = mk_span(lt, lx0, ly0, lx1, ly1)?;
                    spans.push(sp.clone());
                    lines.push(docintel_types::ir::TextLine {
                        spans: vec![sp],
                        bbox: NormalizedBBox::new(lx0, ly0, lx1, ly1)?,
                        baseline_y: ly1,
                        indent_x0: lx0,
                        reading_order: ord,
                        confidence: conf,
                    });
                }
                Ok(BlockIr {
                    reading_order: ord,
                    bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph { spans },
                    lines,
                })
            };

        // Page 28 layout:
        // - Top heading & prose & bullets (`y = 0.08..0.32`)
        // - Multi-line body paragraph `"Pipeline parallelism (PP): ..."` ending at `y1 = 0.435`
        // - Tier 1 internal diagram labels (`Layer 0..5`, `forward`, `backward`, `GPU 0..2`)
        // - Tier 2 internal diagram labels (`Layer 0..N`, `Model`)
        // - Caption `"Figure 1.22: Splitting model layers across devices"` at `y = [0.785..0.810]`
        let blocks = vec![
            mk_para(0, &[("Model parallelism", 0.14, 0.080, 0.38, 0.105)])?,
            BlockIr {
                reading_order: 1,
                bbox: NormalizedBBox::new(0.14, 0.250, 0.46, 0.270)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::ListItem {
                    ordered: false,
                    spans: vec![mk_span(
                        "• Pipeline parallelism (inter-layer)",
                        0.14,
                        0.250,
                        0.46,
                        0.270,
                    )?],
                },
                lines: Vec::new(),
            },
            BlockIr {
                reading_order: 2,
                bbox: NormalizedBBox::new(0.14, 0.278, 0.45, 0.298)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::ListItem {
                    ordered: false,
                    spans: vec![mk_span(
                        "• Tensor parallelism (intra-layer)",
                        0.14,
                        0.278,
                        0.45,
                        0.298,
                    )?],
                },
                lines: Vec::new(),
            },
            mk_para(
                3,
                &[
                    (
                        "Pipeline parallelism (PP): In PP, the model layers are split across multiple devices, and",
                        0.14,
                        0.320,
                        0.90,
                        0.345,
                    ),
                    (
                        "computations are performed in a pipelined manner. In the forward pass, each device forwards",
                        0.14,
                        0.350,
                        0.90,
                        0.375,
                    ),
                    (
                        "the intermediate activation to the next device in the pipeline, while in the backward pass,",
                        0.14,
                        0.380,
                        0.90,
                        0.405,
                    ),
                    (
                        "it sends the input tensor's gradient back to the preceding device.",
                        0.14,
                        0.410,
                        0.66,
                        0.435,
                    ),
                ],
            )?,
            // Internal diagram labels inside Tier 1 & Tier 2
            mk_para(4, &[("forward", 0.31, 0.495, 0.38, 0.512)])?,
            mk_para(5, &[("forward", 0.58, 0.495, 0.65, 0.512)])?,
            mk_para(6, &[("backward", 0.31, 0.545, 0.39, 0.562)])?,
            mk_para(7, &[("backward", 0.58, 0.545, 0.66, 0.562)])?,
            mk_para(
                8,
                &[("GPU 0        GPU 1        GPU 2", 0.22, 0.578, 0.78, 0.595)],
            )?,
            mk_para(
                9,
                &[("Layer", 0.29, 0.680, 0.34, 0.695), ("0", 0.30, 0.698, 0.33, 0.712)],
            )?,
            mk_para(10, &[("Model", 0.46, 0.745, 0.54, 0.765)])?,
            mk_para(
                11,
                &[(
                    "Figure 1.22: Splitting model layers across devices",
                    0.30,
                    0.785,
                    0.72,
                    0.810,
                )],
            )?,
        ];

        let id_map = |b: NormalizedBBox| b;
        let (seq_num, seq_bul) = classify_sequential_corridor_lists(&blocks, &id_map);
        let cap = blocks[11].bbox;
        let walk = walk_upward_from_caption_corridor(&blocks, cap, &seq_num, &seq_bul, &id_map);

        assert_eq!(walk.halted_by_block_idx, Some(3));
        assert!(
            (walk.corridor_top - 0.435).abs() < 1e-4,
            "corridor must halt cleanly at y1=0.435 below Pipeline parallelism paragraph, got {}",
            walk.corridor_top
        );
        assert_eq!(
            walk.ignored_label_boxes.len(),
            7,
            "all 7 internal diagram label blocks (forward/backward/GPU 0..2/Layer 0/Model) must be ignored"
        );
        Ok(())
    }

    #[test]
    fn stage_25_1_2_page28_figure_1_22_multitier_union_and_label_absorption() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_TMPDIR_2512".to_string(),
        })?;
        let store = BlobStore::open(dir.path().join("blobs"))?;

        // 1000x1400 Page 28 simulation on slightly shaded paper (`242`):
        // - Top prose (`Pipeline parallelism (PP): ...`) ending at `y1 = 0.435` (`py = 609`)
        // - Optional tiny stray pure-text margin note outside graphic bounds at `y = [0.440..0.452]`
        // - Tier 1: `GPU 0` (`x=140..340`), `GPU 1` (`x=395..595`), `GPU 2` (`x=650..850`) at `y=650..830`
        //   (`0.464..0.593`) with inner `Layer 0..5` boxes and horizontal `forward`/`backward` arrows
        // - Vertical connectors bridging Tier 1 bottom (`y=830`) to Tier 2 top (`y=905`)
        // - Tier 2: `Model` outer frame (`x=290..700, y=905..1075`, i.e., `0.646..0.768`) containing
        //   `Layer 0..N` rectangles + `"Model"` label
        // - Caption `"Figure 1.22: Splitting model layers across devices"` at `y = [0.785..0.810]`
        let w = 1000u32;
        let h = 1400u32;
        let mut rgb = vec![242u8; (w * h * 3) as usize];

        let mut stroke_rect = |x0: u32, y0: u32, x1: u32, y1: u32, col: [u8; 3]| {
            for x in x0..=x1 {
                for y in [y0, y0 + 1, y1.saturating_sub(1), y1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&col);
                }
            }
            for y in y0..=y1 {
                for x in [x0, x0 + 1, x1.saturating_sub(1), x1] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&col);
                }
            }
        };

        // Top Tier (`GPU 0..2`) outer boxes + inner `Layer 0..5` boxes
        let gpu_boxes = [
            (140u32, 650u32, 340u32, 830u32),
            (395, 650, 595, 830),
            (650, 650, 850, 830),
        ];
        for &(gx0, gy0, gx1, gy1) in &gpu_boxes {
            stroke_rect(gx0, gy0, gx1, gy1, [75, 75, 75]);
            stroke_rect(gx0 + 18, gy0 + 20, gx0 + 82, gy1 - 38, [85, 85, 85]);
            stroke_rect(gx0 + 114, gy0 + 20, gx1 - 18, gy1 - 38, [85, 85, 85]);
        }
        // Tier 2 (`Model` frame + `Layer 0..N` inner boxes)
        stroke_rect(290, 905, 700, 1075, [75, 75, 75]);
        for lx0 in [312u32, 392, 472, 610] {
            stroke_rect(lx0, 922, lx0 + 62, 1030, [85, 85, 85]);
        }
        // Horizontal `forward` / `backward` arrows between GPU 0-1 and GPU 1-2
        for (ax0, ax1) in [(342u32, 393u32), (597u32, 648u32)] {
            for py in [712u32, 713, 766, 767] {
                for px in ax0..=ax1 {
                    let off = ((py * w + px) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[55, 55, 55]);
                }
            }
        }
        // Thin 2px vertical arrows connecting Tier 1 down to Tier 2 (`y = 832..903`)
        for vx in [320u32, 460, 525, 670] {
            for py in 832..=903u32 {
                for dx in 0..2u32 {
                    let off = ((py * w + vx + dx) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[65, 65, 65]);
                }
            }
        }
        // Paint dark glyph ink for external prose (`Pipeline parallelism...`, y=450..602) & caption (y=1100..1128)
        for py in [460u32, 505, 550, 590, 1106] {
            for px in 140..860u32 {
                if px % 7 < 4 {
                    for dy in 0..10u32 {
                        let off = (((py + dy) * w + px) * 3) as usize;
                        rgb[off..off + 3].copy_from_slice(&[28, 28, 28]);
                    }
                }
            }
        }
        // Paint small external note glyphs inside `[140..220, 616..630]` (`y = 0.440..0.450`, above graphic boxes)
        for px in 144..216u32 {
            if px % 9 < 3 {
                for py in 618..628u32 {
                    let off = ((py * w + px) * 3) as usize;
                    rgb[off..off + 3].copy_from_slice(&[30, 30, 30]);
                }
            }
        }

        let stream_a = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let conf = Confidence::new(0.95)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };
        let mk_para =
            |ord: u32, lines_spec: &[(&str, f32, f32, f32, f32)]| -> DocIntelResult<BlockIr> {
                let mut x0 = 1.0f32;
                let mut y0 = 1.0f32;
                let mut x1 = 0.0f32;
                let mut y1 = 0.0f32;
                let mut spans = Vec::new();
                let mut lines = Vec::new();
                for &(lt, lx0, ly0, lx1, ly1) in lines_spec {
                    x0 = x0.min(lx0);
                    y0 = y0.min(ly0);
                    x1 = x1.max(lx1);
                    y1 = y1.max(ly1);
                    let sp = mk_span(lt, lx0, ly0, lx1, ly1)?;
                    spans.push(sp.clone());
                    lines.push(docintel_types::ir::TextLine {
                        spans: vec![sp],
                        bbox: NormalizedBBox::new(lx0, ly0, lx1, ly1)?,
                        baseline_y: ly1,
                        indent_x0: lx0,
                        reading_order: ord,
                        confidence: conf,
                    });
                }
                Ok(BlockIr {
                    reading_order: ord,
                    bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph { spans },
                    lines,
                })
            };

        let mut doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-2512-fig122".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_para(
                        0,
                        &[
                            (
                                "Pipeline parallelism (PP): In PP, the model layers are split across multiple devices, and",
                                0.14,
                                0.320,
                                0.89,
                                0.355,
                            ),
                            (
                                "it sends the input tensor's gradient back to the preceding device.",
                                0.14,
                                0.395,
                                0.86,
                                0.435,
                            ),
                        ],
                    )?,
                    // Stray pure-text note above the graphic (`y=0.440..0.450`) outside graphic bounds
                    mk_para(1, &[("Note:", 0.142, 0.440, 0.218, 0.450)])?,
                    // Internal labels inside Figure 1.22 (must all be absorbed!)
                    mk_para(2, &[("forward", 0.343, 0.495, 0.392, 0.509)])?,
                    mk_para(3, &[("forward", 0.598, 0.495, 0.647, 0.509)])?,
                    mk_para(4, &[("backward", 0.342, 0.533, 0.394, 0.547)])?,
                    mk_para(5, &[("backward", 0.597, 0.533, 0.649, 0.547)])?,
                    mk_para(6, &[("GPU 0", 0.21, 0.572, 0.27, 0.588)])?,
                    mk_para(7, &[("GPU 1", 0.465, 0.572, 0.525, 0.588)])?,
                    mk_para(8, &[("GPU 2", 0.72, 0.572, 0.78, 0.588)])?,
                    mk_para(9, &[("Layer 0", 0.315, 0.690, 0.370, 0.715)])?,
                    mk_para(10, &[("Model", 0.465, 0.742, 0.525, 0.760)])?,
                    // Caption below Figure 1.22 (must remain intact!)
                    mk_para(
                        11,
                        &[(
                            "Figure 1.22: Splitting model layers across devices",
                            0.30,
                            0.785,
                            0.72,
                            0.810,
                        )],
                    )?,
                ],
            }],
        };

        let figs = detect_and_crop_page_diagrams(
            &mut doc,
            PageIndex(0),
            &stream_a,
            &store,
            &PreserveMediaConfig::default(),
            &limits,
            &cancel,
        )?;
        assert_eq!(
            figs.len(),
            1,
            "expected 1 unified Figure 1.22, got {figs:?}"
        );

        let gt = NormalizedBBox::new(0.140, 650.0 / 1400.0, 0.850, 1075.0 / 1400.0)?;
        let iou = figs[0].bbox.iou(&gt);
        assert!(
            iou >= 0.85,
            "expected Figure 1.22 union IoU >= 0.85 vs full GPU 0..2 + Model: Layer 0..N bounds, got {iou:.4} (bbox={:?}, gt={gt:?})",
            figs[0].bbox
        );

        // Verify the cropped PNG contains non-white diagram strokes in BOTH Tier 1 (top) and Tier 2 (bottom)
        // on a whitened `#FFFFFF` paper background.
        let fig_bytes = store.get_bytes(&figs[0].sha256, &limits)?;
        let decoded =
            decode_image_from_bytes(&fig_bytes, &ImageDecodeOptions::default(), &limits, &cancel)?;
        let cw = decoded.width as usize;
        let ch = decoded.height as usize;
        let d_ch = decoded.format.channels();
        let top_dark_px = (0..ch / 3)
            .flat_map(|y| (0..cw).map(move |x| (y, x)))
            .filter(|&(y, x)| decoded.data[(y * cw + x) * d_ch] < 160)
            .count();
        let bot_dark_px = ((ch * 2 / 3)..ch)
            .flat_map(|y| (0..cw).map(move |x| (y, x)))
            .filter(|&(y, x)| decoded.data[(y * cw + x) * d_ch] < 160)
            .count();
        assert!(
            top_dark_px >= 200 && bot_dark_px >= 200,
            "expected both GPU 0..2 top tier ({top_dark_px}) and Model bottom tier ({bot_dark_px}) strokes in cropped Figure 1.22"
        );
        // Check background paper pixel whitened cleanly to #FFFFFF (`>= 252`).
        assert!(
            decoded.data[0] >= 252 && decoded.data[1] >= 252 && decoded.data[2] >= 252,
            "expected #FFFFFF whitened figure corner, got {:?}",
            &decoded.data[0..3]
        );

        // Verify `absorb_internal_figure_labels` suppressed ALL internal labels (`0` floating!)
        // while keeping prose, stray external text note outside graphic bounds, and caption intact.
        let texts: Vec<String> = doc.pages[0]
            .blocks
            .iter()
            .filter_map(|b| match &b.kind {
                BlockKind::Figure { .. } => None,
                _ => Some(extract_block_text(b)),
            })
            .collect();
        for forbidden in [
            "forward", "backward", "GPU 0", "GPU 1", "GPU 2", "Layer 0", "Model",
        ] {
            assert!(
                !texts.iter().any(|t| t == forbidden),
                "internal Figure 1.22 label {forbidden:?} must be absorbed, remaining blocks: {texts:?}"
            );
        }
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Pipeline parallelism (PP)")),
            "prose ceiling must remain intact: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Note:"),
            "external pure-text line outside graphic bounds must remain intact: {texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Figure 1.22: Splitting model layers across devices")),
            "Figure 1.22 caption must remain intact: {texts:?}"
        );
        Ok(())
    }

    #[test]
    fn stage_28_1_1_normalize_document_tables_with_rasters_projects_crop_norm_and_recovers_borders(
    ) -> DocIntelResult<()> {
        let rw = 600u32;
        let rh = 700u32;
        let mut pixels = vec![252u8; (rw * rh * 3) as usize];
        let mut fill_rect = |x0: usize, y0: usize, x1: usize, y1: usize, rgb: [u8; 3]| {
            for y in y0.min(rh as usize)..y1.min(rh as usize) {
                for x in x0.min(rw as usize)..x1.min(rw as usize) {
                    let i = (y * rw as usize + x) * 3;
                    pixels[i] = rgb[0];
                    pixels[i + 1] = rgb[1];
                    pixels[i + 2] = rgb[2];
                }
            }
        };

        // Shaded header fill + 3x2 grid in crop_norm coordinates ([80..520] x [120..420]).
        let x_edges = [80usize, 260, 520];
        let y_edges = [120usize, 190, 310, 420];
        fill_rect(
            x_edges[0],
            y_edges[0],
            x_edges[2],
            y_edges[1],
            [228, 232, 238],
        );
        for &ye in &y_edges {
            fill_rect(
                x_edges[0],
                ye.saturating_sub(1),
                x_edges[2],
                ye + 2,
                [42, 42, 42],
            );
        }
        for &xe in &x_edges {
            fill_rect(
                xe.saturating_sub(1),
                y_edges[0],
                xe + 2,
                y_edges[3],
                [42, 42, 42],
            );
        }

        let raster = ImageBuffer::new(rw, rh, PixelFormat::Rgb8, pixels, None)?;
        // Shift post-deskew coordinates via crop_norm = (pd - 0.1) / 0.8 (cropped 10% margins).
        let crop_rect_in_pd = NormalizedBBox::new(0.10, 0.10, 0.90, 0.90)?;
        let crop_to_pd = docintel_types::geometry::ProjectiveMatrix3x3 {
            entries: [0.8, 0.0, 0.1, 0.0, 0.8, 0.1, 0.0, 0.0, 1.0],
        };
        let pd_to_crop = crop_to_pd
            .invert()
            .unwrap_or_else(docintel_types::geometry::ProjectiveMatrix3x3::identity);
        let gt = PageGeometryTransform {
            source_width_px: 800,
            source_height_px: 900,
            post_deskew_width_px: 800,
            post_deskew_height_px: 900,
            cropped_width_px: rw,
            cropped_height_px: rh,
            coarse_rotation_deg: 0,
            deskew_angle_deg: 0.0,
            crop_bounds: Some(crop_rect_in_pd),
            applied_perspective: false,
            crop_to_post_deskew_norm: crop_to_pd,
            post_deskew_to_crop_norm: pd_to_crop,
            post_deskew_to_source_norm: docintel_types::geometry::ProjectiveMatrix3x3::identity(),
            source_to_post_deskew_norm: docintel_types::geometry::ProjectiveMatrix3x3::identity(),
        };
        let to_pd = |cx0: f32, cy0: f32, cx1: f32, cy1: f32| -> DocIntelResult<NormalizedBBox> {
            let cb = NormalizedBBox::new(cx0, cy0, cx1, cy1)?;
            PageGeometryTransform::map_bbox_with_matrix(cb, &gt.crop_to_post_deskew_norm)
        };

        let make_span = |txt: &str,
                         cx0: f32,
                         cy0: f32,
                         cx1: f32,
                         cy1: f32|
         -> DocIntelResult<docintel_types::ir::TextSpan> {
            Ok(docintel_types::ir::TextSpan {
                text: txt.to_string(),
                bbox: to_pd(cx0, cy0, cx1, cy1)?,
                confidence: Confidence::new(0.99)?,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        // Simulate un-bordered OCR table where row 1 ("Latency" / "(Inference time)") was split across 2 Y rows.
        let mut doc = DocumentIr::new(
            DocumentId("stage-28-1-1-tbl".to_string()),
            DocumentMetadata::default(),
        );
        doc.pages.push(docintel_types::ir::PageIr {
            index: PageIndex(0),
            width_pt: 612.0,
            height_pt: 792.0,
            rotation_deg: 0,
            blocks: vec![BlockIr {
                reading_order: 0,
                bbox: to_pd(0.13, 0.17, 0.87, 0.60)?,
                confidence: Confidence::new(0.98)?,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Table {
                    rows: 4,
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
                            spans: vec![make_span("Metric", 0.18, 0.20, 0.35, 0.24)?],
                        },
                        TableCell {
                            row: 0,
                            col: 1,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("Description", 0.52, 0.20, 0.72, 0.24)?],
                        },
                        TableCell {
                            row: 1,
                            col: 0,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("Latency", 0.18, 0.30, 0.33, 0.34)?],
                        },
                        TableCell {
                            row: 1,
                            col: 1,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("Time taken.", 0.48, 0.33, 0.76, 0.37)?],
                        },
                        TableCell {
                            row: 2,
                            col: 0,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("(Inference time)", 0.16, 0.36, 0.40, 0.40)?],
                        },
                        TableCell {
                            row: 3,
                            col: 0,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("CTR", 0.20, 0.49, 0.30, 0.53)?],
                        },
                        TableCell {
                            row: 3,
                            col: 1,
                            row_span: 1,
                            col_span: 1,
                            spans: vec![make_span("Clicks ratio.", 0.48, 0.49, 0.75, 0.53)?],
                        },
                    ],
                },
                lines: Vec::new(),
            }],
        });

        let cancel = CancelToken::new();
        let sources = vec![(PageIndex(0), raster, Some(gt))];
        let _descs = normalize_document_tables_with_rasters(
            &mut doc,
            &sources,
            &PreserveMediaConfig::default(),
            &cancel,
        )?;

        let BlockKind::Table {
            rows,
            cols,
            has_explicit_borders,
            header_fill_rgb,
            row_y,
            col_x,
            cells,
        } = &doc.pages[0].blocks[0].kind
        else {
            return Err(DocIntelError::invalid_input(
                "TEST_EXPECTED_TABLE",
                "expected table block",
            ));
        };
        assert_eq!(*rows, 3);
        assert_eq!(*cols, 2);
        assert!(*has_explicit_borders);
        assert!(header_fill_rgb.is_some());
        assert_eq!(row_y.len(), 4);
        assert_eq!(col_x.len(), 3);
        let row1_col0: String = cells
            .iter()
            .find(|c| c.row == 1 && c.col == 0)
            .map(|c| {
                c.spans
                    .iter()
                    .map(|s| s.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        assert_eq!(row1_col0, "Latency (Inference time)");
        Ok(())
    }
}

//! Canonical [`DocumentIr`] builder, provenance tagging (`RecoveredDirect` / `RecoveredOcr` vs
//! `InferredLayout` / `InferredTypography`), structural validator, and JSON round-trip helpers (`REQ-REC-001`).

use std::collections::{HashMap, HashSet};

use docintel_ocr::table::{
    table_has_inter_cell_arrows, text_contains_diagram_arrow, ExtractedTable,
};
use docintel_ocr::{
    extract_tables_from_page, OcrBlockKind, OcrLine, OcrWord, PageOcrResult, TableConfig,
};
use docintel_pdf::{ExtractedImageObject, ExtractedPageText, ExtractedTextSpan};
use docintel_types::ir::{
    BlockIr, BlockKind, DocumentIr, DocumentMetadata, PageIr, TableCell, TextLine, TextSpan,
    CURRENT_IR_SCHEMA_VERSION,
};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, DocumentId, NormalizedBBox, PageIndex,
    Provenance, ResourceLimits,
};
use serde::{Deserialize, Serialize};

/// Configuration governing provenance assignment and hybrid PDF+OCR merging.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IrBuildConfig {
    /// Confidence threshold below which spans count toward uncertainty metrics (`default 0.72`).
    pub uncertainty_threshold: f32,
    /// IoU threshold above which an OCR block is considered already covered by native PDF text (`default 0.35`).
    pub hybrid_dedup_iou: f32,
    /// Tag structurally inferred blocks (`Heading`, `ListItem`, borderless `Table`) as
    /// [`Provenance::InferredLayout`] while preserving token provenance (`default true`).
    pub mark_inferred_layout_blocks: bool,
}

impl Default for IrBuildConfig {
    fn default() -> Self {
        Self {
            uncertainty_threshold: 0.72,
            hybrid_dedup_iou: 0.35,
            mark_inferred_layout_blocks: true,
        }
    }
}

impl IrBuildConfig {
    /// Validates builder parameters before processing.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.uncertainty_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_IR_UNCERTAINTY",
                "uncertainty_threshold must be within 0.0..=1.0",
            ));
        }
        if !self.hybrid_dedup_iou.is_finite() || !(0.05..=1.0).contains(&self.hybrid_dedup_iou) {
            return Err(DocIntelError::invalid_input(
                "INVALID_IR_DEDUP_IOU",
                "hybrid_dedup_iou must be within 0.05..=1.0",
            ));
        }
        Ok(())
    }
}

/// Per-page input source fed into [`DocumentIrBuilder`].
#[derive(Debug, Clone)]
pub enum PageIrSource {
    /// Digital-native PDF page extracted directly via PDFium (`Provenance::RecoveredDirect`).
    NativePdf {
        /// Page index.
        page_index: PageIndex,
        /// Page width in PDF points.
        width_pt: f32,
        /// Page height in PDF points.
        height_pt: f32,
        /// Page rotation (`0`, `90`, `180`, `270`).
        rotation_deg: u16,
        /// Embedded PDF text spans.
        text: ExtractedPageText,
        /// Embedded PDF raster image placements.
        images: Vec<ExtractedImageObject>,
        /// Optional local blob hashes keyed by `image.object_index`.
        figure_blob_refs: HashMap<usize, String>,
    },
    /// Scanned / raster page recognized locally via `docintel-ocr` (`Provenance::RecoveredOcr`).
    OcrScan {
        /// Page index.
        page_index: PageIndex,
        /// Page width in PDF points.
        width_pt: f32,
        /// Page height in PDF points.
        height_pt: f32,
        /// Page rotation (`0`, `90`, `180`, `270`).
        rotation_deg: u16,
        /// Structured OCR result (`blocks`, `tables`, `formulas`).
        ocr: PageOcrResult,
    },
    /// Hybrid page combining embedded PDF text/images with local OCR fallback over image regions.
    HybridPdfAndOcr {
        /// Page index.
        page_index: PageIndex,
        /// Page width in PDF points.
        width_pt: f32,
        /// Page height in PDF points.
        height_pt: f32,
        /// Page rotation (`0`, `90`, `180`, `270`).
        rotation_deg: u16,
        /// Embedded PDF text spans (`RecoveredDirect`).
        native_text: ExtractedPageText,
        /// Embedded PDF images (`RecoveredDirect`).
        images: Vec<ExtractedImageObject>,
        /// Optional local blob hashes keyed by `image.object_index`.
        figure_blob_refs: HashMap<usize, String>,
        /// Recognized OCR output supplementing non-text/scanned regions (`RecoveredOcr`).
        ocr: PageOcrResult,
    },
}

/// Quantitative breakdown of direct recovery vs inferred layout/typography across a [`DocumentIr`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct IrProvenanceSummary {
    /// Total pages in the document IR.
    pub page_count: u32,
    /// Total blocks across all pages.
    pub total_blocks: u32,
    /// Total atomic text spans across paragraphs, headings, lists, and table cells.
    pub total_spans: u32,
    /// Blocks tagged [`Provenance::RecoveredDirect`].
    pub recovered_direct_blocks: u32,
    /// Blocks tagged [`Provenance::RecoveredOcr`].
    pub recovered_ocr_blocks: u32,
    /// Blocks tagged [`Provenance::InferredLayout`].
    pub inferred_layout_blocks: u32,
    /// Blocks tagged [`Provenance::InferredTypography`].
    pub inferred_typography_blocks: u32,
    /// Text spans flagged `is_handwritten = true`.
    pub handwritten_spans: u32,
    /// Text spans whose confidence falls below the configured uncertainty threshold.
    pub uncertain_spans: u32,
    /// Mean confidence across all blocks (`1.0` when empty).
    pub mean_block_confidence: f32,
}

/// Canonical builder assembling provenance-tagged [`DocumentIr`] instances from PDF & OCR inputs.
#[derive(Debug, Clone)]
pub struct DocumentIrBuilder {
    doc_id: DocumentId,
    metadata: DocumentMetadata,
    config: IrBuildConfig,
    limits: ResourceLimits,
    pages: Vec<PageIrSource>,
}

impl DocumentIrBuilder {
    /// Starts building a canonical [`DocumentIr`] for `doc_id` with `metadata`.
    pub fn new(
        doc_id: DocumentId,
        metadata: DocumentMetadata,
        config: IrBuildConfig,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        if doc_id.0.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_DOC_ID",
                "DocumentId must not be empty",
            ));
        }
        config.validate()?;
        Ok(Self {
            doc_id,
            metadata,
            config,
            limits,
            pages: Vec::new(),
        })
    }

    /// Appends one page source (`NativePdf`, `OcrScan`, or `HybridPdfAndOcr`).
    pub fn add_page(&mut self, source: PageIrSource) -> DocIntelResult<()> {
        let next_cnt = u32::try_from(self.pages.len() + 1).unwrap_or(u32::MAX);
        if next_cnt > self.limits.max_pdf_pages_per_batch {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_pages_per_batch",
                u64::from(next_cnt),
                u64::from(self.limits.max_pdf_pages_per_batch),
            ));
        }
        self.pages.push(source);
        Ok(())
    }

    /// Consumes registered page sources, constructs normalized [`PageIr`] blocks with strict
    /// provenance tagging, and validates the completed [`DocumentIr`].
    pub fn build(self, cancel: &CancelToken) -> DocIntelResult<DocumentIr> {
        cancel.check("ir_build_start")?;
        let mut doc = DocumentIr::new(self.doc_id, self.metadata);

        for src in self.pages {
            cancel.check("ir_build_page")?;
            let page_ir = match src {
                PageIrSource::NativePdf {
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    text,
                    images,
                    figure_blob_refs,
                } => build_native_pdf_page(
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    &text,
                    &images,
                    &figure_blob_refs,
                )?,
                PageIrSource::OcrScan {
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    ocr,
                } => build_ocr_scan_page(
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    &ocr,
                    self.config,
                )?,
                PageIrSource::HybridPdfAndOcr {
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    native_text,
                    images,
                    figure_blob_refs,
                    ocr,
                } => build_hybrid_page(
                    page_index,
                    width_pt,
                    height_pt,
                    rotation_deg,
                    &native_text,
                    &images,
                    &figure_blob_refs,
                    &ocr,
                    self.config,
                )?,
            };
            doc.pages.push(page_ir);
        }

        doc.pages.sort_by_key(|p| p.index);
        validate_document_ir(&doc, &self.limits)?;
        Ok(doc)
    }
}

/// Returns `true` when `bbox` covers virtually the whole page (indicating a full-page
/// raster scan wrapper rather than an isolated embedded figure, chart, or diagram).
#[must_use]
pub fn is_full_page_scan_bbox(bbox: &NormalizedBBox) -> bool {
    let w = bbox.width();
    let h = bbox.height();
    w >= 0.72 && h >= 0.72 && (w * h) >= 0.62
}

fn build_native_pdf_page(
    page_index: PageIndex,
    width_pt: f32,
    height_pt: f32,
    rotation_deg: u16,
    text: &ExtractedPageText,
    images: &[ExtractedImageObject],
    blob_refs: &HashMap<usize, String>,
) -> DocIntelResult<PageIr> {
    let mut raw_blocks = native_spans_to_blocks(&text.spans)?;
    for img in images {
        // Never emit a full-page raster scan image wrapper as `#1 Figure [0,0,1,1]`.
        if is_full_page_scan_bbox(&img.bbox) {
            continue;
        }
        let blob_ref = blob_refs
            .get(&img.object_index)
            .cloned()
            .unwrap_or_else(|| format!("pdf:{}:img_{}", page_index.0, img.object_index));
        raw_blocks.push(BlockIr {
            reading_order: 0,
            bbox: img.bbox,
            confidence: Confidence::new(1.0)?,
            provenance: Provenance::RecoveredDirect,
            kind: BlockKind::Figure { blob_ref },
            lines: Vec::new(),
        });
    }
    sort_and_index_blocks(&mut raw_blocks);

    Ok(PageIr {
        index: page_index,
        width_pt,
        height_pt,
        rotation_deg,
        blocks: raw_blocks,
    })
}

fn native_spans_to_blocks(spans: &[ExtractedTextSpan]) -> DocIntelResult<Vec<BlockIr>> {
    let mut valid_spans: Vec<&ExtractedTextSpan> =
        spans.iter().filter(|s| !s.text.trim().is_empty()).collect();
    if valid_spans.is_empty() {
        return Ok(Vec::new());
    }
    valid_spans.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    // Cluster coplanar native spans into visual horizontal rows so borderless tables inside
    // digital PDFs feed `docintel-ocr::extract_tables_from_page` identically to scanned PDFs.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for (idx, sp) in valid_spans.iter().enumerate() {
        let sp_yc = (sp.bbox.y0 + sp.bbox.y1) * 0.5;
        let sp_h = sp.bbox.height().max(0.010);
        if let Some(last_row) = rows.last_mut() {
            let mut sum_yc = 0.0f32;
            let mut sum_h = 0.0f32;
            for &ri in last_row.iter() {
                let b = valid_spans[ri].bbox;
                sum_yc += (b.y0 + b.y1) * 0.5;
                sum_h += b.height().max(0.010);
            }
            let n = last_row.len() as f32;
            let row_yc = sum_yc / n;
            let row_h = (sum_h / n).max(sp_h);
            if (sp_yc - row_yc).abs() <= row_h * 0.6 {
                last_row.push(idx);
                continue;
            }
        }
        rows.push(vec![idx]);
    }

    let full_conf = Confidence::new(1.0)?;
    let mut ocr_lines: Vec<OcrLine> = Vec::with_capacity(rows.len());
    for (r_ord, row) in rows.iter_mut().enumerate() {
        row.sort_by(|&a, &b| valid_spans[a].bbox.x0.total_cmp(&valid_spans[b].bbox.x0));
        let words: Vec<OcrWord> = row
            .iter()
            .map(|&idx| {
                let sp = valid_spans[idx];
                OcrWord {
                    text: sp.text.trim().to_string(),
                    bbox: sp.bbox,
                    confidence: full_conf,
                    uncertain: false,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredDirect,
                }
            })
            .collect();
        let line_bbox = union_text_span_boxes(
            &words
                .iter()
                .map(|w| TextSpan {
                    text: w.text.clone(),
                    bbox: w.bbox,
                    confidence: full_conf,
                    provenance: Provenance::RecoveredDirect,
                    is_handwritten: false,
                })
                .collect::<Vec<_>>(),
        )?;
        let line_txt = words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        ocr_lines.push(OcrLine {
            text: line_txt,
            words,
            bbox: line_bbox,
            confidence: full_conf,
            reading_order: u32::try_from(r_ord).unwrap_or(u32::MAX),
            uncertain: false,
        });
    }

    let mut consumed_span_indices: HashSet<usize> = HashSet::new();
    let mut blocks = Vec::new();
    if ocr_lines.len() >= 2 {
        if let Ok(tbl_res) = extract_tables_from_page(
            &ocr_lines,
            &[],
            false,
            &TableConfig::default(),
            &CancelToken::new(),
        ) {
            let captions: Vec<(String, NormalizedBBox)> = ocr_lines
                .iter()
                .filter(|l| is_figure_caption_text(&l.text))
                .map(|l| (l.text.clone(), l.bbox))
                .collect();
            let valid_tables: Vec<ExtractedTable> = tbl_res
                .tables
                .into_iter()
                .filter(|t| is_valid_semantic_table(t, &ocr_lines, &captions))
                .collect();
            if valid_tables.len() == tbl_res.consumed_line_indices.len() || !valid_tables.is_empty()
            {
                for t in valid_tables {
                    for &r_idx in &tbl_res.consumed_line_indices {
                        if let Some(ol) = ocr_lines.get(r_idx) {
                            let ol_b = ol.bbox;
                            let in_tbl = ol_b.iou(&t.bbox) > 0.0
                                || (ol_b.y0 >= t.bbox.y0 - 0.005
                                    && ol_b.y1 <= t.bbox.y1 + 0.005
                                    && ol_b.x0 >= t.bbox.x0 - 0.005
                                    && ol_b.x1 <= t.bbox.x1 + 0.005);
                            if in_tbl {
                                if let Some(row) = rows.get(r_idx) {
                                    consumed_span_indices.extend(row.iter().copied());
                                }
                            }
                        }
                    }
                    blocks.push(t.to_ir_block(0));
                }
            }
        }
    }

    let mut median_font = valid_spans
        .iter()
        .filter_map(|s| s.font_size_pt)
        .collect::<Vec<_>>();
    median_font.sort_by(f32::total_cmp);
    let body_font_pt = if median_font.is_empty() {
        11.0
    } else {
        median_font[(median_font.len() - 1) / 2]
    };

    let mut cur_group: Vec<TextSpan> = Vec::new();
    let mut cur_lines: Vec<TextLine> = Vec::new();
    let mut prev_box: Option<NormalizedBBox> = None;
    let mut cur_is_heading = false;

    let flush = |group: &mut Vec<TextSpan>,
                 group_lines: &mut Vec<TextLine>,
                 is_heading: bool,
                 out: &mut Vec<BlockIr>|
     -> DocIntelResult<()> {
        if group.is_empty() {
            group_lines.clear();
            return Ok(());
        }
        let bbox = union_text_span_boxes(group)?;
        let kind = if is_heading {
            BlockKind::Heading {
                level: 2,
                spans: std::mem::take(group),
            }
        } else {
            BlockKind::Paragraph {
                spans: std::mem::take(group),
            }
        };
        let mut lines = std::mem::take(group_lines);
        for (l_idx, tl) in lines.iter_mut().enumerate() {
            tl.reading_order = u32::try_from(l_idx).unwrap_or(u32::MAX);
        }
        out.push(BlockIr {
            reading_order: 0,
            bbox,
            confidence: Confidence::new(1.0)?,
            provenance: Provenance::RecoveredDirect,
            kind,
            lines,
        });
        Ok(())
    };

    for row in rows {
        let row_spans: Vec<&ExtractedTextSpan> = row
            .into_iter()
            .filter(|idx| !consumed_span_indices.contains(idx))
            .map(|idx| valid_spans[idx])
            .collect();
        if row_spans.is_empty() {
            continue;
        }
        let mut seg_spans: Vec<TextSpan> = Vec::new();
        let mut seg_is_heading = row_spans[0]
            .font_size_pt
            .is_some_and(|pt| pt >= body_font_pt * 1.25)
            && row_spans[0].is_bold;

        let mut push_segment =
            |line_spans: Vec<TextSpan>, is_heading: bool| -> DocIntelResult<()> {
                if line_spans.is_empty() {
                    return Ok(());
                }
                let line_bbox = union_text_span_boxes(&line_spans)?;
                let large_y_jump = prev_box
                    .is_some_and(|pb| (line_bbox.y0 - pb.y1) > pb.height().max(0.015) * 1.2);
                if !cur_group.is_empty() && (large_y_jump || is_heading != cur_is_heading) {
                    flush(&mut cur_group, &mut cur_lines, cur_is_heading, &mut blocks)?;
                }
                if cur_group.is_empty() {
                    cur_is_heading = is_heading;
                }
                let line_ord = u32::try_from(cur_lines.len()).unwrap_or(u32::MAX);
                cur_lines.push(TextLine::new(
                    line_bbox,
                    line_ord,
                    full_conf,
                    line_spans.clone(),
                ));
                cur_group.extend(line_spans);
                prev_box = Some(line_bbox);
                Ok(())
            };

        for s in row_spans {
            let is_heading =
                s.font_size_pt.is_some_and(|pt| pt >= body_font_pt * 1.25) && s.is_bold;
            if !seg_spans.is_empty() && is_heading != seg_is_heading {
                push_segment(std::mem::take(&mut seg_spans), seg_is_heading)?;
                seg_is_heading = is_heading;
            }
            seg_spans.push(TextSpan {
                text: s.text.clone(),
                bbox: s.bbox,
                confidence: full_conf,
                provenance: Provenance::RecoveredDirect,
                is_handwritten: false,
            });
        }
        push_segment(seg_spans, seg_is_heading)?;
    }
    flush(&mut cur_group, &mut cur_lines, cur_is_heading, &mut blocks)?;
    Ok(blocks)
}

fn build_ocr_scan_page(
    page_index: PageIndex,
    width_pt: f32,
    height_pt: f32,
    rotation_deg: u16,
    ocr: &PageOcrResult,
    config: IrBuildConfig,
) -> DocIntelResult<PageIr> {
    let mut blocks = ocr_page_to_blocks(ocr, config);
    sort_and_index_blocks(&mut blocks);
    Ok(PageIr {
        index: page_index,
        width_pt,
        height_pt,
        rotation_deg,
        blocks,
    })
}

fn ocr_line_to_ir_line(line: &OcrLine, fallback_ord: u32) -> TextLine {
    let mut line_spans: Vec<TextSpan> = Vec::new();
    if line.words.is_empty() {
        let trimmed = line.text.trim();
        if !trimmed.is_empty() {
            line_spans.push(TextSpan {
                text: trimmed.to_string(),
                bbox: line.bbox,
                confidence: line.confidence,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            });
        }
    } else {
        for w in &line.words {
            if !w.text.trim().is_empty() {
                line_spans.push(TextSpan {
                    text: w.text.clone(),
                    bbox: w.bbox,
                    confidence: w.confidence,
                    provenance: Provenance::RecoveredOcr,
                    is_handwritten: w.handwriting_suspected,
                });
            }
        }
    }
    let ord = if line.reading_order == u32::MAX {
        fallback_ord
    } else {
        line.reading_order
    };
    TextLine::new(line.bbox, ord, line.confidence, line_spans)
}

fn ocr_page_to_blocks(ocr: &PageOcrResult, config: IrBuildConfig) -> Vec<BlockIr> {
    let mut out = Vec::new();

    for blk in &ocr.blocks {
        if blk.kind == OcrBlockKind::TableCell || blk.kind == OcrBlockKind::Formula {
            continue;
        }
        let mut lines: Vec<TextLine> = Vec::with_capacity(blk.lines.len());
        let mut spans: Vec<TextSpan> = Vec::new();
        for (l_idx, line) in blk.lines.iter().enumerate() {
            let tl = ocr_line_to_ir_line(line, u32::try_from(l_idx).unwrap_or(u32::MAX));
            if tl.spans.is_empty() {
                continue;
            }
            spans.extend(tl.spans.iter().cloned());
            lines.push(tl);
        }
        if spans.is_empty() {
            continue;
        }

        let (kind, blk_prov) = match blk.kind {
            OcrBlockKind::Heading => (
                BlockKind::Heading { level: 2, spans },
                if config.mark_inferred_layout_blocks {
                    Provenance::InferredLayout
                } else {
                    Provenance::RecoveredOcr
                },
            ),
            OcrBlockKind::ListItem => {
                let first = blk
                    .lines
                    .first()
                    .map(|l| l.text.trim_start())
                    .unwrap_or_default();
                let ordered = first.chars().next().is_some_and(|c| c.is_ascii_digit());
                (
                    BlockKind::ListItem { ordered, spans },
                    if config.mark_inferred_layout_blocks {
                        Provenance::InferredLayout
                    } else {
                        Provenance::RecoveredOcr
                    },
                )
            }
            OcrBlockKind::Caption
            | OcrBlockKind::Text
            | OcrBlockKind::TableCell
            | OcrBlockKind::Formula => (
                BlockKind::Paragraph { spans },
                if ocr.blocks.len() > 1 && config.mark_inferred_layout_blocks {
                    Provenance::InferredLayout
                } else {
                    Provenance::RecoveredOcr
                },
            ),
        };

        out.push(BlockIr {
            reading_order: blk.reading_order,
            bbox: blk.bbox,
            confidence: blk.confidence,
            provenance: blk_prov,
            kind,
            lines,
        });
    }

    let all_ocr_lines: Vec<OcrLine> = ocr
        .blocks
        .iter()
        .flat_map(|b| b.lines.iter().cloned())
        .collect();
    let caption_texts: Vec<(String, NormalizedBBox)> = ocr
        .blocks
        .iter()
        .filter_map(|b| {
            let txt: String = b
                .lines
                .iter()
                .map(|l| l.text.trim())
                .collect::<Vec<_>>()
                .join(" ");
            if is_figure_caption_text(&txt) {
                Some((txt, b.bbox))
            } else {
                None
            }
        })
        .collect();

    for tbl in &ocr.tables {
        if is_valid_semantic_table(tbl, &all_ocr_lines, &caption_texts) {
            let mut blk = tbl.to_ir_block(0);
            blk.provenance = if tbl.has_borders || !config.mark_inferred_layout_blocks {
                Provenance::RecoveredOcr
            } else {
                Provenance::InferredLayout
            };
            out.push(blk);
        } else {
            // Route rejected arrow-linked / flowchart-node boxes out of `BlockKind::Table` into
            // standalone spatial `Paragraph` blocks so visual diagram preservation absorbs them cleanly.
            for cell in &tbl.cells {
                let trimmed = cell.text.trim();
                if trimmed.is_empty() || text_contains_diagram_arrow(trimmed) && trimmed.len() <= 4
                {
                    continue;
                }
                let span = TextSpan {
                    text: trimmed.to_string(),
                    bbox: cell.bbox,
                    confidence: cell.confidence,
                    provenance: Provenance::RecoveredOcr,
                    is_handwritten: false,
                };
                out.push(BlockIr {
                    reading_order: 0,
                    bbox: cell.bbox,
                    confidence: cell.confidence,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![span.clone()],
                    },
                    lines: vec![TextLine {
                        bbox: cell.bbox,
                        baseline_y: cell.bbox.y1,
                        indent_x0: cell.bbox.x0,
                        reading_order: 0,
                        confidence: cell.confidence,
                        spans: vec![span],
                    }],
                });
            }
        }
    }

    for eq in &ocr.formulas {
        out.push(eq.to_ir_block(0));
    }

    out
}

/// Validates whether an `ExtractedTable` satisfies strict `20.2.1` table criteria (zero
/// inter-cell arrows, no multi-column bullet node lists, not sitting under a `Figure X.Y`
/// caption without `Table X.Y`, and aligned data columns when borderless with `>= 2` rows).
fn is_valid_semantic_table(
    tbl: &ExtractedTable,
    page_lines: &[OcrLine],
    caption_texts: &[(String, NormalizedBBox)],
) -> bool {
    if tbl.rows == 0 || tbl.cols == 0 {
        return false;
    }
    if table_has_inter_cell_arrows(tbl, page_lines) {
        return false;
    }

    let near_fig_cap = caption_texts.iter().any(|(txt, cap)| {
        let lower = txt.trim_start().to_ascii_lowercase();
        let is_fig = lower.starts_with("figure ")
            || lower.starts_with("fig. ")
            || lower.starts_with("diagram ")
            || lower.starts_with("chart ");
        if !is_fig
            || cap.y0 < tbl.bbox.y1 - 0.015
            || cap.y0 > tbl.bbox.y1 + 0.55
            || cap.x1 < tbl.bbox.x0 - 0.25
            || cap.x0 > tbl.bbox.x1 + 0.25
        {
            return false;
        }
        let prose_between = page_lines.iter().any(|ln| {
            let trimmed = ln.text.trim();
            let wc = trimmed.split_whitespace().count();
            ln.bbox.y0 >= tbl.bbox.y1 - 0.004
                && ln.bbox.y1 <= cap.y0 + 0.004
                && ln.bbox.width() >= 0.45
                && wc >= 6
                && !trimmed.to_ascii_lowercase().starts_with("table ")
        });
        !prose_between
    });
    let near_tbl_cap = caption_texts.iter().any(|(txt, cap)| {
        txt.trim_start().to_ascii_lowercase().starts_with("table ")
            && ((cap.y0 >= tbl.bbox.y1 - 0.02 && cap.y0 <= tbl.bbox.y1 + 0.12)
                || (cap.y1 <= tbl.bbox.y0 + 0.02 && cap.y1 >= tbl.bbox.y0 - 0.12))
    });
    if near_fig_cap && !near_tbl_cap {
        return false;
    }

    if !tbl.has_borders {
        let bullet_non_first_col = tbl
            .cells
            .iter()
            .filter(|c| c.col > 0)
            .filter(|c| {
                let t = c.text.trim_start();
                t.starts_with("• ") || t.starts_with("- ") || t == "•"
            })
            .count();
        if bullet_non_first_col >= 2 {
            return false;
        }
        if tbl.rows >= 2 {
            let mut by_col: HashMap<u32, Vec<(f32, f32)>> = HashMap::new();
            for c in &tbl.cells {
                by_col
                    .entry(c.col)
                    .or_default()
                    .push((c.bbox.x0, c.bbox.x1));
            }
            let mut total_checks = 0usize;
            let mut aligned_checks = 0usize;
            for boxes in by_col.values() {
                if boxes.len() < 2 {
                    continue;
                }
                let mut x0s: Vec<f32> = boxes.iter().map(|b| b.0).collect();
                x0s.sort_by(f32::total_cmp);
                let ref_x0 = x0s[x0s.len() / 2];
                for &(x0, x1) in boxes {
                    total_checks += 1;
                    let w = (x1 - x0).max(0.01);
                    if (x0 - ref_x0).abs() <= w.max(0.06) {
                        aligned_checks += 1;
                    }
                }
            }
            if total_checks >= 2 && aligned_checks * 100 < total_checks * 65 {
                return false;
            }
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn build_hybrid_page(
    page_index: PageIndex,
    width_pt: f32,
    height_pt: f32,
    rotation_deg: u16,
    native_text: &ExtractedPageText,
    images: &[ExtractedImageObject],
    blob_refs: &HashMap<usize, String>,
    ocr: &PageOcrResult,
    config: IrBuildConfig,
) -> DocIntelResult<PageIr> {
    let mut direct_blocks = build_native_pdf_page(
        page_index,
        width_pt,
        height_pt,
        rotation_deg,
        native_text,
        images,
        blob_refs,
    )?
    .blocks;

    let direct_text_boxes: Vec<NormalizedBBox> = direct_blocks
        .iter()
        .filter(|b| !matches!(b.kind, BlockKind::Figure { .. }))
        .map(|b| b.bbox)
        .collect();

    let ocr_blocks = ocr_page_to_blocks(ocr, config);
    for blk in ocr_blocks {
        let covered_by_direct = direct_text_boxes
            .iter()
            .any(|db| db.iou(&blk.bbox) >= config.hybrid_dedup_iou);
        if !covered_by_direct {
            direct_blocks.push(blk);
        }
    }

    sort_and_index_blocks(&mut direct_blocks);
    let _ = suppress_text_blocks_inside_figures(&mut direct_blocks);
    Ok(PageIr {
        index: page_index,
        width_pt,
        height_pt,
        rotation_deg,
        blocks: direct_blocks,
    })
}

/// Returns `true` when `raw` matches a figure/diagram/chart/table caption prefix (e.g.
/// `"Figure 1.1: ..."`, `"Fig. 2 ..."`, `"Table 1: ..."`), preventing accidental suppression even
/// if an emitted `Figure` boundary expands close to the caption line (`15.2.2`).
#[must_use]
pub fn is_figure_caption_text(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || lower.chars().count() > 240 {
        return false;
    }
    for prefix in [
        "figure ", "fig. ", "fig ", "table ", "diagram ", "chart ", "exhibit ", "graph ", "plate ",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let r = rest.trim_start();
            if r.chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == ':' || c == '(')
            {
                return true;
            }
        }
    }
    false
}

/// Suppresses standalone OCR/inferred `Paragraph` (and isolated diagram `Heading`) blocks whose
/// center or majority area falls inside an emitted sub-page `BlockKind::Figure` bounding box
/// (such as internal Venn labels `"Artificial Intelligence"`, `"Machine Learning"`, `"Discriminative"`,
/// `"Generative"`), while strictly preserving external captions and surrounding body prose (`15.2.2`).
pub fn suppress_text_blocks_inside_figures(blocks: &mut Vec<BlockIr>) -> usize {
    let figure_boxes: Vec<NormalizedBBox> = blocks
        .iter()
        .filter_map(|b| match b.kind {
            BlockKind::Figure { .. } if !is_full_page_scan_bbox(&b.bbox) => Some(b.bbox),
            _ => None,
        })
        .collect();
    if figure_boxes.is_empty() {
        return 0;
    }

    let before_len = blocks.len();
    blocks.retain(|blk| {
        if !matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::Heading { .. } | BlockKind::ListItem { .. }
        ) {
            return true;
        }
        // Native digital vector annotations overlaid on a PDF graphic stay intact.
        if blk.provenance == Provenance::RecoveredDirect {
            return true;
        }
        let text = match &blk.kind {
            BlockKind::Heading { spans, .. }
            | BlockKind::Paragraph { spans }
            | BlockKind::ListItem { spans, .. } => spans
                .iter()
                .map(|s| s.text.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            _ => String::new(),
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || is_figure_caption_text(trimmed) {
            return true;
        }

        let is_bullet_or_list = matches!(blk.kind, BlockKind::ListItem { .. })
            || trimmed.starts_with("- ")
            || trimmed.starts_with("• ")
            || trimmed.starts_with("* ");
        let blk_w = blk.bbox.width();
        let blk_h = blk.bbox.height();
        let blk_area = (blk_w * blk_h).max(1e-6);
        let cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
        let cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;

        let inside_figure = figure_boxes.iter().any(|fig| {
            // Protect multi-column / wide body paragraphs or prose extending below a figure.
            if blk_w > fig.width() + 0.08 || blk.bbox.y1 > fig.y1 + 0.020 {
                return false;
            }
            if is_bullet_or_list {
                // Only absorb bullet/list artifacts when they are narrow sub-nodes strictly
                // enclosed inside the figure rectangle (never external page-margin list items).
                return blk_w <= fig.width() * 0.75
                    && blk.bbox.x0 >= fig.x0 - 0.008
                    && blk.bbox.x1 <= fig.x1 + 0.008
                    && blk.bbox.y0 >= fig.y0 - 0.008
                    && blk.bbox.y1 <= fig.y1 + 0.008;
            }
            let center_inside = cx >= fig.x0 - 0.002
                && cx <= fig.x1 + 0.002
                && cy >= fig.y0 - 0.002
                && cy <= fig.y1 + 0.002;
            if center_inside {
                return true;
            }
            let ix0 = blk.bbox.x0.max(fig.x0);
            let iy0 = blk.bbox.y0.max(fig.y0);
            let ix1 = blk.bbox.x1.min(fig.x1);
            let iy1 = blk.bbox.y1.min(fig.y1);
            if ix1 <= ix0 || iy1 <= iy0 {
                return false;
            }
            let inter_area = (ix1 - ix0) * (iy1 - iy0);
            (inter_area / blk_area) >= 0.50
        });
        !inside_figure
    });

    let removed = before_len.saturating_sub(blocks.len());
    if removed > 0 {
        sort_and_index_blocks(blocks);
    }
    removed
}

pub(crate) fn sort_and_index_blocks(blocks: &mut [BlockIr]) {
    blocks.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    for (idx, blk) in blocks.iter_mut().enumerate() {
        blk.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
    }
}

pub(crate) fn union_text_span_boxes(spans: &[TextSpan]) -> DocIntelResult<NormalizedBBox> {
    let mut x0 = 1.0f32;
    let mut y0 = 1.0f32;
    let mut x1 = 0.0f32;
    let mut y1 = 0.0f32;
    for s in spans {
        x0 = x0.min(s.bbox.x0);
        y0 = y0.min(s.bbox.y0);
        x1 = x1.max(s.bbox.x1);
        y1 = y1.max(s.bbox.y1);
    }
    NormalizedBBox::new(x0, y0, x1, y1)
}

/// Audits a [`DocumentIr`] instance strictly against schema invariants and resource bounds.
pub fn validate_document_ir(doc: &DocumentIr, limits: &ResourceLimits) -> DocIntelResult<()> {
    if doc.schema_version != CURRENT_IR_SCHEMA_VERSION {
        return Err(DocIntelError::invalid_input(
            "UNSUPPORTED_IR_SCHEMA",
            format!(
                "expected IR schema_version {}, got {}",
                CURRENT_IR_SCHEMA_VERSION, doc.schema_version
            ),
        ));
    }
    if doc.doc_id.0.trim().is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_IR_DOC_ID",
            "DocumentIr doc_id must not be empty",
        ));
    }
    let page_cnt = u32::try_from(doc.pages.len()).unwrap_or(u32::MAX);
    if page_cnt > limits.max_pdf_pages_per_batch {
        return Err(DocIntelError::limit_exceeded(
            "max_pdf_pages_per_batch",
            u64::from(page_cnt),
            u64::from(limits.max_pdf_pages_per_batch),
        ));
    }

    let mut seen_pages = HashSet::new();
    for page in &doc.pages {
        if !seen_pages.insert(page.index.0) {
            return Err(DocIntelError::invalid_input(
                "DUPLICATE_IR_PAGE_INDEX",
                format!("duplicate page index {} in DocumentIr", page.index.0),
            ));
        }
        if !page.width_pt.is_finite()
            || !page.height_pt.is_finite()
            || page.width_pt <= 0.0
            || page.height_pt <= 0.0
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_IR_PAGE_SIZE",
                "PageIr width_pt and height_pt must be finite and positive",
            ));
        }
        if !matches!(page.rotation_deg, 0 | 90 | 180 | 270) {
            return Err(DocIntelError::invalid_input(
                "INVALID_IR_ROTATION",
                format!("unsupported rotation_deg {}", page.rotation_deg),
            ));
        }

        for (expected_ord, blk) in page.blocks.iter().enumerate() {
            if blk.reading_order != u32::try_from(expected_ord).unwrap_or(u32::MAX) {
                return Err(DocIntelError::invalid_input(
                    "NON_SEQUENTIAL_IR_READING_ORDER",
                    "BlockIr reading_order must be sequential from 0 per page",
                ));
            }
            validate_block_kind(&blk.kind)?;
            for tl in &blk.lines {
                if !tl.baseline_y.is_finite()
                    || !tl.indent_x0.is_finite()
                    || !(0.0..=1.0).contains(&tl.baseline_y)
                    || !(0.0..=1.0).contains(&tl.indent_x0)
                {
                    return Err(DocIntelError::invalid_input(
                        "INVALID_IR_TEXT_LINE",
                        "TextLine baseline_y and indent_x0 must be finite within 0.0..=1.0",
                    ));
                }
            }
        }
    }
    Ok(())
}

fn validate_block_kind(kind: &BlockKind) -> DocIntelResult<()> {
    match kind {
        BlockKind::Heading { level, spans } => {
            if !(1..=6).contains(level) || spans.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "INVALID_IR_HEADING",
                    "Heading level must be 1..=6 with non-empty spans",
                ));
            }
        }
        BlockKind::Paragraph { .. }
        | BlockKind::ListItem { .. }
        | BlockKind::HeaderFooter { .. } => {}
        BlockKind::Table {
            rows, cols, cells, ..
        } => {
            if *rows == 0 || *cols == 0 {
                return Err(DocIntelError::invalid_input(
                    "INVALID_IR_TABLE_DIMS",
                    "Table rows and cols must be >= 1",
                ));
            }
            for TableCell {
                row,
                col,
                row_span,
                col_span,
                ..
            } in cells
            {
                if *row >= *rows || *col >= *cols || *row_span == 0 || *col_span == 0 {
                    return Err(DocIntelError::invalid_input(
                        "INVALID_IR_TABLE_CELL",
                        "TableCell indices/spans out of bounds",
                    ));
                }
            }
        }
        BlockKind::Formula { latex } => {
            if latex.trim().is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_IR_FORMULA",
                    "Formula latex must not be empty",
                ));
            }
        }
        BlockKind::Figure { blob_ref } => {
            if blob_ref.trim().is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_IR_FIGURE_REF",
                    "Figure blob_ref must not be empty",
                ));
            }
        }
    }
    Ok(())
}

/// Computes provenance and confidence summary telemetry over a [`DocumentIr`].
pub fn summarize_document_provenance(
    doc: &DocumentIr,
    uncertainty_threshold: f32,
) -> IrProvenanceSummary {
    let mut summary = IrProvenanceSummary {
        page_count: u32::try_from(doc.pages.len()).unwrap_or(u32::MAX),
        ..IrProvenanceSummary::default()
    };
    let mut conf_sum = 0.0f64;

    for page in &doc.pages {
        for blk in &page.blocks {
            summary.total_blocks = summary.total_blocks.saturating_add(1);
            conf_sum += f64::from(blk.confidence.value());
            match blk.provenance {
                Provenance::RecoveredDirect => summary.recovered_direct_blocks += 1,
                Provenance::RecoveredOcr => summary.recovered_ocr_blocks += 1,
                Provenance::InferredLayout => summary.inferred_layout_blocks += 1,
                Provenance::InferredTypography => summary.inferred_typography_blocks += 1,
            }

            let spans: Vec<&TextSpan> = match &blk.kind {
                BlockKind::Heading { spans, .. }
                | BlockKind::Paragraph { spans }
                | BlockKind::ListItem { spans, .. }
                | BlockKind::HeaderFooter { spans, .. } => spans.iter().collect(),
                BlockKind::Table { cells, .. } => {
                    cells.iter().flat_map(|c| c.spans.iter()).collect()
                }
                BlockKind::Formula { .. } | BlockKind::Figure { .. } => Vec::new(),
            };
            for sp in spans {
                summary.total_spans = summary.total_spans.saturating_add(1);
                if sp.is_handwritten {
                    summary.handwritten_spans += 1;
                }
                if sp.confidence.is_uncertain(uncertainty_threshold) {
                    summary.uncertain_spans += 1;
                }
            }
        }
    }

    summary.mean_block_confidence = if summary.total_blocks == 0 {
        1.0
    } else {
        (conf_sum / f64::from(summary.total_blocks)).clamp(0.0, 1.0) as f32
    };
    summary
}

/// Serializes a validated [`DocumentIr`] into pretty JSON (`ADR-008`).
pub fn serialize_document_ir_pretty(
    doc: &DocumentIr,
    limits: &ResourceLimits,
) -> DocIntelResult<String> {
    validate_document_ir(doc, limits)?;
    serde_json::to_string_pretty(doc).map_err(|err| DocIntelError::EngineFailure {
        subsystem: "reconstruct".to_string(),
        code: "IR_JSON_SERIALIZE".to_string(),
        detail: format!("failed serializing DocumentIr JSON: {err}"),
    })
}

/// Parses and validates a serialized [`DocumentIr`] JSON payload cleanly.
pub fn deserialize_document_ir(json: &str, limits: &ResourceLimits) -> DocIntelResult<DocumentIr> {
    let doc: DocumentIr = serde_json::from_str(json).map_err(|err| {
        DocIntelError::invalid_input(
            "INVALID_IR_JSON",
            format!("malformed DocumentIr JSON: {err}"),
        )
    })?;
    validate_document_ir(&doc, limits)?;
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_ocr::math::{ExtractedFormula, FormulaKind};
    use docintel_ocr::table::{ExtractedTable, ExtractedTableCell};
    use docintel_ocr::{OcrBlock, OcrLine, OcrWord, UncertaintyReport};

    #[test]
    fn suppresses_full_page_scan_images_as_figure_blocks_in_native_and_hybrid_pages(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let mut builder = DocumentIrBuilder::new(
            DocumentId("scan_no_full_fig".to_string()),
            DocumentMetadata::default(),
            IrBuildConfig::default(),
            limits,
        )?;

        let full_scan = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 1200,
            height_px: 1600,
            bbox: NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?,
            bounds_pt: docintel_pdf::PdfRectPt {
                left: 0.0,
                bottom: 0.0,
                right: 595.0,
                top: 842.0,
            },
            pixels_rgba: vec![230u8; 64 * 64 * 4],
        };
        let embedded_diagram = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 1,
            width_px: 400,
            height_px: 300,
            bbox: NormalizedBBox::new(0.18, 0.25, 0.82, 0.58)?,
            bounds_pt: docintel_pdf::PdfRectPt {
                left: 107.1,
                bottom: 353.6,
                right: 487.9,
                top: 631.5,
            },
            pixels_rgba: vec![200u8; 64 * 64 * 4],
        };

        let body_box = NormalizedBBox::new(0.10, 0.65, 0.90, 0.78)?;
        let conf = Confidence::new(0.91)?;
        let ocr = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "What is GenAI?".to_string(),
            blocks: vec![OcrBlock {
                block_id: "b1".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![OcrLine {
                    text: "What is GenAI?".to_string(),
                    words: vec![OcrWord {
                        text: "What".to_string(),
                        bbox: body_box,
                        confidence: conf,
                        uncertain: false,
                        handwriting_suspected: false,
                        provenance: Provenance::RecoveredOcr,
                    }],
                    bbox: body_box,
                    confidence: conf,
                    reading_order: 0,
                    uncertain: false,
                }],
                bbox: body_box,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            }],
            tables: Vec::new(),
            formulas: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 4.0,
            provenance: Provenance::RecoveredOcr,
        };

        let mut blob_refs = HashMap::new();
        blob_refs.insert(0usize, "sha256:fullscan".to_string());
        blob_refs.insert(1usize, "sha256:diagram1".to_string());

        builder.add_page(PageIrSource::HybridPdfAndOcr {
            page_index: PageIndex(0),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            native_text: ExtractedPageText {
                page_index: PageIndex(0),
                spans: Vec::new(),
                total_chars: 0,
                full_text: String::new(),
            },
            images: vec![full_scan, embedded_diagram],
            figure_blob_refs: blob_refs,
            ocr,
        })?;

        let doc = builder.build(&cancel)?;
        let figures: Vec<&BlockIr> = doc.pages[0]
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Figure { .. }))
            .collect();
        assert_eq!(figures.len(), 1);
        assert!(matches!(
            &figures[0].kind,
            BlockKind::Figure { blob_ref } if blob_ref == "sha256:diagram1"
        ));
        assert!(!is_full_page_scan_bbox(&figures[0].bbox));
        assert_eq!(doc.pages[0].blocks.len(), 2);
        Ok(())
    }

    #[test]
    fn builds_validates_audits_provenance_and_round_trips_hybrid_pdf_and_ocr_ir(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let mut builder = DocumentIrBuilder::new(
            DocumentId("doc-ir-511".to_string()),
            DocumentMetadata {
                title: Some("Hybrid Specification".to_string()),
                author: Some("Local User".to_string()),
                language: Some("en".to_string()),
            },
            IrBuildConfig::default(),
            limits,
        )?;

        let b_native_title = NormalizedBBox::new(0.10, 0.06, 0.85, 0.12)?;
        let b_native_para = NormalizedBBox::new(0.10, 0.15, 0.88, 0.22)?;
        let b_fig = NormalizedBBox::new(0.10, 0.28, 0.50, 0.55)?;
        let b_ocr_hw = NormalizedBBox::new(0.12, 0.62, 0.45, 0.68)?;
        let b_tbl = NormalizedBBox::new(0.10, 0.72, 0.85, 0.88)?;
        let b_eq = NormalizedBBox::new(0.25, 0.90, 0.65, 0.95)?;

        let native_text = ExtractedPageText {
            page_index: PageIndex(0),
            full_text: "Architecture\nDigital paragraph".to_string(),
            spans: vec![
                ExtractedTextSpan {
                    text: "Architecture".to_string(),
                    bbox: b_native_title,
                    bounds_pt: docintel_pdf::PdfRectPt {
                        left: 59.5,
                        bottom: 741.0,
                        right: 505.7,
                        top: 791.5,
                    },
                    font_size_pt: Some(20.0),
                    font_name: Some("Helvetica-Bold".to_string()),
                    is_bold: true,
                    is_italic: false,
                },
                ExtractedTextSpan {
                    text: "Digital paragraph".to_string(),
                    bbox: b_native_para,
                    bounds_pt: docintel_pdf::PdfRectPt {
                        left: 59.5,
                        bottom: 656.8,
                        right: 523.6,
                        top: 715.7,
                    },
                    font_size_pt: Some(11.0),
                    font_name: Some("Helvetica".to_string()),
                    is_bold: false,
                    is_italic: false,
                },
            ],
            total_chars: 29,
        };

        let images = vec![ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 320,
            height_px: 240,
            bbox: b_fig,
            bounds_pt: docintel_pdf::PdfRectPt {
                left: 59.5,
                bottom: 378.9,
                right: 297.5,
                top: 606.2,
            },
            pixels_rgba: vec![240u8; 320 * 240 * 4],
        }];
        let mut blobs = HashMap::new();
        blobs.insert(0usize, "sha256:deadbeef".to_string());

        let conf_high = Confidence::new(0.92)?;
        let conf_low_hw = Confidence::new(0.58)?;

        // Include 1 duplicate OCR span over native title (must deduplicate!) + 1 handwritten note + 1 borderless table + 1 formula.
        let ocr = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Architecture\nSigned".to_string(),
            blocks: vec![
                OcrBlock {
                    block_id: "blk_dup".to_string(),
                    kind: OcrBlockKind::Heading,
                    lines: vec![OcrLine {
                        text: "Architecture".to_string(),
                        words: vec![OcrWord {
                            text: "Architecture".to_string(),
                            bbox: b_native_title,
                            confidence: conf_high,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        }],
                        bbox: b_native_title,
                        confidence: conf_high,
                        reading_order: 0,
                        uncertain: false,
                    }],
                    bbox: b_native_title,
                    confidence: conf_high,
                    reading_order: 0,
                    column_index: 0,
                },
                OcrBlock {
                    block_id: "blk_hw".to_string(),
                    kind: OcrBlockKind::Text,
                    lines: vec![OcrLine {
                        text: "Signed".to_string(),
                        words: vec![OcrWord {
                            text: "Signed".to_string(),
                            bbox: b_ocr_hw,
                            confidence: conf_low_hw,
                            uncertain: true,
                            handwriting_suspected: true,
                            provenance: Provenance::RecoveredOcr,
                        }],
                        bbox: b_ocr_hw,
                        confidence: conf_low_hw,
                        reading_order: 1,
                        uncertain: true,
                    }],
                    bbox: b_ocr_hw,
                    confidence: conf_low_hw,
                    reading_order: 1,
                    column_index: 0,
                },
            ],
            tables: vec![ExtractedTable {
                table_id: "tbl_0".to_string(),
                bbox: b_tbl,
                rows: 1,
                cols: 2,
                has_borders: false,
                has_explicit_borders: false,
                header_fill_rgb: None,
                row_y: Vec::new(),
                col_x: Vec::new(),
                has_header_row: false,
                cells: vec![
                    ExtractedTableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox: b_tbl,
                        text: "Key".to_string(),
                        words: Vec::new(),
                        confidence: conf_high,
                        uncertain: false,
                    },
                    ExtractedTableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox: b_tbl,
                        text: "Val".to_string(),
                        words: Vec::new(),
                        confidence: conf_high,
                        uncertain: false,
                    },
                ],
                confidence: conf_high,
                provenance: Provenance::RecoveredOcr,
            }],
            formulas: vec![ExtractedFormula {
                formula_id: "eq_0".to_string(),
                kind: FormulaKind::Display,
                bbox: b_eq,
                raw_text: "a² + b² = c²".to_string(),
                latex: "a^2 + b^2 = c^2".to_string(),
                confidence: conf_high,
                uncertain: false,
                provenance: Provenance::RecoveredOcr,
            }],
            mean_confidence: conf_high,
            uncertain_word_count: 1,
            handwritten_word_count: 1,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 9.0,
            provenance: Provenance::RecoveredOcr,
        };

        builder.add_page(PageIrSource::HybridPdfAndOcr {
            page_index: PageIndex(0),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            native_text,
            images,
            figure_blob_refs: blobs,
            ocr,
        })?;

        let doc = builder.build(&cancel)?;
        assert_eq!(doc.pages.len(), 1);
        // 3 direct blocks (Heading, Paragraph, Figure) + 3 unique OCR blocks (Handwritten Text, Table, Formula) = 6!
        assert_eq!(doc.pages[0].blocks.len(), 6);
        assert!(matches!(
            doc.pages[0].blocks[0].kind,
            BlockKind::Heading { level: 2, .. }
        ));
        assert_eq!(
            doc.pages[0].blocks[0].provenance,
            Provenance::RecoveredDirect
        );
        assert!(matches!(
            doc.pages[0].blocks[2].kind,
            BlockKind::Figure { ref blob_ref } if blob_ref == "sha256:deadbeef"
        ));

        let audit = summarize_document_provenance(&doc, 0.72);
        assert_eq!(audit.page_count, 1);
        assert_eq!(audit.total_blocks, 6);
        assert_eq!(audit.recovered_direct_blocks, 3);
        assert_eq!(audit.recovered_ocr_blocks, 1); // Formula retains RecoveredOcr
        assert_eq!(audit.inferred_layout_blocks, 2); // Multi-block layout Text + borderless Table -> InferredLayout!
        assert_eq!(audit.handwritten_spans, 1);
        assert_eq!(audit.uncertain_spans, 1);

        let json = serialize_document_ir_pretty(&doc, &limits)?;
        let decoded = deserialize_document_ir(&json, &limits)?;
        assert_eq!(decoded, doc);

        // Reject invalid schema version or bad heading level cleanly.
        let mut corrupt = decoded.clone();
        corrupt.schema_version = 99;
        assert!(validate_document_ir(&corrupt, &limits).is_err());

        let mut bad_rot = decoded.clone();
        bad_rot.pages[0].rotation_deg = 45;
        assert!(validate_document_ir(&bad_rot, &limits).is_err());

        // Duplicate page index, out-of-bounds table cell, invalid heading level, empty formula, cancel.
        let mut dup_pg = decoded.clone();
        dup_pg.pages.push(dup_pg.pages[0].clone());
        assert!(validate_document_ir(&dup_pg, &limits).is_err());

        let mut bad_reading = decoded.clone();
        bad_reading.pages[0].blocks[0].reading_order = 99;
        assert!(validate_document_ir(&bad_reading, &limits).is_err());

        assert!(deserialize_document_ir("{not-valid", &limits).is_err());
        assert!(DocumentIrBuilder::new(
            DocumentId(" ".to_string()),
            DocumentMetadata::default(),
            IrBuildConfig::default(),
            limits,
        )
        .is_err());
        assert!(IrBuildConfig {
            uncertainty_threshold: 1.5,
            ..IrBuildConfig::default()
        }
        .validate()
        .is_err());
        assert!(IrBuildConfig {
            hybrid_dedup_iou: 0.0,
            ..IrBuildConfig::default()
        }
        .validate()
        .is_err());
        Ok(())
    }

    #[test]
    fn ocr_scan_list_ruled_table_provenance_and_cancellation_work() -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let bbox = NormalizedBBox::new(0.1, 0.2, 0.7, 0.3)?;
        let conf = Confidence::new(0.89)?;

        let mut builder = DocumentIrBuilder::new(
            DocumentId("doc-ocr-only".to_string()),
            DocumentMetadata::default(),
            IrBuildConfig {
                mark_inferred_layout_blocks: false,
                ..IrBuildConfig::default()
            },
            limits,
        )?;
        builder.add_page(PageIrSource::OcrScan {
            page_index: PageIndex(0),
            width_pt: 595.0,
            height_pt: 842.0,
            rotation_deg: 0,
            ocr: PageOcrResult {
                page_index: PageIndex(0),
                engine_id: "paddle_ort_v1".to_string(),
                languages_applied: vec!["en".to_string()],
                full_text: "1. First step".to_string(),
                blocks: vec![OcrBlock {
                    block_id: "blk_0".to_string(),
                    kind: OcrBlockKind::ListItem,
                    lines: vec![OcrLine {
                        text: "1. First step".to_string(),
                        words: vec![OcrWord {
                            text: "1.".to_string(),
                            bbox,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        }],
                        bbox,
                        confidence: conf,
                        reading_order: 0,
                        uncertain: false,
                    }],
                    bbox,
                    confidence: conf,
                    reading_order: 0,
                    column_index: 0,
                }],
                tables: Vec::new(),
                formulas: Vec::new(),
                mean_confidence: conf,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 4.0,
                provenance: Provenance::RecoveredOcr,
            },
        })?;

        let doc = builder.clone().build(&cancel)?;
        assert_eq!(doc.pages[0].blocks[0].provenance, Provenance::RecoveredOcr);
        assert!(matches!(
            doc.pages[0].blocks[0].kind,
            BlockKind::ListItem { ordered: true, .. }
        ));

        let audit_empty = summarize_document_provenance(
            &DocumentIr::new(DocumentId("empty".into()), DocumentMetadata::default()),
            0.72,
        );
        assert_eq!(audit_empty.total_blocks, 0);
        assert_eq!(audit_empty.mean_block_confidence, 1.0);

        let canceled = CancelToken::new();
        canceled.cancel();
        assert!(builder.build(&canceled).is_err());
        Ok(())
    }

    #[test]
    fn ocr_blocks_preserve_100pct_atomic_text_lines_through_json_11_2_1() -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = Confidence::new(0.95)?;
        let mk_ocr_line =
            |text: &str, x0: f32, y0: f32, x1: f32, y1: f32, ord: u32| -> DocIntelResult<OcrLine> {
                let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
                Ok(OcrLine {
                    text: text.to_string(),
                    words: vec![OcrWord {
                        text: text.to_string(),
                        bbox,
                        confidence: conf,
                        uncertain: false,
                        handwriting_suspected: false,
                        provenance: Provenance::RecoveredOcr,
                    }],
                    bbox,
                    confidence: conf,
                    reading_order: ord,
                    uncertain: false,
                })
            };

        let mut builder = DocumentIrBuilder::new(
            DocumentId("doc-lines-roundtrip".to_string()),
            DocumentMetadata::default(),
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
                engine_id: "paddle_ort_v1".to_string(),
                languages_applied: vec!["en".to_string()],
                full_text: "Line A\nLine B\n• Line C".to_string(),
                blocks: vec![
                    OcrBlock {
                        block_id: "blk_0".to_string(),
                        kind: OcrBlockKind::Text,
                        lines: vec![
                            mk_ocr_line("Line A", 0.10, 0.20, 0.70, 0.22, 0)?,
                            mk_ocr_line("Line B", 0.14, 0.226, 0.75, 0.246, 1)?,
                        ],
                        bbox: NormalizedBBox::new(0.10, 0.20, 0.75, 0.246)?,
                        confidence: conf,
                        reading_order: 0,
                        column_index: 0,
                    },
                    OcrBlock {
                        block_id: "blk_1".to_string(),
                        kind: OcrBlockKind::ListItem,
                        lines: vec![mk_ocr_line("• Line C", 0.12, 0.26, 0.65, 0.28, 2)?],
                        bbox: NormalizedBBox::new(0.12, 0.26, 0.65, 0.28)?,
                        confidence: conf,
                        reading_order: 1,
                        column_index: 0,
                    },
                ],
                tables: Vec::new(),
                formulas: Vec::new(),
                mean_confidence: conf,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 2.0,
                provenance: Provenance::RecoveredOcr,
            },
        })?;

        let doc = builder.build(&cancel)?;
        let json = serialize_document_ir_pretty(&doc, &limits)?;
        let restored = deserialize_document_ir(&json, &limits)?;

        assert_eq!(restored.pages[0].blocks[0].lines.len(), 2);
        assert_eq!(restored.pages[0].blocks[1].lines.len(), 1);
        assert!((restored.pages[0].blocks[0].lines[1].indent_x0 - 0.14).abs() < 1e-6);
        assert!((restored.pages[0].blocks[0].lines[1].bbox.y0 - 0.226).abs() < 1e-6);
        assert_eq!(restored.pages[0].blocks[0].lines[0].plain_text(), "Line A");
        assert_eq!(
            restored.pages[0].blocks[1].lines[0].plain_text(),
            "• Line C"
        );
        Ok(())
    }

    #[test]
    fn stage_15_2_2_suppresses_ocr_labels_inside_figures_while_preserving_captions_and_prose(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let mut builder = DocumentIrBuilder::new(
            DocumentId("doc-1522-fig-dedup".to_string()),
            DocumentMetadata::default(),
            IrBuildConfig::default(),
            limits,
        )?;

        // Emitted Venn figure at top half [0.22..0.78, 0.06..0.348] slightly grazing caption top (0.345).
        let embedded_venn = ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 360,
            height_px: 220,
            bbox: NormalizedBBox::new(0.22, 0.06, 0.78, 0.348)?,
            bounds_pt: docintel_pdf::PdfRectPt {
                left: 95.0,
                bottom: 399.0,
                right: 337.0,
                top: 575.0,
            },
            pixels_rgba: vec![240u8; 32 * 32 * 4],
        };

        let conf = Confidence::new(0.95)?;
        let mk_ocr_blk = |id: &str,
                          kind: OcrBlockKind,
                          text: &str,
                          x0: f32,
                          y0: f32,
                          x1: f32,
                          y1: f32,
                          ord: u32| {
            let bbox = NormalizedBBox::new(x0, y0, x1, y1).unwrap_or_else(|_| unreachable!());
            let line = OcrLine {
                text: text.to_string(),
                words: vec![OcrWord {
                    text: text.to_string(),
                    bbox,
                    confidence: conf,
                    uncertain: false,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredOcr,
                }],
                bbox,
                confidence: conf,
                reading_order: ord,
                uncertain: false,
            };
            OcrBlock {
                block_id: id.to_string(),
                kind,
                lines: vec![line],
                bbox,
                confidence: conf,
                reading_order: ord,
                column_index: 0,
            }
        };

        let ocr = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Artificial Intelligence Machine Learning Discriminative Generative Figure 1.1: The relationship between AI and ML Discriminative models classify data.".to_string(),
            blocks: vec![
                mk_ocr_blk("ai", OcrBlockKind::Text, "Artificial Intelligence", 0.40, 0.09, 0.60, 0.115, 0),
                mk_ocr_blk("ml", OcrBlockKind::Text, "Machine Learning", 0.41, 0.15, 0.59, 0.175, 1),
                mk_ocr_blk(
                    "pair",
                    OcrBlockKind::Text,
                    "Discriminative   Generative — combined multi-word internal Venn labels",
                    0.31,
                    0.22,
                    0.69,
                    0.248,
                    2,
                ),
                mk_ocr_blk(
                    "cap",
                    OcrBlockKind::Caption,
                    "Figure 1.1: The relationship between AI and ML",
                    0.29,
                    0.345,
                    0.73,
                    0.372,
                    3,
                ),
                mk_ocr_blk(
                    "prose",
                    OcrBlockKind::Text,
                    "Discriminative models classify data by learning decision boundaries.",
                    0.08,
                    0.41,
                    0.92,
                    0.48,
                    4,
                ),
            ],
            tables: Vec::new(),
            formulas: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 3.0,
            provenance: Provenance::RecoveredOcr,
        };

        let mut blob_refs = HashMap::new();
        blob_refs.insert(0usize, "sha256:venn1522".to_string());

        builder.add_page(PageIrSource::HybridPdfAndOcr {
            page_index: PageIndex(0),
            width_pt: 432.0,
            height_pt: 612.0,
            rotation_deg: 0,
            native_text: ExtractedPageText {
                page_index: PageIndex(0),
                spans: Vec::new(),
                total_chars: 0,
                full_text: String::new(),
            },
            images: vec![embedded_venn],
            figure_blob_refs: blob_refs,
            ocr,
        })?;

        let doc = builder.build(&cancel)?;
        let blocks = &doc.pages[0].blocks;
        // Must contain exactly 3 blocks: Figure + Caption + Body Prose (0 internal Venn labels).
        assert_eq!(blocks.len(), 3, "unexpected stray blocks: {blocks:?}");
        assert!(matches!(blocks[0].kind, BlockKind::Figure { .. }));
        assert!(
            matches!(&blocks[1].kind, BlockKind::Paragraph { spans } if spans.iter().any(|s| s.text.contains("Figure 1.1: The relationship between AI and ML"))),
            "caption missing or displaced: {:?}",
            blocks[1]
        );
        assert!(
            matches!(&blocks[2].kind, BlockKind::Paragraph { spans } if spans.iter().any(|s| s.text.contains("Discriminative models classify data"))),
            "prose missing: {:?}",
            blocks[2]
        );
        Ok(())
    }

    #[test]
    fn stage_15_2_2_direct_suppress_protects_caption_even_if_figure_overlaps_caption_center(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.95)?;
        let mk_p =
            |text: &str, x0: f32, y0: f32, x1: f32, y1: f32, ord: u32| -> DocIntelResult<BlockIr> {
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

        let mut blocks = vec![
            BlockIr {
                reading_order: 0,
                bbox: NormalizedBBox::new(0.20, 0.08, 0.80, 0.365)?,
                confidence: conf,
                provenance: Provenance::InferredLayout,
                kind: BlockKind::Figure {
                    blob_ref: "sha256:fig_overlap".to_string(),
                },
                lines: Vec::new(),
            },
            mk_p("Internal Node Alpha", 0.38, 0.16, 0.60, 0.19, 1)?,
            mk_p("Internal Node Beta", 0.40, 0.24, 0.58, 0.27, 2)?,
            // Caption center cy=0.358 sits slightly inside expanded figure y1=0.365!
            mk_p(
                "Fig. 2: System overview caption",
                0.28,
                0.345,
                0.72,
                0.371,
                3,
            )?,
        ];

        let removed = suppress_text_blocks_inside_figures(&mut blocks);
        assert_eq!(removed, 2);
        assert_eq!(blocks.len(), 2);
        assert!(matches!(blocks[0].kind, BlockKind::Figure { .. }));
        assert!(
            matches!(&blocks[1].kind, BlockKind::Paragraph { spans } if spans[0].text.contains("Fig. 2: System overview caption"))
        );
        Ok(())
    }

    #[test]
    fn stage_20_2_1_ir_builder_routes_arrow_linked_boxes_away_from_table_and_preserves_real_tables(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = Confidence::new(0.95)?;
        let flow_box = NormalizedBBox::new(0.12, 0.34, 0.90, 0.39)?;
        let real_tbl_box = NormalizedBBox::new(0.20, 0.55, 0.80, 0.72)?;

        let mut builder = DocumentIrBuilder::new(
            DocumentId("stage-20-2-1-ir".to_string()),
            DocumentMetadata::default(),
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
                engine_id: "paddle_ort_v1".to_string(),
                languages_applied: vec!["en".to_string()],
                full_text: "Requirements -> Preparation".to_string(),
                blocks: Vec::new(),
                tables: vec![
                    // False arrow-linked flowchart table -> MUST NOT become BlockKind::Table!
                    ExtractedTable {
                        table_id: "tbl_flow".to_string(),
                        bbox: flow_box,
                        rows: 2,
                        cols: 3,
                        has_borders: true,
                        has_explicit_borders: true,
                        header_fill_rgb: None,
                        row_y: Vec::new(),
                        col_x: Vec::new(),
                        has_header_row: false,
                        cells: vec![
                            ExtractedTableCell {
                                row: 0,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                is_header: false,
                                bbox: NormalizedBBox::new(0.12, 0.34, 0.32, 0.365)?,
                                text: "Requirements ->".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                            ExtractedTableCell {
                                row: 0,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                is_header: false,
                                bbox: NormalizedBBox::new(0.40, 0.34, 0.62, 0.365)?,
                                text: "Preparation ->".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                            ExtractedTableCell {
                                row: 1,
                                col: 2,
                                row_span: 1,
                                col_span: 1,
                                is_header: false,
                                bbox: NormalizedBBox::new(0.68, 0.365, 0.90, 0.39)?,
                                text: "Development".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                        ],
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                    },
                    // Genuine 2x2 aligned bordered table -> MUST remain BlockKind::Table!
                    ExtractedTable {
                        table_id: "tbl_real".to_string(),
                        bbox: real_tbl_box,
                        rows: 2,
                        cols: 2,
                        has_borders: true,
                        has_explicit_borders: true,
                        header_fill_rgb: None,
                        row_y: Vec::new(),
                        col_x: Vec::new(),
                        has_header_row: true,
                        cells: vec![
                            ExtractedTableCell {
                                row: 0,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                is_header: true,
                                bbox: NormalizedBBox::new(0.20, 0.55, 0.50, 0.63)?,
                                text: "Model Name".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                            ExtractedTableCell {
                                row: 0,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                is_header: true,
                                bbox: NormalizedBBox::new(0.50, 0.55, 0.80, 0.63)?,
                                text: "Parameters".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                            ExtractedTableCell {
                                row: 1,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                is_header: false,
                                bbox: NormalizedBBox::new(0.20, 0.63, 0.50, 0.72)?,
                                text: "PaLM".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                            ExtractedTableCell {
                                row: 1,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                is_header: false,
                                bbox: NormalizedBBox::new(0.50, 0.63, 0.80, 0.72)?,
                                text: "540B".to_string(),
                                words: Vec::new(),
                                confidence: conf,
                                uncertain: false,
                            },
                        ],
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                    },
                ],
                formulas: Vec::new(),
                mean_confidence: conf,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 5.0,
                provenance: Provenance::RecoveredOcr,
            },
        })?;

        let doc = builder.build(&cancel)?;
        let table_blocks: Vec<&BlockIr> = doc.pages[0]
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Table { .. }))
            .collect();
        assert_eq!(
            table_blocks.len(),
            1,
            "only real Model Name/Parameters table should stay BlockKind::Table, got {table_blocks:?}"
        );
        assert!((table_blocks[0].bbox.y0 - 0.55).abs() < 1e-4);
        Ok(())
    }
}

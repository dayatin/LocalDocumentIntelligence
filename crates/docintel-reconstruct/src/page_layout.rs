//! Page geometry, margins, multi-column partitioning, unit conversions (pt / twips / EMU),
//! and overlap-free spatial layout solver (`REQ-REC-005`, `ADR-008`).
//!
//! Bridges semantic text blocks (`5.2`), typography/OFL fallback metrics (`5.3`), and media/tables (`5.4`)
//! into resolved geometric coordinates ready for pure-Rust DOCX (OOXML) & PDF emitters (`5.6`).

use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, PageIr};
use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::ir_builder::validate_document_ir;
use crate::text_blocks::{extract_block_plain_text, is_caption_text};
use crate::typography::{DocumentTypographyMap, ResolvedBlockTypography};

/// OOXML conversion constant (`1 PDF point = 20 dxa twips`).
pub const TWIPS_PER_PT: f32 = 20.0;
/// OOXML conversion constant (`1 PDF point = 12,700 EMUs`).
pub const EMUS_PER_PT: u64 = 12_700;

/// Converts PDF points (`1/72` inch) into integer OOXML twips (`dxa`).
pub fn pt_to_twips(pt: f32) -> i32 {
    if !pt.is_finite() {
        return 0;
    }
    (pt * TWIPS_PER_PT).round() as i32
}

/// Converts PDF points (`1/72` inch) into OOXML English Metric Units (`EMU`, clamped `>= 0`).
pub fn pt_to_emu(pt: f32) -> u64 {
    if !pt.is_finite() || pt <= 0.0 {
        return 0;
    }
    (f64::from(pt) * EMUS_PER_PT as f64).round() as u64
}

/// Configuration governing margin inference, multi-column partitioning, and collision resolution (`REQ-REC-005`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageLayoutConfig {
    /// Fallback outer page margin in PDF points when a page is empty/sparse (`default 54.0` = `0.75"`).
    pub default_margin_pt: f32,
    /// Minimum physical margin clamped on all 4 sides (`default 18.0` = `0.25"`).
    pub min_margin_pt: f32,
    /// Minimum horizontal gutter separating distinct adjacent columns in points (`default 12.0`).
    pub min_column_gutter_pt: f32,
    /// Minimum vertical clearance enforced between consecutive blocks in a column (`default 4.0`).
    pub min_block_vertical_gap_pt: f32,
    /// Maximum columns permitted within a single layout zone (`1..=8`, `default 4`).
    pub max_columns_per_zone: usize,
    /// Read columns right-to-left (for RTL primary script documents like Arabic/Hebrew, `default false`).
    pub rtl_column_order: bool,
    /// Resolve any vertically overlapping adjacent blocks cleanly downward inside their corridor (`default true`).
    pub enforce_no_overlap: bool,
}

impl Default for PageLayoutConfig {
    fn default() -> Self {
        Self {
            default_margin_pt: 54.0,
            min_margin_pt: 18.0,
            min_column_gutter_pt: 12.0,
            min_block_vertical_gap_pt: 4.0,
            max_columns_per_zone: 4,
            rtl_column_order: false,
            enforce_no_overlap: true,
        }
    }
}

impl PageLayoutConfig {
    /// Validates layout solver thresholds cleanly.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.default_margin_pt.is_finite() || !(6.0..=144.0).contains(&self.default_margin_pt) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DEFAULT_MARGIN",
                "default_margin_pt must be within 6.0..=144.0",
            ));
        }
        if !self.min_margin_pt.is_finite()
            || !(0.0..=self.default_margin_pt).contains(&self.min_margin_pt)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_MIN_MARGIN",
                "min_margin_pt must be within 0.0..=default_margin_pt",
            ));
        }
        if !self.min_column_gutter_pt.is_finite()
            || !(2.0..=96.0).contains(&self.min_column_gutter_pt)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_COLUMN_GUTTER",
                "min_column_gutter_pt must be within 2.0..=96.0",
            ));
        }
        if !self.min_block_vertical_gap_pt.is_finite()
            || !(0.0..=48.0).contains(&self.min_block_vertical_gap_pt)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_VERTICAL_GAP",
                "min_block_vertical_gap_pt must be within 0.0..=48.0",
            ));
        }
        if self.max_columns_per_zone == 0 || self.max_columns_per_zone > 8 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_COLUMNS",
                "max_columns_per_zone must be within 1..=8",
            ));
        }
        Ok(())
    }
}

/// Top-left-origin PDF-point rectangle plus helpers for bottom-left PDF coordinates (`y_bottom_pt`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BlockRectPt {
    /// Left X offset from page left edge (`pt`).
    pub x_pt: f32,
    /// Top Y offset from page top edge (`pt`, increases downward).
    pub top_pt: f32,
    /// Width in points (`>= 0`).
    pub width_pt: f32,
    /// Height in points (`>= 0`).
    pub height_pt: f32,
}

impl BlockRectPt {
    /// Right X coordinate (`x_pt + width_pt`).
    pub fn right_pt(&self) -> f32 {
        self.x_pt + self.width_pt
    }

    /// Bottom Y coordinate from top edge (`top_pt + height_pt`).
    pub fn bottom_pt(&self) -> f32 {
        self.top_pt + self.height_pt
    }

    /// Converts top-left `[x_pt, top_pt, width_pt, height_pt]` to PDF bottom-left `[llx, lly, urx, ury]`.
    pub fn to_pdf_bottom_up(&self, page_height_pt: f32) -> [f32; 4] {
        let llx = self.x_pt;
        let urx = self.right_pt();
        let ury = (page_height_pt - self.top_pt).max(0.0);
        let lly = (page_height_pt - self.bottom_pt()).max(0.0).min(ury);
        [llx, lly, urx, ury]
    }

    /// Computes intersection area (`pt^2`) between two rectangles.
    pub fn intersection_area(&self, other: &Self) -> f32 {
        let ix0 = self.x_pt.max(other.x_pt);
        let iy0 = self.top_pt.max(other.top_pt);
        let ix1 = self.right_pt().min(other.right_pt());
        let iy1 = self.bottom_pt().min(other.bottom_pt());
        (ix1 - ix0).max(0.0) * (iy1 - iy0).max(0.0)
    }
}

/// Inferred physical margins and printable body frame for one reconstructed page (`pt`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PageGeometryPt {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Effective display width in points (accounting for `90`/`270` rotation).
    pub width_pt: f32,
    /// Effective display height in points (accounting for `90`/`270` rotation).
    pub height_pt: f32,
    /// Page rotation applied (`0`, `90`, `180`, `270`).
    pub rotation_deg: u16,
    /// Top body margin in points.
    pub margin_top_pt: f32,
    /// Bottom body margin in points.
    pub margin_bottom_pt: f32,
    /// Left body margin in points.
    pub margin_left_pt: f32,
    /// Right body margin in points.
    pub margin_right_pt: f32,
    /// Usable horizontal body width (`width_pt - margin_left_pt - margin_right_pt`).
    pub content_width_pt: f32,
    /// Usable vertical body height (`height_pt - margin_top_pt - margin_bottom_pt`).
    pub content_height_pt: f32,
}

/// Horizontal paragraph/block text alignment inferred from solved page coordinates (`7.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TextAlignment {
    /// Standard left-aligned flow.
    Left,
    /// Horizontally centered heading, formula, caption, or display block.
    Center,
    /// Flush-right footer/header/annotation alignment.
    Right,
}

/// Infers horizontal block alignment (`Left`, `Center`, `Right`) from `placement.rect_pt`
/// within page body margins cleanly (`7.1.1`).
#[must_use]
pub fn infer_block_alignment(
    placement: &SolvedBlockPlacement,
    geom: &PageGeometryPt,
) -> TextAlignment {
    match &placement.block.kind {
        BlockKind::Formula { .. } | BlockKind::Figure { .. } => return TextAlignment::Center,
        BlockKind::ListItem { .. } | BlockKind::Table { .. } => return TextAlignment::Left,
        _ => {}
    }

    let plain = extract_block_plain_text(&placement.block.kind);
    let trimmed = plain.trim();
    if is_caption_text(trimmed) {
        let center_x = placement.rect_pt.x_pt + placement.rect_pt.width_pt * 0.5;
        let page_mid = geom.margin_left_pt + geom.content_width_pt * 0.5;
        if (center_x - page_mid).abs() <= geom.content_width_pt * 0.16 {
            return TextAlignment::Center;
        }
    }

    // Multi-line blocks inside columns or sharing a consistent left edge stay Left-aligned.
    if placement.zone_column_count > 1 && !placement.is_header_or_footer {
        return TextAlignment::Left;
    }
    if placement.block.lines.len() >= 2 {
        let min_x0 = placement
            .block
            .lines
            .iter()
            .map(|l| l.indent_x0)
            .reduce(f32::min)
            .unwrap_or(0.0);
        let max_x0 = placement
            .block
            .lines
            .iter()
            .map(|l| l.indent_x0)
            .reduce(f32::max)
            .unwrap_or(0.0);
        let left_jitter_pt = (max_x0 - min_x0) * geom.width_pt.max(1.0);
        let left_gap = (placement.rect_pt.x_pt - geom.margin_left_pt).max(0.0);
        let right_edge = geom.width_pt - geom.margin_right_pt;
        let right_gap = (right_edge - placement.rect_pt.right_pt()).max(0.0);
        if left_jitter_pt <= 8.0 && left_gap <= right_gap + 12.0 {
            return TextAlignment::Left;
        }
    }

    let left_gap = (placement.rect_pt.x_pt - geom.margin_left_pt).max(0.0);
    let right_edge = geom.width_pt - geom.margin_right_pt;
    let right_gap = (right_edge - placement.rect_pt.right_pt()).max(0.0);
    let body_w = geom.content_width_pt.max(24.0);

    // Narrow blocks sitting symmetrically inside margins are centered titles/headings/captions.
    if left_gap >= 18.0
        && right_gap >= 18.0
        && (left_gap - right_gap).abs() <= (body_w * 0.08).max(16.0)
        && placement.rect_pt.width_pt <= body_w * 0.85
    {
        return TextAlignment::Center;
    }

    if left_gap >= body_w * 0.38 && right_gap <= 22.0 && placement.rect_pt.width_pt <= body_w * 0.55
    {
        return TextAlignment::Right;
    }

    TextAlignment::Left
}

/// Single semantic block placed inside the solved spatial page grid.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolvedBlockPlacement {
    /// Original `reading_order` index from input [`PageIr`].
    pub source_reading_order: u32,
    /// Final reading-order index assigned after multi-column zone sorting (`0..N-1`).
    pub solved_reading_order: u32,
    /// Zero-based vertical layout zone index on this page.
    pub zone_index: u32,
    /// Zero-based column track index within `zone_index` (`0` for single-column/spanning blocks).
    pub column_index: u32,
    /// Total columns active in `zone_index` (`>= 1`).
    pub zone_column_count: u32,
    /// True when placed in running header (`top`) or footer (`bottom`) band.
    pub is_header_or_footer: bool,
    /// Resolved top-left PDF-point rectangle (`overlap == 0` when `enforce_no_overlap = true`).
    pub rect_pt: BlockRectPt,
    /// Normalized box (`0.0..=1.0`) synchronized with `rect_pt`.
    pub normalized_bbox: NormalizedBBox,
    /// Estimated wrapped line count inside `rect_pt.width_pt` (from `5.3.1` metrics or fallback).
    pub wrapped_line_count: u32,
    /// Vertical spacing gap above this block relative to previous block in its track (`pt`).
    pub space_before_pt: f32,
    /// True when overlap resolution shifted this block downward beyond original coordinates.
    pub was_reflowed: bool,
    /// Reconstructed payload reference (`BlockIr` with updated `reading_order` and `bbox`).
    pub block: BlockIr,
}

/// Horizontal partition zone across a page (spanning banner/single-col or multi-column band).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolvedLayoutZone {
    /// Zero-based zone index top-to-bottom on the page.
    pub zone_index: u32,
    /// Number of horizontal columns in this zone (`1` for spanning/single-column).
    pub column_count: u32,
    /// Left/width X-bounds `[x_pt, width_pt]` for each column track in reading order.
    pub column_tracks_pt: Vec<(f32, f32)>,
    /// Normalized top/bottom vertical corridor `[top_pt, bottom_pt]` in points.
    pub y_band_pt: (f32, f32),
}

/// Complete solved geometry and multi-column reading flow for a single page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolvedPageLayout {
    /// Resolved physical dimensions and margins.
    pub geometry: PageGeometryPt,
    /// Vertical layout zones partitioned top-to-bottom.
    pub zones: Vec<SolvedLayoutZone>,
    /// Running headers positioned in the top margin band.
    pub header_blocks: Vec<SolvedBlockPlacement>,
    /// Main body flow placements ordered cleanly in zone -> column -> top-to-bottom sequence.
    pub body_blocks: Vec<SolvedBlockPlacement>,
    /// Running footers positioned in the bottom margin band.
    pub footer_blocks: Vec<SolvedBlockPlacement>,
    /// Remaining vertical/horizontal overlap collisions within the body flow (`0` when clean).
    pub body_collision_pairs: u32,
}

/// Telemetry & validation report across a complete [`SolvedDocumentLayout`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LayoutSolverSummary {
    /// Total pages solved.
    pub page_count: u32,
    /// Total body + header/footer blocks placed.
    pub total_blocks_placed: u32,
    /// Peak column count detected across any layout zone (`>= 1` when non-empty).
    pub max_columns_detected: u32,
    /// Number of multi-column zones (`column_count >= 2`).
    pub multi_column_zones: u32,
    /// Blocks vertically adjusted by collision/overlap avoidance.
    pub blocks_reflowed: u32,
    /// Remaining overlapping body block pairs (`0` indicates clean layout).
    pub collision_pairs: u32,
    /// Mean left/right horizontal margin (`pt`).
    pub mean_horizontal_margin_pt: f32,
}

/// Full solved spatial document layout passed directly to DOCX / PDF emitters (`5.6.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SolvedDocumentLayout {
    /// Document IR synchronized with zone-ordered `reading_order` and non-overlapping bboxes.
    pub document: DocumentIr,
    /// Per-page physical geometries, zones, and positioned block placements.
    pub pages: Vec<SolvedPageLayout>,
    /// Quantitative collision and multi-column telemetry.
    pub summary: LayoutSolverSummary,
}

/// Solves page margins, multi-column zones, reading flow, and overlap-free block rectangles across `doc`.
pub fn solve_document_layout(
    doc: &DocumentIr,
    typography: Option<&DocumentTypographyMap>,
    config: &PageLayoutConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<SolvedDocumentLayout> {
    config.validate()?;
    validate_document_ir(doc, limits)?;
    cancel.check("layout_solve_start")?;

    let mut out_doc = doc.clone();
    let mut solved_pages = Vec::with_capacity(out_doc.pages.len());
    let mut summary = LayoutSolverSummary {
        page_count: u32::try_from(out_doc.pages.len()).unwrap_or(u32::MAX),
        ..LayoutSolverSummary::default()
    };
    let mut margin_accum = 0.0f64;

    for page in &mut out_doc.pages {
        cancel.check("layout_solve_page")?;
        let page_typo: Vec<&ResolvedBlockTypography> = typography
            .map(|t| {
                t.blocks
                    .iter()
                    .filter(|b| b.page_index == page.index)
                    .collect()
            })
            .unwrap_or_default();

        let solved = solve_single_page(page, &page_typo, config)?;
        margin_accum +=
            f64::from((solved.geometry.margin_left_pt + solved.geometry.margin_right_pt) * 0.5);

        summary.total_blocks_placed = summary.total_blocks_placed.saturating_add(
            u32::try_from(
                solved.header_blocks.len() + solved.body_blocks.len() + solved.footer_blocks.len(),
            )
            .unwrap_or(u32::MAX),
        );
        for z in &solved.zones {
            summary.max_columns_detected = summary.max_columns_detected.max(z.column_count);
            if z.column_count >= 2 {
                summary.multi_column_zones = summary.multi_column_zones.saturating_add(1);
            }
        }
        summary.blocks_reflowed = summary.blocks_reflowed.saturating_add(
            u32::try_from(solved.body_blocks.iter().filter(|b| b.was_reflowed).count())
                .unwrap_or(0),
        );
        summary.collision_pairs = summary
            .collision_pairs
            .saturating_add(solved.body_collision_pairs);

        // Synchronize PageIr blocks in final solved reading order (headers -> body -> footers).
        let mut synchronized = Vec::with_capacity(
            solved.header_blocks.len() + solved.body_blocks.len() + solved.footer_blocks.len(),
        );
        for p in solved
            .header_blocks
            .iter()
            .chain(solved.body_blocks.iter())
            .chain(solved.footer_blocks.iter())
        {
            synchronized.push(p.block.clone());
        }
        for (ord, blk) in synchronized.iter_mut().enumerate() {
            blk.reading_order = u32::try_from(ord).unwrap_or(u32::MAX);
        }
        page.blocks = synchronized;
        solved_pages.push(solved);
    }

    summary.mean_horizontal_margin_pt = if solved_pages.is_empty() {
        config.default_margin_pt
    } else {
        (margin_accum / solved_pages.len() as f64) as f32
    };

    validate_document_ir(&out_doc, limits)?;

    Ok(SolvedDocumentLayout {
        document: out_doc,
        pages: solved_pages,
        summary,
    })
}

fn solve_single_page(
    page: &PageIr,
    page_typo: &[&ResolvedBlockTypography],
    config: &PageLayoutConfig,
) -> DocIntelResult<SolvedPageLayout> {
    let (eff_w, eff_h) = match page.rotation_deg {
        90 | 270 => (page.height_pt, page.width_pt),
        _ => (page.width_pt, page.height_pt),
    };

    let mut headers_raw: Vec<&BlockIr> = Vec::new();
    let mut footers_raw: Vec<&BlockIr> = Vec::new();
    let mut body_raw: Vec<&BlockIr> = Vec::new();

    for blk in &page.blocks {
        match blk.kind {
            BlockKind::HeaderFooter {
                is_header: true, ..
            } => headers_raw.push(blk),
            BlockKind::HeaderFooter {
                is_header: false, ..
            } => footers_raw.push(blk),
            _ => body_raw.push(blk),
        }
    }

    let geometry = compute_page_geometry(
        page.index,
        eff_w,
        eff_h,
        page.rotation_deg,
        &body_raw,
        config,
    );

    headers_raw.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    footers_raw.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    let mut header_blocks = Vec::with_capacity(headers_raw.len());
    for (idx, blk) in headers_raw.into_iter().enumerate() {
        let rect = bbox_to_rect_pt(&blk.bbox, eff_w, eff_h);
        header_blocks.push(SolvedBlockPlacement {
            source_reading_order: blk.reading_order,
            solved_reading_order: u32::try_from(idx).unwrap_or(0),
            zone_index: 0,
            column_index: 0,
            zone_column_count: 1,
            is_header_or_footer: true,
            rect_pt: rect,
            normalized_bbox: blk.bbox,
            wrapped_line_count: 1,
            space_before_pt: 0.0,
            was_reflowed: false,
            block: blk.clone(),
        });
    }

    // Partition body blocks into vertical zones, then horizontal column corridors inside each zone,
    // staying strictly clear of running headers above and running footers anchored at original bottom Y.
    let header_floor_pt = header_blocks
        .iter()
        .map(|h| h.rect_pt.bottom_pt() + config.min_block_vertical_gap_pt * 0.5)
        .reduce(f32::max);
    let anchored_footer_rects: Vec<BlockRectPt> = footers_raw
        .iter()
        .map(|f| anchor_footer_rect_pt(f, eff_w, eff_h))
        .collect();
    let footer_ceiling_pt = anchored_footer_rects
        .iter()
        .map(|r| r.top_pt - config.min_block_vertical_gap_pt * 0.5)
        .reduce(f32::min);
    let (zones, mut body_blocks) = partition_and_solve_body(
        &body_raw,
        page_typo,
        &geometry,
        header_floor_pt,
        footer_ceiling_pt,
        config,
    )?;

    let body_offset = u32::try_from(header_blocks.len()).unwrap_or(0);
    for (idx, p) in body_blocks.iter_mut().enumerate() {
        let ord = body_offset.saturating_add(u32::try_from(idx).unwrap_or(0));
        p.solved_reading_order = ord;
        p.block.reading_order = ord;
        p.block.bbox = p.normalized_bbox;
    }

    let footer_offset = body_offset.saturating_add(u32::try_from(body_blocks.len()).unwrap_or(0));
    let mut footer_blocks = Vec::with_capacity(footers_raw.len());
    for (idx, (blk, rect)) in footers_raw
        .into_iter()
        .zip(anchored_footer_rects)
        .enumerate()
    {
        let ord = footer_offset.saturating_add(u32::try_from(idx).unwrap_or(0));
        let mut updated = blk.clone();
        let norm_bbox = rect_pt_to_normalized_bbox(&rect, eff_w, eff_h)?;
        updated.reading_order = ord;
        updated.bbox = norm_bbox;
        footer_blocks.push(SolvedBlockPlacement {
            source_reading_order: blk.reading_order,
            solved_reading_order: ord,
            zone_index: u32::try_from(zones.len()).unwrap_or(0),
            column_index: 0,
            zone_column_count: 1,
            is_header_or_footer: true,
            rect_pt: rect,
            normalized_bbox: norm_bbox,
            wrapped_line_count: 1,
            space_before_pt: 0.0,
            was_reflowed: false,
            block: updated,
        });
    }

    let body_collision_pairs = count_rect_collisions(&body_blocks);

    Ok(SolvedPageLayout {
        geometry,
        zones,
        header_blocks,
        body_blocks,
        footer_blocks,
        body_collision_pairs,
    })
}

fn anchor_footer_rect_pt(blk: &BlockIr, eff_w: f32, eff_h: f32) -> BlockRectPt {
    let raw = bbox_to_rect_pt(&blk.bbox, eff_w, eff_h);
    let max_bottom_pt = (eff_h * 0.98).max(16.0);
    // Anchor at the footer's original bottom Y-coordinate (capped cleanly at `y1 <= 0.98`).
    let anchored_bottom_pt = raw.bottom_pt().min(max_bottom_pt);
    let page_scale = if eff_w.max(eff_h) > 1050.0 {
        (eff_h / 842.0).clamp(1.0, 5.0)
    } else {
        1.0
    };
    let min_footer_h = 12.0 * page_scale;
    let footer_h = raw
        .height_pt
        .max(min_footer_h)
        .min((anchored_bottom_pt - eff_h * 0.78).max(8.0));
    let top_pt = (anchored_bottom_pt - footer_h).max(eff_h * 0.78);
    BlockRectPt {
        x_pt: raw.x_pt,
        top_pt,
        width_pt: raw.width_pt,
        height_pt: (anchored_bottom_pt - top_pt).max(8.0),
    }
}

fn compute_page_geometry(
    page_index: PageIndex,
    width_pt: f32,
    height_pt: f32,
    rotation_deg: u16,
    body_blocks: &[&BlockIr],
    config: &PageLayoutConfig,
) -> PageGeometryPt {
    let page_scale = if width_pt.max(height_pt) > 1050.0 {
        (width_pt.min(height_pt) / 595.0).clamp(1.0, 5.0)
    } else {
        1.0
    };
    let eff_min_h = (config.min_margin_pt * page_scale).min((width_pt * 0.08).max(2.0));
    let eff_min_v = (config.min_margin_pt * page_scale).min((height_pt * 0.08).max(2.0));
    let eff_default_margin = config.default_margin_pt * page_scale;
    let max_h_margin = (width_pt * 0.25).max(eff_min_h);
    let max_v_margin = (height_pt * 0.25).max(eff_min_v);

    let (m_left, m_right, m_top, m_bottom) = if body_blocks.is_empty() {
        (
            eff_default_margin.min(max_h_margin),
            eff_default_margin.min(max_h_margin),
            eff_default_margin.min(max_v_margin),
            eff_default_margin.min(max_v_margin),
        )
    } else {
        let min_x0 = body_blocks
            .iter()
            .map(|b| b.bbox.x0)
            .reduce(f32::min)
            .unwrap_or(0.1);
        let max_x1 = body_blocks
            .iter()
            .map(|b| b.bbox.x1)
            .reduce(f32::max)
            .unwrap_or(0.9);
        let min_y0 = body_blocks
            .iter()
            .map(|b| b.bbox.y0)
            .reduce(f32::min)
            .unwrap_or(0.1);
        let max_y1 = body_blocks
            .iter()
            .map(|b| b.bbox.y1)
            .reduce(f32::max)
            .unwrap_or(0.9);

        (
            (min_x0 * width_pt).clamp(eff_min_h, max_h_margin),
            ((1.0 - max_x1) * width_pt).clamp(eff_min_h, max_h_margin),
            (min_y0 * height_pt).clamp(eff_min_v, max_v_margin),
            ((1.0 - max_y1) * height_pt).clamp(eff_min_v, max_v_margin),
        )
    };

    PageGeometryPt {
        page_index,
        width_pt,
        height_pt,
        rotation_deg,
        margin_top_pt: m_top,
        margin_bottom_pt: m_bottom,
        margin_left_pt: m_left,
        margin_right_pt: m_right,
        content_width_pt: (width_pt - m_left - m_right).max(1.0),
        content_height_pt: (height_pt - m_top - m_bottom).max(1.0),
    }
}

struct BodyItem<'a> {
    blk: &'a BlockIr,
    rect: BlockRectPt,
    line_height_pt: f32,
    measured_width_pt: f32,
}

fn partition_and_solve_body(
    body_raw: &[&BlockIr],
    page_typo: &[&ResolvedBlockTypography],
    geom: &PageGeometryPt,
    header_floor_pt: Option<f32>,
    footer_ceiling_pt: Option<f32>,
    config: &PageLayoutConfig,
) -> DocIntelResult<(Vec<SolvedLayoutZone>, Vec<SolvedBlockPlacement>)> {
    if body_raw.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let top_floor_pt = match (config.enforce_no_overlap, header_floor_pt) {
        (true, Some(hf)) => geom.margin_top_pt.max(hf),
        _ => geom.margin_top_pt,
    };
    let bottom_ceiling_pt = match (config.enforce_no_overlap, footer_ceiling_pt) {
        (true, Some(fc)) if fc > top_floor_pt + 24.0 => fc.min(geom.height_pt - 2.0),
        _ => geom.height_pt - 2.0,
    };

    let mut items: Vec<BodyItem> = body_raw
        .iter()
        .map(|&blk| {
            let rect = bbox_to_rect_pt(&blk.bbox, geom.width_pt, geom.height_pt);
            let typo = page_typo
                .iter()
                .find(|t| t.reading_order == blk.reading_order);
            let line_h = typo.map(|t| t.recommended_line_height_pt).unwrap_or(13.5);
            let meas_w = typo
                .map(|t| t.measured_text_width_pt)
                .unwrap_or(rect.width_pt);
            BodyItem {
                blk,
                rect,
                line_height_pt: line_h,
                measured_width_pt: meas_w,
            }
        })
        .collect();

    // Sort top-to-bottom by top_pt, tie-break by x_pt.
    items.sort_by(|a, b| {
        a.rect
            .top_pt
            .total_cmp(&b.rect.top_pt)
            .then_with(|| a.rect.x_pt.total_cmp(&b.rect.x_pt))
    });

    // Build vertical sweep bands of blocks that overlap horizontally as candidates for multi-column zones,
    // separating spanning elements that bridge wide horizontal corridors.
    let raw_bands = group_into_vertical_zones(&items, geom, config);

    let mut solved_zones = Vec::with_capacity(raw_bands.len());
    let mut solved_placements = Vec::with_capacity(items.len());
    let mut prev_zone_bottom_pt = top_floor_pt;

    for (z_idx, zone_indices) in raw_bands.into_iter().enumerate() {
        let mut tracks = assign_column_tracks(&items, &zone_indices, geom, config);
        if config.rtl_column_order {
            tracks.reverse();
        }

        let col_cnt = tracks.len().max(1);
        let mut zone_bottom_pt = prev_zone_bottom_pt;
        let zone_top_pt = zone_indices
            .iter()
            .map(|&i| items[i].rect.top_pt)
            .reduce(f32::min)
            .unwrap_or(prev_zone_bottom_pt)
            .max(if z_idx == 0 {
                top_floor_pt
            } else {
                prev_zone_bottom_pt + config.min_block_vertical_gap_pt
            });

        let mut track_meta = Vec::with_capacity(tracks.len());
        let track_lefts: Vec<f32> = tracks
            .iter()
            .map(|t| {
                t.iter()
                    .map(|&i| items[i].rect.x_pt)
                    .reduce(f32::min)
                    .unwrap_or(geom.margin_left_pt)
            })
            .collect();
        for (c_idx, mut track_items) in tracks.into_iter().enumerate() {
            track_items.sort_by(|&a, &b| items[a].rect.top_pt.total_cmp(&items[b].rect.top_pt));
            let track_x = track_lefts[c_idx];
            let track_r = track_items
                .iter()
                .map(|&i| items[i].rect.right_pt())
                .reduce(f32::max)
                .unwrap_or(geom.width_pt - geom.margin_right_pt);
            let next_track_limit = track_lefts
                .get(c_idx + 1)
                .map(|&nx| (nx - config.min_column_gutter_pt * 0.85).max(track_r))
                .unwrap_or_else(|| geom.width_pt - geom.margin_right_pt.min(config.min_margin_pt));
            track_meta.push((track_x, (track_r - track_x).max(1.0)));

            let mut cursor_y = if z_idx == 0 {
                top_floor_pt
            } else {
                prev_zone_bottom_pt
            };

            let track_list_x_pt = {
                let mut xs: Vec<f32> = track_items
                    .iter()
                    .filter(|&&i| matches!(items[i].blk.kind, BlockKind::ListItem { .. }))
                    .map(|&i| items[i].rect.x_pt)
                    .collect();
                if xs.len() >= 2 {
                    xs.sort_by(f32::total_cmp);
                    Some(xs[(xs.len() - 1) / 2])
                } else {
                    None
                }
            };

            for (pos_in_col, item_idx) in track_items.into_iter().enumerate() {
                let it = &items[item_idx];
                let orig_rect = it.rect;
                let gap_required = if pos_in_col == 0 && z_idx == 0 {
                    0.0
                } else {
                    config.min_block_vertical_gap_pt
                };

                let mut placed_top = orig_rect.top_pt;
                let mut was_reflowed = false;
                let space_before_pt;

                if pos_in_col == 0 && z_idx == 0 {
                    if placed_top < top_floor_pt {
                        placed_top = top_floor_pt;
                        was_reflowed = true;
                    }
                    space_before_pt = (placed_top - top_floor_pt).max(0.0);
                } else if config.enforce_no_overlap && placed_top < cursor_y + gap_required {
                    placed_top = cursor_y + gap_required;
                    was_reflowed = true;
                    space_before_pt = gap_required;
                } else {
                    space_before_pt = (placed_top - cursor_y).max(0.0);
                }

                // Expand single-column flush-left Headings and centered Figure/Table captions
                // cleanly while keeping every block strictly inside its column corridor and page margins.
                let col_right_limit_w = if col_cnt == 1 {
                    (geom.width_pt - geom.margin_right_pt - orig_rect.x_pt).max(orig_rect.width_pt)
                } else {
                    (next_track_limit - orig_rect.x_pt).max(orig_rect.width_pt)
                };
                let max_page_w = ((geom.width_pt - 2.0) - orig_rect.x_pt)
                    .max(orig_rect.width_pt.min(geom.width_pt - 2.0));
                let is_caption_blk = matches!(it.blk.kind, BlockKind::Paragraph { .. })
                    && crate::is_caption_text(&extract_block_plain_text(&it.blk.kind));
                let (placed_x, placed_w) = if col_cnt == 1 && is_caption_blk {
                    (geom.margin_left_pt, geom.content_width_pt.max(20.0))
                } else if col_cnt == 1
                    && orig_rect.x_pt < geom.width_pt * 0.45
                    && matches!(it.blk.kind, BlockKind::Heading { .. })
                {
                    (orig_rect.x_pt, col_right_limit_w.min(max_page_w).max(20.0))
                } else if matches!(it.blk.kind, BlockKind::ListItem { .. }) {
                    // Align sibling bullets onto a clean shared list column while keeping nested indents distinct.
                    let aligned_x = match track_list_x_pt {
                        Some(lx) if (orig_rect.x_pt - lx).abs() <= 24.0 => lx,
                        _ => orig_rect.x_pt,
                    };
                    if (aligned_x - orig_rect.x_pt).abs() > 0.5 {
                        was_reflowed = true;
                    }
                    let list_right_limit = if col_cnt == 1 {
                        (geom.width_pt - geom.margin_right_pt - aligned_x).max(20.0)
                    } else {
                        (next_track_limit - aligned_x).max(20.0)
                    };
                    let list_max_page_w = ((geom.width_pt - 2.0) - aligned_x).max(20.0);
                    let w = (orig_rect.width_pt + 14.0)
                        .min(list_right_limit)
                        .min(list_max_page_w)
                        .max(20.0);
                    (aligned_x, w)
                } else if matches!(it.blk.kind, BlockKind::Paragraph { .. }) {
                    (
                        orig_rect.x_pt,
                        (orig_rect.width_pt * 1.06)
                            .min(col_right_limit_w)
                            .min(max_page_w)
                            .max(orig_rect.width_pt.min(max_page_w))
                            .max(2.0),
                    )
                } else {
                    (orig_rect.x_pt, orig_rect.width_pt.min(max_page_w).max(2.0))
                };
                let required_wrap_lines = match &it.blk.kind {
                    BlockKind::Heading { .. }
                    | BlockKind::Paragraph { .. }
                    | BlockKind::ListItem { .. } => {
                        let txt = crate::extract_block_ir_plain_text(it.blk);
                        let trimmed = txt.trim();
                        if trimmed.is_empty() {
                            0.0
                        } else {
                            let effective_w = if matches!(it.blk.kind, BlockKind::ListItem { .. }) {
                                let hang_pt = 14.0f32.min((placed_w * 0.25).max(8.0));
                                (placed_w - hang_pt).max(20.0)
                            } else {
                                placed_w
                            };
                            if !it.blk.lines.is_empty() {
                                let n_src = it.blk.lines.len() as f32;
                                let fits_with_tz = if it.blk.lines.len() == 1 {
                                    it.measured_width_pt * 0.92 <= effective_w + 2.0
                                } else {
                                    it.measured_width_pt * 0.92 <= effective_w * n_src * 0.96
                                };
                                if fits_with_tz {
                                    n_src * it.line_height_pt.max(8.0)
                                } else {
                                    let lines_w = estimate_greedy_wrap_line_count(
                                        trimmed,
                                        it.measured_width_pt * 1.06,
                                        effective_w,
                                    );
                                    (lines_w as f32) * it.line_height_pt.max(8.0)
                                }
                            } else {
                                let lines_w = estimate_greedy_wrap_line_count(
                                    trimmed,
                                    it.measured_width_pt * 1.06,
                                    effective_w,
                                );
                                (lines_w as f32) * it.line_height_pt.max(8.0)
                            }
                        }
                    }
                    BlockKind::Table { rows, .. } => (*rows).max(1) as f32 * 16.0,
                    _ => 0.0,
                };
                let max_bottom = bottom_ceiling_pt.max(placed_top + 2.0);
                let desired_h = orig_rect.height_pt.max(required_wrap_lines);
                let placed_h = desired_h.min((max_bottom - placed_top).max(2.0)).max(2.0);

                let final_rect = BlockRectPt {
                    x_pt: placed_x,
                    top_pt: placed_top,
                    width_pt: placed_w,
                    height_pt: placed_h,
                };
                cursor_y = final_rect.bottom_pt();
                zone_bottom_pt = zone_bottom_pt.max(cursor_y);

                let wrapped_line_count = estimate_wrapped_lines(
                    &extract_block_plain_text(&it.blk.kind),
                    it.measured_width_pt,
                    final_rect.width_pt,
                    &it.blk.kind,
                    it.line_height_pt,
                    final_rect.height_pt,
                );

                let norm_bbox =
                    rect_pt_to_normalized_bbox(&final_rect, geom.width_pt, geom.height_pt)?;
                solved_placements.push(SolvedBlockPlacement {
                    source_reading_order: it.blk.reading_order,
                    solved_reading_order: 0,
                    zone_index: u32::try_from(z_idx).unwrap_or(0),
                    column_index: u32::try_from(c_idx).unwrap_or(0),
                    zone_column_count: u32::try_from(col_cnt).unwrap_or(1),
                    is_header_or_footer: false,
                    rect_pt: final_rect,
                    normalized_bbox: norm_bbox,
                    wrapped_line_count,
                    space_before_pt,
                    was_reflowed,
                    block: it.blk.clone(),
                });
            }
        }

        solved_zones.push(SolvedLayoutZone {
            zone_index: u32::try_from(z_idx).unwrap_or(0),
            column_count: u32::try_from(col_cnt).unwrap_or(1),
            column_tracks_pt: track_meta,
            y_band_pt: (zone_top_pt, zone_bottom_pt.max(zone_top_pt)),
        });
        prev_zone_bottom_pt = zone_bottom_pt;
    }

    if config.enforce_no_overlap && solved_placements.len() > 1 {
        resolve_residual_body_collisions(&mut solved_placements, geom, bottom_ceiling_pt, config)?;
    }

    Ok((solved_zones, solved_placements))
}

fn resolve_residual_body_collisions(
    placements: &mut [SolvedBlockPlacement],
    geom: &PageGeometryPt,
    bottom_ceiling_pt: f32,
    config: &PageLayoutConfig,
) -> DocIntelResult<()> {
    let mut order: Vec<usize> = (0..placements.len()).collect();
    order.sort_by(|&a, &b| {
        placements[a]
            .zone_index
            .cmp(&placements[b].zone_index)
            .then_with(|| {
                placements[a]
                    .rect_pt
                    .top_pt
                    .total_cmp(&placements[b].rect_pt.top_pt)
            })
            .then_with(|| {
                placements[a]
                    .rect_pt
                    .x_pt
                    .total_cmp(&placements[b].rect_pt.x_pt)
            })
    });

    for pos in 1..order.len() {
        let j = order[pos];
        let mut required_top = placements[j].rect_pt.top_pt;
        for &i in &order[..pos] {
            let a = placements[i].rect_pt;
            let b = placements[j].rect_pt;
            let h_overlap = (a.right_pt().min(b.right_pt()) - a.x_pt.max(b.x_pt)).max(0.0);
            if h_overlap > 1.0 && a.bottom_pt() > required_top - 0.5 {
                required_top = required_top.max(a.bottom_pt() + config.min_block_vertical_gap_pt);
            }
        }
        if required_top > placements[j].rect_pt.top_pt {
            let max_bottom = bottom_ceiling_pt.max(required_top + 2.0);
            let new_h = placements[j]
                .rect_pt
                .height_pt
                .min((max_bottom - required_top).max(2.0))
                .max(2.0);
            placements[j].rect_pt.top_pt = required_top;
            placements[j].rect_pt.height_pt = new_h;
            placements[j].was_reflowed = true;
            placements[j].normalized_bbox =
                rect_pt_to_normalized_bbox(&placements[j].rect_pt, geom.width_pt, geom.height_pt)?;
        }
    }
    Ok(())
}

fn group_into_vertical_zones(
    items: &[BodyItem],
    geom: &PageGeometryPt,
    config: &PageLayoutConfig,
) -> Vec<Vec<usize>> {
    // Spanning blocks cover > 62% of body content width OR have no disjoint horizontal neighbors on their Y-band.
    let mut zones: Vec<Vec<usize>> = Vec::new();
    let span_thresh_pt = geom.content_width_pt * 0.62;

    let mut cur_zone: Vec<usize> = Vec::new();
    let mut cur_max_bottom = 0.0f32;
    let mut cur_is_spanning = false;

    for (idx, it) in items.iter().enumerate() {
        let is_wide_banner =
            it.rect.width_pt >= span_thresh_pt || matches!(it.blk.kind, BlockKind::Table { .. });

        if cur_zone.is_empty() {
            cur_zone.push(idx);
            cur_max_bottom = it.rect.bottom_pt();
            cur_is_spanning = is_wide_banner;
            continue;
        }

        // Start a new zone when:
        // - previous zone was a wide spanning block (`Heading`/`Table`) AND vertical transition occurs below it, OR
        // - current block is a wide spanning block starting below current zone (or bridging columns), OR
        // - vertical Y-band overlaps?Wait: blocks strictly vertically overlap current multi-col zone -> join!
        let overlaps_vertically =
            it.rect.top_pt < cur_max_bottom - config.min_block_vertical_gap_pt * 0.5;
        let same_side_by_side_zone = !cur_is_spanning && !is_wide_banner && overlaps_vertically;
        let continues_column_cluster = if !cur_is_spanning && !is_wide_banner {
            // Keep multi-column partners grouped only while they remain inside/near the active Y band
            // so subsequent single-column headings or paragraphs below the columns start a clean zone.
            it.rect.top_pt <= cur_max_bottom + config.min_block_vertical_gap_pt * 3.0
                && (zone_has_column_partner(items, &cur_zone, it, config.min_column_gutter_pt)
                    || overlaps_vertically)
        } else {
            false
        };

        if same_side_by_side_zone || continues_column_cluster {
            cur_zone.push(idx);
            cur_max_bottom = cur_max_bottom.max(it.rect.bottom_pt());
        } else {
            zones.push(cur_zone);
            cur_zone = vec![idx];
            cur_max_bottom = it.rect.bottom_pt();
            cur_is_spanning = is_wide_banner;
        }
    }

    if !cur_zone.is_empty() {
        zones.push(cur_zone);
    }

    zones
}

fn zone_has_column_partner(
    items: &[BodyItem],
    cur_zone: &[usize],
    candidate: &BodyItem,
    min_gutter_pt: f32,
) -> bool {
    if cur_zone.len() < 2 {
        return false;
    }
    // Check whether cur_zone already has at least 2 disjoint horizontal X tracks AND candidate aligns with one without spanning across both!
    let mut aligned_to_one = false;
    let mut disjoint_from_another = false;

    for &idx in cur_zone {
        let other = &items[idx].rect;
        let h_overlap = (other.right_pt().min(candidate.rect.right_pt())
            - other.x_pt.max(candidate.rect.x_pt))
        .max(0.0);
        let min_w = other.width_pt.min(candidate.rect.width_pt).max(1.0);
        if h_overlap / min_w >= 0.45 {
            aligned_to_one = true;
        } else {
            let h_gap = (other.x_pt.max(candidate.rect.x_pt)
                - other.right_pt().min(candidate.rect.right_pt()))
            .max(0.0);
            if h_gap >= min_gutter_pt * 0.75 {
                disjoint_from_another = true;
            }
        }
    }
    aligned_to_one && disjoint_from_another
}

fn assign_column_tracks(
    items: &[BodyItem],
    zone_indices: &[usize],
    _geom: &PageGeometryPt,
    config: &PageLayoutConfig,
) -> Vec<Vec<usize>> {
    if zone_indices.len() <= 1 {
        return vec![zone_indices.to_vec()];
    }

    // Sort zone items left-to-right to cluster disjoint X intervals separated by `min_column_gutter_pt`.
    let mut sorted = zone_indices.to_vec();
    sorted.sort_by(|&a, &b| items[a].rect.x_pt.total_cmp(&items[b].rect.x_pt));

    struct Cluster {
        x_min: f32,
        x_max: f32,
        indices: Vec<usize>,
    }

    let mut clusters: Vec<Cluster> = Vec::new();
    for idx in sorted {
        let r = items[idx].rect;
        let mut matched: Option<usize> = None;
        for (c_idx, cl) in clusters.iter().enumerate() {
            // Same column if rectangles overlap horizontally OR horizontal gap < min_column_gutter_pt.
            let h_gap = r.x_pt - cl.x_max;
            if h_gap < config.min_column_gutter_pt {
                matched = Some(c_idx);
                break;
            }
        }
        if let Some(c_idx) = matched {
            clusters[c_idx].x_min = clusters[c_idx].x_min.min(r.x_pt);
            clusters[c_idx].x_max = clusters[c_idx].x_max.max(r.right_pt());
            clusters[c_idx].indices.push(idx);
        } else if clusters.len() < config.max_columns_per_zone {
            clusters.push(Cluster {
                x_min: r.x_pt,
                x_max: r.right_pt(),
                indices: vec![idx],
            });
        } else if let Some(last) = clusters.last_mut() {
            last.x_min = last.x_min.min(r.x_pt);
            last.x_max = last.x_max.max(r.right_pt());
            last.indices.push(idx);
        }
    }

    clusters.into_iter().map(|c| c.indices).collect()
}

fn estimate_greedy_wrap_line_count(text: &str, measured_width_pt: f32, max_width_pt: f32) -> u32 {
    let char_cnt = text.chars().count().max(1) as f32;
    let avg_char_pt = (measured_width_pt / char_cnt).max(1.0);
    let space_pt = avg_char_pt * 0.7;
    let limit = max_width_pt.max(12.0);
    let mut lines = 1u32;
    let mut cur_w = 0.0f32;
    for word in text.split_whitespace() {
        let ww = (word.chars().count() as f32) * avg_char_pt * 1.06;
        if cur_w > 0.0 && cur_w + space_pt + ww > limit {
            lines = lines.saturating_add(1);
            cur_w = ww;
        } else {
            if cur_w > 0.0 {
                cur_w += space_pt;
            }
            cur_w += ww;
        }
    }
    lines
}

fn estimate_wrapped_lines(
    plain_text: &str,
    measured_width_pt: f32,
    box_width_pt: f32,
    kind: &BlockKind,
    line_height_pt: f32,
    box_height_pt: f32,
) -> u32 {
    if matches!(kind, BlockKind::Figure { .. } | BlockKind::Formula { .. }) {
        return 1;
    }
    if let BlockKind::Table { rows, .. } = kind {
        return (*rows).max(1);
    }
    if plain_text.trim().is_empty() {
        return 1;
    }
    let from_width = (measured_width_pt / box_width_pt.max(12.0)).ceil() as u32;
    let from_height = (box_height_pt / line_height_pt.max(8.0)).round() as u32;
    from_width.max(from_height).max(1)
}

fn count_rect_collisions(blocks: &[SolvedBlockPlacement]) -> u32 {
    let mut hits = 0u32;
    for i in 0..blocks.len() {
        for j in (i + 1)..blocks.len() {
            if blocks[i].rect_pt.intersection_area(&blocks[j].rect_pt) > 1.0 {
                hits = hits.saturating_add(1);
            }
        }
    }
    hits
}

fn bbox_to_rect_pt(bbox: &NormalizedBBox, page_w: f32, page_h: f32) -> BlockRectPt {
    BlockRectPt {
        x_pt: bbox.x0 * page_w,
        top_pt: bbox.y0 * page_h,
        width_pt: bbox.width() * page_w,
        height_pt: bbox.height() * page_h,
    }
}

fn rect_pt_to_normalized_bbox(
    rect: &BlockRectPt,
    page_w: f32,
    page_h: f32,
) -> DocIntelResult<NormalizedBBox> {
    let w = page_w.max(1.0);
    let h = page_h.max(1.0);
    let x0 = (rect.x_pt / w).clamp(0.0, 0.999);
    let y0 = (rect.top_pt / h).clamp(0.0, 0.999);
    let x1 = (rect.right_pt() / w).clamp(x0 + 1e-4, 1.0);
    let y1 = (rect.bottom_pt() / h).clamp(y0 + 1e-4, 1.0);
    NormalizedBBox::new(x0, y0, x1, y1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::typography::{estimate_document_typography, OflFallbackCatalog};
    use docintel_types::ir::{DocumentMetadata, TableCell, TextSpan, CURRENT_IR_SCHEMA_VERSION};
    use docintel_types::{Confidence, DocumentId, Provenance};

    fn span_blk(
        ord: u32,
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        kind_tag: &str,
    ) -> DocIntelResult<BlockIr> {
        let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
        let conf = Confidence::new(0.95)?;
        let span = TextSpan {
            text: text.to_string(),
            bbox,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let kind = match kind_tag {
            "h1" => BlockKind::Heading {
                level: 1,
                spans: vec![span],
            },
            "header" => BlockKind::HeaderFooter {
                is_header: true,
                spans: vec![span],
            },
            "footer" => BlockKind::HeaderFooter {
                is_header: false,
                spans: vec![span],
            },
            _ => BlockKind::Paragraph { spans: vec![span] },
        };
        Ok(BlockIr {
            reading_order: ord,
            bbox,
            confidence: conf,
            provenance: Provenance::InferredLayout,
            kind,
            lines: Vec::new(),
        })
    }

    #[test]
    fn solves_multicolumn_zones_resolves_overlaps_and_orders_reading_flow() -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;

        // Intentionally feed body blocks out of column reading order AND with a vertical collision
        // between LeftTop (`y: 0.16..0.28`) and LeftBot (`y: 0.27..0.38`) on an A4 page (595 x 842 pt).
        let tbl_box = NormalizedBBox::new(0.10, 0.45, 0.90, 0.65)?;
        let raw_blocks = vec![
            span_blk(0, "Running Spec Header", 0.10, 0.02, 0.45, 0.04, "header")?,
            span_blk(1, "Document Banner Title", 0.10, 0.08, 0.88, 0.12, "h1")?,
            span_blk(2, "Right Top Column", 0.54, 0.16, 0.90, 0.28, "para")?,
            span_blk(3, "Left Top Column", 0.10, 0.16, 0.46, 0.28, "para")?,
            // Overlaps Left Top (`0.27 < 0.28`) -> overlap solver shifts downward!
            span_blk(4, "Left Bottom Column", 0.10, 0.27, 0.46, 0.38, "para")?,
            span_blk(5, "Right Bottom Column", 0.54, 0.30, 0.90, 0.41, "para")?,
            BlockIr {
                reading_order: 6,
                bbox: tbl_box,
                confidence: Confidence::new(0.94)?,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Table {
                    rows: 1,
                    cols: 2,
                    has_explicit_borders: false,
                    header_fill_rgb: None,
                    row_y: Vec::new(),
                    col_x: Vec::new(),
                    cells: vec![TableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        spans: vec![TextSpan {
                            text: "Summary Cell".to_string(),
                            bbox: NormalizedBBox::new(0.12, 0.47, 0.40, 0.55)?,
                            confidence: Confidence::new(0.94)?,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    }],
                },
                lines: Vec::new(),
            },
            span_blk(7, "Page 1", 0.45, 0.95, 0.55, 0.97, "footer")?,
        ];

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-551-multicol".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: raw_blocks,
            }],
        };

        let typo = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        validate_document_ir(&solved.document, &limits)?;

        assert_eq!(solved.summary.page_count, 1);
        assert_eq!(solved.summary.max_columns_detected, 2);
        assert_eq!(solved.summary.multi_column_zones, 1);
        assert_eq!(solved.summary.collision_pairs, 0);
        assert!(solved.summary.blocks_reflowed >= 1);

        let page = &solved.pages[0];
        assert_eq!(page.header_blocks.len(), 1);
        assert_eq!(page.footer_blocks.len(), 1);
        assert_eq!(page.body_blocks.len(), 6);
        assert_eq!(page.body_collision_pairs, 0);

        let texts: Vec<String> = page
            .body_blocks
            .iter()
            .map(|b| extract_block_plain_text(&b.block.kind))
            .collect();
        assert_eq!(
            texts,
            vec![
                "Document Banner Title",
                "Left Top Column",
                "Left Bottom Column",
                "Right Top Column",
                "Right Bottom Column",
                "Summary Cell",
            ]
        );

        // Confirm Left Bottom was reflowed strictly below Left Top + vertical gap.
        let left_top = &page.body_blocks[1];
        let left_bot = &page.body_blocks[2];
        assert!(left_bot.was_reflowed);
        assert!(left_bot.rect_pt.top_pt >= left_top.rect_pt.bottom_pt() + 3.9);
        Ok(())
    }

    #[test]
    fn rotates_90deg_canvas_computes_margins_twips_emus_and_bottom_up_pdf_rects(
    ) -> DocIntelResult<()> {
        assert_eq!(pt_to_twips(72.0), 1440);
        assert_eq!(pt_to_emu(72.0), 914_400);

        let rect = BlockRectPt {
            x_pt: 72.0,
            top_pt: 100.0,
            width_pt: 200.0,
            height_pt: 50.0,
        };
        assert_eq!(rect.to_pdf_bottom_up(792.0), [72.0, 642.0, 272.0, 692.0]);

        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let cfg = PageLayoutConfig {
            rtl_column_order: true,
            ..PageLayoutConfig::default()
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-551-rtl-rot".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 90,
                blocks: vec![
                    span_blk(0, "Left Col RTL", 0.10, 0.20, 0.45, 0.35, "para")?,
                    span_blk(1, "Right Col RTL", 0.55, 0.20, 0.90, 0.35, "para")?,
                ],
            }],
        };

        let solved = solve_document_layout(&doc, None, &cfg, &limits, &cancel)?;
        let geom = solved.pages[0].geometry;
        // 90 deg rotation swaps page canvas to 842w x 595h pt.
        assert!((geom.width_pt - 842.0).abs() < 1e-3);
        assert!((geom.height_pt - 595.0).abs() < 1e-3);
        assert!(geom.content_width_pt > 600.0);
        // RTL column order traverses Right Col before Left Col.
        assert_eq!(
            extract_block_plain_text(&solved.pages[0].body_blocks[0].block.kind),
            "Right Col RTL"
        );
        assert_eq!(
            extract_block_plain_text(&solved.pages[0].body_blocks[1].block.kind),
            "Left Col RTL"
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_config_bounds_and_respects_cancellation() -> DocIntelResult<()> {
        let bad = PageLayoutConfig {
            max_columns_per_zone: 0,
            ..PageLayoutConfig::default()
        };
        assert!(bad.validate().is_err());

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-551-empty".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 612.0,
                height_pt: 792.0,
                rotation_deg: 0,
                blocks: Vec::new(),
            }],
        };

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(solve_document_layout(
            &doc,
            None,
            &PageLayoutConfig::default(),
            &ResourceLimits::default(),
            &cancelled,
        )
        .is_err());

        let active = CancelToken::new();
        let empty_solved = solve_document_layout(
            &doc,
            None,
            &PageLayoutConfig::default(),
            &ResourceLimits::default(),
            &active,
        )?;
        assert!((empty_solved.pages[0].geometry.margin_left_pt - 54.0).abs() < 1e-3);
        assert_eq!(empty_solved.summary.collision_pairs, 0);
        Ok(())
    }

    #[test]
    fn resolves_header_footer_intercolumn_collisions_and_narrow_heading_below_columns(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;

        // Header extends down to y=0.09; first LeftCol paragraph starts inside header at y=0.08!
        // RightCol reaches y=0.45, while LeftCol stops at y=0.28. Then a narrow heading aligned
        // with LeftCol ("Section 2 Notes") sits cleanly below both columns at y=0.52.
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-312-page-layout".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    span_blk(0, "Tall Document Header", 0.10, 0.02, 0.90, 0.09, "header")?,
                    span_blk(1, "Left Column Lead", 0.08, 0.08, 0.48, 0.28, "para")?,
                    span_blk(2, "Right Column Tall", 0.46, 0.14, 0.92, 0.45, "para")?,
                    span_blk(3, "Section 2 Notes", 0.08, 0.52, 0.42, 0.56, "h1")?,
                    span_blk(4, "Section 2 Body Text", 0.08, 0.58, 0.90, 0.72, "para")?,
                    span_blk(5, "Page Footer", 0.40, 0.94, 0.60, 0.97, "footer")?,
                ],
            }],
        };

        let typo = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let p = &solved.pages[0];
        assert_eq!(p.body_collision_pairs, 0);
        // Header clearance pushed body[0] below header bottom (0.09 * 842 = 75.78 pt).
        assert!(p.body_blocks[0].rect_pt.top_pt >= p.header_blocks[0].rect_pt.bottom_pt());

        // "Section 2 Notes" must come AFTER both multi-column blocks ("Right Column Tall")!
        let ordered_texts: Vec<String> = p
            .body_blocks
            .iter()
            .map(|b| extract_block_plain_text(&b.block.kind))
            .collect();
        assert_eq!(
            ordered_texts,
            vec![
                "Left Column Lead",
                "Right Column Tall",
                "Section 2 Notes",
                "Section 2 Body Text",
            ]
        );
        // Verify centered footer alignment inferred accurately ("Page Footer" x=0.40..0.60).
        assert_eq!(
            infer_block_alignment(&p.footer_blocks[0], &p.geometry),
            TextAlignment::Center
        );
        assert_eq!(
            infer_block_alignment(&p.body_blocks[2], &p.geometry),
            TextAlignment::Left
        );
        Ok(())
    }

    #[test]
    fn high_pt_camera_scan_layout_preserves_margins_alignment_and_zero_collisions_13_1_1(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = docintel_types::Confidence::new(0.95)?;

        // Multi-line left-aligned OCR block on a 1500x2000pt high-pt camera scan.
        let b_multi = NormalizedBBox::new(0.10, 0.14, 0.72, 0.24)?;
        let l1_b = NormalizedBBox::new(0.10, 0.14, 0.72, 0.165)?;
        let l2_b = NormalizedBBox::new(0.10, 0.18, 0.68, 0.205)?;
        let s1 = TextSpan {
            text: "First left-aligned camera scan line with tight edge".to_string(),
            bbox: l1_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let s2 = TextSpan {
            text: "Second line sharing exact left margin edge".to_string(),
            bbox: l2_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let multi_blk = BlockIr {
            reading_order: 0,
            bbox: b_multi,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![s1.clone(), s2.clone()],
            },
            lines: vec![
                docintel_types::ir::TextLine::new(l1_b, 0, conf, vec![s1]),
                docintel_types::ir::TextLine::new(l2_b, 1, conf, vec![s2]),
            ],
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("camera-13-1-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 1500.0,
                height_pt: 2000.0,
                rotation_deg: 0,
                blocks: vec![multi_blk],
            }],
        };

        let typo = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let p = &solved.pages[0];
        assert_eq!(p.body_collision_pairs, 0);
        assert!(p.geometry.margin_left_pt >= 100.0);
        assert!(p.body_blocks[0].rect_pt.right_pt() <= p.geometry.width_pt - 2.0);
        assert_eq!(
            infer_block_alignment(&p.body_blocks[0], &p.geometry),
            TextAlignment::Left
        );
        Ok(())
    }
}

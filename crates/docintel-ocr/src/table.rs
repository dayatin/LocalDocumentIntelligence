//! Table detection, grid/cell structure recovery, and RFC-4180 CSV / JSON extraction (`REQ-OCR-005`).
//!
//! Supports both:
//! 1. **Ruled / bordered tables:** Morphological horizontal & vertical ruling-line detection on
//!    pixel luminance maps (`detect_ruled_table_grids`), including merged-cell (`row_span`/`col_span`)
//!    inference from absent internal dividers.
//! 2. **Borderless / whitespace-aligned tables:** Multi-column tabular row alignment detection across
//!    OCR lines and spaced intra-line word clusters (`extract_tables_from_page`).

use std::collections::BTreeSet;

use docintel_image::ImageBuffer;
use docintel_types::ir::{BlockIr, BlockKind, TableCell as IrTableCell, TextSpan};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, Provenance,
};
use serde::{Deserialize, Serialize};

use crate::types::{OcrBlockKind, OcrLine, OcrWord};

/// Configuration controlling ruled-line table detection and borderless column clustering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TableConfig {
    /// Minimum normalized width fraction for a horizontal table border (`default 0.12`).
    pub min_hline_width_frac: f32,
    /// Minimum normalized height fraction for a vertical table border (`default 0.08`).
    pub min_vline_height_frac: f32,
    /// Maximum ruling-line stroke thickness in pixels when merging adjacent dark rows/cols (`default 6`).
    pub max_rule_thickness_px: u32,
    /// Dark ink contrast offset below paper luminance (`0..=255`, default `45`).
    pub dark_luma_margin: u8,
    /// Minimum normalized inter-cell horizontal whitespace gap for borderless tables (`default 0.03`).
    pub min_cell_gap_frac: f32,
    /// Minimum consecutive aligned rows required for borderless table detection (`default 2`).
    pub min_borderless_rows: usize,
    /// Minimum column count required when detecting borderless tables across separate `OcrLine`s (`default 3`).
    pub min_borderless_cols_separate_lines: usize,
    /// Maximum tables extracted per page (`default 64`).
    pub max_tables_per_page: usize,
}

impl Default for TableConfig {
    fn default() -> Self {
        Self {
            min_hline_width_frac: 0.12,
            min_vline_height_frac: 0.08,
            max_rule_thickness_px: 6,
            dark_luma_margin: 45,
            min_cell_gap_frac: 0.06,
            min_borderless_rows: 2,
            min_borderless_cols_separate_lines: 3,
            max_tables_per_page: 64,
        }
    }
}

impl TableConfig {
    /// Validates table detection configuration bounds.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.min_hline_width_frac.is_finite()
            || !(0.02..=0.95).contains(&self.min_hline_width_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_TABLE_HLINE_FRAC",
                "min_hline_width_frac must be within 0.02..=0.95",
            ));
        }
        if !self.min_vline_height_frac.is_finite()
            || !(0.02..=0.95).contains(&self.min_vline_height_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_TABLE_VLINE_FRAC",
                "min_vline_height_frac must be within 0.02..=0.95",
            ));
        }
        if self.max_rule_thickness_px == 0 || self.max_rule_thickness_px > 24 {
            return Err(DocIntelError::invalid_input(
                "INVALID_TABLE_RULE_THICKNESS",
                "max_rule_thickness_px must be within 1..=24",
            ));
        }
        if !self.min_cell_gap_frac.is_finite() || !(0.005..=0.40).contains(&self.min_cell_gap_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_TABLE_CELL_GAP",
                "min_cell_gap_frac must be within 0.005..=0.40",
            ));
        }
        if self.min_borderless_rows < 2 || self.min_borderless_cols_separate_lines < 2 {
            return Err(DocIntelError::invalid_input(
                "INVALID_TABLE_MINS",
                "min_borderless_rows and min_borderless_cols_separate_lines must be >= 2",
            ));
        }
        if self.max_tables_per_page == 0 || self.max_tables_per_page > 512 {
            return Err(DocIntelError::invalid_input(
                "INVALID_MAX_TABLES",
                "max_tables_per_page must be within 1..=512",
            ));
        }
        Ok(())
    }
}

/// Detected geometric ruling-line grid returned by [`detect_ruled_table_grids`].
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedTableGrid {
    /// Outer normalized table bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Ordered normalized Y coordinates of horizontal grid boundaries (`rows + 1`).
    pub row_edges: Vec<f32>,
    /// Ordered normalized X coordinates of vertical grid boundaries (`cols + 1`).
    pub col_edges: Vec<f32>,
    /// Presence matrix `[rows][cols - 1]` indicating internal vertical ruling segments between col `c` and `c + 1`.
    pub internal_v_dividers: Vec<Vec<bool>>,
    /// Presence matrix `[rows - 1][cols]` indicating internal horizontal ruling segments between row `r` and `r + 1`.
    pub internal_h_dividers: Vec<Vec<bool>>,
    /// Ruling line stroke bands `(y0, y1, x0, x1)` in pixel coordinates for optional det-mask cleanup.
    pub h_rule_rects_px: Vec<(u32, u32, u32, u32)>,
    /// Vertical ruling line stroke bands `(x0, x1, y0, y1)` in pixel coordinates for optional det-mask cleanup.
    pub v_rule_rects_px: Vec<(u32, u32, u32, u32)>,
    /// Optional sampled median RGB background color of header row `0` (`24.1.1`).
    pub header_fill_rgb: Option<[u8; 3]>,
    /// Source raster dimensions `(width_px, height_px)` used for exact `2 px` ruling-line tolerance (`24.1.2`).
    pub image_size_px: (u32, u32),
}

/// Single extracted table cell containing ordered words and calibrated confidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedTableCell {
    /// Zero-based grid row index.
    pub row: u32,
    /// Zero-based grid column index.
    pub col: u32,
    /// Vertical span count (`>= 1`).
    pub row_span: u32,
    /// Horizontal span count (`>= 1`).
    pub col_span: u32,
    /// True when this cell belongs to the detected header row.
    pub is_header: bool,
    /// Normalized page coordinates (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Joined UTF-8 cell text.
    pub text: String,
    /// Constituent recognized OCR words inside this cell.
    pub words: Vec<OcrWord>,
    /// Aggregate calibrated confidence (`0.0..=1.0`; `1.0` for empty cells).
    pub confidence: Confidence,
    /// True if any word inside the cell is marked uncertain.
    pub uncertain: bool,
}

/// Structured table recovered from ruled pixel grids or tabular OCR lines (`REQ-OCR-005`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedTable {
    /// Deterministic page-local table identifier (`"tbl_0"`).
    pub table_id: String,
    /// Normalized bounding box covering the table (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Logical grid row count.
    pub rows: u32,
    /// Logical grid column count.
    pub cols: u32,
    /// True when grid lines were recovered from ruled borders on the image.
    pub has_borders: bool,
    /// True when explicit ruling borders were detected (`24.1.1`).
    #[serde(default)]
    pub has_explicit_borders: bool,
    /// Optional sampled median RGB background color of header row `0` (`24.1.1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header_fill_rgb: Option<[u8; 3]>,
    /// Canonical normalized Y grid boundaries (`rows + 1`, `[0.0..1.0]`) (`24.1.1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub row_y: Vec<f32>,
    /// Canonical normalized X grid boundaries (`cols + 1`, `[0.0..1.0]`) (`24.1.1`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub col_x: Vec<f32>,
    /// True when row 0 represents a detected column header row.
    pub has_header_row: bool,
    /// Extracted cells sorted in row-major `(row, col)` reading order.
    pub cells: Vec<ExtractedTableCell>,
    /// Mean cell confidence across populated cells (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Recovery provenance (`Provenance::RecoveredOcr`).
    pub provenance: Provenance,
}

impl ExtractedTable {
    /// Renders this table into a full `rows x cols` grid of cell strings (`row_span`/`col_span` resolved).
    pub fn to_matrix(&self) -> Vec<Vec<String>> {
        let r_cnt = self.rows as usize;
        let c_cnt = self.cols as usize;
        let mut grid = vec![vec![String::new(); c_cnt]; r_cnt];
        for cell in &self.cells {
            let r = cell.row as usize;
            let c = cell.col as usize;
            if r < r_cnt && c < c_cnt {
                grid[r][c] = cell.text.clone();
            }
        }
        grid
    }

    /// Exports this table as RFC-4180 compliant UTF-8 CSV.
    pub fn to_csv(&self) -> String {
        let matrix = self.to_matrix();
        let mut out = String::new();
        for row in matrix {
            for (c_idx, val) in row.iter().enumerate() {
                if c_idx > 0 {
                    out.push(',');
                }
                push_csv_field(&mut out, val);
            }
            out.push('\n');
        }
        out
    }

    /// Serializes this table plus structured header-keyed row records into pretty JSON.
    pub fn to_json_pretty(&self) -> DocIntelResult<String> {
        let payload = TableJsonExport::from_table(self);
        serde_json::to_string_pretty(&payload).map_err(|err| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "TABLE_JSON_SERIALIZE".to_string(),
            detail: format!("failed serializing table JSON: {err}"),
        })
    }

    /// Converts this [`ExtractedTable`] into canonical [`BlockIr`] (`BlockKind::Table`) for Stage 5.
    pub fn to_ir_block(&self, reading_order: u32) -> BlockIr {
        let ir_cells = self
            .cells
            .iter()
            .map(|c| {
                let spans = if c.words.is_empty() && !c.text.is_empty() {
                    vec![TextSpan {
                        text: c.text.clone(),
                        bbox: c.bbox,
                        confidence: c.confidence,
                        provenance: self.provenance,
                        is_handwritten: false,
                    }]
                } else {
                    c.words
                        .iter()
                        .map(|w| TextSpan {
                            text: w.text.clone(),
                            bbox: w.bbox,
                            confidence: w.confidence,
                            provenance: w.provenance,
                            is_handwritten: w.handwriting_suspected,
                        })
                        .collect()
                };
                IrTableCell {
                    row: c.row,
                    col: c.col,
                    row_span: c.row_span.max(1),
                    col_span: c.col_span.max(1),
                    spans,
                }
            })
            .collect();

        BlockIr {
            reading_order,
            bbox: self.bbox,
            confidence: self.confidence,
            provenance: self.provenance,
            kind: BlockKind::Table {
                rows: self.rows,
                cols: self.cols,
                cells: ir_cells,
                has_explicit_borders: self.has_explicit_borders || self.has_borders,
                header_fill_rgb: self.header_fill_rgb,
                row_y: self.row_y.clone(),
                col_x: self.col_x.clone(),
            },
            lines: Vec::new(),
        }
    }
}

/// Serializes all extracted page tables into a schema-valid JSON array document.
pub fn tables_to_json_pretty(tables: &[ExtractedTable]) -> DocIntelResult<String> {
    let payload: Vec<TableJsonExport<'_>> =
        tables.iter().map(TableJsonExport::from_table).collect();
    serde_json::to_string_pretty(&payload).map_err(|err| DocIntelError::EngineFailure {
        subsystem: "ocr".to_string(),
        code: "TABLES_JSON_SERIALIZE".to_string(),
        detail: format!("failed serializing tables JSON: {err}"),
    })
}

#[derive(Serialize)]
struct TableJsonExport<'a> {
    table_id: &'a str,
    rows: u32,
    cols: u32,
    has_borders: bool,
    has_header_row: bool,
    bbox: NormalizedBBox,
    confidence: Confidence,
    provenance: Provenance,
    headers: Vec<String>,
    records: Vec<serde_json::Value>,
    cells: &'a [ExtractedTableCell],
}

impl<'a> TableJsonExport<'a> {
    fn from_table(table: &'a ExtractedTable) -> Self {
        let matrix = table.to_matrix();
        let headers: Vec<String> = if table.has_header_row && !matrix.is_empty() {
            matrix[0]
                .iter()
                .enumerate()
                .map(|(i, h)| {
                    let trimmed = h.trim();
                    if trimmed.is_empty() {
                        format!("col_{i}")
                    } else {
                        trimmed.to_string()
                    }
                })
                .collect()
        } else {
            (0..table.cols).map(|i| format!("col_{i}")).collect()
        };

        let start_row = usize::from(table.has_header_row && !matrix.is_empty());
        let mut records = Vec::new();
        for row in matrix.iter().skip(start_row) {
            let mut obj = serde_json::Map::new();
            for (c_idx, val) in row.iter().enumerate() {
                let key = headers
                    .get(c_idx)
                    .cloned()
                    .unwrap_or_else(|| format!("col_{c_idx}"));
                obj.insert(key, serde_json::Value::String(val.clone()));
            }
            records.push(serde_json::Value::Object(obj));
        }

        Self {
            table_id: &table.table_id,
            rows: table.rows,
            cols: table.cols,
            has_borders: table.has_borders,
            has_header_row: table.has_header_row,
            bbox: table.bbox,
            confidence: table.confidence,
            provenance: table.provenance,
            headers,
            records,
            cells: &table.cells,
        }
    }
}

/// Output produced by [`extract_tables_from_page`].
#[derive(Debug, Clone, PartialEq)]
pub struct TableExtractionResult {
    /// Structured tables detected on the page.
    pub tables: Vec<ExtractedTable>,
    /// Indices of input `OcrLine`s that belong to recovered table cells (`OcrBlockKind::TableCell`).
    pub consumed_line_indices: BTreeSet<usize>,
    /// Classification overrides aligned with [`TableExtractionResult::consumed_line_indices`].
    pub block_kind_hint: OcrBlockKind,
}

#[derive(Debug, Clone, Copy)]
struct RuleRun {
    band_start: u32,
    band_end: u32,
    span_start: u32,
    span_end: u32,
    too_thick: bool,
}

/// Detects horizontal & vertical ruled table grids directly from image luminance pixels.
pub fn detect_ruled_table_grids(
    img: &ImageBuffer,
    config: &TableConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<DetectedTableGrid>> {
    cancel.check("table_ruled_start")?;
    config.validate()?;
    let w = img.width as usize;
    let h = img.height as usize;
    if w < 24 || h < 24 {
        return Ok(Vec::new());
    }

    let bpp = img.format.channels();
    let expected_len = w * h * bpp;
    if img.data.len() < expected_len {
        return Ok(Vec::new());
    }

    let mut luma = vec![255u8; w * h];
    let mut sum_luma = 0u64;
    for y in 0..h {
        for x in 0..w {
            let p = (y * w + x) * bpp;
            let y_val = if bpp >= 3 {
                ((u32::from(img.data[p]) * 77
                    + u32::from(img.data[p + 1]) * 150
                    + u32::from(img.data[p + 2]) * 29)
                    >> 8) as u8
            } else {
                img.data[p]
            };
            luma[y * w + x] = y_val;
            sum_luma += u64::from(y_val);
        }
    }
    let mean_luma = (sum_luma / ((w * h) as u64)) as u8;
    let dark_thresh = mean_luma.saturating_sub(config.dark_luma_margin).max(16);

    let min_hlen_px = ((w as f32) * config.min_hline_width_frac).round().max(20.0) as usize;
    let min_vlen_px = ((h as f32) * config.min_vline_height_frac)
        .round()
        .max(16.0) as usize;

    let mut h_segments: Vec<(u32, u32, u32)> = Vec::new();
    for y in 0..h {
        if y % 64 == 0 {
            cancel.check("table_h_rules")?;
        }
        let row_slice = &luma[y * w..(y + 1) * w];
        collect_runs(
            row_slice.iter().copied(),
            dark_thresh,
            min_hlen_px,
            &mut |x0, x1| {
                h_segments.push((y as u32, x0 as u32, x1 as u32));
            },
        );
    }

    let mut v_segments: Vec<(u32, u32, u32)> = Vec::new();
    for x in 0..w {
        if x % 64 == 0 {
            cancel.check("table_v_rules")?;
        }
        collect_runs(
            (0..h).map(|y| luma[y * w + x]),
            dark_thresh,
            min_vlen_px,
            &mut |y0, y1| {
                v_segments.push((x as u32, y0 as u32, y1 as u32));
            },
        );
    }

    let h_bands = cluster_rule_runs(&h_segments, config.max_rule_thickness_px);
    let v_bands = cluster_rule_runs(&v_segments, config.max_rule_thickness_px);
    if h_bands.len() < 3 || v_bands.len() < 3 {
        return Ok(Vec::new());
    }

    let mut grids = assemble_ruled_grids(
        &h_bands,
        &v_bands,
        img.width,
        img.height,
        config.max_tables_per_page,
    )?;
    for grid in &mut grids {
        if grid.row_edges.len() >= 2 && grid.col_edges.len() >= 2 {
            let cols = grid.col_edges.len() - 1;
            grid.header_fill_rgb = sample_row0_header_fill_rgb(
                img,
                grid.col_edges[0],
                grid.row_edges[0],
                grid.col_edges[cols],
                grid.row_edges[1],
            );
        }
    }
    Ok(grids)
}

/// Samples the median RGB background color of header row `0` inside normalized bounds
/// `[x0_norm, y0_norm, x1_norm, y1_norm]` on `img`, excluding dark foreground text pixels
/// (`luma < 180`) and outer border strokes (`24.1.1`).
pub fn sample_row0_header_fill_rgb(
    img: &ImageBuffer,
    x0_norm: f32,
    y0_norm: f32,
    x1_norm: f32,
    y1_norm: f32,
) -> Option<[u8; 3]> {
    let w = img.width as usize;
    let h = img.height as usize;
    let bpp = img.format.channels();
    if w < 8 || h < 8 || bpp == 0 || img.data.len() < w * h * bpp {
        return None;
    }

    let raw_x0 = ((x0_norm.clamp(0.0, 1.0) * w as f32).floor() as usize).min(w.saturating_sub(1));
    let raw_x1 = ((x1_norm.clamp(0.0, 1.0) * w as f32).ceil() as usize).clamp(raw_x0 + 1, w);
    let raw_y0 = ((y0_norm.clamp(0.0, 1.0) * h as f32).floor() as usize).min(h.saturating_sub(1));
    let raw_y1 = ((y1_norm.clamp(0.0, 1.0) * h as f32).ceil() as usize).clamp(raw_y0 + 1, h);

    // Inset slightly inside row 0 border rules while preserving valid interior area on small crops.
    let inset_x = ((raw_x1 - raw_x0) / 16).clamp(1, 4);
    let inset_y = ((raw_y1 - raw_y0) / 6).clamp(1, 4);
    let sx0 = (raw_x0 + inset_x).min(raw_x1.saturating_sub(1));
    let sx1 = raw_x1.saturating_sub(inset_x).max(sx0 + 1);
    let sy0 = (raw_y0 + inset_y).min(raw_y1.saturating_sub(1));
    let sy1 = raw_y1.saturating_sub(inset_y).max(sy0 + 1);

    let mut r_hist = [0u32; 256];
    let mut g_hist = [0u32; 256];
    let mut b_hist = [0u32; 256];
    let mut count = 0u32;

    for y in sy0..sy1 {
        let row_off = y * w;
        for x in sx0..sx1 {
            let p = (row_off + x) * bpp;
            let (r, g, b) = if bpp >= 3 {
                (img.data[p], img.data[p + 1], img.data[p + 2])
            } else {
                (img.data[p], img.data[p], img.data[p])
            };
            let luma = ((u32::from(r) * 77 + u32::from(g) * 150 + u32::from(b) * 29) >> 8) as u8;
            if luma < 180 {
                continue;
            }
            r_hist[r as usize] += 1;
            g_hist[g as usize] += 1;
            b_hist[b as usize] += 1;
            count += 1;
        }
    }
    if count < 12 {
        return None;
    }

    let hist_median = |hist: &[u32; 256], total: u32| -> u8 {
        let target = total.div_ceil(2);
        let mut acc = 0u32;
        for (bin, &c) in hist.iter().enumerate() {
            acc += c;
            if acc >= target {
                return bin as u8;
            }
        }
        255
    };
    Some([
        hist_median(&r_hist, count),
        hist_median(&g_hist, count),
        hist_median(&b_hist, count),
    ])
}

/// Runs 1D morphological opening on `stream_a_visual` inside `candidate_bbox` (`w = 0.08 * table_w`,
/// `h = 0.06 * table_h`), merges collinear segments within `±4 px` to produce sorted `[0.0..1.0]`
/// `row_edges` (`row_y`) and `col_edges` (`col_x`), and samples row `0` median RGB background fill
/// (`header_fill_rgb`, excluding pixels with luma `< 180`) (`24.1.1`).
pub fn detect_table_grid_morphological_in_bbox(
    stream_a_visual: &ImageBuffer,
    candidate_bbox: NormalizedBBox,
    config: &TableConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Option<DetectedTableGrid>> {
    cancel.check("table_morph_grid_start")?;
    config.validate()?;
    let w = stream_a_visual.width as usize;
    let h = stream_a_visual.height as usize;
    let bpp = stream_a_visual.format.channels();
    if w < 24 || h < 24 || bpp == 0 || stream_a_visual.data.len() < w * h * bpp {
        return Ok(None);
    }

    let pad_px = 6usize;
    let roi_x0 = ((candidate_bbox.x0 * w as f32).floor() as usize)
        .saturating_sub(pad_px)
        .min(w.saturating_sub(1));
    let roi_y0 = ((candidate_bbox.y0 * h as f32).floor() as usize)
        .saturating_sub(pad_px)
        .min(h.saturating_sub(1));
    let roi_x1 = (((candidate_bbox.x1 * w as f32).ceil() as usize) + pad_px).clamp(roi_x0 + 1, w);
    let roi_y1 = (((candidate_bbox.y1 * h as f32).ceil() as usize) + pad_px).clamp(roi_y0 + 1, h);

    let table_w = roi_x1 - roi_x0;
    let table_h = roi_y1 - roi_y0;
    if table_w < 24 || table_h < 24 {
        return Ok(None);
    }

    let mut roi_luma = vec![255u8; table_w * table_h];
    let mut luma_hist = [0u32; 256];
    for ry in 0..table_h {
        let src_row = (roi_y0 + ry) * w;
        let dst_row = ry * table_w;
        for rx in 0..table_w {
            let p = (src_row + roi_x0 + rx) * bpp;
            let y_val = if bpp >= 3 {
                ((u32::from(stream_a_visual.data[p]) * 77
                    + u32::from(stream_a_visual.data[p + 1]) * 150
                    + u32::from(stream_a_visual.data[p + 2]) * 29)
                    >> 8) as u8
            } else {
                stream_a_visual.data[p]
            };
            roi_luma[dst_row + rx] = y_val;
            luma_hist[y_val as usize] += 1;
        }
    }

    // 80th percentile luma anchors shaded-paper background brightness inside the ROI.
    let total_px = (table_w * table_h) as u32;
    let target_80 = (total_px * 4) / 5;
    let mut acc = 0u32;
    let mut paper_luma = 240u8;
    for (bin, &cnt) in luma_hist.iter().enumerate() {
        acc += cnt;
        if acc >= target_80 {
            paper_luma = (bin as u8).max(160);
            break;
        }
    }
    // Reserve the non-orthogonal global cutoff for genuinely dark thick rules so light-gray
    // shaded header fills (~195..230 luma) are not mistaken for horizontal ruling strokes.
    let global_rule_thresh = paper_luma.saturating_sub(80).min(170);

    // Local orthogonal-contrast masks tolerate uneven book shadows and gray table shading while
    // picking up thin anti-aliased gray ruling lines (~20 luma darker than neighboring paper).
    let run_morph_pass = |h_contrast_min: u8,
                          v_contrast_min: u8,
                          paper_margin: u8,
                          band_half: usize,
                          min_seg_frac: f32,
                          sloped_coalesce: bool,
                          max_thick_h: u32,
                          max_thick_v: u32|
     -> DocIntelResult<Option<DetectedTableGrid>> {
        let mut h_ink = vec![false; table_w * table_h];
        let mut v_ink = vec![false; table_w * table_h];
        for ry in 0..table_h {
            let ya = ry.saturating_sub(4);
            let yb = (ry + 4).min(table_h - 1);
            for rx in 0..table_w {
                let idx = ry * table_w + rx;
                let px = roi_luma[idx];
                if px >= paper_luma.saturating_sub(paper_margin) {
                    continue;
                }
                let bg_v = roi_luma[ya * table_w + rx].max(roi_luma[yb * table_w + rx]);
                if bg_v.saturating_sub(px) >= h_contrast_min || px <= global_rule_thresh {
                    h_ink[idx] = true;
                }
                let xa = rx.saturating_sub(4);
                let xb = (rx + 4).min(table_w - 1);
                let bg_h = roi_luma[ry * table_w + xa].max(roi_luma[ry * table_w + xb]);
                if bg_h.saturating_sub(px) >= v_contrast_min || px <= global_rule_thresh {
                    v_ink[idx] = true;
                }
            }
        }

        // 1D Horizontal & Vertical Morphological Opening (`w = 0.08 * table_w`, `h = 0.06 * table_h`).
        let k_h = ((table_w as f32) * 0.08)
            .round()
            .clamp(8.0, (table_w / 2) as f32) as usize;
        let h_opened = morph_open_horizontal_with_band(&h_ink, table_w, table_h, k_h, band_half);

        let k_v = ((table_h as f32) * 0.06)
            .round()
            .clamp(8.0, (table_h / 2) as f32) as usize;
        let v_opened = morph_open_vertical_with_band(&v_ink, table_w, table_h, k_v, band_half);

        cancel.check("table_morph_grid_segments")?;

        let min_hlen = ((table_w as f32) * 0.28).round().max(k_h as f32) as usize;
        let min_vlen = ((table_h as f32) * 0.22).round().max(k_v as f32) as usize;
        let seg_min_h = ((min_hlen as f32) * min_seg_frac).round().max(k_h as f32) as usize;
        let seg_min_v = ((min_vlen as f32) * min_seg_frac).round().max(k_v as f32) as usize;

        let mut h_segments: Vec<(u32, u32, u32)> = Vec::new();
        for ry in 0..table_h {
            let mut s_opt: Option<usize> = None;
            for rx in 0..=table_w {
                let active = rx < table_w && h_opened[ry * table_w + rx];
                if active && s_opt.is_none() {
                    s_opt = Some(rx);
                } else if !active {
                    if let Some(s) = s_opt.take() {
                        if rx - s >= seg_min_h {
                            h_segments.push((
                                (roi_y0 + ry) as u32,
                                (roi_x0 + s) as u32,
                                (roi_x0 + rx) as u32,
                            ));
                        }
                    }
                }
            }
        }

        let mut v_segments: Vec<(u32, u32, u32)> = Vec::new();
        for rx in 0..table_w {
            let mut s_opt: Option<usize> = None;
            for ry in 0..=table_h {
                let active = ry < table_h && v_opened[ry * table_w + rx];
                if active && s_opt.is_none() {
                    s_opt = Some(ry);
                } else if !active {
                    if let Some(s) = s_opt.take() {
                        if ry - s >= seg_min_v {
                            v_segments.push((
                                (roi_x0 + rx) as u32,
                                (roi_y0 + s) as u32,
                                (roi_y0 + ry) as u32,
                            ));
                        }
                    }
                }
            }
        }

        let h_gap = (table_w / 20).max(8);
        let v_gap = (table_h / 20).max(8);
        let axis_tol = if sloped_coalesce { 2 } else { 4 };
        let mut h_bands = merge_collinear_segments_inner(
            &h_segments,
            axis_tol,
            h_gap,
            max_thick_h,
            sloped_coalesce,
        );
        if sloped_coalesce {
            h_bands.retain(|r| r.span_end.saturating_sub(r.span_start) as usize >= seg_min_h);
            coalesce_sloped_rule_runs(&mut h_bands, 22, (table_w / 8).max(32));
        }
        h_bands.retain(|r| r.span_end.saturating_sub(r.span_start) as usize >= min_hlen);
        let mut v_bands = merge_collinear_segments_inner(
            &v_segments,
            axis_tol,
            v_gap,
            max_thick_v,
            sloped_coalesce,
        );
        if sloped_coalesce {
            v_bands.retain(|r| r.span_end.saturating_sub(r.span_start) as usize >= seg_min_v);
            coalesce_sloped_rule_runs(&mut v_bands, 10, (table_h / 8).max(32));
        }
        v_bands.retain(|r| r.span_end.saturating_sub(r.span_start) as usize >= min_vlen);
        if h_bands.len() < 3 || v_bands.len() < 3 {
            return Ok(None);
        }

        let mut grids = assemble_ruled_grids(
            &h_bands,
            &v_bands,
            stream_a_visual.width,
            stream_a_visual.height,
            1,
        )?;
        Ok(grids.pop())
    };

    // Pass 1: sharp unrotated ruling-line extraction.
    // Pass 2: faint/gently-tilted scan-border fallback using local-stroke-density merge + sloped coalescing.
    let base_thick = config.max_rule_thickness_px.max(8);
    let grid_opt = match run_morph_pass(18, 18, 12, 1, 1.0, false, base_thick, base_thick)? {
        Some(g) => Some(g),
        None => run_morph_pass(
            16,
            14,
            12,
            1,
            0.45,
            true,
            base_thick,
            config.max_rule_thickness_px.max(12),
        )?,
    };
    let Some(mut grid) = grid_opt else {
        return Ok(None);
    };
    if grid.row_edges.len() >= 2 && grid.col_edges.len() >= 2 {
        let cols = grid.col_edges.len() - 1;
        grid.header_fill_rgb = sample_row0_header_fill_rgb(
            stream_a_visual,
            grid.col_edges[0],
            grid.row_edges[0],
            grid.col_edges[cols],
            grid.row_edges[1],
        );
    }
    Ok(Some(grid))
}

/// Refines a candidate table region against `stream_a_visual` via 1D morphological gridline opening
/// (`detect_table_grid_morphological_in_bbox`), populates cells from OCR `lines`, and carries
/// `has_explicit_borders = true`, `header_fill_rgb`, `row_y`, and `col_x` (`24.1.1`).
pub fn refine_table_from_visual_stream(
    stream_a_visual: &ImageBuffer,
    candidate_bbox: NormalizedBBox,
    lines: &[OcrLine],
    rtl: bool,
    tbl_idx: usize,
    config: &TableConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Option<(ExtractedTable, BTreeSet<usize>)>> {
    let Some(grid) =
        detect_table_grid_morphological_in_bbox(stream_a_visual, candidate_bbox, config, cancel)?
    else {
        return Ok(None);
    };
    let mut consumed = BTreeSet::new();
    let table = populate_ruled_grid(&grid, lines, rtl, tbl_idx, &mut consumed)?;
    Ok(Some((table, consumed)))
}

fn morph_open_horizontal_with_band(
    ink: &[bool],
    w: usize,
    h: usize,
    kernel_w: usize,
    band_half: usize,
) -> Vec<bool> {
    if kernel_w == 0 || w < kernel_w || h == 0 {
        return vec![false; w * h];
    }
    let mut band = vec![false; w * h];
    for ry in 0..h {
        let r0 = ry.saturating_sub(band_half);
        let r1 = (ry + band_half).min(h - 1);
        for rx in 0..w {
            band[ry * w + rx] = (r0..=r1).any(|yy| ink[yy * w + rx]);
        }
    }
    let req_hits = kernel_w.saturating_sub(1).max(1);
    let mut opened = vec![false; w * h];
    let mut pref = vec![0usize; w + 1];
    let mut diff = vec![0isize; w + 1];
    for ry in 0..h {
        let row = &band[ry * w..(ry + 1) * w];
        pref[0] = 0;
        for rx in 0..w {
            pref[rx + 1] = pref[rx] + usize::from(row[rx]);
        }
        diff.fill(0);
        for x in 0..=(w - kernel_w) {
            if pref[x + kernel_w] - pref[x] >= req_hits {
                diff[x] += 1;
                diff[x + kernel_w] -= 1;
            }
        }
        let mut active_cnt = 0isize;
        for rx in 0..w {
            active_cnt += diff[rx];
            opened[ry * w + rx] = active_cnt > 0;
        }
    }
    opened
}

fn morph_open_vertical_with_band(
    ink: &[bool],
    w: usize,
    h: usize,
    kernel_h: usize,
    band_half: usize,
) -> Vec<bool> {
    if kernel_h == 0 || h < kernel_h || w == 0 {
        return vec![false; w * h];
    }
    let mut band = vec![false; w * h];
    for ry in 0..h {
        for rx in 0..w {
            let c0 = rx.saturating_sub(band_half);
            let c1 = (rx + band_half).min(w - 1);
            band[ry * w + rx] = (c0..=c1).any(|xx| ink[ry * w + xx]);
        }
    }
    let req_hits = kernel_h.saturating_sub(1).max(1);
    let mut opened = vec![false; w * h];
    let mut pref = vec![0usize; h + 1];
    let mut diff = vec![0isize; h + 1];
    for rx in 0..w {
        pref[0] = 0;
        for ry in 0..h {
            pref[ry + 1] = pref[ry] + usize::from(band[ry * w + rx]);
        }
        diff.fill(0);
        for y in 0..=(h - kernel_h) {
            if pref[y + kernel_h] - pref[y] >= req_hits {
                diff[y] += 1;
                diff[y + kernel_h] -= 1;
            }
        }
        let mut active_cnt = 0isize;
        for ry in 0..h {
            active_cnt += diff[ry];
            opened[ry * w + rx] = active_cnt > 0;
        }
    }
    opened
}

fn coalesce_sloped_rule_runs(runs: &mut Vec<RuleRun>, max_axis_delta: u32, max_span_gap: usize) {
    if runs.len() < 2 {
        return;
    }
    runs.sort_by_key(|r| (r.band_start, r.span_start));
    let mut merged: Vec<RuleRun> = Vec::with_capacity(runs.len());
    for cand in runs.drain(..) {
        if let Some(prev) = merged.iter_mut().rev().find(|p| {
            let p_mid = (p.band_start + p.band_end) / 2;
            let c_mid = (cand.band_start + cand.band_end) / 2;
            if c_mid.abs_diff(p_mid) > max_axis_delta {
                return false;
            }
            let gap_ok = (cand.span_start as usize) <= (p.span_end as usize + max_span_gap)
                && (p.span_start as usize) <= (cand.span_end as usize + max_span_gap);
            if !gap_ok {
                return false;
            }
            let p_len = p.span_end.saturating_sub(p.span_start);
            let c_len = cand.span_end.saturating_sub(cand.span_start);
            let overlap = p
                .span_end
                .min(cand.span_end)
                .saturating_sub(p.span_start.max(cand.span_start));
            let max_single = p_len.max(c_len);
            let union_len = p
                .span_end
                .max(cand.span_end)
                .saturating_sub(p.span_start.min(cand.span_start));
            overlap * 2 <= p_len.min(c_len) && union_len >= max_single + 24
        }) {
            prev.band_start = prev.band_start.min(cand.band_start);
            prev.band_end = prev.band_end.max(cand.band_end);
            prev.span_start = prev.span_start.min(cand.span_start);
            prev.span_end = prev.span_end.max(cand.span_end);
        } else {
            merged.push(cand);
        }
    }
    *runs = merged;
}

fn merge_collinear_segments_inner(
    segments: &[(u32, u32, u32)],
    axis_tol_px: u32,
    span_gap_px: usize,
    max_thick: u32,
    allow_sloped_drift: bool,
) -> Vec<RuleRun> {
    if segments.is_empty() {
        return Vec::new();
    }
    let mut sorted = segments.to_vec();
    sorted.sort_by_key(|&(axis, s, _)| (axis, s));

    let mut out: Vec<(RuleRun, u64)> = Vec::new();
    for (axis, span_s, span_e) in sorted {
        let seg_len = u64::from(span_e.saturating_sub(span_s));
        let mut merged = false;
        for (existing, area_px) in out.iter_mut().rev() {
            if axis > existing.band_end + axis_tol_px {
                break;
            }
            let gap_ok = (span_s as usize) <= (existing.span_end as usize + span_gap_px)
                && (existing.span_start as usize) <= (span_e as usize + span_gap_px);
            if gap_ok {
                existing.band_end = existing.band_end.max(axis);
                existing.span_start = existing.span_start.min(span_s);
                existing.span_end = existing.span_end.max(span_e);
                *area_px += seg_len;
                let thick = existing.band_end.saturating_sub(existing.band_start) + 1;
                if allow_sloped_drift {
                    let union_len =
                        u64::from(existing.span_end.saturating_sub(existing.span_start).max(1));
                    let mean_thick = (*area_px).div_ceil(union_len);
                    if mean_thick > u64::from(max_thick) || thick > max_thick.saturating_mul(3) {
                        existing.too_thick = true;
                    }
                } else if thick > max_thick {
                    existing.too_thick = true;
                }
                merged = true;
                break;
            }
        }
        if !merged {
            out.push((
                RuleRun {
                    band_start: axis,
                    band_end: axis,
                    span_start: span_s,
                    span_end: span_e,
                    too_thick: false,
                },
                seg_len,
            ));
        }
    }
    out.into_iter()
        .filter(|(r, _)| !r.too_thick)
        .map(|(r, _)| r)
        .collect()
}

fn collect_runs(
    iter: impl Iterator<Item = u8>,
    dark_thresh: u8,
    min_len: usize,
    on_run: &mut impl FnMut(usize, usize),
) {
    let mut run_start: Option<usize> = None;
    let mut gap_allow = 0usize;
    let mut last_dark = 0usize;

    for (pos, px) in iter.enumerate() {
        if px <= dark_thresh {
            if run_start.is_none() {
                run_start = Some(pos);
            }
            last_dark = pos + 1;
            gap_allow = 2; // Bridge <=2px anti-aliasing or scanline pinholes cleanly.
        } else if gap_allow > 0 && run_start.is_some() {
            gap_allow -= 1;
        } else if let Some(s) = run_start.take() {
            if last_dark > s && (last_dark - s) >= min_len {
                on_run(s, last_dark);
            }
        }
    }
    if let Some(s) = run_start {
        if last_dark > s && (last_dark - s) >= min_len {
            on_run(s, last_dark);
        }
    }
}

fn cluster_rule_runs(raw: &[(u32, u32, u32)], max_thick: u32) -> Vec<RuleRun> {
    if raw.is_empty() {
        return Vec::new();
    }
    let mut sorted = raw.to_vec();
    sorted.sort_by_key(|&(axis, s, _)| (axis, s));

    let mut out: Vec<RuleRun> = Vec::new();
    for (axis, span_s, span_e) in sorted {
        let mut merged = false;
        for existing in out.iter_mut().rev() {
            if axis > existing.band_end + 2 {
                break;
            }
            let overlap =
                existing.span_end.min(span_e) as i64 - existing.span_start.max(span_s) as i64;
            if overlap >= 4 {
                existing.band_end = existing.band_end.max(axis);
                existing.span_start = existing.span_start.min(span_s);
                existing.span_end = existing.span_end.max(span_e);
                let new_thick = existing.band_end.saturating_sub(existing.band_start) + 1;
                if new_thick > max_thick {
                    existing.too_thick = true;
                }
                merged = true;
                break;
            }
        }
        if !merged {
            out.push(RuleRun {
                band_start: axis,
                band_end: axis,
                span_start: span_s,
                span_end: span_e,
                too_thick: false,
            });
        }
    }
    out.into_iter().filter(|r| !r.too_thick).collect()
}

fn assemble_ruled_grids(
    h_bands: &[RuleRun],
    v_bands: &[RuleRun],
    img_w: u32,
    img_h: u32,
    max_tables: usize,
) -> DocIntelResult<Vec<DetectedTableGrid>> {
    // Partition ruling lines that physically intersect into per-table grid clusters.
    let mut v_used = vec![false; v_bands.len()];
    let mut h_used = vec![false; h_bands.len()];
    let mut grids = Vec::new();
    let wf = img_w as f32;
    let hf = img_h as f32;
    let tol = 4u32;

    for start_h in 0..h_bands.len() {
        if h_used[start_h] || grids.len() >= max_tables {
            continue;
        }
        let mut comp_h = vec![start_h];
        let mut comp_v = Vec::new();
        h_used[start_h] = true;

        let mut changed = true;
        while changed {
            changed = false;
            for &hi in &comp_h {
                let hr = h_bands[hi];
                for (vi, vr) in v_bands.iter().enumerate() {
                    if v_used[vi] {
                        continue;
                    }
                    let vx_mid = (vr.band_start + vr.band_end) / 2;
                    let hy_mid = (hr.band_start + hr.band_end) / 2;
                    let x_hit = vx_mid + tol >= hr.span_start && vx_mid <= hr.span_end + tol;
                    let y_hit = hy_mid + tol >= vr.span_start && hy_mid <= vr.span_end + tol;
                    if x_hit && y_hit {
                        v_used[vi] = true;
                        comp_v.push(vi);
                        changed = true;
                    }
                }
            }
            for &vi in &comp_v {
                let vr = v_bands[vi];
                for (hi, hr) in h_bands.iter().enumerate() {
                    if h_used[hi] {
                        continue;
                    }
                    let vx_mid = (vr.band_start + vr.band_end) / 2;
                    let hy_mid = (hr.band_start + hr.band_end) / 2;
                    let x_hit = vx_mid + tol >= hr.span_start && vx_mid <= hr.span_end + tol;
                    let y_hit = hy_mid + tol >= vr.span_start && hy_mid <= vr.span_end + tol;
                    if x_hit && y_hit {
                        h_used[hi] = true;
                        comp_h.push(hi);
                        changed = true;
                    }
                }
            }
        }

        if comp_h.len() < 3 || comp_v.len() < 3 {
            continue;
        }

        let mut h_runs: Vec<RuleRun> = comp_h.iter().map(|&i| h_bands[i]).collect();
        let mut v_runs: Vec<RuleRun> = comp_v.iter().map(|&i| v_bands[i]).collect();

        let y_coords = unique_sorted_band_centers(&mut h_runs);
        let x_coords = unique_sorted_band_centers(&mut v_runs);
        if y_coords.len() < 3 || x_coords.len() < 3 {
            continue;
        }

        let rows = y_coords.len() - 1;
        let cols = x_coords.len() - 1;

        let mut internal_v_dividers = vec![vec![false; cols.saturating_sub(1)]; rows];
        for (r, row_flags) in internal_v_dividers.iter_mut().enumerate() {
            let cy0 = y_coords[r];
            let cy1 = y_coords[r + 1];
            let cell_h = cy1 - cy0;
            for (c, flag) in row_flags.iter_mut().enumerate() {
                let x_edge = x_coords[c + 1];
                *flag = v_runs.iter().any(|vr| {
                    let mid = ((vr.band_start + vr.band_end) as f32) * 0.5;
                    (mid - x_edge).abs() <= 4.0
                        && (vr.span_start as f32) <= cy0 + cell_h * 0.35
                        && (vr.span_end as f32) >= cy1 - cell_h * 0.35
                });
            }
        }

        let mut internal_h_dividers = vec![vec![false; cols]; rows.saturating_sub(1)];
        for (r, row_flags) in internal_h_dividers.iter_mut().enumerate() {
            let y_edge = y_coords[r + 1];
            for (c, flag) in row_flags.iter_mut().enumerate() {
                let cx0 = x_coords[c];
                let cx1 = x_coords[c + 1];
                let cell_w = cx1 - cx0;
                *flag = h_runs.iter().any(|hr| {
                    let mid = ((hr.band_start + hr.band_end) as f32) * 0.5;
                    (mid - y_edge).abs() <= 4.0
                        && (hr.span_start as f32) <= cx0 + cell_w * 0.35
                        && (hr.span_end as f32) >= cx1 - cell_w * 0.35
                });
            }
        }

        let row_edges: Vec<f32> = y_coords.iter().map(|&y| (y / hf).clamp(0.0, 1.0)).collect();
        let col_edges: Vec<f32> = x_coords.iter().map(|&x| (x / wf).clamp(0.0, 1.0)).collect();
        if !is_contiguous_shared_vertex_grid(&h_runs, &v_runs, &x_coords, &y_coords, tol) {
            continue;
        }
        let bbox =
            NormalizedBBox::new(col_edges[0], row_edges[0], col_edges[cols], row_edges[rows])?;

        let h_rule_rects_px = h_runs
            .iter()
            .map(|r| (r.band_start, r.band_end, r.span_start, r.span_end))
            .collect();
        let v_rule_rects_px = v_runs
            .iter()
            .map(|r| (r.band_start, r.band_end, r.span_start, r.span_end))
            .collect();

        grids.push(DetectedTableGrid {
            bbox,
            row_edges,
            col_edges,
            internal_v_dividers,
            internal_h_dividers,
            h_rule_rects_px,
            v_rule_rects_px,
            header_fill_rgb: None,
            image_size_px: (img_w, img_h),
        });
    }

    grids.sort_by(|a, b| a.bbox.y0.total_cmp(&b.bbox.y0));
    Ok(grids)
}

fn unique_sorted_band_centers(runs: &mut [RuleRun]) -> Vec<f32> {
    runs.sort_by_key(|r| r.band_start);
    let mut centers: Vec<f32> = Vec::new();
    for r in runs.iter() {
        let mid = ((r.band_start + r.band_end) as f32) * 0.5;
        if let Some(&prev) = centers.last() {
            if (mid - prev).abs() <= 4.5 {
                continue;
            }
        }
        centers.push(mid);
    }
    centers
}

fn max_contiguous_interval_len(
    mut intervals: Vec<(u32, u32)>,
    clamp_min: u32,
    clamp_max: u32,
) -> f32 {
    if clamp_max <= clamp_min {
        return 0.0;
    }
    intervals.retain_mut(|(s, e)| {
        *s = (*s).max(clamp_min);
        *e = (*e).min(clamp_max);
        *e > *s
    });
    if intervals.is_empty() {
        return 0.0;
    }
    intervals.sort_unstable();
    let mut best = 0u32;
    let mut cur_s = intervals[0].0;
    let mut cur_e = intervals[0].1;
    for (s, e) in intervals.into_iter().skip(1) {
        if s <= cur_e + 6 {
            cur_e = cur_e.max(e);
        } else {
            best = best.max(cur_e - cur_s);
            cur_s = s;
            cur_e = e;
        }
    }
    best = best.max(cur_e - cur_s);
    best as f32
}

/// Validates that a ruled grid forms a genuine contiguous shared-vertex table perimeter and
/// internal lattice rather than disconnected flowchart boxes bridged by arrows/tree stems (`20.2.1`).
fn is_contiguous_shared_vertex_grid(
    h_runs: &[RuleRun],
    v_runs: &[RuleRun],
    x_coords: &[f32],
    y_coords: &[f32],
    tol: u32,
) -> bool {
    if x_coords.len() < 3 || y_coords.len() < 3 {
        return false;
    }
    let gx0 = x_coords[0];
    let gx1 = x_coords[x_coords.len() - 1];
    let gy0 = y_coords[0];
    let gy1 = y_coords[y_coords.len() - 1];
    let gw = (gx1 - gx0).max(1.0);
    let gh = (gy1 - gy0).max(1.0);
    let tol_f = tol as f32 + 1.5;
    let min_row_gap = y_coords
        .windows(2)
        .map(|w| w[1] - w[0])
        .fold(f32::MAX, f32::min);
    let min_col_gap = x_coords
        .windows(2)
        .map(|w| w[1] - w[0])
        .fold(f32::MAX, f32::min);
    let h_band_tol = (gh * 0.04)
        .clamp(tol_f, 12.0)
        .min((min_row_gap * 0.45).max(tol_f));
    let v_band_tol = (gw * 0.04)
        .clamp(tol_f, 12.0)
        .min((min_col_gap * 0.45).max(tol_f));

    let top_cov = max_contiguous_interval_len(
        h_runs
            .iter()
            .filter(|r| (((r.band_start + r.band_end) as f32 * 0.5) - gy0).abs() <= h_band_tol)
            .map(|r| (r.span_start, r.span_end))
            .collect(),
        gx0.round() as u32,
        gx1.round() as u32,
    ) / gw;
    let bot_cov = max_contiguous_interval_len(
        h_runs
            .iter()
            .filter(|r| (((r.band_start + r.band_end) as f32 * 0.5) - gy1).abs() <= h_band_tol)
            .map(|r| (r.span_start, r.span_end))
            .collect(),
        gx0.round() as u32,
        gx1.round() as u32,
    ) / gw;
    let left_cov = max_contiguous_interval_len(
        v_runs
            .iter()
            .filter(|r| (((r.band_start + r.band_end) as f32 * 0.5) - gx0).abs() <= v_band_tol)
            .map(|r| (r.span_start, r.span_end))
            .collect(),
        gy0.round() as u32,
        gy1.round() as u32,
    ) / gh;
    let right_cov = max_contiguous_interval_len(
        v_runs
            .iter()
            .filter(|r| (((r.band_start + r.band_end) as f32 * 0.5) - gx1).abs() <= v_band_tol)
            .map(|r| (r.span_start, r.span_end))
            .collect(),
        gy0.round() as u32,
        gy1.round() as u32,
    ) / gh;

    if top_cov < 0.55
        || bot_cov < 0.55
        || left_cov < 0.50
        || right_cov < 0.50
        || (top_cov + bot_cov) * 0.5 < 0.65
    {
        return false;
    }

    // Reject if any internal horizontal run bridges an inter-box whitespace column where outer
    // top/bottom perimeter rules and interior vertical dividers are absent (inter-cell arrow).
    for hr in h_runs {
        let ym = (hr.band_start + hr.band_end) as f32 * 0.5;
        if (ym - gy0).abs() <= h_band_tol || (ym - gy1).abs() <= h_band_tol {
            continue;
        }
        let mid_x = (hr.span_start + hr.span_end) as f32 * 0.5;
        let has_top_at_mid = h_runs.iter().any(|tr| {
            let tym = (tr.band_start + tr.band_end) as f32 * 0.5;
            (tym - gy0).abs() <= h_band_tol
                && (tr.span_start as f32) <= mid_x
                && (tr.span_end as f32) >= mid_x
        });
        let has_bot_at_mid = h_runs.iter().any(|br| {
            let bym = (br.band_start + br.band_end) as f32 * 0.5;
            (bym - gy1).abs() <= h_band_tol
                && (br.span_start as f32) <= mid_x
                && (br.span_end as f32) >= mid_x
        });
        let crosses_interior_v = v_runs.iter().any(|vr| {
            let xm = (vr.band_start + vr.band_end) as f32 * 0.5;
            xm > (hr.span_start as f32) + tol_f
                && xm < (hr.span_end as f32) - tol_f
                && (vr.span_start as f32) <= ym + tol_f
                && (vr.span_end as f32) >= ym - tol_f
        });
        if !has_top_at_mid && !has_bot_at_mid && !crosses_interior_v {
            return false;
        }
    }

    // Require at least one shared internal vertex where horizontal & vertical dividers cross cleanly.
    let mut shared_vertices = 0usize;
    for &xc in &x_coords[1..x_coords.len() - 1] {
        for &yc in &y_coords[1..y_coords.len() - 1] {
            let h_hits = h_runs.iter().any(|hr| {
                let ym = (hr.band_start + hr.band_end) as f32 * 0.5;
                (ym - yc).abs() <= h_band_tol
                    && (hr.span_start as f32) <= xc + tol_f
                    && (hr.span_end as f32) >= xc - tol_f
            });
            let v_hits = v_runs.iter().any(|vr| {
                let xm = (vr.band_start + vr.band_end) as f32 * 0.5;
                (xm - xc).abs() <= v_band_tol
                    && (vr.span_start as f32) <= yc + tol_f
                    && (vr.span_end as f32) >= yc - tol_f
            });
            if h_hits && v_hits {
                shared_vertices += 1;
            }
        }
    }
    if shared_vertices == 0 {
        return false;
    }

    // Reject if multiple completely unanchored connector/arrow runs float inside without touching
    // any vertical divider along either end or across their interior.
    let mut unanchored_internal = 0usize;
    for hr in h_runs {
        let ym = (hr.band_start + hr.band_end) as f32 * 0.5;
        if (ym - gy0).abs() <= h_band_tol || (ym - gy1).abs() <= h_band_tol {
            continue;
        }
        let start_anchored = v_runs.iter().any(|vr| {
            let xm = (vr.band_start + vr.band_end) as f32 * 0.5;
            (xm - hr.span_start as f32).abs() <= v_band_tol
                && (vr.span_start as f32) <= ym + h_band_tol
                && (vr.span_end as f32) >= ym - h_band_tol
        });
        let end_anchored = v_runs.iter().any(|vr| {
            let xm = (vr.band_start + vr.band_end) as f32 * 0.5;
            (xm - hr.span_end as f32).abs() <= v_band_tol
                && (vr.span_start as f32) <= ym + h_band_tol
                && (vr.span_end as f32) >= ym - h_band_tol
        });
        let crosses_interior_v = v_runs.iter().any(|vr| {
            let xm = (vr.band_start + vr.band_end) as f32 * 0.5;
            xm > (hr.span_start as f32) + tol_f
                && xm < (hr.span_end as f32) - tol_f
                && (vr.span_start as f32) <= ym + h_band_tol
                && (vr.span_end as f32) >= ym - h_band_tol
        });
        if !start_anchored && !end_anchored && !crosses_interior_v {
            unanchored_internal += 1;
        }
    }
    unanchored_internal < 2
}

/// Masks straight continuous ruling-line strokes from a copy of `img` so OCR detectors
/// segment interior cell text cleanly without merging adjacent border lines into glyph strokes.
pub fn suppress_ruled_lines_for_detection(
    img: &ImageBuffer,
    grids: &[DetectedTableGrid],
) -> DocIntelResult<ImageBuffer> {
    if grids.is_empty() {
        return Ok(img.clone());
    }
    let mut cleaned = img.clone();
    let w = cleaned.width;
    let h = cleaned.height;
    let bpp = cleaned.format.channels();

    // Paint straight rule segments using adjacent paper background luminance (bright fill).
    for grid in grids {
        for &(y0, y1, x0, x1) in &grid.h_rule_rects_px {
            let sample_y = y0.saturating_sub(2).min(h.saturating_sub(1));
            for y in y0.saturating_sub(1)..=(y1 + 1).min(h.saturating_sub(1)) {
                for x in x0..x1.min(w) {
                    let src_off = (sample_y as usize * w as usize + x as usize) * bpp;
                    let dst_off = (y as usize * w as usize + x as usize) * bpp;
                    if dst_off + bpp <= cleaned.data.len() && src_off + bpp <= img.data.len() {
                        for c in 0..bpp {
                            let bg = img.data[src_off + c].max(230);
                            cleaned.data[dst_off + c] = bg;
                        }
                    }
                }
            }
        }
        for &(x0, x1, y0, y1) in &grid.v_rule_rects_px {
            let sample_x = x0.saturating_sub(2).min(w.saturating_sub(1));
            for y in y0..y1.min(h) {
                for x in x0.saturating_sub(1)..=(x1 + 1).min(w.saturating_sub(1)) {
                    let src_off = (y as usize * w as usize + sample_x as usize) * bpp;
                    let dst_off = (y as usize * w as usize + x as usize) * bpp;
                    if dst_off + bpp <= cleaned.data.len() && src_off + bpp <= img.data.len() {
                        for c in 0..bpp {
                            let bg = img.data[src_off + c].max(230);
                            cleaned.data[dst_off + c] = bg;
                        }
                    }
                }
            }
        }
    }
    Ok(cleaned)
}

/// Extracts structured tables from `ruled_grids` and remaining borderless tabular `OcrLine`s.
pub fn extract_tables_from_page(
    lines: &[OcrLine],
    ruled_grids: &[DetectedTableGrid],
    rtl: bool,
    config: &TableConfig,
    cancel: &CancelToken,
) -> DocIntelResult<TableExtractionResult> {
    cancel.check("table_extract_start")?;
    config.validate()?;

    let mut tables = Vec::new();
    let mut consumed = BTreeSet::new();
    let mut tbl_seq = 0usize;

    // 1. Populate ruled pixel-grid tables with resolved merged cell spans.
    for grid in ruled_grids {
        if tables.len() >= config.max_tables_per_page {
            break;
        }
        let table = populate_ruled_grid(grid, lines, rtl, tbl_seq, &mut consumed)?;
        tbl_seq += 1;
        tables.push(table);
    }

    // 2. Detect borderless whitespace-aligned tables from non-consumed OCR lines.
    if tables.len() < config.max_tables_per_page {
        let remaining: Vec<(usize, &OcrLine)> = lines
            .iter()
            .enumerate()
            .filter(|(idx, _)| !consumed.contains(idx))
            .collect();
        let mut figure_caption_boxes: Vec<NormalizedBBox> = Vec::new();
        let mut table_caption_boxes: Vec<NormalizedBBox> = Vec::new();
        for l in lines {
            let lower = l.text.trim_start().to_ascii_lowercase();
            if lower.starts_with("figure ")
                || lower.starts_with("fig. ")
                || lower.starts_with("diagram ")
                || lower.starts_with("chart ")
            {
                figure_caption_boxes.push(l.bbox);
            } else if lower.starts_with("table ") {
                table_caption_boxes.push(l.bbox);
            }
        }
        let mut borderless_consumed = BTreeSet::new();
        let borderless =
            detect_borderless_tables(&remaining, rtl, config, tbl_seq, &mut borderless_consumed)?;
        for t in borderless {
            if tables.len() >= config.max_tables_per_page {
                break;
            }
            let near_fig_cap = figure_caption_boxes.iter().any(|cap| {
                cap.y0 >= t.bbox.y1 - 0.015
                    && cap.y0 <= t.bbox.y1 + 0.16
                    && cap.x1 >= t.bbox.x0 - 0.25
                    && cap.x0 <= t.bbox.x1 + 0.25
            });
            let near_tbl_cap = table_caption_boxes.iter().any(|cap| {
                (cap.y0 >= t.bbox.y1 - 0.02 && cap.y0 <= t.bbox.y1 + 0.12)
                    || (cap.y1 <= t.bbox.y0 + 0.02 && cap.y1 >= t.bbox.y0 - 0.12)
            });
            if (near_fig_cap && !near_tbl_cap) || table_has_inter_cell_arrows(&t, lines) {
                continue;
            }
            for &li in &borderless_consumed {
                let lb = lines[li].bbox;
                if lb.iou(&t.bbox) > 0.0
                    || (lb.y0 >= t.bbox.y0 - 0.005
                        && lb.y1 <= t.bbox.y1 + 0.005
                        && lb.x0 >= t.bbox.x0 - 0.005
                        && lb.x1 <= t.bbox.x1 + 0.005)
                {
                    consumed.insert(li);
                }
            }
            tables.push(t);
        }
    }

    Ok(TableExtractionResult {
        tables,
        consumed_line_indices: consumed,
        block_kind_hint: OcrBlockKind::TableCell,
    })
}

struct CellRect {
    row: usize,
    col: usize,
    row_span: usize,
    col_span: usize,
    bbox: NormalizedBBox,
    right_is_outer: bool,
    bottom_is_outer: bool,
}

fn build_explicit_cell_rects(grid: &DetectedTableGrid) -> DocIntelResult<Vec<CellRect>> {
    let rows = grid.row_edges.len().saturating_sub(1);
    let cols = grid.col_edges.len().saturating_sub(1);
    let row_y = &grid.row_edges;
    let col_x = &grid.col_edges;
    let mut visited = vec![vec![false; cols]; rows];
    let mut rects = Vec::new();

    for r in 0..rows {
        for c in 0..cols {
            if visited[r][c] {
                continue;
            }

            let mut col_span = 1usize;
            while c + col_span < cols && !grid.internal_v_dividers[r][c + col_span - 1] {
                col_span += 1;
            }

            let mut row_span = 1usize;
            while r + row_span < rows {
                let h_absent_across_span =
                    (c..c + col_span).all(|cc| !grid.internal_h_dividers[r + row_span - 1][cc]);
                if h_absent_across_span {
                    row_span += 1;
                } else {
                    break;
                }
            }

            for rr in visited.iter_mut().skip(r).take(row_span) {
                for flag in rr.iter_mut().skip(c).take(col_span) {
                    *flag = true;
                }
            }

            let bbox =
                NormalizedBBox::new(col_x[c], row_y[r], col_x[c + col_span], row_y[r + row_span])?;
            rects.push(CellRect {
                row: r,
                col: c,
                row_span,
                col_span,
                bbox,
                right_is_outer: c + col_span == cols,
                bottom_is_outer: r + row_span == rows,
            });
        }
    }
    Ok(rects)
}

fn assign_span_to_cell_rect(
    span_bbox: &NormalizedBBox,
    cells: &[CellRect],
    tol_x: f32,
    tol_y: f32,
) -> Option<usize> {
    let cx = (span_bbox.x0 + span_bbox.x1) * 0.5;
    let cy = (span_bbox.y0 + span_bbox.y1) * 0.5;

    // 1. Strict interior containment check using half-open internal borders so spans never
    //    duplicate across adjacent cells on shared edges.
    for (idx, cell) in cells.iter().enumerate() {
        let in_x = cx >= cell.bbox.x0
            && if cell.right_is_outer {
                cx <= cell.bbox.x1
            } else {
                cx < cell.bbox.x1
            };
        let in_y = cy >= cell.bbox.y0
            && if cell.bottom_is_outer {
                cy <= cell.bbox.y1
            } else {
                cy < cell.bbox.y1
            };
        if in_x && in_y {
            return Some(idx);
        }
    }

    // 2. Fallback ONLY for spans straddling a ruling line within a `2 px` tolerance: pick the
    //    single nearest cell rectangle whose ruling edge the span crosses.
    let mut best: Option<(usize, f32)> = None;
    for (idx, cell) in cells.iter().enumerate() {
        let straddles_cell_edge = span_bbox.x0 <= cell.bbox.x1 + tol_x
            && span_bbox.x1 >= cell.bbox.x0 - tol_x
            && span_bbox.y0 <= cell.bbox.y1 + tol_y
            && span_bbox.y1 >= cell.bbox.y0 - tol_y;
        if !straddles_cell_edge {
            continue;
        }
        let dx = if cx < cell.bbox.x0 {
            cell.bbox.x0 - cx
        } else if cx > cell.bbox.x1 {
            cx - cell.bbox.x1
        } else {
            0.0
        };
        let dy = if cy < cell.bbox.y0 {
            cell.bbox.y0 - cy
        } else if cy > cell.bbox.y1 {
            cy - cell.bbox.y1
        } else {
            0.0
        };
        if dx <= tol_x && dy <= tol_y {
            let nx = dx / tol_x.max(1e-6);
            let ny = dy / tol_y.max(1e-6);
            let dist_sq = nx * nx + ny * ny;
            if best.is_none_or(|(_, best_d)| dist_sq < best_d) {
                best = Some((idx, dist_sq));
            }
        }
    }
    best.map(|(idx, _)| idx)
}

fn join_cell_wrapped_words(words: &[OcrWord]) -> String {
    let mut out = String::new();
    let mut prev_y: Option<f32> = None;
    let mut prev_h: f32 = 0.0;

    for w in words {
        let token = w.text.trim();
        if token.is_empty() {
            continue;
        }
        let cur_y = word_center_y(w);
        let cur_h = w.bbox.height();
        let wrapped_new_line = prev_y.is_some_and(|py| {
            let tol = ((prev_h + cur_h) * 0.25).max(0.005);
            (cur_y - py).abs() > tol
        });

        if !out.is_empty() {
            let join_tight_hyphen = wrapped_new_line && {
                let mut rev = out.chars().rev();
                let last = rev.next();
                let before = rev.next();
                let next_first = token.chars().next();
                last == Some('-')
                    && before.is_some_and(|c| c.is_alphanumeric())
                    && next_first.is_some_and(|c| c.is_alphanumeric())
            };
            if !join_tight_hyphen {
                out.push(' ');
            }
        }
        out.push_str(token);
        prev_y = Some(cur_y);
        prev_h = cur_h;
    }
    out
}

fn populate_ruled_grid(
    grid: &DetectedTableGrid,
    lines: &[OcrLine],
    rtl: bool,
    tbl_idx: usize,
    consumed: &mut BTreeSet<usize>,
) -> DocIntelResult<ExtractedTable> {
    let rows = grid.row_edges.len() - 1;
    let cols = grid.col_edges.len() - 1;
    let cell_rects = build_explicit_cell_rects(grid)?;
    let (tol_x, tol_y) = match grid.image_size_px {
        (w, h) if w > 0 && h > 0 => (2.0 / (w as f32), 2.0 / (h as f32)),
        _ => (2.0 / 800.0, 2.0 / 1000.0),
    };

    let mut per_cell_words: Vec<Vec<OcrWord>> = vec![Vec::new(); cell_rects.len()];
    for (line_idx, line) in lines.iter().enumerate() {
        if line.words.is_empty() {
            let trimmed = line.text.trim();
            if !trimmed.is_empty() {
                if let Some(cell_idx) =
                    assign_span_to_cell_rect(&line.bbox, &cell_rects, tol_x, tol_y)
                {
                    per_cell_words[cell_idx].push(OcrWord {
                        text: trimmed.to_string(),
                        bbox: line.bbox,
                        confidence: line.confidence,
                        uncertain: line.uncertain,
                        handwriting_suspected: false,
                        provenance: Provenance::RecoveredOcr,
                    });
                    consumed.insert(line_idx);
                }
            }
            continue;
        }

        let mut hit_any = false;
        for w in &line.words {
            if let Some(cell_idx) = assign_span_to_cell_rect(&w.bbox, &cell_rects, tol_x, tol_y) {
                per_cell_words[cell_idx].push(w.clone());
                hit_any = true;
            }
        }
        if hit_any {
            consumed.insert(line_idx);
        }
    }

    let mut cells = Vec::with_capacity(cell_rects.len());
    let mut conf_sum = 0.0f64;
    let mut conf_count = 0u32;

    for (rect, mut cell_words) in cell_rects.into_iter().zip(per_cell_words) {
        sort_words_in_cell_reading_order(&mut cell_words, rtl);
        let cell_text = join_cell_wrapped_words(&cell_words);

        let (cell_conf, cell_uncertain) = if cell_words.is_empty() {
            (Confidence::new(1.0)?, false)
        } else {
            let sum = cell_words
                .iter()
                .map(|w| f64::from(w.confidence.value()))
                .sum::<f64>();
            let avg = sum / (cell_words.len() as f64);
            conf_sum += avg;
            conf_count += 1;
            (
                Confidence::new(avg.clamp(0.0, 1.0) as f32)?,
                cell_words.iter().any(|w| w.uncertain),
            )
        };

        cells.push(ExtractedTableCell {
            row: u32::try_from(rect.row).unwrap_or(u32::MAX),
            col: u32::try_from(rect.col).unwrap_or(u32::MAX),
            row_span: u32::try_from(rect.row_span).unwrap_or(1),
            col_span: u32::try_from(rect.col_span).unwrap_or(1),
            is_header: rect.row == 0,
            bbox: rect.bbox,
            text: cell_text,
            words: cell_words,
            confidence: cell_conf,
            uncertain: cell_uncertain,
        });
    }

    let tbl_conf = if conf_count == 0 {
        Confidence::new(1.0)?
    } else {
        Confidence::new((conf_sum / f64::from(conf_count)).clamp(0.0, 1.0) as f32)?
    };

    Ok(ExtractedTable {
        table_id: format!("tbl_{tbl_idx}"),
        bbox: grid.bbox,
        rows: u32::try_from(rows).unwrap_or(u32::MAX),
        cols: u32::try_from(cols).unwrap_or(u32::MAX),
        has_borders: true,
        has_explicit_borders: true,
        header_fill_rgb: grid.header_fill_rgb,
        row_y: grid.row_edges.clone(),
        col_x: grid.col_edges.clone(),
        has_header_row: rows >= 2,
        cells,
        confidence: tbl_conf,
        provenance: Provenance::RecoveredOcr,
    })
}

#[derive(Debug, Clone)]
struct CellCluster {
    bbox: NormalizedBBox,
    words: Vec<OcrWord>,
    text: String,
    source_line_indices: Vec<usize>,
}

#[derive(Debug, Clone)]
struct TabularRow {
    y0: f32,
    y1: f32,
    clusters: Vec<CellCluster>,
    was_single_line_multi_cluster: bool,
}

fn detect_borderless_tables(
    lines: &[(usize, &OcrLine)],
    rtl: bool,
    config: &TableConfig,
    start_tbl_idx: usize,
    consumed: &mut BTreeSet<usize>,
) -> DocIntelResult<Vec<ExtractedTable>> {
    if lines.is_empty() {
        return Ok(Vec::new());
    }

    let mut sorted_lines = lines.to_vec();
    sorted_lines.sort_by(|(_, a), (_, b)| {
        let ay = (a.bbox.y0 + a.bbox.y1) * 0.5;
        let by = (b.bbox.y0 + b.bbox.y1) * 0.5;
        ay.total_cmp(&by)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    // Group co-planar lines into visual horizontal bands, splitting wide inline gaps cleanly.
    let mut rows: Vec<TabularRow> = Vec::new();
    let mut i = 0usize;
    while i < sorted_lines.len() {
        let (_, anchor) = sorted_lines[i];
        let ay = (anchor.bbox.y0 + anchor.bbox.y1) * 0.5;
        let tol = (anchor.bbox.height() * 0.45).max(0.008);

        let mut band_clusters: Vec<CellCluster> = Vec::new();
        let mut band_y0 = anchor.bbox.y0;
        let mut band_y1 = anchor.bbox.y1;
        let mut inline_multi = false;
        let mut coplanar_line_count = 0usize;

        while i < sorted_lines.len() {
            let (orig_idx, l) = sorted_lines[i];
            let ly = (l.bbox.y0 + l.bbox.y1) * 0.5;
            if (ly - ay).abs() > tol {
                break;
            }
            coplanar_line_count += 1;
            band_y0 = band_y0.min(l.bbox.y0);
            band_y1 = band_y1.max(l.bbox.y1);

            let inline_gap = config.min_cell_gap_frac.max(0.055);
            let line_clusters = split_line_into_spaced_clusters(orig_idx, l, inline_gap)?;
            if coplanar_line_count == 1 && line_clusters.len() >= 2 {
                inline_multi = true;
            }
            band_clusters.extend(line_clusters);
            i += 1;
        }

        band_clusters.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        rows.push(TabularRow {
            y0: band_y0,
            y1: band_y1,
            clusters: band_clusters,
            was_single_line_multi_cluster: inline_multi,
        });
    }

    let mut out = Vec::new();
    let mut r_idx = 0usize;
    let mut tbl_seq = start_tbl_idx;

    while r_idx < rows.len() {
        let row = &rows[r_idx];
        let qualifies_start = (row.was_single_line_multi_cluster && row.clusters.len() >= 2)
            || row.clusters.len() >= config.min_borderless_cols_separate_lines;
        if !qualifies_start {
            r_idx += 1;
            continue;
        }

        let mut end = r_idx + 1;
        while end < rows.len() {
            let prev = &rows[end - 1];
            let curr = &rows[end];
            let row_h = (prev.y1 - prev.y0).max(0.01);
            let gap = curr.y0 - prev.y1;
            let same_table_band = curr.clusters.len() >= 2
                && gap <= row_h * 1.4
                && clusters_share_columns(&rows[r_idx].clusters, &curr.clusters);
            if same_table_band {
                end += 1;
            } else {
                break;
            }
        }

        if end - r_idx >= config.min_borderless_rows
            && !looks_like_two_column_prose(&rows[r_idx..end])
            && !looks_like_inline_prose_split(&rows[r_idx..end])
            && !looks_like_flowchart_or_arrow_rows(&rows[r_idx..end])
        {
            if let Some(tbl) = build_borderless_table(&rows[r_idx..end], rtl, tbl_seq, consumed)? {
                tbl_seq += 1;
                out.push(tbl);
            }
            r_idx = end;
        } else {
            r_idx += 1;
        }
    }

    Ok(out)
}

fn split_line_into_spaced_clusters(
    orig_line_idx: usize,
    line: &OcrLine,
    min_gap: f32,
) -> DocIntelResult<Vec<CellCluster>> {
    if line.words.is_empty() {
        return Ok(vec![CellCluster {
            bbox: line.bbox,
            words: Vec::new(),
            text: line.text.clone(),
            source_line_indices: vec![orig_line_idx],
        }]);
    }

    let mut words = line.words.clone();
    words.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));

    let mut groups: Vec<Vec<OcrWord>> = vec![vec![words[0].clone()]];
    for w in words.into_iter().skip(1) {
        let last_grp = &groups[groups.len() - 1];
        let prev_x1 = last_grp.iter().map(|pw| pw.bbox.x1).fold(0.0f32, f32::max);
        if w.bbox.x0 - prev_x1 >= min_gap {
            groups.push(vec![w]);
        } else if let Some(last_mut) = groups.last_mut() {
            last_mut.push(w);
        }
    }

    let mut clusters = Vec::with_capacity(groups.len());
    for grp in groups {
        let mut x0 = 1.0f32;
        let mut y0 = 1.0f32;
        let mut x1 = 0.0f32;
        let mut y1 = 0.0f32;
        let mut parts = Vec::with_capacity(grp.len());
        for w in &grp {
            x0 = x0.min(w.bbox.x0);
            y0 = y0.min(w.bbox.y0);
            x1 = x1.max(w.bbox.x1);
            y1 = y1.max(w.bbox.y1);
            parts.push(w.text.as_str());
        }
        let text = parts.join(" ");
        clusters.push(CellCluster {
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            words: grp,
            text,
            source_line_indices: vec![orig_line_idx],
        });
    }
    Ok(clusters)
}

fn clusters_share_columns(ref_clusters: &[CellCluster], cand: &[CellCluster]) -> bool {
    let mut hits = 0usize;
    for c in cand {
        let cx = (c.bbox.x0 + c.bbox.x1) * 0.5;
        let aligned = ref_clusters.iter().any(|rc| {
            (cx >= rc.bbox.x0 - 0.04 && cx <= rc.bbox.x1 + 0.04)
                || rc.bbox.x0.min(c.bbox.x1) < rc.bbox.x1.max(c.bbox.x0)
                    && ((rc.bbox.x0 + rc.bbox.x1) * 0.5 - cx).abs() <= 0.08
        });
        if aligned {
            hits += 1;
        }
    }
    hits >= cand.len().min(ref_clusters.len()).max(2)
}

/// Rejects true two-column body prose (long sentence-width coplanar columns with no inline tab
/// splits) so multi-column articles are routed cleanly through XY-cut prose layout.
fn looks_like_two_column_prose(rows: &[TabularRow]) -> bool {
    if rows.is_empty() {
        return false;
    }
    let all_two_col = rows
        .iter()
        .all(|r| !r.was_single_line_multi_cluster && r.clusters.len() == 2);
    if !all_two_col {
        return false;
    }
    let mut total_words = 0usize;
    let mut wide_clusters = 0usize;
    let total_clusters = rows.len() * 2;
    for r in rows {
        for c in &r.clusters {
            total_words += c.text.split_whitespace().count();
            if c.bbox.width() >= 0.30 {
                wide_clusters += 1;
            }
        }
    }
    (total_words as f32 / total_clusters as f32) >= 5.0 || wide_clusters * 2 >= total_clusters
}

/// Rejects false-positive borderless tables formed when single-line prose paragraphs experience
/// OCR spacing gaps or skipped words (`"can perform | tasks that typically require | human..."`).
fn looks_like_inline_prose_split(rows: &[TabularRow]) -> bool {
    if rows.is_empty() {
        return false;
    }
    let multi_inline_rows = rows
        .iter()
        .filter(|r| r.was_single_line_multi_cluster)
        .count();
    if multi_inline_rows * 2 < rows.len() {
        return false;
    }

    let mut total_cells = 0usize;
    let mut prose_phrase_cells = 0usize;
    let mut short_code_or_num_cells = 0usize;
    let mut max_words_in_cell = 0usize;
    for r in rows {
        for c in &r.clusters {
            total_cells += 1;
            let t = c.text.trim();
            let wc = t.split_whitespace().count();
            max_words_in_cell = max_words_in_cell.max(wc);
            let has_digit_or_sym = t
                .chars()
                .any(|ch| ch.is_ascii_digit() || matches!(ch, '$' | '%' | '€' | '£'));
            let all_alpha_words = t
                .split_whitespace()
                .all(|w| w.chars().any(|ch| ch.is_ascii_alphabetic()));
            if wc >= 3 && all_alpha_words && !has_digit_or_sym {
                prose_phrase_cells += 1;
            }
            if wc <= 2 || has_digit_or_sym {
                short_code_or_num_cells += 1;
            }
        }
    }

    // Flowing prose lines split across OCR gaps have multi-word purely-alphabetic phrases per slice
    // and lack numeric/short tabular cell dominance.
    (prose_phrase_cells >= 2 && prose_phrase_cells * 3 >= total_cells)
        || (max_words_in_cell >= 4 && short_code_or_num_cells * 2 < total_cells)
}

/// Returns `true` when any text token indicates an arrow/connector glyph (`→`, `->`, etc.).
#[must_use]
pub fn text_contains_diagram_arrow(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed.chars().any(|c| {
        matches!(
            c,
            '→' | '←'
                | '↑'
                | '↓'
                | '↔'
                | '↕'
                | '⇒'
                | '⇐'
                | '⇔'
                | '⟶'
                | '⟵'
                | '➜'
                | '➤'
        )
    }) || trimmed.contains("->")
        || trimmed.contains("<-")
        || trimmed.contains("-->")
        || trimmed.contains("<--")
}

/// Returns `true` when an extracted table contains inter-cell arrow glyphs or is spanned by
/// neighboring OCR connector arrows (`20.2.1`).
#[must_use]
pub fn table_has_inter_cell_arrows(table: &ExtractedTable, page_lines: &[OcrLine]) -> bool {
    if table
        .cells
        .iter()
        .any(|c| text_contains_diagram_arrow(&c.text))
    {
        return true;
    }
    page_lines.iter().any(|ln| {
        ln.bbox.y0 >= table.bbox.y0 - 0.015
            && ln.bbox.y1 <= table.bbox.y1 + 0.015
            && ln.bbox.x0 >= table.bbox.x0 - 0.02
            && ln.bbox.x1 <= table.bbox.x1 + 0.02
            && text_contains_diagram_arrow(&ln.text)
    })
}

fn looks_like_flowchart_or_arrow_rows(rows: &[TabularRow]) -> bool {
    if rows.is_empty() {
        return false;
    }
    let mut bullet_cells_in_non_first_cols = 0usize;
    let mut arrow_hits = 0usize;
    for r in rows {
        for (c_idx, c) in r.clusters.iter().enumerate() {
            let trimmed = c.text.trim_start();
            if text_contains_diagram_arrow(trimmed) {
                arrow_hits += 1;
            }
            if c_idx > 0
                && (trimmed.starts_with("• ") || trimmed.starts_with("- ") || trimmed == "•")
            {
                bullet_cells_in_non_first_cols += 1;
            }
        }
    }
    if arrow_hits > 0 || bullet_cells_in_non_first_cols >= 2 {
        return true;
    }

    // Verify column-lane consistency across >= 2 aligned rows: flowchart nodes with
    // ragged alternating counts or weak X-lane alignment (`< 65%`) fail strict table rules.
    let ref_clusters = &rows[0].clusters;
    let mut total_cands = 0usize;
    let mut well_aligned = 0usize;
    for r in rows.iter().skip(1) {
        for c in &r.clusters {
            total_cands += 1;
            let cx = (c.bbox.x0 + c.bbox.x1) * 0.5;
            let aligned = ref_clusters.iter().any(|rc| {
                let ov = (rc.bbox.x1.min(c.bbox.x1) - rc.bbox.x0.max(c.bbox.x0)).max(0.0);
                let min_w = rc.bbox.width().min(c.bbox.width()).max(1e-4);
                (ov / min_w) >= 0.35 || (cx >= rc.bbox.x0 - 0.025 && cx <= rc.bbox.x1 + 0.025)
            });
            if aligned {
                well_aligned += 1;
            }
        }
    }
    total_cands > 0 && well_aligned * 100 < total_cands * 65
}

fn build_borderless_table(
    rows: &[TabularRow],
    rtl: bool,
    tbl_idx: usize,
    consumed: &mut BTreeSet<usize>,
) -> DocIntelResult<Option<ExtractedTable>> {
    // Derive canonical horizontal column lanes `[x0, x1]` from cluster X intervals across rows.
    let mut col_lanes: Vec<(f32, f32)> = Vec::new();
    for row in rows {
        for cl in &row.clusters {
            let mut matched = None;
            let cl_mid = (cl.bbox.x0 + cl.bbox.x1) * 0.5;
            for (idx, lane) in col_lanes.iter_mut().enumerate() {
                let overlap = lane.1.min(cl.bbox.x1) - lane.0.max(cl.bbox.x0);
                let lane_mid = (lane.0 + lane.1) * 0.5;
                if overlap > 0.0 || (cl_mid - lane_mid).abs() <= 0.05 {
                    lane.0 = lane.0.min(cl.bbox.x0);
                    lane.1 = lane.1.max(cl.bbox.x1);
                    matched = Some(idx);
                    break;
                }
            }
            if matched.is_none() {
                col_lanes.push((cl.bbox.x0, cl.bbox.x1));
            }
        }
    }

    if col_lanes.len() < 2 {
        return Ok(None);
    }
    col_lanes.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Clamp touching or overlapping adjacent column lanes cleanly at their midpoint so table
    // column bboxes never intersect and each cluster maps to exactly one lane.
    for idx in 0..col_lanes.len().saturating_sub(1) {
        if col_lanes[idx].1 > col_lanes[idx + 1].0 {
            let mid = ((col_lanes[idx].1 + col_lanes[idx + 1].0) * 0.5).clamp(
                col_lanes[idx].0 + 0.002,
                (col_lanes[idx + 1].1 - 0.002).max(col_lanes[idx].0 + 0.002),
            );
            col_lanes[idx].1 = mid;
            col_lanes[idx + 1].0 = mid;
        }
    }
    if rtl {
        col_lanes.reverse();
    }

    let num_rows = rows.len();
    let num_cols = col_lanes.len();
    let mut cells = Vec::with_capacity(num_rows * num_cols);
    let mut tbl_x0 = 1.0f32;
    let mut tbl_y0 = 1.0f32;
    let mut tbl_x1 = 0.0f32;
    let mut tbl_y1 = 0.0f32;
    let mut conf_sum = 0.0f64;
    let mut conf_cnt = 0u32;

    for (r_idx, row) in rows.iter().enumerate() {
        tbl_y0 = tbl_y0.min(row.y0);
        tbl_y1 = tbl_y1.max(row.y1);

        // Pre-assign every cluster in this row to its single best column lane (nearest midpoint / max overlap).
        let mut per_col: Vec<Vec<&CellCluster>> = vec![Vec::new(); num_cols];
        for cl in &row.clusters {
            let cl_mid = (cl.bbox.x0 + cl.bbox.x1) * 0.5;
            let best_col = col_lanes
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    let ov_a = (a.1.min(cl.bbox.x1) - a.0.max(cl.bbox.x0)).max(0.0);
                    let ov_b = (b.1.min(cl.bbox.x1) - b.0.max(cl.bbox.x0)).max(0.0);
                    let da = ((a.0 + a.1) * 0.5 - cl_mid).abs();
                    let db = ((b.0 + b.1) * 0.5 - cl_mid).abs();
                    ov_b.total_cmp(&ov_a).then_with(|| da.total_cmp(&db))
                })
                .map(|(idx, _)| idx)
                .unwrap_or(0);
            per_col[best_col].push(cl);
        }

        for (c_idx, &(lx0, lx1)) in col_lanes.iter().enumerate() {
            tbl_x0 = tbl_x0.min(lx0);
            tbl_x1 = tbl_x1.max(lx1);

            let mut matched_clusters = std::mem::take(&mut per_col[c_idx]);
            matched_clusters.sort_by(|a, b| {
                if rtl {
                    b.bbox.x1.total_cmp(&a.bbox.x1)
                } else {
                    a.bbox.x0.total_cmp(&b.bbox.x0)
                }
            });

            let mut cell_words = Vec::new();
            let mut text_parts = Vec::new();
            for cl in matched_clusters {
                for &li in &cl.source_line_indices {
                    consumed.insert(li);
                }
                cell_words.extend(cl.words.iter().cloned());
                if !cl.text.trim().is_empty() {
                    text_parts.push(cl.text.as_str());
                }
            }

            let cell_bbox = NormalizedBBox::new(
                lx0,
                row.y0,
                lx1.max(lx0 + 0.002),
                row.y1.max(row.y0 + 0.002),
            )?;
            let (cell_conf, uncertain) = if cell_words.is_empty() {
                (Confidence::new(1.0)?, false)
            } else {
                let avg = cell_words
                    .iter()
                    .map(|w| f64::from(w.confidence.value()))
                    .sum::<f64>()
                    / (cell_words.len() as f64);
                conf_sum += avg;
                conf_cnt += 1;
                (
                    Confidence::new(avg.clamp(0.0, 1.0) as f32)?,
                    cell_words.iter().any(|w| w.uncertain),
                )
            };

            cells.push(ExtractedTableCell {
                row: u32::try_from(r_idx).unwrap_or(u32::MAX),
                col: u32::try_from(c_idx).unwrap_or(u32::MAX),
                row_span: 1,
                col_span: 1,
                is_header: r_idx == 0,
                bbox: cell_bbox,
                text: text_parts.join(" "),
                words: cell_words,
                confidence: cell_conf,
                uncertain,
            });
        }
    }

    let tbl_bbox = NormalizedBBox::new(tbl_x0, tbl_y0, tbl_x1, tbl_y1)?;
    let tbl_conf = if conf_cnt == 0 {
        Confidence::new(1.0)?
    } else {
        Confidence::new((conf_sum / f64::from(conf_cnt)).clamp(0.0, 1.0) as f32)?
    };

    Ok(Some(ExtractedTable {
        table_id: format!("tbl_{tbl_idx}"),
        bbox: tbl_bbox,
        rows: u32::try_from(num_rows).unwrap_or(u32::MAX),
        cols: u32::try_from(num_cols).unwrap_or(u32::MAX),
        has_borders: false,
        has_explicit_borders: false,
        header_fill_rgb: None,
        row_y: Vec::new(),
        col_x: Vec::new(),
        has_header_row: num_rows >= 2,
        cells,
        confidence: tbl_conf,
        provenance: Provenance::RecoveredOcr,
    }))
}

fn push_csv_field(out: &mut String, field: &str) {
    let needs_quote =
        field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r');
    if !needs_quote {
        out.push_str(field);
        return;
    }
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push('"');
        }
        out.push(ch);
    }
    out.push('"');
}

fn word_center_y(word: &OcrWord) -> f32 {
    (word.bbox.y0 + word.bbox.y1) * 0.5
}

fn compare_word_horizontal(a: &OcrWord, b: &OcrWord, rtl: bool) -> std::cmp::Ordering {
    if rtl {
        b.bbox.x1.total_cmp(&a.bbox.x1)
    } else {
        a.bbox.x0.total_cmp(&b.bbox.x0)
    }
}

fn sort_words_in_cell_reading_order(words: &mut [OcrWord], rtl: bool) {
    if words.len() <= 1 {
        return;
    }

    words.sort_by(|a, b| {
        word_center_y(a)
            .total_cmp(&word_center_y(b))
            .then_with(|| compare_word_horizontal(a, b, rtl))
            .then_with(|| a.text.cmp(&b.text))
    });

    let mut row_start = 0usize;
    let mut anchor_y = word_center_y(&words[0]);
    let mut anchor_h = words[0].bbox.height();

    for i in 1..words.len() {
        let cur_y = word_center_y(&words[i]);
        let tol = ((anchor_h + words[i].bbox.height()) * 0.25).max(0.005);
        if (cur_y - anchor_y).abs() > tol {
            words[row_start..i].sort_by(|a, b| {
                compare_word_horizontal(a, b, rtl)
                    .then_with(|| word_center_y(a).total_cmp(&word_center_y(b)))
                    .then_with(|| a.text.cmp(&b.text))
            });
            row_start = i;
            anchor_y = cur_y;
            anchor_h = words[i].bbox.height();
        }
    }

    words[row_start..].sort_by(|a, b| {
        compare_word_horizontal(a, b, rtl)
            .then_with(|| word_center_y(a).total_cmp(&word_center_y(b)))
            .then_with(|| a.text.cmp(&b.text))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_image::PixelFormat;

    fn mk_word(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        conf: f32,
    ) -> DocIntelResult<OcrWord> {
        Ok(OcrWord {
            text: text.to_string(),
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            confidence: Confidence::new(conf)?,
            uncertain: conf < 0.70,
            handwriting_suspected: false,
            provenance: Provenance::RecoveredOcr,
        })
    }

    fn mk_line_words(words: Vec<OcrWord>) -> DocIntelResult<OcrLine> {
        let mut x0 = 1.0f32;
        let mut y0 = 1.0f32;
        let mut x1 = 0.0f32;
        let mut y1 = 0.0f32;
        let mut parts = Vec::new();
        for w in &words {
            x0 = x0.min(w.bbox.x0);
            y0 = y0.min(w.bbox.y0);
            x1 = x1.max(w.bbox.x1);
            y1 = y1.max(w.bbox.y1);
            parts.push(w.text.as_str());
        }
        Ok(OcrLine {
            text: parts.join(" "),
            words,
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            confidence: Confidence::new(0.95)?,
            reading_order: 0,
            uncertain: false,
        })
    }

    fn draw_rect_line(buf: &mut [u8], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                let off = (y * w + x) * 3;
                buf[off] = 10;
                buf[off + 1] = 10;
                buf[off + 2] = 10;
            }
        }
    }

    #[test]
    fn ruled_table_with_merged_header_exports_exact_grid_csv_json_and_ir() -> DocIntelResult<()> {
        // Render 240x180 page with 3 rows x 3 cols ruled grid where row 0 cols 1..=2 merge (`col_span=2`):
        // x lines at: 20, 90, 155, 220; y lines at: 20, 60, 105, 150.
        // Internal divider at x=155 starts at y=60 (absent in row 0 -> merged col_span=2!).
        let w = 240u32;
        let h = 180u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for &y in &[20usize, 60, 105, 150] {
            draw_rect_line(&mut rgb, w as usize, 20, y, 220, y + 1);
        }
        draw_rect_line(&mut rgb, w as usize, 20, 20, 21, 151);
        draw_rect_line(&mut rgb, w as usize, 90, 20, 91, 151);
        draw_rect_line(&mut rgb, w as usize, 155, 60, 156, 151); // spans rows 1..=2 only!
        draw_rect_line(&mut rgb, w as usize, 220, 20, 221, 151);

        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let cancel = CancelToken::new();
        let grids = detect_ruled_table_grids(&img, &TableConfig::default(), &cancel)?;
        assert_eq!(grids.len(), 1);
        assert_eq!(grids[0].row_edges.len(), 4);
        assert_eq!(grids[0].col_edges.len(), 4);

        let ocr_lines = vec![
            mk_line_words(vec![mk_word(
                "Metric",
                30.0 / 240.0,
                32.0 / 180.0,
                75.0 / 240.0,
                48.0 / 180.0,
                0.96,
            )?])?,
            mk_line_words(vec![mk_word(
                "Totals",
                130.0 / 240.0,
                32.0 / 180.0,
                195.0 / 240.0,
                48.0 / 180.0,
                0.94,
            )?])?,
            mk_line_words(vec![mk_word(
                "Alpha, v1",
                30.0 / 240.0,
                74.0 / 180.0,
                82.0 / 240.0,
                90.0 / 180.0,
                0.95,
            )?])?,
            mk_line_words(vec![mk_word(
                "10",
                110.0 / 240.0,
                74.0 / 180.0,
                130.0 / 240.0,
                90.0 / 180.0,
                0.97,
            )?])?,
            mk_line_words(vec![mk_word(
                "20",
                175.0 / 240.0,
                74.0 / 180.0,
                195.0 / 240.0,
                90.0 / 180.0,
                0.92,
            )?])?,
            mk_line_words(vec![mk_word(
                "Note \"B\"",
                30.0 / 240.0,
                118.0 / 180.0,
                82.0 / 240.0,
                134.0 / 180.0,
                0.91,
            )?])?,
            mk_line_words(vec![mk_word(
                "30",
                175.0 / 240.0,
                118.0 / 180.0,
                195.0 / 240.0,
                134.0 / 180.0,
                0.62,
            )?])?,
        ];

        let extracted =
            extract_tables_from_page(&ocr_lines, &grids, false, &TableConfig::default(), &cancel)?;
        assert_eq!(extracted.tables.len(), 1);
        assert_eq!(extracted.consumed_line_indices.len(), 7);
        let tbl = &extracted.tables[0];
        assert!(tbl.has_borders);
        assert_eq!(tbl.rows, 3);
        assert_eq!(tbl.cols, 3);

        // Merged cell at (0, 1) spans col_span = 2.
        let hdr_merged = tbl
            .cells
            .iter()
            .find(|c| c.row == 0 && c.col == 1)
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing merged header cell"))?;
        assert_eq!(hdr_merged.col_span, 2);
        assert_eq!(hdr_merged.text, "Totals");

        // RFC-4180 CSV escaping for comma and quotes + empty cell (2, 1).
        let csv = tbl.to_csv();
        assert_eq!(
            csv,
            "Metric,Totals,\n\"Alpha, v1\",10,20\n\"Note \"\"B\"\"\",,30\n"
        );

        let json_str = tables_to_json_pretty(&extracted.tables)?;
        let parsed: serde_json::Value = serde_json::from_str(&json_str).map_err(|e| {
            DocIntelError::invalid_input("JSON", format!("invalid table JSON: {e}"))
        })?;
        assert_eq!(parsed[0]["rows"], 3);
        assert_eq!(parsed[0]["cols"], 3);
        assert_eq!(parsed[0]["records"][0]["Metric"], "Alpha, v1");
        assert_eq!(parsed[0]["records"][1]["Metric"], "Note \"B\"");

        // Bridges into canonical Stage 5 DocumentIr BlockKind::Table cleanly.
        let ir_block = tbl.to_ir_block(0);
        assert!(matches!(
            ir_block.kind,
            BlockKind::Table {
                rows: 3,
                cols: 3,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn borderless_tabular_rows_extract_without_false_positiving_two_column_prose(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        // 3-column borderless invoice table
        let table_lines = vec![
            mk_line_words(vec![
                mk_word("Item", 0.08, 0.10, 0.16, 0.13, 0.96)?,
                mk_word("Qty", 0.44, 0.10, 0.50, 0.13, 0.95)?,
                mk_word("Total", 0.78, 0.10, 0.88, 0.13, 0.94)?,
            ])?,
            mk_line_words(vec![
                mk_word("Scanner", 0.08, 0.15, 0.22, 0.18, 0.93)?,
                mk_word("2", 0.45, 0.15, 0.48, 0.18, 0.97)?,
                mk_word("$400", 0.78, 0.15, 0.87, 0.18, 0.92)?,
            ])?,
        ];

        let res =
            extract_tables_from_page(&table_lines, &[], false, &TableConfig::default(), &cancel)?;
        assert_eq!(res.tables.len(), 1);
        assert!(!res.tables[0].has_borders);
        assert_eq!(res.tables[0].rows, 2);
        assert_eq!(res.tables[0].cols, 3);
        assert_eq!(res.tables[0].to_csv(), "Item,Qty,Total\nScanner,2,$400\n");

        // Two-column prose lines (`Doc`, `206` in col 0 and `2026`, `620` in col 1) must NOT trigger
        // false-positive borderless table extraction.
        let two_col_prose = vec![
            mk_line_words(vec![mk_word("Doc", 0.06, 0.15, 0.16, 0.45, 0.95)?])?,
            mk_line_words(vec![mk_word("2026", 0.56, 0.15, 0.69, 0.45, 0.95)?])?,
            mk_line_words(vec![mk_word("206", 0.06, 0.57, 0.16, 0.87, 0.95)?])?,
            mk_line_words(vec![mk_word("620", 0.56, 0.57, 0.69, 0.87, 0.95)?])?,
        ];
        let prose_res =
            extract_tables_from_page(&two_col_prose, &[], false, &TableConfig::default(), &cancel)?;
        assert!(prose_res.tables.is_empty());

        // Guards: invalid config & cancelled token.
        let invalid = TableConfig {
            min_hline_width_frac: 1.5,
            ..TableConfig::default()
        };
        assert!(extract_tables_from_page(&[], &[], false, &invalid, &cancel).is_err());

        let cancel_now = CancelToken::new();
        cancel_now.cancel();
        assert!(
            extract_tables_from_page(&[], &[], false, &TableConfig::default(), &cancel_now)
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn two_column_sentence_prose_is_rejected_and_borderless_lanes_never_overlap(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();

        // 1. Two-column academic prose with coplanar long sentences (>= 5 words each side) must not
        //    be falsely converted into a 2-column borderless table.
        let academic_prose = vec![
            mk_line_words(vec![mk_word(
                "Transformers process tokens across stacked layers.",
                0.06,
                0.20,
                0.46,
                0.23,
                0.95,
            )?])?,
            mk_line_words(vec![mk_word(
                "Diffusion models iteratively refine noisy images.",
                0.54,
                0.20,
                0.94,
                0.23,
                0.95,
            )?])?,
            mk_line_words(vec![mk_word(
                "Self attention captures long range context well.",
                0.06,
                0.24,
                0.46,
                0.27,
                0.95,
            )?])?,
            mk_line_words(vec![mk_word(
                "Latent decoding reduces memory bandwidth requirements.",
                0.54,
                0.24,
                0.94,
                0.27,
                0.95,
            )?])?,
        ];
        let prose_tables = extract_tables_from_page(
            &academic_prose,
            &[],
            false,
            &TableConfig::default(),
            &cancel,
        )?;
        assert!(
            prose_tables.tables.is_empty(),
            "two-column sentence prose must stay prose, got {:?}",
            prose_tables.tables
        );

        // 2. Borderless table with slightly encroaching adjacent cell boundaries must partition lanes
        //    without any horizontal cell bbox overlap or text duplication.
        let tight_table = vec![
            mk_line_words(vec![
                mk_word("Metric", 0.08, 0.40, 0.25, 0.43, 0.96)?,
                mk_word("Train", 0.34, 0.40, 0.48, 0.43, 0.95)?,
                mk_word("Eval", 0.62, 0.40, 0.78, 0.43, 0.95)?,
            ])?,
            mk_line_words(vec![
                mk_word("Accuracy_Score_Long", 0.08, 0.45, 0.36, 0.48, 0.94)?,
                mk_word("98.4%", 0.38, 0.45, 0.50, 0.48, 0.96)?,
                mk_word("97.9%", 0.62, 0.45, 0.76, 0.48, 0.96)?,
            ])?,
        ];
        let tbl_res =
            extract_tables_from_page(&tight_table, &[], false, &TableConfig::default(), &cancel)?;
        assert_eq!(tbl_res.tables.len(), 1);
        let t = &tbl_res.tables[0];
        assert_eq!(t.cols, 3);
        for row in 0..t.rows {
            let mut row_cells: Vec<_> = t.cells.iter().filter(|c| c.row == row).collect();
            row_cells.sort_by_key(|c| c.col);
            for w in row_cells.windows(2) {
                assert!(
                    w[0].bbox.x1 <= w[1].bbox.x0 + 1e-5,
                    "table cells overlapped horizontally: {:?} vs {:?}",
                    w[0].bbox,
                    w[1].bbox
                );
            }
        }
        Ok(())
    }

    #[test]
    fn sort_words_in_cell_reading_order_handles_slanted_y_chains_without_panic(
    ) -> DocIntelResult<()> {
        let mut words = Vec::new();
        for i in 0..24usize {
            let y0 = 0.20 + (i as f32) * 0.003;
            let h = if i % 2 == 0 { 0.028 } else { 0.015 };
            let x0 = 0.10 + ((23 - i) as f32) * 0.03;
            words.push(mk_word(
                &format!("w{i}"),
                x0,
                y0,
                (x0 + 0.02).min(0.98),
                y0 + h,
                0.95,
            )?);
        }
        sort_words_in_cell_reading_order(&mut words, false);
        assert_eq!(words.len(), 24);
        sort_words_in_cell_reading_order(&mut words, true);
        assert_eq!(words.len(), 24);
        Ok(())
    }

    #[test]
    fn stage_20_2_1_rejects_arrow_linked_flowchart_boxes_and_keeps_contiguous_tables(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();

        // 1. Disconnected boxes linked by horizontal arrows (Page 10 Figure 1.6 style):
        //    no contiguous top/bottom spanning table perimeter + arrow connector at mid-Y -> MUST NOT detect ruled table!
        let w = 420u32;
        let h = 160u32;
        let mut flow_rgb = vec![248u8; (w * h * 3) as usize];
        // Three boxes at y = 40..100: [20..110], [155..245], [290..380]
        for &(bx0, bx1) in &[(20usize, 110usize), (155, 245), (290, 380)] {
            draw_rect_line(&mut flow_rgb, w as usize, bx0, 40, bx1, 42);
            draw_rect_line(&mut flow_rgb, w as usize, bx0, 98, bx1, 100);
            draw_rect_line(&mut flow_rgb, w as usize, bx0, 40, bx0 + 2, 100);
            draw_rect_line(&mut flow_rgb, w as usize, bx1 - 2, 40, bx1, 100);
        }
        // Horizontal connector arrows bridging gaps at mid-Y = 70
        draw_rect_line(&mut flow_rgb, w as usize, 110, 69, 155, 71);
        draw_rect_line(&mut flow_rgb, w as usize, 245, 69, 290, 71);
        let flow_img = ImageBuffer::new(w, h, PixelFormat::Rgb8, flow_rgb, None)?;
        let grids = detect_ruled_table_grids(&flow_img, &TableConfig::default(), &cancel)?;
        assert!(
            grids.is_empty(),
            "arrow-linked flowchart boxes without contiguous shared-vertex grid must not detect ruled table: {grids:?}"
        );

        // 2. Borderless OCR nodes containing inter-cell arrows (`->` / `→`) or scattered `•` box
        //    labels above Figure caption must yield 0 false tables.
        let arrow_lines = vec![
            mk_line_words(vec![
                mk_word("Requirements", 0.12, 0.34, 0.23, 0.37, 0.96)?,
                mk_word("->", 0.24, 0.34, 0.27, 0.37, 0.94)?,
                mk_word("Preparation", 0.30, 0.34, 0.42, 0.37, 0.96)?,
                mk_word("->", 0.44, 0.34, 0.47, 0.37, 0.94)?,
                mk_word("Development", 0.50, 0.34, 0.62, 0.37, 0.96)?,
            ])?,
            mk_line_words(vec![
                mk_word("Problem", 0.12, 0.38, 0.23, 0.41, 0.95)?,
                mk_word("•", 0.29, 0.38, 0.31, 0.41, 0.95)?,
                mk_word("Evaluation", 0.32, 0.38, 0.43, 0.41, 0.95)?,
                mk_word("•", 0.49, 0.38, 0.51, 0.41, 0.95)?,
                mk_word("Monitoring", 0.52, 0.38, 0.63, 0.41, 0.95)?,
            ])?,
            mk_line_words(vec![mk_word(
                "Figure 1.6: ML system design steps",
                0.30,
                0.44,
                0.60,
                0.47,
                0.98,
            )?])?,
        ];
        let arrow_res =
            extract_tables_from_page(&arrow_lines, &[], false, &TableConfig::default(), &cancel)?;
        assert!(
            arrow_res.tables.is_empty(),
            "arrow-linked / Figure-captioned flowchart nodes must emit 0 tables, got {:?}",
            arrow_res.tables
        );
        Ok(())
    }

    #[test]
    fn stage_24_1_1_page33_table_1_4_morphological_grid_and_header_fill() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        // Deterministic Page 33 Stream-A raster reproducing Table 1.4 (`2` cols x `10` rows)
        // on a shaded gray-paper book scan (`paper ~225..238`, shaded row 0 fill `~208, 208, 210`,
        // faint medium-gray ruling lines `~148..162`).
        let w = 600u32;
        let h = 840u32;
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let shade = ((x as f32 / w as f32) * 10.0) as u8;
                let paper = 236u8.saturating_sub(shade);
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = paper;
                rgb[off + 1] = paper;
                rgb[off + 2] = paper.saturating_sub(2);
            }
        }

        // Row boundaries (`10` rows -> `11` horizontal rules, spanning y = `0.070..0.440`):
        let row_edges_px: [u32; 11] = [59, 86, 114, 152, 186, 214, 244, 278, 308, 338, 370];
        let col_edges_px: [u32; 3] = [66, 204, 528];

        // Fill shaded header row 0 (`[59..86, 66..528]`) with warm light gray `~[208, 208, 206]`.
        for y in row_edges_px[0]..row_edges_px[1] {
            for x in col_edges_px[0]..col_edges_px[2] {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 208;
                rgb[off + 1] = 208;
                rgb[off + 2] = 206;
            }
        }

        // Paint dark foreground glyph blocks (luma < 180) inside header cells so median RGB must skip ink.
        for y in 66..79 {
            for x in (98..146).chain(328..410) {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 28;
                rgb[off + 1] = 28;
                rgb[off + 2] = 28;
            }
        }

        // Draw explicit medium-gray `1.5 px` border & interior rules (2-px stroke at `luma ~ 150`).
        for &ry in &row_edges_px {
            for dy in 0..2u32 {
                let y = (ry + dy).min(h - 1);
                for x in col_edges_px[0]..=col_edges_px[2] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 150;
                    rgb[off + 1] = 150;
                    rgb[off + 2] = 148;
                }
            }
        }
        for &cx in &col_edges_px {
            for y in row_edges_px[0]..=row_edges_px[10] {
                for dx in 0..2u32 {
                    let x = (cx + dx).min(w - 1);
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 150;
                    rgb[off + 1] = 150;
                    rgb[off + 2] = 148;
                }
            }
        }

        let stream_a = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let candidate_bbox = NormalizedBBox::new(0.10, 0.068, 0.89, 0.445)?;
        let grid = detect_table_grid_morphological_in_bbox(
            &stream_a,
            candidate_bbox,
            &TableConfig::default(),
            &cancel,
        )?
        .ok_or_else(|| {
            DocIntelError::invalid_input(
                "MISSING_MORPH_GRID",
                "expected Table 1.4 morphological grid",
            )
        })?;

        assert_eq!(grid.row_edges.len(), 11);
        assert_eq!(grid.col_edges.len(), 3);
        assert!(grid.header_fill_rgb.is_some());

        let hdr_rgb = grid.header_fill_rgb.unwrap_or([0, 0, 0]);
        assert!(
            (hdr_rgb[0] as i16 - 208).abs() <= 4 && (hdr_rgb[1] as i16 - 208).abs() <= 4,
            "row 0 median RGB fill must ignore dark text ink (<180): got {hdr_rgb:?}"
        );

        let lines = vec![
            mk_line_words(vec![
                mk_word("Metric", 0.14, 0.078, 0.24, 0.095, 0.99)?,
                mk_word("Description", 0.54, 0.078, 0.68, 0.095, 0.99)?,
            ])?,
            mk_line_words(vec![
                mk_word("Click-Through Rate (CTR)", 0.12, 0.110, 0.32, 0.126, 0.98)?,
                mk_word(
                    "Percentage of users who click on content or suggestions.",
                    0.35,
                    0.110,
                    0.85,
                    0.126,
                    0.99,
                )?,
            ])?,
            mk_line_words(vec![
                mk_word("Latency", 0.15, 0.190, 0.24, 0.205, 0.99)?,
                mk_word("(Inference time)", 0.12, 0.206, 0.28, 0.218, 0.98)?,
                mk_word(
                    "Time taken by the model to generate content.",
                    0.35,
                    0.196,
                    0.78,
                    0.214,
                    0.99,
                )?,
            ])?,
        ];

        let mut consumed = BTreeSet::new();
        let table = populate_ruled_grid(&grid, &lines, false, 0, &mut consumed)?;
        assert_eq!(table.cols, 2);
        assert_eq!(table.rows, 10);
        assert!(table.has_explicit_borders);
        assert!(table.header_fill_rgb.is_some());
        assert_eq!(table.row_y.len(), 11);
        assert_eq!(table.col_x.len(), 3);

        let ir_block = table.to_ir_block(0);
        match ir_block.kind {
            BlockKind::Table {
                rows,
                cols,
                has_explicit_borders,
                header_fill_rgb,
                row_y,
                col_x,
                ..
            } => {
                assert_eq!(cols, 2);
                assert_eq!(rows, 10);
                assert!(has_explicit_borders);
                assert!(header_fill_rgb.is_some());
                assert_eq!(row_y.len(), 11);
                assert_eq!(col_x.len(), 3);
            }
            other => {
                return Err(DocIntelError::invalid_input(
                    "UNEXPECTED_IR_KIND",
                    format!("expected BlockKind::Table, got {other:?}"),
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn stage_24_1_2_page33_table_1_4_cell_center_rect_assignment_zero_drift() -> DocIntelResult<()>
    {
        let cancel = CancelToken::new();
        let w = 1000u32;
        let h = 1400u32;
        let mut rgb = vec![255u8; (w * h * 3) as usize];

        let row_edges_px: [u32; 11] = [100, 145, 200, 260, 325, 385, 445, 505, 565, 625, 685];
        let col_edges_px: [u32; 3] = [105, 330, 885];

        for y in row_edges_px[0]..row_edges_px[1] {
            for x in col_edges_px[0]..col_edges_px[2] {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 210;
                rgb[off + 1] = 210;
                rgb[off + 2] = 208;
            }
        }
        for &ry in &row_edges_px {
            for dy in 0..2u32 {
                let y = (ry + dy).min(h - 1);
                for x in col_edges_px[0]..=col_edges_px[2] {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 145;
                    rgb[off + 1] = 145;
                    rgb[off + 2] = 145;
                }
            }
        }
        for &cx in &col_edges_px {
            for y in row_edges_px[0]..=row_edges_px[10] {
                for dx in 0..2u32 {
                    let x = (cx + dx).min(w - 1);
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 145;
                    rgb[off + 1] = 145;
                    rgb[off + 2] = 145;
                }
            }
        }

        let stream_a = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let candidate_bbox = NormalizedBBox::new(0.10, 0.068, 0.895, 0.495)?;
        let grid = detect_table_grid_morphological_in_bbox(
            &stream_a,
            candidate_bbox,
            &TableConfig::default(),
            &cancel,
        )?
        .ok_or_else(|| {
            DocIntelError::invalid_input(
                "MISSING_MORPH_GRID",
                "expected Table 1.4 morphological grid",
            )
        })?;
        assert_eq!(grid.image_size_px, (w, h));

        // Build all 10 rows of Table 1.4 with multi-line wrapped cells + a 1.5px ruling-line straddle.
        let lines = vec![
            // Row 0: Header
            mk_line_words(vec![
                mk_word("Metric", 0.16, 0.078, 0.27, 0.095, 0.99)?,
                mk_word("Description", 0.53, 0.078, 0.67, 0.095, 0.99)?,
            ])?,
            // Row 1: 1.5 px outside left outer ruling edge (cx = 0.10375 vs col_x[0] ~= 0.1055, inside 2px = 0.002)
            mk_line_words(vec![
                mk_word(
                    "Click-Through Rate (CTR)",
                    0.1030,
                    0.114,
                    0.1045,
                    0.132,
                    0.98,
                )?,
                mk_word(
                    "Percentage of users who click on content or suggestions.",
                    0.35,
                    0.114,
                    0.85,
                    0.132,
                    0.99,
                )?,
            ])?,
            // Row 2: Two wrapped lines in col 1
            mk_line_words(vec![
                mk_word("Conversion Rate", 0.14, 0.150, 0.29, 0.172, 0.99)?,
                mk_word(
                    "Percentage of users who complete a desired action (e.g.,",
                    0.35,
                    0.146,
                    0.85,
                    0.162,
                    0.99,
                )?,
                mk_word(
                    "purchase, subscription) after interacting with the system.",
                    0.35,
                    0.164,
                    0.82,
                    0.180,
                    0.99,
                )?,
            ])?,
            // Row 3: Two-line col 0 + single-line col 1 ("Latency (Inference time)")
            mk_line_words(vec![
                mk_word("Latency", 0.16, 0.192, 0.25, 0.206, 0.99)?,
                mk_word("(Inference time)", 0.12, 0.209, 0.29, 0.224, 0.98)?,
                mk_word(
                    "Time taken by the model to generate content.",
                    0.35,
                    0.200,
                    0.78,
                    0.218,
                    0.99,
                )?,
            ])?,
            // Row 4..9
            mk_line_words(vec![
                mk_word("Engagement Rate", 0.14, 0.242, 0.29, 0.260, 0.99)?,
                mk_word(
                    "Measure of user interaction, such as time spent engaging",
                    0.35,
                    0.236,
                    0.85,
                    0.252,
                    0.99,
                )?,
                mk_word("with the system.", 0.35, 0.254, 0.50, 0.270, 0.99)?,
            ])?,
            mk_line_words(vec![
                mk_word("Revenue Per", 0.14, 0.280, 0.28, 0.294, 0.99)?,
                mk_word("User", 0.18, 0.296, 0.25, 0.310, 0.99)?,
                mk_word(
                    "Average revenue generated per user.",
                    0.35,
                    0.286,
                    0.72,
                    0.304,
                    0.99,
                )?,
            ])?,
            mk_line_words(vec![
                mk_word("Churn Rate", 0.15, 0.328, 0.28, 0.346, 0.99)?,
                mk_word(
                    "Percentage of users who stop using the system over a given",
                    0.35,
                    0.322,
                    0.86,
                    0.338,
                    0.99,
                )?,
                mk_word("period.", 0.35, 0.340, 0.43, 0.354, 0.99)?,
            ])?,
            mk_line_words(vec![
                mk_word("User Satisfaction", 0.14, 0.370, 0.29, 0.388, 0.99)?,
                mk_word(
                    "Direct feedback from users on their experience with",
                    0.35,
                    0.365,
                    0.83,
                    0.381,
                    0.99,
                )?,
                mk_word("AI-generated content.", 0.35, 0.382, 0.58, 0.398, 0.99)?,
            ])?,
            mk_line_words(vec![
                mk_word("User Retention", 0.14, 0.412, 0.29, 0.430, 0.99)?,
                mk_word(
                    "Percentage of users who continue to use the system over a",
                    0.35,
                    0.408,
                    0.86,
                    0.424,
                    0.99,
                )?,
                mk_word("specific period.", 0.35, 0.425, 0.52, 0.440, 0.99)?,
            ])?,
            mk_line_words(vec![
                mk_word("Completion Rate", 0.14, 0.456, 0.29, 0.474, 0.99)?,
                mk_word(
                    "Percentage of tasks (e.g., text completions, image",
                    0.35,
                    0.452,
                    0.83,
                    0.468,
                    0.99,
                )?,
                mk_word(
                    "generations) successfully completed by the model.",
                    0.35,
                    0.469,
                    0.78,
                    0.484,
                    0.99,
                )?,
            ])?,
        ];

        let mut consumed = BTreeSet::new();
        let table = populate_ruled_grid(&grid, &lines, false, 0, &mut consumed)?;
        assert_eq!(table.rows, 10);
        assert_eq!(table.cols, 2);

        let cell_at = |r: u32, c: u32| -> Option<&str> {
            table
                .cells
                .iter()
                .find(|cell| cell.row == r && cell.col == c)
                .map(|cell| cell.text.as_str())
        };

        assert_eq!(cell_at(0, 0), Some("Metric"));
        assert_eq!(cell_at(0, 1), Some("Description"));
        assert_eq!(cell_at(1, 0), Some("Click-Through Rate (CTR)"));
        assert_eq!(
            cell_at(2, 1),
            Some("Percentage of users who complete a desired action (e.g., purchase, subscription) after interacting with the system.")
        );
        assert_eq!(cell_at(3, 0), Some("Latency (Inference time)"));
        assert_eq!(
            cell_at(3, 1),
            Some("Time taken by the model to generate content.")
        );
        assert_eq!(cell_at(4, 0), Some("Engagement Rate"));
        assert_eq!(cell_at(5, 0), Some("Revenue Per User"));
        assert_eq!(cell_at(8, 0), Some("User Retention"));
        assert_eq!(cell_at(9, 0), Some("Completion Rate"));
        assert_eq!(
            cell_at(9, 1),
            Some("Percentage of tasks (e.g., text completions, image generations) successfully completed by the model.")
        );

        let non_empty_cells = table.cells.iter().filter(|c| !c.text.is_empty()).count();
        assert_eq!(non_empty_cells, 20);
        assert_eq!(consumed.len(), lines.len());

        Ok(())
    }
}

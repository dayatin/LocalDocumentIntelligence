//! Document layout segmentation, multi-column XY-cut decomposition, and semantic reading order (`REQ-OCR-004`).
//!
//! Organizes detected [`crate::OcrLine`] elements into reading-ordered [`crate::OcrBlock`]s with
//! explicit `column_index`, global `reading_order`, semantic [`crate::OcrBlockKind`] tagging,
//! LTR/RTL column flow handling, and normalized `full_text` assembly.

use docintel_types::{Confidence, DocIntelError, DocIntelResult, NormalizedBBox};

use crate::types::{OcrBlock, OcrBlockKind, OcrLine};

/// Configuration controlling multi-column XY-cut splitting and paragraph grouping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutConfig {
    /// Minimum normalized horizontal whitespace gutter required to split columns (`default 0.025`).
    pub min_column_gutter_frac: f32,
    /// Minimum normalized vertical whitespace gap considered between distinct vertical bands (`default 0.012`).
    pub min_horizontal_band_gap_frac: f32,
    /// Inter-line vertical gap multiplier relative to median line height triggering a new block (`default 0.85`).
    pub paragraph_gap_multiplier: f32,
    /// Line-height ratio relative to median body line height used to identify headings (`default 1.25`).
    pub heading_height_ratio: f32,
    /// Order detected columns right-to-left instead of left-to-right (for Arabic/Hebrew documents).
    pub rtl_column_order: bool,
    /// Safety cap bounding recursive XY-cut depth (`default 16`).
    pub max_xy_depth: usize,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            min_column_gutter_frac: 0.025,
            min_horizontal_band_gap_frac: 0.012,
            paragraph_gap_multiplier: 0.85,
            heading_height_ratio: 1.25,
            rtl_column_order: false,
            max_xy_depth: 16,
        }
    }
}

impl LayoutConfig {
    /// Validates layout analysis parameters before processing.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.min_column_gutter_frac.is_finite()
            || !(0.005..=0.50).contains(&self.min_column_gutter_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_GUTTER",
                "min_column_gutter_frac must be finite and within 0.005..=0.50",
            ));
        }
        if !self.min_horizontal_band_gap_frac.is_finite()
            || !(0.0..=0.50).contains(&self.min_horizontal_band_gap_frac)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_Y_GAP",
                "min_horizontal_band_gap_frac must be finite and within 0.0..=0.50",
            ));
        }
        if !self.paragraph_gap_multiplier.is_finite()
            || !(0.20..=5.0).contains(&self.paragraph_gap_multiplier)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_PARA_GAP",
                "paragraph_gap_multiplier must be finite and within 0.20..=5.0",
            ));
        }
        if !self.heading_height_ratio.is_finite()
            || !(1.05..=4.0).contains(&self.heading_height_ratio)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_HEADING_RATIO",
                "heading_height_ratio must be finite and within 1.05..=4.0",
            ));
        }
        if self.max_xy_depth == 0 || self.max_xy_depth > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_XY_DEPTH",
                "max_xy_depth must be within 1..=64",
            ));
        }
        Ok(())
    }
}

/// Complete page layout analysis output produced by [`analyze_page_layout`].
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutAnalysisResult {
    /// Semantic blocks in global reading order with updated line/block reading indices.
    pub blocks: Vec<OcrBlock>,
    /// Normalized document text assembled strictly in reading order.
    pub full_text: String,
    /// Maximum number of logical reading columns detected on the page (`0` if page is empty).
    pub column_count: u32,
}

#[derive(Debug, Clone)]
struct LeafGroup {
    column_index: u32,
    line_indices: Vec<usize>,
}

/// Segments recognized page lines into multi-column blocks with deterministic reading order.
pub fn analyze_page_layout(
    lines: Vec<OcrLine>,
    config: &LayoutConfig,
) -> DocIntelResult<LayoutAnalysisResult> {
    config.validate()?;
    if lines.is_empty() {
        return Ok(LayoutAnalysisResult {
            blocks: Vec::new(),
            full_text: String::new(),
            column_count: 0,
        });
    }

    let median_line_h = compute_median_line_height(&lines);
    let all_indices: Vec<usize> = (0..lines.len()).collect();

    let mut leaves: Vec<LeafGroup> = Vec::new();
    decompose_xy_region(&lines, &all_indices, config, 0, 0, &mut leaves);

    let max_col_idx = leaves.iter().map(|g| g.column_index).max().unwrap_or(0);
    let column_count = max_col_idx.saturating_add(1);

    let mut blocks: Vec<OcrBlock> = Vec::new();
    let mut block_texts: Vec<String> = Vec::new();
    let mut global_block_order = 0u32;
    let mut global_line_order = 0u32;

    for leaf in leaves {
        let mut sorted = leaf.line_indices;
        sort_leaf_lines(&lines, &mut sorted, config.rtl_column_order);

        let grouped = group_lines_into_blocks(&lines, &sorted, median_line_h, config);
        for grp in grouped {
            if grp.is_empty() {
                continue;
            }
            let mut block_lines: Vec<OcrLine> = Vec::with_capacity(grp.len());
            let mut para_line_strings: Vec<String> = Vec::new();

            for &idx in &grp {
                let mut line = lines[idx].clone();
                line.reading_order = global_line_order;
                global_line_order = global_line_order.saturating_add(1);
                block_lines.push(line);
            }

            dehyphenate_paragraph_lines(&mut block_lines);
            for line in &block_lines {
                if !line.text.trim().is_empty() {
                    para_line_strings.push(line.text.clone());
                }
            }

            let blk_bbox = union_line_bboxes(&block_lines)?;
            let avg_conf = block_lines
                .iter()
                .map(|l| f64::from(l.confidence.value()))
                .sum::<f64>()
                / (block_lines.len() as f64);
            let blk_conf = Confidence::new(avg_conf.clamp(0.0, 1.0) as f32)?;
            let kind = classify_block_kind(&block_lines, median_line_h, config);

            if !para_line_strings.is_empty() {
                block_texts.push(para_line_strings.join("\n"));
            }

            blocks.push(OcrBlock {
                block_id: format!("blk_{global_block_order}"),
                kind,
                lines: block_lines,
                bbox: blk_bbox,
                confidence: blk_conf,
                reading_order: global_block_order,
                column_index: leaf.column_index,
            });
            global_block_order = global_block_order.saturating_add(1);
        }
    }

    Ok(LayoutAnalysisResult {
        blocks,
        full_text: block_texts.join("\n\n"),
        column_count,
    })
}

/// Joins soft line-wrap hyphens across consecutive lines inside a paragraph block
/// (e.g., `"repre-"` + `"sents the"` -> `"represents"` + `"the"`), leaving genuine standalone
/// dashes (`--`, ` -`) and already complete words untouched.
pub fn dehyphenate_paragraph_lines(block_lines: &mut [OcrLine]) {
    if block_lines.len() < 2 {
        return;
    }
    for i in 0..(block_lines.len() - 1) {
        let trimmed_curr = block_lines[i].text.trim_end().to_string();
        if trimmed_curr.ends_with("--") || trimmed_curr.ends_with(" -") {
            continue;
        }
        let Some(stem_without_hyphen) = trimmed_curr.strip_suffix('-') else {
            continue;
        };
        if !stem_without_hyphen
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphabetic())
        {
            continue;
        }

        let trimmed_next = block_lines[i + 1].text.trim_start().to_string();
        let mut split_idx = None;
        for (idx, ch) in trimmed_next.char_indices() {
            if ch.is_whitespace() {
                split_idx = Some(idx);
                break;
            }
        }
        let (head_word, remainder) = match split_idx {
            Some(pos) => (&trimmed_next[..pos], trimmed_next[pos..].trim_start()),
            None => (trimmed_next.as_str(), ""),
        };
        if !head_word
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase())
        {
            continue;
        }

        let merged_word_suffix = head_word.to_string();
        block_lines[i].text = format!("{stem_without_hyphen}{merged_word_suffix}");
        if let Some(last_w) = block_lines[i].words.last_mut() {
            let w_trim = last_w.text.trim_end();
            if let Some(stem) = w_trim.strip_suffix('-') {
                last_w.text = format!("{stem}{merged_word_suffix}");
            }
        }

        block_lines[i + 1].text = remainder.to_string();
        if !block_lines[i + 1].words.is_empty() {
            block_lines[i + 1].words.remove(0);
        }
    }
}

fn decompose_xy_region(
    lines: &[OcrLine],
    indices: &[usize],
    config: &LayoutConfig,
    base_col_idx: u32,
    depth: usize,
    out_leaves: &mut Vec<LeafGroup>,
) -> u32 {
    if indices.is_empty() {
        return base_col_idx;
    }
    if indices.len() == 1 || depth >= config.max_xy_depth {
        out_leaves.push(LeafGroup {
            column_index: base_col_idx,
            line_indices: indices.to_vec(),
        });
        return base_col_idx;
    }

    // 1. Prefer a full-region X-gutter cut whenever one cleanly separates columns.
    if let Some(x_cut) = find_best_x_gutter(lines, indices, config) {
        let (first, second) = if config.rtl_column_order {
            (x_cut.right, x_cut.left)
        } else {
            (x_cut.left, x_cut.right)
        };
        let first_max =
            decompose_xy_region(lines, &first, config, base_col_idx, depth + 1, out_leaves);
        return decompose_xy_region(
            lines,
            &second,
            config,
            first_max.saturating_add(1),
            depth + 1,
            out_leaves,
        );
    }

    // 2. Otherwise, partition along horizontal whitespace bands (isolating spanning headers/footers)
    // and coalesce consecutive bands that share a compatible vertical column structure.
    let y_bands = split_y_projection_bands(lines, indices, config.min_horizontal_band_gap_frac);
    if y_bands.len() <= 1 {
        out_leaves.push(LeafGroup {
            column_index: base_col_idx,
            line_indices: indices.to_vec(),
        });
        return base_col_idx;
    }

    let merged_zones = coalesce_column_compatible_bands(lines, &y_bands, config);
    if merged_zones.len() == 1 {
        // Every band stayed in one vertical column without internal multi-column splits.
        out_leaves.push(LeafGroup {
            column_index: base_col_idx,
            line_indices: indices.to_vec(),
        });
        return base_col_idx;
    }

    let mut max_col = base_col_idx;
    for zone in merged_zones {
        let zone_max =
            decompose_xy_region(lines, &zone, config, base_col_idx, depth + 1, out_leaves);
        max_col = max_col.max(zone_max);
    }
    max_col
}

struct XCutSplit {
    left: Vec<usize>,
    right: Vec<usize>,
    gutter_width: f32,
}

fn find_best_x_gutter(
    lines: &[OcrLine],
    indices: &[usize],
    config: &LayoutConfig,
) -> Option<XCutSplit> {
    if indices.len() < 2 {
        return None;
    }

    let mut by_x = indices.to_vec();
    by_x.sort_by(|&a, &b| lines[a].bbox.x0.total_cmp(&lines[b].bbox.x0));

    let mut running_x1 = lines[by_x[0]].bbox.x1;
    let mut best_cut_pos: Option<usize> = None;
    let mut best_gap = config.min_column_gutter_frac;

    for pos in 1..by_x.len() {
        let next_idx = by_x[pos];
        let gap = lines[next_idx].bbox.x0 - running_x1;
        if gap >= config.min_column_gutter_frac {
            let left_slice = &by_x[..pos];
            let right_slice = &by_x[pos..];
            let is_true_column_split =
                left_slice.len() >= 2 || right_slice.len() >= 2 || gap >= 0.06;

            if is_true_column_split && gap >= best_gap {
                best_gap = gap;
                best_cut_pos = Some(pos);
            }
        }
        running_x1 = running_x1.max(lines[next_idx].bbox.x1);
    }

    best_cut_pos.map(|pos| XCutSplit {
        left: by_x[..pos].to_vec(),
        right: by_x[pos..].to_vec(),
        gutter_width: best_gap,
    })
}

fn split_y_projection_bands(
    lines: &[OcrLine],
    indices: &[usize],
    min_y_gap: f32,
) -> Vec<Vec<usize>> {
    let mut by_y = indices.to_vec();
    by_y.sort_by(|&a, &b| {
        lines[a]
            .bbox
            .y0
            .total_cmp(&lines[b].bbox.y0)
            .then_with(|| lines[a].bbox.x0.total_cmp(&lines[b].bbox.x0))
    });

    let mut bands: Vec<Vec<usize>> = Vec::new();
    let mut cur_band: Vec<usize> = vec![by_y[0]];
    let mut cur_max_y = lines[by_y[0]].bbox.y1;

    for &idx in by_y.iter().skip(1) {
        let gap = lines[idx].bbox.y0 - cur_max_y;
        if gap >= min_y_gap {
            bands.push(cur_band);
            cur_band = vec![idx];
            cur_max_y = lines[idx].bbox.y1;
        } else {
            cur_max_y = cur_max_y.max(lines[idx].bbox.y1);
            cur_band.push(idx);
        }
    }
    if !cur_band.is_empty() {
        bands.push(cur_band);
    }
    bands
}

/// Coalesces consecutive horizontal Y-bands whenever merging them STILL permits a compatible
/// vertical X-column gutter (keeping multi-row 2-col or 3-col bodies intact while isolating
/// wide spanning headers/footers or transitions between different column structures).
fn coalesce_column_compatible_bands(
    lines: &[OcrLine],
    bands: &[Vec<usize>],
    config: &LayoutConfig,
) -> Vec<Vec<usize>> {
    if bands.is_empty() {
        return Vec::new();
    }

    let mut zones: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = bands[0].clone();

    for next_band in bands.iter().skip(1) {
        let cur_has_split = find_best_x_gutter(lines, &current, config).is_some();
        let next_has_split = find_best_x_gutter(lines, next_band, config).is_some();

        let mut candidate = Vec::with_capacity(current.len() + next_band.len());
        candidate.extend_from_slice(&current);
        candidate.extend_from_slice(next_band);
        let merged_split = find_best_x_gutter(lines, &candidate, config);

        // Merge if:
        // - Neither band has multi-column split (they stay single-column together), OR
        // - Merging preserves a valid multi-column X-cut across the combined bands AND
        //   if both individual bands already had narrow gutters, their merged gutter wasn't
        //   bridged across distinct column counts.
        let can_merge = if !cur_has_split && !next_has_split {
            // Two single-row or single-column bands: check if putting them side-by-side wasn't blocked.
            // Wait: if they are on different Y bands without an X-cut, merging keeps them single-column,
            // EXCEPT when next_band is 1 row of a column zone that didn't hit len >= 2 yet!
            true
        } else if let Some(ref split) = merged_split {
            let _ = split.gutter_width;
            true
        } else {
            false
        };

        // Special case: current was a single spanning header/band (`!cur_has_split`),
        // next_band is the start of a multi-column region (`next_has_split`), OR single-row
        // two-item row (`next_band.len() >= 2` horizontally separated): only merge if merged_split works!
        let single_row_horizontally_split =
            |band: &[usize]| -> bool { band.len() >= 2 && has_any_x_gap(lines, band, config) };
        let cur_hsplit = cur_has_split || single_row_horizontally_split(&current);
        let next_hsplit = next_has_split || single_row_horizontally_split(next_band);

        let compatible = if cur_hsplit || next_hsplit {
            merged_split.is_some()
        } else {
            can_merge
        };

        if compatible {
            current = candidate;
        } else {
            zones.push(current);
            current = next_band.clone();
        }
    }
    zones.push(current);
    zones
}

fn has_any_x_gap(lines: &[OcrLine], indices: &[usize], config: &LayoutConfig) -> bool {
    if indices.len() < 2 {
        return false;
    }
    let mut by_x = indices.to_vec();
    by_x.sort_by(|&a, &b| lines[a].bbox.x0.total_cmp(&lines[b].bbox.x0));
    let mut running_x1 = lines[by_x[0]].bbox.x1;
    for &idx in by_x.iter().skip(1) {
        if lines[idx].bbox.x0 - running_x1 >= config.min_column_gutter_frac {
            return true;
        }
        running_x1 = running_x1.max(lines[idx].bbox.x1);
    }
    false
}

fn line_center_y(line: &OcrLine) -> f32 {
    (line.bbox.y0 + line.bbox.y1) * 0.5
}

fn compare_line_horizontal(a: &OcrLine, b: &OcrLine, rtl: bool) -> std::cmp::Ordering {
    if rtl {
        b.bbox.x1.total_cmp(&a.bbox.x1)
    } else {
        a.bbox.x0.total_cmp(&b.bbox.x0)
    }
}

fn sort_leaf_lines(lines: &[OcrLine], indices: &mut [usize], rtl: bool) {
    if indices.len() <= 1 {
        return;
    }

    // Strict total order on center-Y prevents Rust slice::sort_by non-transitivity panics
    // when slanted/multi-size text spans violate naive epsilon-tolerance comparators.
    indices.sort_by(|&a, &b| {
        line_center_y(&lines[a])
            .total_cmp(&line_center_y(&lines[b]))
            .then_with(|| compare_line_horizontal(&lines[a], &lines[b], rtl))
            .then_with(|| a.cmp(&b))
    });

    // Group Y-sorted lines into visual horizontal bands relative to each band's anchor
    // and sort each band strictly by horizontal reading direction, never grouping vertically
    // stacked lines that overlap horizontally in X (`11.2.1` anti-scramble guard).
    let mut row_start = 0usize;
    let mut anchor_y = line_center_y(&lines[indices[0]]);
    let mut anchor_h = lines[indices[0]].bbox.height();

    for i in 1..indices.len() {
        let cur = &lines[indices[i]];
        let cur_y = line_center_y(cur);
        let tol = ((anchor_h + cur.bbox.height()) * 0.25).max(0.008);
        let overlaps_row_in_x = indices[row_start..i].iter().any(|&prev_idx| {
            let prev = &lines[prev_idx];
            let x_ov = (prev.bbox.x1.min(cur.bbox.x1) - prev.bbox.x0.max(cur.bbox.x0)).max(0.0);
            let min_w = prev.bbox.width().min(cur.bbox.width()).max(1e-4);
            x_ov / min_w >= 0.15
        });
        if (cur_y - anchor_y).abs() > tol || overlaps_row_in_x {
            indices[row_start..i].sort_by(|&a, &b| {
                compare_line_horizontal(&lines[a], &lines[b], rtl)
                    .then_with(|| line_center_y(&lines[a]).total_cmp(&line_center_y(&lines[b])))
                    .then_with(|| a.cmp(&b))
            });
            row_start = i;
            anchor_y = cur_y;
            anchor_h = cur.bbox.height();
        }
    }

    indices[row_start..].sort_by(|&a, &b| {
        compare_line_horizontal(&lines[a], &lines[b], rtl)
            .then_with(|| line_center_y(&lines[a]).total_cmp(&line_center_y(&lines[b])))
            .then_with(|| a.cmp(&b))
    });
}

fn group_lines_into_blocks(
    lines: &[OcrLine],
    ordered: &[usize],
    median_line_h: f32,
    config: &LayoutConfig,
) -> Vec<Vec<usize>> {
    if ordered.is_empty() {
        return Vec::new();
    }

    let col_left = ordered
        .iter()
        .map(|&i| lines[i].bbox.x0)
        .fold(1.0f32, f32::min);
    let col_right = ordered
        .iter()
        .map(|&i| lines[i].bbox.x1)
        .fold(0.0f32, f32::max);
    let col_width = (col_right - col_left).max(0.05);

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = vec![ordered[0]];

    for &idx in ordered.iter().skip(1) {
        let prev_idx = current[current.len() - 1];
        let prev = &lines[prev_idx];
        let curr = &lines[idx];

        let vertical_gap = curr.bbox.y0 - prev.bbox.y1;
        let large_vertical_break = vertical_gap > median_line_h * config.paragraph_gap_multiplier;

        let prev_is_heading = is_heading_line(prev, median_line_h, config);
        let curr_is_heading = is_heading_line(curr, median_line_h, config);
        let curr_is_list = starts_with_list_marker(&curr.text);
        let curr_is_caption = starts_with_caption_prefix(&curr.text);
        let prev_is_formula = contains_formula_markers(&prev.text);
        let curr_is_formula = contains_formula_markers(&curr.text);

        let block_started_as_list = starts_with_list_marker(&lines[current[0]].text);
        let prev_ended_sentence =
            matches!(prev.text.trim_end().chars().last(), Some('.' | '?' | '!'));
        let prev_ended_sentence_or_colon = matches!(
            prev.text.trim_end().chars().last(),
            Some('.' | '?' | '!' | ':')
        );
        let list_returned_to_prose = block_started_as_list
            && !curr_is_list
            && prev_ended_sentence
            && curr.bbox.x0 <= lines[current[0]].bbox.x0 + 0.008;

        let heading_scale_change = prev_is_heading
            && curr_is_heading
            && (prev.bbox.height().max(curr.bbox.height())
                / prev.bbox.height().min(curr.bbox.height()).max(1e-4)
                >= 1.15
                || vertical_gap > median_line_h * 0.55);

        let prev_width = prev.bbox.width();
        let short_prev_and_indented = prev_width < col_width * 0.72
            && (curr.bbox.x0 - col_left) > 0.02
            && (prev.bbox.x0 - col_left) <= 0.015;

        // Flush-left book typography (without first-line indents) ends a paragraph cleanly on a
        // shorter terminal line followed by a subtle vertical gap or colon intro (`"...include:"`).
        let flush_paragraph_end = prev_ended_sentence_or_colon
            && (prev.text.trim_end().ends_with(':')
                || (prev_width < col_width * 0.78 && vertical_gap >= median_line_h * 0.25));

        // Standalone body-size subheadings (`"GenAI overview"`, `"Discriminative"`) should start
        // and close their own block cleanly rather than gluing onto adjacent prose.
        let prev_standalone_sub = current.len() == 1
            && looks_like_standalone_subheading(prev, col_width, median_line_h)
            && (curr.bbox.width() > prev_width * 1.25 || vertical_gap >= median_line_h * 0.25);
        let curr_standalone_sub = looks_like_standalone_subheading(curr, col_width, median_line_h)
            && (prev_ended_sentence_or_colon
                || vertical_gap >= median_line_h * 0.30
                || prev_width < col_width * 0.78);

        // New bullet item whose leading `•` dot was missed by DBNet still starts with a
        // `"Term (Abbr): "` lead-in right after a list/lead-in item (with sentence end or outdent).
        let prev_is_leadin = looks_like_bullet_leadin_line(&lines[current[0]].text);
        let aligned_to_bullet_start = curr.bbox.x0 <= lines[current[0]].bbox.x0 + 0.012;
        let outdented_from_wrapped = curr.bbox.x0 + 0.010 < prev.bbox.x0;
        let curr_is_leadin_bullet = looks_like_bullet_leadin_line(&curr.text)
            && ((prev_ended_sentence
                && (block_started_as_list || prev_is_leadin || curr.bbox.x0 > col_left + 0.012))
                || ((block_started_as_list || prev_is_leadin)
                    && aligned_to_bullet_start
                    && (outdented_from_wrapped || prev_ended_sentence)));

        let should_split = large_vertical_break
            || (prev_is_heading != curr_is_heading)
            || heading_scale_change
            || curr_is_list
            || curr_is_leadin_bullet
            || list_returned_to_prose
            || curr_is_caption
            || (prev_is_formula != curr_is_formula)
            || short_prev_and_indented
            || flush_paragraph_end
            || prev_standalone_sub
            || curr_standalone_sub;

        if should_split {
            groups.push(current);
            current = vec![idx];
        } else {
            current.push(idx);
        }
    }

    if !current.is_empty() {
        groups.push(current);
    }
    groups
}

fn looks_like_bullet_leadin_line(text: &str) -> bool {
    let trimmed = text.trim();
    if starts_with_list_marker(trimmed) || starts_with_caption_prefix(trimmed) {
        return false;
    }
    let Some(colon_idx) = trimmed.find(": ") else {
        return false;
    };
    let prefix = trimmed[..colon_idx].trim();
    let words = prefix.split_whitespace().count();
    (1..=6).contains(&words)
        && prefix.len() <= 52
        && prefix
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_uppercase())
        && !prefix.contains('.')
}

fn looks_like_standalone_subheading(line: &OcrLine, col_width: f32, median_h: f32) -> bool {
    let trimmed = line.text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return false;
    }
    let words = trimmed.split_whitespace().count();
    if words == 0 || words > 6 || line.bbox.width() >= col_width * 0.65 {
        return false;
    }
    if starts_with_list_marker(trimmed)
        || starts_with_caption_prefix(trimmed)
        || contains_formula_markers(trimmed)
    {
        return false;
    }
    if matches!(
        trimmed.chars().last(),
        Some('.' | ',' | ';' | ':' | '?' | '!')
    ) {
        return false;
    }
    trimmed.chars().next().is_some_and(|c| c.is_uppercase())
        && line.bbox.height() >= median_h * 0.72
}

fn compute_median_line_height(lines: &[OcrLine]) -> f32 {
    if lines.is_empty() {
        return 0.03;
    }
    let mut heights: Vec<f32> = lines.iter().map(|l| l.bbox.height().max(0.005)).collect();
    heights.sort_by(f32::total_cmp);
    heights[heights.len() / 2]
}

fn is_heading_line(line: &OcrLine, median_h: f32, config: &LayoutConfig) -> bool {
    let h = line.bbox.height();
    let word_count = line.text.split_whitespace().count();
    let trimmed = line.text.trim();
    if trimmed.is_empty()
        || word_count > 12
        || starts_with_list_marker(trimmed)
        || starts_with_caption_prefix(trimmed)
        || (word_count >= 5 && trimmed.contains(": "))
        || matches!(trimmed.chars().last(), Some('.' | ',' | ';' | ')'))
    {
        return false;
    }
    h >= median_h * config.heading_height_ratio
}

fn starts_with_list_marker(text: &str) -> bool {
    let t = text.trim_start();
    if t.starts_with("- ")
        || t.starts_with("* ")
        || t.starts_with("• ")
        || t.starts_with("◦ ")
        || t.starts_with("– ")
    {
        return true;
    }
    // Match numbered markers like `1. Foo` or `2) Bar`.
    let bytes = t.as_bytes();
    let mut digits = 0usize;
    while digits < bytes.len() && bytes[digits].is_ascii_digit() {
        digits += 1;
    }
    if digits > 0 && digits <= 3 && digits + 1 < bytes.len() {
        let sep = bytes[digits];
        let space = bytes[digits + 1];
        return (sep == b'.' || sep == b')') && space == b' ';
    }
    false
}

fn starts_with_caption_prefix(text: &str) -> bool {
    let lower = text.trim_start().to_ascii_lowercase();
    for prefix in ["figure ", "fig. ", "table ", "chart "] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn contains_formula_markers(text: &str) -> bool {
    let has_math_sym = text.chars().any(|c| {
        matches!(
            c,
            '∑' | '∫' | '√' | '±' | '≈' | '≤' | '≥' | '≠' | '∞' | '∂' | '∇' | '×' | '÷'
        )
    });
    has_math_sym && (text.contains('=') || text.contains('+') || text.contains('/'))
}

fn classify_block_kind(lines: &[OcrLine], median_h: f32, config: &LayoutConfig) -> OcrBlockKind {
    if lines.is_empty() {
        return OcrBlockKind::Text;
    }
    let first_text = lines[0].text.as_str();
    if starts_with_caption_prefix(first_text) {
        return OcrBlockKind::Caption;
    }
    let joined: String = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed_joined = joined.trim();
    let starts_lower = trimmed_joined
        .chars()
        .next()
        .is_some_and(|c| c.is_lowercase());
    let starts_unordered_bullet = trimmed_joined.starts_with("• ")
        || trimmed_joined.starts_with("- ")
        || trimmed_joined.starts_with("* ");
    let looks_like_footer_bar = trimmed_joined.contains('|')
        && trimmed_joined.split('|').any(|seg| {
            let s = seg.trim();
            !s.is_empty() && s.len() <= 6 && s.chars().all(|c| c.is_ascii_digit())
        });
    let mean_h = lines.iter().map(|l| l.bbox.height()).sum::<f32>() / (lines.len() as f32);
    let words: usize = lines
        .iter()
        .map(|l| l.text.split_whitespace().count())
        .sum();
    let ends_period_prose = trimmed_joined.ends_with('.') && words >= 5;
    if !starts_lower
        && !starts_unordered_bullet
        && !looks_like_footer_bar
        && !ends_period_prose
        && lines.len() <= 3
        && words <= 14
        && mean_h >= median_h * config.heading_height_ratio
    {
        return OcrBlockKind::Heading;
    }
    if starts_with_list_marker(first_text) {
        return OcrBlockKind::ListItem;
    }
    if contains_formula_markers(&joined) {
        return OcrBlockKind::Formula;
    }
    OcrBlockKind::Text
}

fn union_line_bboxes(lines: &[OcrLine]) -> DocIntelResult<NormalizedBBox> {
    let mut x0 = 1.0f32;
    let mut y0 = 1.0f32;
    let mut x1 = 0.0f32;
    let mut y1 = 0.0f32;
    for l in lines {
        x0 = x0.min(l.bbox.x0);
        y0 = y0.min(l.bbox.y0);
        x1 = x1.max(l.bbox.x1);
        y1 = y1.max(l.bbox.y1);
    }
    NormalizedBBox::new(x0, y0, x1, y1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OcrWord;
    use docintel_types::Provenance;

    fn make_line(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> DocIntelResult<OcrLine> {
        let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
        let conf = Confidence::new(0.95)?;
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
            reading_order: 0,
            uncertain: false,
        })
    }

    #[test]
    fn two_column_with_spanning_title_and_footer_preserves_column_reading_order(
    ) -> DocIntelResult<()> {
        // Deliberately supply lines in scrambled horizontal scan order across:
        // Title -> 2-column body (Left & Right at same Y bands) -> Footer.
        let scrambled = vec![
            make_line("Annual Technical Report", 0.14, 0.05, 0.86, 0.11)?, // taller heading (0.06)
            make_line("Left col line 1", 0.08, 0.17, 0.45, 0.205)?,
            make_line("Right col line 1", 0.55, 0.17, 0.92, 0.205)?,
            make_line("Left col line 2", 0.08, 0.215, 0.45, 0.250)?,
            make_line("Right col line 2", 0.55, 0.215, 0.92, 0.250)?,
            make_line("Figure 1: System diagram", 0.55, 0.30, 0.90, 0.335)?,
            make_line("- Bullet item A", 0.08, 0.30, 0.43, 0.335)?,
            make_line("Confidential Page 1", 0.20, 0.88, 0.80, 0.915)?,
        ];

        let res = analyze_page_layout(scrambled, &LayoutConfig::default())?;
        assert!(res.column_count >= 2);
        assert_eq!(
            res.full_text,
            "Annual Technical Report\n\n\
             Left col line 1\nLeft col line 2\n\n\
             - Bullet item A\n\n\
             Right col line 1\nRight col line 2\n\n\
             Figure 1: System diagram\n\n\
             Confidential Page 1"
        );
        assert_eq!(res.blocks[0].kind, OcrBlockKind::Heading);
        assert_eq!(res.blocks[1].column_index, 0);
        assert_eq!(res.blocks[2].kind, OcrBlockKind::ListItem);
        assert_eq!(res.blocks[2].column_index, 0);
        assert_eq!(res.blocks[3].column_index, 1);
        assert_eq!(res.blocks[4].kind, OcrBlockKind::Caption);
        assert_eq!(res.blocks[4].column_index, 1);

        for (expected_idx, blk) in res.blocks.iter().enumerate() {
            assert_eq!(blk.reading_order, expected_idx as u32);
        }
        Ok(())
    }

    #[test]
    fn mixed_two_and_three_column_bands_segment_accurately() -> DocIntelResult<()> {
        let mixed = vec![
            // Top 2-column section
            make_line("TwoCol A1", 0.06, 0.10, 0.44, 0.13)?,
            make_line("TwoCol B1", 0.56, 0.10, 0.94, 0.13)?,
            make_line("TwoCol A2", 0.06, 0.14, 0.44, 0.17)?,
            make_line("TwoCol B2", 0.56, 0.14, 0.94, 0.17)?,
            // Lower 3-column section (middle column bridges 2-column center!)
            make_line("ThreeCol 1a", 0.06, 0.35, 0.30, 0.38)?,
            make_line("ThreeCol 2a", 0.38, 0.35, 0.62, 0.38)?,
            make_line("ThreeCol 3a", 0.70, 0.35, 0.94, 0.38)?,
            make_line("ThreeCol 1b", 0.06, 0.39, 0.30, 0.42)?,
            make_line("ThreeCol 2b", 0.38, 0.39, 0.62, 0.42)?,
            make_line("ThreeCol 3b", 0.70, 0.39, 0.94, 0.42)?,
        ];

        let res = analyze_page_layout(mixed, &LayoutConfig::default())?;
        assert_eq!(res.column_count, 3);
        assert_eq!(
            res.full_text,
            "TwoCol A1\nTwoCol A2\n\n\
             TwoCol B1\nTwoCol B2\n\n\
             ThreeCol 1a\nThreeCol 1b\n\n\
             ThreeCol 2a\nThreeCol 2b\n\n\
             ThreeCol 3a\nThreeCol 3b"
        );
        Ok(())
    }

    #[test]
    fn rtl_two_column_layout_orders_right_column_before_left_column() -> DocIntelResult<()> {
        let rtl_lines = vec![
            make_line("عنوان المقال", 0.25, 0.06, 0.75, 0.11)?,
            make_line("العمود الأيسر ١", 0.08, 0.18, 0.44, 0.21)?,
            make_line("العمود الأيمن ١", 0.56, 0.18, 0.92, 0.21)?,
            make_line("العمود الأيسر ٢", 0.08, 0.22, 0.44, 0.25)?,
            make_line("العمود الأيمن ٢", 0.56, 0.22, 0.92, 0.25)?,
        ];

        let cfg = LayoutConfig {
            rtl_column_order: true,
            ..LayoutConfig::default()
        };
        let res = analyze_page_layout(rtl_lines, &cfg)?;
        assert_eq!(
            res.full_text,
            "عنوان المقال\n\n\
             العمود الأيمن ١\nالعمود الأيمن ٢\n\n\
             العمود الأيسر ١\nالعمود الأيسر ٢"
        );
        Ok(())
    }

    #[test]
    fn single_column_paragraphs_formulas_lists_and_validation_work() -> DocIntelResult<()> {
        let empty = analyze_page_layout(Vec::new(), &LayoutConfig::default())?;
        assert_eq!(empty.column_count, 0);
        assert!(empty.blocks.is_empty());

        let invalid = LayoutConfig {
            min_column_gutter_frac: 0.99,
            ..LayoutConfig::default()
        };
        assert!(analyze_page_layout(Vec::new(), &invalid).is_err());

        let doc = vec![
            make_line("1. Introduction", 0.10, 0.08, 0.50, 0.13)?, // height 0.05 (Heading)
            make_line("First sentence ends short.", 0.10, 0.16, 0.45, 0.19)?, // height 0.03
            make_line(
                "    Indented second paragraph starts here cleanly.",
                0.15,
                0.20,
                0.85,
                0.23,
            )?,
            make_line("∑ f(x) = a + b", 0.20, 0.28, 0.60, 0.31)?,
            make_line("2. Bullet step inside procedure", 0.10, 0.36, 0.70, 0.39)?,
            make_line("Table 1: Quarterly metrics", 0.10, 0.44, 0.65, 0.47)?,
        ];
        let res = analyze_page_layout(doc, &LayoutConfig::default())?;
        assert_eq!(res.column_count, 1);
        assert_eq!(res.blocks.len(), 6);
        assert_eq!(res.blocks[0].kind, OcrBlockKind::Heading);
        assert_eq!(res.blocks[1].kind, OcrBlockKind::Text);
        assert_eq!(res.blocks[2].kind, OcrBlockKind::Text);
        assert_eq!(res.blocks[3].kind, OcrBlockKind::Formula);
        assert_eq!(res.blocks[4].kind, OcrBlockKind::ListItem);
        assert_eq!(res.blocks[5].kind, OcrBlockKind::Caption);
        Ok(())
    }

    #[test]
    fn splits_consecutive_headings_trailing_prose_after_list_and_display_formula(
    ) -> DocIntelResult<()> {
        let lines = vec![
            make_line("Chapter One", 0.10, 0.06, 0.60, 0.125)?, // large H1 (h=0.065)
            make_line("1.1 Overview", 0.10, 0.135, 0.45, 0.18)?, // smaller H2 (h=0.045)
            make_line("- First bullet point ends here.", 0.10, 0.22, 0.68, 0.25)?, // list item
            make_line(
                "Summary paragraph continues cleanly below the list.",
                0.10,
                0.26,
                0.85,
                0.29,
            )?, // body prose at margin
            make_line("∑ y = x + 1", 0.25, 0.30, 0.55, 0.33)?,  // inline formula
        ];
        let res = analyze_page_layout(lines, &LayoutConfig::default())?;
        assert_eq!(res.blocks.len(), 5, "got blocks: {:?}", res.blocks);
        assert_eq!(res.blocks[0].kind, OcrBlockKind::Heading);
        assert_eq!(res.blocks[1].kind, OcrBlockKind::Heading);
        assert_eq!(res.blocks[2].kind, OcrBlockKind::ListItem);
        assert_eq!(res.blocks[3].kind, OcrBlockKind::Text);
        assert_eq!(res.blocks[4].kind, OcrBlockKind::Formula);
        Ok(())
    }

    #[test]
    fn sort_leaf_lines_handles_slanted_intransitive_y_chains_without_panic() -> DocIntelResult<()> {
        // Construct >20 slightly tilted lines of varying heights forming cyclic
        // epsilon-tolerance pairs (|y_i - y_{i+1}| <= tol but |y_0 - y_k| > tol)
        // that previously triggered std::slice::sort_by total-order panic.
        let mut lines = Vec::new();
        for i in 0..32usize {
            let y0 = 0.10 + (i as f32) * 0.004;
            let h = if i % 3 == 0 { 0.036 } else { 0.018 };
            let x0 = 0.05 + ((31 - i) as f32) * 0.025;
            let x1 = (x0 + 0.02).min(0.99);
            lines.push(make_line(&format!("tok_{i}"), x0, y0, x1, y0 + h)?);
        }

        let mut indices: Vec<usize> = (0..lines.len()).rev().collect();
        sort_leaf_lines(&lines, &mut indices, false);
        assert_eq!(indices.len(), lines.len());

        let mut rtl_indices: Vec<usize> = (0..lines.len()).collect();
        sort_leaf_lines(&lines, &mut rtl_indices, true);
        assert_eq!(rtl_indices.len(), lines.len());

        let res = analyze_page_layout(lines, &LayoutConfig::default())?;
        assert!(!res.blocks.is_empty());
        Ok(())
    }

    #[test]
    fn paragraph_dehyphenation_joins_wrapped_words_and_preserves_plain_breaks() -> DocIntelResult<()>
    {
        let lines = vec![
            make_line(
                "conditional probabilities, P(Y | X), where Y repre-",
                0.10,
                0.20,
                0.90,
                0.22,
            )?,
            make_line(
                "sents the target variable and X is an input feature.",
                0.10,
                0.225,
                0.85,
                0.245,
            )?,
            make_line(
                "This next line stays untouched — keep -- intact.",
                0.10,
                0.250,
                0.85,
                0.270,
            )?,
        ];
        let res = analyze_page_layout(lines, &LayoutConfig::default())?;
        assert!(res
            .full_text
            .contains("where Y represents\nthe target variable"));
        assert!(!res.full_text.contains("repre-\nsents"));
        assert!(res.full_text.contains("keep -- intact."));
        Ok(())
    }

    #[test]
    fn tilted_stacked_lines_and_adjacent_leadin_bullets_never_scramble_or_merge_11_2_1(
    ) -> DocIntelResult<()> {
        // Two closely stacked slightly indented lines whose y-centers are within `tol` (~0.010)
        // must keep vertical order because they overlap in X, followed by two un-bulleted
        // hanging-indent lead-in list items that must stay distinct blocks.
        let lines = vec![
            make_line("Line two stacked lower on scan", 0.09, 0.159, 0.68, 0.181)?,
            make_line("Line one stacked higher on scan", 0.11, 0.150, 0.70, 0.172)?,
            make_line(
                "Logistic regression: A linear model for classification",
                0.12,
                0.24,
                0.75,
                0.265,
            )?,
            make_line("based on input features.", 0.15, 0.270, 0.45, 0.295)?,
            make_line(
                "Support vector machines (SVMs): Find maximum-margin",
                0.12,
                0.300,
                0.75,
                0.325,
            )?,
            make_line("hyperplanes in feature space.", 0.15, 0.330, 0.50, 0.355)?,
        ];

        let res = analyze_page_layout(lines, &LayoutConfig::default())?;
        assert_eq!(res.blocks.len(), 3, "got blocks: {:?}", res.blocks);
        assert_eq!(
            res.blocks[0].lines[0].text,
            "Line one stacked higher on scan"
        );
        assert_eq!(
            res.blocks[0].lines[1].text,
            "Line two stacked lower on scan"
        );
        assert!(res.blocks[1].lines[0]
            .text
            .starts_with("Logistic regression:"));
        assert_eq!(res.blocks[1].lines.len(), 2);
        assert!(res.blocks[2].lines[0]
            .text
            .starts_with("Support vector machines (SVMs):"));
        assert_eq!(res.blocks[2].lines.len(), 2);
        Ok(())
    }
}

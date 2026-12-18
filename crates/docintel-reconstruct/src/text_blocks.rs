//! Semantic text block, paragraph, heading hierarchy, header/footer, and list reconstruction (`REQ-REC-002`).
//!
//! Refines raw [`DocumentIr`] blocks from [`crate::ir_builder`] into coherent semantic text structures
//! while preserving atomic span provenance (`RecoveredDirect` / `RecoveredOcr`) and stamping structural
//! groupings with [`Provenance::InferredLayout`].

use std::collections::{HashMap, HashSet};

use docintel_types::ir::{BlockIr, BlockKind, DocumentIr, PageIr, TextLine, TextSpan};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, PageIndex, Provenance, ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::ir_builder::{union_text_span_boxes, validate_document_ir};

/// Discrete typographic weight recovered per word/span against page median foreground ink density (`16.2.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FontWeight {
    /// Standard regular stroke weight (`400`).
    Regular,
    /// Heavy bold stroke weight (`> 1.25x` page median foreground ink density, `700`).
    Bold,
}

/// Per-word/span foreground ink-density weight cue fed from raster analysis into semantic text and typography (`16.2.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpanWeightHint {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Block reading order before reflow.
    pub block_reading_order: u32,
    /// Whitespace-delimited word index inside the block (`0..`).
    pub word_index: usize,
    /// Normalized trimmed word/span text.
    pub text: String,
    /// Local-background-normalized foreground ink coverage (`0.0..=1.0`).
    pub ink_density: f32,
    /// Ratio of `ink_density / page_median_ink_density`.
    pub ratio_to_page_median: f32,
    /// Assigned weight (`Bold` when `ratio_to_page_median > 1.25`, else `Regular`).
    pub weight: FontWeight,
    /// Estimated local paper luminance (`85th` percentile neighborhood).
    pub local_bg_luma: f32,
    /// True when evaluated on a darkened shadow patch (`local_bg_luma < 225.0`).
    pub is_shadow_compensated: bool,
}

/// Configuration parameters for semantic text reconstruction (`REQ-REC-002`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ReconstructTextConfig {
    /// Maximum vertical gap as a multiple of line height to merge adjacent paragraph blocks (`default 1.35`).
    pub max_paragraph_gap_factor: f32,
    /// Minimum ratio over document median body line height to treat an isolated short block as a heading (`default 1.18`).
    pub min_heading_height_ratio: f32,
    /// Normalized bottom boundary of the running header zone (`0.0..=0.25`, `default 0.08`).
    pub header_band_max_y: f32,
    /// Normalized top boundary of the running footer zone (`0.75..=1.0`, `default 0.91`).
    pub footer_band_min_y: f32,
    /// Maximum number of lines allowed for an inferred heading block (`default 3`).
    pub max_heading_lines: usize,
    /// Maximum character count allowed for an inferred heading block (`default 140`).
    pub max_heading_chars: usize,
    /// Enable dehyphenation across wrapped lines and merged paragraph boundaries (`default true`).
    pub enable_dehyphenation: bool,
    /// Enable header/footer margin detection (`default true`).
    pub detect_headers_footers: bool,
    /// Mark structurally modified/merged/promoted blocks as [`Provenance::InferredLayout`] (`default true`).
    pub mark_inferred_layout_blocks: bool,
    /// Prevent heading outline depth jumps greater than 1 level without dotted prefix (`default true`).
    pub smooth_heading_hierarchy: bool,
}

impl Default for ReconstructTextConfig {
    fn default() -> Self {
        Self {
            max_paragraph_gap_factor: 1.35,
            min_heading_height_ratio: 1.18,
            header_band_max_y: 0.08,
            footer_band_min_y: 0.91,
            max_heading_lines: 3,
            max_heading_chars: 140,
            enable_dehyphenation: true,
            detect_headers_footers: true,
            mark_inferred_layout_blocks: true,
            smooth_heading_hierarchy: true,
        }
    }
}

impl ReconstructTextConfig {
    /// Validates reconstruction thresholds before running.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.max_paragraph_gap_factor.is_finite()
            || !(0.2..=4.0).contains(&self.max_paragraph_gap_factor)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_PARAGRAPH_GAP_FACTOR",
                "max_paragraph_gap_factor must be within 0.2..=4.0",
            ));
        }
        if !self.min_heading_height_ratio.is_finite()
            || !(1.02..=3.0).contains(&self.min_heading_height_ratio)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_HEADING_HEIGHT_RATIO",
                "min_heading_height_ratio must be within 1.02..=3.0",
            ));
        }
        if !self.header_band_max_y.is_finite() || !(0.01..=0.25).contains(&self.header_band_max_y) {
            return Err(DocIntelError::invalid_input(
                "INVALID_HEADER_BAND",
                "header_band_max_y must be within 0.01..=0.25",
            ));
        }
        if !self.footer_band_min_y.is_finite() || !(0.75..=0.99).contains(&self.footer_band_min_y) {
            return Err(DocIntelError::invalid_input(
                "INVALID_FOOTER_BAND",
                "footer_band_min_y must be within 0.75..=0.99",
            ));
        }
        if self.max_heading_lines == 0 || self.max_heading_chars < 16 {
            return Err(DocIntelError::invalid_input(
                "INVALID_HEADING_LIMITS",
                "max_heading_lines must be >= 1 and max_heading_chars >= 16",
            ));
        }
        Ok(())
    }
}

/// Parsed ordered or unordered list marker prefix from a reconstructed text line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedListMarker {
    /// `true` for numbered/alpha/roman lists (`1.`, `a)`, `i.`), `false` for bullet markers (`•`, `- `, `* `).
    pub ordered: bool,
    /// Synthesized list nesting depth (`0` for top level).
    pub depth: u8,
    /// Exact recognized marker token (e.g. `"•"`, `"1."`, `"a)"`).
    pub marker: String,
    /// Remaining list-item body text after the marker.
    pub content_text: String,
}

/// Extracted heading entry forming the hierarchical document outline / table of contents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadingOutlineEntry {
    /// Heading hierarchy level (`1..=6`).
    pub level: u8,
    /// Clean single-line heading text.
    pub title: String,
    /// Zero-based page index where this heading appears.
    pub page_index: PageIndex,
    /// Block reading order within `page_index`.
    pub reading_order: u32,
    /// Provenance of the heading block.
    pub provenance: Provenance,
}

/// Quantitative counters reported by [`reconstruct_semantic_text`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticTextStats {
    /// Number of pages processed.
    pub pages_processed: u32,
    /// Total headings emitted grouped by `[H1, H2, H3, H4, H5, H6]`.
    pub headings_by_level: [u32; 6],
    /// Number of adjacent paragraph merges executed across pages.
    pub paragraphs_merged: u32,
    /// Number of wrapped line hyphenations stripped and joined.
    pub words_dehyphenated: u32,
    /// Number of [`BlockKind::ListItem`] blocks reconstructed.
    pub list_items_reconstructed: u32,
    /// Number of running header/footer margin blocks tagged.
    pub headers_footers_tagged: u32,
}

/// Completed semantic text reconstruction result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReconstructedTextResult {
    /// Refined and validated canonical [`DocumentIr`].
    pub document: DocumentIr,
    /// Extracted hierarchical heading outline in reading order.
    pub outline: Vec<HeadingOutlineEntry>,
    /// Telemetry counters for reconstruction operations performed.
    pub stats: SemanticTextStats,
}

/// Parses a leading ordered or unordered list marker at the start of `line`.
///
/// Multi-level section numbering such as `"1.2 Overview"` intentionally returns `None`
/// so subsections are preserved for hierarchical heading reconstruction rather than list splitting.
pub fn parse_list_marker(line: &str) -> Option<ParsedListMarker> {
    let leading_ws = line.len() - line.trim_start().len();
    let trimmed = line.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let depth = u8::try_from(leading_ws / 2).unwrap_or(u8::MAX).min(4);

    // 1. Explicit Unicode bullet symbols.
    const BULLET_CHARS: [char; 7] = ['•', '◦', '▪', '▫', '‣', '⁃', '●'];
    if let Some(first) = trimmed.chars().next() {
        if BULLET_CHARS.contains(&first) {
            let mut rest = trimmed[first.len_utf8()..].trim_start();
            for _ in 0..2 {
                if let Some(ch) = rest.chars().next() {
                    if matches!(ch, ':' | ';' | '.' | '-' | '·') {
                        let cand = rest[ch.len_utf8()..].trim_start();
                        if !cand.is_empty()
                            && cand.chars().next().is_some_and(|c| c.is_alphanumeric())
                        {
                            rest = cand;
                            continue;
                        }
                    }
                }
                break;
            }
            if !rest.is_empty() {
                return Some(ParsedListMarker {
                    ordered: false,
                    depth,
                    marker: first.to_string(),
                    content_text: rest.to_string(),
                });
            }
        }
        // ASCII/en-dash bullets require separating whitespace so `-5` or `--flag` stays prose.
        if matches!(first, '-' | '*' | '–' | '—') {
            let after = &trimmed[first.len_utf8()..];
            if after.starts_with(char::is_whitespace) {
                let rest = after.trim_start();
                if !rest.is_empty() && !rest.starts_with('-') {
                    return Some(ParsedListMarker {
                        ordered: false,
                        depth,
                        marker: first.to_string(),
                        content_text: rest.to_string(),
                    });
                }
            }
        }
    }

    // 2. Parenthesized numbers or single lowercase letters: `(1) Item`, `(a) Item`.
    if let Some(after_open) = trimmed.strip_prefix('(') {
        if let Some(close_idx) = after_open.find(')') {
            let inner = &after_open[..close_idx];
            let after = &after_open[close_idx + 1..];
            let valid_num =
                !inner.is_empty() && inner.len() <= 3 && inner.chars().all(|c| c.is_ascii_digit());
            let valid_alpha =
                inner.len() == 1 && inner.chars().next().is_some_and(|c| c.is_ascii_lowercase());
            if (valid_num || valid_alpha) && after.starts_with(char::is_whitespace) {
                let rest = after.trim_start();
                if !rest.is_empty() {
                    return Some(ParsedListMarker {
                        ordered: true,
                        depth,
                        marker: format!("({inner})"),
                        content_text: rest.to_string(),
                    });
                }
            }
        }
    }

    // 3. Delimited decimal (`1.`, `1.1.`, `1)`), single alpha (`a)` / `a.`), or short Roman (`i.`, `ii.`, `iv.`).
    let split_pos = trimmed
        .char_indices()
        .take(12)
        .find(|&(idx, ch)| {
            (ch == '.' || ch == ')')
                && trimmed[idx + ch.len_utf8()..].starts_with(char::is_whitespace)
        })
        .or_else(|| {
            trimmed
                .char_indices()
                .take(8)
                .find(|&(_, ch)| ch == '.' || ch == ')')
        });

    if let Some((delim_idx, delim)) = split_pos {
        if delim_idx > 0 {
            let token = &trimmed[..delim_idx];
            let after = &trimmed[delim_idx + delim.len_utf8()..];
            if after.starts_with(char::is_whitespace) {
                let rest = after.trim_start();
                if !rest.is_empty() {
                    let parts: Vec<&str> = token.split('.').collect();
                    let is_dotted_digits = (1..=3).contains(&parts.len())
                        && parts.iter().all(|p| {
                            !p.is_empty() && p.len() <= 3 && p.chars().all(|c| c.is_ascii_digit())
                        });
                    let is_single_alpha = token.len() == 1
                        && token.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                        && (delim == ')' || rest.len() >= 2);
                    let is_roman = (2..=4).contains(&token.len())
                        && token.chars().all(|c| matches!(c, 'i' | 'v' | 'x'));
                    if is_dotted_digits || is_single_alpha || is_roman {
                        let dotted_depth = if is_dotted_digits {
                            u8::try_from(parts.len().saturating_sub(1)).unwrap_or(0)
                        } else {
                            0
                        };
                        return Some(ParsedListMarker {
                            ordered: true,
                            depth: depth.max(dotted_depth).min(4),
                            marker: format!("{token}{delim}"),
                            content_text: rest.to_string(),
                        });
                    }
                }
            }
        }
    }

    None
}

/// Extracts atomic line span groups for [`BlockIr`], preferring preserved [`BlockIr::lines`]
/// whenever populated and falling back to [`group_spans_into_lines`] on legacy IR fixtures (`11.2.1`).
pub fn extract_block_lines(blk: &BlockIr) -> Vec<Vec<TextSpan>> {
    if !blk.lines.is_empty() {
        return blk
            .lines
            .iter()
            .filter(|l| !l.spans.is_empty())
            .map(|l| l.spans.clone())
            .collect();
    }
    match &blk.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => group_spans_into_lines(spans),
        BlockKind::Table { .. } | BlockKind::Formula { .. } | BlockKind::Figure { .. } => {
            Vec::new()
        }
    }
}

/// Joins text inside [`BlockIr`] using preserved atomic [`BlockIr::lines`] when available (`11.2.1`).
pub fn extract_block_ir_plain_text(blk: &BlockIr) -> String {
    if !blk.lines.is_empty()
        && matches!(
            blk.kind,
            BlockKind::Heading { .. }
                | BlockKind::Paragraph { .. }
                | BlockKind::ListItem { .. }
                | BlockKind::HeaderFooter { .. }
        )
    {
        return blk
            .lines
            .iter()
            .map(TextLine::plain_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
    }
    extract_block_plain_text(&blk.kind)
}

/// Infers list nesting depth (`0..=3`) for a [`BlockIr`] from leading marker whitespace depth or
/// normalized left indentation relative to the parent column left edge (`col_left_norm`) (`12.2.1`).
#[must_use]
pub fn infer_list_nesting_level(blk: &BlockIr, col_left_norm: f32) -> u8 {
    let plain = extract_block_ir_plain_text(blk);
    let marker_depth = parse_list_marker(&plain).map(|m| m.depth).unwrap_or(0);
    let block_x0 = blk
        .lines
        .first()
        .map(|l| l.indent_x0)
        .unwrap_or(blk.bbox.x0);
    let rel_indent = (block_x0 - col_left_norm).max(0.0);
    let geom_depth = if rel_indent >= 0.032 {
        (((rel_indent - 0.012) / 0.025).floor() as u8).min(3)
    } else {
        0
    };
    marker_depth.max(geom_depth).min(3)
}

fn block_lines_as_ir(blk: &BlockIr, spans: &[TextSpan]) -> DocIntelResult<Vec<TextLine>> {
    if !blk.lines.is_empty() {
        return Ok(blk.lines.clone());
    }
    let grouped = group_spans_into_lines(spans);
    let mut out = Vec::with_capacity(grouped.len());
    for (idx, line_spans) in grouped.into_iter().enumerate() {
        let bbox = union_text_span_boxes(&line_spans)?;
        let conf = mean_span_confidence(&line_spans, blk.confidence)?;
        out.push(TextLine::new(
            bbox,
            u32::try_from(idx).unwrap_or(u32::MAX),
            conf,
            line_spans,
        ));
    }
    Ok(out)
}

fn spans_from_text_lines(lines: &[TextLine]) -> Vec<TextSpan> {
    lines.iter().flat_map(|l| l.spans.iter().cloned()).collect()
}

/// Joins normalized [`TextSpan`] tokens inside a block into clean UTF-8 plain text.
pub fn extract_block_plain_text(kind: &BlockKind) -> String {
    match kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => {
            let lines = group_spans_into_lines(spans);
            join_lines_plain_text(&lines)
        }
        BlockKind::Table { cells, .. } => cells
            .iter()
            .map(|c| {
                let lines = group_spans_into_lines(&c.spans);
                join_lines_plain_text(&lines)
            })
            .collect::<Vec<_>>()
            .join(" | "),
        BlockKind::Formula { latex } => latex.clone(),
        BlockKind::Figure { blob_ref } => format!("[Figure:{blob_ref}]"),
    }
}

/// Extracts the sequential heading outline (`H1`..`H6`) from an existing [`DocumentIr`].
pub fn extract_document_outline(doc: &DocumentIr) -> Vec<HeadingOutlineEntry> {
    let mut outline = Vec::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            if let BlockKind::Heading { level, .. } = &blk.kind {
                let title = extract_block_ir_plain_text(blk);
                if !title.is_empty() {
                    outline.push(HeadingOutlineEntry {
                        level: *level,
                        title,
                        page_index: page.index,
                        reading_order: blk.reading_order,
                        provenance: blk.provenance,
                    });
                }
            }
        }
    }
    outline
}

/// Refines a validated [`DocumentIr`] with semantic heading hierarchy (`H1`–`H6`), list splitting
/// and promotion, cross-line/cross-block paragraph merging, dehyphenation, and header/footer tagging.
pub fn reconstruct_semantic_text(
    doc: &DocumentIr,
    config: &ReconstructTextConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ReconstructedTextResult> {
    reconstruct_semantic_text_with_bold_signals(doc, config, &[], limits, cancel)
}

/// Refines a validated [`DocumentIr`] alongside span-level ink-density bold signals (`> 1.25x`
/// page median = `FontWeight::Bold`), enabling bold section-heading promotion and bullet lead-in
/// preservation even when OCR drops a bullet marker or font metrics match body height (`16.2.1`).
pub fn reconstruct_semantic_text_with_bold_signals(
    doc: &DocumentIr,
    config: &ReconstructTextConfig,
    span_weights: &[SpanWeightHint],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ReconstructedTextResult> {
    config.validate()?;
    validate_document_ir(doc, limits)?;
    cancel.check("semantic_text_start")?;

    let mut out_doc = doc.clone();
    let mut stats = SemanticTextStats {
        pages_processed: u32::try_from(out_doc.pages.len()).unwrap_or(u32::MAX),
        ..SemanticTextStats::default()
    };

    // Index per-(page, reading_order) span bold profiles once before mutating reading orders.
    let mut by_block: HashMap<(u32, u32), Vec<&SpanWeightHint>> = HashMap::new();
    for h in span_weights {
        by_block
            .entry((h.page_index.0, h.block_reading_order))
            .or_default()
            .push(h);
    }
    let mut all_bold_blocks: HashSet<(u32, u32)> = HashSet::new();
    let mut leadin_bold_blocks: HashSet<(u32, u32)> = HashSet::new();
    for (&key, hints) in &by_block {
        if hints.is_empty() {
            continue;
        }
        let bold_cnt = hints
            .iter()
            .filter(|h| h.weight == FontWeight::Bold)
            .count();
        if (bold_cnt as f32) / (hints.len() as f32) >= 0.80 {
            all_bold_blocks.insert(key);
        }
        let has_leading_bold = hints
            .iter()
            .any(|h| h.word_index <= 3 && h.weight == FontWeight::Bold);
        let tail_regular = hints
            .iter()
            .any(|h| h.word_index > 3 && h.weight == FontWeight::Regular);
        if has_leading_bold && (tail_regular || hints.len() <= 4) {
            leadin_bold_blocks.insert(key);
        }
    }

    let body_height_pt = estimate_document_body_height_pt(&out_doc);
    let margin_freqs = if config.detect_headers_footers {
        collect_margin_text_frequencies(&out_doc, config)
    } else {
        HashMap::new()
    };

    // Pass 1: per-page header/footer detection, list splitting/promotion, paragraph merging, dehyphenation.
    for page in &mut out_doc.pages {
        cancel.check("semantic_text_page")?;
        reconstruct_page_blocks(
            page,
            body_height_pt,
            config,
            &margin_freqs,
            &leadin_bold_blocks,
            &mut stats,
        )?;
    }

    // Pass 2: document-wide heading classification and H1..H6 hierarchy leveling.
    cancel.check("semantic_text_headings")?;
    classify_document_headings(
        &mut out_doc,
        body_height_pt,
        config,
        &all_bold_blocks,
        &mut stats,
    );

    // Final sequential reading_order normalization and strict schema validation.
    for page in &mut out_doc.pages {
        reindex_reading_order(&mut page.blocks);
    }
    validate_document_ir(&out_doc, limits)?;

    let outline = extract_document_outline(&out_doc);
    Ok(ReconstructedTextResult {
        document: out_doc,
        outline,
        stats,
    })
}

fn reconstruct_page_blocks(
    page: &mut PageIr,
    body_height_pt: f32,
    config: &ReconstructTextConfig,
    margin_freqs: &HashMap<String, usize>,
    leadin_bold_blocks: &HashSet<(u32, u32)>,
    stats: &mut SemanticTextStats,
) -> DocIntelResult<()> {
    let mut blocks = std::mem::take(&mut page.blocks);
    blocks.sort_by_key(|b| b.reading_order);

    // 0. Split trailing running margin bar (e.g. `"A framework for ML system design interviews | 13"`)
    // if OCR layout merged it as the last line of a bottom-of-page paragraph or list item.
    if config.detect_headers_footers {
        let mut split_blocks = Vec::with_capacity(blocks.len() + 2);
        for mut blk in blocks {
            let mut extracted_footer: Option<BlockIr> = None;
            if blk.bbox.y1 >= 0.86 && blk.lines.len() >= 2 {
                if let Some(last_line) = blk.lines.last() {
                    let last_txt = last_line.plain_text();
                    if last_line.bbox.y0 >= 0.84
                        && looks_like_running_margin_bar(&last_txt)
                        && last_txt.split_whitespace().count() <= 14
                    {
                        if let Some(footer_line) = blk.lines.pop() {
                            let footer_spans = footer_line.spans.clone();
                            let footer_bbox = footer_line.bbox;
                            let footer_conf = mean_span_confidence(&footer_spans, blk.confidence)?;
                            // Rebuild parent block's flat spans & bbox without the detached footer line.
                            let remaining_spans = spans_from_text_lines(&blk.lines);
                            if !remaining_spans.is_empty() {
                                if let Ok(rem_bbox) = union_text_span_boxes(&remaining_spans) {
                                    blk.bbox = rem_bbox;
                                }
                                match &mut blk.kind {
                                    BlockKind::Paragraph { spans }
                                    | BlockKind::ListItem { spans, .. }
                                    | BlockKind::Heading { spans, .. } => {
                                        *spans = remaining_spans;
                                    }
                                    _ => {}
                                }
                            }
                            extracted_footer = Some(BlockIr {
                                reading_order: blk.reading_order.saturating_add(1),
                                bbox: footer_bbox,
                                confidence: footer_conf,
                                provenance: if config.mark_inferred_layout_blocks {
                                    Provenance::InferredLayout
                                } else {
                                    blk.provenance
                                },
                                kind: BlockKind::HeaderFooter {
                                    is_header: false,
                                    spans: footer_spans,
                                },
                                lines: vec![footer_line],
                            });
                            stats.headers_footers_tagged =
                                stats.headers_footers_tagged.saturating_add(1);
                        }
                    }
                }
            }
            split_blocks.push(blk);
            if let Some(ftr) = extracted_footer {
                split_blocks.push(ftr);
            }
        }
        blocks = split_blocks;
    }

    // 1. Header/Footer margin classification.
    if config.detect_headers_footers {
        for blk in &mut blocks {
            if let Some(is_header) = detect_header_footer_candidate(
                blk,
                page.height_pt,
                body_height_pt,
                config,
                margin_freqs,
            ) {
                if let BlockKind::Paragraph { spans } | BlockKind::Heading { spans, .. } = &blk.kind
                {
                    let cloned = spans.clone();
                    blk.kind = BlockKind::HeaderFooter {
                        is_header,
                        spans: cloned,
                    };
                    if config.mark_inferred_layout_blocks {
                        blk.provenance = Provenance::InferredLayout;
                    }
                    stats.headers_footers_tagged = stats.headers_footers_tagged.saturating_add(1);
                }
            }
        }
    }

    // 2. List splitting and promotion inside Paragraphs.
    let mut after_lists = Vec::with_capacity(blocks.len());
    for blk in blocks {
        match &blk.kind {
            BlockKind::Paragraph { spans } => {
                let mut split = split_paragraph_lists(&blk, spans, config)?;
                for sb in &split {
                    if matches!(sb.kind, BlockKind::ListItem { .. }) {
                        stats.list_items_reconstructed =
                            stats.list_items_reconstructed.saturating_add(1);
                    }
                }
                after_lists.append(&mut split);
            }
            BlockKind::ListItem { .. } => {
                stats.list_items_reconstructed = stats.list_items_reconstructed.saturating_add(1);
                after_lists.push(blk);
            }
            _ => after_lists.push(blk),
        }
    }

    // Preserve standalone elevated decimal headings (e.g. `"1. Introduction"` followed by prose)
    // instead of trapping them as a single-item ordered list.
    let list_len = after_lists.len();
    let revert_to_heading_candidate: Vec<bool> = (0..list_len)
        .map(|idx| {
            let BlockKind::ListItem {
                ordered: true,
                spans,
            } = &after_lists[idx].kind
            else {
                return false;
            };
            let prev_is_list =
                idx > 0 && matches!(after_lists[idx - 1].kind, BlockKind::ListItem { .. });
            let next_is_list = idx + 1 < list_len
                && matches!(after_lists[idx + 1].kind, BlockKind::ListItem { .. });
            if prev_is_list || next_is_list {
                return false;
            }
            let lines = extract_block_lines(&after_lists[idx]);
            if lines.len() != 1 {
                return false;
            }
            let txt = join_lines_plain_text(&lines);
            let h_pt = representative_span_height_pt(spans, page.height_pt);
            dotted_section_depth(&txt).is_some()
                && !ends_with_sentence_terminal(&txt)
                && h_pt >= body_height_pt * 1.12
        })
        .collect();
    for (idx, revert) in revert_to_heading_candidate.into_iter().enumerate() {
        if revert {
            if let BlockKind::ListItem { spans, .. } = &after_lists[idx].kind {
                let cloned = spans.clone();
                after_lists[idx].kind = BlockKind::Paragraph { spans: cloned };
                stats.list_items_reconstructed = stats.list_items_reconstructed.saturating_sub(1);
            }
        }
    }

    // Step 2b: Promote bullet-less definition items (`"Logistic regression: ..."`,
    // `"Neural networks: These models consist..."`) that either directly follow a list intro
    // paragraph ending in `:` or directly continue an unordered bullet list in the same column (`16.2.1`).
    let list_intro_flags: Vec<bool> = after_lists
        .iter()
        .map(|b| {
            matches!(b.kind, BlockKind::Paragraph { .. }) && {
                let t = extract_block_ir_plain_text(b);
                let trimmed = t.trim_end();
                trimmed.ends_with(':') && !starts_with_list_definition_lead_in(trimmed)
            }
        })
        .collect();
    let def_leadin_flags: Vec<bool> = after_lists
        .iter()
        .map(|b| {
            matches!(b.kind, BlockKind::Paragraph { .. })
                && starts_with_list_definition_lead_in(&extract_block_ir_plain_text(b))
        })
        .collect();

    let mut prev_unordered_list: Option<(f32, f32)> = None;
    let mut prev_list_intro: Option<(f32, f32)> = None;
    let total_after_lists = after_lists.len();
    for idx in 0..total_after_lists {
        let next_is_list_or_def = idx + 1 < total_after_lists
            && (matches!(after_lists[idx + 1].kind, BlockKind::ListItem { .. })
                || def_leadin_flags[idx + 1]);
        let blk = &mut after_lists[idx];
        let mut reset_list = true;
        let mut next_intro: Option<(f32, f32)> = None;
        if let BlockKind::ListItem { ordered: false, .. } = &blk.kind {
            prev_unordered_list = Some((blk.bbox.x0, blk.bbox.y1));
            reset_list = false;
        } else if let BlockKind::Paragraph { spans } = &blk.kind {
            let txt = extract_block_ir_plain_text(blk);
            let has_leadin_bold = leadin_bold_blocks.contains(&(page.index.0, blk.reading_order));
            let is_def = starts_with_list_definition_lead_in(&txt)
                || (has_leadin_bold && (txt.contains(": ") || txt.split_whitespace().count() >= 5));
            let mut promote = false;
            if let Some((list_x0, prev_y1)) = prev_unordered_list {
                let gap = blk.bbox.y0 - prev_y1;
                let same_list_col =
                    blk.bbox.x0 >= list_x0 - 0.025 && blk.bbox.x0 <= list_x0 + 0.065;
                if gap <= 0.06 && same_list_col && is_def {
                    promote = true;
                } else if gap <= 0.06 && same_list_col && next_is_list_or_def {
                    // Keep the unordered list chain alive across a single OCR-damaged line
                    // (e.g. a dropped colon) when the very next block is a clear definition item.
                    prev_unordered_list = Some((list_x0, blk.bbox.y1));
                    reset_list = false;
                }
            } else if let Some((intro_x0, intro_y1)) = prev_list_intro {
                let gap = blk.bbox.y0 - intro_y1;
                let indented_or_series =
                    blk.bbox.x0 >= intro_x0 + 0.008 || next_is_list_or_def || has_leadin_bold;
                if gap <= 0.06 && is_def && indented_or_series {
                    promote = true;
                }
            }
            if promote {
                let cloned = spans.clone();
                blk.kind = BlockKind::ListItem {
                    ordered: false,
                    spans: cloned,
                };
                if config.mark_inferred_layout_blocks {
                    blk.provenance = Provenance::InferredLayout;
                }
                stats.list_items_reconstructed = stats.list_items_reconstructed.saturating_add(1);
                prev_unordered_list = Some((blk.bbox.x0, blk.bbox.y1));
                reset_list = false;
            } else if list_intro_flags[idx] {
                next_intro = Some((blk.bbox.x0, blk.bbox.y1));
            }
        }
        if reset_list {
            prev_unordered_list = None;
        }
        prev_list_intro = next_intro;
    }

    // 3. Adjacent Paragraph flow merging (handles wrapped prose & hyphen breaks across blocks).
    let mut merged = Vec::with_capacity(after_lists.len());
    for blk in after_lists {
        if let Some(prev) = merged.last_mut() {
            if should_merge_paragraphs(prev, &blk, page.height_pt, config) {
                merge_second_paragraph_into_first(prev, blk, config)?;
                stats.paragraphs_merged = stats.paragraphs_merged.saturating_add(1);
                continue;
            }
        }
        merged.push(blk);
    }

    // 4. Dehyphenation inside Paragraph and ListItem blocks.
    if config.enable_dehyphenation {
        for blk in &mut merged {
            dehyphenate_block_spans(blk, stats)?;
        }
    }

    reindex_reading_order(&mut merged);
    page.blocks = merged;
    Ok(())
}

fn detect_header_footer_candidate(
    blk: &BlockIr,
    page_height_pt: f32,
    body_height_pt: f32,
    config: &ReconstructTextConfig,
    margin_freqs: &HashMap<String, usize>,
) -> Option<bool> {
    let spans = match &blk.kind {
        BlockKind::Paragraph { spans } => spans,
        BlockKind::Heading { spans, .. } => spans,
        BlockKind::HeaderFooter { is_header, .. } => return Some(*is_header),
        _ => return None,
    };
    if spans.is_empty() {
        return None;
    }

    let lines = extract_block_lines(blk);
    if lines.len() > 2 {
        return None;
    }
    let text = join_lines_plain_text(&lines);
    let word_cnt = text.split_whitespace().count();
    if word_cnt == 0 || word_cnt > 12 {
        return None;
    }

    let blk_h_pt = representative_span_height_pt(spans, page_height_pt);
    let running_bar = looks_like_running_margin_bar(&text);
    // Allow running book footers/headers (`"4 | Chapter 1..."`) up to `2.20x` body height
    // because bottom-edge scan curvature can slightly inflate OCR box height.
    let max_hf_ratio = if running_bar { 2.20 } else { 1.15 };
    let is_compact_font = blk_h_pt <= body_height_pt * max_hf_ratio;
    if !is_compact_font {
        return None;
    }

    let repeats = margin_freqs
        .get(&normalize_margin_key(&text))
        .copied()
        .unwrap_or(0)
        >= 2;
    let is_page_num = looks_like_page_number(&text) || running_bar;

    if blk.bbox.y1 <= config.header_band_max_y
        && (repeats || is_page_num || blk.bbox.y1 <= config.header_band_max_y * 0.6)
    {
        return Some(true);
    }
    let footer_min_y = if running_bar {
        config.footer_band_min_y.min(0.84)
    } else {
        config.footer_band_min_y
    };
    if blk.bbox.y0 >= footer_min_y && (repeats || is_page_num || blk.bbox.y0 >= 0.945) {
        return Some(false);
    }
    None
}

/// Returns `true` if `text` is a figure, diagram, chart, or table caption (`7.1.1`),
/// preventing accidental promotion to headings or coalescing into body paragraphs.
#[must_use]
pub fn is_caption_text(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 220 {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    const PREFIXES: [&str; 6] = ["figure ", "fig. ", "fig ", "table ", "chart ", "diagram "];
    for prefix in PREFIXES {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn collect_margin_text_frequencies(
    doc: &DocumentIr,
    config: &ReconstructTextConfig,
) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            let in_margin =
                blk.bbox.y1 <= config.header_band_max_y || blk.bbox.y0 >= config.footer_band_min_y;
            if !in_margin {
                continue;
            }
            if matches!(
                blk.kind,
                BlockKind::Paragraph { .. }
                    | BlockKind::Heading { .. }
                    | BlockKind::HeaderFooter { .. }
            ) {
                let text = extract_block_ir_plain_text(blk);
                let key = normalize_margin_key(&text);
                if !key.is_empty() && text.split_whitespace().count() <= 12 {
                    *counts.entry(key).or_insert(0) += 1;
                }
            }
        }
    }
    counts
}

fn normalize_margin_key(text: &str) -> String {
    text.split_whitespace()
        .map(|w| {
            if w.chars().all(|c| c.is_ascii_digit()) {
                "#"
            } else {
                w
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn looks_like_page_number(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() > 24 {
        return false;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    let lower = t.to_lowercase();
    if lower.starts_with("page ") || lower.starts_with("p. ") || lower.starts_with("pg. ") {
        return lower.chars().any(|c| c.is_ascii_digit());
    }
    // Patterns like "1 / 5", "- 2 -", "| 4 |".
    let digits_only: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
    let letters_only: String = t.chars().filter(|c| c.is_alphabetic()).collect();
    !digits_only.is_empty() && letters_only.is_empty() && t.len() <= 12
}

/// Recognizes single-page running book footers/headers like `"2 | Chapter 1. Introduction"`,
/// `"Appendix A | 14"`, or OCR'd vertical-bar variants like `"... interviews I 13"`.
fn looks_like_running_margin_bar(text: &str) -> bool {
    let t = text.trim();
    if t.contains('|')
        && t.split('|').any(|seg| {
            let s = seg.trim();
            !s.is_empty() && s.len() <= 6 && s.chars().all(|c| c.is_ascii_digit())
        })
    {
        return true;
    }
    let tokens: Vec<&str> = t.split_whitespace().collect();
    if tokens.len() >= 3 {
        let is_short_page_num = |s: &str| -> bool {
            !s.is_empty() && s.len() <= 4 && s.chars().all(|c| c.is_ascii_digit())
        };
        let is_bar_sep = |s: &str| -> bool { matches!(s, "|" | "I" | "l" | "/" | "!") };
        if (is_short_page_num(tokens[0]) && is_bar_sep(tokens[1]))
            || (is_bar_sep(tokens[tokens.len() - 2]) && is_short_page_num(tokens[tokens.len() - 1]))
        {
            return true;
        }
    }
    false
}

fn split_paragraph_lists(
    orig: &BlockIr,
    spans: &[TextSpan],
    config: &ReconstructTextConfig,
) -> DocIntelResult<Vec<BlockIr>> {
    let lines = block_lines_as_ir(orig, spans)?;
    if lines.is_empty() {
        return Ok(vec![orig.clone()]);
    }

    let marker_flags: Vec<Option<ParsedListMarker>> = lines
        .iter()
        .map(|ln| parse_list_marker(&ln.plain_text()))
        .collect();

    if marker_flags.iter().all(Option::is_none) {
        return Ok(vec![orig.clone()]);
    }

    enum PendingGroup {
        Paragraph(Vec<TextLine>),
        List {
            ordered: bool,
            marker_x0: f32,
            lines: Vec<TextLine>,
        },
    }

    let mut groups: Vec<PendingGroup> = Vec::new();
    for (idx, line) in lines.into_iter().enumerate() {
        let marker = &marker_flags[idx];
        let line_x0 = line
            .spans
            .first()
            .map(|s| s.bbox.x0)
            .unwrap_or(line.indent_x0);
        let line_h = line.bbox.height().max(0.006);

        if let Some(m) = marker {
            groups.push(PendingGroup::List {
                ordered: m.ordered,
                marker_x0: line_x0,
                lines: vec![line],
            });
            continue;
        }

        // Check whether an un-markered line continues an open list item (hanging indent or mid-sentence
        // wrapped line). A line dropping back to the marker margin after terminal punctuation starts prose.
        let mut appended_to_list = false;
        if let Some(PendingGroup::List {
            marker_x0,
            lines: item_lines,
            ..
        }) = groups.last_mut()
        {
            let prev_y1 = item_lines.last().map(|l| l.bbox.y1).unwrap_or(0.0);
            let cur_y0 = line.bbox.y0;
            let gap = cur_y0 - prev_y1;
            let prev_ended_sentence = item_lines
                .last()
                .map(|l| ends_with_sentence_terminal(&l.plain_text()))
                .unwrap_or(false);
            let returned_to_margin = line_x0 <= *marker_x0 + 0.008 && prev_ended_sentence;
            if !returned_to_margin
                && gap <= line_h.max(0.01) * 1.45
                && line_x0 >= *marker_x0 - 0.008
            {
                item_lines.push(line.clone());
                appended_to_list = true;
            }
        }
        if appended_to_list {
            continue;
        }

        if let Some(PendingGroup::Paragraph(p_lines)) = groups.last_mut() {
            p_lines.push(line);
        } else {
            groups.push(PendingGroup::Paragraph(vec![line]));
        }
    }

    let split_occurred = groups.len() > 1;
    let keep_atomic_lines = !orig.lines.is_empty();
    let mut out = Vec::with_capacity(groups.len());
    for g in groups {
        match g {
            PendingGroup::Paragraph(mut p_lines) => {
                let flat = spans_from_text_lines(&p_lines);
                let bbox = union_text_span_boxes(&flat)?;
                let conf = mean_span_confidence(&flat, orig.confidence)?;
                for (l_idx, tl) in p_lines.iter_mut().enumerate() {
                    tl.reading_order = u32::try_from(l_idx).unwrap_or(u32::MAX);
                }
                out.push(BlockIr {
                    reading_order: orig.reading_order,
                    bbox,
                    confidence: conf,
                    provenance: if split_occurred && config.mark_inferred_layout_blocks {
                        Provenance::InferredLayout
                    } else {
                        orig.provenance
                    },
                    kind: BlockKind::Paragraph { spans: flat },
                    lines: if keep_atomic_lines {
                        p_lines
                    } else {
                        Vec::new()
                    },
                });
            }
            PendingGroup::List {
                ordered, mut lines, ..
            } => {
                let flat = spans_from_text_lines(&lines);
                let bbox = union_text_span_boxes(&flat)?;
                let conf = mean_span_confidence(&flat, orig.confidence)?;
                for (l_idx, tl) in lines.iter_mut().enumerate() {
                    tl.reading_order = u32::try_from(l_idx).unwrap_or(u32::MAX);
                }
                out.push(BlockIr {
                    reading_order: orig.reading_order,
                    bbox,
                    confidence: conf,
                    provenance: if config.mark_inferred_layout_blocks {
                        Provenance::InferredLayout
                    } else {
                        orig.provenance
                    },
                    kind: BlockKind::ListItem {
                        ordered,
                        spans: flat,
                    },
                    lines: if keep_atomic_lines { lines } else { Vec::new() },
                });
            }
        }
    }
    Ok(out)
}

fn should_merge_paragraphs(
    prev: &BlockIr,
    next: &BlockIr,
    page_height_pt: f32,
    config: &ReconstructTextConfig,
) -> bool {
    let (BlockKind::Paragraph { spans: prev_spans }, BlockKind::Paragraph { spans: next_spans }) =
        (&prev.kind, &next.kind)
    else {
        return false;
    };
    if prev_spans.is_empty() || next_spans.is_empty() {
        return false;
    }

    // Must share the same horizontal column corridor.
    let min_w = prev.bbox.width().min(next.bbox.width()).max(1e-4);
    let overlap_x = (prev.bbox.x1.min(next.bbox.x1) - prev.bbox.x0.max(next.bbox.x0)).max(0.0);
    if overlap_x / min_w < 0.45 {
        return false;
    }

    // Font sizes must be visually compatible.
    let prev_h = representative_span_height_pt(prev_spans, page_height_pt).max(1.0);
    let next_h = representative_span_height_pt(next_spans, page_height_pt).max(1.0);
    if prev_h.max(next_h) / prev_h.min(next_h) > 1.25 {
        return false;
    }

    // Check vertical flow distance relative to average line height.
    let line_h_norm = ((prev_h + next_h) * 0.5 / page_height_pt.max(1.0)).max(0.008);
    let gap = next.bbox.y0 - prev.bbox.y1;
    if gap < -line_h_norm * 0.30 || gap > line_h_norm * config.max_paragraph_gap_factor {
        return false;
    }

    // Never coalesce distinct captions (`Figure 1.1: ...`, `Table 2: ...`) or `"Term: Desc"` items into prose paragraphs.
    let prev_lines = extract_block_lines(prev);
    let next_lines = extract_block_lines(next);
    let prev_text = join_lines_plain_text(&prev_lines);
    let next_text = join_lines_plain_text(&next_lines);
    if is_caption_text(&prev_text)
        || is_caption_text(&next_text)
        || looks_like_leadin_item_text(&next_text)
    {
        return false;
    }

    if ends_with_breakable_hyphen(&prev_text) && starts_with_lowercase_alpha(&next_text) {
        return true;
    }

    if prev_text.trim_end().ends_with(':') {
        return false;
    }
    if !starts_with_lowercase_alpha(&next_text)
        && (looks_like_standalone_block_heading(&prev_text, prev_lines.len(), prev.bbox.width())
            || looks_like_standalone_block_heading(&next_text, next_lines.len(), next.bbox.width()))
    {
        return false;
    }

    // Avoid collapsing two intentionally distinct paragraphs:
    // if `next` has a strong first-line indent OR `prev` ended a full sentence well short of right edge
    // OR `prev` is a compact single-line terminal sentence (`"Let's dive in."`).
    let next_first_x0 = next_lines
        .first()
        .and_then(|l| l.first())
        .map(|s| s.bbox.x0)
        .unwrap_or(next.bbox.x0);
    let prev_body_x0 = prev.bbox.x0;
    let next_indented = next_first_x0 - prev_body_x0 >= 0.015;

    let prev_last_x1 = prev_lines
        .last()
        .and_then(|l| l.last())
        .map(|s| s.bbox.x1)
        .unwrap_or(prev.bbox.x1);
    let ended_short = ((prev.bbox.width() > 0.18
        && (prev.bbox.x1 - prev_last_x1) >= 0.14 * prev.bbox.width())
        || (prev_lines.len() == 1 && prev.bbox.width() < 0.55))
        && ends_with_sentence_terminal(&prev_text);

    // Distinct full-width paragraphs separated by an inter-paragraph vertical gap
    // (wider than the internal line-to-line gap inside `prev`) must stay separate.
    let inter_paragraph_gap =
        if ends_with_sentence_terminal(&prev_text) && !starts_with_lowercase_alpha(&next_text) {
            let mut inner_gaps: Vec<f32> = prev_lines
                .windows(2)
                .filter_map(|pair| {
                    let y1_a = pair[0].iter().map(|s| s.bbox.y1).fold(0.0f32, f32::max);
                    let y0_b = pair[1].iter().map(|s| s.bbox.y0).fold(1.0f32, f32::min);
                    let g = y0_b - y1_a;
                    (g >= 0.0).then_some(g)
                })
                .collect();
            if !inner_gaps.is_empty() {
                inner_gaps.sort_by(f32::total_cmp);
                let med_inner_gap = inner_gaps[inner_gaps.len() / 2];
                gap > (med_inner_gap * 1.45).max(line_h_norm * 0.45)
            } else {
                gap > line_h_norm * 0.65
            }
        } else {
            false
        };

    !(next_indented || ended_short || inter_paragraph_gap)
}

fn looks_like_leadin_item_text(text: &str) -> bool {
    let trimmed = text.trim();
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

fn looks_like_standalone_block_heading(text: &str, line_count: usize, block_width: f32) -> bool {
    let t = text.trim();
    if line_count != 1 || t.is_empty() || t.chars().count() > 60 || block_width >= 0.60 {
        return false;
    }
    let words = t.split_whitespace().count();
    if words == 0 || words > 6 {
        return false;
    }
    if matches!(t.chars().last(), Some('.' | ',' | ';' | ':' | '?' | '!')) {
        return false;
    }
    t.chars().next().is_some_and(|c| c.is_uppercase())
}

fn merge_second_paragraph_into_first(
    first: &mut BlockIr,
    mut second: BlockIr,
    config: &ReconstructTextConfig,
) -> DocIntelResult<()> {
    let BlockKind::Paragraph {
        spans: mut second_spans,
    } = second.kind
    else {
        return Ok(());
    };
    let BlockKind::Paragraph { spans: first_spans } = &mut first.kind else {
        return Ok(());
    };
    if !first.lines.is_empty() || !second.lines.is_empty() {
        if first.lines.is_empty() && !first_spans.is_empty() {
            for (idx, line_spans) in group_spans_into_lines(first_spans).into_iter().enumerate() {
                let bbox = union_text_span_boxes(&line_spans)?;
                let conf = mean_span_confidence(&line_spans, first.confidence)?;
                first.lines.push(TextLine::new(
                    bbox,
                    u32::try_from(idx).unwrap_or(u32::MAX),
                    conf,
                    line_spans,
                ));
            }
        }
        if second.lines.is_empty() && !second_spans.is_empty() {
            for (idx, line_spans) in group_spans_into_lines(&second_spans)
                .into_iter()
                .enumerate()
            {
                let bbox = union_text_span_boxes(&line_spans)?;
                let conf = mean_span_confidence(&line_spans, second.confidence)?;
                second.lines.push(TextLine::new(
                    bbox,
                    u32::try_from(idx).unwrap_or(u32::MAX),
                    conf,
                    line_spans,
                ));
            }
        }
        first.lines.append(&mut second.lines);
        for (idx, tl) in first.lines.iter_mut().enumerate() {
            tl.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
        }
    }
    first_spans.append(&mut second_spans);
    first.bbox = union_text_span_boxes(first_spans)?;
    first.confidence = mean_span_confidence(first_spans, first.confidence)?;
    if config.mark_inferred_layout_blocks {
        first.provenance = Provenance::InferredLayout;
    }
    Ok(())
}

fn dehyphenate_block_spans(blk: &mut BlockIr, stats: &mut SemanticTextStats) -> DocIntelResult<()> {
    if !blk.lines.is_empty()
        && matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. }
        )
    {
        if blk.lines.len() >= 2 {
            let mut i = 0usize;
            while i + 1 < blk.lines.len() {
                let should_join = {
                    let tail_txt = blk.lines[i]
                        .spans
                        .last()
                        .map(|s| s.text.as_str())
                        .unwrap_or_default();
                    let head_txt = blk.lines[i + 1]
                        .spans
                        .first()
                        .map(|s| s.text.as_str())
                        .unwrap_or_default();
                    ends_with_breakable_hyphen(tail_txt) && starts_with_lowercase_alpha(head_txt)
                };
                if should_join && !blk.lines[i + 1].spans.is_empty() {
                    let head = blk.lines[i + 1].spans.remove(0);
                    if let Some(tail) = blk.lines[i].spans.last_mut() {
                        let trimmed_tail = tail.text.trim_end();
                        let stripped_len = trimmed_tail
                            .chars()
                            .last()
                            .map(|c| trimmed_tail.len() - c.len_utf8())
                            .unwrap_or(trimmed_tail.len());
                        let prefix = &trimmed_tail[..stripped_len];
                        let suffix = head.text.trim_start();
                        tail.text = format!("{prefix}{suffix}");
                        tail.confidence =
                            Confidence::new(tail.confidence.value().min(head.confidence.value()))?;
                        tail.is_handwritten = tail.is_handwritten || head.is_handwritten;
                        stats.words_dehyphenated = stats.words_dehyphenated.saturating_add(1);
                    }
                    if blk.lines[i + 1].spans.is_empty() {
                        blk.lines.remove(i + 1);
                    } else {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
            for (idx, tl) in blk.lines.iter_mut().enumerate() {
                tl.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
            }
            let updated = spans_from_text_lines(&blk.lines);
            if !updated.is_empty() {
                blk.confidence = mean_span_confidence(&updated, blk.confidence)?;
                match &mut blk.kind {
                    BlockKind::Paragraph { spans } | BlockKind::ListItem { spans, .. } => {
                        *spans = updated;
                    }
                    _ => {}
                }
            }
        }
        return Ok(());
    }

    let spans = match &mut blk.kind {
        BlockKind::Paragraph { spans } | BlockKind::ListItem { spans, .. } => spans,
        _ => return Ok(()),
    };
    if spans.len() < 2 {
        return Ok(());
    }

    let mut lines = group_spans_into_lines(spans);
    if lines.len() < 2 {
        return Ok(());
    }

    let mut removed_head_boxes = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        let should_join = {
            let tail_txt = lines[i].last().map(|s| s.text.as_str()).unwrap_or_default();
            let head_txt = lines[i + 1]
                .first()
                .map(|s| s.text.as_str())
                .unwrap_or_default();
            ends_with_breakable_hyphen(tail_txt) && starts_with_lowercase_alpha(head_txt)
        };

        if should_join {
            let mut next_line = lines.remove(i + 1);
            let head = next_line.remove(0);
            removed_head_boxes.push(head.bbox);
            if let Some(tail) = lines[i].last_mut() {
                let trimmed_tail = tail.text.trim_end();
                let stripped_len = trimmed_tail
                    .chars()
                    .last()
                    .map(|c| trimmed_tail.len() - c.len_utf8())
                    .unwrap_or(trimmed_tail.len());
                let prefix = &trimmed_tail[..stripped_len];
                let suffix = head.text.trim_start();
                tail.text = format!("{prefix}{suffix}");
                // Keep `tail.bbox` anchored at the line-end word so line-band height and x-order stay valid.
                tail.confidence =
                    Confidence::new(tail.confidence.value().min(head.confidence.value()))?;
                tail.is_handwritten = tail.is_handwritten || head.is_handwritten;
                stats.words_dehyphenated = stats.words_dehyphenated.saturating_add(1);
            }
            if !next_line.is_empty() {
                lines.insert(i + 1, next_line);
            }
        } else {
            i += 1;
        }
    }

    let updated: Vec<TextSpan> = lines.into_iter().flatten().collect();
    if !updated.is_empty() {
        let mut bbox = union_text_span_boxes(&updated)?;
        for hb in removed_head_boxes {
            bbox = docintel_types::NormalizedBBox::new(
                bbox.x0.min(hb.x0),
                bbox.y0.min(hb.y0),
                bbox.x1.max(hb.x1),
                bbox.y1.max(hb.y1),
            )?;
        }
        blk.bbox = bbox;
        blk.confidence = mean_span_confidence(&updated, blk.confidence)?;
        *spans = updated;
    }
    Ok(())
}

fn block_is_uncertain_or_low_conf(blk: &BlockIr) -> bool {
    if blk.confidence.value() < 0.80
        || blk.lines.iter().any(|l| {
            l.confidence.value() < 0.80
                || l.spans
                    .iter()
                    .any(|s| s.confidence.value() < 0.80 || s.is_handwritten)
        })
    {
        return true;
    }
    match &blk.kind {
        BlockKind::Heading { spans, .. }
        | BlockKind::Paragraph { spans }
        | BlockKind::ListItem { spans, .. }
        | BlockKind::HeaderFooter { spans, .. } => spans
            .iter()
            .any(|s| s.confidence.value() < 0.80 || s.is_handwritten),
        _ => false,
    }
}

fn block_sits_between_matching_indent_lists(blocks: &[BlockIr], idx: usize) -> bool {
    if idx == 0 || idx + 1 >= blocks.len() {
        return false;
    }
    matches!(blocks[idx - 1].kind, BlockKind::ListItem { .. })
        && matches!(blocks[idx + 1].kind, BlockKind::ListItem { .. })
        && (blocks[idx - 1].bbox.x0 - blocks[idx + 1].bbox.x0).abs() <= 0.045
}

fn compute_page_median_line_gap(page: &PageIr) -> f32 {
    let mut boxes: Vec<docintel_types::NormalizedBBox> = Vec::new();
    for blk in &page.blocks {
        if !matches!(
            blk.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. } | BlockKind::Heading { .. }
        ) {
            continue;
        }
        if !blk.lines.is_empty() {
            for tl in &blk.lines {
                boxes.push(tl.bbox);
            }
        } else {
            boxes.push(blk.bbox);
        }
    }
    boxes.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let mut gaps: Vec<f32> = Vec::new();
    for pair in boxes.windows(2) {
        let g = pair[1].y0 - pair[0].y1;
        if g > 0.0005 && g < 0.045 {
            gaps.push(g);
        }
    }
    if gaps.is_empty() {
        return 0.012;
    }
    gaps.sort_by(f32::total_cmp);
    gaps[(gaps.len() - 1) / 2].clamp(0.005, 0.025)
}

fn ensure_demoted_list_item_prefix(spans: &mut [TextSpan], lines: &mut [TextLine], ordered: bool) {
    if ordered {
        return;
    }
    let full: String = spans
        .iter()
        .map(|s| s.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = full.trim_start();
    if trimmed.is_empty() {
        return;
    }
    if let Some(parsed) = parse_list_marker(trimmed) {
        if !parsed.ordered && !trimmed.starts_with("• ") {
            if let Some(first_sp) = spans.first_mut() {
                let normalized_rest = first_sp
                    .text
                    .trim_start()
                    .strip_prefix(&parsed.marker)
                    .map(str::trim_start)
                    .unwrap_or_else(|| first_sp.text.trim_start());
                first_sp.text = format!("• {normalized_rest}");
            }
            if let Some(first_line) = lines.first_mut() {
                if let Some(first_lsp) = first_line.spans.first_mut() {
                    let normalized_rest = first_lsp
                        .text
                        .trim_start()
                        .strip_prefix(&parsed.marker)
                        .map(str::trim_start)
                        .unwrap_or_else(|| first_lsp.text.trim_start());
                    first_lsp.text = format!("• {normalized_rest}");
                }
            }
        }
        return;
    }
    if let Some(first_sp) = spans.first_mut() {
        let t = first_sp.text.trim_start();
        if !t.starts_with('•') {
            first_sp.text = format!("• {t}");
        }
    }
    if let Some(first_line) = lines.first_mut() {
        if let Some(first_lsp) = first_line.spans.first_mut() {
            let t = first_lsp.text.trim_start();
            if !t.starts_with('•') {
                first_lsp.text = format!("• {t}");
            }
        }
    }
}

fn check_heading_list_demotion(
    prev_blk: Option<&BlockIr>,
    blk: &BlockIr,
    next_blk: Option<&BlockIr>,
    text: &str,
    median_line_gap: f32,
) -> Option<bool> {
    let trimmed = text.trim();
    if let Some(marker) = parse_list_marker(trimmed) {
        if !marker.ordered {
            return Some(false);
        }
        // Only treat numbered markers (`1. ...`) as a list item if the block arrived as a spurious
        // non-direct Heading OR sits directly above a matching-indent ListItem OR is not a larger
        // dotted section title.
        let is_non_direct_heading = matches!(blk.kind, BlockKind::Heading { .. })
            && blk.provenance != Provenance::RecoveredDirect;
        if is_non_direct_heading
            || next_blk.is_some_and(|n| matches!(n.kind, BlockKind::ListItem { .. }))
        {
            return Some(true);
        }
    }

    if let Some(next) = next_blk {
        if let BlockKind::ListItem { ordered, .. } = &next.kind {
            let v_gap = next.bbox.y0 - blk.bbox.y1;
            let same_indent = (blk.bbox.x0 - next.bbox.x0).abs() < 0.025;
            if next.bbox.y0 >= blk.bbox.y0 - 0.004
                && v_gap <= (1.5 * median_line_gap).max(0.012)
                && same_indent
            {
                return Some(*ordered);
            }
        }
    }

    // Indented sibling pair/run immediately beneath a colon-terminated intro paragraph when OCR
    // dropped small `•` bullets: prevent the first indented bullet from promoting to Heading.
    let gap_tol = (1.5 * median_line_gap).max(0.012);
    if let (Some(prev), Some(next)) = (prev_blk, next_blk) {
        if matches!(prev.kind, BlockKind::Paragraph { .. })
            && dotted_section_depth(trimmed).is_none()
            && blk.lines.len() <= 2
            && trimmed.split_whitespace().count() <= 14
        {
            let prev_txt = extract_block_ir_plain_text(prev);
            let prev_trimmed = prev_txt.trim();
            let prev_ends_colon = prev_trimmed.ends_with(':');
            let indented_from_intro = blk.bbox.x0 > prev.bbox.x0 + 0.008;
            let v_gap_prev = blk.bbox.y0 - prev.bbox.y1;
            let v_gap_next = next.bbox.y0 - blk.bbox.y1;
            let same_indent_next = (blk.bbox.x0 - next.bbox.x0).abs() < 0.015;
            let next_txt = extract_block_ir_plain_text(next);
            let next_short = next.lines.len() <= 2 && next_txt.split_whitespace().count() <= 14;
            if prev_ends_colon
                && indented_from_intro
                && v_gap_prev >= -0.004
                && v_gap_prev <= (2.4 * median_line_gap).max(0.025)
                && v_gap_next >= -0.004
                && v_gap_next <= gap_tol
                && same_indent_next
                && next_short
            {
                return Some(false);
            }
        }
    }

    None
}

fn classify_document_headings(
    doc: &mut DocumentIr,
    body_height_pt: f32,
    config: &ReconstructTextConfig,
    all_bold_blocks: &HashSet<(u32, u32)>,
    stats: &mut SemanticTextStats,
) {
    // First pass: collect candidate blocks (both existing Headings and short Paragraph promotions),
    // alongside whether numbered/bulleted list neighbors reject heading promotion.
    let mut candidate_heights: Vec<f32> = Vec::new();
    let total_pages = doc.pages.len();

    for page in &doc.pages {
        let n_blocks = page.blocks.len();
        let median_line_gap = compute_page_median_line_gap(page);
        for idx in 0..n_blocks {
            let prev_is_list =
                idx > 0 && matches!(page.blocks[idx - 1].kind, BlockKind::ListItem { .. });
            let next_blk = page.blocks.get(idx + 1);
            let next_is_list =
                next_blk.is_some_and(|n| matches!(n.kind, BlockKind::ListItem { .. }));
            let between_matching_lists =
                block_sits_between_matching_indent_lists(&page.blocks, idx);

            let blk = &page.blocks[idx];
            let uncertain_or_low = block_is_uncertain_or_low_conf(blk);
            let (is_existing_heading, spans) = match &blk.kind {
                BlockKind::Heading { spans, .. } => (true, spans),
                BlockKind::Paragraph { spans } => (false, spans),
                _ => continue,
            };

            let lines = extract_block_lines(blk);
            let text = join_lines_plain_text(&lines);
            let prev_blk = idx.checked_sub(1).and_then(|pi| page.blocks.get(pi));
            if check_heading_list_demotion(prev_blk, blk, next_blk, &text, median_line_gap)
                .is_some()
                || between_matching_lists
                || (uncertain_or_low && blk.provenance != Provenance::RecoveredDirect)
            {
                continue;
            }

            let h_pt = representative_span_height_pt(spans, page.height_pt);
            let is_all_bold = all_bold_blocks.contains(&(page.index.0, blk.reading_order));

            let promote = if is_existing_heading {
                !should_demote_false_heading(&text, prev_is_list || next_is_list, false)
            } else {
                is_heading_candidate(
                    &text,
                    lines.len(),
                    h_pt,
                    body_height_pt,
                    prev_is_list || next_is_list,
                    is_all_bold,
                    config,
                )
            };

            if promote {
                candidate_heights.push(h_pt);
            }
        }
    }

    // Build distinct descending size tiers (clustered within 8% tolerance).
    candidate_heights.sort_by(|a, b| b.total_cmp(a));
    let mut size_tiers: Vec<f32> = Vec::new();
    for h in candidate_heights {
        if size_tiers
            .last()
            .is_none_or(|&prev| (prev - h) / prev.max(1.0) > 0.08)
        {
            size_tiers.push(h);
        }
    }

    let mut prev_level = 1u8;
    for (p_idx, page) in doc.pages.iter_mut().enumerate() {
        let n_blocks = page.blocks.len();
        let median_line_gap = compute_page_median_line_gap(page);
        // Snapshot neighbor list flags & list-demotion verdicts before mutating blocks on this page.
        let list_neighbor: Vec<bool> = (0..n_blocks)
            .map(|i| {
                (i > 0 && matches!(page.blocks[i - 1].kind, BlockKind::ListItem { .. }))
                    || (i + 1 < n_blocks
                        && matches!(page.blocks[i + 1].kind, BlockKind::ListItem { .. }))
            })
            .collect();
        let between_lists: Vec<bool> = (0..n_blocks)
            .map(|i| block_sits_between_matching_indent_lists(&page.blocks, i))
            .collect();
        let mut demote_to_list: Vec<Option<bool>> = (0..n_blocks)
            .map(|i| {
                let blk = &page.blocks[i];
                let (is_existing_heading, spans) = match &blk.kind {
                    BlockKind::Heading { spans, .. } => (true, spans),
                    BlockKind::Paragraph { spans } => (false, spans),
                    _ => return None,
                };
                let lines = extract_block_lines(blk);
                let txt = join_lines_plain_text(&lines);
                let h_pt = representative_span_height_pt(spans, page.height_pt);
                let is_all_bold = all_bold_blocks.contains(&(page.index.0, blk.reading_order));
                let is_candidate_heading = is_existing_heading
                    || is_heading_candidate(
                        &txt,
                        lines.len(),
                        h_pt,
                        body_height_pt,
                        false,
                        is_all_bold,
                        config,
                    );
                if !is_candidate_heading {
                    return None;
                }
                let prev_blk = i.checked_sub(1).and_then(|pi| page.blocks.get(pi));
                check_heading_list_demotion(
                    prev_blk,
                    blk,
                    page.blocks.get(i + 1),
                    &txt,
                    median_line_gap,
                )
            })
            .collect();
        // Propagate colon-intro unordered list membership down to matching-indent short siblings.
        for i in 1..n_blocks {
            if demote_to_list[i].is_none() && demote_to_list[i - 1] == Some(false) {
                let prev = &page.blocks[i - 1];
                let curr = &page.blocks[i];
                if matches!(
                    curr.kind,
                    BlockKind::Heading { .. } | BlockKind::Paragraph { .. }
                ) && (curr.bbox.x0 - prev.bbox.x0).abs() < 0.015
                    && (curr.bbox.y0 - prev.bbox.y1) <= (1.5 * median_line_gap).max(0.012)
                    && curr.lines.len() <= 2
                {
                    let txt = extract_block_ir_plain_text(curr);
                    if dotted_section_depth(txt.trim()).is_none()
                        && txt.split_whitespace().count() <= 14
                    {
                        demote_to_list[i] = Some(false);
                    }
                }
            }
        }

        for (b_idx, blk) in page.blocks.iter_mut().enumerate() {
            let uncertain_or_low = block_is_uncertain_or_low_conf(blk);
            let blocked_by_guard = between_lists[b_idx]
                || (uncertain_or_low && blk.provenance != Provenance::RecoveredDirect);
            let (is_existing_heading, mut spans_ref) = match &blk.kind {
                BlockKind::Heading { spans, .. } => (true, spans.clone()),
                BlockKind::Paragraph { spans } => (false, spans.clone()),
                _ => continue,
            };

            if let Some(ordered_list) = demote_to_list[b_idx] {
                ensure_demoted_list_item_prefix(&mut spans_ref, &mut blk.lines, ordered_list);
                blk.kind = BlockKind::ListItem {
                    ordered: ordered_list,
                    spans: spans_ref,
                };
                stats.list_items_reconstructed = stats.list_items_reconstructed.saturating_add(1);
                continue;
            }

            if blocked_by_guard {
                if is_existing_heading {
                    blk.kind = BlockKind::Paragraph { spans: spans_ref };
                }
                continue;
            }

            let lines = extract_block_lines(blk);
            let text = join_lines_plain_text(&lines);
            let h_pt = representative_span_height_pt(&spans_ref, page.height_pt);
            let is_all_bold = all_bold_blocks.contains(&(page.index.0, blk.reading_order));
            let promote = if is_existing_heading {
                !should_demote_false_heading(&text, list_neighbor[b_idx], false)
            } else {
                is_heading_candidate(
                    &text,
                    lines.len(),
                    h_pt,
                    body_height_pt,
                    list_neighbor[b_idx],
                    is_all_bold,
                    config,
                )
            };

            if !promote {
                if is_existing_heading {
                    blk.kind = BlockKind::Paragraph { spans: spans_ref };
                }
                continue;
            }

            let mut level = infer_heading_level(
                &text,
                h_pt,
                body_height_pt,
                &size_tiers,
                p_idx == 0 && b_idx == 0 && total_pages >= 1,
            );
            if is_all_bold && level > 3 {
                level = 3;
            }
            if config.smooth_heading_hierarchy
                && dotted_section_depth(&text).is_none()
                && level > prev_level.saturating_add(1)
            {
                level = prev_level.saturating_add(1).min(6);
            }
            prev_level = level;

            blk.kind = BlockKind::Heading {
                level,
                spans: spans_ref,
            };
            if !is_existing_heading && config.mark_inferred_layout_blocks {
                blk.provenance = Provenance::InferredLayout;
            }
            let bucket = usize::from(level.saturating_sub(1)).min(5);
            stats.headings_by_level[bucket] = stats.headings_by_level[bucket].saturating_add(1);
        }
    }
}

fn should_demote_false_heading(
    text: &str,
    has_list_neighbor: bool,
    following_matching_indent_list: bool,
) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    let words_vec: Vec<&str> = trimmed.split_whitespace().collect();
    let words = words_vec.len();
    let dotted = dotted_section_depth(trimmed);
    let dangling_prose_tail = words >= 6
        && words_vec.last().is_some_and(|w| {
            let clean = w
                .trim_matches(|c: char| !c.is_alphabetic())
                .to_ascii_lowercase();
            matches!(
                clean.as_str(),
                "a" | "an"
                    | "and"
                    | "are"
                    | "as"
                    | "at"
                    | "by"
                    | "for"
                    | "from"
                    | "in"
                    | "is"
                    | "of"
                    | "on"
                    | "or"
                    | "that"
                    | "the"
                    | "to"
                    | "which"
                    | "with"
            )
        });
    starts_with_lowercase_alpha(trimmed)
        || looks_like_running_margin_bar(trimmed)
        || is_caption_text(trimmed)
        || starts_with_list_definition_lead_in(trimmed)
        || has_internal_sentence_break(trimmed)
        || trimmed.ends_with(',')
        || dangling_prose_tail
        || following_matching_indent_list
        || parse_list_marker(trimmed).is_some_and(|m| !m.ordered || has_list_neighbor)
        || (words >= 12 && dotted.is_none() && !trimmed.ends_with('?'))
        || (ends_with_sentence_terminal(trimmed)
            && !trimmed.ends_with('?')
            && dotted.is_none()
            && words >= 5)
}

fn starts_with_list_definition_lead_in(text: &str) -> bool {
    let trimmed = text.trim();
    let Some(colon_idx) = trimmed.find(':') else {
        return false;
    };
    let prefix = trimmed[..colon_idx].trim();
    let rest = &trimmed[colon_idx + 1..];
    if !rest.starts_with(' ') || rest.split_whitespace().count() < 2 {
        return false;
    }
    if prefix.is_empty()
        || prefix.chars().count() > 48
        || prefix.contains('.')
        || prefix.contains("http")
        || is_caption_text(trimmed)
        || matches!(
            prefix,
            "Note" | "Tip" | "Warning" | "Important" | "Caution" | "Example"
        )
    {
        return false;
    }
    let words: Vec<&str> = prefix.split_whitespace().collect();
    (1..=5).contains(&words.len())
        && words
            .first()
            .and_then(|w| w.chars().next())
            .is_some_and(|c| c.is_uppercase())
}

fn has_internal_sentence_break(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'.' && bytes[i + 1] == b' ' && bytes[i + 2].is_ascii_uppercase() {
            // Allow section prefixes like "Chapter 1. Introduction" or "1. Overview".
            let before = &trimmed[..i];
            let prev_tok = before.split_whitespace().last().unwrap_or("");
            if prev_tok.chars().all(|c| c.is_ascii_digit() || c == '.') {
                continue;
            }
            return true;
        }
    }
    false
}

fn is_heading_candidate(
    text: &str,
    line_count: usize,
    h_pt: f32,
    body_height_pt: f32,
    has_list_neighbor: bool,
    is_all_bold: bool,
    config: &ReconstructTextConfig,
) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || line_count > config.max_heading_lines
        || trimmed.chars().count() > config.max_heading_chars
        || is_caption_text(trimmed)
        || starts_with_list_definition_lead_in(trimmed)
        || starts_with_lowercase_alpha(trimmed)
    {
        return false;
    }

    let words: Vec<&str> = trimmed.split_whitespace().collect();
    if words.is_empty() || words.len() > 16 {
        return false;
    }

    let ratio = h_pt / body_height_pt.max(1.0);
    let dotted = dotted_section_depth(trimmed);
    let all_caps = is_short_all_caps_heading(trimmed, words.len());
    let is_question_heading = line_count == 1
        && trimmed.ends_with('?')
        && words.len() <= 12
        && !has_internal_sentence_break(trimmed)
        && trimmed.chars().next().is_some_and(|c| c.is_uppercase())
        && (is_all_bold || ratio >= 1.05 || !has_list_neighbor);

    // Sentences ending in period/exclamation (unless dotted section header or question heading),
    // multi-sentence blocks (internal ". Capital" breaks), and multi-word `"Term: Description..."`
    // lead-ins (especially near list items) are prose, never headings.
    if (ends_with_sentence_terminal(trimmed)
        && !is_question_heading
        && dotted.is_none()
        && (ratio < 1.50 || words.len() > 8))
        || has_internal_sentence_break(trimmed)
        || (line_count >= 2 && words.len() >= 8 && ratio < 1.70)
        || (words.len() >= 6 && trimmed.contains(": "))
        || (has_list_neighbor
            && (words.len() >= 6 || trimmed.contains(": ") || trimmed.ends_with('.')))
    {
        return false;
    }

    if is_question_heading {
        return true;
    }

    // Dotted multi-level section headings (`1.1 Methods`, `2.3.1 Budget`) work even near body font size.
    if let Some(depth) = dotted {
        if depth >= 2 && ratio >= 0.95 && !trimmed.ends_with('.') && !trimmed.contains(';') {
            return true;
        }
        if !has_list_neighbor && ratio >= 1.10 && words.len() <= 10 && !trimmed.ends_with('.') {
            return true;
        }
        return false;
    }

    if ratio >= config.min_heading_height_ratio {
        // Guard against long body/list lines with inflated OCR bounding boxes:
        // a 10+ word block is only a true heading if prominently larger (>= 1.55x)
        // and not adjacent to a list.
        if words.len() >= 10 && (ratio < 1.55 || has_list_neighbor) {
            return false;
        }
        return true;
    }

    if all_caps && !has_list_neighbor && ratio >= 0.98 && words.len() <= 10 {
        return true;
    }

    // Promote compact standalone mixed-case section titles (`"GenAI overview"`, `"Discriminative"`)
    // backed by either isolated standalone position or per-span ink-density bold weight (`> 1.25x`).
    if line_count == 1
        && words.len() <= 6
        && trimmed.chars().count() <= 54
        && !ends_with_sentence_terminal(trimmed)
        && !matches!(trimmed.chars().last(), Some(',' | ';' | ':' | ')'))
        && trimmed.chars().next().is_some_and(|c| c.is_uppercase())
        && trimmed.chars().any(|c| c.is_lowercase())
        && ((!has_list_neighbor && words.len() <= 5 && ratio >= 0.96)
            || (is_all_bold && ratio >= 0.88))
    {
        return true;
    }

    false
}

fn infer_heading_level(
    text: &str,
    h_pt: f32,
    body_height_pt: f32,
    size_tiers: &[f32],
    is_doc_top: bool,
) -> u8 {
    let ratio = h_pt / body_height_pt.max(1.0);
    if is_doc_top && ratio >= 1.50 && dotted_section_depth(text).is_none() {
        return 1;
    }
    if let Some(depth) = dotted_section_depth(text) {
        // E.g. "1. Intro" -> H2, "1.1 Detail" -> H3, "1.1.1 Sub" -> H4.
        return u8::try_from(depth.saturating_add(1))
            .unwrap_or(6)
            .clamp(2, 6);
    }

    if ratio >= 1.65 {
        return 1;
    }

    if let Some((tier_idx, _)) = size_tiers
        .iter()
        .enumerate()
        .find(|(_, &t)| (t - h_pt).abs() / t.max(1.0) <= 0.08)
    {
        // Map largest tier to H1 only if prominently above body or top title, else start at H2.
        let base = if size_tiers
            .first()
            .is_some_and(|&top| top / body_height_pt.max(1.0) >= 1.48)
        {
            1u8
        } else {
            2u8
        };
        return base
            .saturating_add(u8::try_from(tier_idx).unwrap_or(5))
            .min(6);
    }

    if ratio >= 1.38 {
        2
    } else if ratio >= 1.20 {
        3
    } else {
        4
    }
}

/// Parses numeric section numbering prefix depth (`"1. Intro"` -> `1`, `"1.2 Methods"` -> `2`, `"2.1.3 Scope"` -> `3`).
fn dotted_section_depth(text: &str) -> Option<usize> {
    let mut parts = text.split_whitespace();
    let first = parts.next()?;
    let second = parts.next()?;
    if second.is_empty() || !second.chars().next().is_some_and(|c| c.is_alphabetic()) {
        return None;
    }

    let cleaned = first.trim_end_matches('.');
    if cleaned.is_empty() {
        return None;
    }
    let segments: Vec<&str> = cleaned.split('.').collect();
    if segments.is_empty() || segments.len() > 5 {
        return None;
    }
    if segments
        .iter()
        .all(|seg| !seg.is_empty() && seg.len() <= 3 && seg.chars().all(|c| c.is_ascii_digit()))
    {
        Some(segments.len())
    } else {
        None
    }
}

fn is_short_all_caps_heading(text: &str, word_count: usize) -> bool {
    if word_count == 0 || word_count > 10 {
        return false;
    }
    let mut alpha = 0usize;
    for ch in text.chars() {
        if ch.is_alphabetic() {
            if !ch.is_uppercase() {
                return false;
            }
            alpha += 1;
        }
    }
    alpha >= 3
}

fn estimate_document_body_height_pt(doc: &DocumentIr) -> f32 {
    let mut samples: Vec<f32> = Vec::new();
    for page in &doc.pages {
        for blk in &page.blocks {
            if let BlockKind::Paragraph { spans } = &blk.kind {
                for s in spans {
                    if !s.text.trim().is_empty() {
                        let h_pt = (s.bbox.height() * page.height_pt).max(1.0);
                        samples.push(h_pt);
                    }
                }
            }
        }
    }
    if samples.is_empty() {
        // Fallback across any text spans when document contains only headings/lists.
        for page in &doc.pages {
            for blk in &page.blocks {
                let spans: &[TextSpan] = match &blk.kind {
                    BlockKind::Heading { spans, .. }
                    | BlockKind::ListItem { spans, .. }
                    | BlockKind::HeaderFooter { spans, .. } => spans,
                    _ => continue,
                };
                for s in spans {
                    samples.push((s.bbox.height() * page.height_pt).max(1.0));
                }
            }
        }
    }
    if samples.is_empty() {
        return 11.0;
    }
    samples.sort_by(f32::total_cmp);
    samples[(samples.len() - 1) / 2]
}

fn representative_span_height_pt(spans: &[TextSpan], page_height_pt: f32) -> f32 {
    if spans.is_empty() {
        return 11.0;
    }
    let mut heights: Vec<f32> = spans
        .iter()
        .map(|s| (s.bbox.height() * page_height_pt).max(1.0))
        .collect();
    heights.sort_by(f32::total_cmp);
    heights[(heights.len() - 1) / 2]
}

fn group_spans_into_lines(spans: &[TextSpan]) -> Vec<Vec<TextSpan>> {
    let mut remaining: Vec<TextSpan> = spans
        .iter()
        .filter(|s| !s.text.trim().is_empty())
        .cloned()
        .collect();
    if remaining.is_empty() {
        return Vec::new();
    }

    remaining.sort_by(|a, b| {
        let ac = (a.bbox.y0 + a.bbox.y1) * 0.5;
        let bc = (b.bbox.y0 + b.bbox.y1) * 0.5;
        ac.total_cmp(&bc)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    let mut lines: Vec<Vec<TextSpan>> = Vec::new();
    for sp in remaining {
        let sp_cy = (sp.bbox.y0 + sp.bbox.y1) * 0.5;
        let sp_h = sp.bbox.height().max(1e-4);
        if let Some(cur_line) = lines.last_mut() {
            let cur_mean_cy = cur_line
                .iter()
                .map(|s| (s.bbox.y0 + s.bbox.y1) * 0.5)
                .sum::<f32>()
                / (cur_line.len() as f32);
            let cur_mean_h = (cur_line.iter().map(|s| s.bbox.height()).sum::<f32>()
                / (cur_line.len() as f32))
                .max(1e-4);
            let ref_h = cur_mean_h.min(sp_h);
            // Prevent snowball chaining on tilted book scans and never interleave two stacked
            // physical lines whose spans occupy the same horizontal x-range.
            let x_collides_different_text = cur_line.iter().any(|existing| {
                let x_ov =
                    (existing.bbox.x1.min(sp.bbox.x1) - existing.bbox.x0.max(sp.bbox.x0)).max(0.0);
                let min_w = existing.bbox.width().min(sp.bbox.width()).max(1e-4);
                x_ov / min_w >= 0.35
            });
            if (sp_cy - cur_mean_cy).abs() <= ref_h * 0.48 && !x_collides_different_text {
                cur_line.push(sp);
                continue;
            }
        }
        lines.push(vec![sp]);
    }

    for ln in &mut lines {
        ln.sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        // Drop overlapping duplicate OCR words within the same line (`"Discriminative ninative"`).
        let mut deduped: Vec<TextSpan> = Vec::with_capacity(ln.len());
        for sp in std::mem::take(ln) {
            let sp_t = sp.text.trim().to_ascii_lowercase();
            let dup = deduped.iter().any(|prev| {
                let x_ov = (prev.bbox.x1.min(sp.bbox.x1) - prev.bbox.x0.max(sp.bbox.x0)).max(0.0);
                let min_w = prev.bbox.width().min(sp.bbox.width()).max(1e-4);
                if x_ov / min_w < 0.45 {
                    return false;
                }
                let pt = prev.text.trim().to_ascii_lowercase();
                pt == sp_t || (sp_t.len() >= 3 && (pt.contains(&sp_t) || sp_t.contains(&pt)))
            });
            if !dup {
                deduped.push(sp);
            }
        }
        *ln = deduped;
    }
    lines.sort_by(|a, b| {
        let ay = a.iter().map(|s| s.bbox.y0).reduce(f32::min).unwrap_or(0.0);
        let by = b.iter().map(|s| s.bbox.y0).reduce(f32::min).unwrap_or(0.0);
        ay.total_cmp(&by)
    });
    lines
}

fn join_spans_line_text(line: &[TextSpan]) -> String {
    line.iter()
        .map(|s| s.text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn join_lines_plain_text(lines: &[Vec<TextSpan>]) -> String {
    lines
        .iter()
        .map(|l| join_spans_line_text(l))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn ends_with_breakable_hyphen(text: &str) -> bool {
    let t = text.trim_end();
    if t.chars().count() < 3 {
        return false;
    }
    let Some(last) = t.chars().last() else {
        return false;
    };
    if !matches!(last, '-' | '\u{00AD}') {
        return false;
    }
    let before = &t[..t.len() - last.len_utf8()];
    before.chars().last().is_some_and(char::is_alphabetic)
}

fn starts_with_lowercase_alpha(text: &str) -> bool {
    text.trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() && c.is_lowercase())
}

fn ends_with_sentence_terminal(text: &str) -> bool {
    let t = text.trim_end();
    t.ends_with('.')
        || t.ends_with('!')
        || t.ends_with('?')
        || t.ends_with(".\"")
        || t.ends_with(".”")
        || t.ends_with("!”")
        || t.ends_with("?”")
}

fn mean_span_confidence(spans: &[TextSpan], fallback: Confidence) -> DocIntelResult<Confidence> {
    if spans.is_empty() {
        return Ok(fallback);
    }
    let sum: f32 = spans.iter().map(|s| s.confidence.value()).sum();
    Confidence::new((sum / spans.len() as f32).clamp(0.0, 1.0))
}

fn reindex_reading_order(blocks: &mut [BlockIr]) {
    for (idx, blk) in blocks.iter_mut().enumerate() {
        blk.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_types::ir::{DocumentMetadata, CURRENT_IR_SCHEMA_VERSION};
    use docintel_types::{DocumentId, NormalizedBBox};

    fn make_span(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        conf: f32,
        prov: Provenance,
    ) -> DocIntelResult<TextSpan> {
        Ok(TextSpan {
            text: text.to_string(),
            bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
            confidence: Confidence::new(conf)?,
            provenance: prov,
            is_handwritten: false,
        })
    }

    fn make_para(reading_order: u32, spans: Vec<TextSpan>) -> DocIntelResult<BlockIr> {
        let bbox = union_text_span_boxes(&spans)?;
        Ok(BlockIr {
            reading_order,
            bbox,
            confidence: Confidence::new(0.95)?,
            provenance: Provenance::RecoveredDirect,
            kind: BlockKind::Paragraph { spans },
            lines: Vec::new(),
        })
    }

    #[test]
    fn heading_hierarchy_and_dotted_subsections_build_valid_outline() -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = ReconstructTextConfig::default();

        // Standard page height = 1000 pt -> body span h = 0.012 (12pt), H1 = 0.024 (24pt), H2 = 0.017 (17pt).
        let blocks = vec![
            make_para(
                0,
                vec![make_span(
                    "Local Document Platform",
                    0.10,
                    0.09,
                    0.75,
                    0.114,
                    0.99,
                    Provenance::RecoveredDirect,
                )?],
            )?,
            make_para(
                1,
                vec![make_span(
                    "1. Architecture Overview",
                    0.10,
                    0.14,
                    0.52,
                    0.157,
                    0.98,
                    Provenance::RecoveredDirect,
                )?],
            )?,
            make_para(
                2,
                vec![make_span(
                    "All document pipelines execute strictly offline on user devices.",
                    0.10,
                    0.17,
                    0.88,
                    0.182,
                    0.99,
                    Provenance::RecoveredDirect,
                )?],
            )?,
            make_para(
                3,
                vec![make_span(
                    "1.1 Local Execution",
                    0.10,
                    0.20,
                    0.38,
                    0.212,
                    0.96,
                    Provenance::RecoveredOcr,
                )?],
            )?,
            make_para(
                4,
                vec![make_span(
                    "1.1.1 Privacy Bounds",
                    0.10,
                    0.23,
                    0.38,
                    0.242,
                    0.96,
                    Provenance::RecoveredOcr,
                )?],
            )?,
            make_para(
                5,
                vec![make_span(
                    "APPENDIX NOTES",
                    0.10,
                    0.27,
                    0.35,
                    0.282,
                    0.95,
                    Provenance::RecoveredOcr,
                )?],
            )?,
        ];

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-521-headings".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 700.0,
                height_pt: 1000.0,
                rotation_deg: 0,
                blocks,
            }],
        };

        let result = reconstruct_semantic_text(&doc, &config, &limits, &cancel)?;
        validate_document_ir(&result.document, &limits)?;

        assert_eq!(result.outline.len(), 5);
        assert_eq!(result.outline[0].level, 1);
        assert_eq!(result.outline[0].title, "Local Document Platform");
        assert_eq!(result.outline[1].level, 2);
        assert_eq!(result.outline[1].title, "1. Architecture Overview");
        assert_eq!(result.outline[2].level, 3);
        assert_eq!(result.outline[2].title, "1.1 Local Execution");
        assert_eq!(result.outline[3].level, 4);
        assert_eq!(result.outline[3].title, "1.1.1 Privacy Bounds");
        assert_eq!(result.outline[4].title, "APPENDIX NOTES");

        // Paragraph remains a Paragraph and token provenance is preserved untouched.
        assert!(matches!(
            result.document.pages[0].blocks[2].kind,
            BlockKind::Paragraph { .. }
        ));
        assert_eq!(result.stats.list_items_reconstructed, 0);
        Ok(())
    }

    #[test]
    fn paragraphs_merge_and_dehyphenate_without_scrambling_columns_or_breaks() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = ReconstructTextConfig::default();

        // Block 0 wraps cleanly near right margin and hyphenates "reconstruc-" across onto Block 1 "tion".
        let b0 = make_para(
            0,
            vec![
                make_span(
                    "This",
                    0.10,
                    0.20,
                    0.15,
                    0.212,
                    0.96,
                    Provenance::RecoveredOcr,
                )?,
                make_span(
                    "is",
                    0.16,
                    0.20,
                    0.19,
                    0.212,
                    0.96,
                    Provenance::RecoveredOcr,
                )?,
                make_span(
                    "reconstruc-",
                    0.35,
                    0.20,
                    0.46,
                    0.212,
                    0.82,
                    Provenance::RecoveredOcr,
                )?,
            ],
        )?;
        let b1 = make_para(
            1,
            vec![
                make_span(
                    "tion",
                    0.10,
                    0.216,
                    0.15,
                    0.228,
                    0.74,
                    Provenance::RecoveredOcr,
                )?,
                make_span(
                    "engine",
                    0.16,
                    0.216,
                    0.24,
                    0.228,
                    0.94,
                    Provenance::RecoveredOcr,
                )?,
                make_span(
                    "test.",
                    0.25,
                    0.216,
                    0.30,
                    0.228,
                    0.95,
                    Provenance::RecoveredOcr,
                )?,
            ],
        )?;
        // Block 2 starts clearly indented (separate semantic paragraph) -> must NOT merge into b0+b1.
        let b2 = make_para(
            2,
            vec![make_span(
                "Second indented paragraph starts cleanly.",
                0.13,
                0.232,
                0.45,
                0.244,
                0.98,
                Provenance::RecoveredDirect,
            )?],
        )?;
        // Block 3 is in right column -> zero horizontal overlap, must NOT merge into left column.
        let b3 = make_para(
            3,
            vec![make_span(
                "Right column prose continues.",
                0.56,
                0.232,
                0.90,
                0.244,
                0.98,
                Provenance::RecoveredDirect,
            )?],
        )?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-521-merge".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 612.0,
                height_pt: 792.0,
                rotation_deg: 0,
                blocks: vec![b0, b1, b2, b3],
            }],
        };

        let res = reconstruct_semantic_text(&doc, &config, &limits, &cancel)?;
        let page = &res.document.pages[0];
        assert_eq!(page.blocks.len(), 3);
        assert_eq!(res.stats.paragraphs_merged, 1);
        assert_eq!(res.stats.words_dehyphenated, 1);

        // Merged + dehyphenated block preserves exact left-to-right word sequence!
        let merged_text = extract_block_plain_text(&page.blocks[0].kind);
        assert_eq!(merged_text, "This is reconstruction engine test.");
        assert_eq!(page.blocks[0].provenance, Provenance::InferredLayout);
        // Combined dehyphenated token adopts conservative min confidence (0.74).
        if let BlockKind::Paragraph { spans } = &page.blocks[0].kind {
            assert!((spans[2].confidence.value() - 0.74).abs() < 1e-4);
            assert_eq!(spans[2].provenance, Provenance::RecoveredOcr);
        } else {
            return Err(DocIntelError::invalid_input("TEST", "expected Paragraph"));
        }

        // Indented second paragraph & right column stayed distinct and were not false-promoted.
        assert_eq!(
            extract_block_plain_text(&page.blocks[1].kind),
            "Second indented paragraph starts cleanly."
        );
        assert_eq!(
            extract_block_plain_text(&page.blocks[2].kind),
            "Right column prose continues."
        );
        Ok(())
    }

    #[test]
    fn unordered_and_ordered_lists_split_and_preserve_continuations() -> DocIntelResult<()> {
        assert!(parse_list_marker("• Bullet entry").is_some_and(|m| !m.ordered && m.marker == "•"));
        assert!(parse_list_marker("- Dash entry").is_some_and(|m| !m.ordered && m.marker == "-"));
        assert!(
            parse_list_marker("(2) Parenthesized").is_some_and(|m| m.ordered && m.marker == "(2)")
        );
        assert!(parse_list_marker("a) Alpha").is_some_and(|m| m.ordered && m.marker == "a)"));
        assert!(parse_list_marker("ii. Roman").is_some_and(|m| m.ordered && m.marker == "ii."));
        assert!(parse_list_marker("-5 degrees").is_none());
        assert!(parse_list_marker("1.2 Subsection").is_none());

        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let config = ReconstructTextConfig::default();

        // Single OCR block holding intro prose + two bullet items (one wrapped across 2 lines) + ordered item.
        let mixed = BlockIr {
            reading_order: 0,
            bbox: NormalizedBBox::new(0.10, 0.20, 0.85, 0.34)?,
            confidence: Confidence::new(0.90)?,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![
                    make_span(
                        "Key checklist items:",
                        0.10,
                        0.20,
                        0.40,
                        0.214,
                        0.95,
                        Provenance::RecoveredOcr,
                    )?,
                    make_span(
                        "• Offline OCR inference",
                        0.12,
                        0.23,
                        0.50,
                        0.244,
                        0.91,
                        Provenance::RecoveredOcr,
                    )?,
                    make_span(
                        "without network egress.",
                        0.14,
                        0.248,
                        0.48,
                        0.262,
                        0.89,
                        Provenance::RecoveredOcr,
                    )?,
                    make_span(
                        "1. Verify Ed25519 manifest.",
                        0.12,
                        0.275,
                        0.55,
                        0.289,
                        0.92,
                        Provenance::RecoveredOcr,
                    )?,
                    make_span(
                        "2. Seal local SQLite vault.",
                        0.12,
                        0.300,
                        0.55,
                        0.314,
                        0.93,
                        Provenance::RecoveredOcr,
                    )?,
                ],
            },
            lines: Vec::new(),
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-521-lists".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![mixed],
            }],
        };

        let res = reconstruct_semantic_text(&doc, &config, &limits, &cancel)?;
        let blocks = &res.document.pages[0].blocks;
        assert_eq!(blocks.len(), 4);
        assert!(matches!(blocks[0].kind, BlockKind::Paragraph { .. }));
        assert!(matches!(
            blocks[1].kind,
            BlockKind::ListItem { ordered: false, .. }
        ));
        assert_eq!(
            extract_block_plain_text(&blocks[1].kind),
            "• Offline OCR inference without network egress."
        );
        assert!(matches!(
            blocks[2].kind,
            BlockKind::ListItem { ordered: true, .. }
        ));
        assert!(matches!(
            blocks[3].kind,
            BlockKind::ListItem { ordered: true, .. }
        ));
        assert_eq!(res.stats.list_items_reconstructed, 3);
        Ok(())
    }

    #[test]
    fn detects_running_headers_footers_and_enforces_config_and_cancel_guards() -> DocIntelResult<()>
    {
        let limits = ResourceLimits::default();
        let bad_cfg = ReconstructTextConfig {
            max_paragraph_gap_factor: 0.05,
            ..ReconstructTextConfig::default()
        };
        assert!(bad_cfg.validate().is_err());

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-521-hf".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![
                PageIr {
                    index: PageIndex(0),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![
                        make_para(
                            0,
                            vec![make_span(
                                "Confidential Local Spec",
                                0.10,
                                0.03,
                                0.35,
                                0.042,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                        make_para(
                            1,
                            vec![make_span(
                                "Body text on page one.",
                                0.10,
                                0.25,
                                0.65,
                                0.264,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                        make_para(
                            2,
                            vec![make_span(
                                "Page 1 of 2",
                                0.45,
                                0.95,
                                0.55,
                                0.962,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                    ],
                },
                PageIr {
                    index: PageIndex(1),
                    width_pt: 595.0,
                    height_pt: 842.0,
                    rotation_deg: 0,
                    blocks: vec![
                        make_para(
                            0,
                            vec![make_span(
                                "Confidential Local Spec",
                                0.10,
                                0.03,
                                0.35,
                                0.042,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                        make_para(
                            1,
                            vec![make_span(
                                "Body text on page two.",
                                0.10,
                                0.25,
                                0.65,
                                0.264,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                        make_para(
                            2,
                            vec![make_span(
                                "Page 2 of 2",
                                0.45,
                                0.95,
                                0.55,
                                0.962,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        )?,
                    ],
                },
            ],
        };

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(reconstruct_semantic_text(
            &doc,
            &ReconstructTextConfig::default(),
            &limits,
            &cancelled
        )
        .is_err());

        let active = CancelToken::new();
        let res =
            reconstruct_semantic_text(&doc, &ReconstructTextConfig::default(), &limits, &active)?;
        assert_eq!(res.stats.pages_processed, 2);
        assert_eq!(res.stats.headers_footers_tagged, 4);
        assert!(matches!(
            res.document.pages[0].blocks[0].kind,
            BlockKind::HeaderFooter {
                is_header: true,
                ..
            }
        ));
        assert!(matches!(
            res.document.pages[0].blocks[2].kind,
            BlockKind::HeaderFooter {
                is_header: false,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn ir_builder_feeds_semantic_text_reconstructor_preserving_non_text_blocks(
    ) -> DocIntelResult<()> {
        use crate::ir_builder::{
            summarize_document_provenance, DocumentIrBuilder, IrBuildConfig, PageIrSource,
        };
        use docintel_ocr::math::{ExtractedFormula, FormulaKind};
        use docintel_ocr::table::{ExtractedTable, ExtractedTableCell};
        use docintel_ocr::{
            OcrBlock, OcrBlockKind, OcrLine, OcrWord, PageOcrResult, UncertaintyReport,
        };
        use docintel_pdf::{ExtractedImageObject, ExtractedPageText, ExtractedTextSpan};
        use std::collections::HashMap;

        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let rect = docintel_pdf::PdfRectPt {
            left: 72.0,
            bottom: 120.0,
            right: 270.0,
            top: 260.0,
        };
        let native_text = ExtractedPageText {
            page_index: PageIndex(0),
            full_text: "Quarterly Audit\n2.1 Scope".to_string(),
            spans: vec![
                ExtractedTextSpan {
                    text: "Quarterly Audit".to_string(),
                    bbox: NormalizedBBox::new(0.10, 0.09, 0.55, 0.114)?,
                    bounds_pt: rect,
                    font_size_pt: Some(22.0),
                    font_name: Some("Helvetica-Bold".to_string()),
                    is_bold: true,
                    is_italic: false,
                },
                ExtractedTextSpan {
                    text: "2.1 Scope".to_string(),
                    bbox: NormalizedBBox::new(0.10, 0.15, 0.32, 0.164)?,
                    bounds_pt: rect,
                    font_size_pt: Some(13.0),
                    font_name: Some("Helvetica-Bold".to_string()),
                    is_bold: true,
                    is_italic: false,
                },
            ],
            total_chars: 25,
        };

        let images = vec![ExtractedImageObject {
            page_index: PageIndex(0),
            object_index: 0,
            width_px: 320,
            height_px: 180,
            bbox: NormalizedBBox::new(0.10, 0.65, 0.45, 0.85)?,
            bounds_pt: rect,
            pixels_rgba: vec![0; 4],
        }];
        let mut blob_refs = HashMap::new();
        blob_refs.insert(0usize, "sha256:diagram-521".to_string());

        let ocr_block = |reading_order: u32,
                         x0: f32,
                         y0: f32,
                         x1: f32,
                         y1: f32,
                         txt: &str,
                         kind: OcrBlockKind|
         -> DocIntelResult<OcrBlock> {
            let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
            let conf = Confidence::new(0.91)?;
            Ok(OcrBlock {
                block_id: format!("blk_{reading_order}"),
                reading_order,
                column_index: 0,
                kind,
                bbox,
                confidence: conf,
                lines: vec![OcrLine {
                    text: txt.to_string(),
                    bbox,
                    confidence: conf,
                    reading_order,
                    uncertain: false,
                    words: vec![OcrWord {
                        text: txt.to_string(),
                        bbox,
                        confidence: conf,
                        uncertain: false,
                        handwriting_suspected: false,
                        provenance: Provenance::RecoveredOcr,
                    }],
                }],
            })
        };

        let ocr = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            blocks: vec![
                ocr_block(
                    0,
                    0.10,
                    0.20,
                    0.85,
                    0.212,
                    "Scanned archi-",
                    OcrBlockKind::Text,
                )?,
                ocr_block(
                    1,
                    0.10,
                    0.216,
                    0.65,
                    0.228,
                    "tectural narrative continues cleanly.",
                    OcrBlockKind::Text,
                )?,
                ocr_block(
                    2,
                    0.12,
                    0.26,
                    0.50,
                    0.272,
                    "- Isolate local pipeline",
                    OcrBlockKind::Text,
                )?,
            ],
            tables: vec![ExtractedTable {
                table_id: "tbl_0".to_string(),
                bbox: NormalizedBBox::new(0.10, 0.35, 0.85, 0.50)?,
                rows: 1,
                cols: 2,
                has_borders: true,
                has_explicit_borders: true,
                header_fill_rgb: None,
                row_y: Vec::new(),
                col_x: Vec::new(),
                has_header_row: true,
                confidence: Confidence::new(0.94)?,
                provenance: Provenance::RecoveredOcr,
                cells: vec![
                    ExtractedTableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        bbox: NormalizedBBox::new(0.10, 0.35, 0.45, 0.50)?,
                        text: "Metric".to_string(),
                        words: Vec::new(),
                        confidence: Confidence::new(0.95)?,
                        uncertain: false,
                    },
                    ExtractedTableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        bbox: NormalizedBBox::new(0.45, 0.35, 0.85, 0.50)?,
                        text: "Local".to_string(),
                        words: Vec::new(),
                        confidence: Confidence::new(0.93)?,
                        uncertain: false,
                    },
                ],
            }],
            formulas: vec![ExtractedFormula {
                formula_id: "eq_0".to_string(),
                kind: FormulaKind::Display,
                bbox: NormalizedBBox::new(0.20, 0.53, 0.55, 0.60)?,
                latex: "E = mc^2".to_string(),
                raw_text: "E = mc^2".to_string(),
                confidence: Confidence::new(0.92)?,
                uncertain: false,
                provenance: Provenance::RecoveredOcr,
            }],
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            full_text: String::new(),
            mean_confidence: Confidence::new(0.92)?,
            elapsed_ms: 4.0,
            provenance: Provenance::RecoveredOcr,
        };

        let mut builder = DocumentIrBuilder::new(
            DocumentId("doc-521-e2e".to_string()),
            DocumentMetadata::default(),
            IrBuildConfig::default(),
            limits,
        )?;
        builder.add_page(PageIrSource::HybridPdfAndOcr {
            page_index: PageIndex(0),
            width_pt: 612.0,
            height_pt: 792.0,
            rotation_deg: 0,
            native_text,
            images,
            figure_blob_refs: blob_refs,
            ocr,
        })?;
        let built = builder.build(&cancel)?;
        let res =
            reconstruct_semantic_text(&built, &ReconstructTextConfig::default(), &limits, &cancel)?;
        validate_document_ir(&res.document, &limits)?;
        let prov = summarize_document_provenance(&res.document, 0.72);
        assert!(prov.recovered_direct_blocks >= 1);
        assert!(prov.inferred_layout_blocks >= 2);

        assert_eq!(res.outline.len(), 2);
        assert_eq!(res.outline[0].level, 1);
        assert_eq!(res.outline[0].title, "Quarterly Audit");
        assert_eq!(res.outline[1].level, 3);
        assert_eq!(res.outline[1].title, "2.1 Scope");
        assert_eq!(res.stats.words_dehyphenated, 1);
        assert_eq!(res.stats.list_items_reconstructed, 1);

        let page = &res.document.pages[0];
        assert!(page
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Table { .. })));
        assert!(page
            .blocks
            .iter()
            .any(|b| matches!(b.kind, BlockKind::Formula { .. })));
        assert!(page.blocks.iter().any(|b| matches!(
            &b.kind,
            BlockKind::Figure { blob_ref } if blob_ref == "sha256:diagram-521"
        )));
        assert!(page.blocks.iter().any(|b| {
            matches!(&b.kind, BlockKind::Paragraph { .. })
                && extract_block_plain_text(&b.kind)
                    == "Scanned architectural narrative continues cleanly."
        }));
        Ok(())
    }

    #[test]
    fn list_item_terminated_at_margin_splits_following_paragraph() -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = Confidence::new(0.95)?;
        let span = |text: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: text.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };
        let spans = vec![
            span("1. Configure offline pipeline.", 0.10, 0.20, 0.72, 0.23)?,
            span("2. Run local validation.", 0.10, 0.24, 0.68, 0.27)?,
            span(
                "Summary prose immediately follows the ordered steps.",
                0.10,
                0.28,
                0.86,
                0.31,
            )?,
        ];
        let para = BlockIr {
            reading_order: 0,
            bbox: NormalizedBBox::new(0.10, 0.20, 0.86, 0.31)?,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph { spans },
            lines: Vec::new(),
        };
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-312-list-tail".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![para],
            }],
        };

        let res =
            reconstruct_semantic_text(&doc, &ReconstructTextConfig::default(), &limits, &cancel)?;
        let blks = &res.document.pages[0].blocks;
        assert_eq!(blks.len(), 3, "got blocks: {blks:?}");
        assert!(matches!(
            blks[0].kind,
            BlockKind::ListItem { ordered: true, .. }
        ));
        assert!(matches!(
            blks[1].kind,
            BlockKind::ListItem { ordered: true, .. }
        ));
        assert!(matches!(blks[2].kind, BlockKind::Paragraph { .. }));
        Ok(())
    }

    #[test]
    fn captions_and_running_margin_bars_classify_accurately() -> DocIntelResult<()> {
        assert!(is_caption_text(
            "Figure 1.1: The relationship between AI and ML"
        ));
        assert!(is_caption_text("Table 2 — Throughput Comparison"));
        assert!(!is_caption_text(
            "Figure out the total cost later in chapter 2."
        ));
        assert!(looks_like_running_margin_bar(
            "2 | Chapter 1. Introduction and Overview"
        ));
        assert!(looks_like_running_margin_bar("Appendix B | 14"));
        assert!(!looks_like_running_margin_bar("Left cell | Right cell"));
        Ok(())
    }

    #[test]
    fn reconstruct_semantic_text_preserves_atomic_text_lines_and_splits_bullets_11_2_1(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = Confidence::new(0.95)?;

        // Two atomic tilted lines on one paragraph followed by two bullet lines whose
        // boundary must remain 100% intact through reconstruct_semantic_text.
        let s1 = make_span(
            "Top slanted line alpha",
            0.10,
            0.200,
            0.70,
            0.218,
            0.95,
            Provenance::RecoveredOcr,
        )?;
        let s2 = make_span(
            "Bottom slanted line beta.",
            0.09,
            0.208,
            0.68,
            0.226,
            0.94,
            Provenance::RecoveredOcr,
        )?;
        let b1 = make_span(
            "• First bullet item",
            0.12,
            0.260,
            0.55,
            0.278,
            0.96,
            Provenance::RecoveredOcr,
        )?;
        let b2 = make_span(
            "• Second bullet item",
            0.12,
            0.285,
            0.58,
            0.303,
            0.96,
            Provenance::RecoveredOcr,
        )?;

        let blk0 = BlockIr {
            reading_order: 0,
            bbox: NormalizedBBox::new(0.09, 0.200, 0.70, 0.226)?,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![s1.clone(), s2.clone()],
            },
            lines: vec![
                TextLine::new(s1.bbox, 0, conf, vec![s1.clone()]),
                TextLine::new(s2.bbox, 1, conf, vec![s2.clone()]),
            ],
        };
        let blk1 = BlockIr {
            reading_order: 1,
            bbox: NormalizedBBox::new(0.12, 0.260, 0.58, 0.303)?,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![b1.clone(), b2.clone()],
            },
            lines: vec![
                TextLine::new(b1.bbox, 2, conf, vec![b1.clone()]),
                TextLine::new(b2.bbox, 3, conf, vec![b2.clone()]),
            ],
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-atomic-lines-1121".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![blk0, blk1],
            }],
        };

        let res =
            reconstruct_semantic_text(&doc, &ReconstructTextConfig::default(), &limits, &cancel)?;
        let blocks = &res.document.pages[0].blocks;
        assert_eq!(blocks.len(), 3);
        // Line order & exact atomic line coords preserved without X-scrambling.
        assert_eq!(blocks[0].lines.len(), 2);
        assert_eq!(blocks[0].lines[0].plain_text(), "Top slanted line alpha");
        assert_eq!(blocks[0].lines[1].plain_text(), "Bottom slanted line beta.");
        assert!((blocks[0].lines[0].bbox.y0 - 0.200).abs() < 1e-6);
        // Bullet lines never merge into a single bullet block.
        assert!(matches!(
            blocks[1].kind,
            BlockKind::ListItem { ordered: false, .. }
        ));
        assert!(matches!(
            blocks[2].kind,
            BlockKind::ListItem { ordered: false, .. }
        ));
        assert_eq!(blocks[1].lines.len(), 1);
        assert_eq!(blocks[2].lines.len(), 1);
        assert_eq!(blocks[1].lines[0].plain_text(), "• First bullet item");
        assert_eq!(blocks[2].lines[0].plain_text(), "• Second bullet item");
        Ok(())
    }

    #[test]
    fn stage_16_2_1_bold_weight_signals_promote_section_heading_and_missed_bullet_leadin(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = Confidence::new(0.95)?;
        let page_idx = PageIndex(0);

        let mk_blk = |order: u32,
                      text: &str,
                      x0: f32,
                      y0: f32,
                      x1: f32,
                      y1: f32|
         -> DocIntelResult<BlockIr> {
            let b = NormalizedBBox::new(x0, y0, x1, y1)?;
            let sp = TextSpan {
                text: text.to_string(),
                bbox: b,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            Ok(BlockIr {
                reading_order: order,
                bbox: b,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Paragraph {
                    spans: vec![sp.clone()],
                },
                lines: vec![TextLine::new(b, 0, conf, vec![sp])],
            })
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("tb-16-2-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: page_idx,
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    // Body-height bold section subheading near a list (`15 pt` height == body).
                    mk_blk(0, "Discriminative", 0.10, 0.25, 0.30, 0.268)?,
                    mk_blk(
                        1,
                        "Discriminative models classify data based on conditional features.",
                        0.10,
                        0.30,
                        0.88,
                        0.319,
                    )?,
                    mk_blk(
                        2,
                        "• Logistic regression: A linear model predicting outcome probability.",
                        0.12,
                        0.38,
                        0.88,
                        0.398,
                    )?,
                    // Dropped bullet symbol before lead-in `"Neural networks:"`:
                    mk_blk(
                        3,
                        "Neural networks: These models consist of layers of interconnected neurons.",
                        0.14,
                        0.44,
                        0.88,
                        0.458,
                    )?,
                ],
            }],
        };

        let signals = vec![
            SpanWeightHint {
                page_index: page_idx,
                block_reading_order: 0,
                word_index: 0,
                text: "Discriminative".to_string(),
                ink_density: 0.42,
                ratio_to_page_median: 1.45,
                weight: FontWeight::Bold,
                local_bg_luma: 250.0,
                is_shadow_compensated: false,
            },
            SpanWeightHint {
                page_index: page_idx,
                block_reading_order: 3,
                word_index: 0,
                text: "Neural".to_string(),
                ink_density: 0.41,
                ratio_to_page_median: 1.41,
                weight: FontWeight::Bold,
                local_bg_luma: 128.0,
                is_shadow_compensated: true,
            },
            SpanWeightHint {
                page_index: page_idx,
                block_reading_order: 3,
                word_index: 1,
                text: "networks:".to_string(),
                ink_density: 0.41,
                ratio_to_page_median: 1.41,
                weight: FontWeight::Bold,
                local_bg_luma: 128.0,
                is_shadow_compensated: true,
            },
            SpanWeightHint {
                page_index: page_idx,
                block_reading_order: 3,
                word_index: 2,
                text: "These".to_string(),
                ink_density: 0.29,
                ratio_to_page_median: 1.00,
                weight: FontWeight::Regular,
                local_bg_luma: 128.0,
                is_shadow_compensated: true,
            },
        ];

        let res = reconstruct_semantic_text_with_bold_signals(
            &doc,
            &ReconstructTextConfig::default(),
            &signals,
            &limits,
            &cancel,
        )?;
        let out_blocks = &res.document.pages[0].blocks;
        assert!(
            matches!(out_blocks[0].kind, BlockKind::Heading { .. }),
            "all-bold section title must promote to Heading: {:?}",
            out_blocks[0].kind
        );
        assert!(
            matches!(out_blocks[1].kind, BlockKind::Paragraph { .. }),
            "body prose must stay Paragraph: {:?}",
            out_blocks[1].kind
        );
        assert!(matches!(
            out_blocks[2].kind,
            BlockKind::ListItem { ordered: false, .. }
        ));
        assert!(
            matches!(
                out_blocks[3].kind,
                BlockKind::ListItem { ordered: false, .. }
            ),
            "missed-bullet definition lead-in following list must recover as ListItem: {:?}",
            out_blocks[3].kind
        );
        Ok(())
    }

    #[test]
    fn stage_19_2_1_heading_guards_block_uncertain_low_conf_and_list_sandwiched_titles(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let hi = Confidence::new(0.95)?;
        let low = Confidence::new(0.62)?;

        let mk_block = |ord: u32,
                        text: &str,
                        y0: f32,
                        y1: f32,
                        x0: f32,
                        conf: Confidence|
         -> DocIntelResult<BlockIr> {
            let bb = NormalizedBBox::new(x0, y0, 0.85, y1)?;
            let sp = TextSpan {
                text: text.to_string(),
                bbox: bb,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            Ok(BlockIr {
                reading_order: ord,
                bbox: bb,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Paragraph {
                    spans: vec![sp.clone()],
                },
                lines: vec![docintel_types::ir::TextLine {
                    spans: vec![sp],
                    bbox: bb,
                    baseline_y: y1,
                    indent_x0: x0,
                    reading_order: ord,
                    confidence: conf,
                }],
            })
        };

        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("stage-19-2-1-heading-guards".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    mk_block(
                        0,
                        "Body prose establishing standard height across this page.",
                        0.10,
                        0.118,
                        0.10,
                        hi,
                    )?,
                    mk_block(1, "Kne -p meric tt csi ple aed", 0.20, 0.245, 0.12, low)?,
                    mk_block(
                        2,
                        "• Decision trees: Tree-based classifiers",
                        0.30,
                        0.320,
                        0.14,
                        hi,
                    )?,
                    mk_block(3, "K-nearest neighbors", 0.34, 0.375, 0.14, hi)?,
                    mk_block(
                        4,
                        "• Neural networks: Layered architectures",
                        0.40,
                        0.420,
                        0.14,
                        hi,
                    )?,
                ],
            }],
        };

        let res =
            reconstruct_semantic_text(&doc, &ReconstructTextConfig::default(), &limits, &cancel)?;
        let out = &res.document.pages[0].blocks;
        assert!(
            matches!(out[1].kind, BlockKind::Paragraph { .. }),
            "uncertain/low-conf garbled block must never promote to Heading: {:?}",
            out[1].kind
        );
        let middle = out
            .iter()
            .find(|b| extract_block_plain_text(&b.kind).contains("K-nearest"))
            .ok_or_else(|| DocIntelError::invalid_input("MISSING", "missing middle block"))?;
        assert!(
            !matches!(middle.kind, BlockKind::Heading { .. }),
            "block sandwiched between matching-indent ListItems must not promote to Heading: {:?}",
            middle.kind
        );
        Ok(())
    }

    #[test]
    fn stage_26_1_2_page28_first_bullet_demotes_from_heading_to_matching_list_item(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let hi = Confidence::new(0.95)?;
        let mk_span = |txt: &str, x0: f32, y0: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: txt.to_string(),
                bbox: NormalizedBBox::new(x0, y0, 0.56, y1)?,
                confidence: hi,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        // Page 28 defect reproduction:
        // - Body prose intro + body paragraphs establish `median_line_gap ~ 0.008` and body height `0.015`
        // - First bullet `"• Pipeline parallelism (inter-layer)"` arrives misclassified as a taller
        //   candidate `BlockKind::Heading` (and also verify bullet-less `"Pipeline parallelism (inter-layer)"`
        //   followed within `1.5 * median_line_gap` by matching-indent `ListItem`)
        // - Second bullet `"• Tensor parallelism (intra-layer)"` sits `0.009` below (`<= 1.5 * 0.008`)
        //   at matching left indent `|0.145 - 0.147| = 0.002 < 0.025`.
        let doc = DocumentIr {
            schema_version: docintel_types::ir::CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("stage-26-1-2-page28-list-guard".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.11, 0.140, 0.88, 0.156)?,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![mk_span("Model parallelism", 0.11, 0.140, 0.156)?],
                        },
                        lines: vec![TextLine::new(
                            NormalizedBBox::new(0.11, 0.140, 0.42, 0.156)?,
                            0,
                            hi,
                            vec![mk_span("Model parallelism", 0.11, 0.140, 0.156)?],
                        )],
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.11, 0.180, 0.88, 0.222)?,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![
                                mk_span(
                                    "In model parallelism, a single model is split across multiple devices.",
                                    0.11,
                                    0.180,
                                    0.195,
                                )?,
                                mk_span(
                                    "Model parallelism can be further divided into two types:",
                                    0.11,
                                    0.205,
                                    0.222,
                                )?,
                            ],
                        },
                        lines: vec![
                            TextLine::new(
                                NormalizedBBox::new(0.11, 0.180, 0.88, 0.195)?,
                                0,
                                hi,
                                vec![mk_span(
                                    "In model parallelism, a single model is split across multiple devices.",
                                    0.11,
                                    0.180,
                                    0.195,
                                )?],
                            ),
                            TextLine::new(
                                NormalizedBBox::new(0.11, 0.205, 0.88, 0.222)?,
                                1,
                                hi,
                                vec![mk_span(
                                    "Model parallelism can be further divided into two types:",
                                    0.11,
                                    0.205,
                                    0.222,
                                )?],
                            ),
                        ],
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.145, 0.242, 0.56, 0.264)?,
                        confidence: hi,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Heading {
                            level: 2,
                            spans: vec![mk_span(
                                "Pipeline parallelism (inter-layer)",
                                0.145,
                                0.242,
                                0.264,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.147, 0.273, 0.56, 0.290)?,
                        confidence: hi,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span(
                                "• Tensor parallelism (intra-layer)",
                                0.147,
                                0.273,
                                0.290,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let res =
            reconstruct_semantic_text(&doc, &ReconstructTextConfig::default(), &limits, &cancel)?;
        let out = &res.document.pages[0].blocks;
        assert!(
            matches!(out[0].kind, BlockKind::Heading { .. }),
            "true section heading `Model parallelism` stays Heading: {:?}",
            out[0].kind
        );
        assert!(
            matches!(out[2].kind, BlockKind::ListItem { ordered: false, .. }),
            "first bullet `Pipeline parallelism` must demote from Heading to ListItem: {:?}",
            out[2].kind
        );
        assert!(
            matches!(out[3].kind, BlockKind::ListItem { ordered: false, .. }),
            "second bullet `Tensor parallelism` must stay ListItem: {:?}",
            out[3].kind
        );
        assert_eq!(
            extract_block_plain_text(&out[2].kind),
            "• Pipeline parallelism (inter-layer)"
        );
        assert_eq!(
            extract_block_plain_text(&out[3].kind),
            "• Tensor parallelism (intra-layer)"
        );

        let catalog = crate::typography::OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo =
            crate::typography::estimate_document_typography(&res.document, &[], &catalog, &cancel)?;
        let p_pipe = crate::typography::resolve_block_ir_presentation(
            &out[2],
            typo.blocks.get(2),
            0.11,
            typo.body_font_size_pt,
        );
        let p_tens = crate::typography::resolve_block_ir_presentation(
            &out[3],
            typo.blocks.get(3),
            0.11,
            typo.body_font_size_pt,
        );
        assert!((p_pipe.font_size_pt - typo.body_font_size_pt).abs() <= 0.01);
        assert!((p_tens.font_size_pt - typo.body_font_size_pt).abs() <= 0.01);
        assert!((p_pipe.font_size_pt - p_tens.font_size_pt).abs() <= f32::EPSILON);
        assert_eq!(p_pipe.list_marker.as_deref(), Some("•"));
        assert_eq!(p_tens.list_marker.as_deref(), Some("•"));
        Ok(())
    }
}

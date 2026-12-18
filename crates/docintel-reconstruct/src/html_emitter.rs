//! Self-contained, print-ready semantic HTML5 emitter (`7.2.1`, `ADR-008`).
//!
//! Emits offline-only responsive HTML5 documents (`<!DOCTYPE html>`) with inline `#FFFFFF`
//! page styling, semantic `<h1>..<h6>`, `<ul>`/`<ol>`, `<figure>`/`<figcaption>`, 2D merged-cell
//! `<table>` layouts, responsive multi-column grids, and bounded base64 `data:image/...` figures
//! with strictly zero external CDN or network URLs (`REQ-SEC-001`, `REQ-REC-006`).

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use docintel_image::{
    decode_image_from_bytes, encode_image_bytes, scale_document_image, ImageDecodeOptions,
    ImageFormatKind, ScalingConfig,
};
use docintel_storage::BlobStore;
use docintel_types::ir::{BlockKind, TableCell};
use docintel_types::{CancelToken, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};

use crate::page_layout::{
    infer_block_alignment, PageGeometryPt, SolvedBlockPlacement, SolvedDocumentLayout,
    TextAlignment,
};
use crate::text_blocks::{extract_block_plain_text, parse_list_marker};
use crate::typography::{
    resolve_block_ir_presentation, DocumentTypographyMap, InlineTextRun, ResolvedBlockTypography,
};

/// Configuration governing self-contained offline HTML5 synthesis (`7.2.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtmlEmitConfig {
    /// Embed stored figure images inline as bounded base64 data URIs (`default true`).
    pub embed_figures: bool,
    /// Render running page headers and footers cleanly inside page articles (`default true`).
    pub include_headers_footers: bool,
    /// Emit print-ready `#FFFFFF` page sheets and `@media print` styling (`default true`).
    pub print_ready_styles: bool,
    /// Maximum longest-edge pixels retained when inlining figures as base64 (`default 1400`).
    pub max_embedded_image_edge_px: u32,
}

impl Default for HtmlEmitConfig {
    fn default() -> Self {
        Self {
            embed_figures: true,
            include_headers_footers: true,
            print_ready_styles: true,
            max_embedded_image_edge_px: 1_400,
        }
    }
}

/// Output summary and HTML5 payload returned by [`emit_reconstructed_html`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmittedHtmlArtifact {
    /// Valid self-contained UTF-8 HTML5 document string (zero external network references).
    pub html_text: String,
    /// Number of pages serialized as `<article class="docintel-page">`.
    pub page_count: u32,
    /// Total body semantic elements rendered across all pages.
    pub body_elements_emitted: u32,
    /// Count of embedded base64 data-URI figures included inline.
    pub embedded_figures_count: u32,
    /// Count of `<table>` blocks emitted.
    pub tables_emitted_count: u32,
}

/// Emits a clean, responsive, print-ready `#FFFFFF` offline HTML5 document from [`SolvedDocumentLayout`].
pub fn emit_reconstructed_html(
    layout: &SolvedDocumentLayout,
    typography: Option<&DocumentTypographyMap>,
    blob_store: Option<&BlobStore>,
    config: &HtmlEmitConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<EmittedHtmlArtifact> {
    cancel.check("html_emit_start")?;
    let doc = &layout.document;
    let lang = doc
        .metadata
        .language
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .unwrap_or("en");
    let title = doc
        .metadata
        .title
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .unwrap_or(&doc.doc_id.0);

    // 1. Pre-encode unique figures from `BlobStore` into bounded base64 data URIs.
    let mut figure_data_uris: HashMap<String, (String, u32, u32)> = HashMap::new();
    let mut embedded_figures_count = 0u32;
    if config.embed_figures {
        if let Some(store) = blob_store {
            let max_edge = config.max_embedded_image_edge_px.clamp(128, 2_400);
            for page in &layout.pages {
                cancel.check("html_emit_collect_figures")?;
                for blk in &page.body_blocks {
                    if let BlockKind::Figure { blob_ref } = &blk.block.kind {
                        if figure_data_uris.contains_key(blob_ref) {
                            continue;
                        }
                        let digest = blob_ref
                            .strip_prefix("sha256:")
                            .unwrap_or(blob_ref.as_str());
                        if let Ok(raw_bytes) = store.get_bytes(digest, limits) {
                            let decoded = decode_image_from_bytes(
                                &raw_bytes,
                                &ImageDecodeOptions::default(),
                                limits,
                                cancel,
                            )?;
                            let scaled = if decoded.width.max(decoded.height) > max_edge {
                                let ratio = f64::from(max_edge)
                                    / f64::from(decoded.width.max(decoded.height));
                                let tw =
                                    ((f64::from(decoded.width) * ratio).round() as u32).max(16);
                                let th =
                                    ((f64::from(decoded.height) * ratio).round() as u32).max(16);
                                scale_document_image(
                                    &decoded,
                                    &ScalingConfig::lanczos3(tw, th),
                                    limits,
                                    cancel,
                                )?
                                .image
                            } else {
                                decoded
                            };
                            let png_bytes = encode_image_bytes(&scaled, ImageFormatKind::Png, 90)?;
                            // Use compact JPEG when an embedded raster PNG exceeds 256 KiB.
                            let (mime, payload) = if png_bytes.len() > 256 * 1024 {
                                (
                                    "image/jpeg",
                                    encode_image_bytes(&scaled, ImageFormatKind::Jpeg, 86)?,
                                )
                            } else {
                                ("image/png", png_bytes)
                            };
                            let data_uri =
                                format!("data:{mime};base64,{}", encode_base64(&payload));
                            figure_data_uris
                                .insert(blob_ref.clone(), (data_uri, scaled.width, scaled.height));
                            embedded_figures_count = embedded_figures_count.saturating_add(1);
                        }
                    }
                }
            }
        }
    }

    let typo_lookup: HashMap<(u32, u32), &ResolvedBlockTypography> = typography
        .map(|t| {
            t.blocks
                .iter()
                .map(|b| ((b.page_index.0, b.reading_order), b))
                .collect()
        })
        .unwrap_or_default();
    let body_pt = typography.map(|t| t.body_font_size_pt).unwrap_or(11.0);

    let mut html = String::with_capacity(16_384);
    html.push_str("<!DOCTYPE html>\n");
    let _ = writeln!(html, "<html lang=\"{}\">", escape_html_attr(lang));
    html.push_str("<head>\n");
    html.push_str("  <meta charset=\"utf-8\">\n");
    html.push_str("  <meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n");
    html.push_str("  <meta name=\"generator\" content=\"DocIntel Offline Reconstruction\">\n");
    let _ = writeln!(html, "  <title>{}</title>", escape_html_text(title));
    if config.print_ready_styles {
        html.push_str("  <style>\n");
        html.push_str(EMBEDDED_HTML5_CSS);
        html.push_str("  </style>\n");
    }
    html.push_str("</head>\n");
    html.push_str("<body>\n");
    html.push_str("  <main class=\"docintel-document\">\n");

    let mut body_elements_emitted = 0u32;
    let mut tables_emitted_count = 0u32;

    if layout.pages.is_empty() {
        html.push_str("    <article class=\"docintel-page\" data-page=\"1\"><p></p></article>\n");
    } else {
        for (p_idx, page) in layout.pages.iter().enumerate() {
            cancel.check("html_emit_page")?;
            let page_num = p_idx + 1;
            let max_w_pt = page.geometry.width_pt.clamp(420.0, 960.0);
            let _ = writeln!(
                html,
                "    <article class=\"docintel-page\" data-page=\"{page_num}\" style=\"max-width: {max_w_pt:.0}pt;\">"
            );

            if config.include_headers_footers && !page.header_blocks.is_empty() {
                html.push_str("      <header class=\"docintel-running-header\">\n");
                for hb in &page.header_blocks {
                    let b_typo = lookup_typo(&typo_lookup, page.geometry.page_index.0, hb);
                    let col_left = page.geometry.margin_left_pt / page.geometry.width_pt.max(1.0);
                    let pres = resolve_block_ir_presentation(&hb.block, b_typo, col_left, body_pt);
                    let align = infer_block_alignment(hb, &page.geometry);
                    let _ = write!(html, "        <div class=\"{}\">", align_class_name(align));
                    write_inline_runs_html(&mut html, &pres.runs);
                    html.push_str("</div>\n");
                }
                html.push_str("      </header>\n");
            }

            // Group by zone_index, then coalesce contiguous single-column zones so figures +
            // trailing captions (or multi-band bullet lists) stay paired in one semantic flow.
            let mut zone_groups: BTreeMap<u32, Vec<&SolvedBlockPlacement>> = BTreeMap::new();
            for blk in &page.body_blocks {
                zone_groups.entry(blk.zone_index).or_default().push(blk);
            }

            let mut flow_runs: Vec<(u32, Vec<&SolvedBlockPlacement>)> = Vec::new();
            for (_z_idx, placements) in zone_groups {
                let col_cnt = placements
                    .first()
                    .map(|p| p.zone_column_count.clamp(1, 4))
                    .unwrap_or(1);
                if col_cnt == 1 {
                    if let Some((last_cols, last_items)) = flow_runs.last_mut() {
                        if *last_cols == 1 {
                            last_items.extend(placements);
                            continue;
                        }
                    }
                }
                flow_runs.push((col_cnt, placements));
            }

            for (col_cnt, placements) in flow_runs {
                if col_cnt > 1 {
                    let _ = writeln!(
                        html,
                        "      <section class=\"docintel-zone docintel-cols-{col_cnt}\">"
                    );
                    // Group column placements vertically inside their column track.
                    let mut by_col: BTreeMap<u32, Vec<&SolvedBlockPlacement>> = BTreeMap::new();
                    for &p in &placements {
                        by_col.entry(p.column_index).or_default().push(p);
                    }
                    for (_col_idx, col_items) in by_col {
                        html.push_str("        <div class=\"docintel-col\">\n");
                        let stats = emit_placement_sequence_html(
                            &mut html,
                            &col_items,
                            &page.geometry,
                            &typo_lookup,
                            body_pt,
                            &figure_data_uris,
                            "          ",
                        );
                        body_elements_emitted = body_elements_emitted.saturating_add(stats.0);
                        tables_emitted_count = tables_emitted_count.saturating_add(stats.1);
                        html.push_str("        </div>\n");
                    }
                    html.push_str("      </section>\n");
                } else {
                    html.push_str("      <section class=\"docintel-zone\">\n");
                    let stats = emit_placement_sequence_html(
                        &mut html,
                        &placements,
                        &page.geometry,
                        &typo_lookup,
                        body_pt,
                        &figure_data_uris,
                        "        ",
                    );
                    body_elements_emitted = body_elements_emitted.saturating_add(stats.0);
                    tables_emitted_count = tables_emitted_count.saturating_add(stats.1);
                    html.push_str("      </section>\n");
                }
            }

            if config.include_headers_footers && !page.footer_blocks.is_empty() {
                html.push_str("      <footer class=\"docintel-running-footer\">\n");
                for fb in &page.footer_blocks {
                    let b_typo = lookup_typo(&typo_lookup, page.geometry.page_index.0, fb);
                    let col_left = page.geometry.margin_left_pt / page.geometry.width_pt.max(1.0);
                    let pres = resolve_block_ir_presentation(&fb.block, b_typo, col_left, body_pt);
                    let align = infer_block_alignment(fb, &page.geometry);
                    let _ = write!(html, "        <div class=\"{}\">", align_class_name(align));
                    write_inline_runs_html(&mut html, &pres.runs);
                    html.push_str("</div>\n");
                }
                html.push_str("      </footer>\n");
            }

            html.push_str("    </article>\n");
        }
    }

    html.push_str("  </main>\n");
    html.push_str("</body>\n");
    html.push_str("</html>\n");

    Ok(EmittedHtmlArtifact {
        html_text: html,
        page_count: u32::try_from(layout.pages.len().max(1)).unwrap_or(1),
        body_elements_emitted,
        embedded_figures_count,
        tables_emitted_count,
    })
}

fn lookup_typo<'a>(
    typo_lookup: &HashMap<(u32, u32), &'a ResolvedBlockTypography>,
    page_idx: u32,
    p: &SolvedBlockPlacement,
) -> Option<&'a ResolvedBlockTypography> {
    typo_lookup
        .get(&(page_idx, p.source_reading_order))
        .copied()
        .or_else(|| {
            typo_lookup
                .get(&(page_idx, p.solved_reading_order))
                .copied()
        })
}

fn align_class_name(align: TextAlignment) -> &'static str {
    match align {
        TextAlignment::Left => "align-left",
        TextAlignment::Center => "align-center",
        TextAlignment::Right => "align-right",
    }
}

fn emit_placement_sequence_html(
    html: &mut String,
    placements: &[&SolvedBlockPlacement],
    geom: &PageGeometryPt,
    typo_lookup: &HashMap<(u32, u32), &ResolvedBlockTypography>,
    body_pt: f32,
    figure_data_uris: &HashMap<String, (String, u32, u32)>,
    indent: &str,
) -> (u32, u32) {
    let mut elements = 0u32;
    let mut tables = 0u32;
    let mut open_lists: Vec<(bool, u8)> = Vec::new();
    let col_left_norm = geom.margin_left_pt / geom.width_pt.max(1.0);

    let close_all_lists = |out: &mut String, stack: &mut Vec<(bool, u8)>, ind: &str| {
        while let Some((ordered, _)) = stack.pop() {
            let tag = if ordered { "ol" } else { "ul" };
            let depth_pad = "  ".repeat(stack.len());
            let _ = writeln!(out, "{ind}{depth_pad}</{tag}>");
        }
    };

    let mut i = 0usize;
    while i < placements.len() {
        let p = placements[i];
        let b_typo = lookup_typo(typo_lookup, geom.page_index.0, p);
        let pres = resolve_block_ir_presentation(&p.block, b_typo, col_left_norm, body_pt);
        let align = infer_block_alignment(p, geom);

        if let BlockKind::ListItem { ordered, .. } = &p.block.kind {
            let target_lvl = pres.list_level.min(3);
            while let Some(&(top_ord, top_lvl)) = open_lists.last() {
                if top_lvl > target_lvl || (top_lvl == target_lvl && top_ord != *ordered) {
                    open_lists.pop();
                    let tag = if top_ord { "ol" } else { "ul" };
                    let depth_pad = "  ".repeat(open_lists.len());
                    let _ = writeln!(html, "{indent}{depth_pad}</{tag}>");
                } else {
                    break;
                }
            }
            if open_lists.is_empty() {
                let tag = if *ordered { "ol" } else { "ul" };
                let cls = if target_lvl == 0 {
                    "docintel-list".to_string()
                } else {
                    format!("docintel-list docintel-list-lvl-{target_lvl}")
                };
                let _ = writeln!(html, "{indent}<{tag} class=\"{cls}\">");
                open_lists.push((*ordered, target_lvl));
            } else {
                while let Some(&(_, cur_lvl)) = open_lists.last() {
                    if cur_lvl < target_lvl {
                        let next_lvl = cur_lvl + 1;
                        let tag = if *ordered { "ol" } else { "ul" };
                        let depth_pad = "  ".repeat(open_lists.len());
                        let _ = writeln!(
                            html,
                            "{indent}{depth_pad}<{tag} class=\"docintel-list docintel-list-lvl-{next_lvl}\">"
                        );
                        open_lists.push((*ordered, next_lvl));
                    } else {
                        break;
                    }
                }
            }
            let item_pad = "  ".repeat(open_lists.len());
            let _ = write!(html, "{indent}{item_pad}<li>");
            write_inline_runs_html(html, &pres.runs);
            html.push_str("</li>\n");
            elements = elements.saturating_add(1);
            i += 1;
            continue;
        }

        close_all_lists(html, &mut open_lists, indent);

        match &p.block.kind {
            BlockKind::Heading { level, .. } => {
                let lvl = (*level).clamp(1, 6);
                let _ = write!(
                    html,
                    "{indent}<h{lvl} class=\"docintel-h{lvl} {}\" style=\"font-size: {:.1}pt;\">",
                    align_class_name(align),
                    pres.font_size_pt
                );
                write_inline_runs_html(html, &pres.runs);
                let _ = writeln!(html, "</h{lvl}>");
                elements = elements.saturating_add(1);
            }
            BlockKind::Paragraph { .. } => {
                let cls = if pres.is_caption {
                    format!("docintel-caption {}", align_class_name(align))
                } else {
                    align_class_name(align).to_string()
                };
                let extra_left_pt = if !pres.is_caption && align == TextAlignment::Left {
                    let dx = (p.block.bbox.x0 - col_left_norm).max(0.0);
                    if dx >= 0.025 {
                        (dx * geom.width_pt).clamp(0.0, 108.0)
                    } else {
                        0.0
                    }
                } else {
                    0.0
                };
                if extra_left_pt > 0.0 {
                    let _ = write!(
                        html,
                        "{indent}<p class=\"{cls}\" style=\"margin-left: {:.1}pt;\">",
                        extra_left_pt
                    );
                } else {
                    let _ = write!(html, "{indent}<p class=\"{cls}\">");
                }
                write_inline_runs_html(html, &pres.runs);
                html.push_str("</p>\n");
                elements = elements.saturating_add(1);
            }
            BlockKind::Table {
                rows, cols, cells, ..
            } => {
                write_table_html(html, *rows, *cols, cells, indent);
                elements = elements.saturating_add(1);
                tables = tables.saturating_add(1);
            }
            BlockKind::Formula { latex } => {
                let _ = writeln!(
                    html,
                    "{indent}<div class=\"docintel-formula\" role=\"math\"><code>{}</code></div>",
                    escape_html_text(latex)
                );
                elements = elements.saturating_add(1);
            }
            BlockKind::Figure { blob_ref } => {
                let _ = writeln!(html, "{indent}<figure class=\"docintel-figure\">");
                if let Some((uri, w_px, h_px)) = figure_data_uris.get(blob_ref) {
                    let _ = writeln!(
                        html,
                        "{indent}  <img src=\"{uri}\" width=\"{w_px}\" height=\"{h_px}\" alt=\"Extracted document figure\"/>"
                    );
                } else {
                    let _ = writeln!(
                        html,
                        "{indent}  <div class=\"docintel-figure-placeholder\">[Figure: {}]</div>",
                        escape_html_text(blob_ref)
                    );
                }
                // Consume an immediately trailing figure caption inside semantic `<figcaption>`.
                if i + 1 < placements.len() {
                    let next_p = placements[i + 1];
                    let next_typo = lookup_typo(typo_lookup, geom.page_index.0, next_p);
                    let next_pres = resolve_block_ir_presentation(
                        &next_p.block,
                        next_typo,
                        col_left_norm,
                        body_pt,
                    );
                    if next_pres.is_caption {
                        let next_align = infer_block_alignment(next_p, geom);
                        let _ = write!(
                            html,
                            "{indent}  <figcaption class=\"docintel-caption {}\">",
                            align_class_name(next_align)
                        );
                        write_inline_runs_html(html, &next_pres.runs);
                        html.push_str("</figcaption>\n");
                        i += 1;
                    }
                }
                let _ = writeln!(html, "{indent}</figure>");
                elements = elements.saturating_add(1);
            }
            BlockKind::HeaderFooter { .. } => {
                let _ = write!(
                    html,
                    "{indent}<p class=\"docintel-margin-note {}\">",
                    align_class_name(align)
                );
                write_inline_runs_html(html, &pres.runs);
                html.push_str("</p>\n");
                elements = elements.saturating_add(1);
            }
            BlockKind::ListItem { .. } => {}
        }
        i += 1;
    }

    close_all_lists(html, &mut open_lists, indent);
    let _ = extract_block_plain_text;
    let _ = parse_list_marker;
    (elements, tables)
}

fn write_inline_runs_html(html: &mut String, runs: &[InlineTextRun]) {
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let mut open_tags: Vec<&'static str> = Vec::new();
        if run.is_bold {
            open_tags.push("strong");
        }
        if run.is_italic {
            open_tags.push("em");
        }
        if run.is_underline {
            open_tags.push("u");
        }
        if run.is_monospace {
            open_tags.push("code");
        }
        for &t in &open_tags {
            let _ = write!(html, "<{t}>");
        }
        html.push_str(&escape_html_text(&run.text));
        for &t in open_tags.iter().rev() {
            let _ = write!(html, "</{t}>");
        }
    }
}

fn write_table_html(html: &mut String, rows: u32, cols: u32, cells: &[TableCell], indent: &str) {
    let r_cnt = rows.max(1);
    let c_cnt = cols.max(1);
    let mut anchor_map: HashMap<(u32, u32), &TableCell> = HashMap::new();
    let mut covered: HashMap<(u32, u32), bool> = HashMap::new();
    for cell in cells {
        anchor_map.insert((cell.row, cell.col), cell);
        let rs = cell.row_span.max(1);
        let cs = cell.col_span.max(1);
        for dr in 0..rs {
            for dc in 0..cs {
                if dr != 0 || dc != 0 {
                    covered.insert((cell.row + dr, cell.col + dc), true);
                }
            }
        }
    }

    let _ = writeln!(html, "{indent}<div class=\"docintel-table-wrap\">");
    let _ = writeln!(html, "{indent}  <table class=\"docintel-table\">");
    let has_thead = r_cnt >= 2;
    if has_thead {
        let _ = writeln!(html, "{indent}    <thead>");
    } else {
        let _ = writeln!(html, "{indent}    <tbody>");
    }

    for r in 0..r_cnt {
        if has_thead && r == 1 {
            let _ = writeln!(html, "{indent}    </thead>");
            let _ = writeln!(html, "{indent}    <tbody>");
        }
        let _ = writeln!(html, "{indent}      <tr>");
        let is_header_row = has_thead && r == 0;
        let cell_tag = if is_header_row { "th" } else { "td" };
        for c in 0..c_cnt {
            if covered.contains_key(&(r, c)) {
                continue;
            }
            if let Some(cell) = anchor_map.get(&(r, c)) {
                let mut attrs = String::new();
                if is_header_row {
                    attrs.push_str(" scope=\"col\"");
                }
                if cell.col_span > 1 {
                    let _ = write!(attrs, " colspan=\"{}\"", cell.col_span);
                }
                if cell.row_span > 1 {
                    let _ = write!(attrs, " rowspan=\"{}\"", cell.row_span);
                }
                let text = cell
                    .spans
                    .iter()
                    .map(|s| s.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = writeln!(
                    html,
                    "{indent}        <{cell_tag}{attrs}>{}</{cell_tag}>",
                    escape_html_text(&text)
                );
            } else {
                let _ = writeln!(html, "{indent}        <{cell_tag}></{cell_tag}>");
            }
        }
        let _ = writeln!(html, "{indent}      </tr>");
    }

    let _ = writeln!(html, "{indent}    </tbody>");
    let _ = writeln!(html, "{indent}  </table>");
    let _ = writeln!(html, "{indent}</div>");
}

fn escape_html_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            other => out.push(other),
        }
    }
    out
}

fn escape_html_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Pure-Rust RFC-4648 base64 encoder with zero external network or crate dependencies.
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(char::from(TABLE[((triple >> 18) & 0x3F) as usize]));
        out.push(char::from(TABLE[((triple >> 12) & 0x3F) as usize]));
        if chunk.len() > 1 {
            out.push(char::from(TABLE[((triple >> 6) & 0x3F) as usize]));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(char::from(TABLE[(triple & 0x3F) as usize]));
        } else {
            out.push('=');
        }
    }
    out
}

const EMBEDDED_HTML5_CSS: &str = r#"    :root {
      color-scheme: light;
      --paper-bg: #ffffff;
      --canvas-bg: #f1f5f9;
      --ink-primary: #0f172a;
      --ink-muted: #475569;
      --border-subtle: #cbd5e1;
      --table-header-bg: #f1f5f9;
    }
    * { box-sizing: border-box; }
    body {
      margin: 0;
      padding: 24px 16px;
      background: var(--canvas-bg);
      color: var(--ink-primary);
      font-family: system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
      line-height: 1.55;
    }
    .docintel-document {
      display: flex;
      flex-direction: column;
      gap: 24px;
      align-items: center;
    }
    .docintel-page {
      width: 100%;
      background: var(--paper-bg);
      padding: 40px 48px;
      border-radius: 6px;
      box-shadow: 0 2px 12px rgba(15, 23, 42, 0.08);
      border: 1px solid #e2e8f0;
    }
    .docintel-running-header, .docintel-running-footer {
      color: var(--ink-muted);
      font-size: 9pt;
      padding: 6px 0;
    }
    .docintel-running-header {
      border-bottom: 1px solid var(--border-subtle);
      margin-bottom: 18px;
    }
    .docintel-running-footer {
      border-top: 1px solid var(--border-subtle);
      margin-top: 22px;
    }
    .docintel-zone { margin-bottom: 12px; }
    .docintel-cols-2 { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 20px; }
    .docintel-cols-3 { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 16px; }
    .docintel-cols-4 { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 14px; }
    .align-left { text-align: left; }
    .align-center { text-align: center; }
    .align-right { text-align: right; }
    h1, h2, h3, h4, h5, h6 { margin: 14px 0 8px; line-height: 1.25; color: var(--ink-primary); }
    p { margin: 0 0 10px; }
    .docintel-list { margin: 6px 0 12px 20px; padding-left: 16px; }
    .docintel-list-lvl-1 { margin: 4px 0 8px 22px; padding-left: 18px; }
    .docintel-list-lvl-2 { margin: 4px 0 6px 24px; padding-left: 18px; }
    .docintel-list-lvl-3 { margin: 4px 0 6px 26px; padding-left: 18px; }
    ul.docintel-list-lvl-1 { list-style-type: circle; }
    ul.docintel-list-lvl-2 { list-style-type: square; }
    ol.docintel-list-lvl-1 { list-style-type: lower-alpha; }
    ol.docintel-list-lvl-2 { list-style-type: lower-roman; }
    .docintel-list li { margin-bottom: 6px; }
    .docintel-figure { margin: 16px auto; text-align: center; }
    .docintel-figure img { max-width: 100%; height: auto; border-radius: 4px; background: #ffffff; }
    .docintel-caption { color: #334155; font-size: 9.5pt; margin-top: 6px; }
    .docintel-formula { text-align: center; margin: 12px 0; padding: 8px 12px; background: #f8fafc; border-radius: 4px; }
    .docintel-table-wrap { width: 100%; overflow-x: auto; margin: 12px 0; }
    .docintel-table { width: 100%; border-collapse: collapse; font-size: 9.5pt; }
    .docintel-table th, .docintel-table td {
      border: 1px solid var(--border-subtle);
      padding: 6px 10px;
      text-align: left;
      vertical-align: top;
    }
    .docintel-table thead th { background: var(--table-header-bg); font-weight: 600; }
    @media (max-width: 720px) {
      .docintel-page { padding: 20px 18px; }
      .docintel-cols-2, .docintel-cols-3, .docintel-cols-4 { grid-template-columns: 1fr; }
    }
    @media print {
      body { background: #ffffff; padding: 0; }
      .docintel-document { gap: 0; }
      .docintel-page {
        box-shadow: none;
        border: none;
        padding: 0;
        break-after: page;
      }
      .docintel-page:last-child { break-after: auto; }
    }
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_layout::{solve_document_layout, PageLayoutConfig};
    use crate::typography::{estimate_document_typography, OflFallbackCatalog};
    use docintel_image::{encode_image_bytes, ImageBuffer, ImageFormatKind, PixelFormat};
    use docintel_types::ir::{
        BlockIr, BlockKind, DocumentIr, DocumentMetadata, PageIr, TableCell, TextSpan,
        CURRENT_IR_SCHEMA_VERSION,
    };
    use docintel_types::{
        Confidence, DocIntelError, DocumentId, NormalizedBBox, PageIndex, Provenance,
        ResourceLimits,
    };

    #[test]
    fn emits_offline_responsive_html5_with_embedded_figure_merged_table_lists_and_utf8(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let dir = tempfile::tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".into(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let rgb = [35u8, 120, 235].repeat(24 * 24);
        let img = ImageBuffer::new(24, 24, PixelFormat::Rgb8, rgb, None)?;
        let png = encode_image_bytes(&img, ImageFormatKind::Png, 90)?;
        let blob_ref = format!("sha256:{}", store.put_bytes(&png, &limits)?.sha256);

        let conf = Confidence::new(0.96)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-html-721".to_string()),
            metadata: DocumentMetadata {
                title: Some("GenAI Offline HTML5 <Spec>".to_string()),
                language: Some("en".to_string()),
                ..DocumentMetadata::default()
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.14, 0.08, 0.86, 0.12)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![mk_span(
                                "Introduction and Overview",
                                0.14,
                                0.08,
                                0.86,
                                0.112,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.10, 0.14, 0.90, 0.19)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Multilingual UTF-8 Ελληνικά 中文 हिन्दी learns P(Y | X) locally.",
                                0.10,
                                0.14,
                                0.90,
                                0.158,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.10, 0.21, 0.90, 0.27)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![mk_span(
                                "• Logistic regression: Predicts binary class probabilities.",
                                0.10,
                                0.21,
                                0.90,
                                0.228,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: NormalizedBBox::new(0.24, 0.30, 0.76, 0.48)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Figure { blob_ref },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 4,
                        bbox: NormalizedBBox::new(0.22, 0.50, 0.78, 0.53)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Figure 1.1: Venn diagram relationship",
                                0.22,
                                0.50,
                                0.78,
                                0.520,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 5,
                        bbox: NormalizedBBox::new(0.10, 0.58, 0.90, 0.72)?,
                        confidence: conf,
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
                                    col_span: 2,
                                    spans: vec![mk_span("Category", 0.10, 0.58, 0.62, 0.72)?],
                                },
                                TableCell {
                                    row: 0,
                                    col: 2,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("Score", 0.62, 0.58, 0.90, 0.64)?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 2,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("0.99", 0.62, 0.64, 0.90, 0.72)?],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 6,
                        bbox: NormalizedBBox::new(0.08, 0.93, 0.60, 0.96)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::HeaderFooter {
                            is_header: false,
                            spans: vec![mk_span(
                                "2 | Chapter 1. Introduction",
                                0.08,
                                0.93,
                                0.60,
                                0.950,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let out = emit_reconstructed_html(
            &solved,
            Some(&typo),
            Some(&store),
            &HtmlEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        assert_eq!(out.page_count, 1);
        assert_eq!(out.embedded_figures_count, 1);
        assert_eq!(out.tables_emitted_count, 1);
        assert!(out.html_text.starts_with("<!DOCTYPE html>"));
        assert!(out.html_text.contains("</html>"));
        assert!(out
            .html_text
            .contains("<title>GenAI Offline HTML5 &lt;Spec&gt;</title>"));
        assert!(out.html_text.contains("--paper-bg: #ffffff;"));
        assert!(out.html_text.contains("<h1 "));
        assert!(out
            .html_text
            .contains("<strong>Logistic regression:</strong>"));
        assert!(out.html_text.contains("<em>P(Y | X)</em>"));
        assert!(out.html_text.contains("Ελληνικά 中文 हिन्दी"));
        assert!(out.html_text.contains("<ul class=\"docintel-list\">"));
        assert!(out.html_text.contains("<img src=\"data:image/png;base64,"));
        assert!(out
            .html_text
            .contains("<figcaption class=\"docintel-caption"));
        assert!(out
            .html_text
            .contains("scope=\"col\" colspan=\"2\" rowspan=\"2\""));
        assert!(out
            .html_text
            .contains("<footer class=\"docintel-running-footer\">"));
        assert!(
            !out.html_text.contains("http://") && !out.html_text.contains("https://"),
            "self-contained offline HTML must never embed external URLs"
        );

        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            emit_reconstructed_html(
                &solved,
                Some(&typo),
                Some(&store),
                &HtmlEmitConfig::default(),
                &limits,
                &cancelled,
            ),
            Err(DocIntelError::Cancelled { .. })
        ));
        Ok(())
    }

    #[test]
    fn nested_lists_underlines_code_and_multiline_emphasis_render_consistently_12_2_1(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = docintel_types::Confidence::new(0.96)?;
        let mk_span = |t: &str, x0: f32, y0: f32, x1: f32, y1: f32| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x1, y1)?,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };

        let sp_p1 = mk_span(
            "Note: Inspect `docintel_cli` at https://example.org and <u>key term</u>.",
            0.10,
            0.20,
            0.90,
            0.24,
        )?;
        let sp_l0 = mk_span("- Top-level item: Summary first.", 0.10, 0.28, 0.85, 0.31)?;
        let sp_l1 = mk_span("- Sub-item via `fn run()` check", 0.145, 0.33, 0.85, 0.36)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("html-12-2-1".to_string()),
            metadata: DocumentMetadata {
                title: Some("Hierarchy & Emphasis Parity".to_string()),
                author: None,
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
                        bbox: sp_p1.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph { spans: vec![sp_p1] },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: sp_l0.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![sp_l0],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: sp_l1.bbox,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![sp_l1],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo = estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let out = emit_reconstructed_html(
            &solved,
            Some(&typo),
            None,
            &HtmlEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        assert!(out.html_text.contains("<strong>Note:</strong>"));
        assert!(out.html_text.contains("<code>docintel_cli</code>"));
        assert!(out.html_text.contains("<u>https://example.org</u>"));
        assert!(out.html_text.contains("<u>key term</u>"));
        assert!(out.html_text.contains("<ul class=\"docintel-list\">"));
        assert!(out
            .html_text
            .contains("<ul class=\"docintel-list docintel-list-lvl-1\">"));
        assert!(out.html_text.contains("<strong>Top-level item:</strong>"));
        assert!(out.html_text.contains("<code>fn run()</code>"));
        Ok(())
    }
}

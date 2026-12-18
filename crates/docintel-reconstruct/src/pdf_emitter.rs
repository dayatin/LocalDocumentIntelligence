//! Editable reconstructed PDF emitter (`pdf-writer`) with embedded `OFL-1.1` `/FontFile2` Type0
//! fonts, Flate-compressed `/Image` XObjects from `BlobStore`, stroked table grids, and
//! hierarchical `/Outlines` bookmarks (`REQ-REC-006`, `ADR-008`).

use std::collections::{BTreeMap, HashMap};
use std::io::Write;

use docintel_image::{decode_image_from_bytes, ImageDecodeOptions, PixelFormat};
use docintel_pdf::limits_guard::validate_pdf_bytes;
use docintel_pdf::searchable::{UnicodeType3Atlas, OCR_UNICODE_FONT_PREFIX};
use docintel_storage::BlobStore;
use docintel_types::ir::BlockKind;
use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, Provenance, ResourceLimits,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use serde::{Deserialize, Serialize};

use crate::ir_builder::is_figure_caption_text;
use crate::page_layout::{
    infer_block_alignment, BlockRectPt, PageGeometryPt, SolvedBlockPlacement, SolvedDocumentLayout,
    SolvedPageLayout, TextAlignment,
};
use crate::text_blocks::{extract_block_plain_text, extract_document_outline, is_caption_text};
use crate::typography::{
    embed_sfnt_font_in_pdf, encode_text_as_glyph_ids_be, resolve_block_ir_line_runs,
    resolve_block_ir_presentation, DocumentTypographyMap, FallbackFontAsset, FallbackFontRole,
    InlineTextRun, OflFallbackCatalog, ResolvedBlockTypography,
};

/// Configuration governing editable reconstructed PDF generation (`REQ-REC-006`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfEmitConfig {
    /// Embed active `OFL-1.1` Type0 `/FontFile2` fonts cleanly inside PDF (`default true`).
    pub embed_ofl_fonts: bool,
    /// Generate hierarchical `/Outlines` bookmark tree from reconstructed headings (`default true`).
    pub emit_outlines: bool,
    /// Embed stored figure PNGs from `BlobStore` as `/FlateDecode` `/Image` XObjects (`default true`).
    pub embed_figures: bool,
    /// Draw header shading and vector grid borders around tables (`default true`).
    pub draw_table_rules: bool,
    /// Populate PDF `/Info` document title and author metadata (`default true`).
    pub preserve_document_metadata: bool,
}

impl Default for PdfEmitConfig {
    fn default() -> Self {
        Self {
            embed_ofl_fonts: true,
            emit_outlines: true,
            embed_figures: true,
            draw_table_rules: true,
            preserve_document_metadata: true,
        }
    }
}

/// Output artifact and telemetry returned by [`emit_reconstructed_pdf`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmittedPdfArtifact {
    /// Complete valid PDF bytes passing strict validation & PDFium open/render.
    pub pdf_bytes: Vec<u8>,
    /// Total pages written.
    pub page_count: u32,
    /// Number of distinct `OFL-1.1` `/FontFile2` fonts embedded.
    pub embedded_fonts_count: u32,
    /// Number of embedded `/Image` XObjects written.
    pub embedded_images_count: u32,
    /// Number of `/Outlines` bookmark destinations written.
    pub outlines_count: u32,
    /// Total tables drawn with grid borders.
    pub tables_drawn_count: u32,
}

struct PreparedImageXObject {
    resource_name: String,
    obj_ref: Ref,
    width_px: u32,
    height_px: u32,
    zlib_rgb_bytes: Vec<u8>,
}

/// Emits an editable, vector-styled reconstructed PDF document from [`SolvedDocumentLayout`],
/// bundled [`OflFallbackCatalog`] fonts, optional [`DocumentTypographyMap`], and [`BlobStore`].
pub fn emit_reconstructed_pdf(
    layout: &SolvedDocumentLayout,
    typography: Option<&DocumentTypographyMap>,
    catalog: &OflFallbackCatalog,
    blob_store: Option<&BlobStore>,
    config: &PdfEmitConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<EmittedPdfArtifact> {
    cancel.check("pdf_emit_start")?;

    let doc = &layout.document;
    let mut pdf = Pdf::new();
    let catalog_id = Ref::new(1);
    let page_tree_id = Ref::new(2);
    let info_id = Ref::new(3);
    let mut next_id = 4i32;

    let typo_lookup: HashMap<(u32, u32), &ResolvedBlockTypography> = typography
        .map(|t| {
            t.blocks
                .iter()
                .map(|b| ((b.page_index.0, b.reading_order), b))
                .collect()
        })
        .unwrap_or_default();
    let body_pt = typography.map(|t| t.body_font_size_pt).unwrap_or(11.0);

    // 1. Determine distinct FallbackFontRoles referenced across typography + inline styled runs.
    let mut used_roles: Vec<FallbackFontRole> = vec![
        FallbackFontRole::SansRegular,
        FallbackFontRole::SansBold,
        FallbackFontRole::SansItalic,
        FallbackFontRole::MonoRegular,
    ];
    if let Some(typo) = typography {
        for r in &typo.stats.fallback_roles_used {
            if !used_roles.contains(r) {
                used_roles.push(*r);
            }
        }
    }
    for solved_page in &layout.pages {
        for placement in solved_page
            .header_blocks
            .iter()
            .chain(solved_page.body_blocks.iter())
            .chain(solved_page.footer_blocks.iter())
        {
            let b_typo = typo_lookup
                .get(&(
                    solved_page.geometry.page_index.0,
                    placement.source_reading_order,
                ))
                .copied()
                .or_else(|| {
                    typo_lookup
                        .get(&(
                            solved_page.geometry.page_index.0,
                            placement.solved_reading_order,
                        ))
                        .copied()
                });
            let col_left_norm =
                solved_page.geometry.margin_left_pt / solved_page.geometry.width_pt.max(1.0);
            let pres =
                resolve_block_ir_presentation(&placement.block, b_typo, col_left_norm, body_pt);
            if !used_roles.contains(&pres.base_role) {
                used_roles.push(pres.base_role);
            }
            for r in &pres.runs {
                if !used_roles.contains(&r.role) {
                    used_roles.push(r.role);
                }
            }
            if let Some(lines) = resolve_block_ir_line_runs(&placement.block, &pres) {
                for lr in &lines {
                    for r in lr {
                        if !used_roles.contains(&r.role) {
                            used_roles.push(r.role);
                        }
                    }
                }
            }
        }
    }

    let mut font_refs: BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)> =
        BTreeMap::new();
    if config.embed_ofl_fonts {
        for (idx, role) in used_roles.iter().enumerate() {
            if let Some(asset) = catalog.get(*role) {
                let f_ref = Ref::new(next_id);
                next_id += 1;
                next_id = embed_sfnt_font_in_pdf(&mut pdf, f_ref, next_id, asset);
                font_refs.insert(*role, (format!("F{}", idx + 1), f_ref, asset));
            }
        }
    }

    // Fallback Type1 Helvetica object if caller disabled `embed_ofl_fonts`.
    let fallback_type1_ref = if font_refs.is_empty() {
        let r = Ref::new(next_id);
        next_id += 1;
        pdf.type1_font(r).base_font(Name(b"Helvetica"));
        Some(r)
    } else {
        None
    };

    // 2. Decode & compress unique PNG figures from BlobStore into `/Image` XObjects.
    let mut img_objects: HashMap<String, PreparedImageXObject> = HashMap::new();
    if config.embed_figures {
        if let Some(store) = blob_store {
            for page in &layout.pages {
                cancel.check("pdf_emit_collect_images")?;
                for blk in page
                    .header_blocks
                    .iter()
                    .chain(page.body_blocks.iter())
                    .chain(page.footer_blocks.iter())
                {
                    if let BlockKind::Figure { blob_ref } = &blk.block.kind {
                        if img_objects.contains_key(blob_ref) {
                            continue;
                        }
                        let digest = blob_ref
                            .strip_prefix("sha256:")
                            .unwrap_or(blob_ref.as_str());
                        if let Ok(png_bytes) = store.get_bytes(digest, limits) {
                            let decoded = decode_image_from_bytes(
                                &png_bytes,
                                &ImageDecodeOptions::default(),
                                limits,
                                cancel,
                            )?;
                            let rgb = flatten_image_to_rgb8(
                                decoded.width,
                                decoded.height,
                                decoded.format,
                                &decoded.data,
                            );
                            let zlib = compress_zlib(&rgb)?;
                            let obj_ref = Ref::new(next_id);
                            next_id += 1;
                            let idx = img_objects.len() + 1;
                            img_objects.insert(
                                blob_ref.clone(),
                                PreparedImageXObject {
                                    resource_name: format!("Im{idx}"),
                                    obj_ref,
                                    width_px: decoded.width,
                                    height_px: decoded.height,
                                    zlib_rgb_bytes: zlib,
                                },
                            );
                        }
                    }
                }
            }
        }
    }

    for prep in img_objects.values() {
        let mut xobj = pdf.image_xobject(prep.obj_ref, &prep.zlib_rgb_bytes);
        xobj.filter(Filter::FlateDecode);
        xobj.width(i32::try_from(prep.width_px).unwrap_or(1));
        xobj.height(i32::try_from(prep.height_px).unwrap_or(1));
        xobj.color_space().device_rgb();
        xobj.bits_per_component(8);
        xobj.finish();
    }

    // 3. Emit page streams and page dictionary entries.
    let mut page_ids = Vec::with_capacity(layout.pages.len().max(1));
    let mut tables_drawn_count = 0u32;
    let mut unicode_atlas = UnicodeType3Atlas::default();

    struct PendingPage<'a> {
        page_id: Ref,
        content_id: Ref,
        img_refs: Vec<(&'a str, Ref)>,
        width_pt: f32,
        height_pt: f32,
    }
    let mut pending_pages: Vec<PendingPage<'_>> = Vec::new();

    if layout.pages.is_empty() {
        let p_id = Ref::new(next_id);
        next_id += 1;
        let c_id = Ref::new(next_id);
        next_id += 1;
        let mut content = Content::new();
        content.save_state();
        content.set_fill_rgb(1.0, 1.0, 1.0);
        content.rect(0.0, 0.0, 595.0, 842.0);
        content.fill_nonzero();
        content.restore_state();
        let blank_bytes = content.finish();
        pdf.stream(c_id, blank_bytes.as_slice()).finish();
        let mut page = pdf.page(p_id);
        page.parent(page_tree_id);
        page.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
        page.contents(c_id);
        page.finish();
        page_ids.push(p_id);
    } else {
        for solved_page in &layout.pages {
            cancel.check("pdf_emit_page")?;
            let page_id = Ref::new(next_id);
            let content_id = Ref::new(next_id + 1);
            next_id += 2;
            page_ids.push(page_id);

            let geom = &solved_page.geometry;
            let mut content = Content::new();
            // Synthesize explicit clean `#FFFFFF` digital page canvas before drawing content.
            content.save_state();
            content.set_fill_rgb(1.0, 1.0, 1.0);
            content.rect(0.0, 0.0, geom.width_pt, geom.height_pt);
            content.fill_nonzero();
            content.restore_state();

            let mut page_img_refs: Vec<(&str, Ref)> = Vec::new();
            let fitted_page = fit_page_placements_within_bounds(
                solved_page,
                &typo_lookup,
                body_pt,
                geom,
                &font_refs,
            );
            let min_draw_y_pt = (geom.height_pt * 0.012).max(1.5);

            // Collect active raster figure/fallback rects + normalized boxes for strict mutual exclusion (`19.1.2`):
            // never emit digital text blocks whose resolved OR original coordinates overlap an active
            // `#FFFFFF` raster fallback patch or cropped scanned diagram (except `RecoveredDirect` or captions).
            let active_raster_boxes: Vec<(BlockRectPt, NormalizedBBox)> = fitted_page
                .header_blocks
                .iter()
                .chain(fitted_page.body_blocks.iter())
                .chain(fitted_page.footer_blocks.iter())
                .filter_map(|p| match &p.block.kind {
                    BlockKind::Figure { blob_ref }
                        if img_objects.contains_key(blob_ref)
                            && (p.block.provenance == Provenance::InferredLayout
                                || p.rect_pt.width_pt * p.rect_pt.height_pt
                                    < geom.width_pt * geom.height_pt * 0.85) =>
                    {
                        Some((p.rect_pt, p.normalized_bbox))
                    }
                    _ => None,
                })
                .collect();

            // Emit running headers, body blocks, and footers.
            for (placement, lh_cap) in fitted_page
                .header_blocks
                .iter()
                .map(|p| (p, None))
                .chain(fitted_page.body_blocks.iter().map(|p| {
                    (
                        p,
                        fitted_page
                            .body_leading_caps
                            .get(&p.solved_reading_order)
                            .copied(),
                    )
                }))
                .chain(fitted_page.footer_blocks.iter().map(|p| (p, None)))
            {
                if !matches!(placement.block.kind, BlockKind::Figure { .. })
                    && placement.block.provenance != Provenance::RecoveredDirect
                {
                    let plain = extract_block_plain_text(&placement.block.kind);
                    let trimmed = plain.trim();
                    if !is_caption_text(trimmed) && !is_figure_caption_text(trimmed) {
                        let r = &placement.rect_pt;
                        let r_area = (r.width_pt.max(1.0)) * (r.height_pt.max(1.0));
                        let cx = r.x_pt + r.width_pt * 0.5;
                        let cy = r.top_pt + r.height_pt * 0.5;

                        let nb = &placement.normalized_bbox;
                        let mut candidates: Vec<(f32, f32, f32, f32)> =
                            vec![(nb.x0, nb.y0, nb.x1, nb.y1)];
                        let mut raw_boxes: Vec<NormalizedBBox> =
                            placement.block.lines.iter().map(|l| l.bbox).collect();
                        if raw_boxes.is_empty() {
                            match &placement.block.kind {
                                BlockKind::Paragraph { spans }
                                | BlockKind::Heading { spans, .. }
                                | BlockKind::ListItem { spans, .. }
                                | BlockKind::HeaderFooter { spans, .. } => {
                                    raw_boxes.extend(spans.iter().map(|s| s.bbox));
                                }
                                _ => {}
                            }
                        }
                        if let Some((x0, y0, x1, y1)) =
                            raw_boxes.into_iter().fold(None, |acc, b| match acc {
                                None => Some((b.x0, b.y0, b.x1, b.y1)),
                                Some((ax0, ay0, ax1, ay1)) => Some((
                                    ax0.min(b.x0),
                                    ay0.min(b.y0),
                                    ax1.max(b.x1),
                                    ay1.max(b.y1),
                                )),
                            })
                        {
                            if x1 > x0 && y1 > y0 {
                                candidates.push((x0, y0, x1, y1));
                            }
                        }

                        let masked_by_raster = active_raster_boxes.iter().any(|(fig_r, fig_n)| {
                            let center_in_rect = cx >= fig_r.x_pt - 1.5
                                && cx <= fig_r.right_pt() + 1.5
                                && cy >= fig_r.top_pt - 1.5
                                && cy <= fig_r.bottom_pt() + 1.5;
                            let inter_rect = r.intersection_area(fig_r) / r_area;
                            let norm_overlap = candidates.iter().any(|&(bx0, by0, bx1, by1)| {
                                let b_area = ((bx1 - bx0) * (by1 - by0)).max(1e-6);
                                let bcx = (bx0 + bx1) * 0.5;
                                let bcy = (by0 + by1) * 0.5;
                                let ix0 = bx0.max(fig_n.x0);
                                let iy0 = by0.max(fig_n.y0);
                                let ix1 = bx1.min(fig_n.x1);
                                let iy1 = by1.min(fig_n.y1);
                                let inter_norm = if ix1 > ix0 && iy1 > iy0 {
                                    ((ix1 - ix0) * (iy1 - iy0)) / b_area
                                } else {
                                    0.0
                                };
                                let center_in_norm = bcx >= fig_n.x0 - 0.002
                                    && bcx <= fig_n.x1 + 0.002
                                    && bcy >= fig_n.y0 - 0.002
                                    && bcy <= fig_n.y1 + 0.002;
                                center_in_norm || inter_norm >= 0.25
                            });

                            center_in_rect || inter_rect >= 0.25 || norm_overlap
                        });
                        if masked_by_raster {
                            continue;
                        }
                    }
                }
                let b_typo = typo_lookup
                    .get(&(geom.page_index.0, placement.source_reading_order))
                    .copied()
                    .or_else(|| {
                        typo_lookup
                            .get(&(geom.page_index.0, placement.solved_reading_order))
                            .copied()
                    });

                let drew_table = draw_placement_to_pdf_stream(
                    &mut content,
                    placement,
                    b_typo,
                    body_pt,
                    lh_cap,
                    min_draw_y_pt,
                    geom,
                    &font_refs,
                    &mut unicode_atlas,
                    &img_objects,
                    &mut page_img_refs,
                    config,
                );
                if drew_table {
                    tables_drawn_count = tables_drawn_count.saturating_add(1);
                }
            }

            let stream_bytes = content.finish();
            pdf.stream(content_id, stream_bytes.as_slice()).finish();
            pending_pages.push(PendingPage {
                page_id,
                content_id,
                img_refs: page_img_refs,
                width_pt: geom.width_pt,
                height_pt: geom.height_pt,
            });
        }

        let u_fonts = unicode_atlas.write_into_pdf_writer(&mut pdf, &mut || {
            let r = Ref::new(next_id);
            next_id += 1;
            r
        });

        for pending in pending_pages {
            let mut page_writer = pdf.page(pending.page_id);
            page_writer.parent(page_tree_id);
            page_writer.media_box(Rect::new(0.0, 0.0, pending.width_pt, pending.height_pt));
            page_writer.contents(pending.content_id);
            let mut resources = page_writer.resources();
            {
                let mut f_dict = resources.fonts();
                for (res_name, f_ref, _) in font_refs.values() {
                    f_dict.pair(Name(res_name.as_bytes()), *f_ref);
                }
                if let Some(t1_ref) = fallback_type1_ref {
                    f_dict.pair(Name(b"F0"), t1_ref);
                }
                for (u_name, u_ref) in &u_fonts {
                    f_dict.pair(Name(u_name.as_bytes()), *u_ref);
                }
                f_dict.finish();
            }
            if !pending.img_refs.is_empty() {
                let mut x_dict = resources.x_objects();
                for (r_name, x_ref) in pending.img_refs {
                    x_dict.pair(Name(r_name.as_bytes()), x_ref);
                }
                x_dict.finish();
            }
            resources.finish();
            page_writer.finish();
        }
    }

    // 4. Optional hierarchical `/Outlines` bookmark tree linked to reconstructed headings.
    let outline_entries = if config.emit_outlines {
        extract_document_outline(doc)
    } else {
        Vec::new()
    };

    if outline_entries.is_empty() {
        pdf.catalog(catalog_id).pages(page_tree_id);
    } else {
        let outlines_id = Ref::new(next_id);
        next_id += 1;
        pdf.catalog(catalog_id)
            .pages(page_tree_id)
            .outlines(outlines_id);

        let item_ids: Vec<Ref> = (0..outline_entries.len())
            .map(|_| {
                let r = Ref::new(next_id);
                next_id += 1;
                r
            })
            .collect();

        pdf.outline(outlines_id)
            .first(item_ids[0])
            .last(item_ids[item_ids.len() - 1])
            .count(i32::try_from(item_ids.len()).unwrap_or(0));

        for (i, entry) in outline_entries.iter().enumerate() {
            let p_idx = usize::try_from(entry.page_index.0)
                .ok()
                .filter(|&idx| idx < page_ids.len())
                .unwrap_or(0);
            let target_page_id = page_ids[p_idx];
            let page_h = layout
                .pages
                .get(p_idx)
                .map(|p| p.geometry.height_pt)
                .unwrap_or(842.0);
            let mut item = pdf.outline_item(item_ids[i]);
            item.title(TextStr(&entry.title));
            item.parent(outlines_id);
            if i > 0 {
                item.prev(item_ids[i - 1]);
            }
            if i + 1 < item_ids.len() {
                item.next(item_ids[i + 1]);
            }
            item.dest().page(target_page_id).xyz(0.0, page_h, None);
        }
    }

    // 5. `/Info` dictionary & `/Pages` tree.
    if config.preserve_document_metadata {
        let title = doc.metadata.title.as_deref().unwrap_or(&doc.doc_id.0);
        let author = doc
            .metadata
            .author
            .as_deref()
            .unwrap_or("Local Document Intelligence");
        pdf.document_info(info_id)
            .title(TextStr(title))
            .author(TextStr(author))
            .producer(TextStr("DocIntel Local Reconstructor"));
    }

    let page_count = u32::try_from(page_ids.len()).unwrap_or(0);
    pdf.pages(page_tree_id)
        .kids(page_ids)
        .count(i32::try_from(page_count).unwrap_or(0));

    let pdf_bytes = pdf.finish();
    validate_pdf_bytes(&pdf_bytes, limits)?;

    Ok(EmittedPdfArtifact {
        pdf_bytes,
        page_count,
        embedded_fonts_count: u32::try_from(font_refs.len()).unwrap_or(0),
        embedded_images_count: u32::try_from(img_objects.len()).unwrap_or(0),
        outlines_count: u32::try_from(outline_entries.len()).unwrap_or(0),
        tables_drawn_count,
    })
}

#[allow(clippy::too_many_arguments)]
fn draw_placement_to_pdf_stream<'a>(
    content: &mut Content,
    placement: &SolvedBlockPlacement,
    typo: Option<&ResolvedBlockTypography>,
    body_pt: f32,
    leading_override_pt: Option<f32>,
    min_draw_y_pt: f32,
    geom: &PageGeometryPt,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
    unicode_atlas: &mut UnicodeType3Atlas,
    img_objects: &'a HashMap<String, PreparedImageXObject>,
    page_img_refs: &mut Vec<(&'a str, Ref)>,
    config: &PdfEmitConfig,
) -> bool {
    let rect = &placement.rect_pt;
    let [llx, lly, _urx, ury] = rect.to_pdf_bottom_up(geom.height_pt);
    let col_left_norm = geom.margin_left_pt / geom.width_pt.max(1.0);
    let pres = resolve_block_ir_presentation(&placement.block, typo, col_left_norm, body_pt);
    let source_line_runs = resolve_block_ir_line_runs(&placement.block, &pres);
    let fit_spec = TextFitSpec {
        source_lines: source_line_runs.as_deref(),
        tz_hint_pct: typo
            .map(|t| t.horizontal_scale_pct.clamp(90.0, 100.0))
            .unwrap_or(100.0),
        tc_hint_pt: typo.map(|t| t.character_spacing_pt.min(0.0)).unwrap_or(0.0),
        preferred_line_height_pt: leading_override_pt
            .or_else(|| typo.map(|t| t.recommended_line_height_pt)),
        min_draw_y_pt,
    };

    match &placement.block.kind {
        BlockKind::Figure { blob_ref } => {
            if let Some((_key, prep)) = img_objects.get_key_value(blob_ref) {
                if !page_img_refs
                    .iter()
                    .any(|(n, _)| *n == prep.resource_name.as_str())
                {
                    page_img_refs.push((prep.resource_name.as_str(), prep.obj_ref));
                }
                let raw_rect =
                    fit_figure_rect_bottom_up(rect, geom.height_pt, prep.width_px, prep.height_px);
                let [draw_x, draw_y, draw_w, draw_h] = clamp_figure_rect_to_margins(raw_rect, geom);
                content.save_state();
                content.transform([draw_w, 0.0, 0.0, draw_h, draw_x, draw_y]);
                content.x_object(Name(prep.resource_name.as_bytes()));
                content.restore_state();
            }
            false
        }
        BlockKind::Table { rows, cols, cells } => {
            let r_cnt_usize = usize::try_from((*rows).max(1)).unwrap_or(1);
            let c_cnt_usize = usize::try_from((*cols).max(1)).unwrap_or(1);
            let r_cnt = r_cnt_usize as f32;
            let c_cnt = c_cnt_usize as f32;
            let total_w = rect.width_pt.max(60.0);
            let total_h = rect.height_pt.max(24.0);
            let col_w = total_w / c_cnt;
            let row_h = total_h / r_cnt;

            // Map every logical cell slot `(r, c)` to its owning anchor `(anchor_r, anchor_c)` so
            // grid stroke segments skip interior borders of merged `col_span` / `row_span` cells.
            let mut owner_grid: Vec<Vec<Option<(u32, u32)>>> =
                vec![vec![None; c_cnt_usize]; r_cnt_usize];
            for cell in cells {
                let r_end = (cell.row + cell.row_span.max(1)).min(*rows);
                let c_end = (cell.col + cell.col_span.max(1)).min(*cols);
                for r in cell.row..r_end {
                    for c in cell.col..c_end {
                        if let (Ok(ri), Ok(ci)) = (usize::try_from(r), usize::try_from(c)) {
                            if ri < r_cnt_usize && ci < c_cnt_usize {
                                owner_grid[ri][ci] = Some((cell.row, cell.col));
                            }
                        }
                    }
                }
            }

            if config.draw_table_rules {
                // Header row light slate fill (`#F1F5F9`).
                if *rows >= 2 {
                    content.save_state();
                    content.set_fill_rgb(0.945, 0.96, 0.98);
                    content.rect(llx, ury - row_h, total_w, row_h);
                    content.fill_nonzero();
                    content.restore_state();
                }

                // Merge-aware vector border strokes.
                content.save_state();
                content.set_stroke_rgb(0.58, 0.64, 0.72);
                content.set_line_width(0.6);
                content.rect(llx, lly, total_w, total_h);
                for r in 1..r_cnt_usize {
                    let y = ury - (r as f32) * row_h;
                    for c in 0..c_cnt_usize {
                        let same_owner =
                            owner_grid[r][c].is_some() && owner_grid[r][c] == owner_grid[r - 1][c];
                        if !same_owner {
                            let x0 = llx + (c as f32) * col_w;
                            content.move_to(x0, y);
                            content.line_to(x0 + col_w, y);
                        }
                    }
                }
                for c in 1..c_cnt_usize {
                    let x = llx + (c as f32) * col_w;
                    for (r, row_owners) in owner_grid.iter().enumerate() {
                        let same_owner =
                            row_owners[c].is_some() && row_owners[c] == row_owners[c - 1];
                        if !same_owner {
                            let y_top = ury - (r as f32) * row_h;
                            content.move_to(x, y_top - row_h);
                            content.line_to(x, y_top);
                        }
                    }
                }
                content.stroke();
                content.restore_state();
            }

            let cell_base_role = if pres.base_role.is_bold() {
                pres.base_role.with_style(false, pres.base_role.is_italic())
            } else {
                pres.base_role
            };
            let cell_font_sz = pres.font_size_pt.clamp(7.0, 10.5);
            for cell in cells {
                let text: String = cell
                    .spans
                    .iter()
                    .map(|s| s.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                if text.is_empty() {
                    continue;
                }
                let is_header_row = cell.row == 0 && *rows >= 2;
                let cell_role = if is_header_row {
                    cell_base_role.with_style(true, false)
                } else {
                    cell_base_role
                };
                let cell_color = if is_header_row {
                    [0.05, 0.08, 0.14]
                } else {
                    [0.10, 0.12, 0.16]
                };
                let cell_runs = [InlineTextRun {
                    text,
                    role: cell_role,
                    is_bold: cell_role.is_bold(),
                    is_italic: cell_role.is_italic(),
                    is_monospace: false,
                    is_underline: false,
                    color_rgb: cell_color,
                }];
                let cell_x = llx + (cell.col as f32) * col_w + 3.0;
                let cell_top = (ury - (cell.row as f32) * row_h - 2.0).max(lly + 4.0);
                let cell_max_w = (col_w * (cell.col_span.max(1) as f32) - 6.0).max(16.0);
                let cell_max_h = (row_h * (cell.row_span.max(1) as f32) - 3.0).max(8.0);
                draw_styled_text_lines(
                    content,
                    &cell_runs,
                    cell_x,
                    cell_top,
                    cell_max_w,
                    cell_max_h,
                    cell_font_sz,
                    cell_role,
                    TextAlignment::Left,
                    TextFitSpec::default(),
                    font_refs,
                    unicode_atlas,
                );
            }
            true
        }
        BlockKind::ListItem { ordered, .. } => {
            let (resolved_marker, clean_runs, clean_src_lines) = prepare_list_item_runs_and_lines(
                *ordered,
                &pres.runs,
                source_line_runs.as_deref(),
                pres.list_marker.as_deref(),
            );
            if !clean_runs.is_empty() {
                let (hang_pt, text_x, body_max_w) =
                    safe_list_box_bounds(rect, geom, pres.font_size_pt);
                let avail_h = (rect.height_pt + 2.0)
                    .min((ury - min_draw_y_pt).max(8.0))
                    .max(pres.font_size_pt * 1.4);
                let item_fit = TextFitSpec {
                    source_lines: clean_src_lines.as_deref(),
                    ..fit_spec
                };
                let eff_pt = draw_styled_text_lines(
                    content,
                    &clean_runs,
                    text_x,
                    ury,
                    body_max_w,
                    avail_h,
                    pres.font_size_pt,
                    pres.base_role,
                    TextAlignment::Left,
                    item_fit,
                    font_refs,
                    unicode_atlas,
                );
                if let Some(marker) = &resolved_marker {
                    let marker_role = pres.base_role.with_style(true, false);
                    let marker_run = [InlineTextRun {
                        text: marker.clone(),
                        role: marker_role,
                        is_bold: true,
                        is_italic: false,
                        is_monospace: false,
                        is_underline: false,
                        color_rgb: [0.08, 0.10, 0.14],
                    }];
                    draw_styled_text_lines(
                        content,
                        &marker_run,
                        llx,
                        ury,
                        hang_pt,
                        avail_h,
                        eff_pt,
                        marker_role,
                        TextAlignment::Left,
                        TextFitSpec {
                            min_draw_y_pt,
                            ..TextFitSpec::default()
                        },
                        font_refs,
                        unicode_atlas,
                    );
                }
            }
            false
        }
        BlockKind::HeaderFooter { is_header, .. } => {
            if !pres.runs.is_empty() {
                // Subtle hairline rule separating running header/footer cleanly from body flow.
                let rule_y = if *is_header { lly - 2.0 } else { ury + 2.0 };
                if rule_y > 6.0 && rule_y < geom.height_pt - 6.0 {
                    content.save_state();
                    content.set_stroke_rgb(0.82, 0.85, 0.90);
                    content.set_line_width(0.45);
                    content.move_to(geom.margin_left_pt, rule_y);
                    content.line_to(geom.width_pt - geom.margin_right_pt, rule_y);
                    content.stroke();
                    content.restore_state();
                }
                let align = infer_block_alignment(placement, geom);
                let hf_max_w = safe_text_box_width(rect, geom, false);
                draw_styled_text_lines(
                    content,
                    &pres.runs,
                    llx,
                    ury,
                    hf_max_w,
                    (rect.height_pt + 2.0)
                        .min((ury - min_draw_y_pt).max(8.0))
                        .max(12.0),
                    pres.font_size_pt,
                    pres.base_role,
                    align,
                    fit_spec,
                    font_refs,
                    unicode_atlas,
                );
            }
            false
        }
        _ => {
            if !pres.runs.is_empty() {
                let align = infer_block_alignment(placement, geom);
                let safe_w = safe_text_box_width(rect, geom, true);
                let avail_h = (rect.height_pt + 2.0)
                    .min((ury - min_draw_y_pt).max(8.0))
                    .max(8.0);
                draw_styled_text_lines(
                    content,
                    &pres.runs,
                    llx,
                    ury,
                    safe_w,
                    avail_h,
                    pres.font_size_pt,
                    pres.base_role,
                    align,
                    fit_spec,
                    font_refs,
                    unicode_atlas,
                );
            }
            false
        }
    }
}

/// Converts a top-left layout rectangle into aspect-preserved bottom-left PDF coordinates
/// (`[draw_x, draw_y, draw_w, draw_h]`) exclusively inside the PDF emitter (`15.1.2`).
#[must_use]
pub(crate) fn fit_figure_rect_bottom_up(
    rect: &crate::page_layout::BlockRectPt,
    page_height_pt: f32,
    width_px: u32,
    height_px: u32,
) -> [f32; 4] {
    let [llx, lly, _urx, _ury] = rect.to_pdf_bottom_up(page_height_pt);
    let box_w = rect.width_pt.max(8.0);
    let box_h = rect.height_pt.max(8.0);
    let img_aspect = (width_px.max(1) as f32) / (height_px.max(1) as f32);
    let box_aspect = box_w / box_h;
    let (draw_w, draw_h) = if img_aspect > box_aspect {
        (box_w, (box_w / img_aspect).clamp(8.0, box_h))
    } else {
        ((box_h * img_aspect).clamp(8.0, box_w), box_h)
    };
    let draw_x = llx + (box_w - draw_w) * 0.5;
    let draw_y = (lly + (box_h - draw_h) * 0.5).clamp(0.0, (page_height_pt - draw_h).max(0.0));
    [draw_x, draw_y, draw_w, draw_h]
}

/// Clamps an aspect-fitted bottom-up PDF figure rectangle `[draw_x, draw_y, draw_w, draw_h]`
/// strictly inside the page's content margins while preserving aspect ratio (`21.2.2`).
#[must_use]
pub(crate) fn clamp_figure_rect_to_margins(
    raw: [f32; 4],
    geom: &crate::page_layout::PageGeometryPt,
) -> [f32; 4] {
    let min_x = geom.margin_left_pt.max(0.0);
    let max_x = (geom.width_pt - geom.margin_right_pt).max(min_x + 8.0);
    let min_y = geom.margin_bottom_pt.max(0.0);
    let max_y = (geom.height_pt - geom.margin_top_pt).max(min_y + 8.0);
    let avail_w = (max_x - min_x).max(8.0);
    let avail_h = (max_y - min_y).max(8.0);

    let [mut x, mut y, mut w, mut h] = raw;
    w = w.max(8.0);
    h = h.max(8.0);
    if w > avail_w || h > avail_h {
        let scale = (avail_w / w).min(avail_h / h).min(1.0);
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        w = (w * scale).max(8.0).min(avail_w);
        h = (h * scale).max(8.0).min(avail_h);
        x = cx - w * 0.5;
        y = cy - h * 0.5;
    }

    let clamped_x = x.clamp(min_x, (max_x - w).max(min_x));
    let clamped_y = y.clamp(min_y, (max_y - h).max(min_y));
    [clamped_x, clamped_y, w, h]
}

#[derive(Clone, Copy)]
struct TextFitSpec<'a> {
    source_lines: Option<&'a [Vec<InlineTextRun>]>,
    tz_hint_pct: f32,
    tc_hint_pt: f32,
    preferred_line_height_pt: Option<f32>,
    min_draw_y_pt: f32,
}

impl Default for TextFitSpec<'_> {
    fn default() -> Self {
        Self {
            source_lines: None,
            tz_hint_pct: 100.0,
            tc_hint_pt: 0.0,
            preferred_line_height_pt: None,
            min_draw_y_pt: 1.5,
        }
    }
}

#[derive(Clone)]
struct StyledWord {
    text: String,
    role: FallbackFontRole,
    color_rgb: [f32; 3],
    is_underline: bool,
    space_before: bool,
}

type StyledSegment = (String, FallbackFontRole, [f32; 3], bool);
type StyledWrappedLine = (Vec<StyledSegment>, f32, f32);

struct FittedTextLines {
    wrapped: Vec<StyledWrappedLine>,
    eff_font_size_pt: f32,
    leading: f32,
}

struct FittedPagePlacements {
    header_blocks: Vec<SolvedBlockPlacement>,
    body_blocks: Vec<SolvedBlockPlacement>,
    footer_blocks: Vec<SolvedBlockPlacement>,
    body_leading_caps: HashMap<u32, f32>,
}

fn safe_text_box_width(
    rect: &crate::page_layout::BlockRectPt,
    geom: &PageGeometryPt,
    is_body: bool,
) -> f32 {
    let min_right_pad = if is_body {
        geom.margin_right_pt
            .min((geom.width_pt * 0.04).max(8.0))
            .max(6.0)
    } else {
        6.0
    };
    let page_right_limit = (geom.width_pt - min_right_pad).max(rect.x_pt + 20.0);
    rect.width_pt
        .min((page_right_limit - rect.x_pt).max(20.0))
        .max(20.0)
}

fn strip_leading_bullet_glyphs_from_runs(runs: &mut Vec<InlineTextRun>, strip_dash_bullets: bool) {
    const UNICODE_BULLETS: &[char] = &[
        '•', '◦', '▪', '▫', '‣', '⁃', '●', '·', '►', '➤', '➢', '○', '◉',
    ];
    while !runs.is_empty() {
        let mut stripped_any = false;
        if let Some(first) = runs.first_mut() {
            let trimmed_start = first.text.trim_start();
            let mut rest = trimmed_start;
            while let Some(ch) = rest.chars().next() {
                if UNICODE_BULLETS.contains(&ch) {
                    rest = rest[ch.len_utf8()..].trim_start();
                    stripped_any = true;
                } else if strip_dash_bullets && matches!(ch, '-' | '*' | '–' | '—') {
                    let after = &rest[ch.len_utf8()..];
                    if after.is_empty()
                        || after.starts_with(char::is_whitespace)
                        || after
                            .chars()
                            .next()
                            .is_some_and(|n| UNICODE_BULLETS.contains(&n))
                    {
                        rest = after.trim_start();
                        stripped_any = true;
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if rest.is_empty() {
                runs.remove(0);
                stripped_any = true;
            } else if rest.len() != first.text.len() {
                first.text = rest.to_string();
            }
        }
        if !stripped_any {
            break;
        }
    }
}

fn prepare_list_item_runs_and_lines(
    ordered: bool,
    runs: &[InlineTextRun],
    source_lines: Option<&[Vec<InlineTextRun>]>,
    list_marker: Option<&str>,
) -> (
    Option<String>,
    Vec<InlineTextRun>,
    Option<Vec<Vec<InlineTextRun>>>,
) {
    let mut clean_runs = runs.to_vec();
    strip_leading_bullet_glyphs_from_runs(&mut clean_runs, !ordered);

    let clean_src = source_lines.map(|lines| {
        let mut out_lines = Vec::with_capacity(lines.len());
        for (idx, line) in lines.iter().enumerate() {
            let mut l_runs = line.clone();
            if idx == 0 {
                strip_leading_bullet_glyphs_from_runs(&mut l_runs, !ordered);
            }
            if !l_runs.is_empty() {
                out_lines.push(l_runs);
            }
        }
        out_lines
    });

    let resolved_marker = if ordered {
        Some(list_marker.unwrap_or("1.").to_string())
    } else {
        Some("•".to_string())
    };
    (resolved_marker, clean_runs, clean_src)
}

fn safe_list_box_bounds(
    rect: &crate::page_layout::BlockRectPt,
    geom: &PageGeometryPt,
    font_size_pt: f32,
) -> (f32, f32, f32) {
    let hang_pt = (font_size_pt * 1.25)
        .clamp(10.0, 32.0)
        .min((rect.width_pt * 0.25).max(8.0));
    let safe_w = safe_text_box_width(rect, geom, true);
    let body_max_w = (safe_w - hang_pt).max(20.0);
    (hang_pt, rect.x_pt + hang_pt, body_max_w)
}

#[allow(clippy::too_many_arguments)]
fn compute_fitted_text_lines(
    runs: &[InlineTextRun],
    max_width_pt: f32,
    avail_h_pt: f32,
    font_size_pt: f32,
    base_role: FallbackFontRole,
    fit: TextFitSpec<'_>,
    allow_font_shrink: bool,
    min_leading_ratio: f32,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
) -> FittedTextLines {
    let lookup_asset = |role: FallbackFontRole| -> Option<&FallbackFontAsset> {
        font_refs
            .get(&role)
            .or_else(|| font_refs.get(&base_role))
            .or_else(|| font_refs.get(&FallbackFontRole::SansRegular))
            .or_else(|| font_refs.values().next())
            .map(|s| s.2)
    };

    let tokenize_runs = |in_runs: &[InlineTextRun]| -> Vec<StyledWord> {
        let mut out_words: Vec<StyledWord> = Vec::new();
        let mut prev_ended_with_ws = false;
        for (r_idx, run) in in_runs.iter().enumerate() {
            let asset_opt = lookup_asset(run.role);
            let norm = normalize_for_embedded_font(&run.text, asset_opt);
            let starts_ws = norm.starts_with(char::is_whitespace);
            let ends_ws = norm.ends_with(char::is_whitespace);
            for (w_idx, w) in norm.split_whitespace().enumerate() {
                let need_space = if out_words.is_empty() {
                    false
                } else if w_idx > 0 {
                    true
                } else {
                    r_idx > 0 && (starts_ws || prev_ended_with_ws)
                };
                out_words.push(StyledWord {
                    text: w.to_string(),
                    role: run.role,
                    color_rgb: run.color_rgb,
                    is_underline: run.is_underline,
                    space_before: need_space,
                });
            }
            prev_ended_with_ws = ends_ws;
        }
        out_words
    };

    let words = tokenize_runs(runs);
    if words.is_empty() {
        let pt = font_size_pt.max(4.0);
        return FittedTextLines {
            wrapped: Vec::new(),
            eff_font_size_pt: pt,
            leading: pt * 1.20,
        };
    }

    let limit_w = max_width_pt.max(8.0);
    let compute_line_tz = |raw_w: f32| -> f32 {
        if raw_w > limit_w {
            ((limit_w / raw_w.max(1.0)) * 100.0).clamp(90.0, 100.0)
        } else if (fit.tz_hint_pct - 100.0).abs() > 0.25 {
            let candidate = fit.tz_hint_pct.clamp(90.0, 100.0);
            if raw_w * (candidate / 100.0) <= limit_w {
                candidate
            } else {
                100.0
            }
        } else {
            100.0
        }
    };

    let wrap_styled = |pt: f32| -> Vec<StyledWrappedLine> {
        let mut lines: Vec<StyledWrappedLine> = Vec::new();
        let mut cur_segs: Vec<StyledSegment> = Vec::new();
        let mut cur_w = 0.0f32;

        for w in &words {
            let asset_opt = lookup_asset(w.role);
            let piece = if cur_segs.is_empty() || !w.space_before {
                w.text.clone()
            } else {
                format!(" {}", w.text)
            };
            let piece_w = measure_rendered_line_pt(&piece, pt, asset_opt);
            // Allow 90%-100% Tz horizontal scaling before wrapping so tight lines stay unbroken.
            if !cur_segs.is_empty() && (cur_w + piece_w) * 0.90 > limit_w {
                lines.push((cur_segs, cur_w, compute_line_tz(cur_w)));
                let fresh_w = measure_rendered_line_pt(&w.text, pt, asset_opt);
                cur_segs = vec![(w.text.clone(), w.role, w.color_rgb, w.is_underline)];
                cur_w = fresh_w;
            } else {
                if let Some(last) = cur_segs.last_mut() {
                    if last.1 == w.role && last.2 == w.color_rgb && last.3 == w.is_underline {
                        last.0.push_str(&piece);
                    } else {
                        cur_segs.push((piece, w.role, w.color_rgb, w.is_underline));
                    }
                } else {
                    cur_segs.push((piece, w.role, w.color_rgb, w.is_underline));
                }
                cur_w += piece_w;
            }
        }
        if !cur_segs.is_empty() {
            lines.push((cur_segs, cur_w, compute_line_tz(cur_w)));
        }
        lines
    };

    let build_source_lines =
        |pt: f32, src_runs: &[Vec<InlineTextRun>]| -> Option<Vec<StyledWrappedLine>> {
            let mut lines = Vec::with_capacity(src_runs.len());
            for line_r in src_runs {
                let lw = tokenize_runs(line_r);
                if lw.is_empty() {
                    continue;
                }
                let mut segs: Vec<StyledSegment> = Vec::new();
                let mut total_w = 0.0f32;
                for w in lw {
                    let asset_opt = lookup_asset(w.role);
                    let piece = if segs.is_empty() || !w.space_before {
                        w.text
                    } else {
                        format!(" {}", w.text)
                    };
                    total_w += measure_rendered_line_pt(&piece, pt, asset_opt);
                    if let Some(last) = segs.last_mut() {
                        if last.1 == w.role && last.2 == w.color_rgb && last.3 == w.is_underline {
                            last.0.push_str(&piece);
                        } else {
                            segs.push((piece, w.role, w.color_rgb, w.is_underline));
                        }
                    } else {
                        segs.push((piece, w.role, w.color_rgb, w.is_underline));
                    }
                }
                if !segs.is_empty() {
                    lines.push((segs, total_w, compute_line_tz(total_w)));
                }
            }
            if lines.is_empty() {
                None
            } else {
                Some(lines)
            }
        };

    let base_asset = lookup_asset(base_role);
    let compute_leading = |pt: f32| -> f32 {
        let base_lh = base_asset
            .map(|a| a.metrics.measure_line_height_pt(pt))
            .unwrap_or(pt * 1.25)
            .max(pt * min_leading_ratio);
        if let Some(pref_lh) = fit.preferred_line_height_pt {
            let scale = (pt / font_size_pt.max(1.0)).clamp(0.4, 1.0);
            (pref_lh * scale).clamp(pt * min_leading_ratio, base_lh * 1.45)
        } else {
            base_lh
        }
    };

    let mut eff_font_size_pt = font_size_pt.max(4.0);
    let mut wrapped: Vec<StyledWrappedLine> = Vec::new();
    let mut leading = compute_leading(eff_font_size_pt);
    let mut matched_source_lines = false;

    // 1. Preserve original TextLine breaks cleanly via 90%..100% Tz before reflowing.
    if let Some(src_runs) = fit.source_lines {
        if let Some(src_lines) = build_source_lines(eff_font_size_pt, src_runs) {
            let max_w = src_lines.iter().map(|(_, w, _)| *w).fold(0.0f32, f32::max);
            let single_scale =
                if allow_font_shrink && src_lines.len() == 1 && max_w * 0.90 > limit_w {
                    (limit_w / (max_w * 0.90).max(1.0)).clamp(0.75, 1.0)
                } else {
                    1.0
                };
            let cand_pt = (eff_font_size_pt * single_scale).max(4.0);
            if let Some(cand_lines) = build_source_lines(cand_pt, src_runs) {
                let cand_max_w = cand_lines.iter().map(|(_, w, _)| *w).fold(0.0f32, f32::max);
                let cand_lh = compute_leading(cand_pt);
                let need_h = (cand_lines.len() as f32) * cand_lh;
                if cand_max_w * 0.90 <= limit_w {
                    if need_h <= avail_h_pt + 0.5 {
                        eff_font_size_pt = cand_pt;
                        wrapped = cand_lines;
                        leading = cand_lh;
                        matched_source_lines = true;
                    } else if avail_h_pt / (cand_lines.len().max(1) as f32)
                        >= cand_pt * min_leading_ratio
                    {
                        eff_font_size_pt = cand_pt;
                        wrapped = cand_lines;
                        leading = avail_h_pt / (wrapped.len().max(1) as f32);
                        matched_source_lines = true;
                    }
                }
            }
        }
    }

    // 2. Fallback: width-aware wrapping (90%..100% Tz + optional font/pitch fit) with zero clipping.
    if !matched_source_lines {
        wrapped = wrap_styled(eff_font_size_pt);
        leading = compute_leading(eff_font_size_pt);
        while eff_font_size_pt > 4.0 {
            let max_line_w = wrapped.iter().map(|(_, w, _)| *w).fold(0.0f32, f32::max);
            let fits_w = max_line_w * 0.90 <= limit_w;
            let fits_h = (wrapped.len() as f32) * leading <= avail_h_pt + 0.5;
            if fits_w && fits_h {
                break;
            }
            if fits_w
                && avail_h_pt / (wrapped.len().max(1) as f32)
                    >= eff_font_size_pt * min_leading_ratio
            {
                leading = avail_h_pt / (wrapped.len().max(1) as f32);
                break;
            }
            if !allow_font_shrink {
                break;
            }
            eff_font_size_pt = (eff_font_size_pt * 0.94).max(4.0);
            if eff_font_size_pt <= 4.05 {
                wrapped = wrap_styled(4.0);
                leading = compute_leading(4.0);
                break;
            }
            wrapped = wrap_styled(eff_font_size_pt);
            leading = compute_leading(eff_font_size_pt);
        }
    }

    FittedTextLines {
        wrapped,
        eff_font_size_pt,
        leading,
    }
}

fn fit_page_placements_within_bounds(
    solved_page: &SolvedPageLayout,
    typo_lookup: &HashMap<(u32, u32), &ResolvedBlockTypography>,
    body_pt: f32,
    geom: &PageGeometryPt,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
) -> FittedPagePlacements {
    let header_blocks = solved_page.header_blocks.clone();
    let mut body_blocks = solved_page.body_blocks.clone();
    let mut footer_blocks = solved_page.footer_blocks.clone();
    let mut body_leading_caps: HashMap<u32, f32> = HashMap::new();

    let max_page_bottom_pt = geom.height_pt * 0.98;
    let col_left_norm = geom.margin_left_pt / geom.width_pt.max(1.0);
    let lookup_typo = |p: &SolvedBlockPlacement| {
        typo_lookup
            .get(&(geom.page_index.0, p.source_reading_order))
            .copied()
            .or_else(|| {
                typo_lookup
                    .get(&(geom.page_index.0, p.solved_reading_order))
                    .copied()
            })
    };

    // 1. Anchor every Footer strictly within `y1 <= 0.98` without clipping lines.
    for f in &mut footer_blocks {
        let bt = lookup_typo(f);
        let pres = resolve_block_ir_presentation(&f.block, bt, col_left_norm, body_pt);
        let src_runs = resolve_block_ir_line_runs(&f.block, &pres);
        let max_w = safe_text_box_width(&f.rect_pt, geom, false);
        let fit = compute_fitted_text_lines(
            &pres.runs,
            max_w,
            (max_page_bottom_pt * 0.16).max(24.0),
            pres.font_size_pt,
            pres.base_role,
            TextFitSpec {
                source_lines: src_runs.as_deref(),
                tz_hint_pct: bt.map(|t| t.horizontal_scale_pct).unwrap_or(100.0),
                tc_hint_pt: bt.map(|t| t.character_spacing_pt.min(0.0)).unwrap_or(0.0),
                preferred_line_height_pt: bt.map(|t| t.recommended_line_height_pt),
                min_draw_y_pt: (geom.height_pt * 0.012).max(1.5),
            },
            true,
            0.98,
            font_refs,
        );
        let req_h = ((fit.wrapped.len().max(1) as f32) * fit.leading + 1.5)
            .max(fit.eff_font_size_pt * 1.15);
        // Preserve original bottom Y-coordinate (clamped cleanly at `y1 <= 0.98`) rather than shifting downward.
        let orig_bottom_pt = f.rect_pt.bottom_pt().min(max_page_bottom_pt);
        if f.rect_pt.bottom_pt() > max_page_bottom_pt
            || req_h > f.rect_pt.height_pt + 0.5
            || f.rect_pt.top_pt + req_h > max_page_bottom_pt
        {
            let new_top = (orig_bottom_pt - req_h).max(geom.height_pt * 0.78);
            f.rect_pt.top_pt = new_top;
            f.rect_pt.height_pt = (orig_bottom_pt - new_top).max(8.0);
        }
    }

    if body_blocks.is_empty() {
        return FittedPagePlacements {
            header_blocks,
            body_blocks,
            footer_blocks,
            body_leading_caps,
        };
    }

    let body_ceiling_pt = footer_blocks
        .iter()
        .map(|f| f.rect_pt.top_pt - 4.0)
        .fold(max_page_bottom_pt, f32::min)
        .max(geom.margin_top_pt + 24.0);
    let header_floor_pt = header_blocks
        .iter()
        .map(|h| h.rect_pt.bottom_pt() + 4.0)
        .fold((geom.margin_top_pt * 0.7).max(8.0), f32::max);

    struct BodyMeasure {
        orig_top: f32,
        orig_h: f32,
        nom_lh: f32,
        tight_lh: f32,
        n_lines: usize,
        is_text: bool,
    }

    let mut measures: Vec<BodyMeasure> = Vec::with_capacity(body_blocks.len());
    let mut needs_reflow = false;
    for b in &body_blocks {
        let bt = lookup_typo(b);
        let is_quantized_body_text = matches!(
            b.block.kind,
            BlockKind::Paragraph { .. } | BlockKind::ListItem { .. } | BlockKind::Formula { .. }
        );
        if !is_quantized_body_text {
            let h = b.rect_pt.height_pt.max(8.0);
            if b.rect_pt.top_pt + h > body_ceiling_pt + 0.5 {
                needs_reflow = true;
            }
            measures.push(BodyMeasure {
                orig_top: b.rect_pt.top_pt,
                orig_h: h,
                nom_lh: 12.0,
                tight_lh: 12.0,
                n_lines: 0,
                is_text: false,
            });
            continue;
        }
        let pres = resolve_block_ir_presentation(&b.block, bt, col_left_norm, body_pt);
        let src_runs = resolve_block_ir_line_runs(&b.block, &pres);
        let (meas_runs, meas_src_lines, max_w) = match &b.block.kind {
            BlockKind::ListItem { ordered, .. } => {
                let (_m, cr, cs) = prepare_list_item_runs_and_lines(
                    *ordered,
                    &pres.runs,
                    src_runs.as_deref(),
                    pres.list_marker.as_deref(),
                );
                let mw = safe_list_box_bounds(&b.rect_pt, geom, pres.font_size_pt).2;
                (cr, cs, mw)
            }
            _ => (
                pres.runs.clone(),
                src_runs.clone(),
                safe_text_box_width(&b.rect_pt, geom, true),
            ),
        };
        let fit = compute_fitted_text_lines(
            &meas_runs,
            max_w,
            geom.height_pt,
            pres.font_size_pt,
            pres.base_role,
            TextFitSpec {
                source_lines: meas_src_lines.as_deref(),
                tz_hint_pct: bt.map(|t| t.horizontal_scale_pct).unwrap_or(100.0),
                tc_hint_pt: bt.map(|t| t.character_spacing_pt.min(0.0)).unwrap_or(0.0),
                preferred_line_height_pt: bt.map(|t| t.recommended_line_height_pt),
                min_draw_y_pt: (geom.height_pt * 0.012).max(1.5),
            },
            false,
            0.98,
            font_refs,
        );
        let n_lines = fit.wrapped.len().max(1);
        let nom_lh = fit.leading;
        let tight_lh = (fit.eff_font_size_pt * 0.98).min(nom_lh);
        let nom_h = (n_lines as f32) * nom_lh + 1.0;
        if nom_h > b.rect_pt.height_pt + 1.5 || b.rect_pt.top_pt + nom_h > body_ceiling_pt + 0.5 {
            needs_reflow = true;
        }
        measures.push(BodyMeasure {
            orig_top: b.rect_pt.top_pt,
            orig_h: b.rect_pt.height_pt,
            nom_lh,
            tight_lh,
            n_lines,
            is_text: true,
        });
    }

    if !needs_reflow {
        return FittedPagePlacements {
            header_blocks,
            body_blocks,
            footer_blocks,
            body_leading_caps,
        };
    }

    let mut order: Vec<usize> = (0..body_blocks.len()).collect();
    order.sort_by(|&a, &b| {
        body_blocks[a]
            .rect_pt
            .top_pt
            .total_cmp(&body_blocks[b].rect_pt.top_pt)
            .then_with(|| {
                body_blocks[a]
                    .rect_pt
                    .x_pt
                    .total_cmp(&body_blocks[b].rect_pt.x_pt)
            })
    });

    let simulate = |t_lh: f32, t_gap: f32| -> (Vec<(f32, f32, Option<f32>)>, f32) {
        let mut out = vec![(0.0f32, 0.0f32, None); body_blocks.len()];
        let mut max_bottom = header_floor_pt;
        let min_gap = 2.0 + 2.5 * (1.0 - t_gap);

        for pos in 0..order.len() {
            let idx = order[pos];
            let m = &measures[idx];
            let (h, lh_cap) = if m.is_text {
                let lh = m.nom_lh + (m.tight_lh - m.nom_lh) * t_lh;
                let text_h = (m.n_lines as f32) * lh + 1.0;
                let keep_orig = if t_lh == 0.0 && t_gap == 0.0 {
                    m.orig_h.max(text_h)
                } else {
                    text_h
                };
                (keep_orig, Some(lh))
            } else {
                (m.orig_h, None)
            };

            let mut overlap_floor = header_floor_pt;
            let mut best_prev_orig_gap: Option<f32> = None;
            let mut best_prev_bottom: Option<f32> = None;
            let b_rect = body_blocks[idx].rect_pt;
            for &prev_idx in &order[..pos] {
                let a_rect = body_blocks[prev_idx].rect_pt;
                let h_ov = (a_rect.right_pt().min(b_rect.right_pt())
                    - a_rect.x_pt.max(b_rect.x_pt))
                .max(0.0);
                if h_ov > 1.0 {
                    let prev_bot = out[prev_idx].0 + out[prev_idx].1;
                    if prev_bot + min_gap > overlap_floor {
                        overlap_floor = prev_bot + min_gap;
                    }
                    let og = (m.orig_top
                        - (measures[prev_idx].orig_top + measures[prev_idx].orig_h))
                        .max(min_gap);
                    best_prev_orig_gap = Some(best_prev_orig_gap.map_or(og, |g| g.min(og)));
                    best_prev_bottom =
                        Some(best_prev_bottom.map_or(prev_bot, |pb| pb.max(prev_bot)));
                }
            }

            let target_top = if pos == 0 {
                let init_slack = (m.orig_top - header_floor_pt).max(0.0);
                header_floor_pt + init_slack * (1.0 - 0.70 * t_gap)
            } else if let (Some(pb), Some(og)) = (best_prev_bottom, best_prev_orig_gap) {
                let shrunk_top = pb + min_gap + (og - min_gap).max(0.0) * (1.0 - 0.85 * t_gap);
                shrunk_top.min(m.orig_top).max(overlap_floor)
            } else {
                m.orig_top.max(overlap_floor)
            };

            let top = target_top.max(overlap_floor);
            out[idx] = (top, h, lh_cap);
            max_bottom = max_bottom.max(top + h);
        }
        (out, max_bottom)
    };

    let schedules = [
        (0.0, 0.0),
        (0.35, 0.0),
        (0.70, 0.0),
        (1.0, 0.0),
        (1.0, 0.35),
        (1.0, 0.70),
        (1.0, 1.0),
    ];
    let mut chosen = simulate(1.0, 1.0).0;
    for &(tl, tg) in &schedules {
        let (sim, bot) = simulate(tl, tg);
        chosen = sim;
        if bot <= body_ceiling_pt + 0.5 {
            break;
        }
    }

    for (idx, b) in body_blocks.iter_mut().enumerate() {
        let (top, h, lh_cap) = chosen[idx];
        let clamped_h = h.min((body_ceiling_pt - top).max(8.0));
        b.rect_pt.top_pt = top;
        b.rect_pt.height_pt = clamped_h;
        if let Some(lh) = lh_cap {
            body_leading_caps.insert(b.solved_reading_order, lh);
        }
    }

    FittedPagePlacements {
        header_blocks,
        body_blocks,
        footer_blocks,
        body_leading_caps,
    }
}

/// Wraps and renders styled inline tokens aligned cleanly (`Left`/`Center`/`Right`) using real TTF
/// `hmtx` widths, line-preserving `Tz`/`Tc` coordinate fit (`90%..100%`), and vector underlines (`13.1.1`, `16.1.2`).
#[allow(clippy::too_many_arguments)]
fn draw_styled_text_lines(
    content: &mut Content,
    runs: &[InlineTextRun],
    x_pt: f32,
    box_top_y_pt: f32,
    max_width_pt: f32,
    max_height_pt: f32,
    font_size_pt: f32,
    base_role: FallbackFontRole,
    align: TextAlignment,
    fit: TextFitSpec<'_>,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
    unicode_atlas: &mut UnicodeType3Atlas,
) -> f32 {
    let avail_h_pt = max_height_pt
        .min((box_top_y_pt - fit.min_draw_y_pt).max(8.0))
        .max(8.0);
    let fitted = compute_fitted_text_lines(
        runs,
        max_width_pt,
        avail_h_pt,
        font_size_pt,
        base_role,
        fit,
        true,
        0.98,
        font_refs,
    );
    if fitted.wrapped.is_empty() {
        return fitted.eff_font_size_pt;
    }

    let eff_font_size_pt = fitted.eff_font_size_pt;
    let leading = fitted.leading;
    let wrapped = fitted.wrapped;

    let start_y_pt = (box_top_y_pt - eff_font_size_pt * 0.85).max(fit.min_draw_y_pt);
    content.save_state();

    for (idx, (segs, raw_w, line_tz)) in wrapped.iter().enumerate() {
        let line_y = start_y_pt - (idx as f32) * leading;
        if line_y < fit.min_draw_y_pt {
            break;
        }
        let drawn_w = *raw_w * (*line_tz / 100.0);
        let line_x = match align {
            TextAlignment::Left => x_pt,
            TextAlignment::Center => x_pt + ((max_width_pt - drawn_w).max(0.0)) * 0.5,
            TextAlignment::Right => x_pt + (max_width_pt - drawn_w).max(0.0),
        };

        let mut last_color: Option<[f32; 3]> = None;
        let mut underline_spans: Vec<(f32, f32, [f32; 3])> = Vec::new();
        let mut cur_x = line_x;

        content.begin_text();
        content.next_line(line_x, line_y);
        if (*line_tz - 100.0).abs() > 0.1 {
            content.set_horizontal_scaling(*line_tz);
        }
        if (*line_tz - 100.0).abs() > 0.1 && fit.tc_hint_pt < -0.01 {
            content.set_char_spacing(fit.tc_hint_pt);
        }

        for (seg_text, role, color, is_underline) in segs {
            if last_color != Some(*color) {
                content.set_fill_rgb(color[0], color[1], color[2]);
                last_color = Some(*color);
            }
            let selected = font_refs
                .get(role)
                .or_else(|| font_refs.get(&base_role))
                .or_else(|| font_refs.get(&FallbackFontRole::SansRegular))
                .or_else(|| font_refs.values().next());
            let seg_w = measure_rendered_line_pt(seg_text, eff_font_size_pt, selected.map(|s| s.2))
                * (*line_tz / 100.0);
            if *is_underline && seg_w > 0.5 {
                underline_spans.push((cur_x, cur_x + seg_w, *color));
            }
            cur_x += seg_w;

            let is_primary_char = |ch: char| -> bool {
                match selected {
                    Some((_, _, asset)) => asset.metrics.cmap.contains_key(&(ch as u32)),
                    None => ch.is_ascii() && !ch.is_control(),
                }
            };

            let mut pos = 0usize;
            while pos < seg_text.len() {
                let Some(ch0) = seg_text[pos..].chars().next() else {
                    break;
                };
                let primary = is_primary_char(ch0);
                let start = pos;
                pos += ch0.len_utf8();
                while pos < seg_text.len() {
                    if let Some(ch) = seg_text[pos..].chars().next() {
                        if is_primary_char(ch) != primary {
                            break;
                        }
                        pos += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                let chunk = &seg_text[start..pos];
                if primary {
                    if let Some((res_name, _, asset)) = selected {
                        content.set_font(Name(res_name.as_bytes()), eff_font_size_pt);
                        let encoded = encode_text_as_glyph_ids_be(chunk, asset);
                        content.show(Str(&encoded));
                    } else {
                        content.set_font(Name(b"F0"), eff_font_size_pt);
                        content.show(Str(chunk.as_bytes()));
                    }
                } else {
                    for (plane_idx, codes) in unicode_atlas.encode_runs(chunk) {
                        let u_name = format!("{OCR_UNICODE_FONT_PREFIX}{plane_idx}");
                        content.set_font(Name(u_name.as_bytes()), eff_font_size_pt);
                        content.show(Str(&codes));
                    }
                }
            }
        }
        if (*line_tz - 100.0).abs() > 0.1 {
            content.set_horizontal_scaling(100.0);
        }
        if (*line_tz - 100.0).abs() > 0.1 && fit.tc_hint_pt.abs() > 0.01 {
            content.set_char_spacing(0.0);
        }
        content.end_text();

        if !underline_spans.is_empty() {
            let ul_y = (line_y - eff_font_size_pt * 0.14).max(0.4);
            content.set_line_width((eff_font_size_pt * 0.05).clamp(0.4, 1.2));
            for (ux0, ux1, col) in underline_spans {
                content.set_stroke_rgb(col[0], col[1], col[2]);
                content.move_to(ux0, ul_y);
                content.line_to(ux1, ul_y);
                content.stroke();
            }
        }
    }
    content.restore_state();
    eff_font_size_pt
}

fn measure_rendered_line_pt(
    line: &str,
    font_size_pt: f32,
    asset: Option<&FallbackFontAsset>,
) -> f32 {
    line.chars()
        .map(|ch| match asset {
            Some(a) if a.metrics.cmap.contains_key(&(ch as u32)) => a
                .metrics
                .measure_text_width_pt(&ch.to_string(), font_size_pt),
            Some(_) | None if !ch.is_ascii() || ch.is_control() => font_size_pt,
            None => 0.55 * font_size_pt,
            Some(a) => a
                .metrics
                .measure_text_width_pt(&ch.to_string(), font_size_pt),
        })
        .sum()
}

fn normalize_for_embedded_font(text: &str, asset: Option<&FallbackFontAsset>) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if asset.is_some_and(|a| a.metrics.cmap.contains_key(&(ch as u32))) {
            out.push(ch);
            continue;
        }
        match ch {
            '\u{00A0}' | '\t' | '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}

fn flatten_image_to_rgb8(w: u32, h: u32, fmt: PixelFormat, data: &[u8]) -> Vec<u8> {
    let px_cnt = (w as usize) * (h as usize);
    let mut rgb = Vec::with_capacity(px_cnt * 3);
    match fmt {
        PixelFormat::Rgb8 => rgb.extend_from_slice(data),
        PixelFormat::Gray8 => {
            for &g in data {
                rgb.extend_from_slice(&[g, g, g]);
            }
        }
        PixelFormat::Rgba8 => {
            for px in data.chunks_exact(4) {
                let a = u16::from(px[3]);
                let inv = 255u16 - a;
                let r = ((u16::from(px[0]) * a + 255 * inv) / 255) as u8;
                let g = ((u16::from(px[1]) * a + 255 * inv) / 255) as u8;
                let b = ((u16::from(px[2]) * a + 255 * inv) / 255) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
    }
    rgb
}

fn compress_zlib(raw: &[u8]) -> DocIntelResult<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).map_err(|_| DocIntelError::IoFailure {
        code: "PDF_ZLIB_WRITE".to_string(),
    })?;
    enc.finish().map_err(|_| DocIntelError::IoFailure {
        code: "PDF_ZLIB_FINISH".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_layout::{solve_document_layout, PageLayoutConfig};
    use crate::typography::estimate_document_typography;
    use docintel_image::{encode_image_bytes, ImageBuffer, ImageFormatKind, PixelFormat};
    use docintel_pdf::{extract_page_text, PdfEngine, PdfiumEngine, RenderRequest};
    use docintel_types::ir::{
        BlockIr, DocumentIr, DocumentMetadata, PageIr, TableCell, TextSpan,
        CURRENT_IR_SCHEMA_VERSION,
    };
    use docintel_types::{Confidence, DocumentId, NormalizedBBox, PageIndex, Provenance};
    use tempfile::TempDir;

    fn mk_span(txt: &str, bbox: NormalizedBBox) -> DocIntelResult<TextSpan> {
        Ok(TextSpan {
            text: txt.to_string(),
            bbox,
            confidence: Confidence::new(0.96)?,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        })
    }

    #[test]
    fn emits_editable_pdf_and_verifies_text_outlines_tables_and_images_via_pdfium(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Store a bright blue 24x24 PNG figure so raster pixel verification proves real image XObject draw!
        let mut rgb = Vec::with_capacity(24 * 24 * 3);
        for _ in 0..(24 * 24) {
            rgb.extend_from_slice(&[20, 90, 220]);
        }
        let img = ImageBuffer::new(24, 24, PixelFormat::Rgb8, rgb, None)?;
        let png = encode_image_bytes(&img, ImageFormatKind::Png, 95)?;
        let blob = store.put_bytes(&png, &limits)?;
        let fig_ref = format!("sha256:{}", blob.sha256);

        let b_h1 = NormalizedBBox::new(0.10, 0.08, 0.85, 0.12)?;
        let b_para = NormalizedBBox::new(0.10, 0.16, 0.85, 0.24)?;
        let b_tbl = NormalizedBBox::new(0.10, 0.28, 0.85, 0.44)?;
        let b_fig = NormalizedBBox::new(0.15, 0.50, 0.55, 0.72)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-561-pdf".to_string()),
            metadata: DocumentMetadata {
                title: Some("Reconstructed PDF Test".to_string()),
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
                        confidence: Confidence::new(0.98)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![mk_span("Reconstructed Heading", b_h1)?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_para,
                        confidence: Confidence::new(0.95)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Local editable paragraph output with zero egress.",
                                b_para,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_tbl,
                        confidence: Confidence::new(0.94)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 2,
                            cols: 2,
                            cells: vec![
                                TableCell {
                                    row: 0,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("Metric", b_tbl)?],
                                },
                                TableCell {
                                    row: 0,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("Status", b_tbl)?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("Egress", b_tbl)?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![mk_span("Zero", b_tbl)?],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_fig,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure { blob_ref: fig_ref },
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
        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        assert_eq!(emitted.page_count, 1);
        assert!(emitted.embedded_fonts_count >= 1);
        assert_eq!(emitted.embedded_images_count, 1);
        assert_eq!(emitted.outlines_count, 1);
        assert_eq!(emitted.tables_drawn_count, 1);

        // Verify live PDFium engine opens, extracts text & bookmarks, and renders blue figure ink!
        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes.clone(), &limits)?;
        assert_eq!(handle.bookmarks().len(), 1);
        assert_eq!(handle.bookmarks()[0].title, "Reconstructed Heading");

        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        let flat_text = extracted
            .full_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            flat_text.contains("Reconstructed Heading"),
            "flat_text: {flat_text:?}"
        );
        assert!(
            flat_text.contains("Local editable paragraph output with zero egress."),
            "flat_text: {flat_text:?}"
        );
        assert!(flat_text.contains("Metric"), "flat_text: {flat_text:?}");
        assert!(flat_text.contains("Zero"), "flat_text: {flat_text:?}");

        let rendered =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;
        let blue_fig_pixels = rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[2] > px[0].saturating_add(80) && px[2] > px[1].saturating_add(40))
            .count();
        assert!(
            blue_fig_pixels > 500,
            "expected blue embedded Figure pixels in rendered PDF, got {blue_fig_pixels}"
        );

        // Verify explicit pure `#FFFFFF` digital background and non-black-box glyph strokes.
        let white_bg_pixels = rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] == 255 && px[1] == 255 && px[2] == 255)
            .count();
        assert!(
            white_bg_pixels * 2 >= rendered.pixels_rgba.len() / 4,
            "expected >=50% explicit #FFFFFF canvas in digital reconstructed PDF, got {white_bg_pixels}"
        );

        let w = rendered.width as usize;
        let text_top = ((rendered.height as f32) * 0.05) as usize;
        let text_bot = ((rendered.height as f32) * 0.35) as usize;
        let mut dark_px = 0usize;
        let mut min_x = w;
        let mut max_x = 0usize;
        let mut min_y = text_bot;
        let mut max_y = text_top;
        for y in text_top..text_bot {
            for x in 0..w {
                let off = (y * w + x) * 4;
                let r = rendered.pixels_rgba[off];
                let g = rendered.pixels_rgba[off + 1];
                let b = rendered.pixels_rgba[off + 2];
                if r < 180 && g < 180 && b < 180 {
                    dark_px += 1;
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        assert!(
            dark_px > 200,
            "expected readable dark glyph strokes in text band, got {dark_px}"
        );
        let bbox_area =
            ((max_x.saturating_sub(min_x) + 1) * (max_y.saturating_sub(min_y) + 1)).max(1);
        let fill_ratio = (dark_px as f32) / (bbox_area as f32);
        assert!(
            fill_ratio < 0.55,
            "rendered text fill ratio {fill_ratio:.3} indicates solid black rectangles instead of real glyph outlines"
        );
        Ok(())
    }

    #[test]
    fn clean_digital_pdf_preserves_multilingual_unicode_text_losslessly() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.95)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-321-unicode".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: NormalizedBBox::new(0.08, 0.10, 0.90, 0.25)?,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: "DocIntel Ελληνικά Ω Кириллица 中文 हिन्दी".to_string(),
                            bbox: NormalizedBBox::new(0.08, 0.10, 0.90, 0.125)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                    lines: Vec::new(),
                }],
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
        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            None,
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes.clone(), &limits)?;
        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        assert!(
            extracted.full_text.contains("DocIntel")
                && extracted.full_text.contains("Ελληνικά")
                && extracted.full_text.contains('Ω')
                && extracted.full_text.contains("Кириллица")
                && extracted.full_text.contains("中文")
                && extracted.full_text.contains("हिन्दी"),
            "Unicode scripts lost in clean digital PDF: {:?}",
            extracted.full_text
        );
        Ok(())
    }

    #[test]
    fn preserves_source_lines_via_tz_tc_underline_strokes_and_high_pt_readability_13_1_1(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let conf = Confidence::new(0.96)?;

        let b_blk = NormalizedBBox::new(0.10, 0.14, 0.88, 0.25)?;
        let l0_b = NormalizedBBox::new(0.10, 0.14, 0.88, 0.165)?;
        let l1_b = NormalizedBBox::new(0.10, 0.185, 0.88, 0.21)?;
        let s0 = TextSpan {
            text: "Note: Preserve <u>exact coordinate line</u> breaks across wide camera PDFs."
                .to_string(),
            bbox: l0_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let s1 = TextSpan {
            text: "Run `fit_tz()` for P(Y | X) at https://doc.local cleanly.".to_string(),
            bbox: l1_b,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let mut line0 = docintel_types::ir::TextLine::new(l0_b, 0, conf, vec![s0.clone()]);
        line0.baseline_y = 0.165;
        let mut line1 = docintel_types::ir::TextLine::new(l1_b, 1, conf, vec![s1.clone()]);
        line1.baseline_y = 0.210;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("pdf-13-1-1".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 1200.0,
                height_pt: 1600.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: b_blk,
                    confidence: conf,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![s0, s1],
                    },
                    lines: vec![line0, line1],
                }],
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
        assert_eq!(solved.pages[0].body_collision_pairs, 0);

        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            None,
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes.clone(), &limits)?;
        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        let norm_txt = extracted
            .full_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            norm_txt.contains("Note: Preserve exact coordinate line breaks")
                && norm_txt.contains("https://doc.local cleanly."),
            "missing extracted text on high-pt reconstructed PDF: {:?}",
            norm_txt
        );
        let rendered =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 72), &cancel)?;
        assert!(rendered.pixels_rgba[0] >= 250 && rendered.pixels_rgba[1] >= 250);
        Ok(())
    }

    #[test]
    fn stage_15_1_2_figure_pdf_emission_preserves_upright_top_to_bottom_pixels_and_iou_ge_085(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_1512".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Top half crimson (210, 35, 35), bottom half navy (25, 65, 205).
        let (dw, dh) = (180u32, 120u32);
        let mut fig_rgb = vec![255u8; (dw as usize) * (dh as usize) * 3];
        for y in 0..dh {
            for x in 0..dw {
                let off = ((y as usize) * (dw as usize) + (x as usize)) * 3;
                if y < dh / 2 {
                    fig_rgb[off] = 210;
                    fig_rgb[off + 1] = 35;
                    fig_rgb[off + 2] = 35;
                } else {
                    fig_rgb[off] = 25;
                    fig_rgb[off + 1] = 65;
                    fig_rgb[off + 2] = 205;
                }
            }
        }
        let png = encode_image_bytes(
            &ImageBuffer::new(dw, dh, PixelFormat::Rgb8, fig_rgb, None)?,
            ImageFormatKind::Png,
            95,
        )?;
        let stored = store.put_bytes(&png, &limits)?;
        let blob_ref = format!("sha256:{}", stored.sha256);

        let expected_fig = NormalizedBBox::new(0.20, 0.08, 0.80, 0.34)?;
        let conf = Confidence::new(0.95)?;
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("pdf-fig-flip-check".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 432.0,
                height_pt: 612.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: expected_fig,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Figure { blob_ref },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.22, 0.36, 0.78, 0.39)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text: "Figure 1.1: Asymmetric orientation test".to_string(),
                                bbox: NormalizedBBox::new(0.22, 0.36, 0.78, 0.39)?,
                                confidence: conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let catalog = OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let solved =
            solve_document_layout(&doc, None, &PageLayoutConfig::default(), &limits, &cancel)?;
        let emitted = emit_reconstructed_pdf(
            &solved,
            None,
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
        // Render before `extract_page_images`: `pdfium-render`'s `get_processed_bitmap` mutates the
        // pooled in-memory page object matrix on the cached `PdfDocument`.
        let rendered =
            engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 150), &cancel)?;
        let imgs = docintel_pdf::extract_page_images(&engine, &handle, PageIndex(0), &cancel)?;
        assert_eq!(imgs.len(), 1);
        assert!(
            imgs[0].bbox.y0 < 0.45 && imgs[0].bbox.iou(&expected_fig) >= 0.85,
            "expected emitted Figure IoU >= 0.85 & top-half y0 < 0.45, got {:?}",
            imgs[0].bbox
        );

        let rw = rendered.width as usize;
        let rh = rendered.height as usize;
        let top_y = ((imgs[0].bbox.y0 + imgs[0].bbox.height() * 0.25) * rh as f32) as usize;
        let bot_y = ((imgs[0].bbox.y0 + imgs[0].bbox.height() * 0.75) * rh as f32) as usize;
        let mid_x = ((imgs[0].bbox.x0 + imgs[0].bbox.x1) * 0.5 * rw as f32) as usize;
        let top_off = (top_y * rw + mid_x) * 4;
        let bot_off = (bot_y * rw + mid_x) * 4;
        let top_px = [
            rendered.pixels_rgba[top_off],
            rendered.pixels_rgba[top_off + 1],
            rendered.pixels_rgba[top_off + 2],
        ];
        let bot_px = [
            rendered.pixels_rgba[bot_off],
            rendered.pixels_rgba[bot_off + 1],
            rendered.pixels_rgba[bot_off + 2],
        ];
        assert!(
            top_px[0] > 170 && top_px[2] < 80,
            "expected crimson at top of emitted PDF Figure (bbox={:?}, rw={rw}, rh={rh}, mid_x={mid_x}, top_y={top_y}), got {:?}",
            imgs[0].bbox,
            top_px
        );
        assert!(
            bot_px[2] > 170 && bot_px[0] < 80,
            "expected navy at bottom of emitted PDF Figure (bbox={:?}, rw={rw}, rh={rh}, mid_x={mid_x}, bot_y={bot_y}), got {:?}",
            imgs[0].bbox,
            bot_px
        );
        Ok(())
    }

    #[test]
    fn stage_16_1_2_tz_90_100_prevents_right_clip_and_fits_all_five_bullets_and_footer_within_y098(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let conf = Confidence::new(0.95)?;
        let page_w = 595.0_f32;
        let page_h = 842.0_f32;
        let line_h_pt = 15.0_f32; // -> 0.72 * 15.0 = 10.8 pt body

        let mk_line = |txt: &str,
                       x0: f32,
                       y0: f32,
                       x1: f32,
                       h_pt: f32,
                       ord: u32|
         -> DocIntelResult<(
            TextSpan,
            docintel_types::ir::TextLine,
            NormalizedBBox,
        )> {
            let b = NormalizedBBox::new(x0, y0, x1, (y0 + h_pt / page_h).min(0.995))?;
            let s = TextSpan {
                text: txt.to_string(),
                bbox: b,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            };
            let mut l = docintel_types::ir::TextLine::new(b, ord, conf, vec![s.clone()]);
            l.baseline_y = b.y1;
            Ok((s, l, b))
        };

        let (sh, lh, bh) = mk_line("Discriminative", 0.10, 0.36, 0.32, 16.0, 0)?;
        let (sc, lc, bc) = mk_line(
            "Figure 1.1: The relationship between AI and ML",
            0.22,
            0.31,
            0.78,
            15.0,
            0,
        )?;
        let (sp1, lp1, bp1) = mk_line(
            "Discriminative models classify data reliably based on input features without right clipping.",
            0.10,
            0.40,
            0.88,
            line_h_pt,
            0,
        )?;
        // 5 multi-line bullets reaching down near bottom plus footer near 0.96 -> requires pitch/gap fit so all stay <= 0.98!
        let b_texts = [
            "• Logistic regression: A linear model predicting the probability of a binary outcome directly.",
            "• Support vector machines (SVMs): SVMs find hyperplanes that best separate classes across spaces.",
            "• Decision trees: These models recursively split the input data into homogeneous subgroups cleanly.",
            "• K-nearest neighbors (KNN): A non-parametric method that classifies a sample using neighbor labels.",
            "• Neural networks: Layered neurons learn weighted activations and backpropagation across complex inputs.",
        ];
        let mut bullet_blocks = Vec::new();
        for (i, btxt) in b_texts.iter().enumerate() {
            let y0 = 0.48 + (i as f32) * 0.088;
            let (s_b, l_b, bb) = mk_line(btxt, 0.12, y0, 0.88, line_h_pt * 2.0, 0)?;
            bullet_blocks.push(BlockIr {
                reading_order: u32::try_from(3 + i).unwrap_or(0),
                bbox: bb,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::ListItem {
                    ordered: false,
                    spans: vec![s_b],
                },
                lines: vec![l_b],
            });
        }
        // Place footer right near edge (y0 = 0.965..0.985) so Page-Fit must pull it safely inside y1 <= 0.98!
        let (sft, lft, bft) = mk_line(
            "2 Chapter 1: Introduction and Overview",
            0.10,
            0.965,
            0.55,
            15.0,
            0,
        )?;

        let mut blocks = vec![
            BlockIr {
                reading_order: 0,
                bbox: bc,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Paragraph { spans: vec![sc] },
                lines: vec![lc],
            },
            BlockIr {
                reading_order: 1,
                bbox: bh,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Heading {
                    level: 2,
                    spans: vec![sh],
                },
                lines: vec![lh],
            },
            BlockIr {
                reading_order: 2,
                bbox: bp1,
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
                kind: BlockKind::Paragraph { spans: vec![sp1] },
                lines: vec![lp1],
            },
        ];
        blocks.extend(bullet_blocks);
        blocks.push(BlockIr {
            reading_order: 8,
            bbox: bft,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::HeaderFooter {
                is_header: false,
                spans: vec![sft],
            },
            lines: vec![lft],
        });

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("pdf-16-1-2".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: page_w,
                height_pt: page_h,
                rotation_deg: 0,
                blocks,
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
        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            None,
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        for marker in [
            "Discriminative",
            "Logistic regression",
            "Support vector machines",
            "Decision trees",
            "K-nearest neighbors",
            "Neural networks",
            "Chapter 1: Introduction and Overview",
        ] {
            assert!(
                extracted.full_text.contains(marker),
                "missing reconstructed text '{marker}' in PDF output: {:?}",
                extracted.full_text
            );
        }

        // Assert zero right-margin clipping and all text spans fit within y1 <= 0.98!
        let max_x1 = extracted
            .spans
            .iter()
            .map(|s| s.bbox.x1)
            .fold(0.0_f32, f32::max);
        let max_y1 = extracted
            .spans
            .iter()
            .map(|s| s.bbox.y1)
            .fold(0.0_f32, f32::max);
        assert!(
            max_x1 <= 0.96,
            "expected zero right-margin clipping (x1 <= 0.96), got max_x1={max_x1:.4}"
        );
        assert!(
            max_y1 <= 0.98,
            "expected all 5 bullets and footer to fit strictly within y1 <= 0.98, got max_y1={max_y1:.4}"
        );

        // Verify direct 90%..100% Tz compression keeps a ~109% width line unbroken at 10.8 pt!
        let probe_text =
            "Non-parametric nearest neighbor classification stays on one single unbroken line";
        let probe_run = vec![InlineTextRun {
            text: probe_text.to_string(),
            role: FallbackFontRole::SansRegular,
            is_bold: false,
            is_italic: false,
            is_monospace: false,
            is_underline: false,
            color_rgb: [0.0, 0.0, 0.0],
        }];
        let mut probe_refs = BTreeMap::new();
        if let Some(asset) = catalog.get(FallbackFontRole::SansRegular) {
            probe_refs.insert(
                FallbackFontRole::SansRegular,
                ("F1".to_string(), Ref::new(10), asset),
            );
        }
        let raw_line_w = measure_rendered_line_pt(
            probe_text,
            10.8,
            probe_refs.get(&FallbackFontRole::SansRegular).map(|v| v.2),
        );
        let tight_limit_w = raw_line_w / 1.09;
        let fitted = compute_fitted_text_lines(
            &probe_run,
            tight_limit_w,
            60.0,
            10.8,
            FallbackFontRole::SansRegular,
            TextFitSpec::default(),
            true,
            0.98,
            &probe_refs,
        );
        assert_eq!(
            fitted.wrapped.len(),
            1,
            "90%..100% Tz must keep 1.09x tight line unbroken without wrapping!"
        );
        let tz = fitted.wrapped[0].2;
        assert!(
            (90.0..=92.5).contains(&tz),
            "expected Tz in 90%..92.5% for 1.09x line, got {tz}"
        );
        assert!(
            (fitted.eff_font_size_pt - 10.8).abs() < 0.01,
            "expected locked 10.8 pt font size preserved via Tz, got {}",
            fitted.eff_font_size_pt
        );
        Ok(())
    }

    #[test]
    fn stage_16_2_2_emits_single_bullets_with_hanging_indent_and_bottom_anchored_footer(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let conf = Confidence::new(0.95)?;
        let page_w = 595.0_f32;
        let page_h = 842.0_f32;
        let line_h_pt = 15.0_f32;

        let mk_line_item = |order: u32, txt: &str, x0: f32, y0: f32| -> DocIntelResult<BlockIr> {
            let b = NormalizedBBox::new(x0, y0, 0.86, y0 + 0.044)?;
            let s = TextSpan {
                text: txt.to_string(),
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
                kind: BlockKind::ListItem {
                    ordered: false,
                    spans: vec![s.clone()],
                },
                lines: vec![docintel_types::ir::TextLine::new(b, 0, conf, vec![s])],
            })
        };

        // Include deliberate raw OCR bullet traps (`• • `, `· `, `- `, plus jittered left x0) across 5 bullets.
        let b0 = mk_line_item(
            0,
            "• • Logistic regression: A linear model predicting the probability of a binary outcome across features.",
            0.135,
            0.46,
        )?;
        let b1 = mk_line_item(
            1,
            "- Support vector machines (SVMs): SVMs find hyperplanes that best separate distinct feature classes.",
            0.142,
            0.54,
        )?;
        let b2 = mk_line_item(
            2,
            "· Decision trees: These models recursively split the dataset into pure subgroups cleanly.",
            0.138,
            0.62,
        )?;
        let b3 = mk_line_item(
            3,
            "• K-nearest neighbors (KNN): A non-parametric method classifying samples by nearest neighbors.",
            0.144,
            0.70,
        )?;
        let b4 = mk_line_item(
            4,
            "Neural networks: These models consist of layered neurons learning weighted representations.",
            0.140,
            0.78,
        )?;

        let ft_bbox = NormalizedBBox::new(0.10, 0.946, 0.58, 0.964)?;
        let ft_span = TextSpan {
            text: "2 Chapter 1: Introduction and Overview".to_string(),
            bbox: ft_bbox,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let footer = BlockIr {
            reading_order: 5,
            bbox: ft_bbox,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::HeaderFooter {
                is_header: false,
                spans: vec![ft_span.clone()],
            },
            lines: vec![docintel_types::ir::TextLine::new(
                ft_bbox,
                0,
                conf,
                vec![ft_span],
            )],
        };

        let body_anchor = NormalizedBBox::new(0.10, 0.40, 0.86, 0.42)?;
        let body_span = TextSpan {
            text: "Common algorithms for developing discriminative models include:".to_string(),
            bbox: body_anchor,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            is_handwritten: false,
        };
        let intro = BlockIr {
            reading_order: 0,
            bbox: body_anchor,
            confidence: conf,
            provenance: Provenance::RecoveredOcr,
            kind: BlockKind::Paragraph {
                spans: vec![body_span.clone()],
            },
            lines: vec![docintel_types::ir::TextLine::new(
                body_anchor,
                0,
                conf,
                vec![TextSpan {
                    bbox: NormalizedBBox::new(0.10, 0.40, 0.86, 0.40 + line_h_pt / page_h)?,
                    ..body_span
                }],
            )],
        };

        let mut all_blocks = vec![intro];
        for (idx, mut blk) in [b0, b1, b2, b3, b4].into_iter().enumerate() {
            blk.reading_order = u32::try_from(idx + 1).unwrap_or(0);
            all_blocks.push(blk);
        }
        let mut ft = footer;
        ft.reading_order = 6;
        all_blocks.push(ft);

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("pdf-16-2-2".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: page_w,
                height_pt: page_h,
                rotation_deg: 0,
                blocks: all_blocks,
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
        // Verify footer anchored tightly to original bottom Y (0.964).
        let solved_ft = &solved.pages[0].footer_blocks[0];
        assert!(
            (solved_ft.normalized_bbox.y1 - 0.964).abs() <= 0.004,
            "footer must anchor near original bottom Y (0.964), got {:?}",
            solved_ft.normalized_bbox
        );

        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            None,
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;

        assert!(
            !extracted.full_text.contains("• •") && !extracted.full_text.contains("• -"),
            "double bullets leaked into emitted PDF: {:?}",
            extracted.full_text
        );
        let bullet_hits = extracted.full_text.matches('•').count();
        assert_eq!(
            bullet_hits, 5,
            "expected all 5 ListItem bullets to emit explicit single '• ' glyphs, got {bullet_hits} in {:?}",
            extracted.full_text
        );
        assert!(
            extracted
                .full_text
                .contains("2 Chapter 1: Introduction and Overview"),
            "footer text missing or truncated: {:?}",
            extracted.full_text
        );

        // Verify hanging indent: '•' sits cleanly left of wrapped/body lines for ListItems,
        // and footer stays anchored at bottom (`y0 >= 0.94`, `y1 <= 0.98`).
        let bullet_xs: Vec<f32> = extracted
            .spans
            .iter()
            .filter(|s| s.text.trim_start().starts_with('•'))
            .map(|s| s.bbox.x0)
            .collect();
        let nn_body_span = extracted
            .spans
            .iter()
            .find(|s| s.text.contains("Neural networks"))
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing Neural networks span"))?;
        assert!(
            !bullet_xs.is_empty() && nn_body_span.bbox.x0 > bullet_xs[0] + 0.008,
            "expected explicit hanging indent between '•' (x0={:?}) and bullet body text (x0={:.4})",
            bullet_xs,
            nn_body_span.bbox.x0
        );
        let ft_span_out = extracted
            .spans
            .iter()
            .find(|s| s.text.contains("Introduction and Overview"))
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing footer span"))?;
        assert!(
            ft_span_out.bbox.y0 >= 0.94 && ft_span_out.bbox.y1 <= 0.98,
            "expected footer anchored cleanly at bottom within y <= 0.98, got {:?}",
            ft_span_out.bbox
        );
        Ok(())
    }

    #[test]
    fn stage_19_1_2_pdf_emitter_masks_text_overlapping_raster_fallback() -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_1912".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let img = ImageBuffer::new(120, 40, PixelFormat::Rgb8, vec![240u8; 120 * 40 * 3], None)?;
        let png = encode_image_bytes(&img, ImageFormatKind::Png, 95)?;
        let stored = store.put_bytes(&png, &limits)?;
        let blob_ref = format!("sha256:{}", stored.sha256);
        let conf = Confidence::new(0.95)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("mutual-excl-pdf-test".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.10, 0.12, 0.90, 0.18)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "Clean above-patch paragraph stays visible.",
                                NormalizedBBox::new(0.10, 0.12, 0.90, 0.18)?,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.10, 0.30, 0.90, 0.44)?,
                        confidence: Confidence::new(0.75)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Figure { blob_ref },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: NormalizedBBox::new(0.12, 0.32, 0.88, 0.42)?,
                        confidence: Confidence::new(0.55)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![mk_span(
                                "DOUBLED_OVERLAP_TEXT_MUST_BE_MASKED",
                                NormalizedBBox::new(0.12, 0.32, 0.88, 0.42)?,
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
        let emitted = emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let engine = PdfiumEngine::discover()?;
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
        let extracted = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        assert!(extracted.full_text.contains("Clean above-patch paragraph"));
        assert!(
            !extracted.full_text.contains("DOUBLED_OVERLAP_TEXT"),
            "text block overlapping emitted raster fallback must be masked from PDF text stream: {:?}",
            extracted.full_text
        );
        Ok(())
    }

    #[test]
    fn stage_21_2_2_figure_pdf_emission_clamps_bounds_strictly_inside_page_margins(
    ) -> DocIntelResult<()> {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_2122".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        let (dw, dh) = (240u32, 80u32);
        let fig_rgb = vec![40u8; (dw * dh * 3) as usize];
        let png = encode_image_bytes(
            &ImageBuffer::new(dw, dh, PixelFormat::Rgb8, fig_rgb, None)?,
            ImageFormatKind::Png,
            95,
        )?;
        let stored = store.put_bytes(&png, &limits)?;
        let blob_ref = format!("sha256:{}", stored.sha256);

        let conf = Confidence::new(0.95)?;
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("pdf-fig-margin-clamp".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![
                    // Prose establishes standard page margins around `0.12..0.88`.
                    BlockIr {
                        reading_order: 0,
                        bbox: NormalizedBBox::new(0.12, 0.12, 0.88, 0.22)?,
                        confidence: conf,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Paragraph {
                            spans: vec![TextSpan {
                                text:
                                    "Body paragraph defining standard left and right page margins."
                                        .to_string(),
                                bbox: NormalizedBBox::new(0.12, 0.12, 0.88, 0.22)?,
                                confidence: conf,
                                provenance: Provenance::RecoveredOcr,
                                is_handwritten: false,
                            }],
                        },
                        lines: Vec::new(),
                    },
                    // Oversized figure spilling past left/right outer page edges (`0.01..0.99`).
                    BlockIr {
                        reading_order: 1,
                        bbox: NormalizedBBox::new(0.01, 0.28, 0.99, 0.44)?,
                        confidence: conf,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Figure { blob_ref },
                        lines: Vec::new(),
                    },
                ],
            }],
        };

        let layout_cfg = PageLayoutConfig {
            default_margin_pt: 54.0,
            min_margin_pt: 36.0,
            ..PageLayoutConfig::default()
        };
        let solved = solve_document_layout(&doc, None, &layout_cfg, &limits, &cancel)?;
        let geom = &solved.pages[0].geometry;
        let clamped = clamp_figure_rect_to_margins([-12.0, 20.0, 610.0, 120.0], geom);
        assert!(
            clamped[0] >= geom.margin_left_pt - 1e-3,
            "clamped x ({}) violated margin_left ({})",
            clamped[0],
            geom.margin_left_pt
        );
        assert!(
            clamped[0] + clamped[2] <= geom.width_pt - geom.margin_right_pt + 1e-3,
            "clamped right ({}) exceeded content right ({})",
            clamped[0] + clamped[2],
            geom.width_pt - geom.margin_right_pt
        );
        assert!(
            clamped[1] >= geom.margin_bottom_pt - 1e-3
                && clamped[1] + clamped[3] <= geom.height_pt - geom.margin_top_pt + 1e-3,
            "clamped vertical bounds {clamped:?} fell outside margins"
        );
        Ok(())
    }
}

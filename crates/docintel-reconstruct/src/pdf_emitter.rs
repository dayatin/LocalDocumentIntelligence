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
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use pdf_writer::{Content, Filter, Finish, Name, Pdf, Rect, Ref, Str, TextStr};
use serde::{Deserialize, Serialize};

use crate::page_layout::{PageGeometryPt, SolvedBlockPlacement, SolvedDocumentLayout};
use crate::text_blocks::{extract_block_plain_text, extract_document_outline};
use crate::typography::{
    embed_sfnt_font_in_pdf, encode_text_as_glyph_ids_be, DocumentTypographyMap, FallbackFontAsset,
    FallbackFontRole, OflFallbackCatalog, ResolvedBlockTypography,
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

    // 1. Determine distinct FallbackFontRoles referenced (always include SansRegular as baseline).
    let mut used_roles: Vec<FallbackFontRole> = vec![FallbackFontRole::SansRegular];
    if let Some(typo) = typography {
        for r in &typo.stats.fallback_roles_used {
            if !used_roles.contains(r) {
                used_roles.push(*r);
            }
        }
    }
    if !used_roles.contains(&FallbackFontRole::SansBold) {
        used_roles.push(FallbackFontRole::SansBold);
    }
    if !used_roles.contains(&FallbackFontRole::MonoRegular) {
        used_roles.push(FallbackFontRole::MonoRegular);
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
                for blk in &page.body_blocks {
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

    let typo_lookup: HashMap<(u32, u32), &ResolvedBlockTypography> = typography
        .map(|t| {
            t.blocks
                .iter()
                .map(|b| ((b.page_index.0, b.reading_order), b))
                .collect()
        })
        .unwrap_or_default();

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

            // Emit running headers, body blocks, and footers.
            for placement in solved_page
                .header_blocks
                .iter()
                .chain(solved_page.body_blocks.iter())
                .chain(solved_page.footer_blocks.iter())
            {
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
    geom: &PageGeometryPt,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
    unicode_atlas: &mut UnicodeType3Atlas,
    img_objects: &'a HashMap<String, PreparedImageXObject>,
    page_img_refs: &mut Vec<(&'a str, Ref)>,
    config: &PdfEmitConfig,
) -> bool {
    let rect = &placement.rect_pt;
    let [llx, lly, _urx, ury] = rect.to_pdf_bottom_up(geom.height_pt);
    let default_role = match &placement.block.kind {
        BlockKind::Heading { .. } => FallbackFontRole::SansBold,
        BlockKind::Formula { .. } => FallbackFontRole::MonoRegular,
        _ => FallbackFontRole::SansRegular,
    };
    let role = typo
        .map(|t| t.block_style.fallback_role)
        .unwrap_or(default_role);
    let font_size_pt = typo
        .map(|t| t.block_style.font_size_pt)
        .unwrap_or_else(|| match &placement.block.kind {
            BlockKind::Heading { level: 1, .. } => 18.0,
            BlockKind::Heading { level: 2, .. } => 14.0,
            BlockKind::Heading { .. } => 12.0,
            BlockKind::HeaderFooter { .. } => 9.0,
            _ => 11.0,
        });

    match &placement.block.kind {
        BlockKind::Figure { blob_ref } => {
            if let Some((key, prep)) = img_objects.get_key_value(blob_ref) {
                let _ = key;
                // Leak-free lifetime borrow directly from `img_objects` via static string lookup in map:
                // We can store `r_name` onto `page_img_refs` by looking up static ref in `img_objects` (`'a` matches `img_objects` borrow? Actually let's check lifetime: passing `'a` reference cleanly from `img_objects`).
                //Wait: borrow lifetime `'a` works if `img_objects` has lifetime `'a`! Notice `img_objects` here is `&'a HashMap`.
                // Wait: in signature `img_objects` needs `'a`. Let's use `&'a HashMap`!
                if !page_img_refs
                    .iter()
                    .any(|(n, _)| *n == prep.resource_name.as_str())
                {
                    page_img_refs.push((prep.resource_name.as_str(), prep.obj_ref));
                }
                content.save_state();
                content.transform([
                    rect.width_pt.max(8.0),
                    0.0,
                    0.0,
                    rect.height_pt.max(8.0),
                    llx,
                    lly,
                ]);
                content.x_object(Name(prep.resource_name.as_bytes()));
                content.restore_state();
            }
            false
        }
        BlockKind::Table { rows, cols, cells } => {
            let r_cnt = (*rows).max(1) as f32;
            let c_cnt = (*cols).max(1) as f32;
            let total_w = rect.width_pt.max(60.0);
            let total_h = rect.height_pt.max(24.0);
            let col_w = total_w / c_cnt;
            let row_h = total_h / r_cnt;

            if config.draw_table_rules {
                // Header row light slate fill (`#F1F5F9`).
                if *rows >= 2 {
                    content.save_state();
                    content.set_fill_rgb(0.945, 0.96, 0.98);
                    content.rect(llx, ury - row_h, total_w, row_h);
                    content.fill_nonzero();
                    content.restore_state();
                }

                // Grid border stroke.
                content.save_state();
                content.set_stroke_rgb(0.58, 0.64, 0.72);
                content.set_line_width(0.6);
                content.rect(llx, lly, total_w, total_h);
                for r in 1..(*rows) {
                    let y = ury - (r as f32) * row_h;
                    content.move_to(llx, y);
                    content.line_to(llx + total_w, y);
                }
                for c in 1..(*cols) {
                    let x = llx + (c as f32) * col_w;
                    content.move_to(x, lly);
                    content.line_to(x, ury);
                }
                content.stroke();
                content.restore_state();
            }

            let cell_role = if role.is_bold() {
                FallbackFontRole::SansRegular
            } else {
                role
            };
            let cell_font_sz = font_size_pt.clamp(7.0, 10.5);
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
                let cell_x = llx + (cell.col as f32) * col_w + 3.0;
                let cell_top = ury - (cell.row as f32) * row_h - cell_font_sz - 2.0;
                let cell_max_w = (col_w * (cell.col_span.max(1) as f32) - 6.0).max(16.0);
                draw_wrapped_text_lines(
                    content,
                    &text,
                    cell_x,
                    cell_top.max(lly + 2.0),
                    cell_max_w,
                    cell_font_sz,
                    if cell.row == 0 && *rows >= 2 {
                        FallbackFontRole::SansBold
                    } else {
                        cell_role
                    },
                    font_refs,
                    unicode_atlas,
                );
            }
            true
        }
        _ => {
            let text = extract_block_plain_text(&placement.block.kind);
            if !text.trim().is_empty() {
                draw_wrapped_text_lines(
                    content,
                    &text,
                    llx,
                    ury,
                    rect.width_pt.max(24.0),
                    font_size_pt,
                    role,
                    font_refs,
                    unicode_atlas,
                );
            }
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_wrapped_text_lines(
    content: &mut Content,
    text: &str,
    x_pt: f32,
    box_top_y_pt: f32,
    max_width_pt: f32,
    font_size_pt: f32,
    preferred_role: FallbackFontRole,
    font_refs: &BTreeMap<FallbackFontRole, (String, Ref, &FallbackFontAsset)>,
    unicode_atlas: &mut UnicodeType3Atlas,
) {
    let selected = font_refs
        .get(&preferred_role)
        .or_else(|| font_refs.get(&FallbackFontRole::SansRegular))
        .or_else(|| font_refs.values().next());

    let normalized_txt = normalize_for_embedded_font(text, selected.map(|s| s.2));
    let asset_opt = selected.map(|s| s.2);
    let mut eff_font_size_pt = font_size_pt.max(4.0);
    let mut lines = wrap_text_for_width(&normalized_txt, max_width_pt, eff_font_size_pt, asset_opt);
    let mut leading = asset_opt
        .map(|a| a.metrics.measure_line_height_pt(eff_font_size_pt))
        .unwrap_or(eff_font_size_pt * 1.25)
        .max(eff_font_size_pt * 1.05);

    let avail_h_pt = (box_top_y_pt - 1.5).max(8.0);
    while eff_font_size_pt > 4.0 {
        let max_line_w = lines
            .iter()
            .map(|l| measure_rendered_line_pt(l, eff_font_size_pt, asset_opt))
            .fold(0.0f32, f32::max);
        let fits_h = (lines.len() as f32) * leading <= avail_h_pt;
        let fits_w = max_line_w <= max_width_pt.max(8.0);
        if fits_h && fits_w {
            break;
        }
        eff_font_size_pt = (eff_font_size_pt * 0.78).max(4.0);
        lines = wrap_text_for_width(&normalized_txt, max_width_pt, eff_font_size_pt, asset_opt);
        leading = asset_opt
            .map(|a| a.metrics.measure_line_height_pt(eff_font_size_pt))
            .unwrap_or(eff_font_size_pt * 1.25)
            .max(eff_font_size_pt * 1.05);
    }

    let start_y_pt = (box_top_y_pt - eff_font_size_pt * 0.85).max(1.5);

    content.save_state();
    content.set_fill_rgb(0.08, 0.10, 0.14);

    for (idx, line) in lines.iter().enumerate() {
        let line_y = start_y_pt - (idx as f32) * leading;
        if line_y < 0.5 {
            break;
        }
        content.begin_text();
        content.next_line(x_pt, line_y);

        let is_primary_char = |ch: char| -> bool {
            match selected {
                Some((_, _, asset)) => asset.metrics.cmap.contains_key(&(ch as u32)),
                None => ch.is_ascii() && !ch.is_control(),
            }
        };

        let mut pos = 0usize;
        while pos < line.len() {
            let Some(ch0) = line[pos..].chars().next() else {
                break;
            };
            let primary = is_primary_char(ch0);
            let start = pos;
            pos += ch0.len_utf8();
            while pos < line.len() {
                if let Some(ch) = line[pos..].chars().next() {
                    if is_primary_char(ch) != primary {
                        break;
                    }
                    pos += ch.len_utf8();
                } else {
                    break;
                }
            }
            let seg = &line[start..pos];
            if primary {
                if let Some((res_name, _, asset)) = selected {
                    content.set_font(Name(res_name.as_bytes()), eff_font_size_pt);
                    let encoded = encode_text_as_glyph_ids_be(seg, asset);
                    content.show(Str(&encoded));
                } else {
                    content.set_font(Name(b"F0"), eff_font_size_pt);
                    content.show(Str(seg.as_bytes()));
                }
            } else {
                for (plane_idx, codes) in unicode_atlas.encode_runs(seg) {
                    let u_name = format!("{OCR_UNICODE_FONT_PREFIX}{plane_idx}");
                    content.set_font(Name(u_name.as_bytes()), eff_font_size_pt);
                    content.show(Str(&codes));
                }
            }
        }
        content.end_text();
    }
    content.restore_state();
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

fn wrap_text_for_width(
    text: &str,
    max_width_pt: f32,
    font_size_pt: f32,
    asset: Option<&FallbackFontAsset>,
) -> Vec<String> {
    let measure = |s: &str| -> f32 { measure_rendered_line_pt(s, font_size_pt, asset) };

    let words: Vec<&str> = text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }

    let mut lines = Vec::new();
    let mut cur = String::new();
    for w in words {
        if cur.is_empty() {
            cur.push_str(w);
        } else {
            let cand = format!("{cur} {w}");
            if measure(&cand) <= max_width_pt {
                cur = cand;
            } else {
                lines.push(cur);
                cur = w.to_string();
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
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
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_fig,
                        confidence: Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure { blob_ref: fig_ref },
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
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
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
        let handle = engine.open_bytes(emitted.pdf_bytes, &limits)?;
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
}

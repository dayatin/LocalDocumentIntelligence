//! Pure-Rust DOCX (ECMA-376 OOXML) package emitter and bounded ZIP/XML validator (`REQ-REC-006`, `ADR-008`).
//!
//! Emits standard `.docx` ZIP archives (`[Content_Types].xml`, `_rels/.rels`, `docProps/core.xml`,
//! `word/document.xml`, `word/styles.xml`, `word/numbering.xml`, `word/header1.xml`, `word/footer1.xml`,
//! `word/comments.xml`, and `word/media/*`) directly from [`SolvedDocumentLayout`] using `flate2` and
//! `crc32fast` without external Word/LibreOffice runtime dependencies.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::Path;

use docintel_image::{decode_image_from_bytes, ImageDecodeOptions};
use docintel_storage::BlobStore;
use docintel_types::ir::{BlockKind, DocumentIr, TableCell, TextSpan};
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, Provenance, ResourceLimits};
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::page_layout::{
    infer_block_alignment, pt_to_emu, pt_to_twips, PageGeometryPt, SolvedBlockPlacement,
    SolvedDocumentLayout, TextAlignment,
};
use crate::typography::{
    resolve_block_ir_presentation, DocumentTypographyMap, FontGenericFamily, InlineTextRun,
    ResolvedBlockTypography,
};

/// Configuration governing DOCX (OOXML) document synthesis (`REQ-REC-006`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DocxEmitConfig {
    /// Emit review comments in `word/comments.xml` flagging `Inferred*` or uncertain spans (`default true`).
    pub include_provenance_comments: bool,
    /// Confidence threshold below which a span or block receives an uncertainty comment (`default 0.75`).
    pub uncertainty_comment_threshold: f32,
    /// Embed stored figure PNGs from `BlobStore` into `word/media/` (`default true`).
    pub embed_figures: bool,
    /// Include running header and footer XML parts when present (`default true`).
    pub include_headers_footers: bool,
    /// Insert page breaks between reconstructed pages (`default true`).
    pub page_break_between_pages: bool,
}

impl Default for DocxEmitConfig {
    fn default() -> Self {
        Self {
            include_provenance_comments: true,
            uncertainty_comment_threshold: 0.75,
            embed_figures: true,
            include_headers_footers: true,
            page_break_between_pages: true,
        }
    }
}

impl DocxEmitConfig {
    /// Validates DOCX emitter settings.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.uncertainty_comment_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_comment_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_DOCX_UNCERTAINTY_THRESHOLD",
                "uncertainty_comment_threshold must be within 0.0..=1.0",
            ));
        }
        Ok(())
    }
}

/// Summary and validation metadata returned by [`emit_reconstructed_docx`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmittedDocxArtifact {
    /// Complete `.docx` OPC ZIP archive bytes.
    pub docx_bytes: Vec<u8>,
    /// Total ZIP archive entries written.
    pub archive_entry_count: usize,
    /// Total XML document body paragraphs/tables emitted.
    pub body_elements_emitted: u32,
    /// Number of embedded PNG media assets inside `word/media/`.
    pub embedded_media_count: u32,
    /// Number of OOXML review comments emitted for inferred/low-confidence content.
    pub provenance_comments_emitted: u32,
}

/// Verification verdict produced by [`validate_docx_archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocxValidationReport {
    /// Total ZIP entries verified.
    pub entry_count: usize,
    /// Cumulative inflated payload size (`bytes`).
    pub total_uncompressed_bytes: u64,
    /// Every ZIP CRC-32 and XML tag tree balance check passed.
    pub valid_zip_and_xml: bool,
    /// Mandatory OOXML parts (`[Content_Types].xml`, `_rels/.rels`, `word/document.xml`, `word/styles.xml`) present.
    pub valid_ooxml_package: bool,
    /// Number of decoded PNG images verified in `word/media/`.
    pub verified_media_images: usize,
}

struct MediaAsset {
    rel_id: String,
    part_path: String,
    png_bytes: Vec<u8>,
}

struct DocxComment {
    id: u32,
    author: String,
    text: String,
}

/// Emits a valid pure-Rust `.docx` OOXML archive from a [`SolvedDocumentLayout`], optional
/// [`DocumentTypographyMap`], and local [`BlobStore`].
pub fn emit_reconstructed_docx(
    layout: &SolvedDocumentLayout,
    typography: Option<&DocumentTypographyMap>,
    blob_store: Option<&BlobStore>,
    config: &DocxEmitConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<EmittedDocxArtifact> {
    config.validate()?;
    cancel.check("docx_emit_start")?;

    let doc = &layout.document;
    let body_font = resolve_dominant_font_name(typography);

    let mut media_assets: Vec<MediaAsset> = Vec::new();
    let mut blob_to_rel: HashMap<String, String> = HashMap::new();
    let mut comments: Vec<DocxComment> = Vec::new();
    let mut rel_seq = 10u32;

    // 1. Collect embedded media PNG blobs upfront cleanly.
    if config.embed_figures {
        if let Some(store) = blob_store {
            for page in &layout.pages {
                cancel.check("docx_collect_media")?;
                for blk in &page.body_blocks {
                    if let BlockKind::Figure { blob_ref } = &blk.block.kind {
                        if blob_to_rel.contains_key(blob_ref) {
                            continue;
                        }
                        let digest = blob_ref
                            .strip_prefix("sha256:")
                            .unwrap_or(blob_ref.as_str());
                        if let Ok(bytes) = store.get_bytes(digest, limits) {
                            let img_idx = media_assets.len() + 1;
                            let rel_id = format!("rId{rel_seq}");
                            rel_seq += 1;
                            let part_path = format!("word/media/image{img_idx}.png");
                            blob_to_rel.insert(blob_ref.clone(), rel_id.clone());
                            media_assets.push(MediaAsset {
                                rel_id,
                                part_path,
                                png_bytes: bytes,
                            });
                        }
                    }
                }
            }
        }
    }

    // 2. Collect representative running header / footer texts with inferred horizontal alignment.
    let mut header_info: Option<(String, TextAlignment)> = None;
    let mut footer_info: Option<(String, TextAlignment)> = None;
    if config.include_headers_footers {
        for p in &layout.pages {
            if header_info.is_none() {
                if let Some(hb) = p.header_blocks.first() {
                    let t = crate::text_blocks::extract_block_plain_text(&hb.block.kind);
                    if !t.trim().is_empty() {
                        let align = infer_block_alignment(hb, &p.geometry);
                        header_info = Some((t, align));
                    }
                }
            }
            if footer_info.is_none() {
                if let Some(fb) = p.footer_blocks.first() {
                    let t = crate::text_blocks::extract_block_plain_text(&fb.block.kind);
                    if !t.trim().is_empty() {
                        let align = infer_block_alignment(fb, &p.geometry);
                        footer_info = Some((t, align));
                    }
                }
            }
        }
    }

    // 3. Generate `word/document.xml` body + provenance comments.
    let mut body_xml = String::new();
    let mut body_elements_emitted = 0u32;
    let mut drawing_id_seq = 1u32;

    let body_pt = typography.map(|t| t.body_font_size_pt).unwrap_or(11.0);
    let typo_lookup: HashMap<(u32, u32), &ResolvedBlockTypography> = typography
        .map(|t| {
            t.blocks
                .iter()
                .map(|b| ((b.page_index.0, b.reading_order), b))
                .collect()
        })
        .unwrap_or_default();

    for (p_idx, page) in layout.pages.iter().enumerate() {
        cancel.check("docx_emit_page")?;
        if config.page_break_between_pages && p_idx > 0 {
            body_xml.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>\n");
        }

        // Group body placements by layout zone so multi-column zones receive `<w:cols>` sections cleanly.
        let mut zone_groups: BTreeMap<u32, Vec<&SolvedBlockPlacement>> = BTreeMap::new();
        for blk in &page.body_blocks {
            zone_groups.entry(blk.zone_index).or_default().push(blk);
        }

        let zone_count = zone_groups.len();
        for (z_ord, (_z_idx, placements)) in zone_groups.into_iter().enumerate() {
            let zone_cols = placements
                .first()
                .map(|p| p.zone_column_count.max(1))
                .unwrap_or(1);

            for p in &placements {
                let b_typo = typo_lookup
                    .get(&(page.geometry.page_index.0, p.source_reading_order))
                    .copied()
                    .or_else(|| {
                        typo_lookup
                            .get(&(page.geometry.page_index.0, p.solved_reading_order))
                            .copied()
                    });

                let comment_id = maybe_push_provenance_comment(p, config, &mut comments);
                write_block_ooxml(
                    &mut body_xml,
                    p,
                    b_typo,
                    body_pt,
                    &page.geometry,
                    body_font,
                    &blob_to_rel,
                    comment_id,
                    &mut drawing_id_seq,
                );
                body_elements_emitted = body_elements_emitted.saturating_add(1);
            }

            // Emit continuous section break between zones when column count changes inside the page.
            if z_ord + 1 < zone_count && zone_cols > 1 {
                body_xml.push_str("<w:p><w:pPr>");
                write_section_pr_xml(&mut body_xml, &page.geometry, zone_cols, true, None, None);
                body_xml.push_str("</w:pPr></w:p>\n");
            }
        }
    }

    let last_geom = layout
        .pages
        .last()
        .map(|p| p.geometry)
        .unwrap_or(PageGeometryPt {
            page_index: docintel_types::PageIndex(0),
            width_pt: 612.0,
            height_pt: 792.0,
            rotation_deg: 0,
            margin_top_pt: 54.0,
            margin_bottom_pt: 54.0,
            margin_left_pt: 54.0,
            margin_right_pt: 54.0,
            content_width_pt: 504.0,
            content_height_pt: 684.0,
        });

    let header_rel_id = header_info.as_ref().map(|_| "rId3".to_string());
    let footer_rel_id = footer_info.as_ref().map(|_| "rId4".to_string());

    let mut final_sect = String::new();
    write_section_pr_xml(
        &mut final_sect,
        &last_geom,
        1,
        false,
        header_rel_id.as_deref(),
        footer_rel_id.as_deref(),
    );

    let document_xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\" \
         xmlns:wp=\"http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing\" \
         xmlns:a=\"http://schemas.openxmlformats.org/drawingml/2006/main\" \
         xmlns:pic=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\n\
         <w:body>\n{body_xml}{final_sect}\n</w:body>\n</w:document>\n"
    );

    // 4. Build ancillary OOXML parts.
    let styles_xml = build_styles_xml(body_font);
    let numbering_xml = build_numbering_xml();
    let core_xml = build_core_props_xml(doc);
    let root_rels_xml = build_root_rels_xml();
    let doc_rels_xml = build_document_rels_xml(
        header_info.is_some(),
        footer_info.is_some(),
        !comments.is_empty(),
        &media_assets,
    );
    let content_types_xml = build_content_types_xml(
        header_info.is_some(),
        footer_info.is_some(),
        !comments.is_empty(),
        !media_assets.is_empty(),
    );

    // 5. Assemble PKZIP archive entries deterministically.
    let mut entries: Vec<(&str, Vec<u8>)> = vec![
        ("[Content_Types].xml", content_types_xml.into_bytes()),
        ("_rels/.rels", root_rels_xml.into_bytes()),
        ("docProps/core.xml", core_xml.into_bytes()),
        ("word/_rels/document.xml.rels", doc_rels_xml.into_bytes()),
        ("word/styles.xml", styles_xml.into_bytes()),
        ("word/numbering.xml", numbering_xml.into_bytes()),
        ("word/document.xml", document_xml.into_bytes()),
    ];

    let header_xml;
    if let Some((ht, align)) = header_info {
        header_xml = build_header_footer_xml(true, &ht, align, body_font);
        entries.push(("word/header1.xml", header_xml.into_bytes()));
    }
    let footer_xml;
    if let Some((ft, align)) = footer_info {
        footer_xml = build_header_footer_xml(false, &ft, align, body_font);
        entries.push(("word/footer1.xml", footer_xml.into_bytes()));
    }
    let comments_xml;
    if !comments.is_empty() {
        comments_xml = build_comments_xml(&comments);
        entries.push(("word/comments.xml", comments_xml.into_bytes()));
    }

    let media_refs: Vec<(String, Vec<u8>)> = media_assets
        .iter()
        .map(|m| (m.part_path.clone(), m.png_bytes.clone()))
        .collect();
    let mut all_parts: Vec<(&str, Vec<u8>)> = entries;
    for (p, b) in &media_refs {
        all_parts.push((p.as_str(), b.clone()));
    }

    let archive_entry_count = all_parts.len();
    let docx_bytes = build_pkzip_archive(&all_parts)?;

    // Self-verify emitted DOCX against bounded OOXML validator before returning.
    let report = validate_docx_archive(&docx_bytes, limits, cancel)?;
    if !report.valid_zip_and_xml || !report.valid_ooxml_package {
        return Err(DocIntelError::EngineFailure {
            subsystem: "reconstruct".to_string(),
            code: "DOCX_SELF_VALIDATION_FAILED".to_string(),
            detail: "emitted DOCX failed structural ZIP/XML validation".to_string(),
        });
    }

    Ok(EmittedDocxArtifact {
        docx_bytes,
        archive_entry_count,
        body_elements_emitted,
        embedded_media_count: u32::try_from(media_assets.len()).unwrap_or(0),
        provenance_comments_emitted: u32::try_from(comments.len()).unwrap_or(0),
    })
}

/// Parses and validates an untrusted PKZIP archive strictly against [`ResourceLimits`]
/// (anti-zip-bomb compression-ratio & decompressed-size caps, Zip-Slip path traversal rejection,
/// UTF-8 entry names, CRC-32 verification, and cooperative [`CancelToken`]) (`REQ-SEC-007`).
pub fn validate_pkzip_archive_safe(
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<(String, Vec<u8>)>> {
    cancel.check("pkzip_validate_start")?;
    parse_and_inflate_pkzip_bounded(bytes, limits, cancel)
}

/// Validates a serialized `.docx` ZIP archive cleanly against `limits`: verifies PKZIP structure,
/// enforces [`ResourceLimits::max_archive_uncompressed_bytes`] & [`ResourceLimits::max_archive_compression_ratio`],
/// validates CRC-32 per entry, verifies mandatory OOXML parts, validates XML tag balance, and decodes
/// embedded PNG figures.
pub fn validate_docx_archive(
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<DocxValidationReport> {
    cancel.check("docx_validate_start")?;
    let inflated = parse_and_inflate_pkzip_bounded(bytes, limits, cancel)?;

    let mut has_content_types = false;
    let mut has_root_rels = false;
    let mut has_document = false;
    let mut has_styles = false;
    let mut has_doc_rels = false;
    let mut valid_zip_and_xml = true;
    let mut verified_media_images = 0usize;
    let mut total_uncompressed_bytes = 0u64;

    for (name, data) in &inflated {
        total_uncompressed_bytes = total_uncompressed_bytes.saturating_add(data.len() as u64);
        match name.as_str() {
            "[Content_Types].xml" => has_content_types = true,
            "_rels/.rels" => has_root_rels = true,
            "word/document.xml" => has_document = true,
            "word/styles.xml" => has_styles = true,
            "word/_rels/document.xml.rels" => has_doc_rels = true,
            _ => {}
        }

        if name.ends_with(".xml") || name.ends_with(".rels") {
            let Ok(text) = std::str::from_utf8(data) else {
                valid_zip_and_xml = false;
                continue;
            };
            if !verify_xml_tag_balance(text) {
                valid_zip_and_xml = false;
            }
        } else if name.starts_with("word/media/") && name.ends_with(".png") {
            let img =
                decode_image_from_bytes(data, &ImageDecodeOptions::default(), limits, cancel)?;
            if img.width == 0 || img.height == 0 {
                valid_zip_and_xml = false;
            }
            verified_media_images += 1;
        }
    }

    let valid_ooxml_package =
        has_content_types && has_root_rels && has_document && has_styles && has_doc_rels;

    Ok(DocxValidationReport {
        entry_count: inflated.len(),
        total_uncompressed_bytes,
        valid_zip_and_xml,
        valid_ooxml_package,
        verified_media_images,
    })
}

/// Atomically persists `.docx` or `.pdf` reconstructed bytes to `target_path` using `tempfile` + rename.
pub fn write_reconstructed_file_atomic(target_path: &Path, bytes: &[u8]) -> DocIntelResult<()> {
    let parent = target_path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        std::fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
            code: format!("RECONSTRUCT_MKDIR_{:?}", err.kind()),
        })?;
    }
    let mut temp = NamedTempFile::new_in(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("RECONSTRUCT_TEMP_{:?}", err.kind()),
    })?;
    temp.write_all(bytes)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("RECONSTRUCT_WRITE_{:?}", err.kind()),
        })?;
    temp.as_file()
        .sync_all()
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("RECONSTRUCT_SYNC_{:?}", err.kind()),
        })?;
    temp.persist(target_path)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("RECONSTRUCT_PERSIST_{:?}", err.error.kind()),
        })?;
    Ok(())
}

fn resolve_dominant_font_name(typography: Option<&DocumentTypographyMap>) -> &'static str {
    let Some(map) = typography else {
        return "Roboto";
    };
    let serif_cnt = map
        .blocks
        .iter()
        .filter(|b| b.block_style.generic_family == FontGenericFamily::Serif)
        .count();
    let sans_cnt = map
        .blocks
        .iter()
        .filter(|b| b.block_style.generic_family == FontGenericFamily::SansSerif)
        .count();
    if serif_cnt > sans_cnt {
        "PT Serif"
    } else {
        "Roboto"
    }
}

fn maybe_push_provenance_comment(
    placement: &SolvedBlockPlacement,
    config: &DocxEmitConfig,
    comments: &mut Vec<DocxComment>,
) -> Option<u32> {
    if !config.include_provenance_comments {
        return None;
    }
    let low_conf = placement.block.confidence.value() < config.uncertainty_comment_threshold;
    let inferred = matches!(
        placement.block.provenance,
        Provenance::InferredLayout | Provenance::InferredTypography
    );
    if !low_conf && !inferred {
        return None;
    }
    let id = u32::try_from(comments.len()).unwrap_or(u32::MAX);
    let label = match placement.block.provenance {
        Provenance::RecoveredDirect => "RecoveredDirect",
        Provenance::RecoveredOcr => "RecoveredOcr",
        Provenance::InferredLayout => "InferredLayout",
        Provenance::InferredTypography => "InferredTypography",
    };
    comments.push(DocxComment {
        id,
        author: "DocIntel Local Verifier".to_string(),
        text: format!(
            "Provenance={label} | confidence={:.2}",
            placement.block.confidence.value()
        ),
    });
    Some(id)
}

fn alignment_jc_tag(align: TextAlignment) -> &'static str {
    match align {
        TextAlignment::Left => "",
        TextAlignment::Center => "<w:jc w:val=\"center\"/>",
        TextAlignment::Right => "<w:jc w:val=\"right\"/>",
    }
}

#[allow(clippy::too_many_arguments)]
fn write_block_ooxml(
    out: &mut String,
    placement: &SolvedBlockPlacement,
    typo: Option<&ResolvedBlockTypography>,
    body_pt: f32,
    geom: &PageGeometryPt,
    default_font: &str,
    blob_to_rel: &HashMap<String, String>,
    comment_id: Option<u32>,
    drawing_id_seq: &mut u32,
) {
    let col_left_norm = geom.margin_left_pt / geom.width_pt.max(1.0);
    let pres = resolve_block_ir_presentation(&placement.block, typo, col_left_norm, body_pt);
    let align = infer_block_alignment(placement, geom);
    let jc = alignment_jc_tag(align);
    let font_name = if pres.base_role.generic_family() == FontGenericFamily::SansSerif
        && !default_font.is_empty()
    {
        default_font
    } else {
        pres.base_role.canonical_family_name()
    };
    let space_before_twips = pt_to_twips(placement.space_before_pt).max(0);

    match &placement.block.kind {
        BlockKind::Heading { level, .. } => {
            let lvl = (*level).clamp(1, 6);
            let _ = writeln!(
                out,
                "<w:p><w:pPr><w:pStyle w:val=\"Heading{lvl}\"/>{jc}<w:spacing w:before=\"{space_before_twips}\" w:after=\"120\"/></w:pPr>"
            );
            write_comment_start(out, comment_id);
            write_inline_runs_ooxml(out, &pres.runs, font_name, pres.font_size_pt);
            write_comment_end(out, comment_id);
            out.push_str("</w:p>\n");
        }
        BlockKind::Paragraph { .. } => {
            let style_tag = if pres.is_caption {
                "<w:pStyle w:val=\"Caption\"/>"
            } else {
                ""
            };
            let extra_left_twips = if !pres.is_caption && align == TextAlignment::Left {
                let dx = (placement.block.bbox.x0 - col_left_norm).max(0.0);
                if dx >= 0.025 {
                    pt_to_twips(dx * geom.width_pt).clamp(0, 2160)
                } else {
                    0
                }
            } else {
                0
            };
            let ind_tag = if extra_left_twips > 0 {
                format!("<w:ind w:left=\"{extra_left_twips}\"/>")
            } else {
                String::new()
            };
            let _ = writeln!(
                out,
                "<w:p><w:pPr>{style_tag}{jc}{ind_tag}<w:spacing w:before=\"{space_before_twips}\" w:after=\"100\"/></w:pPr>"
            );
            write_comment_start(out, comment_id);
            write_inline_runs_ooxml(out, &pres.runs, font_name, pres.font_size_pt);
            write_comment_end(out, comment_id);
            out.push_str("</w:p>\n");
        }
        BlockKind::ListItem { ordered, .. } => {
            let num_id = if *ordered { 2 } else { 1 };
            let ilvl = pres.list_level.min(3);
            let _ = writeln!(
                out,
                "<w:p><w:pPr><w:numPr><w:ilvl w:val=\"{ilvl}\"/><w:numId w:val=\"{num_id}\"/></w:numPr>\
                 <w:spacing w:before=\"40\" w:after=\"60\"/></w:pPr>"
            );
            write_comment_start(out, comment_id);
            write_inline_runs_ooxml(out, &pres.runs, font_name, pres.font_size_pt);
            write_comment_end(out, comment_id);
            out.push_str("</w:p>\n");
        }
        BlockKind::Table {
            rows, cols, cells, ..
        } => {
            write_table_ooxml(
                out,
                placement,
                *rows,
                *cols,
                cells,
                font_name,
                pres.font_size_pt,
            );
        }
        BlockKind::Formula { latex } => {
            out.push_str("<w:p><w:pPr><w:jc w:val=\"center\"/><w:spacing w:before=\"120\" w:after=\"120\"/></w:pPr>");
            write_comment_start(out, comment_id);
            let _ = writeln!(
                out,
                "<w:r><w:rPr><w:rFonts w:ascii=\"IBM Plex Mono\" w:hAnsi=\"IBM Plex Mono\"/><w:i/><w:sz w:val=\"{}\"/></w:rPr><w:t xml:space=\"preserve\">{}</w:t></w:r>",
                (pres.font_size_pt.clamp(6.0, 72.0) * 2.0).round() as u32,
                escape_xml(latex)
            );
            write_comment_end(out, comment_id);
            out.push_str("</w:p>\n");
        }
        BlockKind::Figure { blob_ref } => {
            if let Some(rel_id) = blob_to_rel.get(blob_ref) {
                let cx = pt_to_emu(placement.rect_pt.width_pt.max(24.0));
                let cy = pt_to_emu(placement.rect_pt.height_pt.max(24.0));
                let doc_pr_id = *drawing_id_seq;
                *drawing_id_seq = drawing_id_seq.saturating_add(1);
                let _ = writeln!(
                    out,
                    "<w:p><w:pPr><w:jc w:val=\"center\"/><w:spacing w:before=\"120\" w:after=\"120\"/></w:pPr>\
                     <w:r><w:drawing><wp:inline distT=\"0\" distB=\"0\" distL=\"0\" distR=\"0\">\
                     <wp:extent cx=\"{cx}\" cy=\"{cy}\"/>\
                     <wp:docPr id=\"{doc_pr_id}\" name=\"Figure{doc_pr_id}\"/>\
                     <a:graphic><a:graphicData uri=\"http://schemas.openxmlformats.org/drawingml/2006/picture\">\
                     <pic:pic><pic:nvPicPr><pic:cNvPr id=\"{doc_pr_id}\" name=\"Figure{doc_pr_id}.png\"/><pic:cNvPicPr/></pic:nvPicPr>\
                     <pic:blipFill><a:blip r:embed=\"{rel_id}\"/><a:stretch><a:fillRect/></a:stretch></pic:blipFill>\
                     <pic:spPr><a:xfrm><a:off x=\"0\" y=\"0\"/><a:ext cx=\"{cx}\" cy=\"{cy}\"/></a:xfrm>\
                     <a:prstGeom prst=\"rect\"><a:avLst/></a:prstGeom></pic:spPr>\
                     </pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"
                );
            } else {
                let _ = writeln!(
                    out,
                    "<w:p><w:r><w:t>[Figure: {}]</w:t></w:r></w:p>",
                    escape_xml(blob_ref)
                );
            }
        }
        BlockKind::HeaderFooter { .. } => {
            let _ = writeln!(out, "<w:p><w:pPr>{jc}</w:pPr>");
            write_inline_runs_ooxml(out, &pres.runs, font_name, pres.font_size_pt);
            out.push_str("</w:p>\n");
        }
    }
}

fn write_table_ooxml(
    out: &mut String,
    placement: &SolvedBlockPlacement,
    rows: u32,
    cols: u32,
    cells: &[TableCell],
    font_name: &str,
    size_pt: f32,
) {
    let total_twips = pt_to_twips(placement.rect_pt.width_pt.max(120.0)).max(2400);
    let col_cnt = usize::try_from(cols.max(1)).unwrap_or(1);
    let col_twips = (total_twips / i32::try_from(col_cnt).unwrap_or(1)).max(360);

    out.push_str(
        "<w:tbl><w:tblPr><w:tblStyle w:val=\"TableGrid\"/>\
         <w:tblBorders>\
         <w:top w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"94A3B8\"/>\
         <w:left w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"94A3B8\"/>\
         <w:bottom w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"94A3B8\"/>\
         <w:right w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"94A3B8\"/>\
         <w:insideH w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
         <w:insideV w:val=\"single\" w:sz=\"4\" w:space=\"0\" w:color=\"CBD5E1\"/>\
         </w:tblBorders></w:tblPr>\n<w:tblGrid>",
    );
    for _ in 0..col_cnt {
        let _ = write!(out, "<w:gridCol w:w=\"{col_twips}\"/>");
    }
    out.push_str("</w:tblGrid>\n");

    let r_cnt = usize::try_from(rows.max(1)).unwrap_or(1);
    let mut anchor_map: HashMap<(u32, u32), &TableCell> = HashMap::new();
    // (skip_horizontal, vmerge_continuation_col_span)
    let mut covered_map: HashMap<(u32, u32), (bool, u32)> = HashMap::new();

    for c in cells {
        anchor_map.insert((c.row, c.col), c);
        let h_span = c.col_span.max(1);
        for dr in 0..c.row_span.max(1) {
            for dc in 0..h_span {
                if dr == 0 && dc == 0 {
                    continue;
                }
                covered_map.insert(
                    (c.row + dr, c.col + dc),
                    (dc > 0, if dr > 0 && dc == 0 { h_span } else { 0 }),
                );
            }
        }
    }

    for r in 0..r_cnt as u32 {
        out.push_str("<w:tr>");
        let mut c = 0u32;
        while c < cols {
            if let Some(&(skip_h, vmerge_col_span)) = covered_map.get(&(r, c)) {
                if skip_h {
                    c += 1;
                    continue;
                }
                if vmerge_col_span > 0 {
                    out.push_str("<w:tc><w:tcPr>");
                    if vmerge_col_span > 1 {
                        let _ = write!(out, "<w:gridSpan w:val=\"{vmerge_col_span}\"/>");
                    }
                    out.push_str("<w:vMerge/></w:tcPr><w:p/></w:tc>");
                    c += vmerge_col_span;
                    continue;
                }
            }
            if let Some(&cell) = anchor_map.get(&(r, c)) {
                let h_span = cell.col_span.max(1);
                let v_span = cell.row_span.max(1);
                out.push_str("<w:tc><w:tcPr>");
                if h_span > 1 {
                    let _ = write!(out, "<w:gridSpan w:val=\"{h_span}\"/>");
                }
                if v_span > 1 {
                    out.push_str("<w:vMerge w:val=\"restart\"/>");
                }
                if r == 0 && rows >= 2 {
                    out.push_str("<w:shd w:val=\"clear\" w:color=\"auto\" w:fill=\"F1F5F9\"/>");
                }
                out.push_str("</w:tcPr><w:p>");
                write_text_spans_runs(
                    out,
                    &cell.spans,
                    font_name,
                    size_pt,
                    r == 0 && rows >= 2,
                    false,
                );
                out.push_str("</w:p></w:tc>");
                c += h_span;
            } else {
                out.push_str("<w:tc><w:p/></w:tc>");
                c += 1;
            }
        }
        out.push_str("</w:tr>\n");
    }
    out.push_str("</w:tbl>\n");
}

fn write_inline_runs_ooxml(
    out: &mut String,
    runs: &[InlineTextRun],
    default_font: &str,
    size_pt: f32,
) {
    let half_pts = (size_pt.clamp(6.0, 72.0) * 2.0).round() as u32;
    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let font_name = if run.is_monospace {
            "IBM Plex Mono"
        } else if !default_font.is_empty() && !run.role.canonical_family_name().contains("Serif") {
            default_font
        } else {
            run.role.canonical_family_name()
        };
        let r_u8 = (run.color_rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        let g_u8 = (run.color_rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8;
        let b_u8 = (run.color_rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8;
        out.push_str("<w:r><w:rPr>");
        let _ = write!(
            out,
            "<w:rFonts w:ascii=\"{}\" w:hAnsi=\"{}\" w:cs=\"{}\"/>",
            escape_xml(font_name),
            escape_xml(font_name),
            escape_xml(font_name)
        );
        if run.is_bold {
            out.push_str("<w:b/>");
        }
        if run.is_italic {
            out.push_str("<w:i/>");
        }
        if run.is_underline {
            out.push_str("<w:u w:val=\"single\"/>");
        }
        let _ = write!(
            out,
            "<w:color w:val=\"{r_u8:02X}{g_u8:02X}{b_u8:02X}\"/>\
             <w:sz w:val=\"{half_pts}\"/><w:szCs w:val=\"{half_pts}\"/>"
        );
        out.push_str("</w:rPr><w:t xml:space=\"preserve\">");
        out.push_str(&escape_xml(&run.text));
        out.push_str("</w:t></w:r>");
    }
}

fn write_text_spans_runs(
    out: &mut String,
    spans: &[TextSpan],
    font_name: &str,
    size_pt: f32,
    bold: bool,
    italic: bool,
) {
    if spans.is_empty() {
        return;
    }
    let half_pts = (size_pt.clamp(6.0, 72.0) * 2.0).round() as u32;
    let joined = spans
        .iter()
        .map(|s| s.text.trim())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        return;
    }
    out.push_str("<w:r><w:rPr>");
    let _ = write!(
        out,
        "<w:rFonts w:ascii=\"{}\" w:hAnsi=\"{}\" w:cs=\"{}\"/>",
        escape_xml(font_name),
        escape_xml(font_name),
        escape_xml(font_name)
    );
    if bold {
        out.push_str("<w:b/>");
    }
    if italic {
        out.push_str("<w:i/>");
    }
    let _ = write!(
        out,
        "<w:sz w:val=\"{half_pts}\"/><w:szCs w:val=\"{half_pts}\"/>"
    );
    out.push_str("</w:rPr><w:t xml:space=\"preserve\">");
    out.push_str(&escape_xml(&joined));
    out.push_str("</w:t></w:r>");
}

fn write_comment_start(out: &mut String, comment_id: Option<u32>) {
    if let Some(id) = comment_id {
        let _ = write!(out, "<w:commentRangeStart w:id=\"{id}\"/>");
    }
}

fn write_comment_end(out: &mut String, comment_id: Option<u32>) {
    if let Some(id) = comment_id {
        let _ = write!(
            out,
            "<w:commentRangeEnd w:id=\"{id}\"/><w:r><w:commentReference w:id=\"{id}\"/></w:r>"
        );
    }
}

fn write_section_pr_xml(
    out: &mut String,
    geom: &PageGeometryPt,
    col_count: u32,
    continuous: bool,
    header_rel_id: Option<&str>,
    footer_rel_id: Option<&str>,
) {
    out.push_str("<w:sectPr>");
    if continuous {
        out.push_str("<w:type w:val=\"continuous\"/>");
    }
    if let Some(rid) = header_rel_id {
        let _ = write!(
            out,
            "<w:headerReference w:type=\"default\" r:id=\"{rid}\"/>"
        );
    }
    if let Some(rid) = footer_rel_id {
        let _ = write!(
            out,
            "<w:footerReference w:type=\"default\" r:id=\"{rid}\"/>"
        );
    }
    let w_twips = pt_to_twips(geom.width_pt).max(1440);
    let h_twips = pt_to_twips(geom.height_pt).max(1440);
    let _ = write!(out, "<w:pgSz w:w=\"{w_twips}\" w:h=\"{h_twips}\"");
    if geom.width_pt > geom.height_pt {
        out.push_str(" w:orient=\"landscape\"");
    }
    out.push_str("/>");
    let _ = write!(
        out,
        "<w:pgMar w:top=\"{}\" w:right=\"{}\" w:bottom=\"{}\" w:left=\"{}\" w:header=\"720\" w:footer=\"720\" w:gutter=\"0\"/>",
        pt_to_twips(geom.margin_top_pt).max(180),
        pt_to_twips(geom.margin_right_pt).max(180),
        pt_to_twips(geom.margin_bottom_pt).max(180),
        pt_to_twips(geom.margin_left_pt).max(180),
    );
    if col_count > 1 {
        let _ = write!(out, "<w:cols w:num=\"{col_count}\" w:space=\"420\"/>");
    }
    out.push_str("</w:sectPr>");
}

fn build_styles_xml(body_font: &str) -> String {
    let f = escape_xml(body_font);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n\
         <w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\">\
         <w:name w:val=\"Normal\"/><w:rPr><w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\"/><w:sz w:val=\"22\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading1\"><w:name w:val=\"heading 1\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:sz w:val=\"40\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading2\"><w:name w:val=\"heading 2\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:sz w:val=\"31\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading3\"><w:name w:val=\"heading 3\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:sz w:val=\"26\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading4\"><w:name w:val=\"heading 4\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:sz w:val=\"23\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading5\"><w:name w:val=\"heading 5\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:sz w:val=\"21\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Heading6\"><w:name w:val=\"heading 6\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:b/><w:i/><w:sz w:val=\"19\"/></w:rPr></w:style>\n\
         <w:style w:type=\"paragraph\" w:styleId=\"Caption\"><w:name w:val=\"caption\"/><w:basedOn w:val=\"Normal\"/><w:rPr><w:i/><w:color w:val=\"334155\"/><w:sz w:val=\"19\"/></w:rPr></w:style>\n\
         <w:style w:type=\"table\" w:styleId=\"TableGrid\"><w:name w:val=\"Table Grid\"/></w:style>\n\
         </w:styles>\n"
    )
}

fn build_numbering_xml() -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:numbering xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n",
    );
    xml.push_str("<w:abstractNum w:abstractNumId=\"0\">");
    for (ilvl, glyph) in ["•", "◦", "▪", "–"].iter().enumerate() {
        let left = 720 + ilvl * 360;
        let _ = write!(
            xml,
            "<w:lvl w:ilvl=\"{ilvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"bullet\"/>\
             <w:lvlText w:val=\"{glyph}\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
        );
    }
    xml.push_str("</w:abstractNum>\n");
    xml.push_str("<w:abstractNum w:abstractNumId=\"1\">");
    for (ilvl, (fmt, text)) in [
        ("decimal", "%1."),
        ("lowerLetter", "%2."),
        ("lowerRoman", "%3."),
        ("decimal", "%4."),
    ]
    .iter()
    .enumerate()
    {
        let left = 720 + ilvl * 360;
        let _ = write!(
            xml,
            "<w:lvl w:ilvl=\"{ilvl}\"><w:start w:val=\"1\"/><w:numFmt w:val=\"{fmt}\"/>\
             <w:lvlText w:val=\"{text}\"/><w:pPr><w:ind w:left=\"{left}\" w:hanging=\"360\"/></w:pPr></w:lvl>"
        );
    }
    xml.push_str(
        "</w:abstractNum>\n\
         <w:num w:numId=\"1\"><w:abstractNumId w:val=\"0\"/></w:num>\n\
         <w:num w:numId=\"2\"><w:abstractNumId w:val=\"1\"/></w:num>\n\
         </w:numbering>\n",
    );
    xml
}

fn build_core_props_xml(doc: &DocumentIr) -> String {
    let title = escape_xml(doc.metadata.title.as_deref().unwrap_or(&doc.doc_id.0));
    let author = escape_xml(
        doc.metadata
            .author
            .as_deref()
            .unwrap_or("Local Document Intelligence"),
    );
    let lang = escape_xml(doc.metadata.language.as_deref().unwrap_or("en"));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n\
         <dc:title>{title}</dc:title>\n\
         <dc:creator>{author}</dc:creator>\n\
         <dc:language>{lang}</dc:language>\n\
         </cp:coreProperties>\n"
    )
}

fn build_header_footer_xml(
    is_header: bool,
    text: &str,
    align: TextAlignment,
    font: &str,
) -> String {
    let tag = if is_header { "hdr" } else { "ftr" };
    let jc = alignment_jc_tag(align);
    let f = escape_xml(font);
    let t = escape_xml(text);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:{tag} xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n\
         <w:p><w:pPr>{jc}</w:pPr><w:r><w:rPr><w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\"/><w:color w:val=\"475569\"/><w:sz w:val=\"18\"/></w:rPr>\
         <w:t xml:space=\"preserve\">{t}</w:t></w:r></w:p>\n</w:{tag}>\n"
    )
}

fn build_comments_xml(comments: &[DocxComment]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <w:comments xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">\n",
    );
    for c in comments {
        let _ = writeln!(
            xml,
            "<w:comment w:id=\"{}\" w:author=\"{}\" w:initials=\"DI\">\
             <w:p><w:r><w:t>{}</w:t></w:r></w:p></w:comment>",
            c.id,
            escape_xml(&c.author),
            escape_xml(&c.text)
        );
    }
    xml.push_str("</w:comments>\n");
    xml
}

fn build_root_rels_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
     <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
     <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>\n\
     <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/>\n\
     </Relationships>\n".to_string()
}

fn build_document_rels_xml(
    has_header: bool,
    has_footer: bool,
    has_comments: bool,
    media: &[MediaAsset],
) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
         <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>\n\
         <Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering\" Target=\"numbering.xml\"/>\n",
    );
    if has_header {
        xml.push_str("<Relationship Id=\"rId3\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/header\" Target=\"header1.xml\"/>\n");
    }
    if has_footer {
        xml.push_str("<Relationship Id=\"rId4\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer\" Target=\"footer1.xml\"/>\n");
    }
    if has_comments {
        xml.push_str("<Relationship Id=\"rId5\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments\" Target=\"comments.xml\"/>\n");
    }
    for m in media {
        let target = m.part_path.strip_prefix("word/").unwrap_or(&m.part_path);
        let _ = writeln!(
            xml,
            "<Relationship Id=\"{}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/image\" Target=\"{}\"/>",
            m.rel_id,
            escape_xml(target)
        );
    }
    xml.push_str("</Relationships>\n");
    xml
}

fn build_content_types_xml(
    has_header: bool,
    has_footer: bool,
    has_comments: bool,
    has_media: bool,
) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n",
    );
    if has_media {
        xml.push_str("<Default Extension=\"png\" ContentType=\"image/png\"/>\n");
    }
    xml.push_str(
        "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n\
         <Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/>\n\
         <Override PartName=\"/word/numbering.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml\"/>\n\
         <Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>\n",
    );
    if has_header {
        xml.push_str("<Override PartName=\"/word/header1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml\"/>\n");
    }
    if has_footer {
        xml.push_str("<Override PartName=\"/word/footer1.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml\"/>\n");
    }
    if has_comments {
        xml.push_str("<Override PartName=\"/word/comments.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml\"/>\n");
    }
    xml.push_str("</Types>\n");
    xml
}

pub(crate) fn escape_xml(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if !c.is_control() || matches!(c, '\t' | '\n' | '\r') => out.push(c),
            _ => {}
        }
    }
    out
}

pub(crate) fn verify_xml_tag_balance(xml: &str) -> bool {
    let trimmed = xml.trim();
    if trimmed.is_empty() {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let mut stack: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut seen_root = false;

    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<?") {
            let Some(end) = trimmed[i + 2..].find("?>") else {
                return false;
            };
            i += 2 + end + 2;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            let Some(end) = trimmed[i + 4..].find("-->") else {
                return false;
            };
            i += 4 + end + 3;
            continue;
        }
        // Scan until closing '>' respecting quoted attributes.
        let mut j = i + 1;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            if let Some(q) = quote {
                if b == q {
                    quote = None;
                }
            } else if b == b'"' || b == b'\'' {
                quote = Some(b);
            } else if b == b'>' {
                break;
            }
            j += 1;
        }
        if j >= bytes.len() || quote.is_some() {
            return false;
        }

        let inner = trimmed[i + 1..j].trim();
        if inner.is_empty() {
            return false;
        }
        if let Some(close_name) = inner.strip_prefix('/') {
            let name = close_name.split_whitespace().next().unwrap_or("");
            if stack.pop().as_deref() != Some(name) {
                return false;
            }
        } else {
            let self_closing = inner.ends_with('/');
            let name = inner
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("");
            if name.is_empty() {
                return false;
            }
            if !self_closing {
                if stack.is_empty() {
                    if seen_root {
                        return false;
                    }
                    seen_root = true;
                }
                stack.push(name.to_string());
            } else if stack.is_empty() {
                seen_root = true;
            }
        }
        i = j + 1;
    }

    seen_root && stack.is_empty()
}

// ============================================================================
// Pure-Rust Bounded PKZIP Writer & Anti-Bomb Archive Verifier (`flate2` + `crc32fast`)
// ============================================================================

struct ZipEntryMeta {
    name: Vec<u8>,
    crc32: u32,
    comp_size: u32,
    uncomp_size: u32,
    method: u16,
    local_offset: u32,
}

pub(crate) fn build_pkzip_archive(entries: &[(&str, Vec<u8>)]) -> DocIntelResult<Vec<u8>> {
    let mut out = Vec::new();
    let mut metas = Vec::with_capacity(entries.len());

    for &(name, ref data) in entries {
        let local_offset = u32::try_from(out.len()).map_err(|_| {
            DocIntelError::limit_exceeded("max_docx_archive_bytes", u64::MAX, u64::from(u32::MAX))
        })?;
        let uncomp_size = u32::try_from(data.len()).map_err(|_| {
            DocIntelError::limit_exceeded("max_docx_entry_bytes", u64::MAX, u64::from(u32::MAX))
        })?;
        let mut crc = crc32fast::Hasher::new();
        crc.update(data);
        let crc32 = crc.finalize();

        let (method, payload): (u16, Vec<u8>) = if data.len() > 64 {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).map_err(|_| DocIntelError::IoFailure {
                code: "ZIP_DEFLATE_WRITE".to_string(),
            })?;
            let deflated = enc.finish().map_err(|_| DocIntelError::IoFailure {
                code: "ZIP_DEFLATE_FINISH".to_string(),
            })?;
            if deflated.len() < data.len() {
                (8u16, deflated)
            } else {
                (0u16, data.clone())
            }
        } else {
            (0u16, data.clone())
        };
        let comp_size = u32::try_from(payload.len()).unwrap_or(u32::MAX);
        let name_bytes = name.as_bytes().to_vec();
        let name_len = u16::try_from(name_bytes.len()).unwrap_or(0);

        // Local file header (`PK\x03\x04`)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed 2.0
        out.extend_from_slice(&0u16.to_le_bytes()); // flags
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc32.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&name_bytes);
        out.extend_from_slice(&payload);

        metas.push(ZipEntryMeta {
            name: name_bytes,
            crc32,
            comp_size,
            uncomp_size,
            method,
            local_offset,
        });
    }

    let cd_offset = u32::try_from(out.len()).unwrap_or(u32::MAX);
    for m in &metas {
        let name_len = u16::try_from(m.name.len()).unwrap_or(0);
        out.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&m.method.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&m.crc32.to_le_bytes());
        out.extend_from_slice(&m.comp_size.to_le_bytes());
        out.extend_from_slice(&m.uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&m.local_offset.to_le_bytes());
        out.extend_from_slice(&m.name);
    }

    let cd_size = u32::try_from(out.len())
        .unwrap_or(u32::MAX)
        .saturating_sub(cd_offset);
    let total_entries = u16::try_from(metas.len()).unwrap_or(u16::MAX);

    // End of central directory (`PK\x05\x06`)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&total_entries.to_le_bytes());
    out.extend_from_slice(&total_entries.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

pub(crate) fn parse_and_inflate_pkzip_bounded(
    bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<(String, Vec<u8>)>> {
    if bytes.len() < 22 || &bytes[0..4] != b"PK\x03\x04" {
        return Err(DocIntelError::invalid_input(
            "INVALID_DOCX_ZIP_MAGIC",
            "buffer does not start with a PKZIP local file header",
        ));
    }

    let mut pos = 0usize;
    let mut total_uncomp = 0u64;
    let mut entries = Vec::new();

    while pos + 4 <= bytes.len() && &bytes[pos..pos + 4] == b"PK\x03\x04" {
        cancel.check("docx_zip_entry")?;
        if pos + 30 > bytes.len() {
            return Err(DocIntelError::invalid_input(
                "TRUNCATED_ZIP_HEADER",
                "truncated PKZIP local header",
            ));
        }

        let method = u16::from_le_bytes([bytes[pos + 8], bytes[pos + 9]]);
        let expected_crc = u32::from_le_bytes([
            bytes[pos + 14],
            bytes[pos + 15],
            bytes[pos + 16],
            bytes[pos + 17],
        ]);
        let comp_size = usize::try_from(u32::from_le_bytes([
            bytes[pos + 18],
            bytes[pos + 19],
            bytes[pos + 20],
            bytes[pos + 21],
        ]))
        .unwrap_or(usize::MAX);
        let declared_uncomp = u64::from(u32::from_le_bytes([
            bytes[pos + 22],
            bytes[pos + 23],
            bytes[pos + 24],
            bytes[pos + 25],
        ]));
        let name_len = usize::from(u16::from_le_bytes([bytes[pos + 26], bytes[pos + 27]]));
        let extra_len = usize::from(u16::from_le_bytes([bytes[pos + 28], bytes[pos + 29]]));

        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let data_end = data_start.checked_add(comp_size).ok_or_else(|| {
            DocIntelError::invalid_input("ZIP_OFFSET_OVERFLOW", "PKZIP payload length overflow")
        })?;
        if data_end > bytes.len() {
            return Err(DocIntelError::invalid_input(
                "TRUNCATED_ZIP_PAYLOAD",
                "PKZIP entry extends past archive end",
            ));
        }

        let name = std::str::from_utf8(&bytes[name_start..name_start + name_len])
            .map_err(|_| {
                DocIntelError::invalid_input("ZIP_INVALID_UTF8_NAME", "PKZIP entry name not UTF-8")
            })?
            .to_owned();
        ResourceLimits::validate_safe_relative_path(&name)?;

        // Anti-zip-bomb check BEFORE inflating (`limits.validate_archive_entry` enforces size & compression ratio).
        limits.validate_archive_entry(comp_size as u64, declared_uncomp)?;
        let next_total = total_uncomp.saturating_add(declared_uncomp);
        if next_total > limits.max_archive_uncompressed_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_archive_uncompressed_bytes",
                next_total,
                limits.max_archive_uncompressed_bytes,
            ));
        }

        let raw = &bytes[data_start..data_end];
        let max_by_ratio = (raw.len() as u64)
            .saturating_mul(u64::from(limits.max_archive_compression_ratio).saturating_add(1))
            .saturating_sub(1)
            .max(4096);
        let max_remaining = limits.max_archive_uncompressed_bytes - total_uncomp;
        let entry_read_cap = max_remaining.min(max_by_ratio);
        let inflated = match method {
            0 => {
                limits.validate_archive_entry(raw.len() as u64, raw.len() as u64)?;
                raw.to_vec()
            }
            8 => {
                let mut dec = DeflateDecoder::new(raw);
                let mut out = Vec::new();
                dec.by_ref()
                    .take(entry_read_cap.saturating_add(1))
                    .read_to_end(&mut out)
                    .map_err(|_| {
                        DocIntelError::invalid_input(
                            "CORRUPT_ZIP_DEFLATE",
                            "corrupt DEFLATE stream",
                        )
                    })?;
                if (out.len() as u64) > entry_read_cap && max_by_ratio < max_remaining {
                    return Err(DocIntelError::limit_exceeded(
                        "max_archive_compression_ratio",
                        (out.len() as u64) / (raw.len().max(1) as u64),
                        u64::from(limits.max_archive_compression_ratio),
                    ));
                }
                // Re-validate actual inflated byte ratio so spoofed local-header `uncompressed_size`
                // cannot smuggle a compression bomb past pre-flight checks.
                limits.validate_archive_entry(raw.len() as u64, out.len() as u64)?;
                let post_total = total_uncomp.saturating_add(out.len() as u64);
                if post_total > limits.max_archive_uncompressed_bytes {
                    return Err(DocIntelError::limit_exceeded(
                        "max_archive_uncompressed_bytes",
                        post_total,
                        limits.max_archive_uncompressed_bytes,
                    ));
                }
                out
            }
            _ => {
                return Err(DocIntelError::invalid_input(
                    "UNSUPPORTED_ZIP_METHOD",
                    format!("unsupported PKZIP compression method {method}"),
                ));
            }
        };

        let mut crc = crc32fast::Hasher::new();
        crc.update(&inflated);
        if crc.finalize() != expected_crc {
            return Err(DocIntelError::invalid_input(
                "ZIP_CRC_MISMATCH",
                "PKZIP entry CRC-32 mismatch",
            ));
        }

        total_uncomp = total_uncomp.saturating_add(inflated.len() as u64);
        entries.push((name, inflated));
        pos = data_end;
    }

    if entries.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_DOCX_ARCHIVE",
            "DOCX archive contains no entries",
        ));
    }

    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_layout::{solve_document_layout, PageLayoutConfig};
    use crate::typography::{estimate_document_typography, OflFallbackCatalog};
    use docintel_image::{encode_image_bytes, ImageBuffer, ImageFormatKind, PixelFormat};
    use docintel_types::ir::{
        BlockIr, DocumentMetadata, PageIr, TableCell, CURRENT_IR_SCHEMA_VERSION,
    };
    use docintel_types::{DocumentId, NormalizedBBox, PageIndex};
    use tempfile::TempDir;

    fn span(
        text: &str,
        bbox: NormalizedBBox,
        conf: f32,
        prov: Provenance,
    ) -> DocIntelResult<TextSpan> {
        Ok(TextSpan {
            text: text.to_string(),
            bbox,
            confidence: docintel_types::Confidence::new(conf)?,
            provenance: prov,
            is_handwritten: false,
        })
    }

    #[test]
    fn emits_and_validates_ooxml_docx_with_tables_lists_comments_and_figures() -> DocIntelResult<()>
    {
        let dir = TempDir::new().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".to_string(),
        })?;
        let store = BlobStore::open(dir.path())?;
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();

        // Store a genuine 16x16 PNG emblem inside BlobStore.
        let mut rgb = Vec::with_capacity(16 * 16 * 3);
        for _ in 0..(16 * 16) {
            rgb.extend_from_slice(&[25, 110, 210]);
        }
        let img = ImageBuffer::new(16, 16, PixelFormat::Rgb8, rgb, None)?;
        let png = encode_image_bytes(&img, ImageFormatKind::Png, 95)?;
        let blob = store.put_bytes(&png, &limits)?;
        let blob_ref = format!("sha256:{}", blob.sha256);

        let b_hdr = NormalizedBBox::new(0.10, 0.02, 0.45, 0.04)?;
        let b_h1 = NormalizedBBox::new(0.10, 0.08, 0.85, 0.12)?;
        let b_col1 = NormalizedBBox::new(0.10, 0.16, 0.46, 0.25)?;
        let b_col2 = NormalizedBBox::new(0.54, 0.16, 0.90, 0.25)?;
        let b_tbl = NormalizedBBox::new(0.10, 0.30, 0.90, 0.48)?;
        let b_eq = NormalizedBBox::new(0.20, 0.52, 0.65, 0.57)?;
        let b_fig = NormalizedBBox::new(0.20, 0.60, 0.60, 0.78)?;
        let b_ftr = NormalizedBBox::new(0.45, 0.95, 0.55, 0.97)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("doc-561-docx".to_string()),
            metadata: DocumentMetadata {
                title: Some("OOXML Verification Spec".to_string()),
                author: Some("Local Reviewer".to_string()),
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
                        bbox: b_hdr,
                        confidence: docintel_types::Confidence::new(0.99)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::HeaderFooter {
                            is_header: true,
                            spans: vec![span(
                                "Confidential Local Draft",
                                b_hdr,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b_h1,
                        confidence: docintel_types::Confidence::new(0.99)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Heading {
                            level: 1,
                            spans: vec![span(
                                "Overview & Guarantees",
                                b_h1,
                                0.99,
                                Provenance::RecoveredDirect,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b_col1,
                        confidence: docintel_types::Confidence::new(0.64)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::Paragraph {
                            spans: vec![span(
                                "Alpha <tag> & uncertain prose",
                                b_col1,
                                0.64,
                                Provenance::RecoveredOcr,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 3,
                        bbox: b_col2,
                        confidence: docintel_types::Confidence::new(0.92)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::ListItem {
                            ordered: true,
                            spans: vec![span(
                                "1. Enforce offline execution",
                                b_col2,
                                0.92,
                                Provenance::RecoveredOcr,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 4,
                        bbox: b_tbl,
                        confidence: docintel_types::Confidence::new(0.93)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Table {
                            rows: 2,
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
                                    col_span: 2,
                                    spans: vec![span(
                                        "Merged Banner",
                                        b_tbl,
                                        0.94,
                                        Provenance::RecoveredOcr,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 0,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![span(
                                        "Key",
                                        b_tbl,
                                        0.93,
                                        Provenance::RecoveredOcr,
                                    )?],
                                },
                                TableCell {
                                    row: 1,
                                    col: 1,
                                    row_span: 1,
                                    col_span: 1,
                                    spans: vec![span(
                                        "Local",
                                        b_tbl,
                                        0.95,
                                        Provenance::RecoveredOcr,
                                    )?],
                                },
                            ],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 5,
                        bbox: b_eq,
                        confidence: docintel_types::Confidence::new(0.91)?,
                        provenance: Provenance::RecoveredOcr,
                        kind: BlockKind::Formula {
                            latex: "x^2 + y^2 = r^2".to_string(),
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 6,
                        bbox: b_fig,
                        confidence: docintel_types::Confidence::new(1.0)?,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Figure { blob_ref },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 7,
                        bbox: b_ftr,
                        confidence: docintel_types::Confidence::new(0.99)?,
                        provenance: Provenance::InferredLayout,
                        kind: BlockKind::HeaderFooter {
                            is_header: false,
                            spans: vec![span("Page 1", b_ftr, 0.99, Provenance::RecoveredDirect)?],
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
        let artifact = emit_reconstructed_docx(
            &solved,
            Some(&typo),
            Some(&store),
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;

        assert_eq!(artifact.embedded_media_count, 1);
        assert!(artifact.provenance_comments_emitted >= 1);
        assert_eq!(artifact.body_elements_emitted, 6);

        let out_path = dir.path().join("reconstructed.docx");
        write_reconstructed_file_atomic(&out_path, &artifact.docx_bytes)?;
        let disk_bytes = std::fs::read(&out_path).map_err(|_| DocIntelError::IoFailure {
            code: "READ_BACK".to_string(),
        })?;
        let report = validate_docx_archive(&disk_bytes, &limits, &cancel)?;
        assert!(report.valid_zip_and_xml);
        assert!(report.valid_ooxml_package);
        assert_eq!(report.verified_media_images, 1);

        // Verify escaped text, merged table gridSpan, columns, list marker stripping, and comments XML.
        let parts: HashMap<String, Vec<u8>> =
            parse_and_inflate_pkzip_bounded(&disk_bytes, &limits, &cancel)?
                .into_iter()
                .collect();
        let doc_xml = std::str::from_utf8(
            parts
                .get("word/document.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing document.xml"))?,
        )
        .unwrap_or("");
        assert!(doc_xml.contains("<w:pStyle w:val=\"Heading1\"/>"));
        assert!(doc_xml.contains("Overview &amp; Guarantees"));
        assert!(doc_xml.contains("Alpha &lt;tag&gt; &amp; uncertain prose"));
        assert!(doc_xml.contains("<w:cols w:num=\"2\""));
        assert!(doc_xml.contains("<w:gridSpan w:val=\"2\"/>"));
        assert!(doc_xml.contains("<w:numId w:val=\"2\"/>"));
        assert!(doc_xml.contains("<a:blip r:embed=\"rId10\"/>"));
        assert!(doc_xml.contains("Enforce offline execution"));

        let comments_xml = std::str::from_utf8(
            parts
                .get("word/comments.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing comments.xml"))?,
        )
        .unwrap_or("");
        assert!(comments_xml.contains("Provenance=InferredLayout"));
        Ok(())
    }

    #[test]
    fn rejects_zip_bomb_bounds_and_corrupt_docx_archives() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let mut limits = ResourceLimits::default();
        assert!(validate_docx_archive(b"NOT_A_ZIP", &limits, &cancel).is_err());

        // Highly compressible 100 KB block exceeds tight archive limit (10 KB).
        let big = vec![b'A'; 100_000];
        let bomb_zip = build_pkzip_archive(&[("[Content_Types].xml", big)])?;
        limits.max_archive_uncompressed_bytes = 10_000;
        let err = validate_docx_archive(&bomb_zip, &limits, &cancel)
            .err()
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "expected bomb error"))?;
        assert!(matches!(err, DocIntelError::ResourceLimitExceeded { .. }));
        Ok(())
    }

    #[test]
    fn merged_2d_table_cells_emit_consistent_ooxml_grid_spans() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let box_t = NormalizedBBox::new(0.08, 0.12, 0.92, 0.35)?;
        let span = |t: &str| -> DocIntelResult<TextSpan> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: box_t,
                confidence: docintel_types::Confidence::new(0.95)?,
                provenance: Provenance::RecoveredOcr,
                is_handwritten: false,
            })
        };
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("docx-2d-merge".to_string()),
            metadata: DocumentMetadata::default(),
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: box_t,
                    confidence: docintel_types::Confidence::new(0.95)?,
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
                                spans: vec![span("Combined Header")?],
                            },
                            TableCell {
                                row: 0,
                                col: 2,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("Status")?],
                            },
                            TableCell {
                                row: 1,
                                col: 2,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("OK")?],
                            },
                        ],
                    },
                    lines: Vec::new(),
                }],
            }],
        };
        let solved = crate::page_layout::solve_document_layout(
            &doc,
            None,
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let art = emit_reconstructed_docx(
            &solved,
            None,
            None,
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let rep = validate_docx_archive(&art.docx_bytes, &limits, &cancel)?;
        assert!(rep.valid_zip_and_xml && rep.valid_ooxml_package);

        let parts: HashMap<String, Vec<u8>> =
            parse_and_inflate_pkzip_bounded(&art.docx_bytes, &limits, &cancel)?
                .into_iter()
                .collect();
        let doc_xml = std::str::from_utf8(
            parts
                .get("word/document.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing document.xml"))?,
        )
        .unwrap_or("");
        assert!(doc_xml.contains("<w:gridSpan w:val=\"2\"/><w:vMerge w:val=\"restart\"/>"));
        assert!(doc_xml.contains("<w:gridSpan w:val=\"2\"/><w:vMerge/>"));
        assert_eq!(doc_xml.matches("<w:tr>").count(), 2);
        Ok(())
    }

    #[test]
    fn rich_page1_and_page2_hierarchy_lists_captions_footers_and_merged_tables_match_between_pdf_and_docx(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let limits = ResourceLimits::default();
        let tmp = tempfile::tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMP_DIR".into(),
        })?;
        let store = BlobStore::open(tmp.path().join("blobs"))?;

        // Minimal 16x16 valid PNG stored for Page 2 Figure 1.1
        let fig_rgb = [40u8, 110, 220].repeat(16 * 16);
        let fig_buf = docintel_image::ImageBuffer::new(
            16,
            16,
            docintel_image::PixelFormat::Rgb8,
            fig_rgb,
            None,
        )?;
        let fig_png =
            docintel_image::encode_image_bytes(&fig_buf, docintel_image::ImageFormatKind::Png, 90)?;
        let fig_blob = store.put_bytes(&fig_png, &limits)?;
        let blob_ref = format!("sha256:{}", fig_blob.sha256);

        let conf = docintel_types::Confidence::new(0.95)?;
        let mk_span = |t: &str, y0: f32, y1: f32, x0: f32, x1: f32| -> DocIntelResult<TextSpan> {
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
            doc_id: DocumentId("doc-711-fidelity".to_string()),
            metadata: DocumentMetadata {
                title: Some("GenAI System Design Fidelity Test".to_string()),
                ..DocumentMetadata::default()
            },
            pages: vec![
                PageIr {
                    index: PageIndex(0),
                    width_pt: 576.0,
                    height_pt: 792.0,
                    rotation_deg: 0,
                    blocks: vec![
                        BlockIr {
                            reading_order: 0,
                            bbox: NormalizedBBox::new(0.14, 0.14, 0.86, 0.18)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Heading {
                                level: 1,
                                spans: vec![mk_span(
                                    "Introduction and Overview",
                                    0.14,
                                    0.172,
                                    0.14,
                                    0.86,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 1,
                            bbox: NormalizedBBox::new(0.10, 0.25, 0.45, 0.28)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Heading {
                                level: 2,
                                spans: vec![mk_span("GenAI overview", 0.25, 0.274, 0.10, 0.45)?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 2,
                            bbox: NormalizedBBox::new(0.10, 0.32, 0.90, 0.39)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Paragraph {
                                spans: vec![mk_span(
                                    "Discriminative models learn P(Y | X) where Y is the label.",
                                    0.32,
                                    0.338,
                                    0.10,
                                    0.90,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 3,
                            bbox: NormalizedBBox::new(0.10, 0.43, 0.90, 0.50)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::ListItem {
                                ordered: false,
                                spans: vec![mk_span(
                                    "• Logistic regression: A linear model for binary outcomes.",
                                    0.43,
                                    0.448,
                                    0.10,
                                    0.90,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 4,
                            bbox: NormalizedBBox::new(0.10, 0.55, 0.45, 0.58)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Heading {
                                level: 3,
                                spans: vec![mk_span("Subheading Detail", 0.55, 0.570, 0.10, 0.45)?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 5,
                            bbox: NormalizedBBox::new(0.10, 0.62, 0.45, 0.65)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Heading {
                                level: 6,
                                spans: vec![mk_span("Minor Note", 0.62, 0.635, 0.10, 0.45)?],
                            },
                            lines: Vec::new(),
                        },
                    ],
                },
                PageIr {
                    index: PageIndex(1),
                    width_pt: 576.0,
                    height_pt: 792.0,
                    rotation_deg: 0,
                    blocks: vec![
                        BlockIr {
                            reading_order: 0,
                            bbox: NormalizedBBox::new(0.24, 0.06, 0.82, 0.34)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Figure {
                                blob_ref: blob_ref.clone(),
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 1,
                            bbox: NormalizedBBox::new(0.24, 0.36, 0.76, 0.39)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::Paragraph {
                                spans: vec![mk_span(
                                    "Figure 1.1: The relationship between AI and ML",
                                    0.36,
                                    0.39,
                                    0.24,
                                    0.76,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 2,
                            bbox: NormalizedBBox::new(0.10, 0.43, 0.90, 0.52)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::ListItem {
                                ordered: true,
                                spans: vec![mk_span(
                                    "1. Support vector machines: Separates classes smoothly.",
                                    0.43,
                                    0.52,
                                    0.10,
                                    0.90,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 3,
                            bbox: NormalizedBBox::new(0.10, 0.56, 0.90, 0.72)?,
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
                                        spans: vec![mk_span("Category", 0.56, 0.72, 0.10, 0.62)?],
                                    },
                                    TableCell {
                                        row: 0,
                                        col: 2,
                                        row_span: 1,
                                        col_span: 1,
                                        spans: vec![mk_span("Precision", 0.56, 0.64, 0.62, 0.90)?],
                                    },
                                    TableCell {
                                        row: 1,
                                        col: 2,
                                        row_span: 1,
                                        col_span: 1,
                                        spans: vec![mk_span("0.98", 0.64, 0.72, 0.62, 0.90)?],
                                    },
                                ],
                            },
                            lines: Vec::new(),
                        },
                        BlockIr {
                            reading_order: 4,
                            bbox: NormalizedBBox::new(0.08, 0.92, 0.65, 0.95)?,
                            confidence: conf,
                            provenance: Provenance::RecoveredOcr,
                            kind: BlockKind::HeaderFooter {
                                is_header: false,
                                spans: vec![mk_span(
                                    "2 | Chapter 1. Introduction and Overview",
                                    0.92,
                                    0.95,
                                    0.08,
                                    0.65,
                                )?],
                            },
                            lines: Vec::new(),
                        },
                    ],
                },
            ],
        };

        let catalog = crate::typography::OflFallbackCatalog::with_builtin_ofl_fallbacks()?;
        let typo = crate::typography::estimate_document_typography(&doc, &[], &catalog, &cancel)?;
        let solved = crate::page_layout::solve_document_layout(
            &doc,
            Some(&typo),
            &PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;

        // 1. Emit DOCX and verify H1/H2/H3/H6, centered caption, bold/italic inline runs, lists, merged table, footer, & figure.
        let docx = emit_reconstructed_docx(
            &solved,
            Some(&typo),
            Some(&store),
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let docx_rep = validate_docx_archive(&docx.docx_bytes, &limits, &cancel)?;
        assert!(docx_rep.valid_zip_and_xml && docx_rep.valid_ooxml_package);
        let parts: HashMap<String, Vec<u8>> =
            parse_and_inflate_pkzip_bounded(&docx.docx_bytes, &limits, &cancel)?
                .into_iter()
                .collect();
        let doc_xml = std::str::from_utf8(
            parts
                .get("word/document.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing document.xml"))?,
        )
        .unwrap_or("");
        assert!(doc_xml.contains("<w:pStyle w:val=\"Heading1\"/>"));
        assert!(doc_xml.contains("<w:pStyle w:val=\"Heading2\"/>"));
        assert!(doc_xml.contains("<w:pStyle w:val=\"Heading3\"/>"));
        assert!(doc_xml.contains("<w:pStyle w:val=\"Heading6\"/>"));
        assert!(doc_xml.contains("<w:pStyle w:val=\"Caption\"/><w:jc w:val=\"center\"/>"));
        assert!(doc_xml.contains("<w:b/>") && doc_xml.contains("<w:i/>"));
        assert!(doc_xml.contains("Logistic regression:"));
        assert!(doc_xml.contains("Support vector machines:"));
        assert!(doc_xml.contains("<w:gridSpan w:val=\"2\"/><w:vMerge w:val=\"restart\"/>"));
        let ftr_xml = std::str::from_utf8(
            parts
                .get("word/footer1.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing footer1.xml"))?,
        )
        .unwrap_or("");
        assert!(ftr_xml.contains("Chapter 1. Introduction and Overview"));
        assert!(parts.contains_key("word/media/image1.png"));

        // 2. Emit Clean Digital PDF and verify via PDFium: crisp `#FFFFFF` background + all text + figure preserved!
        let pdf = crate::pdf_emitter::emit_reconstructed_pdf(
            &solved,
            Some(&typo),
            &catalog,
            Some(&store),
            &crate::pdf_emitter::PdfEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        assert!(pdf.embedded_images_count == 1);
        assert!(pdf.tables_drawn_count == 1);

        let pdf_engine = docintel_pdf::PdfiumEngine::discover()?;
        let handle = pdf_engine.open_bytes(pdf.pdf_bytes, &limits)?;
        let p0_txt =
            docintel_pdf::extract::extract_page_text(&pdf_engine, &handle, PageIndex(0), &cancel)?;
        let p1_txt =
            docintel_pdf::extract::extract_page_text(&pdf_engine, &handle, PageIndex(1), &cancel)?;
        let p0_norm = p0_txt
            .full_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let p1_norm = p1_txt
            .full_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            p0_norm.contains("Introduction and Overview")
                && p0_norm.contains("GenAI overview")
                && p0_norm.contains("Logistic regression:")
                && p0_norm.contains("P(Y | X)"),
            "page 0 extracted PDF text incomplete: {:?}",
            p0_norm
        );
        assert!(
            p1_norm.contains("Figure 1.1:")
                && p1_norm.contains("Support vector machines:")
                && p1_norm.contains("Category")
                && p1_norm.contains("Precision")
                && p1_norm.contains("Chapter 1. Introduction and Overview"),
            "page 1 extracted PDF text incomplete: {:?}",
            p1_norm
        );

        // Visually verify rendered clean `#FFFFFF` canvas & embedded figure via PDFium render
        use docintel_pdf::{PdfEngine, RenderRequest};
        let p1_render =
            pdf_engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(1), 150), &cancel)?;
        assert!(
            p1_render.pixels_rgba[0] >= 250
                && p1_render.pixels_rgba[1] >= 250
                && p1_render.pixels_rgba[2] >= 250,
            "top-left corner must be clean #FFFFFF"
        );
        Ok(())
    }

    #[test]
    fn emits_multilevel_list_indentation_underlines_and_markdown_parity_12_2_1(
    ) -> DocIntelResult<()> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let conf = docintel_types::Confidence::new(0.96)?;
        let b1 = NormalizedBBox::new(0.16, 0.16, 0.88, 0.21)?;
        let b2 = NormalizedBBox::new(0.10, 0.24, 0.88, 0.28)?;
        let b3 = NormalizedBBox::new(0.145, 0.30, 0.88, 0.34)?;

        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("docx-12-2-1".to_string()),
            metadata: DocumentMetadata {
                title: Some("Hierarchy & Emphasis 12.2.1".to_string()),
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
                        bbox: b1,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::Paragraph {
                            spans: vec![span(
                                "Tip: Use `docintel_cli` at https://example.org and <u>verify</u>.",
                                b1,
                                0.96,
                                Provenance::RecoveredDirect,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 1,
                        bbox: b2,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![span(
                                "- Outer bullet: Base level.",
                                b2,
                                0.96,
                                Provenance::RecoveredDirect,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                    BlockIr {
                        reading_order: 2,
                        bbox: b3,
                        confidence: conf,
                        provenance: Provenance::RecoveredDirect,
                        kind: BlockKind::ListItem {
                            ordered: false,
                            spans: vec![span(
                                "- Nested bullet: Level one.",
                                b3,
                                0.96,
                                Provenance::RecoveredDirect,
                            )?],
                        },
                        lines: Vec::new(),
                    },
                ],
            }],
        };
        let solved = crate::page_layout::solve_document_layout(
            &doc,
            None,
            &crate::page_layout::PageLayoutConfig::default(),
            &limits,
            &cancel,
        )?;
        let out = emit_reconstructed_docx(
            &solved,
            None,
            None,
            &DocxEmitConfig::default(),
            &limits,
            &cancel,
        )?;
        let parts: HashMap<String, Vec<u8>> =
            parse_and_inflate_pkzip_bounded(&out.docx_bytes, &limits, &cancel)?
                .into_iter()
                .collect();
        let doc_xml = std::str::from_utf8(
            parts
                .get("word/document.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing document.xml"))?,
        )
        .unwrap_or("");
        let num_xml = std::str::from_utf8(
            parts
                .get("word/numbering.xml")
                .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing numbering.xml"))?,
        )
        .unwrap_or("");

        assert!(doc_xml.contains("<w:ilvl w:val=\"0\"/>"));
        assert!(doc_xml.contains("<w:ilvl w:val=\"1\"/>"));
        assert!(doc_xml.contains("<w:u w:val=\"single\"/>"));
        assert!(doc_xml.contains("<w:ind w:left="));
        assert!(num_xml.contains("<w:lvl w:ilvl=\"1\">"));
        assert!(num_xml.contains("<w:lvl w:ilvl=\"3\">"));
        Ok(())
    }
}

//! True permanent black-box PDF PII redaction (`v1.1-2.1.1`).
//!
//! Combines:
//! 1. Extraction & conservative filtering of unredacted text spans via PDFium
//!    before mutation (any span within a generous safety margin of any
//!    redaction rectangle is permanently dropped).
//! 2. Removal of overlapping `/Annots` entries and counting + stripping of all
//!    original vector text operators (`BT`..`ET`, `Tj`, `TJ`, `'`, `"`) and
//!    Form `/XObject` references on every targeted page, followed by
//!    `lopdf::Document::prune_objects()` so redacted data cannot survive in
//!    unreferenced PDF objects.
//! 3. High-DPI rasterization via offline PDFium with in-memory opaque pure-black
//!    (`#000000`) pixel burn-in over every redaction box prior to lossless
//!    Flate-compressed RGB embedding.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits,
};
use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};

use crate::annotations::{
    parse_pdf_rect, read_page_annot_ids, rect_pt_to_normalized, replace_page_annot_refs,
    resolve_page_box_pt,
};
use crate::engine::{PdfEngine, PdfHandle, PdfPageSizePt, PdfiumEngine, RenderRequest};
use crate::extract::extract_page_text;
use crate::limits_guard::{
    persist_validated_pdf_atomic, read_pdf_file_bounded, validate_pdf_bytes,
};
use crate::searchable::{
    overlay_invisible_text_layer_on_pdf, InvisibleTextSpan, SearchablePageTextLayer,
};

const REDACTION_SPAN_SAFETY_MARGIN: f32 = 0.004;
const DEFAULT_REDACTION_RASTER_DPI: u16 = 200;
const MIN_REDACTION_RASTER_DPI: u16 = 72;
const MAX_REDACTION_RASTER_DPI: u16 = 300;

/// Validated non-empty normalized rectangle queued for permanent black-box burn-in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfRedactionRect {
    /// Zero-based page index targeted by this redaction box.
    pub page_index: PageIndex,
    /// Top-left normalized bounding box (`0.0..=1.0`) with positive area.
    pub bbox: NormalizedBBox,
}

impl PdfRedactionRect {
    /// Validates page bounds and normalized non-zero area coordinates.
    pub fn new(page_index: PageIndex, bbox: NormalizedBBox) -> DocIntelResult<Self> {
        let valid = NormalizedBBox::new(bbox.x0, bbox.y0, bbox.x1, bbox.y1)?;
        if valid.x1 <= valid.x0 || valid.y1 <= valid.y0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_REDACTION_BOX",
                "redaction rectangle must have positive width and height",
            ));
        }
        Ok(Self {
            page_index,
            bbox: valid,
        })
    }
}

/// Configuration controlling permanent PDF PII redaction output fidelity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfRedactionOptions {
    /// Render DPI (`72..=300`, default `200`) used when burning redacted pages.
    pub raster_dpi: u16,
    /// Preserves non-intersecting text outside redaction boxes via `3 Tr` spans.
    pub preserve_unredacted_text_layer: bool,
}

impl Default for PdfRedactionOptions {
    fn default() -> Self {
        Self {
            raster_dpi: DEFAULT_REDACTION_RASTER_DPI,
            preserve_unredacted_text_layer: true,
        }
    }
}

/// Summary metrics returned after permanent PDF redaction completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfRedactionResult {
    /// Total pages in the saved output PDF.
    pub page_count: u32,
    /// Sorted unique zero-based page indices modified by redaction.
    pub redacted_pages: Vec<u32>,
    /// Number of redaction boxes permanently applied.
    pub applied_boxes: usize,
    /// Number of original PDF text-show operators (`Tj`/`TJ`/`'`/`"`) removed.
    pub stripped_text_operators: usize,
    /// Number of overlapping annotations purged from redacted pages.
    pub removed_annotations: usize,
    /// Count of pages burned & flattened to opaque raster + pruned streams.
    pub burned_pages: usize,
    /// Count of safe disjoint spans preserved outside redacted regions.
    pub preserved_unredacted_spans: usize,
}

/// Applies permanent black-box redactions from `src_path` to `dst_path` atomically.
pub fn apply_pdf_redactions(
    src_path: &Path,
    dst_path: &Path,
    redactions: &[PdfRedactionRect],
    options: &PdfRedactionOptions,
    engine: &PdfiumEngine,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<PdfRedactionResult> {
    let src_bytes = read_pdf_file_bounded(src_path, limits)?;
    let (redacted_bytes, result) =
        apply_pdf_redactions_to_bytes(&src_bytes, redactions, options, engine, limits, cancel)?;
    persist_validated_pdf_atomic(&redacted_bytes, dst_path, limits)?;
    Ok(result)
}

/// Applies permanent black-box redactions to in-memory PDF bytes, returning
/// validated output PDF bytes and audit metrics.
pub fn apply_pdf_redactions_to_bytes(
    src_bytes: &[u8],
    redactions: &[PdfRedactionRect],
    options: &PdfRedactionOptions,
    engine: &PdfiumEngine,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<u8>, PdfRedactionResult)> {
    cancel.check("pdf_redaction_start")?;
    if redactions.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REDACTION_LIST",
            "at least one redaction box is required",
        ));
    }

    let page_count = validate_pdf_bytes(src_bytes, limits)?;
    let mut boxes_by_page: BTreeMap<u32, Vec<NormalizedBBox>> = BTreeMap::new();
    for rect in redactions {
        let validated = PdfRedactionRect::new(rect.page_index, rect.bbox)?;
        if validated.page_index.0 >= page_count {
            return Err(DocIntelError::invalid_input(
                "PAGE_OUT_OF_RANGE",
                "redaction page index exceeds document page count",
            ));
        }
        boxes_by_page
            .entry(validated.page_index.0)
            .or_default()
            .push(validated.bbox);
    }

    let handle: PdfHandle = engine.open_bytes(src_bytes.to_vec(), limits)?;
    struct BurnedPageData {
        width_px: u32,
        height_px: u32,
        rgb_bytes: Vec<u8>,
        page_size_pt: PdfPageSizePt,
        safe_spans: Vec<InvisibleTextSpan>,
    }

    let mut burned_pages: BTreeMap<u32, BurnedPageData> = BTreeMap::new();
    let mut preserved_unredacted_spans = 0usize;

    for (&page_idx, page_boxes) in &boxes_by_page {
        cancel.check("pdf_redaction_render_page")?;
        let idx_usize = usize::try_from(page_idx).map_err(|_| {
            DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index overflow")
        })?;
        let page_size_pt = *handle.page_sizes_pt().get(idx_usize).ok_or_else(|| {
            DocIntelError::invalid_input("PAGE_OUT_OF_RANGE", "redaction page missing")
        })?;

        let mut safe_spans = Vec::new();
        if options.preserve_unredacted_text_layer {
            let extracted = extract_page_text(engine, &handle, PageIndex(page_idx), cancel)?;
            for span in extracted.spans {
                let touches_redaction = page_boxes.iter().any(|r| {
                    rects_intersect_with_margin(&span.bbox, r, REDACTION_SPAN_SAFETY_MARGIN)
                });
                if !touches_redaction && !span.text.trim().is_empty() {
                    safe_spans.push(InvisibleTextSpan {
                        text: span.text,
                        bbox: span.bbox,
                    });
                }
            }
            preserved_unredacted_spans += safe_spans.len();
        }

        let effective_dpi = compute_bounded_dpi(page_size_pt, options.raster_dpi, limits);
        let rendered = engine.render_page(
            &handle,
            &RenderRequest::at_dpi(PageIndex(page_idx), effective_dpi),
            cancel,
        )?;

        let rgb_bytes = burn_opaque_black_boxes_rgba_to_rgb(
            &rendered.pixels_rgba,
            rendered.width,
            rendered.height,
            page_boxes,
        )?;

        burned_pages.insert(
            page_idx,
            BurnedPageData {
                width_px: rendered.width,
                height_px: rendered.height,
                rgb_bytes,
                page_size_pt,
                safe_spans,
            },
        );
    }
    drop(handle);

    let mut doc = Document::load_mem(src_bytes).map_err(|err| DocIntelError::EngineFailure {
        subsystem: "pdf".to_string(),
        code: "PDF_LOAD_REDACTION".to_string(),
        detail: format!("failed loading PDF for structural redaction: {err}"),
    })?;

    let pages = doc.get_pages();
    let mut stripped_text_operators = 0usize;
    let mut removed_annotations = 0usize;
    let mut safe_layers: Vec<SearchablePageTextLayer> = Vec::new();
    let mut redacted_page_indices = Vec::with_capacity(boxes_by_page.len());

    for (page_num_1based, &page_id) in &pages {
        let zero_idx = page_num_1based.saturating_sub(1);
        let Some(page_boxes) = boxes_by_page.get(&zero_idx) else {
            continue;
        };
        cancel.check("pdf_redaction_rewrite_page")?;
        let Some(burned) = burned_pages.remove(&zero_idx) else {
            continue;
        };
        redacted_page_indices.push(zero_idx);

        // 1. Audit & count vector text operators present before stream replacement.
        stripped_text_operators += count_page_text_operators(&doc, page_id);

        // 2. Strip intersecting annotations so comment/note/highlight payloads are purged.
        let orig_box = resolve_page_box_pt(&doc, page_id);
        let orig_rotate = resolve_page_rotation(&doc, page_id);
        let annot_ids = read_page_annot_ids(&doc, page_id)?;
        let mut surviving_annots = Vec::with_capacity(annot_ids.len());
        for annot_id in annot_ids {
            let should_remove = if let Ok(annot_dict) = doc.get_dictionary(annot_id) {
                parse_pdf_rect(annot_dict, orig_box)
                    .and_then(|r| rect_pt_to_normalized(r, orig_box).ok())
                    .map(|raw_norm| {
                        let visual_norm = map_normalized_for_rotation(raw_norm, orig_rotate);
                        page_boxes.iter().any(|red| {
                            rects_intersect_with_margin(
                                &visual_norm,
                                red,
                                REDACTION_SPAN_SAFETY_MARGIN,
                            )
                        })
                    })
                    .unwrap_or(true)
            } else {
                true
            };
            if should_remove {
                removed_annotations += 1;
            } else {
                surviving_annots.push(annot_id);
            }
        }
        replace_page_annot_refs(&mut doc, page_id, &surviving_annots)?;

        // 3. Build compressed RGB24 Image XObject with black-burned pixels.
        let mut img_dict = Dictionary::new();
        img_dict.set("Type", Object::Name(b"XObject".to_vec()));
        img_dict.set("Subtype", Object::Name(b"Image".to_vec()));
        img_dict.set("Width", Object::Integer(i64::from(burned.width_px)));
        img_dict.set("Height", Object::Integer(i64::from(burned.height_px)));
        img_dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
        img_dict.set("BitsPerComponent", Object::Integer(8));
        let mut img_stream = Stream::new(img_dict, burned.rgb_bytes);
        let _ = img_stream.compress();
        let img_id = doc.add_object(Object::Stream(img_stream));

        // 4. Replace page contents & resources cleanly to sever all old vector/font refs.
        let vis_w = burned.page_size_pt.width_pt.max(1.0);
        let vis_h = burned.page_size_pt.height_pt.max(1.0);
        let draw_ops = format!(
            "q {:.4} 0 0 {:.4} {:.4} {:.4} cm\n/ImRedacted Do\nQ\n",
            vis_w, vis_h, orig_box.left, orig_box.bottom
        );
        let mut draw_stream = Stream::new(Dictionary::new(), draw_ops.into_bytes());
        let _ = draw_stream.compress();
        let content_id = doc.add_object(Object::Stream(draw_stream));

        let mut xobj_dict = Dictionary::new();
        xobj_dict.set("ImRedacted", Object::Reference(img_id));
        let mut res_dict = Dictionary::new();
        res_dict.set("XObject", Object::Dictionary(xobj_dict));

        let visible_media_box = Object::Array(vec![
            Object::Real(orig_box.left.into()),
            Object::Real(orig_box.bottom.into()),
            Object::Real((orig_box.left + vis_w).into()),
            Object::Real((orig_box.bottom + vis_h).into()),
        ]);

        let page_dict = doc.get_dictionary_mut(page_id).map_err(|_| {
            DocIntelError::invalid_input("PAGE_DICT_INVALID", "target PDF page dictionary invalid")
        })?;
        page_dict.set("Contents", Object::Reference(content_id));
        page_dict.set("Resources", Object::Dictionary(res_dict));
        page_dict.set("MediaBox", visible_media_box);
        let _ = page_dict.remove(b"CropBox");
        let _ = page_dict.remove(b"Rotate");
        let _ = page_dict.remove(b"Group");

        if !burned.safe_spans.is_empty() {
            safe_layers.push(SearchablePageTextLayer {
                page_index: PageIndex(zero_idx),
                words: burned.safe_spans,
            });
        }
    }

    // Physically purge unreferenced old content streams, Form XObjects, and pruned annots.
    doc.prune_objects();
    doc.renumber_objects();

    let mut intermediate = Vec::new();
    doc.save_to(&mut intermediate)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SAVE_REDACTION".to_string(),
            detail: format!("failed serializing redacted PDF: {err}"),
        })?;

    let final_bytes = if options.preserve_unredacted_text_layer && !safe_layers.is_empty() {
        overlay_invisible_text_layer_on_pdf(&intermediate, &safe_layers, limits, cancel)?
    } else {
        intermediate
    };

    let saved_pages = validate_pdf_bytes(&final_bytes, limits)?;
    redacted_page_indices.sort_unstable();
    let burned_count = redacted_page_indices.len();

    Ok((
        final_bytes,
        PdfRedactionResult {
            page_count: saved_pages,
            redacted_pages: redacted_page_indices,
            applied_boxes: redactions.len(),
            stripped_text_operators,
            removed_annotations,
            burned_pages: burned_count,
            preserved_unredacted_spans,
        },
    ))
}

fn rects_intersect_with_margin(a: &NormalizedBBox, b: &NormalizedBBox, margin: f32) -> bool {
    let bx0 = (b.x0 - margin).clamp(0.0, 1.0);
    let by0 = (b.y0 - margin).clamp(0.0, 1.0);
    let bx1 = (b.x1 + margin).clamp(0.0, 1.0);
    let by1 = (b.y1 + margin).clamp(0.0, 1.0);
    a.x0 < bx1 && a.x1 > bx0 && a.y0 < by1 && a.y1 > by0
}

fn compute_bounded_dpi(
    page_size_pt: PdfPageSizePt,
    requested_dpi: u16,
    limits: &ResourceLimits,
) -> u16 {
    let clamped_req = requested_dpi.clamp(MIN_REDACTION_RASTER_DPI, MAX_REDACTION_RASTER_DPI);
    let w_in = (page_size_pt.width_pt / 72.0).max(0.1);
    let h_in = (page_size_pt.height_pt / 72.0).max(0.1);
    let max_dim = limits.max_image_dimension_px as f32;
    let max_px = limits.max_image_total_pixels as f32;

    let mut dpi = f32::from(clamped_req);
    let dim_cap_w = max_dim / w_in;
    let dim_cap_h = max_dim / h_in;
    let px_cap = (max_px / (w_in * h_in)).sqrt();
    dpi = dpi.min(dim_cap_w).min(dim_cap_h).min(px_cap);
    (dpi.floor() as u16).clamp(MIN_REDACTION_RASTER_DPI, clamped_req)
}

fn burn_opaque_black_boxes_rgba_to_rgb(
    rgba: &[u8],
    width_px: u32,
    height_px: u32,
    boxes: &[NormalizedBBox],
) -> DocIntelResult<Vec<u8>> {
    let px_count = (width_px as usize)
        .checked_mul(height_px as usize)
        .ok_or_else(|| DocIntelError::limit_exceeded("redaction_pixels", u64::MAX, 200_000_000))?;
    if rgba.len() < px_count * 4 {
        return Err(DocIntelError::invalid_input(
            "INVALID_RENDER_BUFFER",
            "rendered RGBA buffer shorter than image dimensions",
        ));
    }

    let mut rgb = Vec::with_capacity(px_count * 3);
    for px in rgba[..px_count * 4].chunks_exact(4) {
        let a = u16::from(px[3]);
        if a == 255 {
            rgb.extend_from_slice(&px[..3]);
        } else if a == 0 {
            rgb.extend_from_slice(&[255, 255, 255]);
        } else {
            let inv = 255 - a;
            let r = ((u16::from(px[0]) * a + 255 * inv) / 255) as u8;
            let g = ((u16::from(px[1]) * a + 255 * inv) / 255) as u8;
            let b = ((u16::from(px[2]) * a + 255 * inv) / 255) as u8;
            rgb.extend_from_slice(&[r, g, b]);
        }
    }

    let w_usize = width_px as usize;
    let h_usize = height_px as usize;
    let w_f = width_px as f32;
    let h_f = height_px as f32;

    for b in boxes {
        let x_start = ((b.x0 * w_f).floor().max(0.0) as usize).min(w_usize);
        let x_end = ((b.x1 * w_f).ceil().max(0.0) as usize).min(w_usize);
        let y_start = ((b.y0 * h_f).floor().max(0.0) as usize).min(h_usize);
        let y_end = ((b.y1 * h_f).ceil().max(0.0) as usize).min(h_usize);

        for y in y_start..y_end {
            let row_off = y * w_usize * 3;
            for x in x_start..x_end {
                let off = row_off + x * 3;
                rgb[off] = 0;
                rgb[off + 1] = 0;
                rgb[off + 2] = 0;
            }
        }
    }

    Ok(rgb)
}

fn resolve_page_rotation(doc: &Document, page_id: ObjectId) -> i64 {
    let mut cursor = Some(page_id);
    for _ in 0..32 {
        let Some(curr) = cursor else {
            break;
        };
        let Ok(dict) = doc.get_dictionary(curr) else {
            break;
        };
        if let Ok(rot) = dict.get(b"Rotate").and_then(|o| o.as_i64()) {
            return rot.rem_euclid(360);
        }
        cursor = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    0
}

fn map_normalized_for_rotation(raw: NormalizedBBox, rotate_deg: i64) -> NormalizedBBox {
    let (x0, y0, x1, y1) = match rotate_deg {
        90 => (raw.y0, 1.0 - raw.x1, raw.y1, 1.0 - raw.x0),
        180 => (1.0 - raw.x1, 1.0 - raw.y1, 1.0 - raw.x0, 1.0 - raw.y0),
        270 => (1.0 - raw.y1, raw.x0, 1.0 - raw.y0, raw.x1),
        _ => (raw.x0, raw.y0, raw.x1, raw.y1),
    };
    NormalizedBBox::new(
        x0.clamp(0.0, 1.0),
        y0.clamp(0.0, 1.0),
        x1.clamp(0.0, 1.0),
        y1.clamp(0.0, 1.0),
    )
    .unwrap_or(raw)
}

fn count_page_text_operators(doc: &Document, page_id: ObjectId) -> usize {
    let raw = doc.get_page_content(page_id);
    let mut total = count_text_ops_in_stream(&raw);

    let mut visited: HashSet<ObjectId> = HashSet::new();
    if let Ok(page_dict) = doc.get_dictionary(page_id) {
        if let Ok(res_obj) = page_dict.get(b"Resources") {
            let res_dict = match res_obj {
                Object::Reference(id) => doc.get_dictionary(*id).ok(),
                Object::Dictionary(d) => Some(d),
                _ => None,
            };
            if let Some(d) = res_dict {
                if let Ok(xobj_obj) = d.get(b"XObject") {
                    let xobj_dict = match xobj_obj {
                        Object::Reference(id) => doc.get_dictionary(*id).ok(),
                        Object::Dictionary(xd) => Some(xd),
                        _ => None,
                    };
                    if let Some(xd) = xobj_dict {
                        for (_name, obj) in xd.iter() {
                            if let Object::Reference(id) = obj {
                                if visited.insert(*id) {
                                    if let Ok(stream) =
                                        doc.get_object(*id).and_then(|o| o.as_stream())
                                    {
                                        let is_form = stream
                                            .dict
                                            .get(b"Subtype")
                                            .ok()
                                            .and_then(|s| s.as_name().ok())
                                            == Some(b"Form");
                                        if is_form {
                                            if let Ok(decompressed) = stream.decompressed_content()
                                            {
                                                total += count_text_ops_in_stream(&decompressed);
                                            } else {
                                                total += count_text_ops_in_stream(&stream.content);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    total
}

fn count_text_ops_in_stream(bytes: &[u8]) -> usize {
    let Ok(content) = Content::decode(bytes) else {
        return 0;
    };
    content
        .operations
        .iter()
        .filter(|op| matches!(op.operator.as_str(), "Tj" | "TJ" | "'" | "\""))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{
        read_pdf_annotations, write_pdf_annotations_atomic, NewPdfAnnotation, PdfAnnotationColor,
        PdfAnnotationKind,
    };
    use crate::extract::extract_document_text;
    use pdf_writer::{Content as PdfWriterContent, Finish, Name, Pdf, Rect, Ref};

    fn make_two_page_pii_pdf() -> Vec<u8> {
        let mut pdf = Pdf::new();
        let catalog_id = Ref::new(1);
        let pages_id = Ref::new(2);
        let font_id = Ref::new(3);
        let page1_id = Ref::new(4);
        let content1_id = Ref::new(5);
        let page2_id = Ref::new(6);
        let content2_id = Ref::new(7);

        let mut c1 = PdfWriterContent::new();
        c1.begin_text();
        c1.set_font(Name(b"F1"), 16.0);
        c1.next_line(50.0, 720.0);
        c1.show(pdf_writer::Str(b"Public Header Policy"));
        c1.end_text();

        c1.begin_text();
        c1.set_font(Name(b"F1"), 16.0);
        c1.next_line(50.0, 560.0);
        c1.show(pdf_writer::Str(b"SECRET-SSN-999-00-1234"));
        c1.end_text();
        let c1_bytes = c1.finish();

        let mut c2 = PdfWriterContent::new();
        c2.begin_text();
        c2.set_font(Name(b"F1"), 14.0);
        c2.next_line(50.0, 700.0);
        c2.show(pdf_writer::Str(b"Page Two Unchanged"));
        c2.end_text();
        let c2_bytes = c2.finish();

        pdf.catalog(catalog_id).pages(pages_id);
        let mut pt = pdf.pages(pages_id);
        pt.kids([page1_id, page2_id]);
        pt.count(2);
        pt.finish();

        pdf.type1_font(font_id).base_font(Name(b"Helvetica"));

        let mut p1 = pdf.page(page1_id);
        p1.parent(pages_id);
        p1.media_box(Rect::new(0.0, 0.0, 612.0, 792.0));
        p1.resources().fonts().pair(Name(b"F1"), font_id);
        p1.contents(content1_id);
        p1.finish();
        pdf.stream(content1_id, &c1_bytes);

        let mut p2 = pdf.page(page2_id);
        p2.parent(pages_id);
        p2.media_box(Rect::new(0.0, 0.0, 612.0, 792.0));
        p2.resources().fonts().pair(Name(b"F1"), font_id);
        p2.contents(content2_id);
        p2.finish();
        pdf.stream(content2_id, &c2_bytes);

        pdf.finish()
    }

    #[test]
    fn permanent_redaction_strips_text_operators_burns_black_pixels_and_purges_pii(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let engine = PdfiumEngine::discover()?;

        let tmp = tempfile::tempdir()?;
        let src_path = tmp.path().join("source.pdf");
        let annotated_path = tmp.path().join("annotated.pdf");
        let redacted_path = tmp.path().join("redacted.pdf");
        let src_bytes = make_two_page_pii_pdf();
        std::fs::write(&src_path, &src_bytes)?;

        // Locate exact normalized bbox of the PII string first.
        let handle = engine.open_bytes(src_bytes, &limits)?;
        let p1_text = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        let pii_opt = p1_text
            .spans
            .iter()
            .find(|s| s.text.contains("999-00-1234"))
            .cloned();
        assert!(pii_opt.is_some(), "PII span missing in source");
        let Some(pii_span) = pii_opt else {
            return Ok(());
        };
        drop(handle);

        let header_box = NormalizedBBox::new(0.05, 0.06, 0.40, 0.11)?;
        // Attach an overlapping sticky note containing PII + a non-overlapping header highlight.
        write_pdf_annotations_atomic(
            &src_path,
            &annotated_path,
            &[
                NewPdfAnnotation {
                    page_index: PageIndex(0),
                    kind: PdfAnnotationKind::Note,
                    bbox: pii_span.bbox,
                    color: PdfAnnotationColor::amber(),
                    contents: Some("Confidential Note 999-00-1234".to_string()),
                    ink_strokes: Vec::new(),
                    stroke_width_pt: 2.0,
                },
                NewPdfAnnotation {
                    page_index: PageIndex(0),
                    kind: PdfAnnotationKind::Highlight,
                    bbox: header_box,
                    color: PdfAnnotationColor::yellow(),
                    contents: Some("Header marker".to_string()),
                    ink_strokes: Vec::new(),
                    stroke_width_pt: 2.0,
                },
            ],
            &limits,
        )?;

        let redaction = PdfRedactionRect::new(PageIndex(0), pii_span.bbox)?;
        let report = apply_pdf_redactions(
            &annotated_path,
            &redacted_path,
            &[redaction],
            &PdfRedactionOptions::default(),
            &engine,
            &limits,
            &cancel,
        )?;

        assert_eq!(report.page_count, 2);
        assert_eq!(report.redacted_pages, vec![0]);
        assert_eq!(report.applied_boxes, 1);
        assert_eq!(report.burned_pages, 1);
        assert!(report.stripped_text_operators >= 2);
        assert_eq!(report.removed_annotations, 1);
        assert!(report.preserved_unredacted_spans >= 1);

        // 1. PDFium extraction must report zero leaked PII and intact Page 1 header & Page 2 text.
        let out_bytes = std::fs::read(&redacted_path)?;
        let out_handle = engine.open_bytes(out_bytes.clone(), &limits)?;
        let extracted_all = extract_document_text(&engine, &out_handle, &cancel)?;
        assert!(!extracted_all[0].full_text.contains("SECRET-SSN"));
        assert!(!extracted_all[0].full_text.contains("999-00-1234"));
        assert!(extracted_all[0].full_text.contains("Public Header Policy"));
        assert!(extracted_all[1].full_text.contains("Page Two Unchanged"));

        // 2. Rendered pixels inside the redaction center must be solid opaque black (#000000FF).
        let rendered = engine.render_page(
            &out_handle,
            &RenderRequest::at_dpi(PageIndex(0), 150),
            &cancel,
        )?;
        let cx = (((pii_span.bbox.x0 + pii_span.bbox.x1) * 0.5) * rendered.width as f32) as usize;
        let cy = (((pii_span.bbox.y0 + pii_span.bbox.y1) * 0.5) * rendered.height as f32) as usize;
        let off = (cy * rendered.width as usize + cx) * 4;
        assert_eq!(rendered.pixels_rgba[off], 0);
        assert_eq!(rendered.pixels_rgba[off + 1], 0);
        assert_eq!(rendered.pixels_rgba[off + 2], 0);
        assert_eq!(rendered.pixels_rgba[off + 3], 255);
        drop(out_handle);

        // 3. Raw + decompressed PDF objects must contain ZERO PII bytes anywhere in the file.
        let raw_ascii = String::from_utf8_lossy(&out_bytes);
        assert!(!raw_ascii.contains("999-00-1234"));
        assert!(!raw_ascii.contains("SECRET-SSN"));
        let lopdf_doc = Document::load_mem(&out_bytes)?;
        for obj in lopdf_doc.objects.values() {
            if let Ok(stream) = obj.as_stream() {
                if let Ok(decompressed) = stream.decompressed_content() {
                    let s = String::from_utf8_lossy(&decompressed);
                    assert!(
                        !s.contains("999-00-1234"),
                        "leaked in decompressed stream: {s}"
                    );
                    assert!(
                        !s.contains("SECRET-SSN"),
                        "leaked in decompressed stream: {s}"
                    );
                }
            } else if let Ok(dict) = obj.as_dict() {
                for (_k, v) in dict.iter() {
                    if let Ok(raw_s) = v.as_str() {
                        let s = String::from_utf8_lossy(raw_s);
                        assert!(!s.contains("999-00-1234"), "leaked in dict string: {s}");
                    }
                }
            }
        }

        // 4. Overlapping PII annotation removed; non-overlapping header highlight retained.
        let remaining_annots = read_pdf_annotations(&out_bytes, None, &limits)?;
        assert_eq!(remaining_annots.len(), 1);
        assert_eq!(
            remaining_annots[0].contents.as_deref(),
            Some("Header marker")
        );
        Ok(())
    }

    #[test]
    fn permanent_redaction_rejects_empty_and_out_of_bounds_inputs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let engine = PdfiumEngine::discover()?;
        let pdf = make_two_page_pii_pdf();

        let empty = apply_pdf_redactions_to_bytes(
            &pdf,
            &[],
            &PdfRedactionOptions::default(),
            &engine,
            &limits,
            &cancel,
        );
        assert!(empty.is_err());

        let sample_box = NormalizedBBox::new(0.1, 0.1, 0.2, 0.2)?;
        let oob = apply_pdf_redactions_to_bytes(
            &pdf,
            &[PdfRedactionRect {
                page_index: PageIndex(9),
                bbox: sample_box,
            }],
            &PdfRedactionOptions::default(),
            &engine,
            &limits,
            &cancel,
        );
        assert!(oob.is_err());

        let zero_w = NormalizedBBox::new(0.2, 0.2, 0.2, 0.4)?;
        let zero_area = PdfRedactionRect::new(PageIndex(0), zero_w);
        assert!(zero_area.is_err());
        Ok(())
    }
}

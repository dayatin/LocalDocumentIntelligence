//! Pure-Rust (`lopdf`) PDF annotation persistence, reading, deletion, and PDFium
//! visual verification (`REQ-PDF-006`).
//!
//! Supported annotation kinds:
//! - [`PdfAnnotationKind::Highlight`] (`/Subtype /Highlight`, translucent wash + `/QuadPoints`)
//! - [`PdfAnnotationKind::Note`] (`/Subtype /Text`, sticky note icon + text `/Contents`)
//! - [`PdfAnnotationKind::Ink`] (`/Subtype /Ink`, multi-stroke freehand paths + `/InkList`)
//! - [`PdfAnnotationKind::SquareBox`] (`/Subtype /Square`, rectangular border + subtle fill)

use std::fmt::Write as _;
use std::path::Path;

use docintel_types::{DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdfium_render::prelude::{PdfPageAnnotationCommon, PdfPageAnnotationType};

use crate::engine::{PdfEngine, PdfHandle, PdfiumEngine};
use crate::extract::PdfRectPt;
use crate::limits_guard::{
    persist_validated_pdf_atomic, read_pdf_file_bounded, validate_pdf_bytes,
};
use crate::metadata::{decode_pdf_text_string, encode_pdf_text_string};

const MAX_INK_STROKES_PER_ANNOTATION: usize = 512;
const MAX_INK_POINTS_PER_ANNOTATION: usize = 32_768;
const MAX_ANNOTATION_CONTENTS_BYTES: usize = 65_536;
const DEFAULT_NOTE_SIZE_PT: f32 = 22.0;

/// Supported PDF annotation subtypes persisted via `/Annots`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfAnnotationKind {
    /// Highlight text/region wash (`/Subtype /Highlight`).
    Highlight,
    /// Sticky text note (`/Subtype /Text`).
    Note,
    /// Freehand ink stroke collection (`/Subtype /Ink`).
    Ink,
    /// Rectangular box markup (`/Subtype /Square`).
    SquareBox,
}

impl PdfAnnotationKind {
    fn as_pdf_subtype(self) -> &'static [u8] {
        match self {
            Self::Highlight => b"Highlight",
            Self::Note => b"Text",
            Self::Ink => b"Ink",
            Self::SquareBox => b"Square",
        }
    }

    fn as_slug(self) -> &'static str {
        match self {
            Self::Highlight => "highlight",
            Self::Note => "note",
            Self::Ink => "ink",
            Self::SquareBox => "square",
        }
    }

    fn from_pdf_subtype(subtype: &[u8]) -> Option<Self> {
        match subtype {
            b"Highlight" => Some(Self::Highlight),
            b"Text" => Some(Self::Note),
            b"Ink" => Some(Self::Ink),
            b"Square" => Some(Self::SquareBox),
            _ => None,
        }
    }

    fn from_pdfium_type(annot_type: PdfPageAnnotationType) -> Option<Self> {
        match annot_type {
            PdfPageAnnotationType::Highlight => Some(Self::Highlight),
            PdfPageAnnotationType::Text => Some(Self::Note),
            PdfPageAnnotationType::Ink => Some(Self::Ink),
            PdfPageAnnotationType::Square => Some(Self::SquareBox),
            _ => None,
        }
    }
}

/// RGBA8 annotation color (`0..=255` per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PdfAnnotationColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Opacity channel (`0..=255`).
    pub a: u8,
}

impl PdfAnnotationColor {
    /// Constructs a new RGBA annotation color.
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Classic highlighter translucent yellow.
    pub const fn yellow() -> Self {
        Self::new(255, 229, 72, 110)
    }

    /// Warm sticky-note amber.
    pub const fn amber() -> Self {
        Self::new(245, 158, 11, 240)
    }

    /// High-contrast ink blue.
    pub const fn blue() -> Self {
        Self::new(37, 99, 235, 255)
    }

    /// Accent markup red.
    pub const fn red() -> Self {
        Self::new(220, 38, 38, 255)
    }

    fn rgb_f32(self) -> [f32; 3] {
        [
            f32::from(self.r) / 255.0,
            f32::from(self.g) / 255.0,
            f32::from(self.b) / 255.0,
        ]
    }

    fn alpha_f32(self) -> f32 {
        f32::from(self.a) / 255.0
    }
}

/// Normalized top-left point (`0.0..=1.0`) within a PDF page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfNormalizedPoint {
    /// Horizontal normalized coordinate (`0.0` = left, `1.0` = right).
    pub x: f32,
    /// Vertical normalized coordinate (`0.0` = top, `1.0` = bottom).
    pub y: f32,
}

impl PdfNormalizedPoint {
    /// Validates and constructs a normalized page coordinate.
    pub fn new(x: f32, y: f32) -> DocIntelResult<Self> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(DocIntelError::invalid_input(
                "POINT_OUT_OF_RANGE",
                "annotation point coordinates must be finite and within 0.0..=1.0",
            ));
        }
        Ok(Self { x, y })
    }
}

/// Single continuous freehand stroke consisting of normalized page points.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfInkStroke {
    /// Ordered stroke vertices in normalized top-left page space.
    pub points: Vec<PdfNormalizedPoint>,
}

/// Request payload for adding a persistent annotation to a PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct NewPdfAnnotation {
    /// Target zero-based page index.
    pub page_index: PageIndex,
    /// Annotation subtype.
    pub kind: PdfAnnotationKind,
    /// Normalized top-left annotation bounds (`0.0..=1.0`).
    ///
    /// For [`PdfAnnotationKind::Ink`], if `bbox` has zero width or height it is derived
    /// automatically from `ink_strokes` plus stroke padding.
    pub bbox: NormalizedBBox,
    /// Annotation tint/stroke color and opacity.
    pub color: PdfAnnotationColor,
    /// Optional human-readable text comment or alt description.
    pub contents: Option<String>,
    /// Freehand ink strokes (required and non-empty for [`PdfAnnotationKind::Ink`]).
    pub ink_strokes: Vec<PdfInkStroke>,
    /// Stroke width in PDF points for ink and box annotations (`0.5..=24.0`).
    pub stroke_width_pt: f32,
}

/// Persisted or inspected PDF annotation record read back from a document page.
#[derive(Debug, Clone, PartialEq)]
pub struct PdfAnnotationRecord {
    /// Stable `/NM` identifier stored on the annotation dictionary (or deterministic fallback ID).
    pub id: String,
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Zero-based annotation index within the page `/Annots` array.
    pub annot_index: usize,
    /// Annotation subtype.
    pub kind: PdfAnnotationKind,
    /// Normalized top-left bounds (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Raw PDF-point coordinates (`left`, `bottom`, `right`, `top`).
    pub bounds_pt: PdfRectPt,
    /// Color parsed from `/C` and `/CA`.
    pub color: PdfAnnotationColor,
    /// Text comment parsed from `/Contents`, if present and non-empty.
    pub contents: Option<String>,
    /// Ink paths parsed from `/InkList` in normalized top-left coordinates.
    pub ink_strokes: Vec<PdfInkStroke>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PageBoxPt {
    pub(crate) left: f32,
    pub(crate) bottom: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// Converts a normalized top-left [`NormalizedBBox`] into bottom-left PDF point coordinates.
pub fn normalized_bbox_to_pdf_rect(
    bbox: NormalizedBBox,
    page_width_pt: f32,
    page_height_pt: f32,
) -> DocIntelResult<PdfRectPt> {
    if !page_width_pt.is_finite()
        || !page_height_pt.is_finite()
        || page_width_pt <= 0.0
        || page_height_pt <= 0.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_PAGE_DIMENSIONS",
            "page dimensions must be positive finite values",
        ));
    }
    let validated = NormalizedBBox::new(bbox.x0, bbox.y0, bbox.x1, bbox.y1)?;
    Ok(PdfRectPt {
        left: validated.x0 * page_width_pt,
        bottom: (1.0 - validated.y1) * page_height_pt,
        right: validated.x1 * page_width_pt,
        top: (1.0 - validated.y0) * page_height_pt,
    })
}

/// Reads supported annotations from in-memory PDF bytes using pure-Rust `lopdf`.
pub fn read_pdf_annotations(
    bytes: &[u8],
    page_filter: Option<PageIndex>,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<PdfAnnotationRecord>> {
    let page_count = validate_pdf_bytes(bytes, limits)?;
    if let Some(page) = page_filter {
        if page.0 >= page_count {
            return Err(DocIntelError::invalid_input(
                "PAGE_OUT_OF_RANGE",
                "requested page index exceeds document page count",
            ));
        }
    }

    let doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for annotation inspection",
        )
    })?;
    let pages = doc.get_pages();
    let mut records = Vec::new();

    for (page_num_1based, &page_id) in &pages {
        let zero_based = page_num_1based.saturating_sub(1);
        if let Some(target) = page_filter {
            if zero_based != target.0 {
                continue;
            }
        }

        let page_box = resolve_page_box_pt(&doc, page_id);
        let annot_refs = read_page_annot_ids(&doc, page_id)?;
        for (annot_index, annot_id) in annot_refs.iter().enumerate() {
            let Ok(annot_dict) = doc.get_dictionary(*annot_id) else {
                continue;
            };
            let Some(kind) = annot_dict
                .get(b"Subtype")
                .ok()
                .and_then(|obj| obj.as_name().ok())
                .and_then(PdfAnnotationKind::from_pdf_subtype)
            else {
                continue;
            };

            let bounds_pt = parse_pdf_rect(annot_dict, page_box).unwrap_or(PdfRectPt {
                left: page_box.left,
                bottom: page_box.bottom,
                right: page_box.left + 1.0,
                top: page_box.bottom + 1.0,
            });
            let bbox = rect_pt_to_normalized(bounds_pt, page_box)?;
            let id = read_annot_name(annot_dict)
                .unwrap_or_else(|| format!("p{zero_based}_i{annot_index}"));
            let color = parse_annot_color(annot_dict, kind);
            let contents = annot_dict
                .get(b"Contents")
                .ok()
                .and_then(|obj| match obj {
                    Object::String(raw, _) => Some(decode_pdf_text_string(raw)),
                    _ => None,
                })
                .filter(|s| !s.is_empty());
            let ink_strokes = if kind == PdfAnnotationKind::Ink {
                parse_ink_list(annot_dict, page_box)
            } else {
                Vec::new()
            };

            records.push(PdfAnnotationRecord {
                id,
                page_index: PageIndex(zero_based),
                annot_index,
                kind,
                bbox,
                bounds_pt,
                color,
                contents,
                ink_strokes,
            });
        }
    }

    Ok(records)
}

/// Reads supported annotations from a PDF file on disk with pre-flight bounds checking.
pub fn read_pdf_annotations_from_file(
    path: &Path,
    page_filter: Option<PageIndex>,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<PdfAnnotationRecord>> {
    let bytes = read_pdf_file_bounded(path, limits)?;
    read_pdf_annotations(&bytes, page_filter, limits)
}

/// Adds one or more persistent annotations onto in-memory PDF bytes and returns updated bytes
/// alongside all resulting annotations on the affected pages.
pub fn add_pdf_annotations_to_bytes(
    bytes: &[u8],
    requests: &[NewPdfAnnotation],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let page_count = validate_pdf_bytes(bytes, limits)?;
    if requests.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_ANNOTATION_BATCH",
            "at least one annotation must be supplied",
        ));
    }

    let mut doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for annotation authoring",
        )
    })?;
    let pages = doc.get_pages();

    for (req_idx, req) in requests.iter().enumerate() {
        validate_annotation_request(req, page_count)?;
        let page_num_1based = req.page_index.0 + 1;
        let &page_id = pages.get(&page_num_1based).ok_or_else(|| {
            DocIntelError::invalid_input(
                "PAGE_NOT_FOUND",
                "target page dictionary could not be resolved",
            )
        })?;
        let page_box = resolve_page_box_pt(&doc, page_id);
        let existing_count = read_page_annot_ids(&doc, page_id)?.len();
        let annot_name = format!(
            "docintel-p{}-{}-{}-{}",
            req.page_index.0,
            existing_count,
            req_idx,
            req.kind.as_slug()
        );
        let annot_id = build_and_attach_annotation(&mut doc, req, page_box, &annot_name)?;
        append_annot_ref_to_page(&mut doc, page_id, annot_id)?;
    }

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SAVE_ERR".to_string(),
            detail: err.to_string(),
        })?;
    let _ = validate_pdf_bytes(&out, limits)?;
    Ok(out)
}

/// Atomically adds annotations from `src_path` into `dst_path` (supports in-place edits).
pub fn write_pdf_annotations_atomic(
    src_path: &Path,
    dst_path: &Path,
    requests: &[NewPdfAnnotation],
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<PdfAnnotationRecord>> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let updated = add_pdf_annotations_to_bytes(&bytes, requests, limits)?;
    persist_validated_pdf_atomic(&updated, dst_path, limits)?;
    read_pdf_annotations(&updated, None, limits)
}

/// Deletes an annotation on `page_index` matching `annot_id_or_name` (exact `/NM` or `p{page}_i{idx}` fallback).
pub fn delete_pdf_annotation_from_bytes(
    bytes: &[u8],
    page_index: PageIndex,
    annot_id_or_name: &str,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    if annot_id_or_name.trim().is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_ANNOTATION_ID",
            "annotation identifier must not be empty",
        ));
    }
    let page_count = validate_pdf_bytes(bytes, limits)?;
    if page_index.0 >= page_count {
        return Err(DocIntelError::invalid_input(
            "PAGE_OUT_OF_RANGE",
            "requested page index exceeds document page count",
        ));
    }

    let mut doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for annotation removal",
        )
    })?;
    let pages = doc.get_pages();
    let page_num_1based = page_index.0 + 1;
    let &page_id = pages.get(&page_num_1based).ok_or_else(|| {
        DocIntelError::invalid_input("PAGE_NOT_FOUND", "target page dictionary missing")
    })?;
    let annot_ids = read_page_annot_ids(&doc, page_id)?;

    let mut target_pos = None;
    for (idx, &annot_id) in annot_ids.iter().enumerate() {
        let nm_matches = doc
            .get_dictionary(annot_id)
            .ok()
            .and_then(read_annot_name)
            .is_some_and(|nm| nm == annot_id_or_name);
        let fallback_id = format!("p{}_i{idx}", page_index.0);
        if nm_matches || annot_id_or_name == fallback_id {
            target_pos = Some(idx);
            break;
        }
    }

    let remove_idx = target_pos.ok_or_else(|| {
        DocIntelError::invalid_input(
            "ANNOTATION_NOT_FOUND",
            "annotation identifier was not found on the specified page",
        )
    })?;

    let mut updated_ids = annot_ids;
    updated_ids.remove(remove_idx);
    replace_page_annot_refs(&mut doc, page_id, &updated_ids)?;

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SAVE_ERR".to_string(),
            detail: err.to_string(),
        })?;
    let _ = validate_pdf_bytes(&out, limits)?;
    Ok(out)
}

/// Atomically deletes an annotation from `src_path` and writes validated bytes to `dst_path`.
pub fn delete_pdf_annotation_atomic(
    src_path: &Path,
    dst_path: &Path,
    page_index: PageIndex,
    annot_id_or_name: &str,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<PdfAnnotationRecord>> {
    let bytes = read_pdf_file_bounded(src_path, limits)?;
    let updated = delete_pdf_annotation_from_bytes(&bytes, page_index, annot_id_or_name, limits)?;
    persist_validated_pdf_atomic(&updated, dst_path, limits)?;
    read_pdf_annotations(&updated, None, limits)
}

/// Cross-verifies persisted annotations via PDFium C++ (`page.annotations()`).
pub fn inspect_annotations_via_pdfium(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    page_filter: Option<PageIndex>,
) -> DocIntelResult<Vec<PdfAnnotationRecord>> {
    if let Some(page) = page_filter {
        if page.0 >= engine.page_count(handle)? {
            return Err(DocIntelError::invalid_input(
                "PAGE_OUT_OF_RANGE",
                "requested page index exceeds document page count",
            ));
        }
    }

    engine.with_pdfium_document(handle, "PDFIUM_ANNOT_INSPECT_PANIC", move |doc| {
        let mut records = Vec::new();
        for (page_idx, page) in doc.pages().iter().enumerate() {
            let zero_based = u32::try_from(page_idx).map_err(|_| DocIntelError::EngineFailure {
                subsystem: "pdf".to_string(),
                code: "PAGE_INDEX_OVERFLOW".to_string(),
                detail: "page index exceeded u32 range".to_string(),
            })?;
            if let Some(target) = page_filter {
                if zero_based != target.0 {
                    continue;
                }
            }
            let width_pt = page.width().value;
            let height_pt = page.height().value;
            let page_box = PageBoxPt {
                left: 0.0,
                bottom: 0.0,
                width: width_pt,
                height: height_pt,
            };

            for (annot_index, annot) in page.annotations().iter().enumerate() {
                let Some(kind) = PdfAnnotationKind::from_pdfium_type(annot.annotation_type())
                else {
                    continue;
                };
                let bounds = annot.bounds().map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_ANNOT_BOUNDS".to_string(),
                    detail: err.to_string(),
                })?;
                let bounds_pt = PdfRectPt {
                    left: bounds.left().value,
                    bottom: bounds.bottom().value,
                    right: bounds.right().value,
                    top: bounds.top().value,
                };
                let bbox = rect_pt_to_normalized(bounds_pt, page_box)?;
                let id = annot
                    .name()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("p{zero_based}_i{annot_index}"));
                // Note: avoid calling `pdfium-render` 0.9.7 `fill_color()`/`stroke_color()`
                // when `/AP` streams exist, as `pdfium-render` falls back to casting
                // `FPDF_ANNOTATION` as `FPDF_PAGEOBJECT` when `FPDFAnnot_GetColor` returns false.
                let color = default_color_for_kind(kind);
                let contents = annot.contents().filter(|s| !s.is_empty());

                records.push(PdfAnnotationRecord {
                    id,
                    page_index: PageIndex(zero_based),
                    annot_index,
                    kind,
                    bbox,
                    bounds_pt,
                    color,
                    contents,
                    ink_strokes: Vec::new(),
                });
            }
        }
        Ok(records)
    })
}

fn validate_annotation_request(req: &NewPdfAnnotation, page_count: u32) -> DocIntelResult<()> {
    if req.page_index.0 >= page_count {
        return Err(DocIntelError::invalid_input(
            "PAGE_OUT_OF_RANGE",
            "annotation page index exceeds document page count",
        ));
    }
    let _ = NormalizedBBox::new(req.bbox.x0, req.bbox.y0, req.bbox.x1, req.bbox.y1)?;
    if !req.stroke_width_pt.is_finite() || !(0.5..=24.0).contains(&req.stroke_width_pt) {
        return Err(DocIntelError::invalid_input(
            "INVALID_STROKE_WIDTH",
            "annotation stroke width must be finite and within 0.5..=24.0 pt",
        ));
    }
    if let Some(text) = &req.contents {
        if text.len() > MAX_ANNOTATION_CONTENTS_BYTES {
            return Err(DocIntelError::limit_exceeded(
                "max_annotation_contents_bytes",
                text.len() as u64,
                MAX_ANNOTATION_CONTENTS_BYTES as u64,
            ));
        }
    }

    match req.kind {
        PdfAnnotationKind::Highlight | PdfAnnotationKind::SquareBox => {
            if req.bbox.width() <= f32::EPSILON || req.bbox.height() <= f32::EPSILON {
                return Err(DocIntelError::invalid_input(
                    "DEGENERATE_ANNOTATION_BOUNDS",
                    "highlight and box annotations require positive width and height",
                ));
            }
        }
        PdfAnnotationKind::Note => {}
        PdfAnnotationKind::Ink => {
            if req.ink_strokes.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_INK_STROKES",
                    "ink annotation requires at least one stroke",
                ));
            }
            if req.ink_strokes.len() > MAX_INK_STROKES_PER_ANNOTATION {
                return Err(DocIntelError::limit_exceeded(
                    "max_ink_strokes_per_annotation",
                    req.ink_strokes.len() as u64,
                    MAX_INK_STROKES_PER_ANNOTATION as u64,
                ));
            }
            let mut total_points = 0usize;
            for stroke in &req.ink_strokes {
                if stroke.points.is_empty() {
                    return Err(DocIntelError::invalid_input(
                        "EMPTY_INK_STROKE_PATH",
                        "each ink stroke must contain at least one vertex",
                    ));
                }
                total_points = total_points.saturating_add(stroke.points.len());
                if total_points > MAX_INK_POINTS_PER_ANNOTATION {
                    return Err(DocIntelError::limit_exceeded(
                        "max_ink_points_per_annotation",
                        total_points as u64,
                        MAX_INK_POINTS_PER_ANNOTATION as u64,
                    ));
                }
                for pt in &stroke.points {
                    let _ = PdfNormalizedPoint::new(pt.x, pt.y)?;
                }
            }
        }
    }
    Ok(())
}

fn resolve_annotation_rect_pt(
    req: &NewPdfAnnotation,
    page_box: PageBoxPt,
) -> DocIntelResult<PdfRectPt> {
    match req.kind {
        PdfAnnotationKind::Note => {
            let x_anchor = page_box.left + req.bbox.x0 * page_box.width;
            let y_top_anchor = page_box.bottom + (1.0 - req.bbox.y0) * page_box.height;
            let req_w = req.bbox.width() * page_box.width;
            let req_h = req.bbox.height() * page_box.height;
            let note_w = req_w.max(DEFAULT_NOTE_SIZE_PT).min(page_box.width);
            let note_h = req_h.max(DEFAULT_NOTE_SIZE_PT).min(page_box.height);
            let left = x_anchor
                .max(page_box.left)
                .min(page_box.left + page_box.width - note_w);
            let top = y_top_anchor
                .min(page_box.bottom + page_box.height)
                .max(page_box.bottom + note_h);
            Ok(PdfRectPt {
                left,
                bottom: top - note_h,
                right: left + note_w,
                top,
            })
        }
        PdfAnnotationKind::Ink => {
            let pad = (req.stroke_width_pt * 0.75).max(2.0);
            let mut min_x = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for stroke in &req.ink_strokes {
                for pt in &stroke.points {
                    let px = page_box.left + pt.x * page_box.width;
                    let py = page_box.bottom + (1.0 - pt.y) * page_box.height;
                    min_x = min_x.min(px);
                    max_x = max_x.max(px);
                    min_y = min_y.min(py);
                    max_y = max_y.max(py);
                }
            }
            let page_right = page_box.left + page_box.width;
            let page_top = page_box.bottom + page_box.height;
            Ok(PdfRectPt {
                left: (min_x - pad).max(page_box.left),
                bottom: (min_y - pad).max(page_box.bottom),
                right: (max_x + pad).min(page_right),
                top: (max_y + pad).min(page_top),
            })
        }
        PdfAnnotationKind::Highlight | PdfAnnotationKind::SquareBox => Ok(PdfRectPt {
            left: page_box.left + req.bbox.x0 * page_box.width,
            bottom: page_box.bottom + (1.0 - req.bbox.y1) * page_box.height,
            right: page_box.left + req.bbox.x1 * page_box.width,
            top: page_box.bottom + (1.0 - req.bbox.y0) * page_box.height,
        }),
    }
}

fn build_and_attach_annotation(
    doc: &mut Document,
    req: &NewPdfAnnotation,
    page_box: PageBoxPt,
    annot_name: &str,
) -> DocIntelResult<ObjectId> {
    let rect = resolve_annotation_rect_pt(req, page_box)?;
    let [r, g, b] = req.color.rgb_f32();
    let alpha = req.color.alpha_f32();

    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"Annot".to_vec()));
    dict.set("Subtype", Object::Name(req.kind.as_pdf_subtype().to_vec()));
    dict.set("NM", encode_pdf_text_string(annot_name));
    dict.set("M", encode_pdf_text_string("D:20261213000000Z"));
    dict.set(
        "Rect",
        Object::Array(vec![
            Object::Real(rect.left.into()),
            Object::Real(rect.bottom.into()),
            Object::Real(rect.right.into()),
            Object::Real(rect.top.into()),
        ]),
    );
    dict.set(
        "C",
        Object::Array(vec![
            Object::Real(r.into()),
            Object::Real(g.into()),
            Object::Real(b.into()),
        ]),
    );
    dict.set("CA", Object::Real(alpha.into()));
    // Bit 3 (value 4) = Print flag so PDFium and printers render the annotation reliably.
    dict.set("F", Object::Integer(4));

    if let Some(contents) = req.contents.as_deref().filter(|s| !s.is_empty()) {
        dict.set("Contents", encode_pdf_text_string(contents));
    }

    match req.kind {
        PdfAnnotationKind::Highlight => {
            dict.set(
                "QuadPoints",
                Object::Array(vec![
                    Object::Real(rect.left.into()),
                    Object::Real(rect.top.into()),
                    Object::Real(rect.right.into()),
                    Object::Real(rect.top.into()),
                    Object::Real(rect.left.into()),
                    Object::Real(rect.bottom.into()),
                    Object::Real(rect.right.into()),
                    Object::Real(rect.bottom.into()),
                ]),
            );
        }
        PdfAnnotationKind::Note => {
            dict.set("Name", Object::Name(b"Comment".to_vec()));
            dict.set("Open", Object::Boolean(false));
        }
        PdfAnnotationKind::Ink => {
            let mut ink_list = Vec::with_capacity(req.ink_strokes.len());
            for stroke in &req.ink_strokes {
                let mut coords = Vec::with_capacity(stroke.points.len() * 2);
                for pt in &stroke.points {
                    let px = page_box.left + pt.x * page_box.width;
                    let py = page_box.bottom + (1.0 - pt.y) * page_box.height;
                    coords.push(Object::Real(px.into()));
                    coords.push(Object::Real(py.into()));
                }
                ink_list.push(Object::Array(coords));
            }
            dict.set("InkList", Object::Array(ink_list));

            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(req.stroke_width_pt.into()));
            bs.set("S", Object::Name(b"S".to_vec()));
            dict.set("BS", Object::Dictionary(bs));
        }
        PdfAnnotationKind::SquareBox => {
            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(req.stroke_width_pt.into()));
            bs.set("S", Object::Name(b"S".to_vec()));
            dict.set("BS", Object::Dictionary(bs));
        }
    }

    let ap_stream_id = build_appearance_stream(doc, req, page_box, rect);
    let mut ap_dict = Dictionary::new();
    ap_dict.set("N", Object::Reference(ap_stream_id));
    dict.set("AP", Object::Dictionary(ap_dict));

    Ok(doc.add_object(Object::Dictionary(dict)))
}

fn build_appearance_stream(
    doc: &mut Document,
    req: &NewPdfAnnotation,
    page_box: PageBoxPt,
    rect: PdfRectPt,
) -> ObjectId {
    let [r, g, b] = req.color.rgb_f32();
    let alpha = req.color.alpha_f32().clamp(0.05, 1.0);
    let w = (rect.right - rect.left).max(1.0);
    let h = (rect.top - rect.bottom).max(1.0);

    let mut content = String::with_capacity(256);
    match req.kind {
        PdfAnnotationKind::Highlight => {
            let _ = writeln!(
                content,
                "q /GS0 gs {r:.4} {g:.4} {b:.4} rg {:.3} {:.3} {w:.3} {h:.3} re f Q",
                rect.left, rect.bottom
            );
        }
        PdfAnnotationKind::SquareBox => {
            let fill_alpha = (alpha * 0.16).clamp(0.04, 0.35);
            let pad = (req.stroke_width_pt * 0.5).min(w * 0.25).min(h * 0.25);
            let inner_w = (w - pad * 2.0).max(1.0);
            let inner_h = (h - pad * 2.0).max(1.0);
            let _ = writeln!(
                content,
                "q /GSFill gs {r:.4} {g:.4} {b:.4} rg {:.3} {:.3} {inner_w:.3} {inner_h:.3} re f Q",
                rect.left + pad,
                rect.bottom + pad
            );
            let _ = writeln!(
                content,
                "q /GS0 gs {r:.4} {g:.4} {b:.4} RG {:.3} w {:.3} {:.3} {inner_w:.3} {inner_h:.3} re S Q",
                req.stroke_width_pt,
                rect.left + pad,
                rect.bottom + pad
            );
            let _ = fill_alpha;
        }
        PdfAnnotationKind::Note => {
            let inset = 1.5_f32.min(w * 0.1).min(h * 0.1);
            let x0 = rect.left + inset;
            let y0 = rect.bottom + inset;
            let bw = (w - inset * 2.0).max(4.0);
            let bh = (h - inset * 2.0).max(4.0);
            let line1_y = y0 + bh * 0.62;
            let line2_y = y0 + bh * 0.38;
            let _ = writeln!(
                content,
                "q /GS0 gs {r:.4} {g:.4} {b:.4} rg 0.18 0.18 0.18 RG 1.2 w \
                 {x0:.3} {y0:.3} {bw:.3} {bh:.3} re B \
                 {:.3} {line1_y:.3} m {:.3} {line1_y:.3} l S \
                 {:.3} {line2_y:.3} m {:.3} {line2_y:.3} l S Q",
                x0 + bw * 0.22,
                x0 + bw * 0.78,
                x0 + bw * 0.22,
                x0 + bw * 0.62
            );
        }
        PdfAnnotationKind::Ink => {
            let _ = writeln!(
                content,
                "q /GS0 gs {r:.4} {g:.4} {b:.4} RG {:.3} w 1 J 1 j",
                req.stroke_width_pt
            );
            for stroke in &req.ink_strokes {
                let first = stroke.points[0];
                let fx = page_box.left + first.x * page_box.width;
                let fy = page_box.bottom + (1.0 - first.y) * page_box.height;
                let _ = writeln!(content, "{fx:.3} {fy:.3} m");
                if stroke.points.len() == 1 {
                    let _ = writeln!(content, "{:.3} {fy:.3} l S", fx + 0.5);
                } else {
                    for pt in &stroke.points[1..] {
                        let px = page_box.left + pt.x * page_box.width;
                        let py = page_box.bottom + (1.0 - pt.y) * page_box.height;
                        let _ = writeln!(content, "{px:.3} {py:.3} l");
                    }
                    let _ = writeln!(content, "S");
                }
            }
            let _ = writeln!(content, "Q");
        }
    }

    let mut gs0 = Dictionary::new();
    gs0.set("Type", Object::Name(b"ExtGState".to_vec()));
    gs0.set("ca", Object::Real(alpha.into()));
    gs0.set("CA", Object::Real(alpha.into()));
    if req.kind == PdfAnnotationKind::Highlight {
        gs0.set("BM", Object::Name(b"Multiply".to_vec()));
    }

    let mut gs_fill = Dictionary::new();
    gs_fill.set("Type", Object::Name(b"ExtGState".to_vec()));
    gs_fill.set(
        "ca",
        Object::Real(f64::from((alpha * 0.16).clamp(0.04, 0.35))),
    );
    gs_fill.set("CA", Object::Real(alpha.into()));

    let mut ext_gstate = Dictionary::new();
    ext_gstate.set("GS0", Object::Dictionary(gs0));
    ext_gstate.set("GSFill", Object::Dictionary(gs_fill));

    let mut resources = Dictionary::new();
    resources.set("ExtGState", Object::Dictionary(ext_gstate));

    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set("FormType", Object::Integer(1));
    form_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(rect.left.into()),
            Object::Real(rect.bottom.into()),
            Object::Real(rect.right.into()),
            Object::Real(rect.top.into()),
        ]),
    );
    form_dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Real(1.0),
            Object::Real(0.0),
            Object::Real(0.0),
            Object::Real(1.0),
            Object::Real(0.0),
            Object::Real(0.0),
        ]),
    );
    form_dict.set("Resources", Object::Dictionary(resources));

    let stream = Stream::new(form_dict, content.into_bytes());
    doc.add_object(Object::Stream(stream))
}

pub(crate) fn read_page_annot_ids(
    doc: &Document,
    page_id: ObjectId,
) -> DocIntelResult<Vec<ObjectId>> {
    let page_dict = doc.get_dictionary(page_id).map_err(|_| {
        DocIntelError::invalid_input("PAGE_DICT_INVALID", "page dictionary is invalid")
    })?;
    let Ok(annots_obj) = page_dict.get(b"Annots") else {
        return Ok(Vec::new());
    };
    let resolved = match annots_obj {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    };
    let Some(Object::Array(items)) = resolved else {
        return Ok(Vec::new());
    };
    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        if let Object::Reference(id) = item {
            ids.push(*id);
        }
    }
    Ok(ids)
}

fn append_annot_ref_to_page(
    doc: &mut Document,
    page_id: ObjectId,
    annot_id: ObjectId,
) -> DocIntelResult<()> {
    let existing = read_page_annot_ids(doc, page_id)?;
    let mut updated = existing;
    updated.push(annot_id);
    replace_page_annot_refs(doc, page_id, &updated)
}

pub(crate) fn replace_page_annot_refs(
    doc: &mut Document,
    page_id: ObjectId,
    annot_ids: &[ObjectId],
) -> DocIntelResult<()> {
    let page_dict = doc.get_dictionary_mut(page_id).map_err(|_| {
        DocIntelError::invalid_input("PAGE_DICT_INVALID", "page dictionary is invalid")
    })?;
    if annot_ids.is_empty() {
        let _ = page_dict.remove(b"Annots");
    } else {
        let arr: Vec<Object> = annot_ids.iter().copied().map(Object::Reference).collect();
        page_dict.set("Annots", Object::Array(arr));
    }
    Ok(())
}

pub(crate) fn resolve_page_box_pt(doc: &Document, page_id: ObjectId) -> PageBoxPt {
    let mut cursor = Some(page_id);
    for _ in 0..32 {
        let Some(curr) = cursor else {
            break;
        };
        let Ok(dict) = doc.get_dictionary(curr) else {
            break;
        };
        if let Some(parsed) = dict
            .get(b"CropBox")
            .ok()
            .and_then(|o| parse_box_array(doc, o))
            .or_else(|| {
                dict.get(b"MediaBox")
                    .ok()
                    .and_then(|o| parse_box_array(doc, o))
            })
        {
            return parsed;
        }
        cursor = dict
            .get(b"Parent")
            .ok()
            .and_then(|obj| obj.as_reference().ok());
    }
    PageBoxPt {
        left: 0.0,
        bottom: 0.0,
        width: 612.0,
        height: 792.0,
    }
}

fn parse_box_array(doc: &Document, obj: &Object) -> Option<PageBoxPt> {
    let resolved = match obj {
        Object::Reference(id) => doc.get_object(*id).ok()?,
        other => other,
    };
    let arr = resolved.as_array().ok()?;
    if arr.len() != 4 {
        return None;
    }
    let left = obj_to_f32(&arr[0])?;
    let bottom = obj_to_f32(&arr[1])?;
    let right = obj_to_f32(&arr[2])?;
    let top = obj_to_f32(&arr[3])?;
    let width = (right - left).abs().max(1.0);
    let height = (top - bottom).abs().max(1.0);
    Some(PageBoxPt {
        left: left.min(right),
        bottom: bottom.min(top),
        width,
        height,
    })
}

pub(crate) fn parse_pdf_rect(dict: &Dictionary, page_box: PageBoxPt) -> Option<PdfRectPt> {
    let arr = dict.get(b"Rect").ok()?.as_array().ok()?;
    if arr.len() != 4 {
        return None;
    }
    let a = obj_to_f32(&arr[0])?;
    let b = obj_to_f32(&arr[1])?;
    let c = obj_to_f32(&arr[2])?;
    let d = obj_to_f32(&arr[3])?;
    let _ = page_box;
    Some(PdfRectPt {
        left: a.min(c),
        bottom: b.min(d),
        right: a.max(c),
        top: b.max(d),
    })
}

pub(crate) fn rect_pt_to_normalized(
    rect: PdfRectPt,
    page_box: PageBoxPt,
) -> DocIntelResult<NormalizedBBox> {
    let x0 = ((rect.left - page_box.left) / page_box.width).clamp(0.0, 1.0);
    let x1 = ((rect.right - page_box.left) / page_box.width).clamp(0.0, 1.0);
    let y0 = (1.0 - (rect.top - page_box.bottom) / page_box.height).clamp(0.0, 1.0);
    let y1 = (1.0 - (rect.bottom - page_box.bottom) / page_box.height).clamp(0.0, 1.0);
    NormalizedBBox::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

fn parse_annot_color(dict: &Dictionary, kind: PdfAnnotationKind) -> PdfAnnotationColor {
    let alpha = dict
        .get(b"CA")
        .ok()
        .and_then(obj_to_f32)
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .unwrap_or_else(|| default_color_for_kind(kind).a);
    let Ok(arr) = dict.get(b"C").and_then(Object::as_array) else {
        let mut fallback = default_color_for_kind(kind);
        fallback.a = alpha;
        return fallback;
    };
    if arr.len() >= 3 {
        let r = obj_to_f32(&arr[0]).unwrap_or(1.0).clamp(0.0, 1.0);
        let g = obj_to_f32(&arr[1]).unwrap_or(0.9).clamp(0.0, 1.0);
        let b = obj_to_f32(&arr[2]).unwrap_or(0.2).clamp(0.0, 1.0);
        return PdfAnnotationColor::new(
            (r * 255.0).round() as u8,
            (g * 255.0).round() as u8,
            (b * 255.0).round() as u8,
            alpha,
        );
    }
    if arr.len() == 1 {
        let gray = obj_to_f32(&arr[0]).unwrap_or(0.5).clamp(0.0, 1.0);
        let ch = (gray * 255.0).round() as u8;
        return PdfAnnotationColor::new(ch, ch, ch, alpha);
    }
    default_color_for_kind(kind)
}

fn parse_ink_list(dict: &Dictionary, page_box: PageBoxPt) -> Vec<PdfInkStroke> {
    let Ok(list_arr) = dict.get(b"InkList").and_then(Object::as_array) else {
        return Vec::new();
    };
    let mut strokes = Vec::with_capacity(list_arr.len());
    for stroke_obj in list_arr {
        let Ok(coords) = stroke_obj.as_array() else {
            continue;
        };
        let mut points = Vec::with_capacity(coords.len() / 2);
        for pair in coords.chunks_exact(2) {
            if let (Some(px), Some(py)) = (obj_to_f32(&pair[0]), obj_to_f32(&pair[1])) {
                let nx = ((px - page_box.left) / page_box.width).clamp(0.0, 1.0);
                let ny = (1.0 - (py - page_box.bottom) / page_box.height).clamp(0.0, 1.0);
                if let Ok(pt) = PdfNormalizedPoint::new(nx, ny) {
                    points.push(pt);
                }
            }
        }
        if !points.is_empty() {
            strokes.push(PdfInkStroke { points });
        }
    }
    strokes
}

fn read_annot_name(dict: &Dictionary) -> Option<String> {
    match dict.get(b"NM").ok()? {
        Object::String(raw, _) => {
            let text = decode_pdf_text_string(raw);
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }
        _ => None,
    }
}

fn default_color_for_kind(kind: PdfAnnotationKind) -> PdfAnnotationColor {
    match kind {
        PdfAnnotationKind::Highlight => PdfAnnotationColor::yellow(),
        PdfAnnotationKind::Note => PdfAnnotationColor::amber(),
        PdfAnnotationKind::Ink => PdfAnnotationColor::blue(),
        PdfAnnotationKind::SquareBox => PdfAnnotationColor::red(),
    }
}

fn obj_to_f32(obj: &Object) -> Option<f32> {
    match obj {
        Object::Real(v) if v.is_finite() => Some(*v as f32),
        Object::Integer(v) => Some(*v as f32),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::build_clean_multipage_pdf;
    use crate::engine::{PdfEngine, PdfiumEngine, RenderRequest};
    use docintel_types::CancelToken;

    fn count_rgba_diffs(a: &[u8], b: &[u8]) -> usize {
        a.chunks_exact(4)
            .zip(b.chunks_exact(4))
            .filter(|(pa, pb)| {
                let dr = pa[0].abs_diff(pb[0]);
                let dg = pa[1].abs_diff(pb[1]);
                let db = pa[2].abs_diff(pb[2]);
                dr > 8 || dg > 8 || db > 8
            })
            .count()
    }

    #[test]
    fn annotations_persist_reload_and_render_across_lopdf_and_pdfium() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let seed_bytes = build_clean_multipage_pdf(2, "Annotated Sample", "Tester");

        let tmp = tempfile::Builder::new()
            .prefix("docintel_annot_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;
        let pdf_path = tmp.path().join("annotated.pdf");
        std::fs::write(&pdf_path, &seed_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;

        let baseline_handle = engine.open(&pdf_path, &limits)?;
        let baseline_frame = engine.render_page(
            &baseline_handle,
            &RenderRequest::at_dpi(PageIndex(0), 120),
            &CancelToken::new(),
        )?;
        drop(baseline_handle);

        let batch = vec![
            NewPdfAnnotation {
                page_index: PageIndex(0),
                kind: PdfAnnotationKind::Highlight,
                bbox: NormalizedBBox::new(0.12, 0.16, 0.62, 0.24)?,
                color: PdfAnnotationColor::yellow(),
                contents: Some("Key clause — vérifier 100%".to_string()),
                ink_strokes: Vec::new(),
                stroke_width_pt: 2.0,
            },
            NewPdfAnnotation {
                page_index: PageIndex(0),
                kind: PdfAnnotationKind::Note,
                bbox: NormalizedBBox::new(0.75, 0.28, 0.79, 0.32)?,
                color: PdfAnnotationColor::amber(),
                contents: Some("Follow-up review note".to_string()),
                ink_strokes: Vec::new(),
                stroke_width_pt: 2.0,
            },
            NewPdfAnnotation {
                page_index: PageIndex(0),
                kind: PdfAnnotationKind::Ink,
                bbox: NormalizedBBox::new(0.15, 0.45, 0.55, 0.65)?,
                color: PdfAnnotationColor::blue(),
                contents: Some("Freehand signature mark".to_string()),
                ink_strokes: vec![PdfInkStroke {
                    points: vec![
                        PdfNormalizedPoint::new(0.16, 0.48)?,
                        PdfNormalizedPoint::new(0.32, 0.58)?,
                        PdfNormalizedPoint::new(0.52, 0.50)?,
                    ],
                }],
                stroke_width_pt: 3.0,
            },
            NewPdfAnnotation {
                page_index: PageIndex(1),
                kind: PdfAnnotationKind::SquareBox,
                bbox: NormalizedBBox::new(0.10, 0.20, 0.85, 0.50)?,
                color: PdfAnnotationColor::red(),
                contents: Some("Important box on page 2".to_string()),
                ink_strokes: Vec::new(),
                stroke_width_pt: 2.5,
            },
        ];

        let saved = write_pdf_annotations_atomic(&pdf_path, &pdf_path, &batch, &limits)?;
        assert_eq!(saved.len(), 4);

        let reloaded_lopdf = read_pdf_annotations_from_file(&pdf_path, None, &limits)?;
        assert_eq!(reloaded_lopdf.len(), 4);
        assert_eq!(reloaded_lopdf[0].kind, PdfAnnotationKind::Highlight);
        assert_eq!(
            reloaded_lopdf[0].contents.as_deref(),
            Some("Key clause — vérifier 100%")
        );
        assert!(
            reloaded_lopdf[0].bbox.iou(&batch[0].bbox) > 0.98,
            "highlight bbox mismatch: {:?}",
            reloaded_lopdf[0].bbox
        );
        assert_eq!(reloaded_lopdf[1].kind, PdfAnnotationKind::Note);
        assert_eq!(reloaded_lopdf[2].kind, PdfAnnotationKind::Ink);
        assert_eq!(reloaded_lopdf[2].ink_strokes.len(), 1);
        assert_eq!(reloaded_lopdf[2].ink_strokes[0].points.len(), 3);
        assert_eq!(reloaded_lopdf[3].kind, PdfAnnotationKind::SquareBox);
        assert_eq!(reloaded_lopdf[3].page_index, PageIndex(1));

        let reopened_handle = engine.open(&pdf_path, &limits)?;
        let pdfium_annots = inspect_annotations_via_pdfium(&engine, &reopened_handle, None)?;
        assert_eq!(pdfium_annots.len(), 4);
        assert_eq!(pdfium_annots[0].kind, PdfAnnotationKind::Highlight);
        assert_eq!(pdfium_annots[1].kind, PdfAnnotationKind::Note);
        assert_eq!(pdfium_annots[2].kind, PdfAnnotationKind::Ink);
        assert_eq!(pdfium_annots[3].kind, PdfAnnotationKind::SquareBox);
        assert_eq!(
            pdfium_annots[0].contents.as_deref(),
            Some("Key clause — vérifier 100%")
        );

        let annotated_frame = engine.render_page(
            &reopened_handle,
            &RenderRequest::at_dpi(PageIndex(0), 120),
            &CancelToken::new(),
        )?;
        let changed_px =
            count_rgba_diffs(&baseline_frame.pixels_rgba, &annotated_frame.pixels_rgba);
        assert!(
            changed_px > 400,
            "expected substantial rendered pixel delta after annotations, got {changed_px}"
        );

        // Verify atomic delete removes target annotation cleanly across both readers.
        let note_id = reloaded_lopdf[1].id.clone();
        let after_delete =
            delete_pdf_annotation_atomic(&pdf_path, &pdf_path, PageIndex(0), &note_id, &limits)?;
        assert_eq!(after_delete.len(), 3);
        assert!(after_delete.iter().all(|a| a.id != note_id));

        let after_handle = engine.open(&pdf_path, &limits)?;
        let after_pdfium =
            inspect_annotations_via_pdfium(&engine, &after_handle, Some(PageIndex(0)))?;
        assert_eq!(after_pdfium.len(), 2);

        Ok(())
    }

    #[test]
    fn annotation_guards_reject_invalid_requests() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let seed_bytes = build_clean_multipage_pdf(1, "Guard Test", "Tester");

        let empty_ink = NewPdfAnnotation {
            page_index: PageIndex(0),
            kind: PdfAnnotationKind::Ink,
            bbox: NormalizedBBox::new(0.1, 0.1, 0.4, 0.4)?,
            color: PdfAnnotationColor::blue(),
            contents: None,
            ink_strokes: Vec::new(),
            stroke_width_pt: 2.0,
        };
        assert!(add_pdf_annotations_to_bytes(&seed_bytes, &[empty_ink], &limits).is_err());

        let bad_page = NewPdfAnnotation {
            page_index: PageIndex(3),
            kind: PdfAnnotationKind::Highlight,
            bbox: NormalizedBBox::new(0.1, 0.1, 0.5, 0.2)?,
            color: PdfAnnotationColor::yellow(),
            contents: None,
            ink_strokes: Vec::new(),
            stroke_width_pt: 2.0,
        };
        assert!(add_pdf_annotations_to_bytes(&seed_bytes, &[bad_page], &limits).is_err());

        assert!(delete_pdf_annotation_from_bytes(
            &seed_bytes,
            PageIndex(0),
            "missing-annot-id",
            &limits
        )
        .is_err());

        Ok(())
    }
}

//! Embedded PDF text and raster image extraction with normalized (`0.0..=1.0` top-left)
//! and point coordinates (`REQ-PDF-005`).

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex};
use pdfium_render::prelude::*;

use crate::engine::{PdfEngine, PdfHandle, PdfiumEngine};

/// Axis-aligned PDF bounding rectangle measured in PDF points (`1/72` inch, bottom-left origin).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfRectPt {
    /// Left X coordinate in points.
    pub left: f32,
    /// Bottom Y coordinate in points.
    pub bottom: f32,
    /// Right X coordinate in points.
    pub right: f32,
    /// Top Y coordinate in points.
    pub top: f32,
}

/// Extracted contiguous embedded text run with normalized page bounds and typography hints.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedTextSpan {
    /// UTF-8 text content of this segment.
    pub text: String,
    /// Normalized top-left bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Raw PDF-point coordinates (`left`, `bottom`, `right`, `top`).
    pub bounds_pt: PdfRectPt,
    /// Representative scaled font size in PDF points, when available.
    pub font_size_pt: Option<f32>,
    /// Representative font family name, when available.
    pub font_name: Option<String>,
    /// Whether the leading glyph is bold-styled.
    pub is_bold: bool,
    /// Whether the leading glyph is italic-styled.
    pub is_italic: bool,
}

/// Complete embedded text payload extracted from a single PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedPageText {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Full PDFium page text stream in reading sequence.
    pub full_text: String,
    /// Positioned text runs / segments across the page.
    pub spans: Vec<ExtractedTextSpan>,
    /// Character count reported by PDFium's text layer (`0` indicates image-only / scanned page).
    pub total_chars: usize,
}

/// Decoded embedded raster image extracted from a PDF page with normalized placement bounds.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedImageObject {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Zero-based encounter index among image objects on the page.
    pub object_index: usize,
    /// Intrinsic pixel width of the image XObject.
    pub width_px: u32,
    /// Intrinsic pixel height of the image XObject.
    pub height_px: u32,
    /// Normalized top-left page placement bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Raw PDF-point page placement bounds.
    pub bounds_pt: PdfRectPt,
    /// Tightly packed RGBA8888 pixels (`width_px * height_px * 4`).
    pub pixels_rgba: Vec<u8>,
}

/// Converts a PDFium bottom-left [`PdfRect`] into a top-left normalized `0.0..=1.0` [`NormalizedBBox`]
/// and [`PdfRectPt`] pair.
pub fn pdf_rect_to_normalized_bbox(
    rect: PdfRect,
    page_width_pt: f32,
    page_height_pt: f32,
) -> DocIntelResult<(NormalizedBBox, PdfRectPt)> {
    if !page_width_pt.is_finite()
        || !page_height_pt.is_finite()
        || page_width_pt <= 0.0
        || page_height_pt <= 0.0
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_PAGE_DIMENSIONS",
            "page dimensions must be positive finite values for coordinate normalization",
        ));
    }

    let bounds_pt = PdfRectPt {
        left: rect.left().value,
        bottom: rect.bottom().value,
        right: rect.right().value,
        top: rect.top().value,
    };

    let x0 = (bounds_pt.left / page_width_pt).clamp(0.0, 1.0);
    let x1 = (bounds_pt.right / page_width_pt).clamp(x0, 1.0);
    let y0 = ((page_height_pt - bounds_pt.top) / page_height_pt).clamp(0.0, 1.0);
    let y1 = ((page_height_pt - bounds_pt.bottom) / page_height_pt).clamp(y0, 1.0);

    let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
    Ok((bbox, bounds_pt))
}

pub(crate) fn extract_page_text_from_doc(
    doc: &PdfDocument<'_>,
    page_idx: i32,
    page_index: PageIndex,
    cancel: &CancelToken,
) -> DocIntelResult<ExtractedPageText> {
    let page = doc.pages().get(page_idx).map_err(|err| {
        DocIntelError::invalid_input("PAGE_FETCH_FAILED", format!("page fetch failed: {err}"))
    })?;

    let page_w = page.width().value;
    let page_h = page.height().value;
    let text_page = page.text().map_err(|err| DocIntelError::EngineFailure {
        subsystem: "pdf".to_string(),
        code: "PDFIUM_TEXT_LOAD_FAILED".to_string(),
        detail: format!("failed to load PDF text page: {err}"),
    })?;

    let full_text = text_page.all();
    let total_chars = usize::try_from(text_page.len()).unwrap_or(0);

    let mut spans = Vec::new();
    for segment in text_page.segments().iter() {
        cancel.check("pdf_extract_text")?;
        let seg_text = segment.text();
        if seg_text.trim().is_empty() {
            continue;
        }
        let (bbox, bounds_pt) = pdf_rect_to_normalized_bbox(segment.bounds(), page_w, page_h)?;

        let mut font_size_pt = None;
        let mut font_name = None;
        let mut is_bold = false;
        let mut is_italic = false;
        if let Ok(chars) = segment.chars() {
            if let Ok(ch) = chars.first() {
                let size = ch.scaled_font_size().value;
                if size.is_finite() && size > 0.0 {
                    font_size_pt = Some(size);
                }
                let name = ch.font_name();
                if !name.is_empty() {
                    font_name = Some(name);
                }
                is_bold = ch.font_is_bold_reenforced()
                    || matches!(
                        ch.font_weight(),
                        Some(
                            PdfFontWeight::Weight700Bold
                                | PdfFontWeight::Weight800
                                | PdfFontWeight::Weight900
                        )
                    );
                is_italic = ch.font_is_italic();
            }
        }

        spans.push(ExtractedTextSpan {
            text: seg_text,
            bbox,
            bounds_pt,
            font_size_pt,
            font_name,
            is_bold,
            is_italic,
        });
    }

    cancel.check("pdf_extract_text")?;
    Ok(ExtractedPageText {
        page_index,
        full_text,
        spans,
        total_chars,
    })
}

/// Extracts all embedded text and positioned [`ExtractedTextSpan`] segments from `page_index`.
pub fn extract_page_text(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    page_index: PageIndex,
    cancel: &CancelToken,
) -> DocIntelResult<ExtractedPageText> {
    cancel.check("pdf_extract_text")?;
    let page_idx = validate_page_index(handle, page_index)?;
    let cancel_owned = cancel.clone();

    engine.with_pdfium_document(handle, "PDFIUM_EXTRACT_TEXT_PANIC", move |doc| {
        extract_page_text_from_doc(doc, page_idx, page_index, &cancel_owned)
    })
}

/// Extracts embedded text across all pages of `handle` in a single-pass PDFium document lock.
pub fn extract_document_text(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ExtractedPageText>> {
    cancel.check("pdf_extract_document_text")?;
    let total = engine.page_count(handle)?;
    let page_len = handle.page_sizes_pt().len();
    let cancel_owned = cancel.clone();

    engine.with_pdfium_document(handle, "PDFIUM_EXTRACT_DOC_TEXT_PANIC", move |doc| {
        let mut pages = Vec::with_capacity(usize::try_from(total).unwrap_or(0));
        for idx in 0..total {
            cancel_owned.check("pdf_extract_document_text")?;
            let idx_usize = usize::try_from(idx).map_err(|_| {
                DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
            })?;
            if idx_usize >= page_len {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    "requested extraction page index does not exist",
                ));
            }
            let page_idx = i32::try_from(idx).map_err(|_| {
                DocIntelError::invalid_input(
                    "PAGE_INDEX_OVERFLOW",
                    "page index exceeds PDFium i32 range",
                )
            })?;
            pages.push(extract_page_text_from_doc(
                doc,
                page_idx,
                PageIndex(idx),
                &cancel_owned,
            )?);
        }
        Ok(pages)
    })
}

/// Extracts all embedded raster image objects from `page_index` (including nested Form XObjects),
/// checking [`ResourceLimits::validate_image_dimensions`] BEFORE decoding any bitmap buffer.
pub fn extract_page_images(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    page_index: PageIndex,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ExtractedImageObject>> {
    cancel.check("pdf_extract_images")?;
    let page_idx = validate_page_index(handle, page_index)?;
    let limits = *handle.limits();
    let cancel_owned = cancel.clone();

    // Use a transient, non-pooled PDFium document because `get_processed_bitmap`
    // mutates PDFium's internal page-object transform matrix on the open document,
    // which would otherwise zoom/shift subsequent page renders from the pool.
    engine.with_isolated_pdfium_document(handle, "PDFIUM_EXTRACT_IMAGES_PANIC", move |doc| {
        let page = doc.pages().get(page_idx).map_err(|err| {
            DocIntelError::invalid_input("PAGE_FETCH_FAILED", format!("page fetch failed: {err}"))
        })?;
        let page_w = page.width().value;
        let page_h = page.height().value;

        let mut images = Vec::new();
        for obj in page.objects().iter() {
            collect_images_from_object(
                doc,
                page_index,
                obj,
                page_w,
                page_h,
                &limits,
                &cancel_owned,
                0,
                &mut images,
            )?;
        }

        cancel_owned.check("pdf_extract_images")?;
        Ok(images)
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_images_from_object(
    doc: &PdfDocument<'_>,
    page_index: PageIndex,
    obj: PdfPageObject<'_>,
    page_w: f32,
    page_h: f32,
    limits: &docintel_types::ResourceLimits,
    cancel: &CancelToken,
    depth: usize,
    images: &mut Vec<ExtractedImageObject>,
) -> DocIntelResult<()> {
    const MAX_XOBJECT_DEPTH: usize = 32;
    cancel.check("pdf_extract_images")?;

    match obj {
        PdfPageObject::Image(img_obj) => {
            let raw_w = img_obj
                .width()
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_IMAGE_DIM_FAILED".to_string(),
                    detail: format!("failed to query image width: {err}"),
                })?;
            let raw_h = img_obj
                .height()
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_IMAGE_DIM_FAILED".to_string(),
                    detail: format!("failed to query image height: {err}"),
                })?;

            let width_px = u32::try_from(raw_w).unwrap_or(0);
            let height_px = u32::try_from(raw_h).unwrap_or(0);
            limits.validate_image_dimensions(width_px, height_px)?;

            let rect = img_obj
                .bounds()
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_IMAGE_BOUNDS_FAILED".to_string(),
                    detail: format!("failed to query image bounds: {err}"),
                })?
                .to_rect();
            let (bbox, bounds_pt) = pdf_rect_to_normalized_bbox(rect, page_w, page_h)?;

            let bitmap =
                img_obj
                    .get_processed_bitmap(doc)
                    .map_err(|err| DocIntelError::EngineFailure {
                        subsystem: "pdf".to_string(),
                        code: "PDFIUM_IMAGE_DECODE_FAILED".to_string(),
                        detail: format!("failed to extract processed bitmap: {err}"),
                    })?;

            let bmp_w = u32::try_from(bitmap.width()).unwrap_or(0);
            let bmp_h = u32::try_from(bitmap.height()).unwrap_or(0);
            limits.validate_image_dimensions(bmp_w, bmp_h)?;

            let pixels_rgba = bitmap.as_rgba_bytes();
            let object_index = images.len();
            images.push(ExtractedImageObject {
                page_index,
                object_index,
                width_px: bmp_w,
                height_px: bmp_h,
                bbox,
                bounds_pt,
                pixels_rgba,
            });
        }
        PdfPageObject::XObjectForm(form) if depth < MAX_XOBJECT_DEPTH => {
            for child in form.iter() {
                collect_images_from_object(
                    doc,
                    page_index,
                    child,
                    page_w,
                    page_h,
                    limits,
                    cancel,
                    depth.saturating_add(1),
                    images,
                )?;
            }
        }
        _ => {}
    }

    Ok(())
}

fn validate_page_index(handle: &PdfHandle, page_index: PageIndex) -> DocIntelResult<i32> {
    let page_idx_usize = usize::try_from(page_index.0).map_err(|_| {
        DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
    })?;
    if page_idx_usize >= handle.page_sizes_pt().len() {
        return Err(DocIntelError::invalid_input(
            "PAGE_INDEX_OUT_OF_RANGE",
            "requested extraction page index does not exist",
        ));
    }
    i32::try_from(page_index.0).map_err(|_| {
        DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index exceeds PDFium i32 range")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::{build_clean_multipage_pdf, build_text_and_image_pdf};
    use docintel_types::ResourceLimits;

    #[test]
    fn extracts_ground_truth_text_spans_and_image_coordinates_accurately() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let pdf_bytes = build_text_and_image_pdf();
        let handle = engine.open_bytes(pdf_bytes, &limits)?;

        // 1. Verify document + page text spans and coordinate normalization
        let all_pages = extract_document_text(&engine, &handle, &cancel)?;
        assert_eq!(all_pages.len(), 2);

        let page0 = &all_pages[0];
        assert!(page0.total_chars > 0);
        assert!(page0.full_text.contains("DocIntel Invoice #2026-001"));
        assert!(page0.full_text.contains("Total: $1,250.00"));
        assert!(!page0.spans.is_empty());

        let invoice_span = page0
            .spans
            .iter()
            .find(|s| s.text.contains("Invoice #2026-001"))
            .ok_or_else(|| {
                DocIntelError::invalid_input("MISSING_SPAN", "invoice span not found")
            })?;
        // Drawn at (72, 740) on 595x842 -> x0 ≈ 0.121, y0 ≈ (842 - 760)/842 ≈ 0.097..0.13
        assert!(invoice_span.bounds_pt.left >= 70.0 && invoice_span.bounds_pt.left <= 80.0);
        assert!(invoice_span.bbox.y0 < 0.20);
        assert_eq!(invoice_span.font_size_pt, Some(18.0));
        assert!(invoice_span.font_name.is_some());

        // Total line drawn below at y=690 -> must sit strictly lower than Invoice line (larger y0)
        let total_span = page0
            .spans
            .iter()
            .find(|s| s.text.contains("1,250.00"))
            .ok_or_else(|| DocIntelError::invalid_input("MISSING_SPAN", "total span not found"))?;
        assert!(total_span.bbox.y0 > invoice_span.bbox.y0);

        // 2. Verify embedded 16x8 raster image placement bbox + pixel color accuracy
        let images = extract_page_images(&engine, &handle, PageIndex(0), &cancel)?;
        assert_eq!(images.len(), 1);
        let img = &images[0];
        assert_eq!(img.width_px, 16);
        assert_eq!(img.height_px, 8);
        assert_eq!(img.pixels_rgba.len(), 16 * 8 * 4);

        // Expected placement rect in build_text_and_image_pdf: [160, 0, 0, 80, 72, 500] on 595x842
        let expected_bbox = NormalizedBBox::new(
            72.0 / 595.0,
            (842.0 - 580.0) / 842.0,
            232.0 / 595.0,
            (842.0 - 500.0) / 842.0,
        )?;
        assert!(
            img.bbox.iou(&expected_bbox) > 0.98,
            "image bbox {:?} diverged from ground truth {:?} (IoU={})",
            img.bbox,
            expected_bbox,
            img.bbox.iou(&expected_bbox)
        );

        // Check left pixel crimson ~(220, 40, 40) vs right pixel emerald ~(40, 180, 70)
        let left_px = &img.pixels_rgba[0..4];
        let right_px = &img.pixels_rgba[(15 * 4)..(16 * 4)];
        assert!(left_px[0] > 200 && left_px[1] < 60 && left_px[2] < 60);
        assert!(right_px[0] < 60 && right_px[1] > 160 && right_px[2] < 90);

        // Page 1 has no images
        assert!(extract_page_images(&engine, &handle, PageIndex(1), &cancel)?.is_empty());

        Ok(())
    }

    #[test]
    fn enforces_image_dimension_limits_cancellation_and_out_of_range_errors() -> DocIntelResult<()>
    {
        let engine = PdfiumEngine::discover()?;
        let pdf_bytes = build_text_and_image_pdf();

        // Tight max_image_dimension_px = 10 must block 16x8 image BEFORE full decoding!
        let mut tight = ResourceLimits::mobile_default();
        tight.max_image_dimension_px = 10;
        let handle = engine.open_bytes(pdf_bytes, &tight)?;
        let cancel = CancelToken::new();

        assert!(matches!(
            extract_page_images(&engine, &handle, PageIndex(0), &cancel),
            Err(DocIntelError::ResourceLimitExceeded { limit_name, .. }) if limit_name == "max_image_dimension_px"
        ));

        // Cancellation guard
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            extract_page_text(&engine, &handle, PageIndex(0), &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));
        assert!(matches!(
            extract_page_images(&engine, &handle, PageIndex(0), &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));

        // Out-of-range page index
        let clean = build_clean_multipage_pdf(1, "One Page", "DocIntel");
        let h_clean = engine.open_bytes(clean, &ResourceLimits::mobile_default())?;
        assert!(matches!(
            extract_page_text(&engine, &h_clean, PageIndex(5), &cancel),
            Err(DocIntelError::InvalidInput { code, .. }) if code == "PAGE_INDEX_OUT_OF_RANGE"
        ));

        Ok(())
    }

    #[test]
    fn extract_document_text_and_subsequent_ops_reuse_pooled_pdfium_document() -> DocIntelResult<()>
    {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let pdf_bytes = build_clean_multipage_pdf(40, "Pooled 40p Doc", "DocIntel");
        let handle = engine.open_bytes(pdf_bytes, &limits)?;
        let extracted = extract_document_text(&engine, &handle, &cancel)?;
        assert_eq!(extracted.len(), 40);
        assert!(extracted[0].full_text.contains("Page 1"));
        assert!(extracted[39].full_text.contains("Page 40"));

        let _p0 = extract_page_text(&engine, &handle, PageIndex(0), &cancel)?;
        let _p1 = extract_page_images(&engine, &handle, PageIndex(0), &cancel)?;
        let _img = engine.render_page(
            &handle,
            &crate::engine::RenderRequest::at_dpi(PageIndex(0), 72),
            &cancel,
        )?;
        let stats_after = engine.pool_stats();
        assert!(
            stats_after.pool_hits >= 1,
            "expected pooled PDFium cache hits across open + 40p extract + page ops, stats={stats_after:?}"
        );
        let _ = engine.evict_document(handle.document_key());

        Ok(())
    }

    #[test]
    fn extract_page_images_never_mutates_subsequent_pooled_render() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let pdf_bytes = build_text_and_image_pdf();
        let handle = engine.open_bytes(pdf_bytes, &limits)?;
        let req = crate::engine::RenderRequest::at_dpi(PageIndex(0), 150);

        let before = engine.render_page(&handle, &req, &cancel)?;
        let extracted = extract_page_images(&engine, &handle, PageIndex(0), &cancel)?;
        assert!(
            !extracted.is_empty(),
            "fixture must contain at least one embedded raster image"
        );
        let after = engine.render_page(&handle, &req, &cancel)?;

        assert_eq!(before.width, after.width);
        assert_eq!(before.height, after.height);
        assert_eq!(
            before.pixels_rgba, after.pixels_rgba,
            "extract_page_images must not mutate pooled PDFium page object matrices"
        );
        let _ = engine.evict_document(handle.document_key());
        Ok(())
    }
}

//! Searchable PDF generation via invisible (`3 Tr`) positioned text layers (`REQ-OCR-008`, `ADR-003`, `v1.2-1.1.1`).
//!
//! Supports:
//! - [`SearchablePdfWriter`]: streaming, memory-bounded incremental assembly of standalone
//!   multi-page searchable PDFs with `FlateDecode` or `DCTDecode` (JPEG) compression so only one
//!   uncompressed page frame is ever resident in RAM;
//! - [`build_searchable_pdf_from_rgb_pages`]: convenience wrapper over [`SearchablePdfWriter`]; and
//! - [`overlay_invisible_text_layer_on_pdf`]: injecting collision-free (`/DocIntelOcrF1`,
//!   `/DocIntelOcrU*`), unlimited-Unicode, `/Rotate`- and inherited-`/MediaBox`-aware invisible
//!   text layers over existing scanned or hybrid PDFs while keeping visual rendering pixel-identical.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits,
};
use flate2::write::ZlibEncoder;
use flate2::Compression;
use image::codecs::jpeg::JpegEncoder;
use image::ExtendedColorType;
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_writer::{Content as PdfWriterContent, Filter, Finish, Name, Pdf, Rect, Ref};

use crate::limits_guard::{persist_validated_pdf_atomic, validate_pdf_bytes};

/// Collision-free PDF font resource name for invisible WinAnsi Helvetica text.
const OCR_WINANSI_FONT_NAME: &[u8] = b"DocIntelOcrF1";

/// Prefix for collision-free multi-plane invisible Unicode Type3 fonts (`/DocIntelOcrU0`, ...).
pub const OCR_UNICODE_FONT_PREFIX: &str = "DocIntelOcrU";

/// Maximum parent chain depth walked when resolving inherited PDF page attributes.
const MAX_PAGE_TREE_DEPTH: usize = 32;

/// Single positioned token to embed cleanly inside an invisible PDF text layer (`3 Tr`).
#[derive(Debug, Clone, PartialEq)]
pub struct InvisibleTextSpan {
    /// Recognized UTF-8 token text.
    pub text: String,
    /// Normalized visual top-left page bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
}

/// Complete invisible text layer for one PDF page.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchablePageTextLayer {
    /// Zero-based page index targeted in the PDF document.
    pub page_index: PageIndex,
    /// Ordered word tokens positioned over their visual glyphs.
    pub words: Vec<InvisibleTextSpan>,
}

/// Input raster page descriptor used by [`build_searchable_pdf_from_rgb_pages`] and
/// [`SearchablePdfWriter::push_rgb_page`].
#[derive(Debug, Clone, Copy)]
pub struct SearchableRasterPage<'a> {
    /// RGB8 (`width * height * 3`) packed raster image bytes.
    pub rgb_bytes: &'a [u8],
    /// Pixel width (>= 1).
    pub width_px: u32,
    /// Pixel height (>= 1).
    pub height_px: u32,
    /// Horizontal & vertical DPI used to compute physical PDF page size in points (default `150.0`).
    pub dpi: f32,
    /// Invisible positioned text spans aligned to this page.
    pub words: &'a [InvisibleTextSpan],
}

/// Input Mixed Raster Content (MRC) restored page descriptor used by
/// [`SearchablePdfWriter::push_mrc_page`] and [`build_searchable_mrc_pdf_from_pages`] (`17.2.2`).
#[derive(Debug, Clone, Copy)]
pub struct SearchableMrcPage<'a> {
    /// MRC-restored (`#FFFFFF` or preserved tint + color-sharpened foreground) RGB8 raster bytes.
    pub composited_rgb: &'a [u8],
    /// Optional uniform page background color (`[255, 255, 255]` or preserved intentional tint)
    /// drawn cleanly as a base vector rectangle beneath the MRC raster.
    pub background_rgb: Option<[u8; 3]>,
    /// Pixel width (>= 1).
    pub width_px: u32,
    /// Pixel height (>= 1).
    pub height_px: u32,
    /// Horizontal & vertical DPI used to compute physical PDF page size in points (`150.0` default).
    pub dpi: f32,
    /// Invisible (`3 Tr`) OCR word spans in top-left normalized `[0.0..=1.0]` coordinates.
    pub words: &'a [InvisibleTextSpan],
}

/// Image compression codec used when embedding raster pages into standalone searchable PDFs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RasterImageCompression {
    /// Lossless `FlateDecode` (zlib) compression — zero pixel drift and 5x–40x smaller than raw RGB8.
    #[default]
    Flate,
    /// Lossy `DCTDecode` (JPEG) compression (`quality` clamped to `40..=98`) for compact photo scans.
    Jpeg {
        /// JPEG quality factor (`40..=98`, recommended `85`).
        quality: u8,
    },
}

/// Resolved PDF page geometry including inherited `/CropBox`/`/MediaBox` and `/Rotate`.
#[derive(Debug, Clone, Copy)]
struct PageGeometry {
    orig_x: f32,
    orig_y: f32,
    raw_w_pt: f32,
    raw_h_pt: f32,
    /// Clockwise page rotation normalized to `0`, `90`, `180`, or `270`.
    rotate_deg: i32,
}

impl PageGeometry {
    fn visual_size_pts(&self) -> (f32, f32) {
        match self.rotate_deg {
            90 | 270 => (self.raw_h_pt, self.raw_w_pt),
            _ => (self.raw_w_pt, self.raw_h_pt),
        }
    }

    /// Maps visual bottom-left coordinates `(u, v)` (`u` left->right, `v` bottom->top)
    /// into a PDF Text Matrix `[a, b, c, d, tx, ty]` in unrotated raw page user space.
    fn text_matrix(&self, u: f32, v: f32) -> [f64; 6] {
        match self.rotate_deg {
            90 => [
                0.0,
                1.0,
                -1.0,
                0.0,
                f64::from(self.orig_x + self.raw_w_pt - v),
                f64::from(self.orig_y + u),
            ],
            180 => [
                -1.0,
                0.0,
                0.0,
                -1.0,
                f64::from(self.orig_x + self.raw_w_pt - u),
                f64::from(self.orig_y + self.raw_h_pt - v),
            ],
            270 => [
                0.0,
                -1.0,
                1.0,
                0.0,
                f64::from(self.orig_x + v),
                f64::from(self.orig_y + self.raw_h_pt - u),
            ],
            _ => [
                1.0,
                0.0,
                0.0,
                1.0,
                f64::from(self.orig_x + u),
                f64::from(self.orig_y + v),
            ],
        }
    }
}

/// Streaming incremental writer for building standalone multi-page searchable PDFs without
/// holding all uncompressed page images in RAM simultaneously (`v1.2-1.1.1`).
pub struct SearchablePdfWriter {
    pdf: Pdf,
    alloc_id: i32,
    catalog_id: Ref,
    pages_id: Ref,
    f1_id: Ref,
    page_refs: Vec<Ref>,
    compression: RasterImageCompression,
}

impl SearchablePdfWriter {
    /// Creates a new incremental searchable PDF writer using the chosen raster compression codec.
    #[must_use]
    pub fn new(compression: RasterImageCompression) -> Self {
        let mut alloc_id = 1i32;
        let mut next_ref = || -> Ref {
            let r = Ref::new(alloc_id);
            alloc_id += 1;
            r
        };
        let catalog_id = next_ref();
        let pages_id = next_ref();
        let f1_id = next_ref();
        Self {
            pdf: Pdf::new(),
            alloc_id,
            catalog_id,
            pages_id,
            f1_id,
            page_refs: Vec::new(),
            compression,
        }
    }

    fn next_ref(&mut self) -> Ref {
        let r = Ref::new(self.alloc_id);
        self.alloc_id += 1;
        r
    }

    /// Returns the number of pages streamed into this writer so far.
    #[must_use]
    pub fn page_count(&self) -> usize {
        self.page_refs.len()
    }

    /// Compresses and appends a single RGB8 raster page + aligned invisible OCR text layer.
    ///
    /// After this method returns, the caller may immediately drop `page.rgb_bytes` so RAM usage
    /// stays bounded to a single uncompressed page frame even for 1,000-page documents.
    pub fn push_rgb_page(
        &mut self,
        page: SearchableRasterPage<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<()> {
        self.push_raster_page_internal(
            page.rgb_bytes,
            None,
            page.width_px,
            page.height_px,
            page.dpi,
            page.words,
            cancel,
        )
    }

    /// Compresses and appends a single Stage 17.2.1 MRC-restored page with a clean `#FFFFFF` (or
    /// intentional tint) background underlay and 1:1 coordinate-exact invisible (`3 Tr`) text (`17.2.2`).
    pub fn push_mrc_page(
        &mut self,
        page: SearchableMrcPage<'_>,
        cancel: &CancelToken,
    ) -> DocIntelResult<()> {
        self.push_raster_page_internal(
            page.composited_rgb,
            page.background_rgb,
            page.width_px,
            page.height_px,
            page.dpi,
            page.words,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn push_raster_page_internal(
        &mut self,
        rgb_bytes: &[u8],
        background_rgb: Option<[u8; 3]>,
        width_px: u32,
        height_px: u32,
        dpi: f32,
        words: &[InvisibleTextSpan],
        cancel: &CancelToken,
    ) -> DocIntelResult<()> {
        cancel.check("searchable_build_page")?;
        if width_px == 0 || height_px == 0 || !dpi.is_finite() || !(36.0..=1200.0).contains(&dpi) {
            return Err(DocIntelError::invalid_input(
                "INVALID_SEARCHABLE_PAGE_GEOM",
                "page dimensions must be >= 1px and dpi within 36..=1200",
            ));
        }
        let expected_len = (width_px as usize)
            .checked_mul(height_px as usize)
            .and_then(|px| px.checked_mul(3))
            .ok_or_else(|| {
                DocIntelError::limit_exceeded("page_rgb_bytes", u64::MAX, 200_000_000)
            })?;
        if rgb_bytes.len() != expected_len {
            return Err(DocIntelError::invalid_input(
                "INVALID_RGB_BUFFER_LEN",
                "page rgb_bytes length does not match width * height * 3",
            ));
        }

        let (encoded_img, filter) =
            compress_rgb_for_pdf(rgb_bytes, width_px, height_px, self.compression)?;

        let page_id = self.next_ref();
        let content_id = self.next_ref();
        let img_id = self.next_ref();
        self.page_refs.push(page_id);

        let w_pt = (width_px as f32) * 72.0 / dpi;
        let h_pt = (height_px as f32) * 72.0 / dpi;

        let mut xobj = self.pdf.image_xobject(img_id, &encoded_img);
        xobj.filter(filter);
        xobj.width(i32::try_from(width_px).unwrap_or(i32::MAX));
        xobj.height(i32::try_from(height_px).unwrap_or(i32::MAX));
        xobj.color_space().device_rgb();
        xobj.bits_per_component(8);
        xobj.finish();

        let geom = PageGeometry {
            orig_x: 0.0,
            orig_y: 0.0,
            raw_w_pt: w_pt,
            raw_h_pt: h_pt,
            rotate_deg: 0,
        };
        let mut unicode_atlas = UnicodeType3Atlas::default();
        let text_ops = encode_invisible_text_ops(words, geom, &mut unicode_atlas)?;

        let mut alloc_id = self.alloc_id;
        let unicode_fonts = unicode_atlas.write_into_pdf_writer(&mut self.pdf, &mut || {
            let r = Ref::new(alloc_id);
            alloc_id += 1;
            r
        });
        self.alloc_id = alloc_id;

        let mut img_draw = PdfWriterContent::new();
        if let Some([r, g, b]) = background_rgb {
            img_draw.save_state();
            img_draw.set_fill_rgb(
                f32::from(r) / 255.0,
                f32::from(g) / 255.0,
                f32::from(b) / 255.0,
            );
            img_draw.rect(0.0, 0.0, w_pt, h_pt);
            img_draw.fill_nonzero();
            img_draw.restore_state();
        }
        img_draw.save_state();
        img_draw.transform([w_pt, 0.0, 0.0, h_pt, 0.0, 0.0]);
        img_draw.x_object(Name(b"Im0"));
        img_draw.restore_state();
        let mut combined_stream = img_draw.finish().to_vec();
        combined_stream.push(b'\n');
        combined_stream.extend_from_slice(&text_ops);

        let compressed_content = zlib_compress(&combined_stream)?;
        let mut content_stream = self.pdf.stream(content_id, &compressed_content);
        content_stream.filter(Filter::FlateDecode);
        content_stream.finish();

        let mut pg = self.pdf.page(page_id);
        pg.parent(self.pages_id);
        pg.media_box(Rect::new(0.0, 0.0, w_pt, h_pt));
        pg.contents(content_id);
        let mut res = pg.resources();
        res.x_objects().pair(Name(b"Im0"), img_id);
        let mut fonts = res.fonts();
        fonts.pair(Name(OCR_WINANSI_FONT_NAME), self.f1_id);
        for (font_name, font_ref) in &unicode_fonts {
            fonts.pair(Name(font_name.as_bytes()), *font_ref);
        }
        fonts.finish();
        res.finish();
        pg.finish();

        Ok(())
    }

    /// Finalizes the PDF catalog and returns the complete searchable PDF byte buffer.
    pub fn finish(mut self) -> DocIntelResult<Vec<u8>> {
        if self.page_refs.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_SEARCHABLE_PAGES",
                "at least one page is required to build a searchable PDF",
            ));
        }

        let mut f1 = self.pdf.type1_font(self.f1_id);
        f1.base_font(Name(b"Helvetica"));
        f1.encoding_predefined(Name(b"WinAnsiEncoding"));
        f1.finish();

        self.pdf
            .pages(self.pages_id)
            .kids(self.page_refs.iter().copied())
            .count(i32::try_from(self.page_refs.len()).unwrap_or(i32::MAX));
        self.pdf.catalog(self.catalog_id).pages(self.pages_id);

        Ok(self.pdf.finish())
    }

    /// Finalizes, validates against `limits`, and atomically writes the searchable PDF to `dst_path`.
    pub fn finish_to_file_atomic(
        self,
        dst_path: &Path,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<u64> {
        cancel.check("searchable_finish_atomic")?;
        let pdf_bytes = self.finish()?;
        let len = pdf_bytes.len() as u64;
        persist_validated_pdf_atomic(&pdf_bytes, dst_path, limits)?;
        Ok(len)
    }
}

/// Overlays aligned invisible (`3 Tr`) selectable text layers onto an existing PDF document.
///
/// Preserves existing `/F1`/`/F3` fonts via collision-free `/DocIntelOcrF1` & `/DocIntelOcrU*`
/// font names, supports >254 unique Unicode glyphs per page, respects page `/Rotate` and
/// inherited `/MediaBox`/`/CropBox`, and never modifies the source bytes in place.
pub fn overlay_invisible_text_layer_on_pdf(
    src_pdf_bytes: &[u8],
    layers: &[SearchablePageTextLayer],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("searchable_overlay_start")?;
    validate_pdf_bytes(src_pdf_bytes, limits)?;

    let mut doc =
        Document::load_mem(src_pdf_bytes).map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_LOAD_SEARCHABLE".to_string(),
            detail: format!("failed parsing PDF for searchable overlay: {err}"),
        })?;

    if layers.is_empty() {
        let mut unchanged = Vec::new();
        doc.save_to(&mut unchanged)
            .map_err(|_| DocIntelError::IoFailure {
                code: "PDF_SAVE_SEARCHABLE".to_string(),
            })?;
        return Ok(unchanged);
    }

    let page_map: BTreeMap<u32, ObjectId> = doc.get_pages();
    let page_ids: Vec<(u32, ObjectId)> = page_map.into_iter().collect();

    // Shared standard Helvetica Type1 font (`/DocIntelOcrF1`) for ASCII / WinAnsi tokens.
    let mut f1_dict = Dictionary::new();
    f1_dict.set("Type", Object::Name(b"Font".to_vec()));
    f1_dict.set("Subtype", Object::Name(b"Type1".to_vec()));
    f1_dict.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    f1_dict.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    let f1_id = doc.add_object(Object::Dictionary(f1_dict));

    let layer_lookup: HashMap<u32, &SearchablePageTextLayer> =
        layers.iter().map(|l| (l.page_index.0, l)).collect();

    for (zero_idx, (_page_num, page_id)) in page_ids.iter().enumerate() {
        cancel.check("searchable_overlay_page")?;
        let Some(layer) = layer_lookup.get(&(zero_idx as u32)) else {
            continue;
        };
        if layer.words.is_empty() {
            continue;
        }

        let geom = page_geometry_pts(&doc, *page_id);
        let mut unicode_atlas = UnicodeType3Atlas::default();
        let stream_bytes = encode_invisible_text_ops(&layer.words, geom, &mut unicode_atlas)?;
        let unicode_fonts = unicode_atlas.insert_into_lopdf(&mut doc);

        ensure_page_font_resources(&mut doc, *page_id, f1_id, &unicode_fonts)?;
        let mut content_stream = Stream::new(Dictionary::new(), stream_bytes);
        let _ = content_stream.compress();
        let content_id = doc.add_object(Object::Stream(content_stream));
        append_content_stream_to_page(&mut doc, *page_id, content_id)?;
    }

    let mut out = Vec::new();
    doc.save_to(&mut out)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SAVE_SEARCHABLE".to_string(),
            detail: format!("failed serializing searchable PDF: {err}"),
        })?;
    Ok(out)
}

/// Builds a standalone searchable multi-page PDF directly from RGB8 scanned pages + OCR spans.
///
/// Uses lossless `FlateDecode` compression by default for zero visual drift and compact file size.
pub fn build_searchable_pdf_from_rgb_pages(
    pages: &[SearchableRasterPage<'_>],
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("searchable_build_start")?;
    let mut writer = SearchablePdfWriter::new(RasterImageCompression::Flate);
    for page in pages {
        writer.push_rgb_page(*page, cancel)?;
    }
    writer.finish()
}

/// Builds a standalone 1:1 Searchable MRC PDF from Stage 17.2.1 MRC-restored pages + exact OCR spans (`17.2.2`).
pub fn build_searchable_mrc_pdf_from_pages(
    pages: &[SearchableMrcPage<'_>],
    compression: RasterImageCompression,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("searchable_mrc_build_start")?;
    let mut writer = SearchablePdfWriter::new(compression);
    for page in pages {
        writer.push_mrc_page(*page, cancel)?;
    }
    writer.finish()
}

fn zlib_compress(raw: &[u8]) -> DocIntelResult<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(raw)
        .map_err(|_| DocIntelError::IoFailure {
            code: "PDF_FLATE_WRITE".to_string(),
        })?;
    encoder.finish().map_err(|_| DocIntelError::IoFailure {
        code: "PDF_FLATE_FINISH".to_string(),
    })
}

fn compress_rgb_for_pdf(
    rgb: &[u8],
    width_px: u32,
    height_px: u32,
    codec: RasterImageCompression,
) -> DocIntelResult<(Vec<u8>, Filter)> {
    match codec {
        RasterImageCompression::Flate => Ok((zlib_compress(rgb)?, Filter::FlateDecode)),
        RasterImageCompression::Jpeg { quality } => {
            let clamped_q = quality.clamp(40, 98);
            let mut jpeg_buf = Vec::new();
            let mut encoder = JpegEncoder::new_with_quality(&mut jpeg_buf, clamped_q);
            encoder
                .encode(rgb, width_px, height_px, ExtendedColorType::Rgb8)
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDF_JPEG_ENCODE".to_string(),
                    detail: format!("failed JPEG encoding raster PDF page: {err}"),
                })?;
            Ok((jpeg_buf, Filter::DctDecode))
        }
    }
}

/// Resolves an inheritable attribute (`CropBox`, `MediaBox`, `Rotate`, `Resources`) by walking
/// the PDF page's `/Parent` chain cleanly up to `MAX_PAGE_TREE_DEPTH`.
fn lookup_inheritable_page_attr<'a>(
    doc: &'a Document,
    page_id: ObjectId,
    key: &[u8],
) -> Option<&'a Object> {
    let mut current = Some(page_id);
    let mut depth = 0usize;
    while let Some(obj_id) = current {
        if depth >= MAX_PAGE_TREE_DEPTH {
            break;
        }
        depth += 1;
        let Ok(dict) = doc.get_dictionary(obj_id) else {
            break;
        };
        if let Ok(val) = dict.get(key) {
            return Some(val);
        }
        current = dict.get(b"Parent").ok().and_then(|o| o.as_reference().ok());
    }
    None
}

fn parse_pdf_box(doc: &Document, box_obj: &Object) -> Option<(f32, f32, f32, f32)> {
    let arr = doc
        .dereference(box_obj)
        .and_then(|(_, resolved)| resolved.as_array())
        .ok()?;
    if arr.len() != 4 {
        return None;
    }
    let val = |o: &Object| -> Option<f32> {
        let resolved = doc.dereference(o).map(|(_, r)| r).unwrap_or(o);
        match resolved {
            Object::Real(v) => Some(*v as f32),
            Object::Integer(v) => Some(*v as f32),
            _ => None,
        }
    };
    let (x0, y0, x1, y1) = (val(&arr[0])?, val(&arr[1])?, val(&arr[2])?, val(&arr[3])?);
    let w = (x1 - x0).abs().max(1.0);
    let h = (y1 - y0).abs().max(1.0);
    Some((x0.min(x1), y0.min(y1), w, h))
}

fn page_geometry_pts(doc: &Document, page_id: ObjectId) -> PageGeometry {
    let (orig_x, orig_y, raw_w_pt, raw_h_pt) =
        lookup_inheritable_page_attr(doc, page_id, b"CropBox")
            .and_then(|o| parse_pdf_box(doc, o))
            .or_else(|| {
                lookup_inheritable_page_attr(doc, page_id, b"MediaBox")
                    .and_then(|o| parse_pdf_box(doc, o))
            })
            .unwrap_or((0.0f32, 0.0f32, 595.0f32, 842.0f32));

    let rotate_deg = lookup_inheritable_page_attr(doc, page_id, b"Rotate")
        .and_then(|o| {
            let resolved = doc.dereference(o).map(|(_, r)| r).unwrap_or(o);
            resolved.as_i64().ok()
        })
        .map(|deg| {
            let m = deg.rem_euclid(360);
            match m {
                90 | 180 | 270 => m as i32,
                _ => 0,
            }
        })
        .unwrap_or(0);

    PageGeometry {
        orig_x,
        orig_y,
        raw_w_pt,
        raw_h_pt,
        rotate_deg,
    }
}

fn insert_ocr_fonts_into_dict(
    fdict: &mut Dictionary,
    f1_id: ObjectId,
    unicode_fonts: &[(String, ObjectId)],
) {
    fdict.set(OCR_WINANSI_FONT_NAME, Object::Reference(f1_id));
    for (name, id) in unicode_fonts {
        fdict.set(name.as_bytes(), Object::Reference(*id));
    }
}

fn ensure_page_font_resources(
    doc: &mut Document,
    page_id: ObjectId,
    f1_id: ObjectId,
    unicode_fonts: &[(String, ObjectId)],
) -> DocIntelResult<()> {
    let direct_res_ref = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Resources").ok())
        .and_then(|o| o.as_reference().ok());

    if let Some(res_id) = direct_res_ref {
        let font_ref = doc
            .get_dictionary(res_id)
            .ok()
            .and_then(|d| d.get(b"Font").ok())
            .and_then(|o| o.as_reference().ok());

        if let Some(fid) = font_ref {
            if let Ok(Object::Dictionary(ref mut fdict)) = doc.get_object_mut(fid) {
                insert_ocr_fonts_into_dict(fdict, f1_id, unicode_fonts);
            }
        } else if let Ok(Object::Dictionary(ref mut res_dict)) = doc.get_object_mut(res_id) {
            let mut fdict = res_dict
                .get(b"Font")
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned()
                .unwrap_or_default();
            insert_ocr_fonts_into_dict(&mut fdict, f1_id, unicode_fonts);
            res_dict.set("Font", Object::Dictionary(fdict));
        }
        return Ok(());
    }

    // Clone either the direct inline /Resources dict or an inherited /Resources dict from /Parent.
    let mut inline_res = lookup_inheritable_page_attr(doc, page_id, b"Resources")
        .and_then(|o| doc.dereference(o).ok().and_then(|(_, r)| r.as_dict().ok()))
        .cloned()
        .unwrap_or_default();

    let mut fdict = inline_res
        .get(b"Font")
        .ok()
        .and_then(|o| doc.dereference(o).ok().and_then(|(_, r)| r.as_dict().ok()))
        .cloned()
        .unwrap_or_default();
    insert_ocr_fonts_into_dict(&mut fdict, f1_id, unicode_fonts);
    inline_res.set("Font", Object::Dictionary(fdict));

    if let Ok(Object::Dictionary(ref mut pg_dict)) = doc.get_object_mut(page_id) {
        pg_dict.set("Resources", Object::Dictionary(inline_res));
    }
    Ok(())
}

fn append_content_stream_to_page(
    doc: &mut Document,
    page_id: ObjectId,
    new_stream_id: ObjectId,
) -> DocIntelResult<()> {
    let Ok(Object::Dictionary(ref mut page_dict)) = doc.get_object_mut(page_id) else {
        return Err(DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "INVALID_PAGE_DICT".to_string(),
            detail: "target PDF page entry is not a dictionary".to_string(),
        });
    };
    let merged = match page_dict.get(b"Contents").ok().cloned() {
        Some(Object::Reference(r)) => {
            Object::Array(vec![Object::Reference(r), Object::Reference(new_stream_id)])
        }
        Some(Object::Array(mut arr)) => {
            arr.push(Object::Reference(new_stream_id));
            Object::Array(arr)
        }
        _ => Object::Reference(new_stream_id),
    };
    page_dict.set("Contents", merged);
    Ok(())
}

fn encode_invisible_text_ops(
    words: &[InvisibleTextSpan],
    geom: PageGeometry,
    unicode_atlas: &mut UnicodeType3Atlas,
) -> DocIntelResult<Vec<u8>> {
    let (vis_w_pt, vis_h_pt) = geom.visual_size_pts();
    let mut ops: Vec<Operation> = Vec::new();
    ops.push(Operation::new("q", Vec::new()));
    ops.push(Operation::new("BT", Vec::new()));
    // PDF Text Rendering Mode 3 = neither fill nor stroke (visually invisible, searchable/selectable!).
    ops.push(Operation::new("Tr", vec![Object::Integer(3)]));

    for span in words {
        let trimmed = span.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let x0 = span.bbox.x0.clamp(0.0, 0.999);
        let y0 = span.bbox.y0.clamp(0.0, 0.999);
        let x1 = span.bbox.x1.clamp(x0 + 1e-4, 1.0);
        let y1 = span.bbox.y1.clamp(y0 + 1e-4, 1.0);
        let u_left = x0 * vis_w_pt;
        let u_right = x1 * vis_w_pt;
        let v_bottom = (1.0 - y1) * vis_h_pt;
        let v_top = (1.0 - y0) * vis_h_pt;
        let target_w_pt = (u_right - u_left).max(1.0);
        let box_h_pt = (v_top - v_bottom).max(2.0);
        // Align Helvetica ascender (+0.718 em) & descender (-0.207 em) 1:1 inside [v_bottom, v_top].
        let font_pt = (box_h_pt * 1.04).max(2.0);
        let baseline_v = v_bottom + box_h_pt * 0.21;

        let all_winansi = trimmed.chars().all(unicode_to_winansi_byte_is_some);
        if all_winansi {
            let mut bytes = Vec::with_capacity(trimmed.len());
            let mut approx_adv = 0.0f32;
            for ch in trimmed.chars() {
                if let Some(b) = unicode_to_winansi_byte(ch) {
                    bytes.push(b);
                    approx_adv += approx_helvetica_width(ch);
                }
            }
            if bytes.is_empty() {
                continue;
            }
            let base_w_pt = (approx_adv * font_pt).max(0.2);
            let tz = ((target_w_pt / base_w_pt) * 100.0).clamp(15.0, 500.0);
            let tm = geom.text_matrix(u_left, baseline_v);

            ops.push(Operation::new(
                "Tf",
                vec![
                    Object::Name(OCR_WINANSI_FONT_NAME.to_vec()),
                    Object::Real(f64::from(font_pt)),
                ],
            ));
            ops.push(Operation::new("Tz", vec![Object::Real(f64::from(tz))]));
            ops.push(Operation::new(
                "Tm",
                tm.into_iter().map(Object::Real).collect(),
            ));
            ops.push(Operation::new(
                "Tj",
                vec![Object::String(bytes, lopdf::StringFormat::Literal)],
            ));
        } else {
            let runs = unicode_atlas.encode_runs(trimmed);
            let total_glyphs: usize = runs.iter().map(|(_, codes)| codes.len()).sum();
            if total_glyphs == 0 {
                continue;
            }
            let base_w_pt = ((total_glyphs as f32) * font_pt).max(0.2);
            let tz = ((target_w_pt / base_w_pt) * 100.0).clamp(15.0, 500.0);
            let per_glyph_u = target_w_pt / (total_glyphs as f32);
            let mut glyph_cursor = 0usize;

            for (plane_idx, codes) in runs {
                let run_len = codes.len();
                let run_u = u_left + (glyph_cursor as f32) * per_glyph_u;
                glyph_cursor += run_len;
                let tm = geom.text_matrix(run_u, baseline_v);
                let font_name = format!("{OCR_UNICODE_FONT_PREFIX}{plane_idx}");

                ops.push(Operation::new(
                    "Tf",
                    vec![
                        Object::Name(font_name.into_bytes()),
                        Object::Real(f64::from(font_pt)),
                    ],
                ));
                ops.push(Operation::new("Tz", vec![Object::Real(f64::from(tz))]));
                ops.push(Operation::new(
                    "Tm",
                    tm.into_iter().map(Object::Real).collect(),
                ));
                ops.push(Operation::new(
                    "Tj",
                    vec![Object::String(codes, lopdf::StringFormat::Hexadecimal)],
                ));
            }
        }
    }

    ops.push(Operation::new("ET", Vec::new()));
    ops.push(Operation::new("Q", Vec::new()));
    Content { operations: ops }
        .encode()
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_ENCODE_TEXT_LAYER".to_string(),
            detail: format!("failed encoding invisible text layer stream: {err}"),
        })
}

const fn unicode_to_winansi_byte_is_some(ch: char) -> bool {
    unicode_to_winansi_byte(ch).is_some()
}

/// Maps Unicode code points onto PDF `WinAnsiEncoding` (Windows-1252), including `0x80..=0x9F`.
const fn unicode_to_winansi_byte(ch: char) -> Option<u8> {
    match ch {
        '\u{0020}'..='\u{007E}' | '\u{00A0}'..='\u{00FF}' => Some(ch as u8),
        '\u{20AC}' => Some(0x80), // €
        '\u{201A}' => Some(0x82), // ‚
        '\u{0192}' => Some(0x83), // ƒ
        '\u{201E}' => Some(0x84), // „
        '\u{2026}' => Some(0x85), // …
        '\u{2020}' => Some(0x86), // †
        '\u{2021}' => Some(0x87), // ‡
        '\u{02C6}' => Some(0x88), // ˆ
        '\u{2030}' => Some(0x89), // ‰
        '\u{0160}' => Some(0x8A), // Š
        '\u{2039}' => Some(0x8B), // ‹
        '\u{0152}' => Some(0x8C), // Œ
        '\u{017D}' => Some(0x8E), // Ž
        '\u{2018}' => Some(0x91), // ‘
        '\u{2019}' => Some(0x92), // ’
        '\u{201C}' => Some(0x93), // “
        '\u{201D}' => Some(0x94), // ”
        '\u{2022}' => Some(0x95), // •
        '\u{2013}' => Some(0x96), // –
        '\u{2014}' => Some(0x97), // —
        '\u{02DC}' => Some(0x98), // ˜
        '\u{2122}' => Some(0x99), // ™
        '\u{0161}' => Some(0x9A), // š
        '\u{203A}' => Some(0x9B), // ›
        '\u{0153}' => Some(0x9C), // œ
        '\u{017E}' => Some(0x9E), // ž
        '\u{0178}' => Some(0x9F), // Ÿ
        _ => None,
    }
}

/// Standard PDF `/BaseFont /Helvetica` WinAnsi Type1 advance widths (em-normalized) so
/// `Tz` horizontal scaling aligns invisible `3 Tr` selection bounds 1:1 with visual glyphs.
const fn approx_helvetica_width(ch: char) -> f32 {
    match ch {
        'i' | 'j' | 'l' => 0.222,
        ' ' | '!' | '\'' | ',' | '.' | ':' | ';' | 'I' | '|' | 'f' | 't' => 0.278,
        'r' | '(' | ')' | '[' | ']' | '-' | '/' | '\\' => 0.333,
        '"' => 0.355,
        's' | 'k' | 'v' | 'x' | 'y' | 'z' | 'J' => 0.500,
        'F' | 'T' | 'Z' | 'L' => 0.611,
        'A' | 'B' | 'E' | 'K' | 'P' | 'S' | 'V' | 'X' | 'Y' => 0.667,
        'C' | 'D' | 'G' | 'H' | 'N' | 'O' | 'Q' | 'R' | 'U' | 'w' => 0.722,
        'm' | 'M' => 0.833,
        'W' => 0.944,
        _ => 0.556,
    }
}

/// Single 254-glyph invisible Type3 font plane with a `/ToUnicode` CMap.
#[derive(Default)]
struct UnicodeType3Plane {
    code_to_char: Vec<(u8, char)>,
}

impl UnicodeType3Plane {
    fn build_tounicode_cmap(&self) -> Vec<u8> {
        let mut cmap = String::from(
            "/CIDInit /ProcSet findresource begin\n\
             12 dict begin\n\
             begincmap\n\
             /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
             /CMapName /Adobe-Identity-UCS def\n\
             /CMapType 2 def\n\
             1 begincodespacerange\n\
             <01> <FF>\n\
             endcodespacerange\n",
        );
        for chunk in self.code_to_char.chunks(100) {
            let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
            for &(code, ch) in chunk {
                let mut buf = [0u16; 2];
                let units = ch.encode_utf16(&mut buf);
                let mut hex_u16 = String::new();
                for u in units.iter() {
                    let _ = write!(hex_u16, "{u:04X}");
                }
                let _ = writeln!(cmap, "<{code:02X}> <{hex_u16}>");
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
        cmap.into_bytes()
    }

    fn insert_into_lopdf(&self, doc: &mut Document, empty_proc_id: ObjectId) -> ObjectId {
        let mut char_procs = Dictionary::new();
        let mut enc_diffs = Vec::new();
        let mut widths = vec![Object::Integer(1000); self.code_to_char.len()];

        for (idx, &(code, _)) in self.code_to_char.iter().enumerate() {
            let gname = format!("g{code}");
            char_procs.set(gname.as_bytes(), Object::Reference(empty_proc_id));
            if idx == 0 {
                enc_diffs.push(Object::Integer(i64::from(code)));
            }
            enc_diffs.push(Object::Name(gname.into_bytes()));
            widths[idx] = Object::Integer(1000);
        }

        let mut enc_dict = Dictionary::new();
        enc_dict.set("Type", Object::Name(b"Encoding".to_vec()));
        enc_dict.set("Differences", Object::Array(enc_diffs));

        let mut tounicode_stream = Stream::new(Dictionary::new(), self.build_tounicode_cmap());
        let _ = tounicode_stream.compress();
        let tounicode_id = doc.add_object(Object::Stream(tounicode_stream));

        let first_char = self
            .code_to_char
            .first()
            .map(|(c, _)| i64::from(*c))
            .unwrap_or(1);
        let last_char = self
            .code_to_char
            .last()
            .map(|(c, _)| i64::from(*c))
            .unwrap_or(1);

        let mut font_dict = Dictionary::new();
        font_dict.set("Type", Object::Name(b"Font".to_vec()));
        font_dict.set("Subtype", Object::Name(b"Type3".to_vec()));
        font_dict.set(
            "FontBBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(1000),
                Object::Integer(1000),
            ]),
        );
        font_dict.set(
            "FontMatrix",
            Object::Array(vec![
                Object::Real(0.001),
                Object::Integer(0),
                Object::Integer(0),
                Object::Real(0.001),
                Object::Integer(0),
                Object::Integer(0),
            ]),
        );
        font_dict.set("CharProcs", Object::Dictionary(char_procs));
        font_dict.set("Encoding", Object::Dictionary(enc_dict));
        font_dict.set("FirstChar", Object::Integer(first_char));
        font_dict.set("LastChar", Object::Integer(last_char));
        font_dict.set("Widths", Object::Array(widths));
        font_dict.set("ToUnicode", Object::Reference(tounicode_id));

        doc.add_object(Object::Dictionary(font_dict))
    }

    fn write_into_pdf_writer(
        &self,
        pdf: &mut Pdf,
        proc_id: Ref,
        next_ref: &mut impl FnMut() -> Ref,
    ) -> Ref {
        let font_id = next_ref();
        let tounicode_id = next_ref();
        pdf.stream(tounicode_id, &self.build_tounicode_cmap());

        let first_char = self.code_to_char.first().map(|(c, _)| *c).unwrap_or(1);
        let last_char = self.code_to_char.last().map(|(c, _)| *c).unwrap_or(1);

        let mut t3 = pdf.type3_font(font_id);
        t3.bbox(Rect::new(0.0, 0.0, 1000.0, 1000.0));
        t3.matrix([0.001, 0.0, 0.0, 0.001, 0.0, 0.0]);
        t3.first_char(first_char);
        t3.last_char(last_char);
        t3.widths(self.code_to_char.iter().map(|_| 1000.0));
        t3.to_unicode(tounicode_id);

        let mut procs = t3.char_procs();
        for &(code, _) in &self.code_to_char {
            let gname = format!("g{code}");
            procs.pair(Name(gname.as_bytes()), proc_id);
        }
        procs.finish();

        let mut enc = t3.encoding_custom();
        let mut diffs = enc.differences();
        if !self.code_to_char.is_empty() {
            let glyph_names: Vec<String> = self
                .code_to_char
                .iter()
                .map(|(code, _)| format!("g{code}"))
                .collect();
            diffs.consecutive(first_char, glyph_names.iter().map(|s| Name(s.as_bytes())));
        }
        diffs.finish();
        enc.finish();
        t3.finish();

        font_id
    }
}

/// Multi-plane dynamic invisible Type3 Unicode atlas supporting an arbitrary number of unique
/// non-Latin characters per page (zero truncation past 254 glyphs, `v1.2-1.1.1`).
#[derive(Default)]
pub struct UnicodeType3Atlas {
    char_to_slot: HashMap<char, (usize, u8)>,
    planes: Vec<UnicodeType3Plane>,
}

impl UnicodeType3Atlas {
    const MAX_GLYPHS_PER_PLANE: usize = 254;

    /// Allocates or returns the `(plane_index, glyph_code)` slot for Unicode character `ch`.
    pub fn alloc_slot(&mut self, ch: char) -> (usize, u8) {
        if let Some(&slot) = self.char_to_slot.get(&ch) {
            return slot;
        }
        let need_new_plane = self
            .planes
            .last()
            .map(|p| p.code_to_char.len() >= Self::MAX_GLYPHS_PER_PLANE)
            .unwrap_or(true);
        if need_new_plane {
            self.planes.push(UnicodeType3Plane::default());
        }
        let plane_idx = self.planes.len() - 1;
        let plane = &mut self.planes[plane_idx];
        let next_code = (plane.code_to_char.len() + 1) as u8;
        plane.code_to_char.push((next_code, ch));
        let slot = (plane_idx, next_code);
        self.char_to_slot.insert(ch, slot);
        slot
    }

    /// Encodes `s` into contiguous `(plane_idx, codes)` runs without dropping any character.
    pub fn encode_runs(&mut self, s: &str) -> Vec<(usize, Vec<u8>)> {
        let mut runs: Vec<(usize, Vec<u8>)> = Vec::new();
        for ch in s.chars() {
            let (plane_idx, code) = self.alloc_slot(ch);
            if let Some((last_plane, last_codes)) = runs.last_mut() {
                if *last_plane == plane_idx {
                    last_codes.push(code);
                    continue;
                }
            }
            runs.push((plane_idx, vec![code]));
        }
        runs
    }

    fn insert_into_lopdf(&self, doc: &mut Document) -> Vec<(String, ObjectId)> {
        if self.planes.is_empty() {
            return Vec::new();
        }
        let empty_proc_id = doc.add_object(Object::Stream(Stream::new(
            Dictionary::new(),
            b"1000 0 0 -200 1000 800 d1\n".to_vec(),
        )));
        self.planes
            .iter()
            .enumerate()
            .map(|(idx, plane)| {
                let name = format!("{OCR_UNICODE_FONT_PREFIX}{idx}");
                let id = plane.insert_into_lopdf(doc, empty_proc_id);
                (name, id)
            })
            .collect()
    }

    /// Writes all active Type3 Unicode planes and their `/ToUnicode` CMaps into `pdf`.
    pub fn write_into_pdf_writer(
        &self,
        pdf: &mut Pdf,
        next_ref: &mut impl FnMut() -> Ref,
    ) -> Vec<(String, Ref)> {
        if self.planes.is_empty() {
            return Vec::new();
        }
        let proc_id = next_ref();
        pdf.stream(proc_id, b"1000 0 0 -200 1000 800 d1\n");
        self.planes
            .iter()
            .enumerate()
            .map(|(idx, plane)| {
                let name = format!("{OCR_UNICODE_FONT_PREFIX}{idx}");
                let font_ref = plane.write_into_pdf_writer(pdf, proc_id, next_ref);
                (name, font_ref)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{PdfEngine, PdfiumEngine, RenderRequest};
    use crate::extract::extract_page_text;

    #[test]
    fn searchable_pdf_embeds_aligned_invisible_ascii_and_unicode_text_with_zero_visual_diff(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        let w = 240u32;
        let h = 160u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for y in 24..56 {
            for x in 20..120 {
                let off = (y * (w as usize) + x) * 3;
                rgb[off] = 16;
                rgb[off + 1] = 16;
                rgb[off + 2] = 16;
            }
        }

        let base_pdf = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[],
            }],
            &cancel,
        )?;
        let box1 = NormalizedBBox::new(20.0 / 240.0, 24.0 / 160.0, 90.0 / 240.0, 56.0 / 160.0)?;
        let box2 = NormalizedBBox::new(110.0 / 240.0, 24.0 / 160.0, 200.0 / 240.0, 56.0 / 160.0)?;
        let box3 = NormalizedBBox::new(20.0 / 240.0, 88.0 / 160.0, 140.0 / 240.0, 120.0 / 160.0)?;

        let searchable_pdf = overlay_invisible_text_layer_on_pdf(
            &base_pdf,
            &[SearchablePageTextLayer {
                page_index: PageIndex(0),
                words: vec![
                    InvisibleTextSpan {
                        text: "Invoice".to_string(),
                        bbox: box1,
                    },
                    InvisibleTextSpan {
                        text: "2026".to_string(),
                        bbox: box2,
                    },
                    InvisibleTextSpan {
                        text: "π中文".to_string(),
                        bbox: box3,
                    },
                ],
            }],
            &limits,
            &cancel,
        )?;

        let base_handle = pdfium.open_bytes(base_pdf, &limits)?;
        let base_text = extract_page_text(&pdfium, &base_handle, PageIndex(0), &cancel)?;
        assert_eq!(base_text.total_chars, 0);

        let srch_handle = pdfium.open_bytes(searchable_pdf, &limits)?;
        let srch_text = extract_page_text(&pdfium, &srch_handle, PageIndex(0), &cancel)?;
        assert!(srch_text.full_text.contains("Invoice"));
        assert!(srch_text.full_text.contains("2026"));
        assert!(
            srch_text.full_text.contains("π中文"),
            "Unicode Type3 ToUnicode layer failed: {:?}",
            srch_text.full_text
        );

        let inv_span = srch_text
            .spans
            .iter()
            .find(|s| s.text.contains("Invoice"))
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "missing Invoice span"))?;
        assert!(
            inv_span.bbox.iou(&box1) > 0.35,
            "span={:?} box1={box1:?}",
            inv_span.bbox
        );

        let img_base = pdfium.render_page(
            &base_handle,
            &RenderRequest::at_dpi(PageIndex(0), 150),
            &cancel,
        )?;
        let img_srch = pdfium.render_page(
            &srch_handle,
            &RenderRequest::at_dpi(PageIndex(0), 150),
            &cancel,
        )?;
        assert_eq!(img_base.pixels_rgba, img_srch.pixels_rgba);
        Ok(())
    }

    #[test]
    fn searchable_pdf_preserves_existing_f1_f3_fonts_and_renders_identically() -> DocIntelResult<()>
    {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        // Build a hybrid PDF that explicitly defines /F1 (Times-Bold) and /F3 (Courier).
        let mut pdf = Pdf::new();
        let catalog_id = Ref::new(1);
        let pages_id = Ref::new(2);
        let page_id = Ref::new(3);
        let content_id = Ref::new(4);
        let f1_id = Ref::new(5);
        let f3_id = Ref::new(6);

        let mut content = PdfWriterContent::new();
        content.begin_text();
        content.set_font(Name(b"F1"), 18.0);
        content.next_line(50.0, 740.0);
        content.show(pdf_writer::Str(b"Original F1 Header"));
        content.set_font(Name(b"F3"), 14.0);
        content.next_line(0.0, -30.0);
        content.show(pdf_writer::Str(b"Original F3 Code"));
        content.end_text();
        pdf.stream(content_id, &content.finish());

        pdf.type1_font(f1_id).base_font(Name(b"Times-Bold"));
        pdf.type1_font(f3_id).base_font(Name(b"Courier"));

        let mut pg = pdf.page(page_id);
        pg.parent(pages_id);
        pg.media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
        pg.contents(content_id);
        let mut res = pg.resources();
        let mut fonts = res.fonts();
        fonts.pair(Name(b"F1"), f1_id);
        fonts.pair(Name(b"F3"), f3_id);
        fonts.finish();
        res.finish();
        pg.finish();

        pdf.pages(pages_id).kids([page_id]).count(1);
        pdf.catalog(catalog_id).pages(pages_id);
        let original_pdf = pdf.finish();
        let original_snapshot = original_pdf.clone();

        let overlaid_pdf = overlay_invisible_text_layer_on_pdf(
            &original_pdf,
            &[SearchablePageTextLayer {
                page_index: PageIndex(0),
                words: vec![
                    InvisibleTextSpan {
                        text: "ScannedFooter".to_string(),
                        bbox: NormalizedBBox::new(0.1, 0.85, 0.45, 0.90)?,
                    },
                    InvisibleTextSpan {
                        text: "日本語テスト".to_string(),
                        bbox: NormalizedBBox::new(0.50, 0.85, 0.85, 0.90)?,
                    },
                ],
            }],
            &limits,
            &cancel,
        )?;
        assert_eq!(original_pdf, original_snapshot);

        // Verify original visible rendering is pixel-identical (/F1 & /F3 were NOT overwritten).
        let orig_handle = pdfium.open_bytes(original_pdf, &limits)?;
        let over_handle = pdfium.open_bytes(overlaid_pdf, &limits)?;
        let orig_img = pdfium.render_page(
            &orig_handle,
            &RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        let over_img = pdfium.render_page(
            &over_handle,
            &RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        assert_eq!(orig_img.pixels_rgba, over_img.pixels_rgba);

        let extracted = extract_page_text(&pdfium, &over_handle, PageIndex(0), &cancel)?;
        assert!(extracted.full_text.contains("Original F1 Header"));
        assert!(extracted.full_text.contains("Original F3 Code"));
        assert!(extracted.full_text.contains("ScannedFooter"));
        assert!(extracted.full_text.contains("日本語テスト"));
        Ok(())
    }

    #[test]
    fn searchable_pdf_handles_over_300_unique_unicode_glyphs_and_winansi_punctuation(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        // Generate 320 distinct CJK characters spanning multiple 254-glyph Type3 planes.
        let mut cjk_words: Vec<String> = Vec::new();
        for chunk_idx in 0..32u32 {
            let mut s = String::new();
            for offset in 0..10u32 {
                let code = 0x4E00 + chunk_idx * 10 + offset;
                if let Some(ch) = char::from_u32(code) {
                    s.push(ch);
                }
            }
            cjk_words.push(s);
        }
        let winansi_punct = "€100—‘quoted’“test”…™";

        let mut spans = Vec::with_capacity(cjk_words.len() + 1);
        spans.push(InvisibleTextSpan {
            text: winansi_punct.to_string(),
            bbox: NormalizedBBox::new(0.05, 0.02, 0.90, 0.05)?,
        });
        for (idx, word) in cjk_words.iter().enumerate() {
            let y0 = 0.07 + (idx as f32) * 0.028;
            spans.push(InvisibleTextSpan {
                text: word.clone(),
                bbox: NormalizedBBox::new(0.05, y0, 0.85, (y0 + 0.022).min(0.99))?,
            });
        }

        let rgb = vec![255u8; 200 * 300 * 3];
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: 200,
                height_px: 300,
                dpi: 150.0,
                words: &spans,
            }],
            &cancel,
        )?;

        let handle = pdfium.open_bytes(pdf_bytes, &limits)?;
        let extracted = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;

        assert!(
            extracted.full_text.contains(winansi_punct),
            "WinAnsi 0x80..=0x9F punctuation mismatch: {:?}",
            extracted.full_text
        );
        // Verify every single one of the 320 unique CJK characters survived extraction cleanly.
        for (idx, word) in cjk_words.iter().enumerate() {
            assert!(
                extracted.full_text.contains(word.as_str()),
                "Missing CJK chunk #{idx} ({word}) past 254-glyph boundary"
            );
        }
        Ok(())
    }

    #[test]
    fn searchable_pdf_aligns_invisible_text_under_rotate_90_180_270_and_inherited_mediabox(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        let target_box = NormalizedBBox::new(0.15, 0.20, 0.45, 0.28)?;

        for rotate in [0i32, 90, 180, 270] {
            // Create a Letter-size (612x792) PDF where /MediaBox is inherited from /Pages.
            let mut pdf = Pdf::new();
            let catalog_id = Ref::new(1);
            let pages_id = Ref::new(2);
            let page_id = Ref::new(3);
            let content_id = Ref::new(4);

            pdf.stream(content_id, b"q Q\n");
            let mut pg = pdf.page(page_id);
            pg.parent(pages_id);
            if rotate != 0 {
                pg.rotate(rotate);
            }
            pg.contents(content_id);
            pg.finish();

            let mut pages = pdf.pages(pages_id);
            pages.kids([page_id]).count(1);
            pages.media_box(Rect::new(0.0, 0.0, 612.0, 792.0));
            pages.finish();
            pdf.catalog(catalog_id).pages(pages_id);
            let base_pdf = pdf.finish();

            let overlaid = overlay_invisible_text_layer_on_pdf(
                &base_pdf,
                &[SearchablePageTextLayer {
                    page_index: PageIndex(0),
                    words: vec![InvisibleTextSpan {
                        text: format!("Rot{rotate}Token"),
                        bbox: target_box,
                    }],
                }],
                &limits,
                &cancel,
            )?;

            let handle = pdfium.open_bytes(overlaid, &limits)?;
            let extracted = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;
            let expected_tok = format!("Rot{rotate}Token");
            let found_span = extracted
                .spans
                .iter()
                .find(|s| s.text.contains(&expected_tok))
                .ok_or_else(|| {
                    DocIntelError::invalid_input(
                        "TEST",
                        format!(
                            "missing rotated span for /Rotate {rotate}: spans={:?}",
                            extracted.spans
                        ),
                    )
                })?;
            // Map PDFium's raw PDF user-space `bounds_pt` (`612x792`) through `/Rotate`
            // into visual top-left normalized coordinates to verify exact visual alignment.
            let b = found_span.bounds_pt;
            let (raw_w, raw_h) = (612.0f32, 792.0f32);
            let (vx0, vy0, vx1, vy1) = match rotate {
                90 => (
                    b.bottom / raw_h,
                    b.left / raw_w,
                    b.top / raw_h,
                    b.right / raw_w,
                ),
                180 => (
                    1.0 - b.right / raw_w,
                    b.bottom / raw_h,
                    1.0 - b.left / raw_w,
                    b.top / raw_h,
                ),
                270 => (
                    1.0 - b.top / raw_h,
                    1.0 - b.right / raw_w,
                    1.0 - b.bottom / raw_h,
                    1.0 - b.left / raw_w,
                ),
                _ => (
                    b.left / raw_w,
                    1.0 - b.top / raw_h,
                    b.right / raw_w,
                    1.0 - b.bottom / raw_h,
                ),
            };
            let visual_bbox = NormalizedBBox::new(
                vx0.clamp(0.0, 1.0),
                vy0.clamp(0.0, 1.0),
                vx1.clamp(0.0, 1.0),
                vy1.clamp(0.0, 1.0),
            )?;
            assert!(
                visual_bbox.iou(&target_box) > 0.35,
                "/Rotate {rotate} coordinate mismatch: visual={visual_bbox:?} raw={b:?} expected={target_box:?}",
            );
        }
        Ok(())
    }

    #[test]
    fn streaming_searchable_pdf_writer_compresses_flate_and_jpeg_multi_page_cleanly(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        // 800x600 synthetic scan page -> raw RGB8 is 1,440,000 bytes/page (2.88 MB for 2 pages).
        let w = 800u32;
        let h = 600u32;
        let mut rgb = vec![245u8; (w * h * 3) as usize];
        for y in 100..140 {
            for x in 80..360 {
                let off = (y * (w as usize) + x) * 3;
                rgb[off] = 24;
                rgb[off + 1] = 28;
                rgb[off + 2] = 36;
            }
        }
        let raw_two_pages = (w * h * 3 * 2) as usize;

        for codec in [
            RasterImageCompression::Flate,
            RasterImageCompression::Jpeg { quality: 85 },
        ] {
            let mut writer = SearchablePdfWriter::new(codec);
            for page_idx in 0..2usize {
                let words = vec![InvisibleTextSpan {
                    text: format!("StreamPage{}", page_idx + 1),
                    bbox: NormalizedBBox::new(0.10, 0.16, 0.45, 0.24)?,
                }];
                writer.push_rgb_page(
                    SearchableRasterPage {
                        rgb_bytes: &rgb,
                        width_px: w,
                        height_px: h,
                        dpi: 150.0,
                        words: &words,
                    },
                    &cancel,
                )?;
            }
            assert_eq!(writer.page_count(), 2);
            let pdf_bytes = writer.finish()?;

            // Must be at least 5x smaller than uncompressed raw RGB8.
            assert!(
                pdf_bytes.len() * 5 < raw_two_pages,
                "codec={codec:?} produced {} bytes vs raw {raw_two_pages} bytes",
                pdf_bytes.len()
            );

            let handle = pdfium.open_bytes(pdf_bytes, &limits)?;
            assert_eq!(pdfium.page_count(&handle)?, 2);
            let p0 = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;
            let p1 = extract_page_text(&pdfium, &handle, PageIndex(1), &cancel)?;
            assert!(p0.full_text.contains("StreamPage1"));
            assert!(p1.full_text.contains("StreamPage2"));
        }
        Ok(())
    }

    #[test]
    fn mrc_searchable_pdf_writer_preserves_pixel_ssim_and_1_to_1_selection_boxes(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let pdfium = PdfiumEngine::discover()?;
        let limits = ResourceLimits::default();

        let (w, h) = (640_u32, 480_u32);
        let mut rgb = vec![255_u8; (w * h * 3) as usize];
        // Draw two dark ink word blocks + blue diagram bar cleanly on #FFFFFF paper.
        for y in 96..126_u32 {
            for x in 64..180_u32 {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 18;
                rgb[off + 1] = 18;
                rgb[off + 2] = 20;
            }
            for x in 204..340_u32 {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 18;
                rgb[off + 1] = 18;
                rgb[off + 2] = 20;
            }
        }
        for y in 220..320_u32 {
            for x in 420..560_u32 {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 30;
                rgb[off + 1] = 115;
                rgb[off + 2] = 230;
            }
        }

        let span1 = InvisibleTextSpan {
            text: "classifies".to_string(),
            bbox: NormalizedBBox::new(64.0 / 640.0, 96.0 / 480.0, 180.0 / 640.0, 126.0 / 480.0)?,
        };
        let span2 = InvisibleTextSpan {
            text: "P(Y|X)".to_string(),
            bbox: NormalizedBBox::new(204.0 / 640.0, 96.0 / 480.0, 340.0 / 640.0, 126.0 / 480.0)?,
        };
        let span_utf8 = InvisibleTextSpan {
            text: "α≤1".to_string(),
            bbox: NormalizedBBox::new(0.10, 0.34, 0.25, 0.40)?,
        };

        let pdf_bytes = build_searchable_mrc_pdf_from_pages(
            &[SearchableMrcPage {
                composited_rgb: &rgb,
                background_rgb: Some([255, 255, 255]),
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[span1.clone(), span2.clone(), span_utf8],
            }],
            RasterImageCompression::Flate,
            &cancel,
        )?;

        let handle = pdfium.open_bytes(pdf_bytes, &limits)?;
        let ext = extract_page_text(&pdfium, &handle, PageIndex(0), &cancel)?;
        assert!(ext.full_text.contains("classifies"));
        assert!(ext.full_text.contains("P(Y|X)"));
        assert!(ext.full_text.contains("α≤1"));

        // Verify 1:1 bounding-box parity on PDFium extracted selection spans vs visual span bounds.
        for expected in [&span1, &span2] {
            let matching: Vec<_> = ext
                .spans
                .iter()
                .filter(|s| {
                    s.text.contains(&expected.text) || expected.text.contains(s.text.trim())
                })
                .collect();
            assert!(!matching.is_empty(), "missing span for {:?}", expected.text);
            let bx0 = matching.iter().map(|s| s.bbox.x0).fold(1.0_f32, f32::min);
            let by0 = matching.iter().map(|s| s.bbox.y0).fold(1.0_f32, f32::min);
            let bx1 = matching.iter().map(|s| s.bbox.x1).fold(0.0_f32, f32::max);
            let by1 = matching.iter().map(|s| s.bbox.y1).fold(0.0_f32, f32::max);
            let cx_err = ((bx0 + bx1) * 0.5 - (expected.bbox.x0 + expected.bbox.x1) * 0.5).abs();
            let cy_err = ((by0 + by1) * 0.5 - (expected.bbox.y0 + expected.bbox.y1) * 0.5).abs();
            assert!(
                cx_err <= 0.015 && cy_err <= 0.015,
                "selection bbox drifted for {:?}: expected={:?}, extracted=({bx0:.3},{by0:.3},{bx1:.3},{by1:.3})",
                expected.text,
                expected.bbox
            );
        }

        // Verify rendered visual diff vs MRC source buffer achieves SSIM >= 0.98.
        let mut req = crate::engine::RenderRequest::at_dpi(PageIndex(0), 150);
        req.max_width_px = Some(w);
        req.max_height_px = Some(h);
        let rendered = pdfium.render_page(&handle, &req, &cancel)?;
        assert_eq!(rendered.width, w);
        assert_eq!(rendered.height, h);
        let ssim = compute_rgb_vs_rgba_ssim(&rgb, &rendered.pixels_rgba);
        assert!(
            ssim >= 0.98,
            "MRC Flate PDF raster visual diff SSIM dropped below 0.98: ssim={ssim:.4}"
        );
        Ok(())
    }

    fn compute_rgb_vs_rgba_ssim(rgb: &[u8], rgba: &[u8]) -> f64 {
        let to_luma = |r: u8, g: u8, b: u8| -> f64 {
            0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
        };
        let n = rgb.chunks_exact(3).len().min(rgba.chunks_exact(4).len()) as f64;
        let (mut mx, mut my) = (0.0_f64, 0.0_f64);
        for (a, b) in rgb.chunks_exact(3).zip(rgba.chunks_exact(4)) {
            mx += to_luma(a[0], a[1], a[2]);
            my += to_luma(b[0], b[1], b[2]);
        }
        mx /= n.max(1.0);
        my /= n.max(1.0);
        let (mut vx, mut vy, mut cxy) = (0.0_f64, 0.0_f64, 0.0_f64);
        for (a, b) in rgb.chunks_exact(3).zip(rgba.chunks_exact(4)) {
            let dx = to_luma(a[0], a[1], a[2]) - mx;
            let dy = to_luma(b[0], b[1], b[2]) - my;
            vx += dx * dx;
            vy += dy * dy;
            cxy += dx * dy;
        }
        vx /= n.max(1.0);
        vy /= n.max(1.0);
        cxy /= n.max(1.0);
        let c1 = (0.01_f64 * 255.0).powi(2);
        let c2 = (0.03_f64 * 255.0).powi(2);
        ((2.0 * mx * my + c1) * (2.0 * cxy + c2)) / ((mx * mx + my * my + c1) * (vx + vy + c2))
    }
}

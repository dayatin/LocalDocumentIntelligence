//! Searchable PDF generation via invisible (`3 Tr`) positioned text layers (`REQ-OCR-008`, `ADR-003`).
//!
//! Supports both:
//! - [`build_searchable_pdf_from_rgb_pages`]: creating a standalone multi-page PDF from raster
//!   scanned images plus aligned invisible text spans; and
//! - [`overlay_invisible_text_layer_on_pdf`]: injecting aligned invisible text layers directly over
//!   existing scanned/image-only PDF pages while keeping visual raster rendering pixel-identical.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits,
};
use lopdf::content::{Content, Operation};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use pdf_writer::{Content as PdfWriterContent, Finish, Name, Pdf, Rect, Ref};

use crate::limits_guard::validate_pdf_bytes;

/// Single positioned token to embed cleanly inside an invisible PDF text layer (`3 Tr`).
#[derive(Debug, Clone, PartialEq)]
pub struct InvisibleTextSpan {
    /// Recognized UTF-8 token text.
    pub text: String,
    /// Normalized top-left page bounding box (`0.0..=1.0`).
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

/// Input raster page descriptor used by [`build_searchable_pdf_from_rgb_pages`].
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

/// Overlays aligned invisible (`3 Tr`) selectable text layers onto an existing PDF document.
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

    // Shared standard Helvetica Type1 font (/F1) for ASCII / WinAnsi tokens.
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

        let (orig_x, orig_y, page_w_pt, page_h_pt) = page_media_box_pts(&doc, *page_id);
        let mut unicode_glyphs = UnicodeType3Registry::default();
        let stream_bytes = encode_invisible_text_ops(
            &layer.words,
            orig_x,
            orig_y,
            page_w_pt,
            page_h_pt,
            &mut unicode_glyphs,
        )?;

        let f3_id = if unicode_glyphs.is_empty() {
            None
        } else {
            Some(unicode_glyphs.insert_into_lopdf(&mut doc))
        };

        ensure_page_font_resources(&mut doc, *page_id, f1_id, f3_id)?;
        let content_id =
            doc.add_object(Object::Stream(Stream::new(Dictionary::new(), stream_bytes)));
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
pub fn build_searchable_pdf_from_rgb_pages(
    pages: &[SearchableRasterPage<'_>],
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("searchable_build_start")?;
    if pages.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_SEARCHABLE_PAGES",
            "at least one page is required to build a searchable PDF",
        ));
    }

    let mut pdf = Pdf::new();
    let mut alloc_id = 1i32;
    let mut next_ref = || -> Ref {
        let r = Ref::new(alloc_id);
        alloc_id += 1;
        r
    };

    let catalog_id = next_ref();
    let pages_id = next_ref();
    let f1_id = next_ref();

    let mut page_refs = Vec::with_capacity(pages.len());
    for page in pages {
        cancel.check("searchable_build_page")?;
        if page.width_px == 0
            || page.height_px == 0
            || !page.dpi.is_finite()
            || !(36.0..=1200.0).contains(&page.dpi)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_SEARCHABLE_PAGE_GEOM",
                "page dimensions must be >= 1px and dpi within 36..=1200",
            ));
        }
        let expected_len = (page.width_px as usize)
            .checked_mul(page.height_px as usize)
            .and_then(|px| px.checked_mul(3))
            .ok_or_else(|| {
                DocIntelError::limit_exceeded("page_rgb_bytes", u64::MAX, 200_000_000)
            })?;
        if page.rgb_bytes.len() != expected_len {
            return Err(DocIntelError::invalid_input(
                "INVALID_RGB_BUFFER_LEN",
                "page rgb_bytes length does not match width * height * 3",
            ));
        }

        let page_id = next_ref();
        let content_id = next_ref();
        let img_id = next_ref();
        page_refs.push(page_id);

        let w_pt = (page.width_px as f32) * 72.0 / page.dpi;
        let h_pt = (page.height_px as f32) * 72.0 / page.dpi;

        // Write uncompressed RGB8 Image XObject (`Im0`) covering the full page box.
        let mut xobj = pdf.image_xobject(img_id, page.rgb_bytes);
        xobj.width(i32::try_from(page.width_px).unwrap_or(i32::MAX));
        xobj.height(i32::try_from(page.height_px).unwrap_or(i32::MAX));
        xobj.color_space().device_rgb();
        xobj.bits_per_component(8);
        xobj.finish();

        // Build content stream: draw background scan image first, then overlay 3 Tr invisible text.
        let mut unicode_glyphs = UnicodeType3Registry::default();
        let text_ops =
            encode_invisible_text_ops(page.words, 0.0, 0.0, w_pt, h_pt, &mut unicode_glyphs)?;

        let f3_ref = if unicode_glyphs.is_empty() {
            None
        } else {
            Some(unicode_glyphs.write_into_pdf_writer(&mut pdf, &mut next_ref))
        };

        let mut img_draw = PdfWriterContent::new();
        img_draw.save_state();
        img_draw.transform([w_pt, 0.0, 0.0, h_pt, 0.0, 0.0]);
        img_draw.x_object(Name(b"Im0"));
        img_draw.restore_state();
        let mut combined_stream = img_draw.finish().to_vec();
        combined_stream.extend_from_slice(&text_ops);
        pdf.stream(content_id, &combined_stream);

        let mut pg = pdf.page(page_id);
        pg.parent(pages_id);
        pg.media_box(Rect::new(0.0, 0.0, w_pt, h_pt));
        pg.contents(content_id);
        let mut res = pg.resources();
        res.x_objects().pair(Name(b"Im0"), img_id);
        let mut fonts = res.fonts();
        fonts.pair(Name(b"F1"), f1_id);
        if let Some(f3) = f3_ref {
            fonts.pair(Name(b"F3"), f3);
        }
        fonts.finish();
        res.finish();
        pg.finish();
    }

    let mut f1 = pdf.type1_font(f1_id);
    f1.base_font(Name(b"Helvetica"));
    f1.finish();

    pdf.pages(pages_id)
        .kids(page_refs.iter().copied())
        .count(i32::try_from(page_refs.len()).unwrap_or(i32::MAX));
    pdf.catalog(catalog_id).pages(pages_id);

    Ok(pdf.finish())
}

fn page_media_box_pts(doc: &Document, page_id: ObjectId) -> (f32, f32, f32, f32) {
    let fallback = (0.0f32, 0.0f32, 595.0f32, 842.0f32);
    let Ok(page_dict) = doc.get_dictionary(page_id) else {
        return fallback;
    };
    let box_obj = page_dict
        .get(b"CropBox")
        .or_else(|_| page_dict.get(b"MediaBox"));
    let Ok(arr_obj) = box_obj else {
        return fallback;
    };
    let Ok(arr) = doc
        .dereference(arr_obj)
        .and_then(|(_, resolved)| resolved.as_array())
    else {
        return fallback;
    };
    if arr.len() != 4 {
        return fallback;
    }
    let val = |o: &Object| -> Option<f32> {
        match o {
            Object::Real(v) => Some(*v as f32),
            Object::Integer(v) => Some(*v as f32),
            _ => None,
        }
    };
    if let (Some(x0), Some(y0), Some(x1), Some(y1)) =
        (val(&arr[0]), val(&arr[1]), val(&arr[2]), val(&arr[3]))
    {
        let w = (x1 - x0).abs().max(1.0);
        let h = (y1 - y0).abs().max(1.0);
        (x0.min(x1), y0.min(y1), w, h)
    } else {
        fallback
    }
}

fn ensure_page_font_resources(
    doc: &mut Document,
    page_id: ObjectId,
    f1_id: ObjectId,
    f3_id: Option<ObjectId>,
) -> DocIntelResult<()> {
    let existing_res_id = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Resources").ok())
        .and_then(|o| o.as_reference().ok());

    if let Some(res_id) = existing_res_id {
        let font_ref = doc
            .get_dictionary(res_id)
            .ok()
            .and_then(|d| d.get(b"Font").ok())
            .and_then(|o| o.as_reference().ok());

        if let Some(fid) = font_ref {
            if let Ok(Object::Dictionary(ref mut fdict)) = doc.get_object_mut(fid) {
                fdict.set("F1", Object::Reference(f1_id));
                if let Some(f3) = f3_id {
                    fdict.set("F3", Object::Reference(f3));
                }
            }
        } else if let Ok(Object::Dictionary(ref mut res_dict)) = doc.get_object_mut(res_id) {
            let mut fdict = res_dict
                .get(b"Font")
                .ok()
                .and_then(|o| o.as_dict().ok())
                .cloned()
                .unwrap_or_default();
            fdict.set("F1", Object::Reference(f1_id));
            if let Some(f3) = f3_id {
                fdict.set("F3", Object::Reference(f3));
            }
            res_dict.set("Font", Object::Dictionary(fdict));
        }
        return Ok(());
    }

    let mut inline_res = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Resources").ok())
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let mut fdict = inline_res
        .get(b"Font")
        .ok()
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    fdict.set("F1", Object::Reference(f1_id));
    if let Some(f3) = f3_id {
        fdict.set("F3", Object::Reference(f3));
    }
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
    orig_x: f32,
    orig_y: f32,
    page_w_pt: f32,
    page_h_pt: f32,
    unicode_registry: &mut UnicodeType3Registry,
) -> DocIntelResult<Vec<u8>> {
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
        let left_pt = orig_x + span.bbox.x0 * page_w_pt;
        let right_pt = orig_x + span.bbox.x1 * page_w_pt;
        let bottom_pt = orig_y + (1.0 - span.bbox.y1) * page_h_pt;
        let top_pt = orig_y + (1.0 - span.bbox.y0) * page_h_pt;
        let target_w_pt = (right_pt - left_pt).max(1.0);
        let box_h_pt = (top_pt - bottom_pt).max(2.0);
        let font_pt = (box_h_pt * 0.92).max(2.0);
        let baseline_y = bottom_pt + box_h_pt * 0.16;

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

            ops.push(Operation::new(
                "Tf",
                vec![
                    Object::Name(b"F1".to_vec()),
                    Object::Real(f64::from(font_pt)),
                ],
            ));
            ops.push(Operation::new("Tz", vec![Object::Real(f64::from(tz))]));
            ops.push(Operation::new(
                "Tm",
                vec![
                    Object::Real(1.0),
                    Object::Real(0.0),
                    Object::Real(0.0),
                    Object::Real(1.0),
                    Object::Real(f64::from(left_pt)),
                    Object::Real(f64::from(baseline_y)),
                ],
            ));
            ops.push(Operation::new(
                "Tj",
                vec![Object::String(bytes, lopdf::StringFormat::Literal)],
            ));
        } else if let Some(codes) = unicode_registry.encode_string(trimmed) {
            let base_w_pt = ((codes.len() as f32) * font_pt).max(0.2);
            let tz = ((target_w_pt / base_w_pt) * 100.0).clamp(15.0, 500.0);

            ops.push(Operation::new(
                "Tf",
                vec![
                    Object::Name(b"F3".to_vec()),
                    Object::Real(f64::from(font_pt)),
                ],
            ));
            ops.push(Operation::new("Tz", vec![Object::Real(f64::from(tz))]));
            ops.push(Operation::new(
                "Tm",
                vec![
                    Object::Real(1.0),
                    Object::Real(0.0),
                    Object::Real(0.0),
                    Object::Real(1.0),
                    Object::Real(f64::from(left_pt)),
                    Object::Real(f64::from(baseline_y)),
                ],
            ));
            ops.push(Operation::new(
                "Tj",
                vec![Object::String(codes, lopdf::StringFormat::Hexadecimal)],
            ));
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

const fn unicode_to_winansi_byte(ch: char) -> Option<u8> {
    let cp = ch as u32;
    if (0x20 <= cp && cp <= 0x7E) || (0xA0 <= cp && cp <= 0xFF) {
        Some(cp as u8)
    } else {
        None
    }
}

const fn approx_helvetica_width(ch: char) -> f32 {
    match ch {
        'i' | 'l' | 'I' | '|' | '.' | ',' | ':' | ';' | '\'' | '!' => 0.28,
        'f' | 'j' | 'r' | 't' | '(' | ')' | '[' | ']' => 0.34,
        ' ' => 0.28,
        'm' | 'w' | 'M' | 'W' => 0.80,
        'A'..='Z' => 0.66,
        _ => 0.54,
    }
}

/// Dynamic invisible Type3 font registry with a `/ToUnicode` CMap so non-Latin Unicode spans
/// (CJK, Arabic, Devanagari, Greek math) extract faithfully via PDFium without external `.ttf`s.
#[derive(Default)]
struct UnicodeType3Registry {
    char_to_code: HashMap<char, u8>,
    code_to_char: Vec<(u8, char)>,
}

impl UnicodeType3Registry {
    fn is_empty(&self) -> bool {
        self.code_to_char.is_empty()
    }

    fn encode_string(&mut self, s: &str) -> Option<Vec<u8>> {
        let mut codes = Vec::with_capacity(s.chars().count());
        for ch in s.chars() {
            if let Some(&code) = self.char_to_code.get(&ch) {
                codes.push(code);
                continue;
            }
            if self.code_to_char.len() >= 254 {
                // Keep page single-byte code space cleanly bounded cleanly at 1..=254.
                continue;
            }
            let next_code = (self.code_to_char.len() + 1) as u8;
            self.char_to_code.insert(ch, next_code);
            self.code_to_char.push((next_code, ch));
            codes.push(next_code);
        }
        if codes.is_empty() {
            None
        } else {
            Some(codes)
        }
    }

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

    fn insert_into_lopdf(&self, doc: &mut Document) -> ObjectId {
        let empty_proc_id = doc.add_object(Object::Stream(Stream::new(
            Dictionary::new(),
            b"1000 0 d0\n".to_vec(),
        )));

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

        let tounicode_id = doc.add_object(Object::Stream(Stream::new(
            Dictionary::new(),
            self.build_tounicode_cmap(),
        )));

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

    fn write_into_pdf_writer(&self, pdf: &mut Pdf, next_ref: &mut impl FnMut() -> Ref) -> Ref {
        let font_id = next_ref();
        let proc_id = next_ref();
        let tounicode_id = next_ref();

        pdf.stream(proc_id, b"1000 0 d0\n");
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

        // Build clean scanned 240x160 RGB image containing dark patch at word coords.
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

        // First render image-only baseline PDF (`words = []`) vs searchable PDF (`words = [...]`).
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

        // Verify PDFium extracted text coordinates overlap original bounding boxes (`x`, `y`).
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

        // Verify 3 Tr text layer is 100% visually invisible (zero pixel drift vs image-only PDF!).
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
}

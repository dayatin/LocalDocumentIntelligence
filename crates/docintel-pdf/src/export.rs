//! Offline document export and format conversion (`REQ-PDF-007`).
//!
//! Supported formats:
//! - [`PdfExportFormat::PdfArchival`]: PDF/A-friendly sanitized PDF with XMP packet & subsetting
//! - [`PdfExportFormat::Png`]: Lossless RGBA8 PNG per page
//! - [`PdfExportFormat::Jpeg`]: Configurable-quality RGB JPEG per page
//! - [`PdfExportFormat::Tiff`]: Lossless RGB8 TIFF per page
//! - [`PdfExportFormat::Text`]: Plain UTF-8 reading-order text
//! - [`PdfExportFormat::Markdown`]: Structured Markdown with metadata & annotations
//! - [`PdfExportFormat::Json`]: Versioned structured JSON (`docintel.pdf_export.v1`)

use std::fmt::Write as _;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use docintel_types::{
    CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, ResourceLimits,
};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::tiff::TiffEncoder;
use image::{ColorType, ImageEncoder};
use lopdf::{Dictionary, Document, Object, Stream};
use serde::{Deserialize, Serialize};

use crate::annotations::{read_pdf_annotations, PdfAnnotationKind, PdfAnnotationRecord};
use crate::engine::{PdfEngine, PdfHandle, PdfMetadata, PdfiumEngine, RenderRequest};
use crate::extract::{extract_page_text_from_doc, ExtractedPageText, PdfRectPt};
use crate::limits_guard::{
    persist_bytes_atomic, persist_validated_pdf_atomic, read_pdf_file_bounded, validate_pdf_bytes,
};
use crate::metadata::{encode_pdf_text_string, read_metadata_from_bytes};
use crate::page_ops::extract_pages_from_bytes;

/// Schema version identifier embedded in structured JSON exports.
pub const PDF_JSON_EXPORT_SCHEMA_VERSION: &str = "docintel.pdf_export.v1";

/// Target export format supported by the local PDF engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PdfExportFormat {
    /// Portable PDF/A-friendly PDF (normalized `/Info`, archival XMP, scripts stripped).
    PdfArchival,
    /// Lossless RGBA PNG image per exported page.
    Png,
    /// RGB JPEG image per exported page.
    Jpeg,
    /// Uncompressed/LZW RGB TIFF image per exported page.
    Tiff,
    /// Plain UTF-8 text in PDF reading sequence.
    Text,
    /// Structured Markdown document with metadata, page sections, and annotations.
    Markdown,
    /// Structured JSON export (`docintel.pdf_export.v1`) with geometry and annotations.
    Json,
}

impl PdfExportFormat {
    /// Canonical lowercase file extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::PdfArchival => "pdf",
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Tiff => "tiff",
            Self::Text => "txt",
            Self::Markdown => "md",
            Self::Json => "json",
        }
    }

    /// Returns `true` when export emits one raster image file per page.
    pub const fn is_raster_per_page(self) -> bool {
        matches!(self, Self::Png | Self::Jpeg | Self::Tiff)
    }
}

/// Configuration for exporting a PDF into archival PDF, raster images, or structured text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfExportOptions {
    /// Target export format.
    pub format: PdfExportFormat,
    /// Optional explicit ordered list of zero-based pages (`None` exports all pages).
    pub page_indices: Option<Vec<u32>>,
    /// Render DPI for raster image exports (`72..=600`).
    pub dpi: u16,
    /// JPEG encoder quality (`1..=100`). Ignored for non-JPEG formats.
    pub jpeg_quality: u8,
    /// Whether archival PDF export embeds a PDF/A-2b XMP packet and removes JS actions.
    pub include_archival_xmp: bool,
    /// Whether Markdown/JSON exports include persisted `/Annots` records.
    pub include_annotations: bool,
}

impl PdfExportOptions {
    /// Constructs default high-fidelity options for `format`.
    pub fn for_format(format: PdfExportFormat) -> Self {
        Self {
            format,
            page_indices: None,
            dpi: 150,
            jpeg_quality: 90,
            include_archival_xmp: true,
            include_annotations: true,
        }
    }
}

/// Summary of an individual file written to local disk during export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportedArtifact {
    /// Absolute or caller-supplied output path of the written artifact.
    pub path: PathBuf,
    /// Export format of this artifact.
    pub format: PdfExportFormat,
    /// Zero-based page index for per-page image exports (`None` for single-file exports).
    pub page_index: Option<u32>,
    /// File size in bytes.
    pub byte_len: u64,
    /// Image pixel width for raster exports.
    pub width_px: Option<u32>,
    /// Image pixel height for raster exports.
    pub height_px: Option<u32>,
}

/// Metadata block inside [`PdfJsonExportDocument`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfJsonMetadata {
    /// Optional title.
    pub title: Option<String>,
    /// Optional author.
    pub author: Option<String>,
    /// Optional subject.
    pub subject: Option<String>,
    /// Optional keywords.
    pub keywords: Option<String>,
    /// Optional creator.
    pub creator: Option<String>,
    /// Optional producer.
    pub producer: Option<String>,
    /// Optional creation date.
    pub creation_date: Option<String>,
    /// Optional modification date.
    pub modification_date: Option<String>,
}

impl From<&PdfMetadata> for PdfJsonMetadata {
    fn from(m: &PdfMetadata) -> Self {
        Self {
            title: m.title.clone(),
            author: m.author.clone(),
            subject: m.subject.clone(),
            keywords: m.keywords.clone(),
            creator: m.creator.clone(),
            producer: m.producer.clone(),
            creation_date: m.creation_date.clone(),
            modification_date: m.modification_date.clone(),
        }
    }
}

/// Positioned text run inside [`PdfJsonPage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfJsonTextSpan {
    /// UTF-8 span text.
    pub text: String,
    /// Normalized top-left bbox (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Font size in PDF points, if known.
    pub font_size_pt: Option<f32>,
    /// Font family name, if known.
    pub font_name: Option<String>,
    /// Bold flag.
    pub is_bold: bool,
    /// Italic flag.
    pub is_italic: bool,
}

/// Serialized annotation inside [`PdfJsonPage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfJsonAnnotation {
    /// Stable `/NM` identifier.
    pub id: String,
    /// Annotation kind slug (`highlight`, `note`, `ink`, `square`).
    pub kind: String,
    /// Normalized top-left bbox (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// PDF-point bounds `[left, bottom, right, top]`.
    pub bounds_pt: [f32; 4],
    /// RGBA8 channels `[r, g, b, a]`.
    pub color_rgba: [u8; 4],
    /// Optional comment text.
    pub contents: Option<String>,
}

/// Single exported page record inside [`PdfJsonExportDocument`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfJsonPage {
    /// Zero-based page index.
    pub page_index: u32,
    /// Page width in PDF points.
    pub width_pt: f32,
    /// Page height in PDF points.
    pub height_pt: f32,
    /// Full reading-order text stream on the page.
    pub full_text: String,
    /// Positioned text spans with font metadata.
    pub spans: Vec<PdfJsonTextSpan>,
    /// Annotations anchored on this page.
    pub annotations: Vec<PdfJsonAnnotation>,
}

/// Complete schema-versioned structured JSON document export (`docintel.pdf_export.v1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfJsonExportDocument {
    /// Schema identifier (`docintel.pdf_export.v1`).
    pub schema_version: String,
    /// Total pages in the source PDF.
    pub page_count: u32,
    /// Ordered zero-based page indices included in this export.
    pub exported_page_indices: Vec<u32>,
    /// Document metadata properties.
    pub metadata: PdfJsonMetadata,
    /// Exported page payloads.
    pub pages: Vec<PdfJsonPage>,
}

/// Validates and sanitizes an output file stem against traversal or path separators.
pub fn sanitize_export_stem(stem: &str) -> DocIntelResult<String> {
    let trimmed = stem.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.chars().any(char::is_control)
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_EXPORT_STEM",
            "export file stem must be a safe single path component",
        ));
    }
    Ok(trimmed.to_string())
}

/// Exports `src_pdf` cleanly into the configured local target path/directory without network access.
///
/// - For single-file formats (`PdfArchival`, `Text`, `Markdown`, `Json`), `dst_path_or_dir` is the
///   exact target file path (written atomically).
/// - For per-page raster formats (`Png`, `Jpeg`, `Tiff`), if exactly one page is exported and
///   `dst_path_or_dir` ends with an image extension, writes to that exact file; otherwise creates
///   `dst_path_or_dir` as a directory and writes `{file_stem}_p{page:03}.{ext}` files atomically.
pub fn export_pdf_to_path(
    engine: &PdfiumEngine,
    src_pdf: &Path,
    dst_path_or_dir: &Path,
    file_stem: &str,
    options: &PdfExportOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ExportedArtifact>> {
    cancel.check("pdf_export_start")?;
    validate_export_options(options)?;
    let safe_stem = sanitize_export_stem(file_stem)?;

    let src_bytes = Arc::new(read_pdf_file_bounded(src_pdf, limits)?);
    let cancel_pages = cancel.clone();

    match options.format {
        PdfExportFormat::PdfArchival => {
            let total_pages = validate_pdf_bytes(&src_bytes, limits)?;
            let target_pages = resolve_target_pages(total_pages, options.page_indices.as_deref())?;
            cancel.check("pdf_export_archival")?;
            let archival_bytes = build_archival_pdf_bytes_prevalidated(
                &src_bytes,
                total_pages,
                &target_pages,
                options.include_archival_xmp,
                limits,
            )?;
            let _ = persist_validated_pdf_atomic(&archival_bytes, dst_path_or_dir, limits)?;
            Ok(vec![ExportedArtifact {
                path: dst_path_or_dir.to_path_buf(),
                format: PdfExportFormat::PdfArchival,
                page_index: None,
                byte_len: archival_bytes.len() as u64,
                width_px: None,
                height_px: None,
            }])
        }
        PdfExportFormat::Text => {
            let handle = engine.open_shared_bytes(Arc::clone(&src_bytes), limits)?;
            let total_pages = engine.page_count(&handle)?;
            let target_pages = resolve_target_pages(total_pages, options.page_indices.as_deref())?;
            let txt = build_plain_text_export(engine, &handle, &target_pages, &cancel_pages)?;
            let bytes = txt.into_bytes();
            persist_bytes_atomic(&bytes, dst_path_or_dir)?;
            Ok(vec![ExportedArtifact {
                path: dst_path_or_dir.to_path_buf(),
                format: PdfExportFormat::Text,
                page_index: None,
                byte_len: bytes.len() as u64,
                width_px: None,
                height_px: None,
            }])
        }
        PdfExportFormat::Markdown => {
            let handle = engine.open_shared_bytes(Arc::clone(&src_bytes), limits)?;
            let total_pages = engine.page_count(&handle)?;
            let target_pages = resolve_target_pages(total_pages, options.page_indices.as_deref())?;
            let md = build_markdown_export(
                engine,
                &handle,
                &src_bytes,
                &target_pages,
                options.include_annotations,
                limits,
                &cancel_pages,
            )?;
            let bytes = md.into_bytes();
            persist_bytes_atomic(&bytes, dst_path_or_dir)?;
            Ok(vec![ExportedArtifact {
                path: dst_path_or_dir.to_path_buf(),
                format: PdfExportFormat::Markdown,
                page_index: None,
                byte_len: bytes.len() as u64,
                width_px: None,
                height_px: None,
            }])
        }
        PdfExportFormat::Json => {
            let handle = engine.open_shared_bytes(Arc::clone(&src_bytes), limits)?;
            let total_pages = engine.page_count(&handle)?;
            let target_pages = resolve_target_pages(total_pages, options.page_indices.as_deref())?;
            let doc_json = build_json_export(
                engine,
                &handle,
                &src_bytes,
                total_pages,
                &target_pages,
                options.include_annotations,
                limits,
                &cancel_pages,
            )?;
            let bytes = serde_json::to_vec_pretty(&doc_json).map_err(|err| {
                DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "JSON_SERIALIZE_ERR".to_string(),
                    detail: err.to_string(),
                }
            })?;
            persist_bytes_atomic(&bytes, dst_path_or_dir)?;
            Ok(vec![ExportedArtifact {
                path: dst_path_or_dir.to_path_buf(),
                format: PdfExportFormat::Json,
                page_index: None,
                byte_len: bytes.len() as u64,
                width_px: None,
                height_px: None,
            }])
        }
        PdfExportFormat::Png | PdfExportFormat::Jpeg | PdfExportFormat::Tiff => {
            let handle = engine.open_shared_bytes(Arc::clone(&src_bytes), limits)?;
            let total_pages = engine.page_count(&handle)?;
            let target_pages = resolve_target_pages(total_pages, options.page_indices.as_deref())?;
            export_raster_pages(
                engine,
                &handle,
                dst_path_or_dir,
                &safe_stem,
                &target_pages,
                options,
                &cancel_pages,
            )
        }
    }
}

fn validate_export_options(options: &PdfExportOptions) -> DocIntelResult<()> {
    if options.format.is_raster_per_page() && (options.dpi < 72 || options.dpi > 600) {
        return Err(DocIntelError::invalid_input(
            "INVALID_EXPORT_DPI",
            "raster export DPI must be within 72..=600",
        ));
    }
    if options.format == PdfExportFormat::Jpeg
        && (options.jpeg_quality == 0 || options.jpeg_quality > 100)
    {
        return Err(DocIntelError::invalid_input(
            "INVALID_JPEG_QUALITY",
            "JPEG export quality must be within 1..=100",
        ));
    }
    Ok(())
}

fn resolve_target_pages(total_pages: u32, requested: Option<&[u32]>) -> DocIntelResult<Vec<u32>> {
    match requested {
        None => Ok(0..total_pages).map(|r| r.collect()),
        Some(list) => {
            if list.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_EXPORT_PAGES",
                    "explicit export page list must not be empty",
                ));
            }
            for &idx in list {
                if idx >= total_pages {
                    return Err(DocIntelError::invalid_input(
                        "PAGE_OUT_OF_RANGE",
                        "requested export page index exceeds document page count",
                    ));
                }
            }
            Ok(list.to_vec())
        }
    }
}

/// Builds a normalized, PDF/A-friendly PDF in memory (selected pages, scrubbed JS/actions, archival XMP).
pub fn build_archival_pdf_bytes(
    src_bytes: &[u8],
    target_pages: &[u32],
    include_archival_xmp: bool,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let total_pages = validate_pdf_bytes(src_bytes, limits)?;
    build_archival_pdf_bytes_prevalidated(
        src_bytes,
        total_pages,
        target_pages,
        include_archival_xmp,
        limits,
    )
}

fn build_archival_pdf_bytes_prevalidated(
    src_bytes: &[u8],
    total_pages: u32,
    target_pages: &[u32],
    include_archival_xmp: bool,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let full_range = target_pages.len() == total_pages as usize
        && target_pages.iter().enumerate().all(|(i, &p)| p == i as u32);
    let working_bytes = if full_range {
        src_bytes.to_vec()
    } else {
        let zero_based: Vec<PageIndex> = target_pages.iter().copied().map(PageIndex).collect();
        extract_pages_from_bytes(src_bytes, &zero_based, limits)?
    };

    let mut doc = Document::load_mem(&working_bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for archival normalization",
        )
    })?;

    let title = read_metadata_from_bytes(&working_bytes, limits)?
        .title
        .unwrap_or_else(|| "DocIntel Archived Document".to_string());

    // Ensure normalized /Info properties exist without leaking unrequested paths.
    let info_id = if let Ok(Object::Reference(id)) = doc.trailer.get(b"Info") {
        *id
    } else {
        let id = doc.add_object(Object::Dictionary(Dictionary::new()));
        doc.trailer.set("Info", Object::Reference(id));
        id
    };
    if let Ok(info_dict) = doc.get_dictionary_mut(info_id) {
        if !info_dict.has(b"Title") {
            info_dict.set("Title", encode_pdf_text_string(&title));
        }
        info_dict.set(
            "Producer",
            encode_pdf_text_string("DocIntel Offline PDF/A Export"),
        );
    }

    // Strip potentially active script/open actions across Catalog, Pages, Annotations, and Actions.
    let obj_ids: Vec<lopdf::ObjectId> = doc.objects.keys().copied().collect();
    for oid in obj_ids {
        let mut drop_action = false;
        if let Some(obj) = doc.objects.get_mut(&oid) {
            match obj {
                Object::Dictionary(dict) => {
                    let _ = dict.remove(b"OpenAction");
                    let _ = dict.remove(b"AA");
                    let _ = dict.remove(b"JS");
                    let _ = dict.remove(b"JavaScript");
                    if let Ok(Object::Name(s_name)) = dict.get(b"S") {
                        if matches!(s_name.as_slice(), b"JavaScript" | b"Launch") {
                            drop_action = true;
                        }
                    }
                }
                Object::Stream(stream) => {
                    let _ = stream.dict.remove(b"OpenAction");
                    let _ = stream.dict.remove(b"AA");
                    let _ = stream.dict.remove(b"JS");
                    let _ = stream.dict.remove(b"JavaScript");
                }
                _ => {}
            }
        }
        if drop_action {
            let _ = doc.objects.remove(&oid);
        }
    }

    if let Ok(Object::Reference(catalog_id)) = doc.trailer.get(b"Root").cloned() {
        let mut xmp_id = None;
        if include_archival_xmp {
            let xmp_xml = build_pdfa_xmp_packet(&title);
            let mut xmp_dict = Dictionary::new();
            xmp_dict.set("Type", Object::Name(b"Metadata".to_vec()));
            xmp_dict.set("Subtype", Object::Name(b"XML".to_vec()));
            let stream = Stream::new(xmp_dict, xmp_xml.into_bytes());
            xmp_id = Some(doc.add_object(Object::Stream(stream)));
        }

        if let Ok(catalog) = doc.get_dictionary_mut(catalog_id) {
            let _ = catalog.remove(b"OpenAction");
            let _ = catalog.remove(b"AA");
            if let Some(meta_id) = xmp_id {
                catalog.set("Metadata", Object::Reference(meta_id));
            }
        }
    }
    let _ = doc.prune_objects();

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

fn build_pdfa_xmp_packet(title: &str) -> String {
    let escaped_title = title
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        concat!(
            "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n",
            "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
            " <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
            "  <rdf:Description rdf:about=\"\"\n",
            "    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n",
            "    xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\"\n",
            "    xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"\n",
            "    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n",
            "   <pdfaid:part>2</pdfaid:part>\n",
            "   <pdfaid:conformance>B</pdfaid:conformance>\n",
            "   <pdf:Producer>DocIntel Offline PDF/A Export</pdf:Producer>\n",
            "   <xmp:CreatorTool>DocIntel Offline Engine</xmp:CreatorTool>\n",
            "   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{title}</rdf:li></rdf:Alt></dc:title>\n",
            "  </rdf:Description>\n",
            " </rdf:RDF>\n",
            "</x:xmpmeta>\n",
            "<?xpacket end=\"w\"?>\n"
        ),
        title = escaped_title
    )
}

fn extract_target_pages_text(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    target_pages: &[u32],
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ExtractedPageText>> {
    let pages_owned = target_pages.to_vec();
    let cancel_owned = cancel.clone();
    engine.with_pdfium_document(handle, "PDFIUM_EXPORT_TEXT_PANIC", move |doc| {
        let mut out = Vec::with_capacity(pages_owned.len());
        for page_idx_u32 in pages_owned {
            cancel_owned.check("pdf_export_text")?;
            let page_idx = i32::try_from(page_idx_u32).map_err(|_| {
                DocIntelError::invalid_input(
                    "PAGE_INDEX_OVERFLOW",
                    "page index exceeds PDFium i32 range",
                )
            })?;
            out.push(extract_page_text_from_doc(
                doc,
                page_idx,
                PageIndex(page_idx_u32),
                &cancel_owned,
            )?);
        }
        Ok(out)
    })
}

fn build_plain_text_export(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    target_pages: &[u32],
    cancel: &CancelToken,
) -> DocIntelResult<String> {
    let extracted_pages = extract_target_pages_text(engine, handle, target_pages, cancel)?;
    let mut out = String::new();
    for (idx, extracted) in extracted_pages.into_iter().enumerate() {
        cancel.check("pdf_export_text")?;
        if target_pages.len() > 1 {
            if idx > 0 {
                out.push('\n');
            }
            let _ = writeln!(out, "--- Page {} ---", extracted.page_index.0 + 1);
        }
        out.push_str(extracted.full_text.trim_end());
        out.push('\n');
    }
    Ok(out)
}

fn build_markdown_export(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    src_bytes: &[u8],
    target_pages: &[u32],
    include_annotations: bool,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<String> {
    let meta = read_metadata_from_bytes(src_bytes, limits)?;
    let annotations = if include_annotations {
        read_pdf_annotations(src_bytes, None, limits)?
    } else {
        Vec::new()
    };

    let mut md = String::new();
    let title = meta
        .title
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled Document");
    let _ = writeln!(md, "# {title}\n");
    if let Some(author) = meta.author.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(md, "- **Author:** {author}");
    }
    if let Some(subject) = meta.subject.as_deref().filter(|s| !s.is_empty()) {
        let _ = writeln!(md, "- **Subject:** {subject}");
    }
    let _ = writeln!(md, "- **Pages Exported:** {}\n", target_pages.len());

    let extracted_pages = extract_target_pages_text(engine, handle, target_pages, cancel)?;
    for extracted in extracted_pages {
        cancel.check("pdf_export_markdown")?;
        let page_idx = extracted.page_index.0;
        let _ = writeln!(md, "## Page {}\n", page_idx + 1);
        let text_body = extracted.full_text.trim();
        if text_body.is_empty() {
            md.push_str("_No embedded text on this page._\n\n");
        } else {
            md.push_str(text_body);
            md.push_str("\n\n");
        }

        let page_annots: Vec<&PdfAnnotationRecord> = annotations
            .iter()
            .filter(|a| a.page_index.0 == page_idx)
            .collect();
        if !page_annots.is_empty() {
            md.push_str("### Annotations\n\n");
            for annot in page_annots {
                let kind_label = match annot.kind {
                    PdfAnnotationKind::Highlight => "Highlight",
                    PdfAnnotationKind::Note => "Note",
                    PdfAnnotationKind::Ink => "Ink",
                    PdfAnnotationKind::SquareBox => "Box",
                };
                match annot.contents.as_deref().filter(|s| !s.is_empty()) {
                    Some(comment) => {
                        let _ = writeln!(md, "- **{kind_label}** (`{}`): {comment}", annot.id);
                    }
                    None => {
                        let _ = writeln!(md, "- **{kind_label}** (`{}`)", annot.id);
                    }
                }
            }
            md.push('\n');
        }
    }

    Ok(md)
}

#[allow(clippy::too_many_arguments)]
fn build_json_export(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    src_bytes: &[u8],
    total_pages: u32,
    target_pages: &[u32],
    include_annotations: bool,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<PdfJsonExportDocument> {
    let meta = read_metadata_from_bytes(src_bytes, limits)?;
    let annotations = if include_annotations {
        read_pdf_annotations(src_bytes, None, limits)?
    } else {
        Vec::new()
    };
    let page_sizes = handle.page_sizes_pt();
    let extracted_pages = extract_target_pages_text(engine, handle, target_pages, cancel)?;

    let mut pages = Vec::with_capacity(extracted_pages.len());
    for extracted in extracted_pages {
        cancel.check("pdf_export_json")?;
        let page_idx = extracted.page_index.0;
        let (width_pt, height_pt) = page_sizes
            .get(page_idx as usize)
            .map_or((595.0, 842.0), |sz| (sz.width_pt, sz.height_pt));
        let spans = extracted
            .spans
            .into_iter()
            .map(|sp| PdfJsonTextSpan {
                text: sp.text,
                bbox: sp.bbox,
                font_size_pt: sp.font_size_pt,
                font_name: sp.font_name,
                is_bold: sp.is_bold,
                is_italic: sp.is_italic,
            })
            .collect();
        let page_annots = annotations
            .iter()
            .filter(|a| a.page_index.0 == page_idx)
            .map(|a| {
                let PdfRectPt {
                    left,
                    bottom,
                    right,
                    top,
                } = a.bounds_pt;
                PdfJsonAnnotation {
                    id: a.id.clone(),
                    kind: match a.kind {
                        PdfAnnotationKind::Highlight => "highlight",
                        PdfAnnotationKind::Note => "note",
                        PdfAnnotationKind::Ink => "ink",
                        PdfAnnotationKind::SquareBox => "square",
                    }
                    .to_string(),
                    bbox: a.bbox,
                    bounds_pt: [left, bottom, right, top],
                    color_rgba: [a.color.r, a.color.g, a.color.b, a.color.a],
                    contents: a.contents.clone(),
                }
            })
            .collect();

        pages.push(PdfJsonPage {
            page_index: page_idx,
            width_pt,
            height_pt,
            full_text: extracted.full_text,
            spans,
            annotations: page_annots,
        });
    }

    Ok(PdfJsonExportDocument {
        schema_version: PDF_JSON_EXPORT_SCHEMA_VERSION.to_string(),
        page_count: total_pages,
        exported_page_indices: target_pages.to_vec(),
        metadata: PdfJsonMetadata::from(&meta),
        pages,
    })
}

#[allow(clippy::too_many_arguments)]
fn export_raster_pages(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    dst_path_or_dir: &Path,
    safe_stem: &str,
    target_pages: &[u32],
    options: &PdfExportOptions,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ExportedArtifact>> {
    let direct_single_file = target_pages.len() == 1
        && dst_path_or_dir
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "tif" | "tiff"
                )
            });

    if !direct_single_file {
        std::fs::create_dir_all(dst_path_or_dir).map_err(|err| DocIntelError::IoFailure {
            code: format!("EXPORT_MKDIR_{:?}", err.kind()),
        })?;
    }

    let mut artifacts = Vec::with_capacity(target_pages.len());

    for &page_idx in target_pages {
        cancel.check("pdf_export_raster")?;
        let rendered = engine.render_page(
            handle,
            &RenderRequest::at_dpi(PageIndex(page_idx), options.dpi),
            cancel,
        )?;
        let encoded = encode_rgba_buffer(
            &rendered.pixels_rgba,
            rendered.width,
            rendered.height,
            options.format,
            options.jpeg_quality,
        )?;

        let out_path = if direct_single_file {
            dst_path_or_dir.to_path_buf()
        } else {
            let file_name = format!(
                "{safe_stem}_p{:03}.{}",
                page_idx + 1,
                options.format.extension()
            );
            dst_path_or_dir.join(file_name)
        };

        persist_bytes_atomic(&encoded, &out_path)?;
        artifacts.push(ExportedArtifact {
            path: out_path,
            format: options.format,
            page_index: Some(page_idx),
            byte_len: encoded.len() as u64,
            width_px: Some(rendered.width),
            height_px: Some(rendered.height),
        });
    }

    Ok(artifacts)
}

fn encode_rgba_buffer(
    rgba: &[u8],
    width: u32,
    height: u32,
    format: PdfExportFormat,
    jpeg_quality: u8,
) -> DocIntelResult<Vec<u8>> {
    let mut buf = Cursor::new(Vec::new());
    match format {
        PdfExportFormat::Png => {
            PngEncoder::new(&mut buf)
                .write_image(rgba, width, height, ColorType::Rgba8.into())
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PNG_ENCODE_ERR".to_string(),
                    detail: err.to_string(),
                })?;
        }
        PdfExportFormat::Jpeg => {
            let rgb = rgba_to_rgb(rgba);
            JpegEncoder::new_with_quality(&mut buf, jpeg_quality)
                .write_image(&rgb, width, height, ColorType::Rgb8.into())
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "JPEG_ENCODE_ERR".to_string(),
                    detail: err.to_string(),
                })?;
        }
        PdfExportFormat::Tiff => {
            let rgb = rgba_to_rgb(rgba);
            TiffEncoder::new(&mut buf)
                .write_image(&rgb, width, height, ColorType::Rgb8.into())
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "TIFF_ENCODE_ERR".to_string(),
                    detail: err.to_string(),
                })?;
        }
        _ => {
            return Err(DocIntelError::invalid_input(
                "NOT_A_RASTER_FORMAT",
                "format does not produce raster bitmap output",
            ));
        }
    }
    Ok(buf.into_inner())
}

fn rgba_to_rgb(rgba: &[u8]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    rgb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{write_pdf_annotations_atomic, NewPdfAnnotation, PdfAnnotationColor};
    use crate::corpus::build_text_and_image_pdf;
    use image::ImageFormat;

    #[test]
    fn exports_all_pdf_raster_and_text_formats_with_decoder_and_schema_validation(
    ) -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        let seed_bytes = build_text_and_image_pdf();
        let tmp = tempfile::Builder::new()
            .prefix("docintel_export_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;
        let src_pdf = tmp.path().join("source.pdf");
        std::fs::write(&src_pdf, &seed_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;

        // Persist an annotation so Markdown & JSON export verify annotation propagation cleanly.
        let _ = write_pdf_annotations_atomic(
            &src_pdf,
            &src_pdf,
            &[NewPdfAnnotation {
                page_index: PageIndex(0),
                kind: PdfAnnotationKind::Highlight,
                bbox: NormalizedBBox::new(0.1, 0.15, 0.55, 0.22)?,
                color: PdfAnnotationColor::yellow(),
                contents: Some("Audited Clause A".to_string()),
                ink_strokes: Vec::new(),
                stroke_width_pt: 2.0,
            }],
            &limits,
        )?;

        // 1. PDF/A-friendly archival PDF
        let archival_path = tmp.path().join("archival.pdf");
        let archival = export_pdf_to_path(
            &engine,
            &src_pdf,
            &archival_path,
            "report",
            &PdfExportOptions::for_format(PdfExportFormat::PdfArchival),
            &limits,
            &cancel,
        )?;
        assert_eq!(archival.len(), 1);
        assert!(archival[0].byte_len > 200);
        let archival_bytes = read_pdf_file_bounded(&archival_path, &limits)?;
        let archival_doc = Document::load_mem(&archival_bytes).map_err(|_| {
            DocIntelError::invalid_input("ARCHIVAL_PARSE", "failed to parse archival PDF")
        })?;
        let catalog_id = archival_doc
            .trailer
            .get(b"Root")
            .and_then(Object::as_reference)
            .map_err(|_| DocIntelError::invalid_input("NO_ROOT", "missing Root catalog"))?;
        let catalog = archival_doc.get_dictionary(catalog_id).map_err(|_| {
            DocIntelError::invalid_input("NO_CATALOG", "missing catalog dictionary")
        })?;
        let xmp_ref = catalog
            .get(b"Metadata")
            .and_then(Object::as_reference)
            .map_err(|_| DocIntelError::invalid_input("NO_XMP", "missing archival XMP"))?;
        let xmp_stream = archival_doc
            .get_object(xmp_ref)
            .and_then(Object::as_stream)
            .map_err(|_| DocIntelError::invalid_input("BAD_XMP", "XMP object not a stream"))?;
        let xmp_text = String::from_utf8_lossy(&xmp_stream.content);
        assert!(xmp_text.contains("<pdfaid:part>2</pdfaid:part>"));
        let reopened_archival = engine.open(&archival_path, &limits)?;
        assert_eq!(engine.page_count(&reopened_archival)?, 2);

        // 2. PNG, JPEG, TIFF raster exports validated back with `image` decoders
        for (format, img_fmt, dir_name) in [
            (PdfExportFormat::Png, ImageFormat::Png, "png_out"),
            (PdfExportFormat::Jpeg, ImageFormat::Jpeg, "jpg_out"),
            (PdfExportFormat::Tiff, ImageFormat::Tiff, "tiff_out"),
        ] {
            let out_dir = tmp.path().join(dir_name);
            let mut opts = PdfExportOptions::for_format(format);
            opts.dpi = 100;
            let files =
                export_pdf_to_path(&engine, &src_pdf, &out_dir, "doc", &opts, &limits, &cancel)?;
            assert_eq!(files.len(), 2);
            let encoded =
                std::fs::read(&files[0].path).map_err(|err| DocIntelError::IoFailure {
                    code: format!("READ_{:?}", err.kind()),
                })?;
            let decoded =
                image::load_from_memory_with_format(&encoded, img_fmt).map_err(|err| {
                    DocIntelError::EngineFailure {
                        subsystem: "pdf".to_string(),
                        code: "DECODE_EXPORTED_IMAGE".to_string(),
                        detail: err.to_string(),
                    }
                })?;
            assert_eq!(Some(decoded.width()), files[0].width_px);
            assert_eq!(Some(decoded.height()), files[0].height_px);
            assert!(decoded.width() >= 700 && decoded.height() >= 900);
        }

        // 3. TXT export
        let txt_path = tmp.path().join("export.txt");
        let _ = export_pdf_to_path(
            &engine,
            &src_pdf,
            &txt_path,
            "doc",
            &PdfExportOptions::for_format(PdfExportFormat::Text),
            &limits,
            &cancel,
        )?;
        let txt_body =
            std::fs::read_to_string(&txt_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("READ_TXT_{:?}", err.kind()),
            })?;
        assert!(txt_body.contains("--- Page 1 ---"));
        assert!(txt_body.contains("DocIntel Invoice #2026-001"));
        assert!(txt_body.contains("Appendix Page Two"));

        // 4. Markdown export
        let md_path = tmp.path().join("export.md");
        let _ = export_pdf_to_path(
            &engine,
            &src_pdf,
            &md_path,
            "doc",
            &PdfExportOptions::for_format(PdfExportFormat::Markdown),
            &limits,
            &cancel,
        )?;
        let md_body =
            std::fs::read_to_string(&md_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("READ_MD_{:?}", err.kind()),
            })?;
        assert!(md_body.contains("# Untitled Document"));
        assert!(md_body.contains("## Page 1"));
        assert!(md_body.contains("## Page 2"));
        assert!(md_body.contains("### Annotations"));
        assert!(md_body.contains("Audited Clause A"));

        // 5. Structured JSON schema-validated export
        let json_path = tmp.path().join("export.json");
        let _ = export_pdf_to_path(
            &engine,
            &src_pdf,
            &json_path,
            "doc",
            &PdfExportOptions::for_format(PdfExportFormat::Json),
            &limits,
            &cancel,
        )?;
        let json_raw = std::fs::read(&json_path).map_err(|err| DocIntelError::IoFailure {
            code: format!("READ_JSON_{:?}", err.kind()),
        })?;
        let parsed: PdfJsonExportDocument =
            serde_json::from_slice(&json_raw).map_err(|err| DocIntelError::EngineFailure {
                subsystem: "pdf".to_string(),
                code: "JSON_SCHEMA_ERR".to_string(),
                detail: err.to_string(),
            })?;
        assert_eq!(parsed.schema_version, PDF_JSON_EXPORT_SCHEMA_VERSION);
        assert_eq!(parsed.page_count, 2);
        assert_eq!(parsed.pages.len(), 2);
        assert!(!parsed.pages[0].spans.is_empty());
        assert_eq!(parsed.pages[0].annotations.len(), 1);
        assert_eq!(
            parsed.pages[0].annotations[0].contents.as_deref(),
            Some("Audited Clause A")
        );

        Ok(())
    }

    #[test]
    fn export_guards_enforce_cancellation_bounds_and_stem_hygiene() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let seed_bytes = build_text_and_image_pdf();
        let tmp = tempfile::Builder::new()
            .prefix("docintel_export_guard_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;
        let src_pdf = tmp.path().join("src.pdf");
        std::fs::write(&src_pdf, &seed_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;

        let cancelled = CancelToken::new();
        cancelled.cancel();
        let cancel_res = export_pdf_to_path(
            &engine,
            &src_pdf,
            &tmp.path().join("out.txt"),
            "doc",
            &PdfExportOptions::for_format(PdfExportFormat::Text),
            &limits,
            &cancelled,
        );
        assert!(cancel_res.is_err());

        let active = CancelToken::new();
        assert!(export_pdf_to_path(
            &engine,
            &src_pdf,
            &tmp.path().join("bad"),
            "../escape",
            &PdfExportOptions::for_format(PdfExportFormat::Png),
            &limits,
            &active,
        )
        .is_err());

        let mut bad_jpeg = PdfExportOptions::for_format(PdfExportFormat::Jpeg);
        bad_jpeg.jpeg_quality = 0;
        assert!(export_pdf_to_path(
            &engine,
            &src_pdf,
            &tmp.path().join("bad_q"),
            "doc",
            &bad_jpeg,
            &limits,
            &active,
        )
        .is_err());

        let mut bad_page = PdfExportOptions::for_format(PdfExportFormat::Json);
        bad_page.page_indices = Some(vec![9]);
        assert!(export_pdf_to_path(
            &engine,
            &src_pdf,
            &tmp.path().join("bad_page.json"),
            "doc",
            &bad_page,
            &limits,
            &active,
        )
        .is_err());

        Ok(())
    }
}

//! Pure-Rust (`lopdf`) PDF metadata reader, property editor, and privacy scrubber (`REQ-PDF-003`).

use std::fs;
use std::io::Write as _;
use std::path::Path;

use docintel_types::{DocIntelError, DocIntelResult, ResourceLimits};
use lopdf::{Dictionary, Document, Object, StringFormat};
use tempfile::NamedTempFile;

use crate::engine::PdfMetadata;
use crate::limits_guard::validate_pdf_bytes;

/// Mutation directive for an individual PDF `/Info` metadata field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum MetadataFieldPatch {
    /// Keep any existing value untouched.
    #[default]
    Preserve,
    /// Replace with the provided string (encoded cleanly as PDF ASCII or UTF-16BE).
    Set(String),
    /// Remove the property completely from the PDF `/Info` dictionary.
    Clear,
}

/// Declarative patch applied to a PDF's document properties and optional XMP `/Metadata`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfMetadataPatch {
    /// Directive for `/Title`.
    pub title: MetadataFieldPatch,
    /// Directive for `/Author`.
    pub author: MetadataFieldPatch,
    /// Directive for `/Subject`.
    pub subject: MetadataFieldPatch,
    /// Directive for `/Keywords`.
    pub keywords: MetadataFieldPatch,
    /// Directive for `/Creator`.
    pub creator: MetadataFieldPatch,
    /// Directive for `/Producer`.
    pub producer: MetadataFieldPatch,
    /// Directive for `/CreationDate`.
    pub creation_date: MetadataFieldPatch,
    /// Directive for `/ModDate`.
    pub modification_date: MetadataFieldPatch,
    /// When `true`, also removes Catalog `/Metadata` (embedded XMP XML streams) for privacy stripping.
    pub strip_xmp_metadata: bool,
}

impl PdfMetadataPatch {
    /// Builds a privacy-hardening patch that clears every `/Info` property and Catalog `/Metadata`.
    pub fn strip_all() -> Self {
        Self {
            title: MetadataFieldPatch::Clear,
            author: MetadataFieldPatch::Clear,
            subject: MetadataFieldPatch::Clear,
            keywords: MetadataFieldPatch::Clear,
            creator: MetadataFieldPatch::Clear,
            producer: MetadataFieldPatch::Clear,
            creation_date: MetadataFieldPatch::Clear,
            modification_date: MetadataFieldPatch::Clear,
            strip_xmp_metadata: true,
        }
    }

    fn field_entries(&self) -> [(&'static [u8], &MetadataFieldPatch); 8] {
        [
            (b"Title", &self.title),
            (b"Author", &self.author),
            (b"Subject", &self.subject),
            (b"Keywords", &self.keywords),
            (b"Creator", &self.creator),
            (b"Producer", &self.producer),
            (b"CreationDate", &self.creation_date),
            (b"ModDate", &self.modification_date),
        ]
    }
}

/// Reads PDF metadata safely using pure-Rust `lopdf` after pre-flight `ResourceLimits` validation.
pub fn read_metadata_from_bytes(
    bytes: &[u8],
    limits: &ResourceLimits,
) -> DocIntelResult<PdfMetadata> {
    let page_count = validate_pdf_bytes(bytes, limits)?;
    let doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for metadata inspection",
        )
    })?;

    Ok(extract_metadata_from_lopdf(&doc, page_count))
}

/// Applies `patch` to raw validated PDF bytes in memory and returns valid re-serialized PDF bytes.
pub fn apply_metadata_patch_to_bytes(
    bytes: &[u8],
    patch: &PdfMetadataPatch,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<u8>> {
    let _page_count = validate_pdf_bytes(bytes, limits)?;
    let mut doc = Document::load_mem(bytes).map_err(|_| {
        DocIntelError::invalid_input(
            "MALFORMED_PDF_STRUCTURE",
            "failed to parse PDF for metadata update",
        )
    })?;

    let mut info_dict = match doc.trailer.get(b"Info").ok() {
        Some(Object::Reference(id)) => doc
            .get_dictionary(*id)
            .cloned()
            .unwrap_or_else(|_| Dictionary::new()),
        Some(Object::Dictionary(dict)) => dict.clone(),
        _ => Dictionary::new(),
    };

    for (key, directive) in patch.field_entries() {
        match directive {
            MetadataFieldPatch::Preserve => {}
            MetadataFieldPatch::Set(val) => {
                info_dict.set(key, encode_pdf_text_string(val));
            }
            MetadataFieldPatch::Clear => {
                info_dict.remove(key);
            }
        }
    }

    if info_dict.is_empty() && patch.strip_xmp_metadata {
        doc.trailer.remove(b"Info");
    } else if !info_dict.is_empty() || doc.trailer.has(b"Info") {
        let existing_id = match doc.trailer.get(b"Info").ok() {
            Some(Object::Reference(id)) => Some(*id),
            _ => None,
        };
        if let Some(id) = existing_id {
            if info_dict.is_empty() {
                doc.trailer.remove(b"Info");
            } else {
                doc.objects.insert(id, Object::Dictionary(info_dict));
            }
        } else if !info_dict.is_empty() {
            let new_id = doc.add_object(Object::Dictionary(info_dict));
            doc.trailer.set(b"Info", Object::Reference(new_id));
        }
    }

    if patch.strip_xmp_metadata {
        if let Ok(Object::Reference(catalog_id)) = doc.trailer.get(b"Root").cloned() {
            if let Ok(catalog) = doc.get_dictionary_mut(catalog_id) {
                catalog.remove(b"Metadata");
            }
        }
    }

    let mut out_bytes = Vec::with_capacity(bytes.len().saturating_add(512));
    doc.save_to(&mut out_bytes)
        .map_err(|err| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_METADATA_SAVE_FAILED".to_string(),
            detail: format!("failed to serialize updated PDF: {err}"),
        })?;

    // Verify mutated output still passes strict structural and limits validation before returning.
    validate_pdf_bytes(&out_bytes, limits)?;
    Ok(out_bytes)
}

/// Reads `src_path`, applies `patch`, validates output, writes atomically to `dst_path`, and returns
/// the resulting [`PdfMetadata`] (safe for in-place `src_path == dst_path`).
pub fn write_pdf_with_metadata_atomic(
    src_path: &Path,
    dst_path: &Path,
    patch: &PdfMetadataPatch,
    limits: &ResourceLimits,
) -> DocIntelResult<PdfMetadata> {
    let meta = fs::metadata(src_path).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_STAT_{:?}", err.kind()),
    })?;
    if meta.len() > limits.max_pdf_file_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_pdf_file_bytes",
            meta.len(),
            limits.max_pdf_file_bytes,
        ));
    }

    let input_bytes = fs::read(src_path).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_READ_{:?}", err.kind()),
    })?;
    let updated_bytes = apply_metadata_patch_to_bytes(&input_bytes, patch, limits)?;
    let resulting_meta = read_metadata_from_bytes(&updated_bytes, limits)?;

    let parent = dst_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_MKDIR_{:?}", err.kind()),
    })?;

    let mut tmp = NamedTempFile::new_in(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("PDF_TEMP_CREATE_{:?}", err.kind()),
    })?;
    tmp.write_all(&updated_bytes)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_TEMP_WRITE_{:?}", err.kind()),
        })?;
    tmp.as_file()
        .sync_all()
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_TEMP_SYNC_{:?}", err.kind()),
        })?;
    tmp.persist(dst_path)
        .map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_PERSIST_{:?}", err.error.kind()),
        })?;

    Ok(resulting_meta)
}

fn extract_metadata_from_lopdf(doc: &Document, page_count: u32) -> PdfMetadata {
    let info_dict = match doc.trailer.get(b"Info").ok() {
        Some(Object::Reference(id)) => doc.get_dictionary(*id).ok(),
        Some(Object::Dictionary(dict)) => Some(dict),
        _ => None,
    };

    let read_field = |key: &[u8]| -> Option<String> {
        let dict = info_dict?;
        let obj = dict.get(key).ok()?;
        let text = match obj {
            Object::String(bytes, _) => decode_pdf_text_string(bytes),
            Object::Reference(target_id) => match doc.get_object(*target_id).ok()? {
                Object::String(bytes, _) => decode_pdf_text_string(bytes),
                _ => return None,
            },
            _ => return None,
        };
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    };

    PdfMetadata {
        title: read_field(b"Title"),
        author: read_field(b"Author"),
        subject: read_field(b"Subject"),
        keywords: read_field(b"Keywords"),
        creator: read_field(b"Creator"),
        producer: read_field(b"Producer"),
        creation_date: read_field(b"CreationDate"),
        modification_date: read_field(b"ModDate"),
        page_count,
    }
}

fn encode_pdf_text_string(value: &str) -> Object {
    if value.is_ascii() {
        Object::String(value.as_bytes().to_vec(), StringFormat::Literal)
    } else {
        let mut encoded = Vec::with_capacity(2 + value.len() * 2);
        encoded.extend_from_slice(&[0xFE, 0xFF]);
        for code_unit in value.encode_utf16() {
            encoded.extend_from_slice(&code_unit.to_be_bytes());
        }
        Object::String(encoded, StringFormat::Literal)
    }
}

fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::build_clean_multipage_pdf;
    use crate::engine::{PdfEngine, PdfiumEngine};

    #[test]
    fn metadata_round_trips_unicode_and_preserves_fields_across_lopdf_and_pdfium(
    ) -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let seed_bytes = build_clean_multipage_pdf(2, "Initial Title", "Alice");

        let tmp = tempfile::Builder::new()
            .prefix("docintel_meta_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;
        let pdf_path = tmp.path().join("sample.pdf");
        fs::write(&pdf_path, &seed_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;

        let patch = PdfMetadataPatch {
            title: MetadataFieldPatch::Set("Q4 Financial Report — Étude 日本語".to_string()),
            author: MetadataFieldPatch::Preserve,
            subject: MetadataFieldPatch::Set("Quarterly Audit".to_string()),
            keywords: MetadataFieldPatch::Set("offline, pdf, security".to_string()),
            creator: MetadataFieldPatch::Set("DocIntel Workbench".to_string()),
            producer: MetadataFieldPatch::Preserve,
            creation_date: MetadataFieldPatch::Set("D:20261213120000Z".to_string()),
            modification_date: MetadataFieldPatch::Set("D:20261213123000Z".to_string()),
            strip_xmp_metadata: false,
        };

        // In-place atomic update on pdf_path
        let updated = write_pdf_with_metadata_atomic(&pdf_path, &pdf_path, &patch, &limits)?;
        assert_eq!(updated.page_count, 2);
        assert_eq!(
            updated.title.as_deref(),
            Some("Q4 Financial Report — Étude 日本語")
        );
        assert_eq!(updated.author.as_deref(), Some("Alice"));
        assert_eq!(updated.subject.as_deref(), Some("Quarterly Audit"));
        assert_eq!(updated.keywords.as_deref(), Some("offline, pdf, security"));
        assert_eq!(updated.creator.as_deref(), Some("DocIntel Workbench"));

        // Verify independent PDFium C++ reopen reads identical values
        let handle = engine.open(&pdf_path, &limits)?;
        let pdfium_meta = engine.extract_metadata(&handle)?;
        assert_eq!(pdfium_meta.page_count, 2);
        assert_eq!(pdfium_meta.title, updated.title);
        assert_eq!(pdfium_meta.author, updated.author);
        assert_eq!(pdfium_meta.subject, updated.subject);
        assert_eq!(pdfium_meta.keywords, updated.keywords);
        assert_eq!(pdfium_meta.creator, updated.creator);
        assert_eq!(pdfium_meta.producer, updated.producer);
        assert_eq!(pdfium_meta.creation_date, updated.creation_date);
        assert_eq!(pdfium_meta.modification_date, updated.modification_date);

        Ok(())
    }

    #[test]
    fn strip_all_metadata_clears_info_and_xmp_across_lopdf_and_pdfium() -> DocIntelResult<()> {
        let engine = PdfiumEngine::discover()?;
        let limits = ResourceLimits::mobile_default();
        let seed_bytes = build_clean_multipage_pdf(1, "Sensitive Draft", "Secret Author");

        // Attach a synthetic XMP /Metadata stream onto Catalog to prove strip_xmp_metadata works.
        let mut doc = Document::load_mem(&seed_bytes)
            .map_err(|_| DocIntelError::invalid_input("LOAD_ERR", "failed to load seed pdf"))?;
        let xmp_stream = lopdf::Stream::new(
            Dictionary::new(),
            b"<x:xmpmeta>SecretXmpAuthor</x:xmpmeta>".to_vec(),
        );
        let xmp_id = doc.add_object(Object::Stream(xmp_stream));
        if let Ok(Object::Reference(catalog_id)) = doc.trailer.get(b"Root").cloned() {
            if let Ok(catalog) = doc.get_dictionary_mut(catalog_id) {
                catalog.set(b"Metadata", Object::Reference(xmp_id));
            }
        }
        let mut with_xmp = Vec::new();
        doc.save_to(&mut with_xmp)
            .map_err(|_| DocIntelError::invalid_input("SAVE_ERR", "failed to save seed xmp"))?;

        let stripped =
            apply_metadata_patch_to_bytes(&with_xmp, &PdfMetadataPatch::strip_all(), &limits)?;
        let lopdf_meta = read_metadata_from_bytes(&stripped, &limits)?;
        assert_eq!(lopdf_meta.title, None);
        assert_eq!(lopdf_meta.author, None);
        assert_eq!(lopdf_meta.subject, None);
        assert_eq!(lopdf_meta.keywords, None);
        assert_eq!(lopdf_meta.creator, None);
        assert_eq!(lopdf_meta.producer, None);
        assert_eq!(lopdf_meta.creation_date, None);
        assert_eq!(lopdf_meta.modification_date, None);

        // Verify Catalog /Metadata XMP link removed cleanly
        let parsed = Document::load_mem(&stripped).map_err(|_| {
            DocIntelError::invalid_input("RELOAD_ERR", "failed to reload stripped pdf")
        })?;
        let root_ref = parsed
            .trailer
            .get(b"Root")
            .ok()
            .and_then(|o| o.as_reference().ok());
        assert!(root_ref.is_some());
        if let Some(id) = root_ref {
            let cat = parsed
                .get_dictionary(id)
                .map_err(|_| DocIntelError::invalid_input("CAT_ERR", "missing catalog"))?;
            assert!(!cat.has(b"Metadata"));
        }

        // Verify PDFium confirms zero lingering metadata properties
        let handle = engine.open_bytes(stripped, &limits)?;
        let pdfium_meta = engine.extract_metadata(&handle)?;
        assert_eq!(pdfium_meta.title, None);
        assert_eq!(pdfium_meta.author, None);
        assert_eq!(pdfium_meta.producer, None);

        Ok(())
    }

    #[test]
    fn metadata_reader_and_writer_reject_corrupted_input_without_creating_output() {
        let limits = ResourceLimits::mobile_default();
        let tmp = tempfile::Builder::new()
            .prefix("docintel_bad_meta_")
            .tempdir();
        assert!(tmp.is_ok());
        let Ok(tmp) = tmp else {
            return;
        };
        let src = tmp.path().join("corrupt.pdf");
        let dst = tmp.path().join("should_not_exist.pdf");
        assert!(fs::write(&src, b"not a valid pdf").is_ok());

        let res =
            write_pdf_with_metadata_atomic(&src, &dst, &PdfMetadataPatch::strip_all(), &limits);
        assert!(matches!(res, Err(DocIntelError::InvalidInput { .. })));
        assert!(!dst.exists());
    }
}

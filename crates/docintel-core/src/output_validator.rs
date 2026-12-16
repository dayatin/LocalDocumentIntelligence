//! Output verification for generated searchable PDFs and companion OCR exports (`v1.2-2.1.1`).
//!
//! Confirms that every generated searchable PDF re-opens cleanly in PDFium (when available) or
//! pure-Rust PDF structural checks, matches expected page count and non-zero dimensions, contains
//! extractable searchable text when OCR produced text, and leaves original source files unmodified.

use std::fs;
use std::path::{Path, PathBuf};

use docintel_pdf::{PdfEngine, PdfiumEngine};
use docintel_reconstruct::{validate_docx_archive, validate_xlsx_archive_safe};
use docintel_storage::sha256_file;
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, PageIndex, ResourceLimits};
use serde::{Deserialize, Serialize};

/// Companion export format validated alongside searchable PDFs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OcrExportFormat {
    /// Plain UTF-8 extracted text (`.txt`).
    Txt,
    /// Editable OOXML Word document (`.docx`).
    Docx,
    /// Structured OCR JSON export (`.json`).
    Json,
    /// RFC-4180 CSV table export (`.csv`).
    Csv,
    /// Tab-separated table export (`.tsv`).
    Tsv,
    /// Structured OOXML Excel workbook export (`.xlsx`).
    Xlsx,
    /// Structured Markdown export (`.md`).
    Markdown,
    /// Self-contained responsive offline HTML5 export (`.html`).
    Html,
    /// Extracted embedded figures / color photo crops (`.png`).
    ExtractedFigures,
}

/// Verification report produced by [`validate_searchable_pdf_output`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OutputValidationReport {
    /// Verified searchable PDF path.
    pub pdf_path: PathBuf,
    /// Observed page count in the generated PDF.
    pub page_count: u32,
    /// Expected page count supplied by the producer.
    pub expected_page_count: u32,
    /// Observed `(width_pt, height_pt)` for each page in order.
    pub page_dimensions_pt: Vec<(f32, f32)>,
    /// Total non-whitespace characters extracted across all pages.
    pub extracted_text_chars: usize,
    /// Number of pages containing extractable searchable text.
    pub pages_with_text: u32,
    /// True when verified with PDFium (`PdfiumEngine`); false if verified via structural fallback.
    pub pdfium_verified: bool,
    /// `Some(true)` when original source file SHA-256 matched before & after processing.
    pub original_unchanged: Option<bool>,
    /// True when all validation assertions passed with zero issues.
    pub passed: bool,
    /// Human-readable validation issues (empty when `passed == true`).
    pub issues: Vec<String>,
}

/// Validates a generated searchable PDF on disk (`v1.2-2.1.1`).
///
/// Checks:
/// 1. File exists, is non-empty, and starts with `%PDF-`.
/// 2. Re-opens cleanly via `PdfiumEngine` (when available) to verify exact `page_count`,
///    positive `(width_pt, height_pt)` per page, and searchable extracted text.
/// 3. When `original_file_guard` is provided as `(original_path, expected_sha256)`, verifies
///    the original input file was never modified.
pub fn validate_searchable_pdf_output(
    pdf_path: &Path,
    expected_page_count: u32,
    expect_non_empty_text: bool,
    original_file_guard: Option<(&Path, &str)>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<OutputValidationReport> {
    cancel.check("output_validator_start")?;
    if !pdf_path.is_file() {
        return Err(DocIntelError::invalid_input(
            "MISSING_OUTPUT_PDF",
            "generated searchable PDF file does not exist",
        ));
    }

    let bytes = fs::read(pdf_path).map_err(|err| DocIntelError::IoFailure {
        code: format!("VALIDATOR_READ_{:?}", err.kind()),
    })?;
    if bytes.len() < 8 || !bytes.starts_with(b"%PDF-") {
        return Err(DocIntelError::invalid_input(
            "INVALID_OUTPUT_PDF_HEADER",
            "generated output does not begin with a valid %PDF- header",
        ));
    }

    let mut issues = Vec::new();
    let page_count: u32;
    let mut page_dimensions_pt = Vec::new();
    let mut extracted_text_chars = 0usize;
    let mut pages_with_text = 0u32;
    let mut pdfium_verified = false;

    if let Ok(engine) = PdfiumEngine::discover() {
        let handle = engine.open(pdf_path, limits)?;
        page_count = engine.page_count(&handle)?;
        pdfium_verified = true;

        for (idx, sz) in handle.page_sizes_pt().iter().enumerate() {
            cancel.check("output_validator_page")?;
            if sz.width_pt <= 0.0 || sz.height_pt <= 0.0 {
                issues.push(format!(
                    "page {} has non-positive dimensions ({}x{} pt)",
                    idx + 1,
                    sz.width_pt,
                    sz.height_pt
                ));
            }
            page_dimensions_pt.push((sz.width_pt, sz.height_pt));

            let txt = docintel_pdf::extract_page_text(
                &engine,
                &handle,
                PageIndex(u32::try_from(idx).unwrap_or(u32::MAX)),
                cancel,
            )?;
            let non_ws = txt.full_text.chars().filter(|c| !c.is_whitespace()).count();
            extracted_text_chars += non_ws;
            if non_ws > 0 {
                pages_with_text += 1;
            }
        }
    } else {
        // Fallback when PDFium runtime is absent: inspect via docintel-pdf pure-Rust structural validation.
        docintel_pdf::validate_pdf_bytes(&bytes, limits)?;
        let count_bytes = bytes
            .windows(10)
            .filter(|w| w == b"/Type/Page" || w == b"/Type /Pag")
            .count();
        page_count = u32::try_from(count_bytes).unwrap_or(0);
        let has_ocr_layer_marker = bytes.windows(4).any(|w| w == b"3 Tr")
            || bytes.windows(14).any(|w| w == b"/DocIntelOcrF1")
            || bytes.windows(13).any(|w| w == b"/DocIntelOcrU");
        if expect_non_empty_text && !has_ocr_layer_marker {
            issues.push("searchable PDF is missing invisible OCR text layer resources".into());
        }
    }

    if page_count != expected_page_count {
        issues.push(format!(
            "expected {expected_page_count} pages, observed {page_count}"
        ));
    }
    if expect_non_empty_text && pdfium_verified && extracted_text_chars == 0 {
        issues.push("expected extractable OCR text layer, but PDFium extracted 0 chars".into());
    }

    let original_unchanged = if let Some((orig_path, expected_sha)) = original_file_guard {
        let actual_sha = sha256_file(orig_path)?;
        let intact = actual_sha.eq_ignore_ascii_case(expected_sha);
        if !intact {
            issues.push("original input file SHA-256 changed during processing".into());
        }
        Some(intact)
    } else {
        None
    };

    let passed = issues.is_empty();
    Ok(OutputValidationReport {
        pdf_path: pdf_path.to_path_buf(),
        page_count,
        expected_page_count,
        page_dimensions_pt,
        extracted_text_chars,
        pages_with_text,
        pdfium_verified,
        original_unchanged,
        passed,
        issues,
    })
}

/// Validates a companion export file (`TXT`, `DOCX`, `JSON`, `CSV`, `Markdown`, or `PNG` figure).
pub fn validate_companion_export_file(
    path: &Path,
    format: OcrExportFormat,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<()> {
    if !path.is_file() {
        return Err(DocIntelError::invalid_input(
            "MISSING_EXPORT_FILE",
            "companion export file does not exist",
        ));
    }
    let bytes = fs::read(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("EXPORT_VALIDATE_READ_{:?}", err.kind()),
    })?;
    match format {
        OcrExportFormat::Docx => {
            let report = validate_docx_archive(&bytes, limits, cancel)?;
            if !report.valid_zip_and_xml || !report.valid_ooxml_package {
                return Err(DocIntelError::invalid_input(
                    "INVALID_DOCX_EXPORT",
                    "generated DOCX archive is missing required OOXML parts",
                ));
            }
        }
        OcrExportFormat::Xlsx => {
            validate_xlsx_archive_safe(&bytes, limits, cancel)?;
        }
        OcrExportFormat::Json => {
            let _: serde_json::Value = serde_json::from_slice(&bytes).map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_JSON_EXPORT",
                    format!("generated JSON export is malformed: {err}"),
                )
            })?;
        }
        OcrExportFormat::ExtractedFigures => {
            if bytes.len() < 8 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
                return Err(DocIntelError::invalid_input(
                    "INVALID_FIGURE_PNG",
                    "extracted figure does not have a valid PNG signature",
                ));
            }
        }
        OcrExportFormat::Html => {
            let text = std::str::from_utf8(&bytes).map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_UTF8_HTML_EXPORT",
                    format!("HTML5 export is not valid UTF-8: {err}"),
                )
            })?;
            let lower = text.to_ascii_lowercase();
            if !lower.starts_with("<!doctype html>") || !lower.contains("</html>") {
                return Err(DocIntelError::invalid_input(
                    "INVALID_HTML5_EXPORT",
                    "generated HTML5 export is missing DOCTYPE or closing html tag",
                ));
            }
            if lower.contains("src=\"http://")
                || lower.contains("src=\"https://")
                || lower.contains("href=\"http://")
                || lower.contains("href=\"https://")
            {
                return Err(DocIntelError::invalid_input(
                    "HTML5_NETWORK_REFERENCE_FORBIDDEN",
                    "offline HTML5 export must not reference external http(s) URLs",
                ));
            }
        }
        OcrExportFormat::Txt
        | OcrExportFormat::Csv
        | OcrExportFormat::Tsv
        | OcrExportFormat::Markdown => {
            std::str::from_utf8(&bytes).map_err(|err| {
                DocIntelError::invalid_input(
                    "INVALID_UTF8_EXPORT",
                    format!("text export is not valid UTF-8: {err}"),
                )
            })?;
        }
    }
    Ok(())
}

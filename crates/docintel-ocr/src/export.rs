//! Structured OCR export serializers (versioned JSON & semantic Markdown) (`REQ-OCR-008`).

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use docintel_types::{DocIntelError, DocIntelResult};
use serde::{Deserialize, Serialize};

use crate::types::{OcrBlockKind, PageOcrResult};

/// Schema identifier embedded inside structured OCR JSON export payloads.
pub const OCR_JSON_EXPORT_SCHEMA_VERSION: &str = "docintel.ocr_export.v1";

/// Versioned multi-page OCR export document container.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrDocumentExport {
    /// Fixed schema identifier (`docintel.ocr_export.v1`).
    pub schema_version: String,
    /// Document source identifier or display label when provided.
    pub source_label: Option<String>,
    /// Total pages included in this export.
    pub page_count: u32,
    /// Ordered per-page OCR recognition payloads.
    pub pages: Vec<PageOcrResult>,
}

/// Serializes recognized [`PageOcrResult`] pages into schema-versioned pretty JSON (`docintel.ocr_export.v1`).
pub fn export_ocr_to_json_pretty(
    pages: &[PageOcrResult],
    source_label: Option<&str>,
) -> DocIntelResult<String> {
    let payload = OcrDocumentExport {
        schema_version: OCR_JSON_EXPORT_SCHEMA_VERSION.to_string(),
        source_label: source_label.map(str::to_string),
        page_count: u32::try_from(pages.len()).unwrap_or(u32::MAX),
        pages: pages.to_vec(),
    };
    serde_json::to_string_pretty(&payload).map_err(|err| DocIntelError::EngineFailure {
        subsystem: "ocr".to_string(),
        code: "OCR_JSON_SERIALIZE".to_string(),
        detail: format!("failed serializing OCR export JSON: {err}"),
    })
}

/// Formats recognized [`PageOcrResult`] pages as clean Markdown with headings, tables,
/// LaTeX display formulas, and optional explicit uncertainty callouts.
pub fn export_ocr_to_markdown(pages: &[PageOcrResult], include_uncertainty_notes: bool) -> String {
    let mut md = String::new();
    for (idx, page) in pages.iter().enumerate() {
        if idx > 0 {
            md.push_str("\n---\n\n");
        }
        let _ = writeln!(md, "## Page {}\n", page.page_index.0 + 1);

        for block in &page.blocks {
            if block.kind == OcrBlockKind::TableCell {
                continue;
            }
            let text_joined = block
                .lines
                .iter()
                .map(|l| l.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            if text_joined.is_empty() {
                continue;
            }
            match block.kind {
                OcrBlockKind::Heading => {
                    let _ = writeln!(md, "### {text_joined}\n");
                }
                OcrBlockKind::ListItem => {
                    for line in &block.lines {
                        let t = line.text.trim();
                        if !t.is_empty() {
                            if t.starts_with("- ") || t.starts_with("* ") {
                                let _ = writeln!(md, "{t}");
                            } else {
                                let _ = writeln!(md, "- {t}");
                            }
                        }
                    }
                    md.push('\n');
                }
                OcrBlockKind::Caption => {
                    let _ = writeln!(md, "*{text_joined}*\n");
                }
                OcrBlockKind::Formula => {
                    if let Some(formula) = page.formulas.iter().find(|f| {
                        let cx = (block.bbox.x0 + block.bbox.x1) * 0.5;
                        let cy = (block.bbox.y0 + block.bbox.y1) * 0.5;
                        cx >= f.bbox.x0 && cx <= f.bbox.x1 && cy >= f.bbox.y0 && cy <= f.bbox.y1
                    }) {
                        let _ = writeln!(md, "$$\n{}\n$$\n", formula.latex);
                    } else {
                        let _ = writeln!(md, "$$\n{text_joined}\n$$\n");
                    }
                }
                OcrBlockKind::Text | OcrBlockKind::TableCell => {
                    let _ = writeln!(md, "{text_joined}\n");
                }
            }
        }

        for tbl in &page.tables {
            let matrix = tbl.to_matrix();
            if matrix.is_empty() || matrix[0].is_empty() {
                continue;
            }
            md.push('|');
            for h in &matrix[0] {
                let _ = write!(md, " {} |", h.replace('|', "\\|").trim());
            }
            md.push('\n');
            md.push('|');
            for _ in &matrix[0] {
                md.push_str(" --- |");
            }
            md.push('\n');
            for row in matrix.iter().skip(1) {
                md.push('|');
                for cell in row {
                    let _ = write!(md, " {} |", cell.replace('|', "\\|").trim());
                }
                md.push('\n');
            }
            md.push('\n');
        }

        if include_uncertainty_notes
            && (page.uncertain_word_count > 0 || page.uncertainty_report.abstained_line_count > 0)
        {
            let _ = writeln!(
                md,
                "> [!WARNING]\n> OCR Uncertainty Notice: mean confidence {:.0}%, {} uncertain word(s), {} handwritten candidate(s), {} illegible region(s) abstained.\n",
                page.mean_confidence.value() * 100.0,
                page.uncertain_word_count,
                page.handwritten_word_count,
                page.uncertainty_report.abstained_line_count
            );
        }
    }
    md
}

/// Atomically writes UTF-8 export content (`JSON` or `Markdown`) using temp-file + rename.
pub fn write_ocr_export_atomic(dst_path: &Path, content: &str) -> DocIntelResult<()> {
    if let Some(parent) = dst_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|_| DocIntelError::IoFailure {
                code: "OCR_EXPORT_MKDIR".to_string(),
            })?;
        }
    }
    let tmp_path = dst_path.with_extension("tmp");
    fs::write(&tmp_path, content.as_bytes()).map_err(|_| DocIntelError::IoFailure {
        code: "OCR_EXPORT_WRITE".to_string(),
    })?;
    fs::rename(&tmp_path, dst_path).map_err(|_| {
        let _ = fs::remove_file(&tmp_path);
        DocIntelError::IoFailure {
            code: "OCR_EXPORT_RENAME".to_string(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{ExtractedFormula, FormulaKind};
    use crate::table::{ExtractedTable, ExtractedTableCell};
    use crate::types::{OcrBlock, OcrLine, OcrWord};
    use docintel_types::{Confidence, NormalizedBBox, PageIndex, Provenance};

    #[test]
    fn json_and_markdown_exporters_preserve_headings_tables_formulas_and_uncertainty(
    ) -> DocIntelResult<()> {
        let bbox = NormalizedBBox::new(0.1, 0.1, 0.8, 0.2)?;
        let conf = Confidence::new(0.92)?;
        let page = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Quarterly Summary".to_string(),
            blocks: vec![
                OcrBlock {
                    block_id: "blk_0".to_string(),
                    kind: OcrBlockKind::Heading,
                    lines: vec![OcrLine {
                        text: "Quarterly Summary".to_string(),
                        words: vec![OcrWord {
                            text: "Quarterly".to_string(),
                            bbox,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        }],
                        bbox,
                        confidence: conf,
                        reading_order: 0,
                        uncertain: false,
                    }],
                    bbox,
                    confidence: conf,
                    reading_order: 0,
                    column_index: 0,
                },
                OcrBlock {
                    block_id: "blk_1".to_string(),
                    kind: OcrBlockKind::Formula,
                    lines: vec![OcrLine {
                        text: "E = mc^2".to_string(),
                        words: Vec::new(),
                        bbox,
                        confidence: conf,
                        reading_order: 1,
                        uncertain: false,
                    }],
                    bbox,
                    confidence: conf,
                    reading_order: 1,
                    column_index: 0,
                },
            ],
            tables: vec![ExtractedTable {
                table_id: "tbl_0".to_string(),
                bbox,
                rows: 2,
                cols: 2,
                has_borders: true,
                has_explicit_borders: true,
                header_fill_rgb: None,
                row_y: Vec::new(),
                col_x: Vec::new(),
                has_header_row: true,
                cells: vec![
                    ExtractedTableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        bbox,
                        text: "Item".to_string(),
                        words: Vec::new(),
                        confidence: conf,
                        uncertain: false,
                    },
                    ExtractedTableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: true,
                        bbox,
                        text: "Qty".to_string(),
                        words: Vec::new(),
                        confidence: conf,
                        uncertain: false,
                    },
                    ExtractedTableCell {
                        row: 1,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox,
                        text: "Doc".to_string(),
                        words: Vec::new(),
                        confidence: conf,
                        uncertain: false,
                    },
                    ExtractedTableCell {
                        row: 1,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        is_header: false,
                        bbox,
                        text: "2".to_string(),
                        words: Vec::new(),
                        confidence: conf,
                        uncertain: false,
                    },
                ],
                confidence: conf,
                provenance: Provenance::RecoveredOcr,
            }],
            formulas: vec![ExtractedFormula {
                formula_id: "eq_0".to_string(),
                kind: FormulaKind::Display,
                bbox,
                raw_text: "E = mc^2".to_string(),
                latex: "E = mc^2".to_string(),
                confidence: conf,
                uncertain: false,
                provenance: Provenance::RecoveredOcr,
            }],
            mean_confidence: conf,
            uncertain_word_count: 1,
            handwritten_word_count: 0,
            uncertainty_report: crate::handwriting::UncertaintyReport::default(),
            elapsed_ms: 12.5,
            provenance: Provenance::RecoveredOcr,
        };

        let json = export_ocr_to_json_pretty(std::slice::from_ref(&page), Some("sample.png"))?;
        let parsed: serde_json::Value = serde_json::from_str(&json)
            .map_err(|e| DocIntelError::invalid_input("JSON", format!("invalid OCR JSON: {e}")))?;
        assert_eq!(parsed["schema_version"], OCR_JSON_EXPORT_SCHEMA_VERSION);
        assert_eq!(parsed["page_count"], 1);
        assert_eq!(parsed["pages"][0]["tables"][0]["rows"], 2);

        let md = export_ocr_to_markdown(&[page], true);
        assert!(md.contains("## Page 1"));
        assert!(md.contains("### Quarterly Summary"));
        assert!(md.contains("$$\nE = mc^2\n$$"));
        assert!(md.contains("| Item | Qty |"));
        assert!(md.contains("| Doc | 2 |"));
        assert!(md.contains("OCR Uncertainty Notice"));
        Ok(())
    }
}

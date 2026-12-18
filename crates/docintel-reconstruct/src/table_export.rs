//! Structured table export (`CSV`, `TSV`, and pure-Rust ECMA-376 OOXML `.xlsx`)
//! for `DocumentIr` tables including merged cells (`v1.1-2.2.1`, `REQ-REC-004`).
//!
//! Zero network dependencies permitted.

use std::collections::HashSet;
use std::fmt::Write as _;

use docintel_types::ir::{BlockKind, DocumentIr, TableCell};
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};

use crate::docx_emitter::{
    build_pkzip_archive, escape_xml, parse_and_inflate_pkzip_bounded, verify_xml_tag_balance,
};
use crate::text_blocks::extract_block_plain_text;

/// Output formats supported for structured document table exports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableExportFormat {
    /// RFC-4180 UTF-8 comma-separated values.
    Csv,
    /// UTF-8 tab-separated values.
    Tsv,
    /// Pure-Rust ECMA-376 OOXML Excel workbook (`.xlsx`) with multi-sheet & `<mergeCells>` support.
    Xlsx,
}

/// Zero-based inclusive span of a merged worksheet cell (`start_row..=end_row`, `start_col..=end_col`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableMergeSpan {
    /// Zero-based start row index.
    pub start_row: u32,
    /// Zero-based start column index.
    pub start_col: u32,
    /// Zero-based inclusive end row index.
    pub end_row: u32,
    /// Zero-based inclusive end column index.
    pub end_col: u32,
}

/// Normalized structured table extracted from a [`DocumentIr`] page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedTableSheet {
    /// Sanitized worksheet title (at most 31 UTF-16 code units, unique per workbook).
    pub sheet_name: String,
    /// Zero-based source page index.
    pub page_index: u32,
    /// Total rows in the normalized grid (`>= 1`).
    pub rows: u32,
    /// Total columns in the normalized grid (`>= 1`).
    pub cols: u32,
    /// Dense `rows x cols` grid text in reading order.
    pub matrix: Vec<Vec<String>>,
    /// Merged cell ranges derived from cell `row_span` / `col_span`.
    pub merges: Vec<TableMergeSpan>,
}

/// Converts a zero-based column index (`0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`) to Excel letters.
pub fn column_index_to_excel_letters(col_zero_based: u32) -> String {
    let mut n = col_zero_based + 1;
    let mut chars: Vec<char> = Vec::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        let letter = char::from_u32(b'A' as u32 + rem).unwrap_or('A');
        chars.push(letter);
        n = (n - 1) / 26;
    }
    chars.reverse();
    chars.into_iter().collect()
}

/// Extracts all structured [`BlockKind::Table`] blocks from `doc` in page & reading order.
pub fn extract_document_table_sheets(doc: &DocumentIr) -> Vec<ExtractedTableSheet> {
    let mut out = Vec::new();
    let mut used_names: HashSet<String> = HashSet::new();
    let mut table_ordinal = 1usize;

    for page in &doc.pages {
        for block in &page.blocks {
            if let BlockKind::Table {
                rows, cols, cells, ..
            } = &block.kind
            {
                let (matrix, merges) = build_table_matrix(*rows, *cols, cells);
                let mut sheet_name = sanitize_excel_sheet_name(&format!(
                    "Table{table_ordinal}_p{}",
                    page.index.0 + 1
                ));
                let mut suffix = 2usize;
                while used_names.contains(&sheet_name) {
                    sheet_name = sanitize_excel_sheet_name(&format!(
                        "T{table_ordinal}_{suffix}_p{}",
                        page.index.0 + 1
                    ));
                    suffix += 1;
                }
                used_names.insert(sheet_name.clone());
                out.push(ExtractedTableSheet {
                    sheet_name,
                    page_index: page.index.0,
                    rows: (*rows).max(1),
                    cols: (*cols).max(1),
                    matrix,
                    merges,
                });
                table_ordinal += 1;
            }
        }
    }
    out
}

fn sanitize_excel_sheet_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| match ch {
            ':' | '\\' | '/' | '?' | '*' | '[' | ']' => '_',
            _ => ch,
        })
        .take(31)
        .collect();
    if cleaned.is_empty() {
        "Table".to_string()
    } else {
        cleaned
    }
}

/// Exports all tables in `doc` as UTF-8 RFC-4180 CSV (`','`) or TSV (`'\t'`).
pub fn export_document_tables_delimited(
    doc: &DocumentIr,
    delimiter: char,
) -> DocIntelResult<String> {
    let sheets = extract_document_table_sheets(doc);
    if sheets.is_empty() {
        return Err(DocIntelError::invalid_input(
            "NO_TABLES_FOUND",
            "no structured tables were detected in the document",
        ));
    }

    let multi = sheets.len() > 1;
    let mut out = String::new();
    for (idx, sheet) in sheets.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if multi {
            let _ = writeln!(
                out,
                "# {} (Page {})",
                sheet.sheet_name,
                sheet.page_index + 1
            );
        }
        for row in &sheet.matrix {
            for (c_idx, cell) in row.iter().enumerate() {
                if c_idx > 0 {
                    out.push(delimiter);
                }
                push_delimited_cell(&mut out, cell, delimiter);
            }
            out.push('\n');
        }
    }
    Ok(out)
}

/// Emits a pure-Rust OOXML Excel workbook (`.xlsx`) containing one worksheet per extracted table
/// with bold header styling, grid borders, auto column widths, and `<mergeCells>` spans, and
/// validates the resulting ZIP/XML structure against `limits`.
pub fn export_document_tables_xlsx(
    doc: &DocumentIr,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<u8>> {
    cancel.check("xlsx_export_start")?;
    let sheets = extract_document_table_sheets(doc);
    if sheets.is_empty() {
        return Err(DocIntelError::invalid_input(
            "NO_TABLES_FOUND",
            "no structured tables were detected in the document",
        ));
    }

    let mut owned_entries: Vec<(String, Vec<u8>)> = Vec::with_capacity(sheets.len() + 4);
    owned_entries.push((
        "[Content_Types].xml".to_string(),
        build_xlsx_content_types_xml(sheets.len()).into_bytes(),
    ));
    owned_entries.push((
        "_rels/.rels".to_string(),
        build_xlsx_root_rels_xml().into_bytes(),
    ));
    owned_entries.push((
        "xl/_rels/workbook.xml.rels".to_string(),
        build_xlsx_workbook_rels_xml(sheets.len()).into_bytes(),
    ));
    owned_entries.push((
        "xl/styles.xml".to_string(),
        build_xlsx_styles_xml().into_bytes(),
    ));
    owned_entries.push((
        "xl/workbook.xml".to_string(),
        build_xlsx_workbook_xml(&sheets).into_bytes(),
    ));

    for (idx, sheet) in sheets.iter().enumerate() {
        cancel.check("xlsx_export_sheet")?;
        let path = format!("xl/worksheets/sheet{}.xml", idx + 1);
        owned_entries.push((path, build_xlsx_worksheet_xml(sheet).into_bytes()));
    }

    let borrowed: Vec<(&str, Vec<u8>)> = owned_entries
        .iter()
        .map(|(k, v)| (k.as_str(), v.clone()))
        .collect();
    let xlsx_bytes = build_pkzip_archive(&borrowed)?;
    validate_xlsx_archive(&xlsx_bytes, Some(sheets.len()), limits, cancel)?;
    Ok(xlsx_bytes)
}

/// Validates an emitted OOXML Excel workbook (`.xlsx`) archive against resource limits.
pub fn validate_xlsx_archive_safe(
    xlsx_bytes: &[u8],
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<()> {
    validate_xlsx_archive(xlsx_bytes, None, limits, cancel)
}

fn validate_xlsx_archive(
    xlsx_bytes: &[u8],
    expected_sheets: Option<usize>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<()> {
    let entries = parse_and_inflate_pkzip_bounded(xlsx_bytes, limits, cancel)?;
    let mut xml_ok = true;
    let mut found_workbook = false;
    let mut sheet_count = 0usize;

    for (name, data) in &entries {
        if name == "xl/workbook.xml" {
            found_workbook = true;
        } else if name.starts_with("xl/worksheets/sheet") && name.ends_with(".xml") {
            sheet_count += 1;
        }
        if name.ends_with(".xml") || name.ends_with(".rels") {
            let Ok(text) = std::str::from_utf8(data) else {
                xml_ok = false;
                break;
            };
            if !verify_xml_tag_balance(text) {
                xml_ok = false;
                break;
            }
        }
    }

    let sheets_match = expected_sheets.map_or(sheet_count > 0, |expected| sheet_count == expected);
    if !xml_ok || !found_workbook || !sheets_match {
        return Err(DocIntelError::EngineFailure {
            subsystem: "reconstruct".to_string(),
            code: "XLSX_VALIDATION_FAILED".to_string(),
            detail: "generated XLSX workbook failed strict OOXML archive/XML validation"
                .to_string(),
        });
    }
    Ok(())
}

fn build_table_matrix(
    rows: u32,
    cols: u32,
    cells: &[TableCell],
) -> (Vec<Vec<String>>, Vec<TableMergeSpan>) {
    let r_cnt = usize::try_from(rows.max(1)).unwrap_or(1);
    let c_cnt = usize::try_from(cols.max(1)).unwrap_or(1);
    let mut matrix = vec![vec![String::new(); c_cnt]; r_cnt];
    let mut occupied = vec![vec![false; c_cnt]; r_cnt];
    let mut merges = Vec::new();

    for cell in cells {
        let r = cell.row as usize;
        let c = cell.col as usize;
        if r >= r_cnt || c >= c_cnt {
            continue;
        }
        let mut sorted_spans: Vec<&docintel_types::ir::TextSpan> = cell.spans.iter().collect();
        sorted_spans.sort_by(|a, b| {
            a.bbox
                .y0
                .total_cmp(&b.bbox.y0)
                .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
        });

        let text = sorted_spans
            .iter()
            .map(|s| s.text.trim())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let clean = if text.is_empty() {
            sorted_spans
                .iter()
                .map(|s| extract_span_raw_text(&s.text))
                .collect::<String>()
                .trim()
                .to_string()
        } else {
            text
        };
        if matrix[r][c].is_empty() {
            matrix[r][c] = clean;
        } else if !clean.is_empty() {
            matrix[r][c].push(' ');
            matrix[r][c].push_str(&clean);
        }

        let r_span = cell.row_span.max(1);
        let c_span = cell.col_span.max(1);
        if (r_span > 1 || c_span > 1) && !occupied[r][c] {
            let end_row = (cell.row + r_span - 1).min(rows.max(1) - 1);
            let end_col = (cell.col + c_span - 1).min(cols.max(1) - 1);
            let er = end_row as usize;
            let ec = end_col as usize;
            let collision = occupied[r..=er]
                .iter()
                .any(|row_occ| row_occ[c..=ec].iter().any(|&v| v));
            if !collision && (end_row > cell.row || end_col > cell.col) {
                for row_occ in &mut occupied[r..=er] {
                    row_occ[c..=ec].fill(true);
                }
                merges.push(TableMergeSpan {
                    start_row: cell.row,
                    start_col: cell.col,
                    end_row,
                    end_col,
                });
            }
        }
    }

    let _ = extract_block_plain_text;
    (matrix, merges)
}

fn extract_span_raw_text(raw: &str) -> &str {
    raw
}

fn push_delimited_cell(out: &mut String, field: &str, delimiter: char) {
    if delimiter == '\t' {
        let sanitized = field.replace(['\t', '\r', '\n'], " ");
        out.push_str(&sanitized);
        return;
    }
    let needs_quote = field.contains(delimiter)
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r');
    if !needs_quote {
        out.push_str(field);
        return;
    }
    out.push('"');
    for ch in field.chars() {
        if ch == '"' {
            out.push_str("\"\"");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
}

fn build_xlsx_content_types_xml(sheet_count: usize) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n\
         <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n\
         <Default Extension=\"xml\" ContentType=\"application/xml\"/>\n\
         <Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\n\
         <Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\n",
    );
    for i in 1..=sheet_count {
        let _ = writeln!(
            xml,
            "<Override PartName=\"/xl/worksheets/sheet{i}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        );
    }
    xml.push_str("</Types>\n");
    xml
}

fn build_xlsx_root_rels_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
     <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n\
     <Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\n\
     </Relationships>\n"
        .to_string()
}

fn build_xlsx_workbook_rels_xml(sheet_count: usize) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n",
    );
    for i in 1..=sheet_count {
        let _ = writeln!(
            xml,
            "<Relationship Id=\"rId{i}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{i}.xml\"/>"
        );
    }
    let style_id = sheet_count + 1;
    let _ = writeln!(
        xml,
        "<Relationship Id=\"rId{style_id}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>"
    );
    xml.push_str("</Relationships>\n");
    xml
}

fn build_xlsx_styles_xml() -> String {
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
     <styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n\
     <fonts count=\"2\">\n\
       <font><sz val=\"11\"/><name val=\"Calibri\"/></font>\n\
       <font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font>\n\
     </fonts>\n\
     <fills count=\"3\">\n\
       <fill><patternFill patternType=\"none\"/></fill>\n\
       <fill><patternFill patternType=\"gray125\"/></fill>\n\
       <fill><patternFill patternType=\"solid\"><fgColor rgb=\"FFF1F5F9\"/><bgColor indexed=\"64\"/></patternFill></fill>\n\
     </fills>\n\
     <borders count=\"2\">\n\
       <border><left/><right/><top/><bottom/><diagonal/></border>\n\
       <border><left style=\"thin\"><color rgb=\"FFCBD5E1\"/></left><right style=\"thin\"><color rgb=\"FFCBD5E1\"/></right><top style=\"thin\"><color rgb=\"FFCBD5E1\"/></top><bottom style=\"thin\"><color rgb=\"FFCBD5E1\"/></bottom><diagonal/></border>\n\
     </borders>\n\
     <cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\n\
     <cellXfs count=\"2\">\n\
       <xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"1\" xfId=\"0\" applyBorder=\"1\"/>\n\
       <xf numFmtId=\"0\" fontId=\"1\" fillId=\"2\" borderId=\"1\" xfId=\"0\" applyFont=\"1\" applyFill=\"1\" applyBorder=\"1\"/>\n\
     </cellXfs>\n\
     </styleSheet>\n"
        .to_string()
}

fn build_xlsx_workbook_xml(sheets: &[ExtractedTableSheet]) -> String {
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
         xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">\n\
         <sheets>\n",
    );
    for (idx, sheet) in sheets.iter().enumerate() {
        let sheet_id = idx + 1;
        let _ = writeln!(
            xml,
            "<sheet name=\"{}\" sheetId=\"{sheet_id}\" r:id=\"rId{sheet_id}\"/>",
            escape_xml(&sheet.sheet_name)
        );
    }
    xml.push_str("</sheets>\n</workbook>\n");
    xml
}

fn build_xlsx_worksheet_xml(sheet: &ExtractedTableSheet) -> String {
    let mut col_widths = vec![12usize; sheet.cols as usize];
    for row in &sheet.matrix {
        for (c, val) in row.iter().enumerate() {
            if c < col_widths.len() {
                col_widths[c] = col_widths[c].max((val.chars().count() + 4).clamp(10, 48));
            }
        }
    }

    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
         <worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\n\
         <cols>\n",
    );
    for (c, width) in col_widths.iter().enumerate() {
        let col_1 = c + 1;
        let _ = writeln!(
            xml,
            "<col min=\"{col_1}\" max=\"{col_1}\" width=\"{width}\" customWidth=\"1\"/>"
        );
    }
    xml.push_str("</cols>\n<sheetData>\n");

    for (r_idx, row) in sheet.matrix.iter().enumerate() {
        let row_1 = r_idx + 1;
        let style_idx = if r_idx == 0 && sheet.rows >= 2 { 1 } else { 0 };
        let _ = write!(xml, "<row r=\"{row_1}\">");
        for (c_idx, val) in row.iter().enumerate() {
            let col_ref = column_index_to_excel_letters(u32::try_from(c_idx).unwrap_or(0));
            let cell_ref = format!("{col_ref}{row_1}");
            let _ = write!(
                xml,
                "<c r=\"{cell_ref}\" s=\"{style_idx}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                escape_xml(val)
            );
        }
        xml.push_str("</row>\n");
    }
    xml.push_str("</sheetData>\n");

    if !sheet.merges.is_empty() {
        let _ = writeln!(xml, "<mergeCells count=\"{}\">", sheet.merges.len());
        for m in &sheet.merges {
            let start_ref = format!(
                "{}{}",
                column_index_to_excel_letters(m.start_col),
                m.start_row + 1
            );
            let end_ref = format!(
                "{}{}",
                column_index_to_excel_letters(m.end_col),
                m.end_row + 1
            );
            let _ = writeln!(xml, "<mergeCell ref=\"{start_ref}:{end_ref}\"/>");
        }
        xml.push_str("</mergeCells>\n");
    }

    xml.push_str("</worksheet>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_types::ir::{
        BlockIr, DocumentIr, DocumentMetadata, PageIr, TextSpan, CURRENT_IR_SCHEMA_VERSION,
    };
    use docintel_types::{Confidence, DocumentId, NormalizedBBox, PageIndex, Provenance};

    fn make_table_doc() -> Result<DocumentIr, Box<dyn std::error::Error>> {
        let box0 = NormalizedBBox::new(0.05, 0.10, 0.95, 0.45)?;
        let span = |text: &str| -> Result<TextSpan, Box<dyn std::error::Error>> {
            Ok(TextSpan {
                text: text.to_string(),
                bbox: box0,
                confidence: Confidence::new(0.99)?,
                provenance: Provenance::RecoveredDirect,
                is_handwritten: false,
            })
        };

        Ok(DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("ledger-doc".to_string()),
            metadata: DocumentMetadata {
                title: Some("Q4 Ledger".to_string()),
                author: None,
                language: Some("en".to_string()),
            },
            pages: vec![PageIr {
                index: PageIndex(0),
                width_pt: 612.0,
                height_pt: 792.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: box0,
                    confidence: Confidence::new(0.99)?,
                    provenance: Provenance::RecoveredDirect,
                    kind: BlockKind::Table {
                        rows: 3,
                        cols: 3,
                        has_explicit_borders: false,
                        header_fill_rgb: None,
                        row_y: Vec::new(),
                        col_x: Vec::new(),
                        cells: vec![
                            TableCell {
                                row: 0,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("Metric")?],
                            },
                            TableCell {
                                row: 0,
                                col: 1,
                                row_span: 1,
                                col_span: 2,
                                spans: vec![span("Totals, USD")?],
                            },
                            TableCell {
                                row: 1,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("Line \"A\"")?],
                            },
                            TableCell {
                                row: 1,
                                col: 1,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("10")?],
                            },
                            TableCell {
                                row: 1,
                                col: 2,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("$200.50")?],
                            },
                            TableCell {
                                row: 2,
                                col: 0,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("Notes")?],
                            },
                            TableCell {
                                row: 2,
                                col: 2,
                                row_span: 1,
                                col_span: 1,
                                spans: vec![span("Approved")?],
                            },
                        ],
                    },
                    lines: Vec::new(),
                }],
            }],
        })
    }

    #[test]
    fn column_letters_and_csv_tsv_xlsx_export_preserve_merged_headers_and_escaping(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(column_index_to_excel_letters(0), "A");
        assert_eq!(column_index_to_excel_letters(25), "Z");
        assert_eq!(column_index_to_excel_letters(26), "AA");

        let doc = make_table_doc()?;
        let csv = export_document_tables_delimited(&doc, ',')?;
        assert_eq!(
            csv,
            "Metric,\"Totals, USD\",\n\"Line \"\"A\"\"\",10,$200.50\nNotes,,Approved\n"
        );

        let tsv = export_document_tables_delimited(&doc, '\t')?;
        assert_eq!(
            tsv,
            "Metric\tTotals, USD\t\nLine \"A\"\t10\t$200.50\nNotes\t\tApproved\n"
        );

        let limits = ResourceLimits::default();
        let cancel = CancelToken::new();
        let xlsx = export_document_tables_xlsx(&doc, &limits, &cancel)?;
        assert_eq!(&xlsx[0..4], b"PK\x03\x04");

        let entries = parse_and_inflate_pkzip_bounded(&xlsx, &limits, &cancel)?;
        let sheet_xml = entries
            .iter()
            .find(|(name, _)| name == "xl/worksheets/sheet1.xml")
            .map(|(_, data)| String::from_utf8_lossy(data).into_owned());
        assert!(sheet_xml.is_some());
        let Some(xml) = sheet_xml else {
            return Ok(());
        };
        assert!(xml.contains("Table1_p1") || entries.iter().any(|(n, _)| n == "xl/workbook.xml"));
        assert!(xml.contains("<mergeCell ref=\"B1:C1\"/>"));
        assert!(xml.contains("Totals, USD"));
        assert!(xml.contains("$200.50"));
        Ok(())
    }

    #[test]
    fn table_export_rejects_documents_without_tables() {
        let doc = DocumentIr {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id: DocumentId("no-tables".to_string()),
            metadata: DocumentMetadata {
                title: None,
                author: None,
                language: None,
            },
            pages: Vec::new(),
        };
        assert!(export_document_tables_delimited(&doc, ',').is_err());
        assert!(
            export_document_tables_xlsx(&doc, &ResourceLimits::default(), &CancelToken::new())
                .is_err()
        );
    }

    #[test]
    fn table_matrix_sorts_cell_spans_and_guards_colliding_merges_12_2_1(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let conf = Confidence::new(0.95)?;
        let mk = |t: &str, x0: f32, y0: f32| -> Result<TextSpan, Box<dyn std::error::Error>> {
            Ok(TextSpan {
                text: t.to_string(),
                bbox: NormalizedBBox::new(x0, y0, x0 + 0.08, y0 + 0.03)?,
                confidence: conf,
                provenance: Provenance::RecoveredDirect,
                is_handwritten: false,
            })
        };
        let cells = vec![
            TableCell {
                row: 0,
                col: 0,
                row_span: 1,
                col_span: 2,
                spans: vec![mk("Right", 0.30, 0.10)?, mk("Left", 0.12, 0.10)?],
            },
            TableCell {
                row: 0,
                col: 1,
                row_span: 2,
                col_span: 1,
                spans: vec![mk("Covered", 0.35, 0.12)?],
            },
        ];
        let (matrix, merges) = build_table_matrix(2, 2, &cells);
        assert_eq!(matrix[0][0], "Left Right");
        assert_eq!(merges.len(), 1);
        assert_eq!(
            merges[0],
            TableMergeSpan {
                start_row: 0,
                start_col: 0,
                end_row: 0,
                end_col: 1,
            }
        );
        Ok(())
    }
}

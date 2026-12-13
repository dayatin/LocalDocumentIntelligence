//! Canonical provenance-aware Document Intermediate Representation (`ADR-008`).

use serde::{Deserialize, Serialize};

use crate::geometry::{Confidence, NormalizedBBox, Provenance};

/// Current schema version for serialized [`DocumentIr`] payloads.
pub const CURRENT_IR_SCHEMA_VERSION: u32 = 1;

/// Unique local document identifier.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DocumentId(pub String);

/// Zero-based page index within a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PageIndex(pub u32);

/// Document-level metadata extracted or edited locally.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentMetadata {
    /// Optional document title.
    pub title: Option<String>,
    /// Optional author field.
    pub author: Option<String>,
    /// Optional primary BCP-47 language tag (e.g. `en`, `de`, `ja`).
    pub language: Option<String>,
}

/// Atomic text span with bounding box, confidence, and provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    /// Recognized or extracted UTF-8 text.
    pub text: String,
    /// Normalized page coordinates.
    pub bbox: NormalizedBBox,
    /// Calibrated confidence score.
    pub confidence: Confidence,
    /// Recovery vs. inference provenance.
    pub provenance: Provenance,
    /// Explicit flag for handwriting or ambiguous glyphs.
    pub is_handwritten: bool,
}

/// Single cell within a recognized table block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TableCell {
    /// Zero-based row index.
    pub row: u32,
    /// Zero-based column index.
    pub col: u32,
    /// Vertical row span (>= 1).
    pub row_span: u32,
    /// Horizontal column span (>= 1).
    pub col_span: u32,
    /// Text spans contained in this cell.
    pub spans: Vec<TextSpan>,
}

/// Semantic kind of a reconstructed document block.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum BlockKind {
    /// Section heading with level `1..=6`.
    Heading {
        /// Heading level (`1..=6`).
        level: u8,
        /// Spans forming the heading text.
        spans: Vec<TextSpan>,
    },
    /// Standard body paragraph.
    Paragraph {
        /// Spans forming the paragraph.
        spans: Vec<TextSpan>,
    },
    /// Ordered or unordered list item.
    ListItem {
        /// Whether the list is numbered.
        ordered: bool,
        /// Spans forming the list item.
        spans: Vec<TextSpan>,
    },
    /// Structured table.
    Table {
        /// Number of rows.
        rows: u32,
        /// Number of columns.
        cols: u32,
        /// Populated cells.
        cells: Vec<TableCell>,
    },
    /// Mathematical expression or technical formula.
    Formula {
        /// Reconstructed LaTeX representation.
        latex: String,
    },
    /// Embedded raster figure or diagram referencing local blob store hash.
    Figure {
        /// Content-addressed local blob reference.
        blob_ref: String,
    },
    /// Running page header or footer.
    HeaderFooter {
        /// `true` for header, `false` for footer.
        is_header: bool,
        /// Spans forming header/footer text.
        spans: Vec<TextSpan>,
    },
}

/// Top-level semantic block positioned on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockIr {
    /// Reading-order index within the page.
    pub reading_order: u32,
    /// Normalized bounding box on the page.
    pub bbox: NormalizedBBox,
    /// Aggregate block confidence.
    pub confidence: Confidence,
    /// Recovery vs. inference provenance.
    pub provenance: Provenance,
    /// Semantic payload.
    pub kind: BlockKind,
}

/// Canonical representation of a single page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageIr {
    /// Zero-based page index.
    pub index: PageIndex,
    /// Page width in PDF points (`1/72` inch).
    pub width_pt: f32,
    /// Page height in PDF points (`1/72` inch).
    pub height_pt: f32,
    /// Page clockwise rotation in degrees (`0`, `90`, `180`, `270`).
    pub rotation_deg: u16,
    /// Ordered semantic blocks on this page.
    pub blocks: Vec<BlockIr>,
}

/// Canonical representation of a complete multi-page document.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DocumentIr {
    /// Schema version (`CURRENT_IR_SCHEMA_VERSION`).
    pub schema_version: u32,
    /// Local document identifier.
    pub doc_id: DocumentId,
    /// Document metadata.
    pub metadata: DocumentMetadata,
    /// Ordered pages.
    pub pages: Vec<PageIr>,
}

impl DocumentIr {
    /// Creates an empty [`DocumentIr`] stamped with [`CURRENT_IR_SCHEMA_VERSION`].
    pub fn new(doc_id: DocumentId, metadata: DocumentMetadata) -> Self {
        Self {
            schema_version: CURRENT_IR_SCHEMA_VERSION,
            doc_id,
            metadata,
            pages: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn document_ir_round_trips_through_json_with_provenance() {
        let bbox = NormalizedBBox::new(0.1, 0.1, 0.9, 0.2);
        let conf = Confidence::new(0.94);
        assert!(bbox.is_ok() && conf.is_ok());

        if let (Ok(b), Ok(c)) = (bbox, conf) {
            let mut doc = DocumentIr::new(
                DocumentId("doc-001".to_string()),
                DocumentMetadata {
                    title: Some("Sample".to_string()),
                    author: None,
                    language: Some("en".to_string()),
                },
            );
            doc.pages.push(PageIr {
                index: PageIndex(0),
                width_pt: 595.0,
                height_pt: 842.0,
                rotation_deg: 0,
                blocks: vec![BlockIr {
                    reading_order: 0,
                    bbox: b,
                    confidence: c,
                    provenance: Provenance::RecoveredOcr,
                    kind: BlockKind::Paragraph {
                        spans: vec![TextSpan {
                            text: "Local-first document intelligence".to_string(),
                            bbox: b,
                            confidence: c,
                            provenance: Provenance::RecoveredOcr,
                            is_handwritten: false,
                        }],
                    },
                }],
            });

            let encoded = serde_json::to_string(&doc);
            assert!(encoded.is_ok());
            if let Ok(json) = encoded {
                let decoded: Result<DocumentIr, _> = serde_json::from_str(&json);
                assert_eq!(decoded.ok(), Some(doc));
            }
        }
    }
}

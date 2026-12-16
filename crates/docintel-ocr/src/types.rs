//! Canonical OCR output types, execution options, and calibrated uncertainty models (`REQ-OCR-001`, `ADR-005`).

use crate::handwriting::UncertaintyReport;
use crate::math::ExtractedFormula;
use crate::table::ExtractedTable;
use docintel_ai::ExecutionProviderPref;
use docintel_types::{
    Confidence, DocIntelError, DocIntelResult, NormalizedBBox, PageGeometryTransform, PageIndex,
    Provenance,
};
use serde::{Deserialize, Serialize};

/// OCR execution backend selection preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcrBackendKind {
    /// Automatically prefer PaddleOCR ONNX via `OrtRuntime` with fallback support.
    Auto,
    /// Require PaddleOCR ONNX models running through `docintel-ai`.
    PaddleOnnx,
    /// Optional local Tesseract fallback engine (`4.2+`).
    TesseractFallback,
}

/// Configuration for local OCR page recognition (`OcrEngine::recognize_page`).
#[derive(Debug, Clone, PartialEq)]
pub struct OcrOptions {
    /// Preferred BCP-47 / ISO-639 language or script identifiers (e.g., `"en"`, `"ch"`, `"ja"`).
    pub languages: Vec<String>,
    /// Backend preference (`Auto` default).
    pub backend: OcrBackendKind,
    /// Hardware execution provider preference forwarded to `docintel-ai`.
    pub ep_pref: ExecutionProviderPref,
    /// Words with confidence strictly below this threshold (`0.0..=1.0`, default `0.70`)
    /// are explicitly marked `uncertain = true` and never silently trusted.
    pub uncertainty_threshold: f32,
    /// Enable angle/orientation classification prior to recognition (`default true`).
    pub detect_orientation: bool,
    /// Emit `handwriting_suspected` flags when irregular stroke variance or low rec confidence occurs.
    pub flag_handwriting: bool,
    /// Optional maximum detector input long side (`32..=2048`, default `960`).
    pub max_det_side_px: u32,
}

impl Default for OcrOptions {
    fn default() -> Self {
        Self {
            languages: vec!["en".to_string()],
            backend: OcrBackendKind::Auto,
            ep_pref: ExecutionProviderPref::Auto,
            uncertainty_threshold: 0.70,
            detect_orientation: true,
            flag_handwriting: true,
            max_det_side_px: 1280,
        }
    }
}

impl OcrOptions {
    /// Validates caller-supplied OCR configuration bounds.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.languages.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OCR_LANGUAGES",
                "at least one OCR language tag is required",
            ));
        }
        for lang in &self.languages {
            let trimmed = lang.trim();
            if trimmed.is_empty()
                || trimmed.len() > 32
                || !trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(DocIntelError::invalid_input(
                    "INVALID_LANGUAGE_TAG",
                    "language tags must be non-empty ASCII alphanumeric/hyphen identifiers",
                ));
            }
        }
        if !self.uncertainty_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_UNCERTAINTY_THRESHOLD",
                "uncertainty_threshold must be finite and within 0.0..=1.0",
            ));
        }
        if self.max_det_side_px < 32 || self.max_det_side_px > 2_048 {
            return Err(DocIntelError::invalid_input(
                "INVALID_DET_SIDE_PX",
                "max_det_side_px must be within 32..=2048",
            ));
        }
        Ok(())
    }
}

/// Recognized atomic word span with normalized page box and calibrated uncertainty metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrWord {
    /// Recognized UTF-8 token text (never synthesized when blank).
    pub text: String,
    /// Normalized page coordinates (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Calibrated recognition confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Explicit low-confidence uncertainty flag (`confidence < options.uncertainty_threshold`).
    pub uncertain: bool,
    /// Explicit advisory flag indicating possible handwritten or degraded glyph shapes.
    pub handwriting_suspected: bool,
    /// Recovery provenance (`Provenance::RecoveredOcr`).
    pub provenance: Provenance,
}

/// Visual line grouping of ordered [`OcrWord`] tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrLine {
    /// Joined line string.
    pub text: String,
    /// Constituent recognized words in reading order.
    pub words: Vec<OcrWord>,
    /// Line bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Aggregate line confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Zero-based sequential reading order index within its parent block/page.
    pub reading_order: u32,
    /// True if any constituent word is flagged `uncertain`.
    pub uncertain: bool,
}

/// Semantic category assigned to an [`OcrBlock`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcrBlockKind {
    /// Standard body text paragraph.
    Text,
    /// Heading / section title.
    Heading,
    /// Bulleted or numbered list entry.
    ListItem,
    /// Table cell region.
    TableCell,
    /// Mathematical expression block.
    Formula,
    /// Figure caption.
    Caption,
}

/// Logical document block composed of ordered [`OcrLine`] entries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrBlock {
    /// Deterministic block identifier (`"blk_0"`).
    pub block_id: String,
    /// Structural block category.
    pub kind: OcrBlockKind,
    /// Ordered text lines inside this block.
    pub lines: Vec<OcrLine>,
    /// Block bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Mean confidence across block lines (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Global reading-order sequence index across the page.
    pub reading_order: u32,
    /// Estimated zero-based column index (`0` for single-column or left column).
    pub column_index: u32,
}

/// Complete page-level OCR recognition output returned by [`crate::OcrEngine::recognize_page`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageOcrResult {
    /// Zero-based page index (`PageIndex(0)` for standalone images).
    pub page_index: PageIndex,
    /// Engine identifier (`"paddle_ort_v1"`).
    pub engine_id: String,
    /// Language pack IDs applied during this recognition pass.
    pub languages_applied: Vec<String>,
    /// Full page text assembled in reading order.
    pub full_text: String,
    /// Structured page blocks in reading order.
    pub blocks: Vec<OcrBlock>,
    /// Extracted structured tables (`REQ-OCR-005`).
    #[serde(default)]
    pub tables: Vec<ExtractedTable>,
    /// Extracted mathematical expressions and LaTeX formulas (`REQ-OCR-006`).
    #[serde(default)]
    pub formulas: Vec<ExtractedFormula>,
    /// Mean word-level confidence across recognized words (`1.0` if blank page).
    pub mean_confidence: Confidence,
    /// Count of words marked uncertain (`uncertain == true`).
    pub uncertain_word_count: u32,
    /// Count of words flagged `handwriting_suspected == true` (`REQ-OCR-007`).
    #[serde(default)]
    pub handwritten_word_count: u32,
    /// Page-level structured uncertainty & anti-fabrication summary (`REQ-OCR-007`).
    #[serde(default)]
    pub uncertainty_report: UncertaintyReport,
    /// Total inference + pre/post latency (ms).
    pub elapsed_ms: f64,
    /// Provenance marker (`Provenance::RecoveredOcr`).
    pub provenance: Provenance,
}

/// Raw DBNet oriented polygon (`quad`) diagnostic entry (`10.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticPolygonRegion {
    /// Four clockwise corner points `[x, y]` in `[0.0..=1.0]`.
    pub polygon_norm: [[f32; 2]; 4],
    /// Axis-aligned normalized bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Mean core foreground probability (`0.0..=1.0`).
    pub score: f32,
    /// Oriented major-axis angle in degrees.
    pub angle_deg: f32,
}

/// Semantic layout block region captured during OCR diagnostics (`10.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticLayoutRegion {
    /// Block identifier (`"blk_0"`).
    pub block_id: String,
    /// Block kind (`"Text"`, `"Heading"`, `"ListItem"`, `"TableCell"`, `"Formula"`, `"Caption"`, etc.).
    pub kind: String,
    /// Block bounds in reported coordinate space.
    pub bbox: NormalizedBBox,
    /// Mean confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Sequential reading order.
    pub reading_order: u32,
    /// Column index.
    pub column_index: u32,
    /// Constituent line count.
    pub line_count: usize,
}

/// Visual overlay box emitted by pipeline diagnostics for Inspector/Overlay alignment checks (`10.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticOverlayBox {
    /// Display label (`"#1"`, `"det_0"`, etc.).
    pub label: String,
    /// Overlay role (`"dbnet_polygon"`, `"ocr_line"`, `"layout_block"`, `"table"`, `"formula"`).
    pub role: String,
    /// Sequential reading order.
    pub reading_order: u32,
    /// Normalized bounds (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom (`0.0..=1.0`).
    pub y1: f32,
    /// Confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Redacted preview label/tag (never PII).
    pub tag: String,
}

/// Comprehensive OCR pipeline diagnostic payload for coordinate verification & debugging (`Stage 10.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrPipelineDiagnostics {
    /// Diagnostic schema version (`1`).
    pub schema_version: u32,
    /// Zero-based inspected page index.
    pub page_index: PageIndex,
    /// Coordinate frame used by all reported boxes (`"post_deskew_pre_crop_norm"` or `"source_norm"`).
    pub coordinate_space: String,
    /// Complete forward/inverse rotation, deskew, and crop/perspective matrices.
    pub geometry_transform: Option<PageGeometryTransform>,
    /// Worst-case round-trip pixel error across `source <-> post_deskew <-> crop`.
    pub round_trip_max_error_px: f64,
    /// Ordered preprocessing stage names executed before OCR.
    pub preprocessing_stages: Vec<String>,
    /// Raw DBNet detected text polygons transformed into `coordinate_space`.
    pub dbnet_polygons: Vec<DiagnosticPolygonRegion>,
    /// Layout-clustered blocks in `coordinate_space`.
    pub layout_regions: Vec<DiagnosticLayoutRegion>,
    /// Combined visual overlays (`dbnet_polygon`, `ocr_line`, `layout_block`, `table`, `formula`).
    pub visual_overlays: Vec<DiagnosticOverlayBox>,
    /// Canonical `DocumentIr` / `PageIr` serialized JSON snapshot (optional).
    pub document_ir_snapshot_json: Option<String>,
    /// Advisory diagnostics / fallback warnings.
    pub warnings: Vec<String>,
}

impl OcrPipelineDiagnostics {
    /// Serializes this diagnostic report to deterministic pretty JSON.
    pub fn to_json_pretty(&self) -> DocIntelResult<String> {
        serde_json::to_string_pretty(self).map_err(|err| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "OCR_DIAG_JSON_SERIALIZE".to_string(),
            detail: err.to_string(),
        })
    }
}

//! Optional offline ONNX document layout detector (`PP-DocLayout` / `PP-PicoDet` Apache-2.0)
//! complementing geometric diagram, table, caption, and signature isolation (`6.1.1`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use crate::types::{OcrBlock, OcrBlockKind};
use docintel_ai::{
    ExecutionProviderPref, InferenceRuntime, SessionId, TensorMap, TensorValue, VerifiedModelRef,
};
use docintel_image::{scale_document_image, ImageBuffer, ScalingConfig};
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, NormalizedBBox, ResourceLimits};
use serde::{Deserialize, Serialize};

/// Canonical document region class predicted by an offline ONNX layout model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayoutRegionClass {
    /// Body paragraph or text block.
    Text,
    /// Document or top-level section title/heading.
    Title,
    /// Subsection heading / paragraph title.
    Subheading,
    /// Bulleted or numbered list block.
    List,
    /// Structured table region.
    Table,
    /// Embedded photograph or general visual figure.
    Figure,
    /// Technical diagram, flowchart, schematic, or Venn diagram.
    Diagram,
    /// Data chart, bar/line plot, or graph.
    Chart,
    /// Figure or table caption.
    Caption,
    /// Display mathematical equation/formula.
    Formula,
    /// Running page header or footer (combined class).
    HeaderFooter,
    /// Running top page header.
    Header,
    /// Running bottom page footer.
    Footer,
    /// Marginal sidebar / aside / callout box.
    Sidebar,
    /// Handwritten signature or stamp.
    Signature,
}

impl LayoutRegionClass {
    /// Maps standard `PubLayNet`, `CDLA`, `PP-DocLayout`, or `DocLayout-YOLO` integer class IDs.
    #[must_use]
    pub const fn from_class_id(class_id: i64) -> Option<Self> {
        match class_id {
            0 => Some(Self::Text),
            1 => Some(Self::Title),
            2 => Some(Self::List),
            3 => Some(Self::Table),
            4 => Some(Self::Figure),
            5 => Some(Self::Caption),
            6 => Some(Self::HeaderFooter),
            7 => Some(Self::Formula),
            8 => Some(Self::Signature),
            9 => Some(Self::Subheading),
            10 => Some(Self::Diagram),
            11 => Some(Self::Chart),
            12 => Some(Self::Header),
            13 => Some(Self::Footer),
            14 => Some(Self::Sidebar),
            _ => None,
        }
    }

    /// Maps label names from `PP-DocLayout`, `DocLayout-YOLO` (`DocStructBench`), and `PubLayNet`.
    #[must_use]
    pub fn from_label_name(label: &str) -> Option<Self> {
        let norm = label.trim().to_ascii_lowercase().replace(['-', ' '], "_");
        match norm.as_str() {
            "text" | "plain_text" | "paragraph" | "body" | "abstract" => Some(Self::Text),
            "title" | "doc_title" | "heading" => Some(Self::Title),
            "paragraph_title" | "sub_title" | "subtitle" | "subheading" | "section_title" => {
                Some(Self::Subheading)
            }
            "list" | "list_item" | "reference" | "bibliography" => Some(Self::List),
            "table" => Some(Self::Table),
            "figure" | "image" | "photo" | "illustration" => Some(Self::Figure),
            "diagram" | "flowchart" | "schematic" => Some(Self::Diagram),
            "chart" | "plot" | "graph" => Some(Self::Chart),
            "caption" | "figure_caption" | "table_caption" | "table_footnote" => {
                Some(Self::Caption)
            }
            "header_footer" | "page_number" => Some(Self::HeaderFooter),
            "header" | "running_header" => Some(Self::Header),
            "footer" | "running_footer" | "footnote" => Some(Self::Footer),
            "sidebar" | "aside" | "aside_text" | "margin_note" | "callout" => Some(Self::Sidebar),
            "formula" | "equation" | "isolate_formula" | "display_formula" => Some(Self::Formula),
            "signature" | "seal" | "stamp" => Some(Self::Signature),
            _ => None,
        }
    }

    /// Returns `true` when this class represents a raster visual asset (`Figure`, `Diagram`, `Chart`, `Signature`).
    #[must_use]
    pub const fn is_visual_asset(self) -> bool {
        matches!(
            self,
            Self::Figure | Self::Diagram | Self::Chart | Self::Signature
        )
    }

    /// Returns `true` for heading levels (`Title` or `Subheading`).
    #[must_use]
    pub const fn is_heading(self) -> bool {
        matches!(self, Self::Title | Self::Subheading)
    }

    /// Returns `true` for page header/footer chrome classes.
    #[must_use]
    pub const fn is_header_footer(self) -> bool {
        matches!(self, Self::HeaderFooter | Self::Header | Self::Footer)
    }
}

/// Builds a checkpoint-specific class ID lookup table from ordered label file lines.
#[must_use]
pub fn build_class_map_from_labels(labels: &[String]) -> HashMap<i64, LayoutRegionClass> {
    let mut map = HashMap::new();
    for (idx, label) in labels.iter().enumerate() {
        if let Some(cls) = LayoutRegionClass::from_label_name(label) {
            if let Ok(key) = i64::try_from(idx) {
                map.insert(key, cls);
            }
        }
    }
    map
}

/// One detected document layout region with normalized coordinates and score (`6.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DetectedLayoutRegion {
    /// Semantic region class predicted by the layout detector.
    pub class_kind: LayoutRegionClass,
    /// Normalized `[0.0..=1.0]` bounding box on the page.
    pub bbox: NormalizedBBox,
    /// Detector confidence score (`0.0..=1.0`).
    pub confidence: f32,
}

/// Configuration for [`OnnxLayoutDetector`] preprocessing and post-filtering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutDetectorConfig {
    /// Target model input width in pixels (`default 800`).
    pub input_width: u32,
    /// Target model input height in pixels (`default 800`).
    pub input_height: u32,
    /// Minimum detection score threshold (`0.05..=0.99`, default `0.45`).
    pub score_threshold: f32,
    /// Same-class IoU suppression threshold (`0.10..=0.95`, default `0.45`).
    pub nms_iou_threshold: f32,
    /// Maximum returned regions per page (`1..=512`, default `128`).
    pub max_regions: usize,
}

impl Default for LayoutDetectorConfig {
    fn default() -> Self {
        Self {
            input_width: 800,
            input_height: 800,
            score_threshold: 0.45,
            nms_iou_threshold: 0.45,
            max_regions: 128,
        }
    }
}

impl LayoutDetectorConfig {
    /// Validates layout detector thresholds before running inference.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.input_width < 64 || self.input_height < 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_INPUT_DIMS",
                "layout detector input dimensions must be >= 64x64",
            ));
        }
        if !self.score_threshold.is_finite() || !(0.05..=0.99).contains(&self.score_threshold) {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_SCORE_THRESH",
                "score_threshold must be within 0.05..=0.99",
            ));
        }
        if !self.nms_iou_threshold.is_finite() || !(0.10..=0.95).contains(&self.nms_iou_threshold) {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_NMS_IOU",
                "nms_iou_threshold must be within 0.10..=0.95",
            ));
        }
        if self.max_regions == 0 || self.max_regions > 512 {
            return Err(DocIntelError::invalid_input(
                "INVALID_LAYOUT_MAX_REGIONS",
                "max_regions must be within 1..=512",
            ));
        }
        Ok(())
    }
}

/// Optional offline ONNX document layout detector backed by `docintel_ai::InferenceRuntime` (`6.1.1`).
pub struct OnnxLayoutDetector {
    runtime: Arc<dyn InferenceRuntime>,
    session_id: SessionId,
    input_name: String,
    class_map: HashMap<i64, LayoutRegionClass>,
    config: LayoutDetectorConfig,
    limits: ResourceLimits,
}

impl OnnxLayoutDetector {
    /// Loads a verified ONNX layout model from `onnx_path` into `runtime`.
    pub fn from_file(
        runtime: Arc<dyn InferenceRuntime>,
        onnx_path: &Path,
        input_name: impl Into<String>,
        config: LayoutDetectorConfig,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        config.validate()?;
        let model_ref = VerifiedModelRef {
            model_id: "pp_doclayout_local".to_string(),
            version: "1.0.0".to_string(),
            model_path: onnx_path.to_path_buf(),
            expected_sha256: None,
            model_tier: None,
        };
        let session_id = runtime.load_session(&model_ref, ExecutionProviderPref::Auto)?;
        Ok(Self {
            runtime,
            session_id,
            input_name: input_name.into(),
            class_map: HashMap::new(),
            config,
            limits,
        })
    }

    /// Loads a layout ONNX model from raw bytes into `runtime` via an app-private RAII temp file.
    pub fn from_onnx_bytes(
        runtime: Arc<dyn InferenceRuntime>,
        model_id: impl Into<String>,
        onnx_bytes: &[u8],
        input_name: impl Into<String>,
        config: LayoutDetectorConfig,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        config.validate()?;
        struct TempOnnxGuard(std::path::PathBuf);
        impl Drop for TempOnnxGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let guard_path = std::env::temp_dir().join(format!(
            "docintel_layout_{}_{}.onnx",
            std::process::id(),
            onnx_bytes.len()
        ));
        std::fs::write(&guard_path, onnx_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("LAYOUT_TMP_WRITE_{:?}", err.kind()),
        })?;
        let _guard = TempOnnxGuard(guard_path.clone());
        let model_ref = VerifiedModelRef {
            model_id: model_id.into(),
            version: "1.0.0".to_string(),
            model_path: guard_path,
            expected_sha256: None,
            model_tier: None,
        };
        let session_id = runtime.load_session(&model_ref, ExecutionProviderPref::Auto)?;
        Ok(Self {
            runtime,
            session_id,
            input_name: input_name.into(),
            class_map: HashMap::new(),
            config,
            limits,
        })
    }

    /// Overrides the integer-to-[`LayoutRegionClass`] label map for custom layout checkpoints.
    #[must_use]
    pub fn with_class_map(mut self, class_map: HashMap<i64, LayoutRegionClass>) -> Self {
        self.class_map = class_map;
        self
    }

    /// Executes local ONNX layout detection on `page_img` and returns NMS-filtered regions.
    pub fn detect_layout(
        &self,
        page_img: &ImageBuffer,
        cancel: &CancelToken,
    ) -> DocIntelResult<Vec<DetectedLayoutRegion>> {
        cancel.check("layout_detect_start")?;
        self.limits
            .validate_image_dimensions(page_img.width, page_img.height)?;

        let resized = if page_img.width == self.config.input_width
            && page_img.height == self.config.input_height
        {
            page_img.clone()
        } else {
            scale_document_image(
                page_img,
                &ScalingConfig::lanczos3(self.config.input_width, self.config.input_height),
                &self.limits,
                cancel,
            )?
            .image
        };

        let tensor = crate::image_to_imagenet_nchw(&resized)?;
        let mut inputs = TensorMap::new();
        inputs.insert(self.input_name.clone(), tensor);

        cancel.check("layout_detect_infer")?;
        let outputs = self.runtime.run(self.session_id, inputs, cancel)?;
        let Some(first_tensor) = outputs.values().next() else {
            return Ok(Vec::new());
        };
        parse_layout_detections_tensor(
            first_tensor,
            self.config.input_width,
            self.config.input_height,
            &self.config,
            &self.class_map,
        )
    }
}

/// Parses either `PP-DocLayout`/`PP-PicoDet` `[N, 6]` / `[1, N, 6]` detections (`[class_id, score, x0, y0, x1, y1]`)
/// OR transposed `DocLayout-YOLO` `[1, 4+C, N]` / `[4+C, N]` anchor outputs (`[cx, cy, w, h, cls0, ...]`)
/// and runs per-class NMS (`12.1.1`).
pub fn parse_layout_detections_tensor(
    tensor: &TensorValue,
    input_w: u32,
    input_h: u32,
    config: &LayoutDetectorConfig,
    class_map: &HashMap<i64, LayoutRegionClass>,
) -> DocIntelResult<Vec<DetectedLayoutRegion>> {
    config.validate()?;
    let Some(data) = tensor.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_LAYOUT_TENSOR",
            "layout output tensor must be float32",
        ));
    };
    let shape = tensor.shape();
    let flat_owned: Vec<f32>;
    let slice: &[f32] = if let Some(s) = data.as_slice() {
        s
    } else {
        flat_owned = data.iter().copied().collect();
        &flat_owned
    };

    let wf = f32::from(u16::try_from(input_w).unwrap_or(800)).max(1.0);
    let hf = f32::from(u16::try_from(input_h).unwrap_or(800)).max(1.0);
    let mut candidates = Vec::new();

    let transposed_yolo: Option<(usize, usize)> = match shape {
        [channels, n] if *channels >= 6 && *n > *channels && *n >= 16 => Some((*channels, *n)),
        [1, channels, n] if *channels >= 6 && *n > *channels && *n >= 16 => Some((*channels, *n)),
        _ => None,
    };

    if let Some((channels, num_anchors)) = transposed_yolo {
        let num_classes = channels.saturating_sub(4);
        if slice.len() >= channels * num_anchors {
            for a_idx in 0..num_anchors {
                let mut best_cls = 0usize;
                let mut best_score = f32::NEG_INFINITY;
                for c_idx in 0..num_classes {
                    let s = slice[(4 + c_idx) * num_anchors + a_idx];
                    if s.is_finite() && s > best_score {
                        best_score = s;
                        best_cls = c_idx;
                    }
                }
                if !best_score.is_finite() || best_score < config.score_threshold {
                    continue;
                }
                let cls_id = i64::try_from(best_cls).unwrap_or(0);
                let Some(class_kind) = class_map
                    .get(&cls_id)
                    .copied()
                    .or_else(|| LayoutRegionClass::from_class_id(cls_id))
                else {
                    continue;
                };
                let cx = slice[a_idx];
                let cy = slice[num_anchors + a_idx];
                let bw = slice[2 * num_anchors + a_idx];
                let bh = slice[3 * num_anchors + a_idx];
                let is_norm =
                    cx.abs() <= 1.05 && cy.abs() <= 1.05 && bw.abs() <= 1.05 && bh.abs() <= 1.05;
                let (nx0, ny0, nx1, ny1) = if is_norm {
                    (
                        (cx - bw * 0.5).clamp(0.0, 1.0),
                        (cy - bh * 0.5).clamp(0.0, 1.0),
                        (cx + bw * 0.5).clamp(0.0, 1.0),
                        (cy + bh * 0.5).clamp(0.0, 1.0),
                    )
                } else {
                    (
                        ((cx - bw * 0.5) / wf).clamp(0.0, 1.0),
                        ((cy - bh * 0.5) / hf).clamp(0.0, 1.0),
                        ((cx + bw * 0.5) / wf).clamp(0.0, 1.0),
                        ((cy + bh * 0.5) / hf).clamp(0.0, 1.0),
                    )
                };
                if (nx1 - nx0) < 0.01 || (ny1 - ny0) < 0.01 {
                    continue;
                }
                candidates.push(DetectedLayoutRegion {
                    class_kind,
                    bbox: NormalizedBBox::new(nx0, ny0, nx1, ny1)?,
                    confidence: best_score.clamp(0.0, 1.0),
                });
            }
            return Ok(nms_layout_regions(
                candidates,
                config.nms_iou_threshold,
                config.max_regions,
            ));
        }
    }

    let cols = match shape {
        [_, c] if *c >= 6 => *c,
        [1, _, c] if *c >= 6 => *c,
        _ => return Ok(Vec::new()),
    };
    if cols == 0 {
        return Ok(Vec::new());
    }

    for row in slice.chunks_exact(cols) {
        let cls_id = row[0].round() as i64;
        let score = row[1];
        if !score.is_finite() || score < config.score_threshold {
            continue;
        }
        let class_kind = class_map
            .get(&cls_id)
            .copied()
            .or_else(|| LayoutRegionClass::from_class_id(cls_id));
        let Some(class_kind) = class_kind else {
            continue;
        };

        let is_normalized = row[2].abs() <= 1.05
            && row[3].abs() <= 1.05
            && row[4].abs() <= 1.05
            && row[5].abs() <= 1.05;
        let (x0, y0, x1, y1) = if is_normalized {
            (row[2], row[3], row[4], row[5])
        } else {
            (row[2] / wf, row[3] / hf, row[4] / wf, row[5] / hf)
        };
        let nx0 = x0.min(x1).clamp(0.0, 1.0);
        let ny0 = y0.min(y1).clamp(0.0, 1.0);
        let nx1 = x0.max(x1).clamp(0.0, 1.0);
        let ny1 = y0.max(y1).clamp(0.0, 1.0);
        if (nx1 - nx0) < 0.01 || (ny1 - ny0) < 0.01 {
            continue;
        }
        candidates.push(DetectedLayoutRegion {
            class_kind,
            bbox: NormalizedBBox::new(nx0, ny0, nx1, ny1)?,
            confidence: score.clamp(0.0, 1.0),
        });
    }

    Ok(nms_layout_regions(
        candidates,
        config.nms_iou_threshold,
        config.max_regions,
    ))
}

/// Applies confidence-descending per-class Non-Maximum Suppression over detected layout regions.
#[must_use]
pub fn nms_layout_regions(
    mut candidates: Vec<DetectedLayoutRegion>,
    iou_threshold: f32,
    max_regions: usize,
) -> Vec<DetectedLayoutRegion> {
    candidates.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
    let mut kept: Vec<DetectedLayoutRegion> = Vec::with_capacity(candidates.len().min(max_regions));
    for cand in candidates {
        let suppressed = kept.iter().any(|existing| {
            existing.class_kind == cand.class_kind && existing.bbox.iou(&cand.bbox) >= iou_threshold
        });
        if !suppressed {
            kept.push(cand);
            if kept.len() >= max_regions {
                break;
            }
        }
    }
    kept
}

/// Parameters controlling hybrid fusion between optional ONNX neural layout detections and
/// heuristic OCR block structure (`12.1.1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StructuralFusionConfig {
    /// Minimum IoU at which a neural prediction supersedes a co-located structural region (`default 0.35`).
    pub neural_override_iou: f32,
    /// Minimum neural confidence to retain an ONNX region (`default 0.45`).
    pub min_neural_confidence: f32,
    /// Upper normalized `y1` threshold below which short margin text becomes `Header` (`default 0.08`).
    pub header_max_y1: f32,
    /// Lower normalized `y0` threshold above which short margin text becomes `Footer` (`default 0.91`).
    pub footer_min_y0: f32,
}

impl Default for StructuralFusionConfig {
    fn default() -> Self {
        Self {
            neural_override_iou: 0.35,
            min_neural_confidence: 0.45,
            header_max_y1: 0.08,
            footer_min_y0: 0.91,
        }
    }
}

/// Fused semantic layout region combining neural ONNX predictions with heuristic OCR structure (`12.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FusedLayoutRegion {
    /// Unified semantic class (Title, Subheading, Text, List, Table, Figure, Diagram, Chart, Caption, Formula, Header, Footer, Sidebar, Signature).
    pub class_kind: LayoutRegionClass,
    /// Normalized `[0..1]` region box in unified post-deskew page coordinates.
    pub bbox: NormalizedBBox,
    /// Confidence score (`0.0..=1.0`).
    pub confidence: f32,
    /// `true` when produced/upgraded by ONNX layout inference; `false` when inferred structurally.
    pub from_neural: bool,
    /// Sequential reading-order index assigned after fusion.
    pub reading_order: u32,
}

/// Fuses optional ONNX neural layout predictions (`PP-DocLayout` / `DocLayout-YOLO`) with
/// heuristic [`OcrBlock`] segmentation, falling back cleanly when no ONNX layout weights are present (`12.1.1`).
pub fn fuse_neural_and_structural_layout(
    neural: &[DetectedLayoutRegion],
    structural_blocks: &[OcrBlock],
    config: &StructuralFusionConfig,
) -> DocIntelResult<Vec<FusedLayoutRegion>> {
    let mut fused: Vec<FusedLayoutRegion> = Vec::new();
    let max_heading_h = structural_blocks
        .iter()
        .filter(|b| b.kind == OcrBlockKind::Heading)
        .map(|b| b.bbox.height())
        .fold(0.0f32, f32::max);

    for det in neural {
        if !det.confidence.is_finite() || det.confidence < config.min_neural_confidence {
            continue;
        }
        let is_full_page = det.bbox.width() >= 0.88 && det.bbox.height() >= 0.88;
        if det.class_kind.is_visual_asset() && is_full_page {
            continue;
        }
        fused.push(FusedLayoutRegion {
            class_kind: det.class_kind,
            bbox: det.bbox,
            confidence: det.confidence.clamp(0.0, 1.0),
            from_neural: true,
            reading_order: 0,
        });
    }

    for blk in structural_blocks {
        let covered_by_neural = fused
            .iter()
            .any(|nr| nr.from_neural && nr.bbox.iou(&blk.bbox) >= config.neural_override_iou);
        if covered_by_neural {
            continue;
        }

        let is_narrow_margin_aside = blk.bbox.width() <= 0.26
            && (blk.bbox.x0 >= 0.72 || blk.bbox.x1 <= 0.28)
            && blk.bbox.y0 > config.header_max_y1
            && blk.bbox.y1 < config.footer_min_y0
            && matches!(blk.kind, OcrBlockKind::Text | OcrBlockKind::ListItem)
            && blk.lines.len() >= 2;

        let class_kind = if blk.bbox.y1 <= config.header_max_y1 && blk.lines.len() <= 2 {
            LayoutRegionClass::Header
        } else if blk.bbox.y0 >= config.footer_min_y0 && blk.lines.len() <= 2 {
            LayoutRegionClass::Footer
        } else if is_narrow_margin_aside {
            LayoutRegionClass::Sidebar
        } else {
            match blk.kind {
                OcrBlockKind::Heading => {
                    if max_heading_h > 0.0 && blk.bbox.height() < max_heading_h * 0.80 {
                        LayoutRegionClass::Subheading
                    } else {
                        LayoutRegionClass::Title
                    }
                }
                OcrBlockKind::ListItem => LayoutRegionClass::List,
                OcrBlockKind::Caption => LayoutRegionClass::Caption,
                OcrBlockKind::TableCell => LayoutRegionClass::Table,
                OcrBlockKind::Formula => LayoutRegionClass::Formula,
                OcrBlockKind::Text => LayoutRegionClass::Text,
            }
        };

        fused.push(FusedLayoutRegion {
            class_kind,
            bbox: blk.bbox,
            confidence: blk.confidence.value(),
            from_neural: false,
            reading_order: 0,
        });
    }

    fused.sort_by(|a, b| {
        a.bbox
            .y0
            .total_cmp(&b.bbox.y0)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    for (idx, item) in fused.iter_mut().enumerate() {
        item.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
    }
    Ok(fused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_ai::OrtRuntime;
    use docintel_image::PixelFormat;

    fn encode_varint(buf: &mut Vec<u8>, mut val: u64) {
        loop {
            let byte = (val & 0x7f) as u8;
            val >>= 7;
            if val == 0 {
                buf.push(byte);
                break;
            }
            buf.push(byte | 0x80);
        }
    }

    fn encode_bytes_field(buf: &mut Vec<u8>, field: u32, bytes: &[u8]) {
        encode_varint(buf, u64::from((field << 3) | 2));
        encode_varint(buf, bytes.len() as u64);
        buf.extend_from_slice(bytes);
    }

    fn encode_varint_field(buf: &mut Vec<u8>, field: u32, val: u64) {
        encode_varint(buf, u64::from(field << 3));
        encode_varint(buf, val);
    }

    fn encode_value_info_f32(name: &str, dims: &[u64]) -> Vec<u8> {
        let mut shape = Vec::new();
        for &d in dims {
            let mut dm = Vec::new();
            encode_varint_field(&mut dm, 1, d);
            encode_bytes_field(&mut shape, 1, &dm);
        }
        let mut tensor_t = Vec::new();
        encode_varint_field(&mut tensor_t, 1, 1);
        encode_bytes_field(&mut tensor_t, 2, &shape);
        let mut tp = Vec::new();
        encode_bytes_field(&mut tp, 1, &tensor_t);
        let mut vi = Vec::new();
        encode_bytes_field(&mut vi, 1, name.as_bytes());
        encode_bytes_field(&mut vi, 2, &tp);
        vi
    }

    fn build_layout_detector_onnx() -> Vec<u8> {
        // Constant op returning [3, 6] detections: Figure (class 4), overlapping lower Figure, Caption (class 5).
        let vals: [f32; 18] = [
            4.0, 0.94, 0.25, 0.05, 0.75, 0.34, // High-conf Figure 1.1
            4.0, 0.62, 0.26, 0.06, 0.74, 0.33, // Duplicate box suppressed by NMS
            5.0, 0.91, 0.28, 0.34, 0.77, 0.37, // Caption
        ];
        let mut raw = Vec::with_capacity(vals.len() * 4);
        for v in vals {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        let mut tproto = Vec::new();
        encode_varint_field(&mut tproto, 1, 3);
        encode_varint_field(&mut tproto, 1, 6);
        encode_varint_field(&mut tproto, 2, 1);
        encode_bytes_field(&mut tproto, 9, &raw);

        let mut attr = Vec::new();
        encode_bytes_field(&mut attr, 1, b"value");
        encode_bytes_field(&mut attr, 5, &tproto);
        encode_varint_field(&mut attr, 20, 4); // TENSOR

        let mut node = Vec::new();
        encode_bytes_field(&mut node, 2, b"dets");
        encode_bytes_field(&mut node, 4, b"Constant");
        encode_bytes_field(&mut node, 5, &attr);

        // Also reference `x` cleanly via Identity -> Add/Zero? Simply pass input `x` + graph output `dets` (Constant ignores `x` or we multiply `x` first; ORT accepts unused graph input!).
        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &node);
        encode_bytes_field(&mut graph, 2, b"layout_graph");
        encode_bytes_field(&mut graph, 11, &encode_value_info_f32("x", &[1, 3, 64, 64]));
        encode_bytes_field(&mut graph, 12, &encode_value_info_f32("dets", &[3, 6]));

        let mut opset = Vec::new();
        encode_varint_field(&mut opset, 2, 17);
        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 7, &graph);
        encode_bytes_field(&mut model, 8, &opset);
        model
    }

    #[test]
    fn onnx_layout_detector_executes_inference_and_applies_class_nms() -> DocIntelResult<()> {
        let Some(ort_path) = OrtRuntime::locate_library(None) else {
            return Ok(());
        };
        let rt: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions::default(),
        )?);
        let detector = OnnxLayoutDetector::from_onnx_bytes(
            rt,
            "test-pp-doclayout",
            &build_layout_detector_onnx(),
            "x",
            LayoutDetectorConfig {
                input_width: 64,
                input_height: 64,
                ..LayoutDetectorConfig::default()
            },
            ResourceLimits::default(),
        )?;
        let img = ImageBuffer::new(
            128,
            128,
            PixelFormat::Rgb8,
            vec![250u8; 128 * 128 * 3],
            None,
        )?;
        let dets = detector.detect_layout(&img, &CancelToken::new())?;
        assert_eq!(dets.len(), 2); // Duplicate overlapping Figure suppressed via NMS!
        assert_eq!(dets[0].class_kind, LayoutRegionClass::Figure);
        assert_eq!(dets[1].class_kind, LayoutRegionClass::Caption);
        Ok(())
    }

    #[test]
    fn yolo_transposed_tensor_and_extended_layout_classes_decode_cleanly_12_1_1(
    ) -> DocIntelResult<()> {
        assert_eq!(
            LayoutRegionClass::from_label_name("paragraph_title"),
            Some(LayoutRegionClass::Subheading)
        );
        assert_eq!(
            LayoutRegionClass::from_label_name("aside_text"),
            Some(LayoutRegionClass::Sidebar)
        );
        assert_eq!(
            LayoutRegionClass::from_label_name("chart"),
            Some(LayoutRegionClass::Chart)
        );
        assert!(LayoutRegionClass::Diagram.is_visual_asset());
        assert!(LayoutRegionClass::Chart.is_visual_asset());
        assert!(LayoutRegionClass::Signature.is_visual_asset());

        let labels = vec![
            "plain_text".to_string(),
            "doc_title".to_string(),
            "diagram".to_string(),
            "chart".to_string(),
            "signature".to_string(),
            "sidebar".to_string(),
        ];
        let cmap = build_class_map_from_labels(&labels);

        // Transposed DocLayout-YOLO shape [1, 4 + 6, 16]: anchor 0 = Diagram, anchor 1 = Sidebar.
        let n_anchors = 16usize;
        let channels = 10usize;
        let mut yolo_data = vec![0.0f32; channels * n_anchors];
        // Anchor 0: Diagram centered at (0.5, 0.25), size (0.4, 0.2), score 0.91 on class 2.
        yolo_data[0] = 0.5;
        yolo_data[n_anchors] = 0.25;
        yolo_data[2 * n_anchors] = 0.4;
        yolo_data[3 * n_anchors] = 0.2;
        yolo_data[(4 + 2) * n_anchors] = 0.91;
        // Anchor 1: Sidebar centered at (0.86, 0.55), size (0.18, 0.24), score 0.83 on class 5.
        yolo_data[1] = 0.86;
        yolo_data[n_anchors + 1] = 0.55;
        yolo_data[2 * n_anchors + 1] = 0.18;
        yolo_data[3 * n_anchors + 1] = 0.24;
        yolo_data[(4 + 5) * n_anchors + 1] = 0.83;

        let tensor = TensorValue::from_f32(&[1, channels, n_anchors], yolo_data)?;
        let dets = parse_layout_detections_tensor(
            &tensor,
            800,
            800,
            &LayoutDetectorConfig::default(),
            &cmap,
        )?;
        assert_eq!(dets.len(), 2);
        assert_eq!(dets[0].class_kind, LayoutRegionClass::Diagram);
        assert_eq!(dets[1].class_kind, LayoutRegionClass::Sidebar);

        // Hybrid fusion: fallback works cleanly when neural = &[], and merges Diagram/Sidebar when present.
        let blocks = vec![
            OcrBlock {
                block_id: "h1".to_string(),
                kind: OcrBlockKind::Heading,
                lines: Vec::new(),
                bbox: NormalizedBBox::new(0.10, 0.08, 0.70, 0.14)?,
                confidence: docintel_types::Confidence::new(0.95)?,
                reading_order: 0,
                column_index: 0,
            },
            OcrBlock {
                block_id: "h2".to_string(),
                kind: OcrBlockKind::Heading,
                lines: Vec::new(),
                bbox: NormalizedBBox::new(0.10, 0.40, 0.40, 0.43)?,
                confidence: docintel_types::Confidence::new(0.94)?,
                reading_order: 1,
                column_index: 0,
            },
        ];
        let fallback_only =
            fuse_neural_and_structural_layout(&[], &blocks, &StructuralFusionConfig::default())?;
        assert_eq!(fallback_only[0].class_kind, LayoutRegionClass::Title);
        assert_eq!(fallback_only[1].class_kind, LayoutRegionClass::Subheading);
        assert!(!fallback_only[0].from_neural);

        let fused =
            fuse_neural_and_structural_layout(&dets, &blocks, &StructuralFusionConfig::default())?;
        assert_eq!(fused.len(), 4);
        assert!(fused
            .iter()
            .any(|r| r.class_kind == LayoutRegionClass::Diagram && r.from_neural));
        assert!(fused
            .iter()
            .any(|r| r.class_kind == LayoutRegionClass::Sidebar && r.from_neural));
        Ok(())
    }
}

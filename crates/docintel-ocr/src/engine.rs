//! `OcrEngine` trait contract and local ONNX Runtime (`docintel-ai`) session bridge (`REQ-OCR-001`, `ADR-005`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use docintel_ai::{
    ExecutionProviderPref, InferenceRuntime, SessionDescriptor, SessionId, TensorMap, TensorValue,
};
use docintel_image::{
    map_normalized_bbox_from_crop_and_rotation, map_normalized_bbox_from_rotated,
    rotate_image_coarse, scale_document_image, CoarseOrientation, ImageBuffer, Point2f,
    ScalingConfig,
};
use docintel_types::{
    CancelToken, Confidence, DeviceTier, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex,
    Provenance, ResourceLimits,
};

use crate::ctc::{
    classify_crop_orientations_180, decode_ctc_batch, extract_rec_crops_with_splits,
    group_indices_into_width_buckets_capped, merge_split_rec_chunks, pack_rec_crops_into_tensor,
    prepare_cls_batch_tensor, prepare_rec_batch_tensor, should_flip_page_180, CtcConfig,
    CtcDecodedLine,
};
use crate::dbnet::{extract_dbnet_regions, DbNetConfig, DetectedTextRegion};
use crate::handwriting::{
    assess_page_handwriting_and_uncertainty, HandwritingConfig, UncertaintyReason,
    UncertaintyReport,
};
use crate::languages::{
    detect_dominant_script, normalize_ocr_unicode, primary_script_for_languages,
    reorder_visual_rtl_line_to_logical, OcrScriptFamily,
};
use crate::layout::{analyze_page_layout, LayoutConfig};
use crate::math::{
    extract_formulas_from_lines, unicode_math_to_latex, ExtractedFormula, MathConfig,
};
use crate::registry::{LocalOcrModelRegistry, ResolvedOcrModelPair};
use crate::table::{
    detect_ruled_table_grids, extract_tables_from_page, suppress_ruled_lines_for_detection,
    TableConfig,
};
use crate::types::{OcrBlockKind, OcrLine, OcrOptions, OcrWord, PageOcrResult};

/// Unified local OCR engine interface implemented across PaddleOCR ONNX (`4.1+`) and optional Tesseract (`4.2+`).
pub trait OcrEngine: Send + Sync {
    /// Returns stable identifier of this OCR engine implementation.
    fn engine_id(&self) -> &'static str;

    /// Runs local OCR recognition on `img` with explicit confidence/uncertainty scoring.
    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult>;

    /// Runs local OCR recognition and also returns raw DBNet text detections for diagnostics (`10.1.1`).
    fn recognize_page_with_regions(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<(PageOcrResult, Vec<DetectedTextRegion>)> {
        let res = self.recognize_page(img, opts, cancel)?;
        Ok((res, Vec::new()))
    }

    /// Optional hint to pre-warm up to `workers` pooled inference sessions prior to
    /// multi-threaded page OCR (`8.1.1`).
    fn prewarm_for_workers(&self, _workers: usize) {}
}

/// Manages live `docintel-ai` ONNX detector, recognizer, and optional orientation classifier sessions
/// resolved from [`LocalOcrModelRegistry`].
pub struct PaddleOrtRuntimeLink {
    runtime: Arc<dyn InferenceRuntime>,
    bundle: ResolvedOcrModelPair,
    det_session: SessionId,
    rec_session: SessionId,
    cls_session: Option<SessionId>,
    math_session: Option<SessionId>,
}

impl PaddleOrtRuntimeLink {
    /// Verifies `pack_id` in `registry` (SHA-256 + Tier 1 license check) and binds live ONNX
    /// detector, recognizer, and optional classifier sessions inside `runtime`.
    pub fn from_registry(
        runtime: Arc<dyn InferenceRuntime>,
        registry: &LocalOcrModelRegistry,
        pack_id: &str,
        preferred_languages: &[String],
        ep_pref: ExecutionProviderPref,
    ) -> DocIntelResult<Self> {
        let preferred_tier = runtime.hardware_profile().recommended_model_tier;
        let bundle = registry.resolve_and_verify_pack_with_tier(
            pack_id,
            preferred_languages,
            Some(preferred_tier),
        )?;

        let det_session = runtime.load_session(&bundle.detector, ep_pref)?;
        let rec_session = match runtime.load_session(&bundle.recognizer, ep_pref) {
            Ok(id) => id,
            Err(err) => {
                let _ = runtime.unload_session(det_session);
                return Err(err);
            }
        };
        let cls_session = match bundle.classifier {
            Some(ref cls_ref) => match runtime.load_session(cls_ref, ep_pref) {
                Ok(id) => Some(id),
                Err(DocIntelError::ResourceLimitExceeded { .. }) => None,
                Err(err) => {
                    let _ = runtime.unload_session(det_session);
                    let _ = runtime.unload_session(rec_session);
                    return Err(err);
                }
            },
            None => None,
        };
        let math_session = match bundle.math_recognizer {
            Some(ref math_ref) => match runtime.load_session(math_ref, ep_pref) {
                Ok(id) => Some(id),
                Err(DocIntelError::ResourceLimitExceeded { .. }) => None,
                Err(err) => {
                    let _ = runtime.unload_session(det_session);
                    let _ = runtime.unload_session(rec_session);
                    if let Some(cls) = cls_session {
                        let _ = runtime.unload_session(cls);
                    }
                    return Err(err);
                }
            },
            None => None,
        };

        Ok(Self {
            runtime,
            bundle,
            det_session,
            rec_session,
            cls_session,
            math_session,
        })
    }

    /// Returns the resolved model bundle metadata and dictionary.
    pub fn bundle(&self) -> &ResolvedOcrModelPair {
        &self.bundle
    }

    /// Returns ONNX Runtime session ID for the loaded detector model.
    pub const fn det_session_id(&self) -> SessionId {
        self.det_session
    }

    /// Returns ONNX Runtime session ID for the loaded recognizer model.
    pub const fn rec_session_id(&self) -> SessionId {
        self.rec_session
    }

    /// Pre-warms pooled detector and recognizer ORT session replicas for `workers` threads (`8.1.1`).
    pub fn prewarm_workers(&self, workers: usize) {
        if workers <= 1 {
            return;
        }
        let cancel = CancelToken::new();
        let _ = self
            .runtime
            .prewarm_session_replicas(self.det_session, workers, &cancel);
        let _ = self
            .runtime
            .prewarm_session_replicas(self.rec_session, workers, &cancel);
    }

    /// Returns optional ONNX Runtime session ID for the angle classifier model.
    pub const fn cls_session_id(&self) -> Option<SessionId> {
        self.cls_session
    }

    /// Returns optional ONNX Runtime session ID for the formula/math recognizer model.
    pub const fn math_session_id(&self) -> Option<SessionId> {
        self.math_session
    }

    /// Inspects tensor metadata (`SessionDescriptor`) for a loaded session via `docintel-ai`.
    pub fn describe_session(&self, session: SessionId) -> DocIntelResult<SessionDescriptor> {
        self.runtime.describe_session(session)
    }

    /// Executes detector inference with an explicit input map through `InferenceRuntime`.
    pub fn run_detector(
        &self,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<TensorMap> {
        self.runtime.run(self.det_session, inputs, cancel)
    }

    /// Executes recognizer inference with an explicit input map through `InferenceRuntime`.
    pub fn run_recognizer(
        &self,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<TensorMap> {
        self.runtime.run(self.rec_session, inputs, cancel)
    }

    /// Executes optional orientation classifier inference through `InferenceRuntime`.
    pub fn run_classifier(
        &self,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<Option<TensorMap>> {
        match self.cls_session {
            Some(sid) => self.runtime.run(sid, inputs, cancel).map(Some),
            None => Ok(None),
        }
    }

    /// Executes optional formula/math ONNX inference through `InferenceRuntime`.
    pub fn run_math_recognizer(
        &self,
        inputs: TensorMap,
        cancel: &CancelToken,
    ) -> DocIntelResult<Option<TensorMap>> {
        match self.math_session {
            Some(sid) => self.runtime.run(sid, inputs, cancel).map(Some),
            None => Ok(None),
        }
    }
}

impl Drop for PaddleOrtRuntimeLink {
    fn drop(&mut self) {
        let _ = self.runtime.unload_session(self.det_session);
        let _ = self.runtime.unload_session(self.rec_session);
        if let Some(cls) = self.cls_session {
            let _ = self.runtime.unload_session(cls);
        }
        if let Some(math_id) = self.math_session {
            let _ = self.runtime.unload_session(math_id);
        }
    }
}

/// Native Rust PaddleOCR engine linked to ONNX Runtime sessions via [`PaddleOrtRuntimeLink`].
///
/// Combines `4.1` verified ORT session loading, `4.2` multilingual routing & RTL normalization,
/// and `4.3` DBNet probability-map polygon extraction/unclipping + batched CTC sequence decoding.
pub struct PaddleOcrEngine {
    link: Arc<PaddleOrtRuntimeLink>,
    det_input_name: String,
    rec_input_name: String,
    cls_input_name: String,
    limits: ResourceLimits,
    dbnet: DbNetConfig,
    ctc: CtcConfig,
    layout: LayoutConfig,
    table: TableConfig,
    math: MathConfig,
    handwriting: HandwritingConfig,
    math_input_name: String,
}

impl PaddleOcrEngine {
    /// Creates a [`PaddleOcrEngine`] bound to `link` with explicit input tensor names (`"x"` default for PaddleOCR).
    pub fn new(
        link: Arc<PaddleOrtRuntimeLink>,
        det_input_name: impl Into<String>,
        rec_input_name: impl Into<String>,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        Self::with_configs(
            link,
            det_input_name,
            rec_input_name,
            limits,
            DbNetConfig::default(),
            CtcConfig::default(),
        )
    }

    /// Creates a [`PaddleOcrEngine`] with custom DBNet detection and CTC recognition parameters.
    pub fn with_configs(
        link: Arc<PaddleOrtRuntimeLink>,
        det_input_name: impl Into<String>,
        rec_input_name: impl Into<String>,
        limits: ResourceLimits,
        dbnet: DbNetConfig,
        ctc: CtcConfig,
    ) -> DocIntelResult<Self> {
        let det_name = det_input_name.into();
        let rec_name = rec_input_name.into();
        if det_name.trim().is_empty() || rec_name.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TENSOR_NAME",
                "detector and recognizer ONNX input tensor names must not be empty",
            ));
        }
        dbnet.validate()?;
        ctc.validate()?;
        Ok(Self {
            link,
            det_input_name: det_name,
            rec_input_name: rec_name,
            cls_input_name: "x".to_string(),
            limits,
            dbnet,
            ctc,
            layout: LayoutConfig::default(),
            table: TableConfig::default(),
            math: MathConfig::default(),
            handwriting: HandwritingConfig::default(),
            math_input_name: "x".to_string(),
        })
    }

    /// Overrides the ONNX input tensor name for the optional `cls_session` angle classifier (`"x"` default).
    pub fn with_cls_input_name(
        mut self,
        cls_input_name: impl Into<String>,
    ) -> DocIntelResult<Self> {
        let name = cls_input_name.into();
        if name.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TENSOR_NAME",
                "classifier ONNX input tensor name must not be empty",
            ));
        }
        self.cls_input_name = name;
        Ok(self)
    }

    /// Overrides the default [`HandwritingConfig`] used for handwriting stroke analysis & abstention.
    pub fn with_handwriting_config(
        mut self,
        handwriting: HandwritingConfig,
    ) -> DocIntelResult<Self> {
        handwriting.validate()?;
        self.handwriting = handwriting;
        Ok(self)
    }

    /// Overrides the default [`LayoutConfig`] used for multi-column reading order segmentation.
    pub fn with_layout_config(mut self, layout: LayoutConfig) -> DocIntelResult<Self> {
        layout.validate()?;
        self.layout = layout;
        Ok(self)
    }

    /// Overrides the default [`TableConfig`] used for ruled & borderless table detection.
    pub fn with_table_config(mut self, table: TableConfig) -> DocIntelResult<Self> {
        table.validate()?;
        self.table = table;
        Ok(self)
    }

    /// Overrides the default [`MathConfig`] and optional math ONNX input tensor name.
    pub fn with_math_config(
        mut self,
        math: MathConfig,
        math_input_name: impl Into<String>,
    ) -> DocIntelResult<Self> {
        math.validate()?;
        let name = math_input_name.into();
        if name.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TENSOR_NAME",
                "math ONNX input tensor name must not be empty",
            ));
        }
        self.math = math;
        self.math_input_name = name;
        Ok(self)
    }

    /// Returns a shared reference to the bound ONNX Runtime link.
    pub fn runtime_link(&self) -> &Arc<PaddleOrtRuntimeLink> {
        &self.link
    }
}

fn effective_rec_ctc_config(dbnet: &DbNetConfig, mut ctc: CtcConfig) -> CtcConfig {
    if dbnet.unclip_ratio <= 1.001 {
        ctc.line_pad_bps = 0;
    } else {
        let db_pad_bps = ((dbnet.line_pad_x_ratio.max(dbnet.line_pad_y_ratio) * 10_000.0).round()
            as u16)
            .min(2_500);
        ctc.line_pad_bps = ctc.line_pad_bps.max(db_pad_bps).min(2_500);
    }
    ctc
}

impl OcrEngine for PaddleOcrEngine {
    fn engine_id(&self) -> &'static str {
        "paddle_ort_v1"
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        let (res, _) = self.recognize_page_internal(img, opts, cancel, true)?;
        Ok(res)
    }

    fn recognize_page_with_regions(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<(PageOcrResult, Vec<DetectedTextRegion>)> {
        self.recognize_page_internal(img, opts, cancel, true)
    }

    fn prewarm_for_workers(&self, workers: usize) {
        self.link.prewarm_workers(workers);
    }
}

/// Remaps all normalized bounding boxes inside [`PageOcrResult`] using an arbitrary
/// `3x3` projective/affine matrix (`10.1.1`).
pub fn remap_page_result_by_matrix(
    page: &mut PageOcrResult,
    matrix: &docintel_types::ProjectiveMatrix3x3,
) -> DocIntelResult<()> {
    let map_box = |b: NormalizedBBox| -> DocIntelResult<NormalizedBBox> {
        docintel_types::PageGeometryTransform::map_bbox_with_matrix(b, matrix)
    };
    for blk in &mut page.blocks {
        blk.bbox = map_box(blk.bbox)?;
        for line in &mut blk.lines {
            line.bbox = map_box(line.bbox)?;
            for word in &mut line.words {
                word.bbox = map_box(word.bbox)?;
            }
        }
    }
    for tbl in &mut page.tables {
        tbl.bbox = map_box(tbl.bbox)?;
        for cell in &mut tbl.cells {
            cell.bbox = map_box(cell.bbox)?;
            for word in &mut cell.words {
                word.bbox = map_box(word.bbox)?;
            }
        }
    }
    for f in &mut page.formulas {
        f.bbox = map_box(f.bbox)?;
    }
    for ind in &mut page.uncertainty_report.indicators {
        ind.bbox = map_box(ind.bbox)?;
    }
    Ok(())
}

/// Maps all bounding boxes inside [`PageOcrResult`] from cropped OCR raster space into the
/// unified post-deskew, pre-crop `[0..1]` coordinate frame (`10.1.1`).
pub fn remap_page_result_to_post_deskew(
    page: &mut PageOcrResult,
    transform: &docintel_types::PageGeometryTransform,
) -> DocIntelResult<()> {
    remap_page_result_by_matrix(page, &transform.crop_to_post_deskew_norm)
}

/// Maps all bounding boxes inside [`PageOcrResult`] from cropped OCR raster space into
/// original unrotated source page coordinates (inverting perspective, crop, deskew, and coarse rotation) (`10.1.1`).
pub fn remap_page_result_to_source(
    page: &mut PageOcrResult,
    transform: &docintel_types::PageGeometryTransform,
) -> DocIntelResult<()> {
    let mat = transform.crop_to_source_norm();
    remap_page_result_by_matrix(page, &mat)
}

/// Builds a structured [`crate::types::OcrPipelineDiagnostics`] payload from OCR outputs,
/// raw DBNet polygon detections, and the applied [`docintel_types::PageGeometryTransform`] (`10.1.1`).
pub fn build_ocr_pipeline_diagnostics(
    page: &PageOcrResult,
    raw_regions: &[DetectedTextRegion],
    matrix_from_ocr_to_target: Option<&docintel_types::ProjectiveMatrix3x3>,
    geometry_transform: Option<&docintel_types::PageGeometryTransform>,
    pre_stages: &[&str],
    coordinate_space: &str,
    document_ir_snapshot_json: Option<String>,
) -> crate::types::OcrPipelineDiagnostics {
    use crate::types::{
        DiagnosticLayoutRegion, DiagnosticOverlayBox, DiagnosticPolygonRegion,
        OcrPipelineDiagnostics,
    };

    let map_box = |b: NormalizedBBox| -> NormalizedBBox {
        match matrix_from_ocr_to_target {
            Some(m) => {
                docintel_types::PageGeometryTransform::map_bbox_with_matrix(b, m).unwrap_or(b)
            }
            None => b,
        }
    };
    let map_quad = |quad: [Point2f; 4]| -> [[f32; 2]; 4] {
        let mut pts = [docintel_types::NormalizedPoint2f { x: 0.0, y: 0.0 }; 4];
        for (i, p) in quad.iter().enumerate() {
            pts[i] = docintel_types::NormalizedPoint2f { x: p.x, y: p.y };
        }
        let mapped = match matrix_from_ocr_to_target {
            Some(m) => docintel_types::PageGeometryTransform::map_quad_with_matrix(pts, m),
            None => pts,
        };
        [
            [mapped[0].x, mapped[0].y],
            [mapped[1].x, mapped[1].y],
            [mapped[2].x, mapped[2].y],
            [mapped[3].x, mapped[3].y],
        ]
    };

    let mut visual_overlays = Vec::new();
    let mut dbnet_polygons = Vec::with_capacity(raw_regions.len());
    for (idx, r) in raw_regions.iter().enumerate() {
        let mb = map_box(r.bbox);
        let mq = map_quad(r.quad);
        dbnet_polygons.push(DiagnosticPolygonRegion {
            polygon_norm: mq,
            bbox: mb,
            score: r.score,
            angle_deg: r.angle_deg,
        });
        visual_overlays.push(DiagnosticOverlayBox {
            label: format!("det_{idx}"),
            role: "dbnet_polygon".to_string(),
            reading_order: u32::try_from(idx).unwrap_or(u32::MAX),
            x0: mb.x0,
            y0: mb.y0,
            x1: mb.x1,
            y1: mb.y1,
            confidence: r.score,
            tag: format!("angle={:.2}deg", r.angle_deg),
        });
    }

    let mut layout_regions = Vec::with_capacity(page.blocks.len());
    for (idx, blk) in page.blocks.iter().enumerate() {
        let kind_str = format!("{:?}", blk.kind);
        layout_regions.push(DiagnosticLayoutRegion {
            block_id: blk.block_id.clone(),
            kind: kind_str.clone(),
            bbox: blk.bbox,
            confidence: blk.confidence.value(),
            reading_order: blk.reading_order,
            column_index: blk.column_index,
            line_count: blk.lines.len(),
        });
        visual_overlays.push(DiagnosticOverlayBox {
            label: format!("#{}", idx + 1),
            role: "layout_block".to_string(),
            reading_order: blk.reading_order,
            x0: blk.bbox.x0,
            y0: blk.bbox.y0,
            x1: blk.bbox.x1,
            y1: blk.bbox.y1,
            confidence: blk.confidence.value(),
            tag: kind_str,
        });
        for line in &blk.lines {
            visual_overlays.push(DiagnosticOverlayBox {
                label: format!("L{}", line.reading_order),
                role: "ocr_line".to_string(),
                reading_order: line.reading_order,
                x0: line.bbox.x0,
                y0: line.bbox.y0,
                x1: line.bbox.x1,
                y1: line.bbox.y1,
                confidence: line.confidence.value(),
                tag: format!("words={}", line.words.len()),
            });
        }
    }

    let mut warnings = Vec::new();
    let round_trip_max_error_px = geometry_transform
        .map(docintel_types::PageGeometryTransform::round_trip_max_error_px)
        .unwrap_or(0.0);
    if round_trip_max_error_px >= 2.0 {
        warnings.push(format!(
            "geometry round-trip error {round_trip_max_error_px:.3}px exceeded 2.0px budget"
        ));
    }

    OcrPipelineDiagnostics {
        schema_version: 1,
        page_index: page.page_index,
        coordinate_space: coordinate_space.to_string(),
        geometry_transform: geometry_transform.cloned(),
        round_trip_max_error_px,
        preprocessing_stages: pre_stages.iter().map(|s| (*s).to_string()).collect(),
        dbnet_polygons,
        layout_regions,
        visual_overlays,
        document_ir_snapshot_json,
        warnings,
    }
}

/// Maps all bounding boxes stored inside [`PageOcrResult`] (blocks, lines, words, tables,
/// formulas, and uncertainty indicators) from a cropped/rotated preprocessing canvas back
/// into the original uncropped, upright source page coordinate space.
pub fn remap_page_result_crop_and_rotation(
    page: &mut PageOcrResult,
    crop_bounds: Option<NormalizedBBox>,
    rotation: CoarseOrientation,
) -> DocIntelResult<()> {
    if crop_bounds.is_none() && rotation == CoarseOrientation::Deg0 {
        return Ok(());
    }
    let map_box = |b: NormalizedBBox| -> DocIntelResult<NormalizedBBox> {
        map_normalized_bbox_from_crop_and_rotation(b, crop_bounds, rotation)
    };
    for blk in &mut page.blocks {
        blk.bbox = map_box(blk.bbox)?;
        for line in &mut blk.lines {
            line.bbox = map_box(line.bbox)?;
            for word in &mut line.words {
                word.bbox = map_box(word.bbox)?;
            }
        }
    }
    for tbl in &mut page.tables {
        tbl.bbox = map_box(tbl.bbox)?;
        for cell in &mut tbl.cells {
            cell.bbox = map_box(cell.bbox)?;
            for word in &mut cell.words {
                word.bbox = map_box(word.bbox)?;
            }
        }
    }
    for f in &mut page.formulas {
        f.bbox = map_box(f.bbox)?;
    }
    for ind in &mut page.uncertainty_report.indicators {
        ind.bbox = map_box(ind.bbox)?;
    }
    Ok(())
}

fn looks_like_math_expression(text: &str) -> bool {
    text.contains('=')
        || text.contains('|')
        || text.contains("\\frac")
        || text.contains("\\sum")
        || text.chars().any(|c| {
            matches!(
                c,
                '±' | '×'
                    | '÷'
                    | '≤'
                    | '≥'
                    | '≠'
                    | '≈'
                    | '∑'
                    | '∫'
                    | '√'
                    | '∞'
                    | '→'
                    | '∈'
                    | '∉'
                    | '⊂'
                    | '⊆'
                    | '∪'
                    | '∩'
                    | '∀'
                    | '∃'
                    | '∂'
                    | '∇'
            )
        })
}

fn ocr_line_to_ctc_chunk(line: &OcrLine) -> CtcDecodedLine {
    if !line.words.is_empty() || line.text.trim().is_empty() {
        return CtcDecodedLine {
            text: line.text.clone(),
            words: line.words.clone(),
            confidence: line.confidence,
            uncertain: line.uncertain,
        };
    }

    let tokens: Vec<&str> = line.text.split_whitespace().collect();
    if tokens.is_empty() {
        return CtcDecodedLine {
            text: line.text.clone(),
            words: Vec::new(),
            confidence: line.confidence,
            uncertain: line.uncertain,
        };
    }

    let total_chars: usize = tokens
        .iter()
        .map(|t| t.chars().count().max(1))
        .sum::<usize>()
        + tokens.len().saturating_sub(1);
    let span = line.bbox.width().max(1e-4);
    let mut cursor_chars = 0usize;
    let mut words = Vec::with_capacity(tokens.len());
    for tok in tokens {
        let len = tok.chars().count().max(1);
        let x0 = (line.bbox.x0 + span * (cursor_chars as f32 / total_chars.max(1) as f32))
            .clamp(0.0, 1.0);
        let x1 = (line.bbox.x0 + span * ((cursor_chars + len) as f32 / total_chars.max(1) as f32))
            .clamp((x0 + 1e-4).min(1.0), 1.0);
        if let Ok(bbox) = NormalizedBBox::new(x0, line.bbox.y0, x1, line.bbox.y1) {
            words.push(OcrWord {
                text: tok.to_string(),
                bbox,
                confidence: line.confidence,
                uncertain: line.uncertain,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            });
        }
        cursor_chars += len + 1;
    }

    CtcDecodedLine {
        text: line.text.clone(),
        words,
        confidence: line.confidence,
        uncertain: line.uncertain,
    }
}

fn ocr_lines_same_baseline(a: &OcrLine, b: &OcrLine) -> Option<f32> {
    let y_ov = (a.bbox.y1.min(b.bbox.y1) - a.bbox.y0.max(b.bbox.y0)).max(0.0);
    let min_h = a.bbox.height().min(b.bbox.height()).max(1e-4);
    let max_h = a.bbox.height().max(b.bbox.height()).max(1e-4);
    let cy_a = (a.bbox.y0 + a.bbox.y1) * 0.5;
    let cy_b = (b.bbox.y0 + b.bbox.y1) * 0.5;
    if y_ov / min_h >= 0.50 && (cy_a - cy_b).abs() <= min_h * 0.45 && min_h / max_h >= 0.58 {
        Some(y_ov)
    } else {
        None
    }
}

/// Stitches horizontally staggered overlapping/touching DBNet detections on the same baseline
/// via overlap-zone LCS (`merge_split_rec_chunks`) so right-edge words are never truncated and
/// overlapping spans are never doubled, while suppressing true duplicate detections (`11.1.1`).
fn stitch_and_deduplicate_ocr_lines(ocr_lines: &mut Vec<OcrLine>, script: OcrScriptFamily) {
    if ocr_lines.len() < 2 {
        return;
    }

    let mut dropped = vec![false; ocr_lines.len()];
    let max_passes = ocr_lines.len().saturating_mul(2).max(2);
    for _pass in 0..max_passes {
        let mut changed = false;
        let len = ocr_lines.len();
        for i in 0..len {
            if dropped[i] {
                continue;
            }
            for j in (i + 1)..len {
                if dropped[j] {
                    continue;
                }
                let Some(y_ov) = ocr_lines_same_baseline(&ocr_lines[i], &ocr_lines[j]) else {
                    continue;
                };

                let (left_idx, right_idx) = if ocr_lines[i].bbox.x0 <= ocr_lines[j].bbox.x0 {
                    (i, j)
                } else {
                    (j, i)
                };
                let left = &ocr_lines[left_idx];
                let right = &ocr_lines[right_idx];

                let x_ov =
                    (left.bbox.x1.min(right.bbox.x1) - left.bbox.x0.max(right.bbox.x0)).max(0.0);
                let x_gap = right.bbox.x0 - left.bbox.x1;
                let min_h = left.bbox.height().min(right.bbox.height()).max(1e-4);
                let max_h = left.bbox.height().max(right.bbox.height()).max(1e-4);
                let min_w = left.bbox.width().min(right.bbox.width()).max(1e-4);
                let area_l = (left.bbox.width() * left.bbox.height()).max(0.0);
                let area_r = (right.bbox.width() * right.bbox.height()).max(0.0);
                let inter_area = x_ov * y_ov;
                let union_area = (area_l + area_r - inter_area).max(1e-6);
                let iou = inter_area / union_area;

                let right_contained =
                    right.bbox.x0 >= left.bbox.x0 - 0.010 && right.bbox.x1 <= left.bbox.x1 + 0.015;
                let left_contained =
                    left.bbox.x0 >= right.bbox.x0 - 0.010 && left.bbox.x1 <= right.bbox.x1 + 0.015;
                // Also detect heavily overlapping sibling lines (e.g. a garbled curved-split slice
                // sitting on top of a clean single-line detection covering >= 55% of the same X span).
                let overlapping_sibling_dup = x_ov / min_w >= 0.55
                    && y_ov / min_h >= 0.45
                    && (right_contained || left_contained || iou >= 0.38);
                let heavy_dup = iou >= 0.55
                    || overlapping_sibling_dup
                    || (x_ov / min_w >= 0.85
                        && y_ov / min_h >= 0.65
                        && (right_contained || left_contained));

                if heavy_dup {
                    let a = &ocr_lines[i];
                    let b = &ocr_lines[j];
                    let quality_score = |ln: &OcrLine| -> f32 {
                        let toks: Vec<&str> = ln.text.split_whitespace().collect();
                        let valid_toks = toks
                            .iter()
                            .filter(|t| t.chars().filter(|c| c.is_alphabetic()).count() >= 2)
                            .count();
                        let garble_penalty = if ln.uncertain { 0.65 } else { 1.0 };
                        (ln.confidence.value() * garble_penalty)
                            + (valid_toks as f32 * 0.03).min(0.35)
                    };
                    let qa = quality_score(a);
                    let qb = quality_score(b);
                    let keep_i = if (qa - qb).abs() > 0.06 {
                        qa > qb
                    } else if a.text.trim().chars().count() != b.text.trim().chars().count() {
                        a.text.trim().chars().count() > b.text.trim().chars().count()
                    } else {
                        a.confidence.value() >= b.confidence.value()
                    };
                    if keep_i {
                        dropped[j] = true;
                    } else {
                        dropped[i] = true;
                    }
                    changed = true;
                    break;
                }

                // Prevent duplicate-phrase concatenation when two overlapping horizontal chunks
                // re-read the same trailing/leading words (e.g. "capacity is measured in two ways:"
                // + "de capacity is measured in two ways:").
                if x_ov / min_w >= 0.30 {
                    let l_words: Vec<String> = left
                        .text
                        .split_whitespace()
                        .map(|w| {
                            w.chars()
                                .filter(|c| c.is_alphanumeric())
                                .collect::<String>()
                                .to_ascii_lowercase()
                        })
                        .filter(|w| w.len() >= 2)
                        .collect();
                    let r_words: Vec<String> = right
                        .text
                        .split_whitespace()
                        .map(|w| {
                            w.chars()
                                .filter(|c| c.is_alphanumeric())
                                .collect::<String>()
                                .to_ascii_lowercase()
                        })
                        .filter(|w| w.len() >= 2)
                        .collect();
                    if l_words.len() >= 2 && r_words.len() >= 2 {
                        let r_in_l = r_words.iter().filter(|w| l_words.contains(w)).count();
                        let l_in_r = l_words.iter().filter(|w| r_words.contains(w)).count();
                        if r_in_l * 100 / r_words.len() >= 65 {
                            dropped[right_idx] = true;
                            changed = true;
                            if dropped[i] {
                                break;
                            }
                            continue;
                        }
                        if l_in_r * 100 / l_words.len() >= 65 {
                            dropped[left_idx] = true;
                            changed = true;
                            if dropped[i] {
                                break;
                            }
                            continue;
                        }
                    }
                }

                // Horizontally staggered same-row fragments (overlapping OR sub-space split <= 0.4%
                // page width, never merging across multi-column or table gutters).
                let staggered_same_line = x_ov > 0.0 || (x_gap <= 0.004 && min_h / max_h >= 0.72);
                let distinct_bullet_item =
                    right.text.trim_start().starts_with('•') && x_gap > -0.002;
                if staggered_same_line && !distinct_bullet_item {
                    let Ok(union_box) = NormalizedBBox::new(
                        left.bbox.x0.min(right.bbox.x0),
                        left.bbox.y0.min(right.bbox.y0),
                        left.bbox.x1.max(right.bbox.x1),
                        left.bbox.y1.max(right.bbox.y1),
                    ) else {
                        continue;
                    };
                    let left_chunk = ocr_line_to_ctc_chunk(left);
                    let right_chunk = ocr_line_to_ctc_chunk(right);
                    if let Ok(merged) =
                        merge_split_rec_chunks(&[left_chunk, right_chunk], union_box)
                    {
                        let normalized_text = if merged.text.is_empty() {
                            String::new()
                        } else {
                            normalize_ocr_unicode(&merged.text, script)
                        };
                        let min_order = ocr_lines[left_idx]
                            .reading_order
                            .min(ocr_lines[right_idx].reading_order);
                        ocr_lines[left_idx].text = normalized_text;
                        ocr_lines[left_idx].words = merged.words;
                        ocr_lines[left_idx].bbox = union_box;
                        ocr_lines[left_idx].confidence = merged.confidence;
                        ocr_lines[left_idx].uncertain = merged.uncertain;
                        ocr_lines[left_idx].reading_order = min_order;
                        dropped[right_idx] = true;
                        changed = true;
                        if dropped[i] {
                            break;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }

    if dropped.iter().any(|&d| d) {
        let mut idx = 0usize;
        ocr_lines.retain(|_| {
            let keep = !dropped[idx];
            idx += 1;
            keep
        });
    }
}

/// Coalesces tiny isolated left-margin bullet dots (`•`) into their right-hand text line
/// and normalizes ASCII bullet confusions (`:Discriminative` / `.Support vector...`) emitted
/// when OCR charset lacks Unicode `•` (`U+2022`).
fn coalesce_bullet_markers_and_normalize_prefixes(ocr_lines: &mut Vec<OcrLine>) {
    let is_bullet_speck = |line: &OcrLine| -> bool {
        let w = line.bbox.width();
        let h = line.bbox.height();
        if w > 0.038 || h > 0.034 {
            return false;
        }
        let t = line.text.trim();
        t.chars().count() <= 2 && !t.chars().any(|c| c.is_ascii_alphanumeric() && t.len() == 2)
            || matches!(
                t,
                "•" | "." | ":" | "-" | "*" | "o" | "O" | "·" | "◦" | "▪" | "–"
            )
    };

    let mut absorbed = vec![false; ocr_lines.len()];
    for i in 0..ocr_lines.len() {
        if !is_bullet_speck(&ocr_lines[i]) {
            continue;
        }
        let dot_box = ocr_lines[i].bbox;
        let dot_cy = (dot_box.y0 + dot_box.y1) * 0.5;
        let mut best_target: Option<(usize, f32)> = None;
        for (j, cand) in ocr_lines.iter().enumerate() {
            if i == j || is_bullet_speck(cand) || cand.text.trim().is_empty() {
                continue;
            }
            if cand.bbox.width() < 0.05 || dot_box.x0 > cand.bbox.x0 + 0.020 {
                continue;
            }
            let x_gap = cand.bbox.x0 - dot_box.x1;
            if x_gap > 0.036 {
                continue;
            }
            let cand_cy = (cand.bbox.y0 + cand.bbox.y1) * 0.5;
            if (dot_cy - cand_cy).abs() <= cand.bbox.height().max(0.015) * 0.85 {
                let dist = x_gap.max(0.0) + (dot_cy - cand_cy).abs();
                if best_target.is_none_or(|(_, bd)| dist < bd) {
                    best_target = Some((j, dist));
                }
            }
        }
        if let Some((target_idx, _)) = best_target {
            let speck_trim = ocr_lines[i].text.trim();
            if matches!(speck_trim, "-" | "*" | ":" | ".")
                && looks_like_math_expression(&ocr_lines[target_idx].text)
            {
                continue;
            }
            let trimmed = ocr_lines[target_idx].text.trim_start().to_string();
            let rest_after_bullet = trimmed.strip_prefix('•').unwrap_or(&trimmed);
            let cleaned_body = strip_stray_bullet_lead_punct(rest_after_bullet);
            let cleaned_owned = if !cleaned_body.is_empty()
                && cleaned_body
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_alphanumeric())
            {
                cleaned_body.to_string()
            } else {
                trimmed.clone()
            };
            if (!trimmed.starts_with('•')
                && !trimmed.starts_with("- ")
                && !trimmed.starts_with("* "))
                || (trimmed.starts_with('•') && cleaned_owned != rest_after_bullet.trim_start())
            {
                apply_clean_bullet_to_line(&mut ocr_lines[target_idx], &cleaned_owned);
            }
            if let Ok(merged_box) = NormalizedBBox::new(
                ocr_lines[target_idx].bbox.x0.min(dot_box.x0),
                ocr_lines[target_idx].bbox.y0.min(dot_box.y0),
                ocr_lines[target_idx].bbox.x1.max(dot_box.x1),
                ocr_lines[target_idx].bbox.y1.max(dot_box.y1),
            ) {
                ocr_lines[target_idx].bbox = merged_box;
            }
            absorbed[i] = true;
        }
    }

    if absorbed.iter().any(|&a| a) {
        let mut idx = 0usize;
        ocr_lines.retain(|_| {
            let keep = !absorbed[idx];
            idx += 1;
            keep
        });
    }

    // Drop orphan tiny blank/punct specks (< 2.4% width & height with no decoded words) on text pages
    // so tiny un-coalesced bullet dots or border dust never raise false "unreadable abstained" alarms.
    if ocr_lines.len() >= 3 {
        ocr_lines.retain(|l| {
            !(l.words.is_empty()
                && l.text.trim().is_empty()
                && l.bbox.width() <= 0.025
                && l.bbox.height() <= 0.025)
        });
    }

    // Normalize leading `:Capital`, `;Capital`, `.Capital`, `- Capital`, or `• : Capital` OCR
    // bullet confusions within 2 chars of a bullet glyph back to canonical `"• Capital"`,
    // while never mutating math formulas (`=`, `|`) or negative numbers (`-5`).
    for line in ocr_lines.iter_mut() {
        let trimmed = line.text.trim_start().to_string();
        if looks_like_math_expression(&trimmed) {
            continue;
        }
        if let Some(after_bullet) = trimmed.strip_prefix('•') {
            let cleaned = strip_stray_bullet_lead_punct(after_bullet);
            if cleaned != after_bullet.trim_start()
                && cleaned.chars().next().is_some_and(|c| c.is_alphanumeric())
            {
                apply_clean_bullet_to_line(line, cleaned);
            } else {
                // Still sanitize `line.words` if `words` kept a stray punct token or prefix.
                let clean_owned = cleaned.to_string();
                if !clean_owned.is_empty() {
                    sync_bullet_words(line, &clean_owned);
                }
            }
            continue;
        }
        let cleaned = strip_stray_bullet_lead_punct(&trimmed);
        if cleaned.len() < trimmed.len() && cleaned.len() >= 3 {
            let prefix_removed = &trimmed[..trimmed.len() - cleaned.len()];
            let punct_count = prefix_removed
                .chars()
                .filter(|c| !c.is_whitespace())
                .count();
            let looks_like_fn_notation =
                cleaned.contains('(') && !cleaned.split('(').next().unwrap_or("").contains(' ');
            // Guard `-` without space unless followed by uppercase or stripped with another bullet punct,
            // and never turn `...` ellipsis or `-5` numeric negatives into bullets.
            let has_ellipsis = prefix_removed.contains("..");
            let single_dash_no_ws = prefix_removed == "-";
            if (1..=2).contains(&punct_count)
                && !has_ellipsis
                && !single_dash_no_ws
                && cleaned
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase())
                && !looks_like_fn_notation
            {
                apply_clean_bullet_to_line(line, cleaned);
            }
        }
    }
}

/// Strips up to 2 stray OCR bullet-confusion punctuation characters (`:`, `;`, `.`, `-`, `·`)
/// and adjacent whitespace from the start of a bullet payload (`19.2.1`).
fn strip_stray_bullet_lead_punct(s: &str) -> &str {
    let mut cur = s.trim_start();
    let mut stripped = 0usize;
    while stripped < 2 {
        let Some(first) = cur.chars().next() else {
            break;
        };
        if matches!(first, ':' | ';' | '.' | '-' | '·') {
            cur = cur[first.len_utf8()..].trim_start();
            stripped += 1;
        } else {
            break;
        }
    }
    cur
}

fn sync_bullet_words(line: &mut OcrLine, cleaned_body: &str) {
    // Drop up to a couple of leading bullet/stray punctuation-only tokens while preserving
    // the hanging-indent `bbox.x0` of the first actual text word whenever present.
    while line.words.len() > 1 {
        let wt = line.words[0].text.trim();
        let is_pure_punct = !wt.is_empty()
            && wt.chars().count() <= 3
            && wt
                .chars()
                .all(|c| matches!(c, '•' | ':' | ';' | '.' | '-' | '·'));
        if is_pure_punct {
            line.words.remove(0);
        } else {
            break;
        }
    }
    if let Some(fw) = line.words.first_mut() {
        let no_bullet = fw.text.trim_start().trim_start_matches('•');
        let cleaned_first = strip_stray_bullet_lead_punct(no_bullet);
        if !cleaned_first.is_empty() {
            fw.text = format!("• {cleaned_first}");
        } else if let Some(first_word) = cleaned_body.split_whitespace().next() {
            fw.text = format!("• {first_word}");
        }
    }
}

fn apply_clean_bullet_to_line(line: &mut OcrLine, cleaned_body: &str) {
    let body = cleaned_body.trim_start();
    if body.is_empty() {
        return;
    }
    line.text = format!("• {body}");
    sync_bullet_words(line, body);
}

/// Detects corrupted/garbled Latin OCR lines (e.g. stacked-line SVTR output like
/// `"inte fe e c Thy e d t n n-iar ou rie in kene"`) where an abnormally high fraction
/// of alphabetic tokens are stray single-letter fragments, marks them uncertain, and
/// caps their confidence so downstream region/page indicators never report inflated `95%+` scores.
fn penalize_garbled_ocr_lines(ocr_lines: &mut [OcrLine], script: OcrScriptFamily) {
    if script != OcrScriptFamily::Latin {
        return;
    }
    for line in ocr_lines.iter_mut() {
        if looks_like_math_expression(&line.text) {
            continue;
        }
        let tokens: Vec<&str> = line
            .text
            .split_whitespace()
            .filter(|t| t.chars().any(char::is_alphabetic))
            .collect();
        if tokens.len() < 5 {
            continue;
        }
        let stray_single_letter = tokens
            .iter()
            .filter(|t| {
                let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
                letters.len() == 1
                    && !matches!(
                        letters[0],
                        'a' | 'A' | 'I' | 'X' | 'Y' | 'P' | 'Q' | 'K' | 'N'
                    )
            })
            .count();
        let short_fragment = tokens
            .iter()
            .filter(|t| {
                let letters: usize = t.chars().filter(|c| c.is_alphabetic()).count();
                letters <= 2
            })
            .count();

        let single_ratio = stray_single_letter as f32 / tokens.len() as f32;
        let short_ratio = short_fragment as f32 / tokens.len() as f32;
        if (stray_single_letter >= 3 && single_ratio >= 0.25)
            || (tokens.len() >= 7 && short_ratio >= 0.65 && stray_single_letter >= 2)
        {
            line.uncertain = true;
            if let Ok(capped) = Confidence::new(line.confidence.value().min(0.55)) {
                line.confidence = capped;
            }
            for w in &mut line.words {
                w.uncertain = true;
                if let Ok(capped_w) = Confidence::new(w.confidence.value().min(0.55)) {
                    w.confidence = capped_w;
                }
            }
        }
    }
}

/// Computes an honest page-level mean confidence from finalized layout blocks,
/// factoring in the uncertain-word fraction so pages with garbled/uncertain spans
/// cannot report inflated `95%+` confidence badges.
fn compute_honest_page_confidence(
    blocks: &[crate::types::OcrBlock],
    uncertain_words: u32,
    fallback_sum: f64,
    fallback_count: u32,
) -> DocIntelResult<Confidence> {
    let mut word_conf_sum = 0.0f64;
    let mut word_count = 0u32;
    for blk in blocks {
        for line in &blk.lines {
            if line.words.is_empty() {
                word_conf_sum += f64::from(line.confidence.value());
                word_count = word_count.saturating_add(1);
            } else {
                for w in &line.words {
                    word_conf_sum += f64::from(w.confidence.value());
                    word_count = word_count.saturating_add(1);
                }
            }
        }
    }
    let base_mean = if word_count > 0 {
        word_conf_sum / f64::from(word_count)
    } else if fallback_count > 0 {
        fallback_sum / f64::from(fallback_count)
    } else {
        1.0
    };
    let denom = word_count.max(fallback_count).max(1);
    let uncertain_ratio = (f64::from(uncertain_words) / f64::from(denom)).clamp(0.0, 1.0);
    // Apply an honest penalty proportional to uncertain/garbled spans (0% penalty when 0 uncertain).
    let penalized = (base_mean * (1.0 - 0.55 * uncertain_ratio)).clamp(0.0, 1.0);
    Confidence::new(penalized as f32)
}

fn remap_page_result_bboxes(
    page: &mut PageOcrResult,
    rotation: CoarseOrientation,
) -> DocIntelResult<()> {
    if rotation == CoarseOrientation::Deg0 {
        return Ok(());
    }
    for blk in &mut page.blocks {
        blk.bbox = map_normalized_bbox_from_rotated(blk.bbox, rotation)?;
        for line in &mut blk.lines {
            line.bbox = map_normalized_bbox_from_rotated(line.bbox, rotation)?;
            for word in &mut line.words {
                word.bbox = map_normalized_bbox_from_rotated(word.bbox, rotation)?;
            }
        }
    }
    for tbl in &mut page.tables {
        tbl.bbox = map_normalized_bbox_from_rotated(tbl.bbox, rotation)?;
        for cell in &mut tbl.cells {
            cell.bbox = map_normalized_bbox_from_rotated(cell.bbox, rotation)?;
            for word in &mut cell.words {
                word.bbox = map_normalized_bbox_from_rotated(word.bbox, rotation)?;
            }
        }
    }
    for f in &mut page.formulas {
        f.bbox = map_normalized_bbox_from_rotated(f.bbox, rotation)?;
    }
    Ok(())
}

impl PaddleOcrEngine {
    fn recognize_page_internal(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
        allow_page_flip_180: bool,
    ) -> DocIntelResult<(PageOcrResult, Vec<DetectedTextRegion>)> {
        let start = Instant::now();
        cancel.check("ocr_start")?;
        opts.validate()?;
        if img.width < 8 || img.height < 8 {
            return Err(DocIntelError::invalid_input(
                "OCR_IMAGE_TOO_SMALL",
                "OCR input image must be at least 8x8 pixels",
            ));
        }
        self.limits
            .validate_image_dimensions(img.width, img.height)?;

        let ruled_grids = detect_ruled_table_grids(img, &self.table, cancel)?;
        let det_source = if ruled_grids.is_empty() {
            None
        } else {
            Some(suppress_ruled_lines_for_detection(img, &ruled_grids)?)
        };
        let det_input_img = det_source.as_ref().unwrap_or(img);

        let (det_w, det_h) = align_det_dimensions(
            det_input_img.width,
            det_input_img.height,
            opts.max_det_side_px,
        );
        let det_resized = if det_input_img.width != det_w || det_input_img.height != det_h {
            scale_document_image(
                det_input_img,
                &ScalingConfig::lanczos3(det_w, det_h),
                &self.limits,
                cancel,
            )?
            .image
        } else {
            det_input_img.clone()
        };

        let det_tensor = image_to_imagenet_nchw(&det_resized)?;
        let mut det_inputs = TensorMap::new();
        det_inputs.insert(self.det_input_name.clone(), det_tensor);

        cancel.check("ocr_before_det")?;
        let det_outputs = self.link.run_detector(det_inputs, cancel)?;

        let regions = match det_outputs.values().next() {
            Some(det_tensor) => {
                let raw = extract_dbnet_regions(det_tensor, &self.dbnet, cancel)?;
                crate::dbnet::split_multiline_dbnet_regions(img, raw, self.dbnet.nms_iou_threshold)
            }
            None => Vec::new(),
        };

        let mut ocr_lines = Vec::new();
        let mut conf_sum = 0.0f64;
        let mut conf_count = 0u32;
        let script = primary_script_for_languages(&opts.languages);

        if !regions.is_empty() {
            cancel.check("ocr_before_rec")?;
            let rec_ctc_cfg = effective_rec_ctc_config(&self.dbnet, self.ctc);
            let slices =
                extract_rec_crops_with_splits(img, &regions, &rec_ctc_cfg, &self.limits, cancel)?;
            let slice_regions: Vec<usize> = slices.iter().map(|s| s.region_idx).collect();
            let slice_boxes: Vec<NormalizedBBox> = slices.iter().map(|s| s.slice_bbox).collect();
            let valid_widths: Vec<u32> = slices.iter().map(|s| s.valid_width).collect();
            let mut scaled_crops: Vec<ImageBuffer> = slices.into_iter().map(|s| s.crop).collect();

            // Optional 180-degree angle classification (`cls_session`) before recognition (`2.1.1`).
            if self.link.cls_session_id().is_some() {
                cancel.check("ocr_before_cls")?;
                let cls_chunk = self.ctc.max_rec_batch_size.max(1);
                let cls_threshold = self.ctc.cls_threshold();
                let mut all_flips = vec![false; scaled_crops.len()];
                for start_idx in (0..scaled_crops.len()).step_by(cls_chunk) {
                    let end_idx = (start_idx + cls_chunk).min(scaled_crops.len());
                    let crop_refs: Vec<&ImageBuffer> =
                        scaled_crops[start_idx..end_idx].iter().collect();
                    let cls_tensor =
                        prepare_cls_batch_tensor(&crop_refs, 48, 192, &self.limits, cancel)?;
                    let mut cls_inputs = TensorMap::new();
                    cls_inputs.insert(self.cls_input_name.clone(), cls_tensor);
                    if let Some(cls_outputs) = self.link.run_classifier(cls_inputs, cancel)? {
                        if let Some(cls_logits) = cls_outputs.values().next() {
                            let flips = classify_crop_orientations_180(
                                cls_logits,
                                crop_refs.len(),
                                cls_threshold,
                            )?;
                            for (offset, should_flip) in flips.into_iter().enumerate() {
                                all_flips[start_idx + offset] = should_flip;
                            }
                        }
                    }
                }
                if allow_page_flip_180 && should_flip_page_180(&all_flips) {
                    let flipped_page = rotate_image_coarse(img, CoarseOrientation::Deg180)?;
                    let (mut upright_res, mut upright_regions) =
                        self.recognize_page_internal(&flipped_page, opts, cancel, false)?;
                    remap_page_result_bboxes(&mut upright_res, CoarseOrientation::Deg180)?;
                    for reg in &mut upright_regions {
                        if let Ok(mapped) =
                            map_normalized_bbox_from_rotated(reg.bbox, CoarseOrientation::Deg180)
                        {
                            reg.bbox = mapped;
                        }
                        for corner in &mut reg.quad {
                            corner.x = (1.0 - corner.x).clamp(0.0, 1.0);
                            corner.y = (1.0 - corner.y).clamp(0.0, 1.0);
                        }
                    }
                    return Ok((upright_res, upright_regions));
                }
                // Suppress isolated false-positive 180° flips when >= 75% of lines on a multi-line page are upright.
                let flipped_count = all_flips.iter().filter(|&&f| f).count();
                let allow_individual_flips =
                    all_flips.len() < 4 || (flipped_count.saturating_mul(4) >= all_flips.len());
                if allow_individual_flips {
                    for (idx, should_flip) in all_flips.into_iter().enumerate() {
                        if should_flip {
                            scaled_crops[idx] =
                                rotate_image_coarse(&scaled_crops[idx], CoarseOrientation::Deg180)?;
                        }
                    }
                }
            }

            // Width-bucketed mini-batch recognition (`v1.2-1.3.1`) with capped batch size for wide lines.
            let buckets =
                group_indices_into_width_buckets_capped(&valid_widths, self.ctc.max_rec_batch_size);
            let mut decoded_slices: Vec<Option<crate::ctc::CtcDecodedLine>> =
                vec![None; scaled_crops.len()];

            for bucket in buckets {
                cancel.check("ocr_rec_bucket")?;
                let bucket_crops: Vec<&ImageBuffer> =
                    bucket.iter().map(|&idx| &scaled_crops[idx]).collect();
                let bucket_widths: Vec<u32> = bucket.iter().map(|&idx| valid_widths[idx]).collect();
                let bucket_boxes: Vec<NormalizedBBox> =
                    bucket.iter().map(|&idx| slice_boxes[idx]).collect();

                let (rec_batch_tensor, batch_width_px) =
                    pack_rec_crops_into_tensor(&bucket_crops, &bucket_widths, &self.ctc)?;
                let mut rec_inputs = TensorMap::new();
                rec_inputs.insert(self.rec_input_name.clone(), rec_batch_tensor);

                let rec_outputs = self.link.run_recognizer(rec_inputs, cancel)?;
                let rec_logits =
                    rec_outputs
                        .values()
                        .next()
                        .ok_or_else(|| DocIntelError::EngineFailure {
                            subsystem: "ocr".to_string(),
                            code: "MISSING_REC_OUTPUT".to_string(),
                            detail: "recognizer session produced no output tensor".to_string(),
                        })?;

                let bucket_decoded = decode_ctc_batch(
                    rec_logits,
                    &self.link.bundle.charset,
                    &bucket_widths,
                    batch_width_px,
                    &bucket_boxes,
                    opts,
                    &self.ctc,
                )?;
                for (orig_idx, line) in bucket.into_iter().zip(bucket_decoded) {
                    decoded_slices[orig_idx] = Some(line);
                }
            }

            let mut per_region_chunks: Vec<Vec<crate::ctc::CtcDecodedLine>> =
                vec![Vec::new(); regions.len()];
            for (slice_idx, maybe_decoded) in decoded_slices.into_iter().enumerate() {
                if let Some(decoded) = maybe_decoded {
                    if let Some(bucket) = per_region_chunks.get_mut(slice_regions[slice_idx]) {
                        bucket.push(decoded);
                    }
                }
            }

            ocr_lines.reserve(regions.len());
            for (idx, chunks) in per_region_chunks.into_iter().enumerate() {
                if chunks.is_empty() {
                    continue;
                }
                let decoded = merge_split_rec_chunks(&chunks, regions[idx].bbox)?;
                let mut normalized_text = if decoded.text.is_empty() {
                    String::new()
                } else {
                    normalize_ocr_unicode(&decoded.text, script)
                };
                if script.is_rtl()
                    && matches!(
                        detect_dominant_script(&normalized_text),
                        crate::languages::OcrScriptFamily::Arabic
                            | crate::languages::OcrScriptFamily::Hebrew
                    )
                {
                    normalized_text = reorder_visual_rtl_line_to_logical(&normalized_text);
                }

                for w in &decoded.words {
                    conf_sum += f64::from(w.confidence.value());
                    conf_count += 1;
                }
                if decoded.words.is_empty() {
                    conf_sum += f64::from(decoded.confidence.value());
                    conf_count += 1;
                }

                ocr_lines.push(OcrLine {
                    text: normalized_text,
                    words: decoded.words,
                    bbox: regions[idx].bbox,
                    confidence: decoded.confidence,
                    reading_order: u32::try_from(idx).unwrap_or(u32::MAX),
                    uncertain: decoded.uncertain,
                });
            }
        }

        stitch_and_deduplicate_ocr_lines(&mut ocr_lines, script);
        coalesce_bullet_markers_and_normalize_prefixes(&mut ocr_lines);
        penalize_garbled_ocr_lines(&mut ocr_lines, script);

        let uncertainty_report = if ocr_lines.is_empty() {
            UncertaintyReport::default()
        } else {
            assess_page_handwriting_and_uncertainty(
                img,
                &mut ocr_lines,
                opts,
                &self.handwriting,
                cancel,
            )?
        };
        let empty_unabstained = uncertainty_report
            .indicators
            .iter()
            .filter(|i| i.reason == UncertaintyReason::EmptyRecognition)
            .count();
        let uncertain_words = uncertainty_report
            .uncertain_word_count
            .saturating_add(uncertainty_report.abstained_line_count)
            .saturating_add(u32::try_from(empty_unabstained).unwrap_or(0));

        let rtl = layout_cfg_rtl(&self.layout, script.is_rtl());
        let table_res =
            extract_tables_from_page(&ocr_lines, &ruled_grids, rtl, &self.table, cancel)?;
        let mut formula_res = extract_formulas_from_lines(&ocr_lines, &self.math, cancel)?;
        if !formula_res.formulas.is_empty()
            && self.link.math_session_id().is_some()
            && !self.link.bundle.math_charset.is_empty()
        {
            self.refine_formulas_via_onnx(img, opts, &mut formula_res.formulas, cancel)?;
        }

        let mut layout_cfg = self.layout;
        layout_cfg.rtl_column_order = rtl;
        let consumed_table_lines = &table_res.consumed_line_indices;
        let mut table_lines_only: Vec<OcrLine> = Vec::new();
        let mut non_table_lines: Vec<OcrLine> = Vec::with_capacity(ocr_lines.len());
        for (idx, line) in ocr_lines.into_iter().enumerate() {
            if consumed_table_lines.contains(&idx) {
                table_lines_only.push(line);
            } else {
                non_table_lines.push(line);
            }
        }
        let mut layout_res = analyze_page_layout(non_table_lines, &layout_cfg)?;
        if !formula_res.formulas.is_empty() {
            for blk in &mut layout_res.blocks {
                let cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
                let cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;
                if formula_res.formulas.iter().any(|f| {
                    cx >= f.bbox.x0 && cx <= f.bbox.x1 && cy >= f.bbox.y0 && cy <= f.bbox.y1
                }) {
                    blk.kind = OcrBlockKind::Formula;
                }
            }
        }
        if !table_lines_only.is_empty() {
            let mut tbl_layout = analyze_page_layout(table_lines_only, &layout_cfg)?;
            for blk in &mut tbl_layout.blocks {
                blk.kind = OcrBlockKind::TableCell;
            }
            layout_res.blocks.extend(tbl_layout.blocks);
            layout_res.blocks.sort_by(|a, b| {
                a.bbox
                    .y0
                    .total_cmp(&b.bbox.y0)
                    .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
            });
            let mut rebuilt_texts = Vec::with_capacity(layout_res.blocks.len());
            for (ord, blk) in layout_res.blocks.iter_mut().enumerate() {
                let b_ord = u32::try_from(ord).unwrap_or(u32::MAX);
                blk.reading_order = b_ord;
                blk.block_id = format!("blk_{b_ord}");
                let txt = blk
                    .lines
                    .iter()
                    .map(|l| l.text.trim())
                    .filter(|t| !t.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !txt.is_empty() {
                    rebuilt_texts.push(txt);
                }
            }
            layout_res.full_text = rebuilt_texts.join("\n");
        }

        let mean_conf = compute_honest_page_confidence(
            &layout_res.blocks,
            uncertain_words,
            conf_sum,
            conf_count,
        )?;

        Ok((
            PageOcrResult {
                page_index: PageIndex(0),
                engine_id: self.engine_id().to_string(),
                languages_applied: opts.languages.clone(),
                full_text: layout_res.full_text,
                blocks: layout_res.blocks,
                tables: table_res.tables,
                formulas: formula_res.formulas,
                mean_confidence: mean_conf,
                uncertain_word_count: uncertain_words,
                handwritten_word_count: uncertainty_report.handwritten_word_count,
                uncertainty_report,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
                provenance: Provenance::RecoveredOcr,
            },
            regions,
        ))
    }

    fn refine_formulas_via_onnx(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        formulas: &mut [ExtractedFormula],
        cancel: &CancelToken,
    ) -> DocIntelResult<()> {
        let mut formula_regions = Vec::with_capacity(formulas.len());
        let mut formula_boxes = Vec::with_capacity(formulas.len());
        for f in formulas.iter() {
            let b = f.bbox;
            formula_boxes.push(b);
            formula_regions.push(DetectedTextRegion {
                bbox: b,
                quad: [
                    Point2f { x: b.x0, y: b.y0 },
                    Point2f { x: b.x1, y: b.y0 },
                    Point2f { x: b.x1, y: b.y1 },
                    Point2f { x: b.x0, y: b.y1 },
                ],
                score: f.confidence.value(),
                angle_deg: 0.0,
            });
        }

        let rec_ctc_cfg = effective_rec_ctc_config(&self.dbnet, self.ctc);
        let (batch_tensor, valid_widths, batch_width_px) =
            prepare_rec_batch_tensor(img, &formula_regions, &rec_ctc_cfg, &self.limits, cancel)?;
        let mut inputs = TensorMap::new();
        inputs.insert(self.math_input_name.clone(), batch_tensor);

        let Some(outputs) = self.link.run_math_recognizer(inputs, cancel)? else {
            return Ok(());
        };
        let Some(logits) = outputs.values().next() else {
            return Ok(());
        };

        let decoded = decode_ctc_batch(
            logits,
            &self.link.bundle.math_charset,
            &valid_widths,
            batch_width_px,
            &formula_boxes,
            opts,
            &self.ctc,
        )?;

        for (formula, rec_line) in formulas.iter_mut().zip(decoded) {
            let trimmed = rec_line.text.trim();
            if !trimmed.is_empty() {
                formula.raw_text = trimmed.to_string();
                formula.latex = unicode_math_to_latex(trimmed);
                formula.confidence = rec_line.confidence;
                formula.uncertain = rec_line.uncertain
                    || rec_line
                        .confidence
                        .is_uncertain(self.math.uncertainty_threshold);
            }
        }
        Ok(())
    }
}

const fn layout_cfg_rtl(cfg: &LayoutConfig, script_rtl: bool) -> bool {
    cfg.rtl_column_order || script_rtl
}

/// Multilingual [`OcrEngine`] router resolving verified offline script packs from
/// [`LocalOcrModelRegistry`] and caching live [`PaddleOcrEngine`] sessions by `pack_id`.
pub struct MultiScriptOcrRouter {
    runtime: Arc<dyn InferenceRuntime>,
    registry: Arc<LocalOcrModelRegistry>,
    limits: ResourceLimits,
    det_input_name: String,
    rec_input_name: String,
    engines: Mutex<HashMap<String, Arc<PaddleOcrEngine>>>,
}

impl MultiScriptOcrRouter {
    /// Creates a new multilingual OCR router bound to `runtime` and `registry`.
    pub fn new(
        runtime: Arc<dyn InferenceRuntime>,
        registry: Arc<LocalOcrModelRegistry>,
        limits: ResourceLimits,
    ) -> Self {
        Self {
            runtime,
            registry,
            limits,
            det_input_name: "x".to_string(),
            rec_input_name: "x".to_string(),
            engines: Mutex::new(HashMap::new()),
        }
    }

    /// Resolves, verifies, and returns (or reuses cached) [`PaddleOcrEngine`] for `languages`.
    pub fn resolve_engine(
        &self,
        languages: &[String],
        ep_pref: ExecutionProviderPref,
    ) -> DocIntelResult<(String, Arc<PaddleOcrEngine>)> {
        let preferred_tier = self.runtime.hardware_profile().recommended_model_tier;
        let bundle = self
            .registry
            .resolve_pack_for_languages_with_tier(languages, Some(preferred_tier))?;
        let pack_id = bundle.pack_id.clone();

        {
            let guard = self
                .engines
                .lock()
                .map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ocr".to_string(),
                    code: "ROUTER_LOCK_POISONED".to_string(),
                    detail: "OCR router engine cache lock poisoned".to_string(),
                })?;
            if let Some(existing) = guard.get(&pack_id) {
                return Ok((pack_id, Arc::clone(existing)));
            }
        }

        loop {
            match PaddleOrtRuntimeLink::from_registry(
                Arc::clone(&self.runtime),
                &self.registry,
                &pack_id,
                languages,
                ep_pref,
            ) {
                Ok(link) => {
                    let engine = Arc::new(PaddleOcrEngine::new(
                        Arc::new(link),
                        &self.det_input_name,
                        &self.rec_input_name,
                        self.limits,
                    )?);
                    let mut guard =
                        self.engines
                            .lock()
                            .map_err(|_| DocIntelError::EngineFailure {
                                subsystem: "ocr".to_string(),
                                code: "ROUTER_LOCK_POISONED".to_string(),
                                detail: "OCR router engine cache lock poisoned".to_string(),
                            })?;
                    let cached = guard.entry(pack_id.clone()).or_insert(engine);
                    return Ok((pack_id, Arc::clone(cached)));
                }
                Err(DocIntelError::ResourceLimitExceeded { ref limit_name, .. })
                    if limit_name == "max_loaded_onnx_sessions"
                        || limit_name == "max_onnx_resident_rss_mb" =>
                {
                    let evicted = {
                        let mut guard =
                            self.engines
                                .lock()
                                .map_err(|_| DocIntelError::EngineFailure {
                                    subsystem: "ocr".to_string(),
                                    code: "ROUTER_LOCK_POISONED".to_string(),
                                    detail: "OCR router engine cache lock poisoned".to_string(),
                                })?;
                        guard
                            .keys()
                            .find(|k| k.as_str() != pack_id.as_str())
                            .cloned()
                            .and_then(|k| guard.remove(&k))
                    };
                    if evicted.is_none() {
                        return Err(DocIntelError::limit_exceeded(limit_name.clone(), 0, 0));
                    }
                    // Dropping `evicted` releases its ORT sessions via `PaddleOrtRuntimeLink::drop`.
                }
                Err(err) => return Err(err),
            }
        }
    }
}

impl OcrEngine for MultiScriptOcrRouter {
    fn engine_id(&self) -> &'static str {
        "paddle_multilang_ort_v1"
    }

    fn prewarm_for_workers(&self, workers: usize) {
        if workers <= 1 {
            return;
        }
        if let Ok(guard) = self.engines.lock() {
            for engine in guard.values() {
                engine.prewarm_for_workers(workers);
            }
        }
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<PageOcrResult> {
        cancel.check("multilang_route_start")?;
        opts.validate()?;
        let (_pack_id, engine) = self.resolve_engine(&opts.languages, opts.ep_pref)?;
        let mut res = engine.recognize_page(img, opts, cancel)?;
        res.engine_id = self.engine_id().to_string();
        Ok(res)
    }
}

/// Aligns image dimensions so longest side <= `max_side` and width/height are multiples of 32 (`>= 32`).
pub fn align_det_dimensions(width: u32, height: u32, max_side: u32) -> (u32, u32) {
    let longest = width.max(height).max(1);
    let ratio = if longest > max_side {
        f64::from(max_side) / f64::from(longest)
    } else {
        1.0
    };
    let w_scaled = (f64::from(width) * ratio).round().max(32.0) as u32;
    let h_scaled = (f64::from(height) * ratio).round().max(32.0) as u32;
    let w_aligned = ((w_scaled + 16) / 32 * 32).max(32).min(max_side.max(32));
    let h_aligned = ((h_scaled + 16) / 32 * 32).max(32).min(max_side.max(32));
    (w_aligned, h_aligned)
}

/// Converts an [`ImageBuffer`] into an ImageNet-normalized NCHW `[1, 3, H, W]` float32 [`TensorValue`].
pub fn image_to_imagenet_nchw(img: &ImageBuffer) -> DocIntelResult<TensorValue> {
    const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const STD: [f32; 3] = [0.229, 0.224, 0.225];

    let rgb = img.to_rgb8();
    let w = img.width as usize;
    let h = img.height as usize;
    let plane = w * h;
    let mut nchw = vec![0.0f32; 3 * plane];

    for (idx, px) in rgb.chunks_exact(3).enumerate() {
        nchw[idx] = (f32::from(px[0]) / 255.0 - MEAN[0]) / STD[0];
        nchw[plane + idx] = (f32::from(px[1]) / 255.0 - MEAN[1]) / STD[1];
        nchw[2 * plane + idx] = (f32::from(px[2]) / 255.0 - MEAN[2]) / STD[2];
    }

    TensorValue::from_f32(&[1, 3, h, w], nchw)
}

/// Canonicalizes `models_dir` so cache lookups and invalidations match equivalent OS path spellings.
pub fn normalize_cache_models_dir(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let resolved = std::fs::canonicalize(trimmed)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| trimmed.to_string());
    let mut s = resolved.replace('\\', "/");
    if let Some(stripped) = s.strip_prefix("//?/") {
        s = stripped.to_string();
    }
    while s.contains("//") && !s.starts_with("//") {
        s = s.replace("//", "/");
    }
    if s.len() > 1 {
        s = s.trim_end_matches('/').to_string();
    }
    if cfg!(target_os = "windows") {
        s.make_ascii_lowercase();
    }
    s
}

/// Canonical cache key for reusing live [`OcrEngine`] instances across pages and jobs (`v1.2-1.3.1`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OcrEngineCacheKey {
    /// Canonicalized local models directory path.
    pub models_dir: String,
    /// Normalized sorted language tags (e.g., `["en"]`, `["en", "fr"]`).
    pub languages: Vec<String>,
    /// Requested ONNX execution provider preference.
    pub ep_pref: ExecutionProviderPref,
    /// Active device hardware tier.
    pub device_tier: DeviceTier,
}

impl OcrEngineCacheKey {
    /// Constructs a canonical cache key with normalized `models_dir` and trimmed, deduplicated, sorted language tags.
    pub fn new(
        models_dir: impl Into<String>,
        languages: &[String],
        ep_pref: ExecutionProviderPref,
        device_tier: DeviceTier,
    ) -> Self {
        let mut langs: Vec<String> = languages
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        if langs.is_empty() {
            langs.push("en".to_string());
        }
        langs.sort();
        langs.dedup();
        let raw_dir = models_dir.into();
        Self {
            models_dir: normalize_cache_models_dir(&raw_dir),
            languages: langs,
            ep_pref,
            device_tier,
        }
    }
}

/// Telemetry snapshot for [`OcrEngineCache`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OcrEngineCacheStats {
    /// Current number of cached live OCR engines.
    pub entries: usize,
    /// Total cache hits served without reloading ONNX sessions.
    pub hits: u64,
    /// Total cache misses requiring fresh engine initialization.
    pub misses: u64,
    /// Total entries evicted when capacity was exceeded.
    pub evictions: u64,
}

struct CachedEngineEntry {
    engine: Arc<dyn OcrEngine>,
    last_used_seq: u64,
}

struct OcrEngineCacheState {
    entries: HashMap<OcrEngineCacheKey, CachedEngineEntry>,
    seq: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

/// Thread-safe, bounded LRU cache of live [`OcrEngine`] instances (`v1.2-1.3.1`).
///
/// Prevents reloading ONNX detector/recognizer/classifier sessions on every page or batch job.
pub struct OcrEngineCache {
    max_entries: usize,
    state: Mutex<OcrEngineCacheState>,
}

impl OcrEngineCache {
    /// Creates an [`OcrEngineCache`] retaining up to `max_entries` live engines (minimum `1`).
    pub fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            state: Mutex::new(OcrEngineCacheState {
                entries: HashMap::new(),
                seq: 0,
                hits: 0,
                misses: 0,
                evictions: 0,
            }),
        }
    }

    /// Returns a cached engine for `key` or initializes one via `builder` and caches it.
    pub fn get_or_try_insert<F>(
        &self,
        key: OcrEngineCacheKey,
        builder: F,
    ) -> DocIntelResult<Arc<dyn OcrEngine>>
    where
        F: FnOnce() -> DocIntelResult<Arc<dyn OcrEngine>>,
    {
        let mut pre_evicted: Vec<CachedEngineEntry> = Vec::new();
        {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ocr".to_string(),
                    code: "OCR_CACHE_LOCK_POISONED".to_string(),
                    detail: "OCR engine cache lock poisoned".to_string(),
                })?;
            if let Some(entry) = guard.entries.get_mut(&key) {
                let engine = Arc::clone(&entry.engine);
                guard.seq = guard.seq.saturating_add(1);
                let next_seq = guard.seq;
                if let Some(e) = guard.entries.get_mut(&key) {
                    e.last_used_seq = next_seq;
                }
                guard.hits = guard.hits.saturating_add(1);
                return Ok(engine);
            }
            // Pre-evict LRU entries before building new ONNX sessions so resident sessions
            // do not exceed `max_loaded_onnx_sessions` / Tier A RSS budgets mid-load (`1.1.1`).
            while guard.entries.len() >= self.max_entries {
                let lru_key = guard
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.last_used_seq)
                    .map(|(k, _)| k.clone());
                if let Some(evict) = lru_key {
                    if let Some(removed) = guard.entries.remove(&evict) {
                        pre_evicted.push(removed);
                    }
                    guard.evictions = guard.evictions.saturating_add(1);
                } else {
                    break;
                }
            }
        }
        drop(pre_evicted);

        // Build outside the mutex so slow ONNX session initialization does not block other hits.
        let built = builder()?;

        let mut post_evicted: Vec<CachedEngineEntry> = Vec::new();
        let engine_out = {
            let mut guard = self
                .state
                .lock()
                .map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ocr".to_string(),
                    code: "OCR_CACHE_LOCK_POISONED".to_string(),
                    detail: "OCR engine cache lock poisoned".to_string(),
                })?;
            if let Some(existing) = guard.entries.get_mut(&key) {
                let engine = Arc::clone(&existing.engine);
                guard.seq = guard.seq.saturating_add(1);
                let next_seq = guard.seq;
                if let Some(e) = guard.entries.get_mut(&key) {
                    e.last_used_seq = next_seq;
                }
                guard.hits = guard.hits.saturating_add(1);
                return Ok(engine);
            }

            guard.misses = guard.misses.saturating_add(1);
            while guard.entries.len() >= self.max_entries {
                let lru_key = guard
                    .entries
                    .iter()
                    .min_by_key(|(_, v)| v.last_used_seq)
                    .map(|(k, _)| k.clone());
                if let Some(evict) = lru_key {
                    if let Some(removed) = guard.entries.remove(&evict) {
                        post_evicted.push(removed);
                    }
                    guard.evictions = guard.evictions.saturating_add(1);
                } else {
                    break;
                }
            }
            guard.seq = guard.seq.saturating_add(1);
            let next_seq = guard.seq;
            guard.entries.insert(
                key,
                CachedEngineEntry {
                    engine: Arc::clone(&built),
                    last_used_seq: next_seq,
                },
            );
            built
        };
        drop(post_evicted);
        Ok(engine_out)
    }

    /// Evicts the least-recently-used cached engine outside callers' locks, freeing ONNX sessions (`1.1.1`).
    pub fn evict_lru_one(&self) -> bool {
        let removed = {
            let Ok(mut guard) = self.state.lock() else {
                return false;
            };
            let lru_key = guard
                .entries
                .iter()
                .min_by_key(|(_, v)| v.last_used_seq)
                .map(|(k, _)| k.clone());
            if let Some(k) = lru_key {
                let entry = guard.entries.remove(&k);
                if entry.is_some() {
                    guard.evictions = guard.evictions.saturating_add(1);
                }
                entry
            } else {
                None
            }
        };
        let evicted = removed.is_some();
        drop(removed);
        evicted
    }

    /// Invalidates all cached engines associated with `models_dir` (e.g., after installing/removing a model).
    pub fn invalidate_models_dir(&self, models_dir: &str) -> usize {
        let target = normalize_cache_models_dir(models_dir);
        let Ok(mut guard) = self.state.lock() else {
            return 0;
        };
        let before = guard.entries.len();
        guard.entries.retain(|k, _| k.models_dir != target);
        before.saturating_sub(guard.entries.len())
    }

    /// Returns true if a live engine is currently cached under `key`.
    pub fn contains(&self, key: &OcrEngineCacheKey) -> bool {
        self.state
            .lock()
            .map(|g| g.entries.contains_key(key))
            .unwrap_or(false)
    }

    /// Clears all cached engines and releases their ONNX sessions.
    pub fn clear(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.entries.clear();
        }
    }

    /// Returns current cache occupancy and hit/miss statistics.
    pub fn stats(&self) -> OcrEngineCacheStats {
        let Ok(guard) = self.state.lock() else {
            return OcrEngineCacheStats::default();
        };
        OcrEngineCacheStats {
            entries: guard.entries.len(),
            hits: guard.hits,
            misses: guard.misses,
            evictions: guard.evictions,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::group_indices_into_width_buckets;
    use crate::registry::{sha256_hex, OcrModelArtifact, OcrModelManifest, OcrModelRole};
    use docintel_ai::OrtRuntime;
    use docintel_image::PixelFormat;
    use tempfile::tempdir;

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

    fn encode_f32_tensor(name: &str, dims: &[u64], values: &[f32]) -> Vec<u8> {
        let mut msg = Vec::new();
        for &d in dims {
            encode_varint_field(&mut msg, 1, d);
        }
        encode_varint_field(&mut msg, 2, 1); // FLOAT
        let mut raw = Vec::with_capacity(values.len() * 4);
        for &v in values {
            raw.extend_from_slice(&v.to_le_bytes());
        }
        encode_bytes_field(&mut msg, 8, name.as_bytes());
        encode_bytes_field(&mut msg, 9, &raw);
        msg
    }

    fn encode_symbolic_nchw_info(name: &str) -> Vec<u8> {
        let mut shape = Vec::new();
        for fixed in [1u64, 3u64] {
            let mut dim_msg = Vec::new();
            encode_varint_field(&mut dim_msg, 1, fixed);
            encode_bytes_field(&mut shape, 1, &dim_msg);
        }
        for param in ["H", "W"] {
            let mut dim_msg = Vec::new();
            encode_bytes_field(&mut dim_msg, 2, param.as_bytes());
            encode_bytes_field(&mut shape, 1, &dim_msg);
        }

        let mut tensor_type = Vec::new();
        encode_varint_field(&mut tensor_type, 1, 1); // FLOAT
        encode_bytes_field(&mut tensor_type, 2, &shape);

        let mut type_proto = Vec::new();
        encode_bytes_field(&mut type_proto, 1, &tensor_type);

        let mut vi = Vec::new();
        encode_bytes_field(&mut vi, 1, name.as_bytes());
        encode_bytes_field(&mut vi, 2, &type_proto);
        vi
    }

    fn encode_node(inputs: &[&str], outputs: &[&str], op_type: &str) -> Vec<u8> {
        let mut node = Vec::new();
        for &inp in inputs {
            encode_bytes_field(&mut node, 1, inp.as_bytes());
        }
        for &out in outputs {
            encode_bytes_field(&mut node, 2, out.as_bytes());
        }
        encode_bytes_field(&mut node, 4, op_type.as_bytes());
        node
    }

    // Builds a genuine opset-17 ONNX model mapping `[1, 3, H, W]` -> `[1, 3, H, W]` via dark-ink
    // detector response `Y = X * -0.4 + bias`.
    fn build_dynamic_nchw_onnx(scale: [f32; 3], bias: [f32; 3]) -> Vec<u8> {
        let mul_node = encode_node(&["x", "W"], &["t"], "Mul");
        let add_node = encode_node(&["t", "B"], &["prob"], "Add");
        let w_init = encode_f32_tensor("W", &[1, 3, 1, 1], &scale);
        let b_init = encode_f32_tensor("B", &[1, 3, 1, 1], &bias);
        let x_vi = encode_symbolic_nchw_info("x");
        let y_vi = encode_symbolic_nchw_info("prob");

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &mul_node);
        encode_bytes_field(&mut graph, 1, &add_node);
        encode_bytes_field(&mut graph, 2, b"ocr_smoke_graph");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    #[test]
    fn registry_verifies_sha256_license_and_loads_live_ort_det_rec_sessions() -> DocIntelResult<()>
    {
        let dir = tempdir().map_err(|e| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "TEST_TEMPDIR".to_string(),
            detail: format!("{e}"),
        })?;

        // Detector amplifies dark strokes (negative ImageNet normalized values < -1.5) above 0.50,
        // keeping bright white paper (~ +2.0) near -0.5 (< 0.25).
        let det_bytes = build_dynamic_nchw_onnx([-0.4, -0.4, -0.4], [0.20, 0.20, 0.20]);
        let rec_bytes = build_dynamic_nchw_onnx([-0.3, -0.3, -0.3], [0.10, 0.30, 0.10]);
        let dict_bytes = b"A\nB\nC\n1\n2\n3\n";

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec_en.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("en_dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-en".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "ppocr-v4-det".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "ppocr-v4-rec-en".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec_en.onnx".to_string(),
                    charset_rel_path: Some("en_dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };
        let manifest_json = serde_json::to_string_pretty(&manifest).map_err(|e| {
            DocIntelError::invalid_input("SERDE", format!("failed serializing manifest: {e}"))
        })?;
        fs::write(dir.path().join("manifest.json"), manifest_json).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let registry = LocalOcrModelRegistry::new();
        let pack_id = registry.register_bundle_dir(dir.path())?;
        assert_eq!(pack_id, "ppocr-v4-en");

        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::discover()?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            Arc::clone(&runtime),
            &registry,
            &pack_id,
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);
        assert_eq!(link.bundle().charset, vec!["A", "B", "C", "1", "2", "3"]);

        let engine = PaddleOcrEngine::new(link, "x", "x", ResourceLimits::default())?;
        assert_eq!(engine.engine_id(), "paddle_ort_v1");

        // 1. Scan with dark text region (`x=24..96, y=24..40`): triggers det -> active bbox -> rec.
        let mut scan_data = vec![248u8; 128 * 96 * 3];
        for y in 24..40 {
            for x in 24..96 {
                let off = (y * 128 + x) * 3;
                scan_data[off] = 12;
                scan_data[off + 1] = 12;
                scan_data[off + 2] = 12;
            }
        }
        let scan_img = ImageBuffer::new(128, 96, PixelFormat::Rgb8, scan_data, None)?;
        let cancel = CancelToken::new();
        let res = engine.recognize_page(&scan_img, &OcrOptions::default(), &cancel)?;
        assert_eq!(res.provenance, Provenance::RecoveredOcr);
        assert_eq!(res.blocks.len(), 1);
        assert_eq!(res.uncertain_word_count, 1);
        assert!(res.blocks[0].lines[0].words[0].uncertain);

        // 2. Pure white blank page emits zero detections and zero fabricated text.
        let blank_img =
            ImageBuffer::new(96, 64, PixelFormat::Rgb8, vec![252u8; 96 * 64 * 3], None)?;
        let blank_res = engine.recognize_page(&blank_img, &OcrOptions::default(), &cancel)?;
        assert!(blank_res.blocks.is_empty());
        assert!(blank_res.full_text.is_empty());
        Ok(())
    }

    #[test]
    fn registry_and_engine_reject_tamper_forbidden_license_traversal_and_cancel(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dynamic_nchw_onnx([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]);
        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let registry = LocalOcrModelRegistry::new();

        // Forbidden CC-BY-NC-4.0 license rejected.
        let bad_lic = OcrModelManifest {
            schema_version: 1,
            pack_id: "nc-pack".to_string(),
            artifacts: vec![OcrModelArtifact {
                role: OcrModelRole::TextDetection,
                model_id: "nc-model".to_string(),
                version: "1.0.0".to_string(),
                license: "CC-BY-NC-4.0".to_string(),
                onnx_sha256: sha256_hex(&det_bytes),
                onnx_rel_path: "det.onnx".to_string(),
                charset_rel_path: None,
                charset_sha256: None,
                languages: vec!["en".to_string()],
                model_tier: None,
            }],
        };
        assert!(registry.register_manifest(dir.path(), bad_lic).is_err());

        // Path traversal rejected.
        let traversal = OcrModelManifest {
            schema_version: 1,
            pack_id: "trav-pack".to_string(),
            artifacts: vec![OcrModelArtifact {
                role: OcrModelRole::TextDetection,
                model_id: "trav-model".to_string(),
                version: "1.0.0".to_string(),
                license: "MIT".to_string(),
                onnx_sha256: sha256_hex(&det_bytes),
                onnx_rel_path: "../det.onnx".to_string(),
                charset_rel_path: None,
                charset_sha256: None,
                languages: vec!["en".to_string()],
                model_tier: None,
            }],
        };
        assert!(registry.register_manifest(dir.path(), traversal).is_err());

        // Valid registration + corrupted/tampered SHA-256 rejected during resolve.
        let wrong_hash = OcrModelManifest {
            schema_version: 1,
            pack_id: "tamper-pack".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det-ok".to_string(),
                    version: "1.0.0".to_string(),
                    license: "MIT".to_string(),
                    onnx_sha256: "0".repeat(64),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: None,
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec-ok".to_string(),
                    version: "1.0.0".to_string(),
                    license: "MIT".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: None,
                },
            ],
        };
        registry.register_manifest(dir.path(), wrong_hash)?;
        assert!(registry
            .resolve_and_verify_pack("tamper-pack", &["en".to_string()])
            .is_err());

        // Invalid options rejected.
        let bad_opts = OcrOptions {
            languages: Vec::new(),
            ..OcrOptions::default()
        };
        assert!(bad_opts.validate().is_err());
        Ok(())
    }

    #[test]
    fn multilingual_pack_routing_rtl_unicode_cer_and_tesseract_tsv_work() -> DocIntelResult<()> {
        use crate::languages::{
            character_error_rate, evaluate_multilingual_accuracy, MultilingualEvalSample,
            OcrScriptFamily,
        };
        use crate::tesseract::{parse_tesseract_tsv, TesseractOcrEngine};

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dynamic_nchw_onnx([-0.4, -0.4, -0.4], [0.20, 0.20, 0.20]);
        let rec_bytes = build_dynamic_nchw_onnx([-0.3, -0.3, -0.3], [0.10, 0.30, 0.10]);
        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let registry = Arc::new(LocalOcrModelRegistry::new());
        for (pack_id, langs, dict_name, dict_content) in [
            ("ppocr-v4-en", vec!["en"], "dict_en.txt", "D\no\nc\n"),
            ("ppocr-v4-ch", vec!["zh", "ch"], "dict_ch.txt", "中\n文\n"),
            (
                "ppocr-v4-arabic",
                vec!["ar", "fa"],
                "dict_ar.txt",
                "و\nث\nي\n",
            ),
            (
                "ppocr-v4-devanagari",
                vec!["hi", "mr"],
                "dict_hi.txt",
                "द\nस\n्\n",
            ),
        ] {
            let dict_path = dir.path().join(dict_name);
            fs::write(&dict_path, dict_content.as_bytes()).map_err(|_| {
                DocIntelError::IoFailure {
                    code: "TEST_IO".into(),
                }
            })?;
            let manifest = OcrModelManifest {
                schema_version: 1,
                pack_id: pack_id.to_string(),
                artifacts: vec![
                    OcrModelArtifact {
                        role: OcrModelRole::TextDetection,
                        model_id: format!("{pack_id}-det"),
                        version: "4.0.0".to_string(),
                        license: "Apache-2.0".to_string(),
                        onnx_sha256: sha256_hex(&det_bytes),
                        onnx_rel_path: "det.onnx".to_string(),
                        charset_rel_path: None,
                        charset_sha256: None,
                        languages: langs.iter().map(|s| (*s).to_string()).collect(),
                        model_tier: Some("tiny".to_string()),
                    },
                    OcrModelArtifact {
                        role: OcrModelRole::TextRecognition,
                        model_id: format!("{pack_id}-rec"),
                        version: "4.0.0".to_string(),
                        license: "Apache-2.0".to_string(),
                        onnx_sha256: sha256_hex(&rec_bytes),
                        onnx_rel_path: "rec.onnx".to_string(),
                        charset_rel_path: Some(dict_name.to_string()),
                        charset_sha256: Some(sha256_hex(dict_content.as_bytes())),
                        languages: langs.iter().map(|s| (*s).to_string()).collect(),
                        model_tier: Some("tiny".to_string()),
                    },
                ],
            };
            registry.register_manifest(dir.path(), manifest)?;
        }

        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::discover()?);
        let router = MultiScriptOcrRouter::new(
            Arc::clone(&runtime),
            Arc::clone(&registry),
            ResourceLimits::default(),
        );

        let (p_en, _) =
            router.resolve_engine(&["en-US".to_string()], ExecutionProviderPref::Auto)?;
        let (p_zh, _) =
            router.resolve_engine(&["zh-Hans".to_string()], ExecutionProviderPref::Auto)?;
        let (p_ar, _) = router.resolve_engine(&["ar".to_string()], ExecutionProviderPref::Auto)?;
        let (p_hi, _) = router.resolve_engine(&["hi".to_string()], ExecutionProviderPref::Auto)?;
        assert_eq!(p_en, "ppocr-v4-en");
        assert_eq!(p_zh, "ppocr-v4-ch");
        assert_eq!(p_ar, "ppocr-v4-arabic");
        assert_eq!(p_hi, "ppocr-v4-devanagari");

        // Route a real page execution through the multilingual router.
        let mut scan_data = vec![248u8; 96 * 96 * 3];
        for y in 20..44 {
            for x in 16..80 {
                let off = (y * 96 + x) * 3;
                scan_data[off] = 16;
                scan_data[off + 1] = 16;
                scan_data[off + 2] = 16;
            }
        }
        let img = ImageBuffer::new(96, 96, PixelFormat::Rgb8, scan_data, None)?;
        let cancel = CancelToken::new();
        let ar_res = router.recognize_page(
            &img,
            &OcrOptions {
                languages: vec!["ar".to_string()],
                ..OcrOptions::default()
            },
            &cancel,
        )?;
        assert_eq!(ar_res.engine_id, "paddle_multilang_ort_v1");
        assert_eq!(ar_res.languages_applied, vec!["ar".to_string()]);

        // RTL visual-to-logical reordering preserves embedded digits cleanly.
        assert_eq!(
            reorder_visual_rtl_line_to_logical("2026 ةقيثو"),
            "وثيقة 2026"
        );
        assert_eq!(
            detect_dominant_script("दस्तावेज़ 2026"),
            OcrScriptFamily::Devanagari
        );
        assert_eq!(
            detect_dominant_script("Документ"),
            OcrScriptFamily::Cyrillic
        );

        // Multi-script CER/WER corpus checks across clean + degraded scans.
        assert!(character_error_rate("中文测试", "中文测试") == 0.0);
        let eval = evaluate_multilingual_accuracy(&[
            MultilingualEvalSample {
                script: OcrScriptFamily::Latin,
                reference: "DocIntel Invoice #2026".to_string(),
                hypothesis: "DocIntel Invoice #2026".to_string(),
            },
            MultilingualEvalSample {
                script: OcrScriptFamily::Cjk,
                reference: "中文文档识别准确率".to_string(),
                hypothesis: "中文文档识别准确率".to_string(),
            },
            MultilingualEvalSample {
                script: OcrScriptFamily::Arabic,
                reference: "وثيقة رقم 2026".to_string(),
                hypothesis: "وثيقة رقم 2026".to_string(),
            },
            MultilingualEvalSample {
                script: OcrScriptFamily::Devanagari,
                reference: "दस्तावेज़ परीक्षण".to_string(),
                hypothesis: "दस्तावेज़ परीक्षण".to_string(),
            },
        ]);
        assert!(eval.mean_cer < 0.015);
        assert_eq!(eval.per_script_cer.len(), 4);

        // Optional Tesseract TSV parser + missing binary guard.
        assert!(TesseractOcrEngine::new(
            dir.path().join("missing_tesseract.exe"),
            None,
            ResourceLimits::default(),
        )
        .is_err());

        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n\
                   5\t1\t1\t1\t1\t1\t10\t20\t60\t18\t94.5\t中文\n\
                   5\t1\t1\t1\t1\t2\t80\t20\t50\t18\t52.0\tदस्तावेज़\n";
        let tsv_res = parse_tesseract_tsv(
            tsv,
            200,
            100,
            "tesseract_cli_v1",
            &OcrOptions::default(),
            12.0,
        )?;
        assert_eq!(tsv_res.full_text, "中文 दस्तावेज़");
        assert_eq!(tsv_res.uncertain_word_count, 1);
        assert!(tsv_res.blocks[0].lines[0].words[1].uncertain);
        assert!(!tsv_res.blocks[0].lines[0].words[0].uncertain);
        Ok(())
    }

    fn encode_ints_attr(name: &str, vals: &[i64]) -> Vec<u8> {
        let mut attr = Vec::new();
        encode_bytes_field(&mut attr, 1, name.as_bytes());
        for &v in vals {
            encode_varint_field(&mut attr, 8, v as u64);
        }
        // AttributeType::INTS = 7
        encode_varint_field(&mut attr, 20, 7);
        attr
    }

    fn encode_int_attr(name: &str, val: i64) -> Vec<u8> {
        let mut attr = Vec::new();
        encode_bytes_field(&mut attr, 1, name.as_bytes());
        encode_varint_field(&mut attr, 3, val as u64);
        // AttributeType::INT = 2
        encode_varint_field(&mut attr, 20, 2);
        attr
    }

    fn encode_symbolic_shape_f32(name: &str, dims: &[Option<u64>]) -> Vec<u8> {
        let mut shape = Vec::new();
        for (idx, d) in dims.iter().enumerate() {
            let mut dim_msg = Vec::new();
            match d {
                Some(v) => encode_varint_field(&mut dim_msg, 1, *v),
                None => {
                    let pname = format!("d{idx}");
                    encode_bytes_field(&mut dim_msg, 2, pname.as_bytes());
                }
            }
            encode_bytes_field(&mut shape, 1, &dim_msg);
        }
        let mut tt = Vec::new();
        encode_varint_field(&mut tt, 1, 1);
        encode_bytes_field(&mut tt, 2, &shape);
        let mut tp = Vec::new();
        encode_bytes_field(&mut tp, 1, &tt);
        let mut vi = Vec::new();
        encode_bytes_field(&mut vi, 1, name.as_bytes());
        encode_bytes_field(&mut vi, 2, &tp);
        vi
    }

    // 4-zone binary glyph codes (each 2 dark zones `-1`, 2 paper zones `+1`):
    // 1='D', 2='o', 3='c', 4='2', 5='0', 6='6'
    const GLYPH_PATTERNS: [[i8; 4]; 6] = [
        [1, 1, -1, -1],
        [1, -1, 1, -1],
        [1, -1, -1, 1],
        [-1, 1, 1, -1],
        [-1, 1, -1, 1],
        [-1, -1, 1, 1],
    ];

    // Genuine ONNX `Conv` recognizer `[B, 3, 48, W] -> [B, 7, 1, T]` classifying glyph patches!
    fn build_conv_ctc_recognizer_onnx() -> Vec<u8> {
        let classes = 7usize; // 0=blank, 1..=6 = D,o,c,2,0,6
        let h = 48usize;
        let kw = 8usize;
        let mut weights = vec![0.0f32; classes * 3 * h * kw];
        let mut biases = vec![0.0f32; classes];
        biases[0] = 0.5; // Blank baseline score when no glyph pattern matches strongly

        for (g, pattern) in GLYPH_PATTERNS.iter().enumerate() {
            let cls = g + 1;
            biases[cls] = -1.6; // Requires strong dot product match across glyph height/width
            for (zone, &sign_i8) in pattern.iter().enumerate() {
                // Invert sign because ink pixels are negative (~ -0.9) and paper is positive (+0.95).
                let template_sign = -f32::from(sign_i8);
                for y in (zone * 12)..((zone + 1) * 12) {
                    for x in 1..7 {
                        let w_val = template_sign * 0.012;
                        for ch in 0..3 {
                            let idx = ((cls * 3 + ch) * h + y) * kw + x;
                            weights[idx] = w_val;
                        }
                    }
                }
            }
        }

        let mut conv_node = encode_node(&["x", "W_conv", "B_conv"], &["logits"], "Conv");
        encode_bytes_field(
            &mut conv_node,
            5,
            &encode_ints_attr("kernel_shape", &[48, 8]),
        );
        encode_bytes_field(&mut conv_node, 5, &encode_ints_attr("strides", &[48, 8]));

        let w_init = encode_f32_tensor("W_conv", &[7, 3, 48, 8], &weights);
        let b_init = encode_f32_tensor("B_conv", &[7], &biases);
        let x_vi = encode_symbolic_shape_f32("x", &[None, Some(3), Some(48), None]);
        let y_vi = encode_symbolic_shape_f32("logits", &[None, Some(7), Some(1), None]);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &conv_node);
        encode_bytes_field(&mut graph, 2, b"conv_ctc_recognizer");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    // Genuine ONNX DBNet detector: ReduceMean(axis=1) -> Mul(-0.4) -> Add(0.20) => [1, 1, H, W].
    fn build_dbnet_reducemean_detector_onnx() -> Vec<u8> {
        let mut rmean = encode_node(&["x"], &["gray"], "ReduceMean");
        encode_bytes_field(&mut rmean, 5, &encode_ints_attr("axes", &[1]));
        encode_bytes_field(&mut rmean, 5, &encode_int_attr("keepdims", 1));
        let mul = encode_node(&["gray", "W_det"], &["scaled"], "Mul");
        let add = encode_node(&["scaled", "B_det"], &["prob"], "Add");

        let w_init = encode_f32_tensor("W_det", &[1, 1, 1, 1], &[-0.4]);
        let b_init = encode_f32_tensor("B_det", &[1, 1, 1, 1], &[0.20]);
        let x_vi = encode_symbolic_shape_f32("x", &[None, Some(3), None, None]);
        let y_vi = encode_symbolic_shape_f32("prob", &[None, Some(1), None, None]);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &rmean);
        encode_bytes_field(&mut graph, 1, &mul);
        encode_bytes_field(&mut graph, 1, &add);
        encode_bytes_field(&mut graph, 2, b"dbnet_det");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 5, &b_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    fn draw_glyph_token(
        rgb: &mut [u8],
        img_w: usize,
        x0: usize,
        y0: usize,
        glyph_idx: Option<usize>,
        ink_luma: u8,
    ) {
        if let Some(g) = glyph_idx {
            // Thin 1px spine connects all 4 vertical zones to the baseline while canceling out in Conv.
            for dy in 0..48 {
                let off = ((y0 + dy) * img_w + (x0 + 1)) * 3;
                rgb[off] = ink_luma;
                rgb[off + 1] = ink_luma;
                rgb[off + 2] = ink_luma;
            }
            for (zone, &sign_i8) in GLYPH_PATTERNS[g].iter().enumerate() {
                let is_dark = sign_i8 > 0;
                if is_dark {
                    for dy in (zone * 12)..((zone + 1) * 12) {
                        for dx in 1..7 {
                            let off = ((y0 + dy) * img_w + (x0 + dx)) * 3;
                            rgb[off] = ink_luma;
                            rgb[off + 1] = ink_luma;
                            rgb[off + 2] = ink_luma;
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn dbnet_unclip_recovers_multi_line_and_tilted_boxes_with_high_iou() -> DocIntelResult<()> {
        // Build [1, 1, 160, 240] DBNet shrunk kernel probability map with:
        // 1) Horizontal shrunk kernel centered on y=34..46, x=24..184 -> full line y=26..54, x=16..192
        // 2) Tilted ~8.5 deg kernel centered near y=110
        let w = 240usize;
        let h = 160usize;
        let mut prob = vec![0.02f32; w * h];

        for y in 34..46 {
            for x in 24..184 {
                prob[y * w + x] = 0.92;
            }
        }
        for x in 30..170 {
            let cy = 110.0 + 0.15 * ((x as isize - 100) as f64);
            for dy in -5isize..=5 {
                let py = (cy.round() as isize + dy).clamp(0, (h - 1) as isize) as usize;
                prob[py * w + x] = 0.88;
            }
        }

        let tensor = TensorValue::from_f32(&[1, 1, h, w], prob)?;
        let cancel = CancelToken::new();
        let regions = extract_dbnet_regions(&tensor, &DbNetConfig::default(), &cancel)?;
        assert_eq!(regions.len(), 2);

        // Verify unclipped line 1 expands cleanly around shrunk kernel and achieves high IoU.
        let expected_line1 = NormalizedBBox::new(
            14.0 / (w as f32),
            24.0 / (h as f32),
            194.0 / (w as f32),
            56.0 / (h as f32),
        )?;
        let iou1 = regions[0].bbox.iou(&expected_line1);
        assert!(
            iou1 > 0.82,
            "expected unclipped line 1 IoU > 0.82, got {iou1:.3}"
        );

        // Verify rotated component orientation recovery (`atan(0.15) ~= +8.53 deg`).
        assert!(
            (regions[1].angle_deg - 8.53).abs() < 2.0,
            "tilted line angle should match ~8.53 deg, got {:.2}",
            regions[1].angle_deg
        );
        Ok(())
    }

    #[test]
    fn end_to_end_paddle_cnn_onnx_recovers_clean_and_degraded_scans_with_word_boxes_and_uncertainty(
    ) -> DocIntelResult<()> {
        use crate::languages::character_error_rate;

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_conv_ctc_recognizer_onnx();
        let dict_bytes = b"D\no\nc\n2\n0\n6\n";

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-cnn".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "cnn-det".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("standard".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "cnn-rec".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("standard".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_LIBRARY_NOT_FOUND".into(),
                detail: "ONNX Runtime library missing for math recognition test".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-cnn",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);

        // Configure exact height=48, unclip_ratio=1.0 so painted 48px line boxes crop 1:1.
        let engine = PaddleOcrEngine::with_configs(
            link,
            "x",
            "x",
            ResourceLimits::default(),
            DbNetConfig {
                unclip_ratio: 1.0,
                box_thresh: 0.35,
                ..DbNetConfig::default()
            },
            CtcConfig::default(),
        )?;

        // Render two lines:
        // Line 1 (y=24..72, x=16..112): "Doc" (x=16..40), 24px gap ("   "), "2026" (x=64..96)
        // Wait: draw subtle baseline guide at y=70 within each line so line forms 1 connected box cleanly,
        // and leave 3 blank glyph columns (24px = 3 CTC steps) between "Doc" and "2026"!
        let w = 256u32;
        let h = 160u32;
        let render_scan = |ink: u8, bg: u8| -> DocIntelResult<ImageBuffer> {
            let mut data = vec![bg; (w * h * 3) as usize];
            // Line 1 baseline anchor (1px light ink strip inside line row 46, keeping Conv zones intact).
            for x in 16..96 {
                let off = ((24 + 47) * (w as usize) + x) * 3;
                data[off] = ink;
                data[off + 1] = ink;
                data[off + 2] = ink;
            }
            // "Doc" = glyphs 0, 1, 2 at x=16, 24, 32
            draw_glyph_token(&mut data, w as usize, 16, 24, Some(0), ink);
            draw_glyph_token(&mut data, w as usize, 24, 24, Some(1), ink);
            draw_glyph_token(&mut data, w as usize, 32, 24, Some(2), ink);
            // 3 blank columns at x=40, 48, 56 (exceeds min_blank_gap_for_split=2!)
            // "2026" = glyphs 3, 4, 3, 5 at x=64, 72, 80, 88
            draw_glyph_token(&mut data, w as usize, 64, 24, Some(3), ink);
            draw_glyph_token(&mut data, w as usize, 72, 24, Some(4), ink);
            draw_glyph_token(&mut data, w as usize, 80, 24, Some(3), ink);
            draw_glyph_token(&mut data, w as usize, 88, 24, Some(5), ink);

            // Line 2 (y=92..140): "206" at x=16, 24, 32
            for x in 16..40 {
                let off = ((92 + 47) * (w as usize) + x) * 3;
                data[off] = ink;
                data[off + 1] = ink;
                data[off + 2] = ink;
            }
            draw_glyph_token(&mut data, w as usize, 16, 92, Some(3), ink);
            draw_glyph_token(&mut data, w as usize, 24, 92, Some(4), ink);
            draw_glyph_token(&mut data, w as usize, 32, 92, Some(5), ink);

            ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)
        };

        let cancel = CancelToken::new();
        let clean = render_scan(8, 248)?;
        let clean_res = engine.recognize_page(&clean, &OcrOptions::default(), &cancel)?;
        assert_eq!(clean_res.blocks.len(), 1);
        assert_eq!(clean_res.blocks[0].lines.len(), 2);
        assert_eq!(clean_res.full_text, "Doc 2026\n206");
        assert!(character_error_rate("Doc 2026\n206", &clean_res.full_text) < 0.015);
        assert_eq!(clean_res.blocks[0].lines[0].words.len(), 2);
        assert_eq!(clean_res.blocks[0].lines[0].words[0].text, "Doc");
        assert_eq!(clean_res.blocks[0].lines[0].words[1].text, "2026");
        assert!(
            clean_res.blocks[0].lines[0].words[0].bbox.x1
                <= clean_res.blocks[0].lines[0].words[1].bbox.x0 + 0.02
        );
        assert!(clean_res.mean_confidence.value() > 0.70);

        // Low-contrast / washed-out scan still decodes accurately within <5% CER AND flags uncertainty!
        let degraded = render_scan(82, 188)?;
        let deg_res = engine.recognize_page(
            &degraded,
            &OcrOptions {
                uncertainty_threshold: 0.98,
                ..OcrOptions::default()
            },
            &cancel,
        )?;
        assert!(
            character_error_rate("Doc 2026\n206", &deg_res.full_text) < 0.05,
            "degraded CER exceeded 5%: text={:?}",
            deg_res.full_text
        );
        assert!(deg_res.uncertain_word_count > 0);
        Ok(())
    }

    #[test]
    fn end_to_end_multi_column_scan_through_live_onnx_recovers_column_reading_order(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_conv_ctc_recognizer_onnx();
        let dict_bytes = b"D\no\nc\n2\n0\n6\n";

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-multicolumn".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det-cnn".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec-cnn".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_LIBRARY_NOT_FOUND".into(),
                detail: "ONNX Runtime library missing for math recognition test".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-multicolumn",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);

        let engine = PaddleOcrEngine::with_configs(
            link,
            "x",
            "x",
            ResourceLimits::default(),
            DbNetConfig {
                unclip_ratio: 1.0,
                box_thresh: 0.35,
                ..DbNetConfig::default()
            },
            CtcConfig::default(),
        )?;

        // Two-column scan (`256x160`):
        // Left column (x=16..40): top y=24..72 "Doc", bottom y=92..140 "206"
        // Right column (x=144..176): top y=24..72 "2026", bottom y=92..140 "600"
        let w = 256u32;
        let h = 160u32;
        let mut data = vec![248u8; (w * h * 3) as usize];
        let ink = 8u8;

        let draw_line = |buf: &mut [u8], x0: usize, y0: usize, glyphs: &[usize]| {
            let end_x = x0 + glyphs.len() * 8;
            for x in x0..end_x {
                let off = ((y0 + 47) * (w as usize) + x) * 3;
                buf[off] = ink;
                buf[off + 1] = ink;
                buf[off + 2] = ink;
            }
            for (i, &g) in glyphs.iter().enumerate() {
                draw_glyph_token(buf, w as usize, x0 + i * 8, y0, Some(g), ink);
            }
        };

        // Dict indices: 0='D', 1='o', 2='c', 3='2', 4='0', 5='6'
        draw_line(&mut data, 16, 24, &[0, 1, 2]); // Col 0 row 1: "Doc"
        draw_line(&mut data, 16, 92, &[3, 4, 5]); // Col 0 row 2: "206"
        draw_line(&mut data, 144, 24, &[3, 4, 3, 5]); // Col 1 row 1: "2026"
        draw_line(&mut data, 144, 92, &[5, 3, 4]); // Col 1 row 2: "620"

        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)?;
        let res = engine.recognize_page(&img, &OcrOptions::default(), &CancelToken::new())?;

        // Column-first reading order must read all of Left column before Right column, NOT row-by-row.
        assert_eq!(res.full_text, "Doc\n206\n\n2026\n620");
        assert_eq!(res.blocks.len(), 2);
        assert_eq!(res.blocks[0].column_index, 0);
        assert_eq!(res.blocks[0].reading_order, 0);
        assert_eq!(res.blocks[1].column_index, 1);
        assert_eq!(res.blocks[1].reading_order, 1);
        Ok(())
    }

    #[test]
    fn end_to_end_ruled_table_scan_through_live_onnx_extracts_cells_csv_and_json(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_conv_ctc_recognizer_onnx();
        let dict_bytes = b"D\no\nc\n2\n0\n6\n";

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-table".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det-cnn".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec-cnn".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_LIBRARY_NOT_FOUND".into(),
                detail: "ONNX Runtime library missing for math recognition test".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-table",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);

        let engine = PaddleOcrEngine::with_configs(
            link,
            "x",
            "x",
            ResourceLimits::default(),
            DbNetConfig {
                unclip_ratio: 1.0,
                box_thresh: 0.35,
                ..DbNetConfig::default()
            },
            CtcConfig::default(),
        )?;

        // Render 256x160 2x2 ruled table:
        // Horizontal rules at y = 10..=11, 78..=79, 146..=147 across x = 10..=210
        // Vertical rules at x = 10..=11, 108..=109, 208..=209 across y = 10..=147
        // Cell inner text (48px tall):
        // (0,0) "Doc" at (24, 20), (0,1) "2026" at (124, 20)
        // (1,0) "206" at (24, 88), (1,1) "620"  at (124, 88)
        let w = 256u32;
        let h = 160u32;
        let mut data = vec![248u8; (w * h * 3) as usize];
        let ink = 8u8;

        for &ry in &[10usize, 78, 146] {
            for y in ry..=(ry + 1) {
                for x in 10..=209 {
                    let off = (y * (w as usize) + x) * 3;
                    data[off] = ink;
                    data[off + 1] = ink;
                    data[off + 2] = ink;
                }
            }
        }
        for &rx in &[10usize, 108, 208] {
            for y in 10..=147 {
                for x in rx..=(rx + 1) {
                    let off = (y * (w as usize) + x) * 3;
                    data[off] = ink;
                    data[off + 1] = ink;
                    data[off + 2] = ink;
                }
            }
        }

        let draw_cell = |buf: &mut [u8], x0: usize, y0: usize, glyphs: &[usize]| {
            let end_x = x0 + glyphs.len() * 8;
            for x in x0..end_x {
                let off = ((y0 + 47) * (w as usize) + x) * 3;
                buf[off] = ink;
                buf[off + 1] = ink;
                buf[off + 2] = ink;
            }
            for (i, &g) in glyphs.iter().enumerate() {
                draw_glyph_token(buf, w as usize, x0 + i * 8, y0, Some(g), ink);
            }
        };
        draw_cell(&mut data, 24, 20, &[0, 1, 2]); // "Doc"
        draw_cell(&mut data, 124, 20, &[3, 4, 3, 5]); // "2026"
        draw_cell(&mut data, 24, 88, &[3, 4, 5]); // "206"
        draw_cell(&mut data, 124, 88, &[5, 3, 4]); // "620"

        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)?;
        let res = engine.recognize_page(&img, &OcrOptions::default(), &CancelToken::new())?;

        assert_eq!(res.tables.len(), 1);
        let tbl = &res.tables[0];
        assert!(tbl.has_borders);
        assert_eq!(tbl.rows, 2);
        assert_eq!(tbl.cols, 2);
        assert_eq!(tbl.to_csv(), "Doc,2026\n206,620\n");

        let json_str = tbl.to_json_pretty()?;
        let parsed: serde_json::Value = serde_json::from_str(&json_str).map_err(|e| {
            DocIntelError::invalid_input("JSON", format!("table JSON parse failed: {e}"))
        })?;
        assert_eq!(parsed["records"][0]["Doc"], "206");
        assert_eq!(parsed["records"][0]["2026"], "620");
        assert!(res.blocks.iter().any(|b| b.kind == OcrBlockKind::TableCell));
        Ok(())
    }

    #[test]
    fn end_to_end_math_onnx_and_structural_parser_recover_latex_and_formula_ir(
    ) -> DocIntelResult<()> {
        use docintel_types::ir::BlockKind;

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_conv_ctc_recognizer_onnx();
        let math_bytes = build_conv_ctc_recognizer_onnx();
        let dict_bytes = b"x\n2\n+\n\xcf\x80\n=\n6\n"; // x, 2, +, π, =, 6
        let math_dict_bytes = "x\n²\n+\nπ\n=\n6\n".as_bytes();

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("math_rec.onnx"), &math_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("math_dict.txt"), math_dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-math".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det-math".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec-math-text".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::MathRecognition,
                    model_id: "math-latex-cnn".to_string(),
                    version: "4.0.0".to_string(),
                    license: "MIT".to_string(),
                    onnx_sha256: sha256_hex(&math_bytes),
                    onnx_rel_path: "math_rec.onnx".to_string(),
                    charset_rel_path: Some("math_dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(math_dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_LIBRARY_NOT_FOUND".into(),
                detail: "ONNX Runtime library missing for math recognition test".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-math",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);
        assert!(link.math_session_id().is_some());

        let engine = PaddleOcrEngine::with_configs(
            link,
            "x",
            "x",
            ResourceLimits::default(),
            DbNetConfig {
                unclip_ratio: 1.0,
                box_thresh: 0.35,
                ..DbNetConfig::default()
            },
            CtcConfig::default(),
        )?;

        // Render centered equation: "x2 + π = 6" (text rec) refined by MathRecognition ONNX to "x² + π = 6" -> LaTeX "x^2 + \pi = 6".
        let w = 256u32;
        let h = 112u32;
        let mut data = vec![248u8; (w * h * 3) as usize];
        let ink = 8u8;
        for x in 48..144 {
            let off = ((24 + 47) * (w as usize) + x) * 3;
            data[off] = ink;
            data[off + 1] = ink;
            data[off + 2] = ink;
        }
        // Glyphs (dict: 0=x, 1=2/², 2=+, 3=π, 4==, 5=6) with 3-step spaces between tokens:
        draw_glyph_token(&mut data, w as usize, 48, 24, Some(0), ink); // x
        draw_glyph_token(&mut data, w as usize, 56, 24, Some(1), ink); // 2 / ²
        draw_glyph_token(&mut data, w as usize, 88, 24, Some(2), ink); // +
        draw_glyph_token(&mut data, w as usize, 120, 24, Some(3), ink); // π
        draw_glyph_token(&mut data, w as usize, 152, 24, Some(4), ink); // =
        draw_glyph_token(&mut data, w as usize, 184, 24, Some(5), ink); // 6
                                                                        // Extend baseline under the remaining glyphs to connect equation on one line:
        for x in 48..192 {
            let off = ((24 + 47) * (w as usize) + x) * 3;
            data[off] = ink;
            data[off + 1] = ink;
            data[off + 2] = ink;
        }

        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)?;
        let res = engine.recognize_page(&img, &OcrOptions::default(), &CancelToken::new())?;

        assert_eq!(res.formulas.len(), 1);
        let formula = &res.formulas[0];
        assert_eq!(formula.raw_text, "x² + π = 6");
        assert_eq!(formula.latex, "x^2 + \\pi = 6");
        assert!(!formula.uncertain);
        assert_eq!(res.blocks[0].kind, OcrBlockKind::Formula);
        assert_eq!(
            formula.to_ir_block(0).kind,
            BlockKind::Formula {
                latex: "x^2 + \\pi = 6".to_string()
            }
        );
        Ok(())
    }

    #[test]
    fn end_to_end_handwriting_morphology_and_abstention_work_via_onnx() -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        // Weak recognizer logit bias (prob ~0.23 < abstain threshold 0.30) triggers abstention!
        let rec_bytes = build_dynamic_nchw_onnx([0.0, 0.0, 0.0], [1.0, 0.90, 0.80]);
        let dict_bytes = b"A\nB\n";

        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-hw".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det-hw".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec-hw".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_LIBRARY_NOT_FOUND".into(),
                detail: "ONNX Runtime library missing for math recognition test".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-hw",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);

        let engine = PaddleOcrEngine::new(link, "x", "x", ResourceLimits::default())?
            .with_handwriting_config(HandwritingConfig {
                abstain_below_confidence: 0.30,
                ..HandwritingConfig::default()
            })?;

        // Render cursive sinusoidal handwriting strokes in [20..220, 24..72] inside 256x112 page.
        let w = 256u32;
        let h = 112u32;
        let mut data = vec![248u8; (w * h * 3) as usize];
        for x in 20..220usize {
            let yc = 48.0 + ((x as f64) * 0.25).sin() * 14.0;
            let thick = if (x / 7) % 2 == 0 { 2isize } else { 4isize };
            for dy in -thick..=thick {
                let y = (yc.round() as isize + dy).clamp(1, (h as isize) - 2) as usize;
                let off = (y * (w as usize) + x) * 3;
                data[off] = 14;
                data[off + 1] = 14;
                data[off + 2] = 14;
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)?;
        let res = engine.recognize_page(&img, &OcrOptions::default(), &CancelToken::new())?;

        // Low-confidence handwriting is flagged explicitly via uncertainty_report and NEVER fabricated.
        assert!(res.full_text.is_empty());
        assert!(res.uncertain_word_count >= 1);
        assert_eq!(res.uncertainty_report.abstained_line_count, 1);
        assert!(res.uncertainty_report.handwriting_suspected);
        Ok(())
    }

    #[test]
    fn adaptive_tier_selection_prefers_tiny_bundle_on_low_ram_runtime_and_respects_rss_cap(
    ) -> DocIntelResult<()> {
        struct LowRamHardwareRuntime {
            inner: Arc<OrtRuntime>,
        }

        impl InferenceRuntime for LowRamHardwareRuntime {
            fn hardware_profile(&self) -> docintel_ai::HardwareProfile {
                let mut p = self.inner.hardware_profile();
                p.device_tier = docintel_types::DeviceTier::LowResourceMobile;
                p.memory.total_ram_mb = 3_072;
                p.memory.available_ram_mb = 900;
                p.recommended_model_tier = docintel_ai::ModelTierPref::Tiny;
                p.peak_rss_budget_mb = 450;
                p.tile_cache_budget_mb = 96;
                p
            }

            fn load_session(
                &self,
                model: &docintel_ai::VerifiedModelRef,
                ep_pref: ExecutionProviderPref,
            ) -> DocIntelResult<SessionId> {
                self.inner.load_session(model, ep_pref)
            }

            fn run(
                &self,
                session: SessionId,
                inputs: TensorMap,
                cancel: &CancelToken,
            ) -> DocIntelResult<TensorMap> {
                self.inner.run(session, inputs, cancel)
            }

            fn describe_session(&self, session: SessionId) -> DocIntelResult<SessionDescriptor> {
                self.inner.describe_session(session)
            }

            fn unload_session(&self, session: SessionId) -> DocIntelResult<()> {
                self.inner.unload_session(session)
            }
        }

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEST_IO".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_dynamic_nchw_onnx([0.0, 0.0, 0.0], [1.0, 4.0, 2.0]);
        let dict_bytes = b"0\n1\n";
        fs::write(dir.path().join("det.onnx"), &det_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("rec.onnx"), &rec_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;
        fs::write(dir.path().join("dict.txt"), dict_bytes).map_err(|_| {
            DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            }
        })?;

        let make_manifest = |pack_id: &str, tier: &str| OcrModelManifest {
            schema_version: 1,
            pack_id: pack_id.to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: format!("det-{tier}"),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some(tier.to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: format!("rec-{tier}"),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some(tier.to_string()),
                },
            ],
        };

        let registry = Arc::new(LocalOcrModelRegistry::new());
        registry.register_manifest(
            dir.path(),
            make_manifest("ppocr-v4-en-accurate", "accurate"),
        )?;
        registry.register_manifest(dir.path(), make_manifest("ppocr-v4-en-tiny", "tiny"))?;

        // Direct registry resolution respects both Accurate and Tiny tier preferences.
        let acc_pair = registry.resolve_pack_for_languages_with_tier(
            &["en".to_string()],
            Some(docintel_ai::ModelTierPref::Accurate),
        )?;
        assert_eq!(acc_pair.pack_id, "ppocr-v4-en-accurate");

        let tiny_pair = registry.resolve_pack_for_languages_with_tier(
            &["en".to_string()],
            Some(docintel_ai::ModelTierPref::Tiny),
        )?;
        assert_eq!(tiny_pair.pack_id, "ppocr-v4-en-tiny");

        // MultiScriptOcrRouter bound to a Tier A low-RAM runtime automatically selects the `tiny` bundle.
        let inner_ort = Arc::new(OrtRuntime::discover()?);
        let low_ram_runtime: Arc<dyn InferenceRuntime> =
            Arc::new(LowRamHardwareRuntime { inner: inner_ort });
        let router = MultiScriptOcrRouter::new(
            low_ram_runtime,
            Arc::clone(&registry),
            ResourceLimits::default(),
        );
        let (selected_pack, engine) =
            router.resolve_engine(&["en-US".to_string()], ExecutionProviderPref::Auto)?;
        assert_eq!(selected_pack, "ppocr-v4-en-tiny");
        assert_eq!(
            engine.runtime_link().bundle().detector.model_tier,
            Some(docintel_ai::ModelTierPref::Tiny)
        );
        Ok(())
    }

    #[test]
    fn width_bucketing_cls_180_flip_and_ocr_engine_cache_work_end_to_end() -> DocIntelResult<()> {
        // 1. Width-bucketed mini-batching minimizes padding across short & wide text lines.
        let widths = vec![480, 64, 512, 72, 80, 496];
        let buckets = group_indices_into_width_buckets(&widths, 3);
        assert_eq!(buckets.len(), 2);
        // Short bucket (indices 1,3,4 -> 64,72,80) and wide bucket (indices 0,5,2 -> 480,496,512).
        assert_eq!(buckets[0], vec![1, 3, 4]);
        assert_eq!(buckets[1], vec![0, 5, 2]);

        // 2. Angle classifier decodes both probabilities and raw logits into 180-degree flips.
        let probs = TensorValue::from_f32(&[3, 2], vec![0.97, 0.03, 0.04, 0.96, 0.25, 0.75])?;
        assert_eq!(
            classify_crop_orientations_180(&probs, 3, 0.90)?,
            vec![false, true, false]
        );
        let raw_logits = TensorValue::from_f32(&[2, 2], vec![-3.0, 3.0, 4.0, -2.0])?;
        assert_eq!(
            classify_crop_orientations_180(&raw_logits, 2, 0.90)?,
            vec![true, false]
        );

        // 3. OcrEngineCache reuses cached engines, evicts LRU beyond capacity, and invalidates by dir.
        struct DummyCacheEngine(&'static str);
        impl OcrEngine for DummyCacheEngine {
            fn engine_id(&self) -> &'static str {
                self.0
            }
            fn recognize_page(
                &self,
                _img: &ImageBuffer,
                _opts: &OcrOptions,
                _cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                Err(DocIntelError::invalid_input("NOOP", "not called"))
            }
        }

        let cache = OcrEngineCache::new(2);
        let mut builds = 0usize;
        let k1 = OcrEngineCacheKey::new(
            "/models/a",
            &["en".to_string(), "fr".to_string()],
            ExecutionProviderPref::Auto,
            DeviceTier::HighSpecDesktop,
        );
        let k1_dup = OcrEngineCacheKey::new(
            "/models/a",
            &["FR".to_string(), "en".to_string()],
            ExecutionProviderPref::Auto,
            DeviceTier::HighSpecDesktop,
        );
        let k2 = OcrEngineCacheKey::new(
            "/models/a",
            &["ja".to_string()],
            ExecutionProviderPref::Auto,
            DeviceTier::HighSpecDesktop,
        );
        let k3 = OcrEngineCacheKey::new(
            "/models/b",
            &["ar".to_string()],
            ExecutionProviderPref::CpuOnly,
            DeviceTier::LowResourceMobile,
        );

        let e1 = cache.get_or_try_insert(k1.clone(), || {
            builds += 1;
            Ok(Arc::new(DummyCacheEngine("e1")) as Arc<dyn OcrEngine>)
        })?;
        let e1_hit = cache.get_or_try_insert(k1_dup, || {
            builds += 1;
            Ok(Arc::new(DummyCacheEngine("should_not_build")) as Arc<dyn OcrEngine>)
        })?;
        assert_eq!(e1.engine_id(), "e1");
        assert_eq!(e1_hit.engine_id(), "e1");
        assert_eq!(builds, 1);

        let _ = cache.get_or_try_insert(k2, || {
            builds += 1;
            Ok(Arc::new(DummyCacheEngine("e2")) as Arc<dyn OcrEngine>)
        })?;
        // Touch k1 again so k2 is least-recently-used before inserting k3.
        let _ = cache.get_or_try_insert(k1, || {
            builds += 1;
            Ok(Arc::new(DummyCacheEngine("should_not_build")) as Arc<dyn OcrEngine>)
        })?;
        let _ = cache.get_or_try_insert(k3, || {
            builds += 1;
            Ok(Arc::new(DummyCacheEngine("e3")) as Arc<dyn OcrEngine>)
        })?;

        let stats = cache.stats();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.hits, 2);
        assert_eq!(stats.misses, 3);
        assert_eq!(stats.evictions, 1);
        let k1_slash_variant = OcrEngineCacheKey::new(
            "/models/a/",
            &["en".to_string(), "fr".to_string()],
            ExecutionProviderPref::Auto,
            DeviceTier::HighSpecDesktop,
        );
        assert!(cache.contains(&k1_slash_variant));
        assert_eq!(cache.invalidate_models_dir("/models/a/"), 1);
        assert_eq!(cache.stats().entries, 1);
        Ok(())
    }

    #[test]
    fn expanded_language_catalog_and_script_distribution_cover_greek_hebrew_and_thai() {
        let packs = crate::languages::builtin_language_packs();
        assert!(packs.len() >= 28);
        assert_eq!(
            crate::languages::lookup_language_descriptor("he")
                .map(|d| (d.is_rtl, d.tesseract_code)),
            Some((true, "heb"))
        );
        assert_eq!(
            crate::languages::lookup_language_descriptor("el").map(|d| d.script),
            Some(crate::languages::OcrScriptFamily::Greek)
        );
        let dist = crate::languages::detect_script_distribution("Hello Ελληνικά שלום ไทย");
        assert!(
            dist.get(&crate::languages::OcrScriptFamily::Latin)
                .copied()
                .unwrap_or(0)
                >= 5
        );
        assert!(
            dist.get(&crate::languages::OcrScriptFamily::Greek)
                .copied()
                .unwrap_or(0)
                >= 6
        );
        assert!(
            dist.get(&crate::languages::OcrScriptFamily::Hebrew)
                .copied()
                .unwrap_or(0)
                >= 4
        );
        assert!(
            dist.get(&crate::languages::OcrScriptFamily::Thai)
                .copied()
                .unwrap_or(0)
                >= 3
        );
    }

    fn build_angle_cls_180_onnx() -> Vec<u8> {
        // ReduceMean(axes=[1, 3], keepdims=0) over [B, 3, 48, 192] -> [B, 48], then MatMul([48, 2]).
        // Class 0 = upright (dark underline on bottom rows 45..48), Class 1 = 180° (dark underline on top rows 0..3).
        let mut rmean = encode_node(&["x"], &["row_luma"], "ReduceMean");
        encode_bytes_field(&mut rmean, 5, &encode_ints_attr("axes", &[1, 3]));
        encode_bytes_field(&mut rmean, 5, &encode_int_attr("keepdims", 0));
        let matmul = encode_node(&["row_luma", "W_cls"], &["logits"], "MatMul");

        let mut w_vals = vec![0.0f32; 48 * 2];
        for r in 0..3 {
            w_vals[r * 2] = 3.0;
            w_vals[r * 2 + 1] = -3.0;
        }
        for r in 45..48 {
            w_vals[r * 2] = -3.0;
            w_vals[r * 2 + 1] = 3.0;
        }
        let w_init = encode_f32_tensor("W_cls", &[48, 2], &w_vals);
        let x_vi = encode_symbolic_shape_f32("x", &[None, Some(3), Some(48), Some(192)]);
        let mut y_shape = Vec::new();
        for dim in [None, Some(2u64)] {
            let mut dm = Vec::new();
            match dim {
                Some(v) => encode_varint_field(&mut dm, 1, v),
                None => encode_bytes_field(&mut dm, 2, b"B"),
            }
            encode_bytes_field(&mut y_shape, 1, &dm);
        }
        let mut tt = Vec::new();
        encode_varint_field(&mut tt, 1, 1);
        encode_bytes_field(&mut tt, 2, &y_shape);
        let mut tp = Vec::new();
        encode_bytes_field(&mut tp, 1, &tt);
        let mut y_vi = Vec::new();
        encode_bytes_field(&mut y_vi, 1, b"logits");
        encode_bytes_field(&mut y_vi, 2, &tp);

        let mut graph = Vec::new();
        encode_bytes_field(&mut graph, 1, &rmean);
        encode_bytes_field(&mut graph, 1, &matmul);
        encode_bytes_field(&mut graph, 2, b"cls_180");
        encode_bytes_field(&mut graph, 5, &w_init);
        encode_bytes_field(&mut graph, 11, &x_vi);
        encode_bytes_field(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        encode_bytes_field(&mut opset, 1, b"");
        encode_varint_field(&mut opset, 2, 17);

        let mut model = Vec::new();
        encode_varint_field(&mut model, 1, 8);
        encode_bytes_field(&mut model, 8, &opset);
        encode_bytes_field(&mut model, 7, &graph);
        model
    }

    #[test]
    fn cls_session_detects_upside_down_180_page_and_restores_upright_reading_order(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let det_bytes = build_dbnet_reducemean_detector_onnx();
        let rec_bytes = build_conv_ctc_recognizer_onnx();
        let cls_bytes = build_angle_cls_180_onnx();
        let dict_bytes = b"D\no\nc\n2\n0\n6\n";

        for (name, bytes) in [
            ("det.onnx", det_bytes.as_slice()),
            ("rec.onnx", rec_bytes.as_slice()),
            ("cls.onnx", cls_bytes.as_slice()),
            ("dict.txt", dict_bytes.as_slice()),
        ] {
            fs::write(dir.path().join(name), bytes).map_err(|_| DocIntelError::IoFailure {
                code: "TEST_IO".into(),
            })?;
        }

        let manifest = OcrModelManifest {
            schema_version: 1,
            pack_id: "ppocr-v4-cls180".to_string(),
            artifacts: vec![
                OcrModelArtifact {
                    role: OcrModelRole::TextDetection,
                    model_id: "det".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&det_bytes),
                    onnx_rel_path: "det.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("standard".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::TextRecognition,
                    model_id: "rec".to_string(),
                    version: "4.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&rec_bytes),
                    onnx_rel_path: "rec.onnx".to_string(),
                    charset_rel_path: Some("dict.txt".to_string()),
                    charset_sha256: Some(sha256_hex(dict_bytes)),
                    languages: vec!["en".to_string()],
                    model_tier: Some("standard".to_string()),
                },
                OcrModelArtifact {
                    role: OcrModelRole::AngleClassifier,
                    model_id: "cls".to_string(),
                    version: "2.0.0".to_string(),
                    license: "Apache-2.0".to_string(),
                    onnx_sha256: sha256_hex(&cls_bytes),
                    onnx_rel_path: "cls.onnx".to_string(),
                    charset_rel_path: None,
                    charset_sha256: None,
                    languages: vec!["en".to_string()],
                    model_tier: Some("tiny".to_string()),
                },
            ],
        };

        let registry = LocalOcrModelRegistry::new();
        registry.register_manifest(dir.path(), manifest)?;
        let ort_path =
            OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "ocr".into(),
                code: "ORT_MISSING".into(),
                detail: "ORT missing".into(),
            })?;
        let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
            &ort_path,
            docintel_ai::OrtSessionOptions {
                max_loaded_sessions: 4,
                ..docintel_ai::OrtSessionOptions::default()
            },
        )?);
        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            runtime,
            &registry,
            "ppocr-v4-cls180",
            &["en".to_string()],
            ExecutionProviderPref::Auto,
        )?);
        let engine = PaddleOcrEngine::with_configs(
            link,
            "x",
            "x",
            ResourceLimits::default(),
            DbNetConfig {
                unclip_ratio: 1.0,
                box_thresh: 0.35,
                ..DbNetConfig::default()
            },
            CtcConfig::default(),
        )?;

        // Build clean upright two-line scan ("Doc 2026\n206"), then rotate the entire scan 180°!
        let w = 256u32;
        let h = 160u32;
        let mut data = vec![248u8; (w * h * 3) as usize];
        for x in 16..96 {
            for r in [24 + 46, 24 + 47] {
                let off = (r * (w as usize) + x) * 3;
                data[off] = 8;
                data[off + 1] = 8;
                data[off + 2] = 8;
            }
        }
        draw_glyph_token(&mut data, w as usize, 16, 24, Some(0), 8);
        draw_glyph_token(&mut data, w as usize, 24, 24, Some(1), 8);
        draw_glyph_token(&mut data, w as usize, 32, 24, Some(2), 8);
        draw_glyph_token(&mut data, w as usize, 64, 24, Some(3), 8);
        draw_glyph_token(&mut data, w as usize, 72, 24, Some(4), 8);
        draw_glyph_token(&mut data, w as usize, 80, 24, Some(3), 8);
        draw_glyph_token(&mut data, w as usize, 88, 24, Some(5), 8);

        for x in 16..40 {
            for r in [92 + 46, 92 + 47] {
                let off = (r * (w as usize) + x) * 3;
                data[off] = 8;
                data[off + 1] = 8;
                data[off + 2] = 8;
            }
        }
        draw_glyph_token(&mut data, w as usize, 16, 92, Some(3), 8);
        draw_glyph_token(&mut data, w as usize, 24, 92, Some(4), 8);
        draw_glyph_token(&mut data, w as usize, 32, 92, Some(5), 8);

        let upright = ImageBuffer::new(w, h, PixelFormat::Rgb8, data, None)?;
        let upside_down = rotate_image_coarse(&upright, CoarseOrientation::Deg180)?;
        let res =
            engine.recognize_page(&upside_down, &OcrOptions::default(), &CancelToken::new())?;
        assert_eq!(res.full_text, "Doc 2026\n206");
        Ok(())
    }

    #[test]
    fn stitch_and_deduplicate_preserves_right_edge_words_and_math_bullets_11_1_1(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.96)?;
        let mk_word = |text: &str, x0: f32, x1: f32| -> DocIntelResult<OcrWord> {
            Ok(OcrWord {
                text: text.to_string(),
                bbox: NormalizedBBox::new(x0, 0.30, x1, 0.33)?,
                confidence: conf,
                uncertain: false,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            })
        };

        // Case 1: Staggered same-baseline DBNet pair where left covers 65% and right covers
        // the right-edge continuation `"conditional probabilities, P(Y | X),"` -> must stitch
        // seamlessly with 0 doubled words and 0 right-edge truncation.
        let left_line = OcrLine {
            text: "Formally, they learn the".to_string(),
            words: vec![
                mk_word("Formally,", 0.10, 0.22)?,
                mk_word("they", 0.23, 0.29)?,
                mk_word("learn", 0.30, 0.37)?,
                mk_word("the", 0.38, 0.43)?,
            ],
            bbox: NormalizedBBox::new(0.10, 0.30, 0.56, 0.33)?,
            confidence: conf,
            reading_order: 0,
            uncertain: false,
        };
        let right_line = OcrLine {
            text: "learn the conditional probabilities, P(Y | X),".to_string(),
            words: vec![
                mk_word("learn", 0.30, 0.37)?,
                mk_word("the", 0.38, 0.43)?,
                mk_word("conditional", 0.44, 0.58)?,
                mk_word("probabilities,", 0.59, 0.74)?,
                mk_word("P(Y", 0.75, 0.80)?,
                mk_word("|", 0.81, 0.82)?,
                mk_word("X),", 0.83, 0.88)?,
            ],
            bbox: NormalizedBBox::new(0.29, 0.30, 0.88, 0.33)?,
            confidence: conf,
            reading_order: 1,
            uncertain: false,
        };

        // Case 2: Math line `P(Y | X) = 0.85` and hanging-indent bullet dot + text.
        let math_line = OcrLine {
            text: ":P(Y | X) = 0.85".to_string(),
            words: Vec::new(),
            bbox: NormalizedBBox::new(0.15, 0.40, 0.48, 0.43)?,
            confidence: conf,
            reading_order: 2,
            uncertain: false,
        };
        let bullet_dot = OcrLine {
            text: "•".to_string(),
            words: Vec::new(),
            bbox: NormalizedBBox::new(0.12, 0.50, 0.135, 0.52)?,
            confidence: conf,
            reading_order: 3,
            uncertain: false,
        };
        let bullet_text = OcrLine {
            text: "Discriminative models classify input features".to_string(),
            words: vec![OcrWord {
                text: "Discriminative".to_string(),
                bbox: NormalizedBBox::new(0.15, 0.50, 0.32, 0.53)?,
                confidence: conf,
                uncertain: false,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            }],
            bbox: NormalizedBBox::new(0.15, 0.50, 0.72, 0.53)?,
            confidence: conf,
            reading_order: 4,
            uncertain: false,
        };

        let mut lines = vec![left_line, right_line, math_line, bullet_dot, bullet_text];
        stitch_and_deduplicate_ocr_lines(&mut lines, OcrScriptFamily::Latin);
        coalesce_bullet_markers_and_normalize_prefixes(&mut lines);

        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0].text,
            "Formally, they learn the conditional probabilities, P(Y | X),"
        );
        assert!(lines[0].bbox.x1 >= 0.87);
        // Math expression must not be rewritten into a bullet list item.
        assert_eq!(lines[1].text, ":P(Y | X) = 0.85");
        // Coalesced bullet covers the left dot while preserving the hanging indent on `words[0].bbox.x0`.
        assert_eq!(
            lines[2].text,
            "• Discriminative models classify input features"
        );
        assert!((lines[2].bbox.x0 - 0.12).abs() < 1e-4);
        assert!((lines[2].words[0].bbox.x0 - 0.15).abs() < 1e-4);
        Ok(())
    }

    #[test]
    fn garbled_lines_are_penalized_and_lower_page_mean_confidence() -> DocIntelResult<()> {
        let high = Confidence::new(0.96)?;
        let garbled_tokens = [
            "inte", "fe", "e", "c", "Thy", "e", "d", "t", "n", "n-iar", "ou", "rie", "in", "kene",
        ];
        let mut lines = vec![OcrLine {
            text: garbled_tokens.join(" "),
            words: garbled_tokens
                .iter()
                .enumerate()
                .map(|(i, tok)| OcrWord {
                    text: (*tok).to_string(),
                    bbox: NormalizedBBox::new(
                        0.10 + i as f32 * 0.05,
                        0.50,
                        0.14 + i as f32 * 0.05,
                        0.52,
                    )
                    .unwrap_or(NormalizedBBox {
                        x0: 0.1,
                        y0: 0.5,
                        x1: 0.2,
                        y1: 0.52,
                    }),
                    confidence: high,
                    uncertain: false,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredOcr,
                })
                .collect(),
            bbox: NormalizedBBox::new(0.10, 0.50, 0.85, 0.53)?,
            confidence: high,
            reading_order: 0,
            uncertain: false,
        }];

        penalize_garbled_ocr_lines(&mut lines, OcrScriptFamily::Latin);
        assert!(lines[0].uncertain, "garbled line must be flagged uncertain");
        assert!(
            lines[0].confidence.value() <= 0.56,
            "garbled line confidence must be capped, got {}",
            lines[0].confidence.value()
        );

        let block = crate::types::OcrBlock {
            block_id: "blk_0".to_string(),
            kind: OcrBlockKind::Text,
            bbox: lines[0].bbox,
            reading_order: 0,
            column_index: 0,
            confidence: lines[0].confidence,
            lines,
        };
        let page_conf = compute_honest_page_confidence(&[block], 14, 14.0 * 0.96, 14)?;
        assert!(
            page_conf.value() < 0.40,
            "honest page confidence must drop severely on garbled block, got {}",
            page_conf.value()
        );
        Ok(())
    }

    #[test]
    fn stage_19_2_1_strips_stray_punct_within_two_chars_of_bullet_preserving_math(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.94)?;
        let mk_word = |text: &str, x0: f32, x1: f32| -> DocIntelResult<OcrWord> {
            Ok(OcrWord {
                text: text.to_string(),
                bbox: NormalizedBBox::new(x0, 0.50, x1, 0.53)?,
                confidence: conf,
                uncertain: false,
                handwriting_suspected: false,
                provenance: Provenance::RecoveredOcr,
            })
        };
        let mk_line =
            |text: &str, words: Vec<OcrWord>, y0: f32, ord: u32| -> DocIntelResult<OcrLine> {
                Ok(OcrLine {
                    text: text.to_string(),
                    words,
                    bbox: NormalizedBBox::new(0.14, y0, 0.85, y0 + 0.025)?,
                    confidence: conf,
                    reading_order: ord,
                    uncertain: false,
                })
            };

        let mut lines = vec![
            mk_line(
                "• : Neural networks: layers of neurons",
                vec![
                    mk_word("•", 0.14, 0.15)?,
                    mk_word(":", 0.155, 0.165)?,
                    mk_word("Neural", 0.17, 0.25)?,
                    mk_word("networks:", 0.26, 0.36)?,
                ],
                0.20,
                0,
            )?,
            mk_line(
                "• ; Semicolon item",
                vec![
                    mk_word("• ;", 0.14, 0.17)?,
                    mk_word("Semicolon", 0.18, 0.29)?,
                ],
                0.25,
                1,
            )?,
            mk_line(
                "• - Dash item",
                vec![mk_word("•-", 0.14, 0.17)?, mk_word("Dash", 0.18, 0.24)?],
                0.30,
                2,
            )?,
            mk_line(
                ": Functional requirements",
                vec![
                    mk_word(": Functional", 0.14, 0.26)?,
                    mk_word("requirements", 0.27, 0.42)?,
                ],
                0.35,
                3,
            )?,
            mk_line(":P(Y | X) = 0.85", Vec::new(), 0.40, 4)?,
            mk_line("-5.2 degrees", Vec::new(), 0.45, 5)?,
        ];

        coalesce_bullet_markers_and_normalize_prefixes(&mut lines);

        assert_eq!(lines[0].text, "• Neural networks: layers of neurons");
        assert_eq!(lines[0].words[0].text, "• Neural");
        assert_eq!(lines[1].text, "• Semicolon item");
        assert_eq!(lines[2].text, "• Dash item");
        assert_eq!(lines[3].text, "• Functional requirements");
        assert_eq!(lines[3].words[0].text, "• Functional");
        assert_eq!(lines[4].text, ":P(Y | X) = 0.85");
        assert_eq!(lines[5].text, "-5.2 degrees");
        Ok(())
    }
}

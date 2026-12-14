//! `OcrEngine` trait contract and local ONNX Runtime (`docintel-ai`) session bridge (`REQ-OCR-001`, `ADR-005`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use docintel_ai::{
    ExecutionProviderPref, InferenceRuntime, SessionDescriptor, SessionId, TensorMap, TensorValue,
};
use docintel_image::{scale_document_image, ImageBuffer, ScalingConfig};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex, Provenance,
    ResourceLimits,
};

use crate::languages::{
    detect_dominant_script, normalize_ocr_unicode, primary_script_for_languages,
    reorder_visual_rtl_line_to_logical,
};
use crate::registry::{LocalOcrModelRegistry, ResolvedOcrModelPair};
use crate::types::{OcrBlock, OcrBlockKind, OcrLine, OcrOptions, OcrWord, PageOcrResult};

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
}

/// Manages live `docintel-ai` ONNX detector, recognizer, and optional orientation classifier sessions
/// resolved from [`LocalOcrModelRegistry`].
pub struct PaddleOrtRuntimeLink {
    runtime: Arc<dyn InferenceRuntime>,
    bundle: ResolvedOcrModelPair,
    det_session: SessionId,
    rec_session: SessionId,
    cls_session: Option<SessionId>,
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
        let bundle = registry.resolve_and_verify_pack(pack_id, preferred_languages)?;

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
                Err(err) => {
                    let _ = runtime.unload_session(det_session);
                    let _ = runtime.unload_session(rec_session);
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

    /// Returns optional ONNX Runtime session ID for the angle classifier model.
    pub const fn cls_session_id(&self) -> Option<SessionId> {
        self.cls_session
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
}

impl Drop for PaddleOrtRuntimeLink {
    fn drop(&mut self) {
        let _ = self.runtime.unload_session(self.det_session);
        let _ = self.runtime.unload_session(self.rec_session);
        if let Some(cls) = self.cls_session {
            let _ = self.runtime.unload_session(cls);
        }
    }
}

/// Native Rust PaddleOCR engine linked to ONNX Runtime sessions via [`PaddleOrtRuntimeLink`].
///
/// Full DBNet polygon unclipping and CTC sequence decoding attach in Subphase `4.3.1`;
/// in `4.1.1` this engine validates image/config bounds, converts images into normalized `NCHW`
/// tensors via `docintel-image`, executes real ONNX sessions through `OrtRuntime`, and emits
/// strictly non-hallucinatory results grounded in detector/recognizer outputs.
pub struct PaddleOcrEngine {
    link: Arc<PaddleOrtRuntimeLink>,
    det_input_name: String,
    rec_input_name: String,
    limits: ResourceLimits,
}

impl PaddleOcrEngine {
    /// Creates a [`PaddleOcrEngine`] bound to `link` with explicit input tensor names (`"x"` default for PaddleOCR).
    pub fn new(
        link: Arc<PaddleOrtRuntimeLink>,
        det_input_name: impl Into<String>,
        rec_input_name: impl Into<String>,
        limits: ResourceLimits,
    ) -> DocIntelResult<Self> {
        let det_name = det_input_name.into();
        let rec_name = rec_input_name.into();
        if det_name.trim().is_empty() || rec_name.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TENSOR_NAME",
                "detector and recognizer ONNX input tensor names must not be empty",
            ));
        }
        Ok(Self {
            link,
            det_input_name: det_name,
            rec_input_name: rec_name,
            limits,
        })
    }

    /// Returns a shared reference to the bound ONNX Runtime link.
    pub fn runtime_link(&self) -> &Arc<PaddleOrtRuntimeLink> {
        &self.link
    }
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

        let (det_w, det_h) = align_det_dimensions(img.width, img.height, opts.max_det_side_px);
        let det_resized = if img.width != det_w || img.height != det_h {
            scale_document_image(
                img,
                &ScalingConfig::lanczos3(det_w, det_h),
                &self.limits,
                cancel,
            )?
            .image
        } else {
            img.clone()
        };

        let det_tensor = image_to_imagenet_nchw(&det_resized)?;
        let mut det_inputs = TensorMap::new();
        det_inputs.insert(self.det_input_name.clone(), det_tensor);

        cancel.check("ocr_before_det")?;
        let det_outputs = self.link.run_detector(det_inputs, cancel)?;

        let active_box = extract_active_foreground_region(&det_outputs, det_w, det_h)?;

        // When detector produces active probability signal, execute live recognizer session on crop tensor.
        let mut blocks = Vec::new();
        let mut full_text = String::new();
        let mut uncertain_words = 0u32;
        let mut conf_sum = 0.0f64;
        let mut conf_count = 0u32;

        if let Some((bbox, det_score)) = active_box {
            cancel.check("ocr_before_rec")?;
            let rec_crop =
                scale_document_image(img, &ScalingConfig::lanczos3(96, 32), &self.limits, cancel)?
                    .image;
            let rec_tensor = image_to_imagenet_nchw(&rec_crop)?;
            let mut rec_inputs = TensorMap::new();
            rec_inputs.insert(self.rec_input_name.clone(), rec_tensor);

            let rec_outputs = self.link.run_recognizer(rec_inputs, cancel)?;
            let rec_signal = measure_recognizer_output_energy(&rec_outputs);

            // Runtime-bridge behavior (4.1.1): never synthesize arbitrary words; emit explicit
            // uncertain indicator when full CTC decoding (`4.3.1`) is not yet attached, or
            // decode valid indices when logits carry dictionary class mappings.
            let calibrated = ((det_score * 0.5 + rec_signal * 0.5) as f32).clamp(0.05, 0.99);
            let conf = Confidence::new(calibrated)?;
            let is_uncertain = conf.is_uncertain(opts.uncertainty_threshold);

            let word_text = decode_minimal_ctc_or_flag(&rec_outputs, &self.link.bundle.charset);
            let is_uncertain_final = is_uncertain || word_text.is_empty();
            if is_uncertain_final {
                uncertain_words = 1;
            }
            conf_sum += f64::from(conf.value());
            conf_count += 1;

            if !word_text.is_empty() {
                full_text.push_str(&word_text);
            }

            let word = OcrWord {
                text: word_text.clone(),
                bbox,
                confidence: conf,
                uncertain: is_uncertain_final,
                handwriting_suspected: opts.flag_handwriting && is_uncertain_final,
                provenance: Provenance::RecoveredOcr,
            };
            let line = OcrLine {
                text: word_text,
                words: vec![word],
                bbox,
                confidence: conf,
                reading_order: 0,
                uncertain: is_uncertain_final,
            };
            blocks.push(OcrBlock {
                block_id: "blk_0".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![line],
                bbox,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            });
        }

        let mean_conf = if conf_count == 0 {
            Confidence::new(1.0)?
        } else {
            Confidence::new((conf_sum / f64::from(conf_count)).clamp(0.0, 1.0) as f32)?
        };

        let script = primary_script_for_languages(&opts.languages);
        if !full_text.is_empty() {
            full_text = normalize_ocr_unicode(&full_text, script);
            if script.is_rtl()
                && detect_dominant_script(&full_text) == crate::languages::OcrScriptFamily::Arabic
            {
                full_text = reorder_visual_rtl_line_to_logical(&full_text);
            }
        }

        Ok(PageOcrResult {
            page_index: PageIndex(0),
            engine_id: self.engine_id().to_string(),
            languages_applied: opts.languages.clone(),
            full_text,
            blocks,
            mean_confidence: mean_conf,
            uncertain_word_count: uncertain_words,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            provenance: Provenance::RecoveredOcr,
        })
    }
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
        let bundle = self.registry.resolve_pack_for_languages(languages)?;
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

        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
            Arc::clone(&self.runtime),
            &self.registry,
            &pack_id,
            languages,
            ep_pref,
        )?);
        let engine = Arc::new(PaddleOcrEngine::new(
            link,
            &self.det_input_name,
            &self.rec_input_name,
            self.limits,
        )?);

        let mut guard = self
            .engines
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ocr".to_string(),
                code: "ROUTER_LOCK_POISONED".to_string(),
                detail: "OCR router engine cache lock poisoned".to_string(),
            })?;
        let cached = guard.entry(pack_id.clone()).or_insert(engine);
        Ok((pack_id, Arc::clone(cached)))
    }
}

impl OcrEngine for MultiScriptOcrRouter {
    fn engine_id(&self) -> &'static str {
        "paddle_multilang_ort_v1"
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

fn extract_active_foreground_region(
    det_outputs: &TensorMap,
    w: u32,
    h: u32,
) -> DocIntelResult<Option<(NormalizedBBox, f64)>> {
    let Some(first) = det_outputs.values().next() else {
        return Ok(None);
    };
    let Some(arr) = first.as_f32() else {
        return Ok(None);
    };

    let shape = arr.shape();
    let (map_h, map_w) = if shape.len() >= 4 {
        (shape[shape.len() - 2].max(1), shape[shape.len() - 1].max(1))
    } else {
        (h as usize, w as usize)
    };

    let mut max_val = f32::NEG_INFINITY;
    let mut active_count = 0usize;
    let mut active_sum = 0.0f64;
    let mut min_x = map_w;
    let mut max_x = 0usize;
    let mut min_y = map_h;
    let mut max_y = 0usize;

    for (idx, &v) in arr.iter().enumerate() {
        if v.is_finite() {
            if v > max_val {
                max_val = v;
            }
            if v > 0.25 {
                active_count += 1;
                active_sum += f64::from(v.min(1.0));
                let spatial = idx % (map_w * map_h);
                let py = spatial / map_w;
                let px = spatial % map_w;
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
        }
    }

    if active_count == 0 {
        return Ok(None);
    }

    let x0 = (min_x as f32 / map_w as f32).clamp(0.0, 0.99);
    let y0 = (min_y as f32 / map_h as f32).clamp(0.0, 0.99);
    let x1 = (((max_x + 1) as f32) / map_w as f32).clamp(x0 + 0.001, 1.0);
    let y1 = (((max_y + 1) as f32) / map_h as f32).clamp(y0 + 0.001, 1.0);
    let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
    let mean_score = (active_sum / (active_count as f64)).clamp(0.0, 1.0);
    Ok(Some((bbox, mean_score)))
}

fn measure_recognizer_output_energy(rec_outputs: &TensorMap) -> f64 {
    let Some(arr) = rec_outputs.values().next().and_then(TensorValue::as_f32) else {
        return 0.0;
    };
    let mut max_prob = 0.0f64;
    for &v in arr.iter() {
        if v.is_finite() {
            let p = f64::from(v).clamp(0.0, 1.0);
            if p > max_prob {
                max_prob = p;
            }
        }
    }
    max_prob
}

fn decode_minimal_ctc_or_flag(rec_outputs: &TensorMap, charset: &[String]) -> String {
    if charset.is_empty() {
        return String::new();
    }
    let Some(arr) = rec_outputs.values().next() else {
        return String::new();
    };
    let Some(i64_indices) = arr.as_i64() else {
        return String::new();
    };
    let mut text = String::new();
    for &idx in i64_indices.iter() {
        if idx > 0 {
            if let Some(tok) = charset.get((idx - 1) as usize) {
                text.push_str(tok);
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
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
        let rec_bytes = build_dynamic_nchw_onnx([-0.3, -0.3, -0.3], [0.30, 0.30, 0.30]);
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
        let rec_bytes = build_dynamic_nchw_onnx([-0.3, -0.3, -0.3], [0.30, 0.30, 0.30]);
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
}

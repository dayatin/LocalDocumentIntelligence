//! Batched aspect-preserving text-line cropping (`[-1, +1]` normalization) and CTC sequence
//! decoding with proportional word bounding-box subdivision and calibrated confidences (`REQ-OCR-003`).

use docintel_ai::TensorValue;
use docintel_image::{
    crop_image_to_bounds, rectify_perspective, scale_document_image, ImageBuffer, PageQuad,
    ScalingConfig,
};
use docintel_types::{
    CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox, Provenance,
    ResourceLimits,
};

use crate::dbnet::DetectedTextRegion;
use crate::types::{OcrOptions, OcrWord};

/// Configuration for batched PaddleOCR recognizer preprocessing and CTC decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CtcConfig {
    /// Fixed input height expected by recognizer network (`48` PP-OCRv4 default; `32` PP-OCRv3).
    pub rec_image_height: u32,
    /// Hard upper crop width in pixels after aspect scaling (`default 640`).
    pub rec_max_width: u32,
    /// Padding width alignment granularity (`8` default).
    pub width_align_multiple: u32,
    /// Map index `charset.len() + 1` as trailing space `' '` (PaddleOCR `use_space_char=True`).
    pub append_space_token: bool,
    /// Minimum consecutive CTC blank timesteps triggering a spatial word boundary split (`default 2`).
    pub min_blank_gap_for_split: usize,
    /// Maximum crops per width-bucketed recognition / classifier mini-batch (`default 8`).
    pub max_rec_batch_size: usize,
    /// Minimum probability in basis points (`0..=10_000`, default `9_000` = `0.90`) for the
    /// optional `cls_session` to rotate a text crop by `180°`.
    pub cls_threshold_bps: u16,
}

impl Default for CtcConfig {
    fn default() -> Self {
        Self {
            rec_image_height: 48,
            rec_max_width: 640,
            width_align_multiple: 8,
            append_space_token: true,
            min_blank_gap_for_split: 2,
            max_rec_batch_size: 8,
            cls_threshold_bps: 9_000,
        }
    }
}

impl CtcConfig {
    /// Validates recognizer & CTC parameters.
    pub fn validate(&self) -> DocIntelResult<()> {
        if self.rec_image_height < 16 || self.rec_image_height > 256 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_HEIGHT",
                "rec_image_height must be within 16..=256",
            ));
        }
        if self.rec_max_width < 32 || self.rec_max_width > 2_048 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_MAX_WIDTH",
                "rec_max_width must be within 32..=2048",
            ));
        }
        if self.width_align_multiple == 0 || self.width_align_multiple > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_ALIGN",
                "width_align_multiple must be within 1..=64",
            ));
        }
        if self.max_rec_batch_size == 0 || self.max_rec_batch_size > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_REC_BATCH_SIZE",
                "max_rec_batch_size must be within 1..=64",
            ));
        }
        if self.cls_threshold_bps == 0 || self.cls_threshold_bps > 10_000 {
            return Err(DocIntelError::invalid_input(
                "INVALID_CLS_THRESHOLD",
                "cls_threshold_bps must be within 1..=10000",
            ));
        }
        Ok(())
    }

    /// Returns the `cls_session` 180-degree flip confidence threshold in `[0.0, 1.0]`.
    pub fn cls_threshold(&self) -> f32 {
        f32::from(self.cls_threshold_bps) / 10_000.0
    }
}

/// Decoded single text line produced by [`decode_ctc_batch`].
#[derive(Debug, Clone, PartialEq)]
pub struct CtcDecodedLine {
    /// Joined line string.
    pub text: String,
    /// Sub-word tokens with proportional [`NormalizedBBox`] bounds and calibrated confidences.
    pub words: Vec<OcrWord>,
    /// Full line confidence (`0.0..=1.0`).
    pub confidence: Confidence,
    /// True if any word falls below `opts.uncertainty_threshold`.
    pub uncertain: bool,
}

/// Extracts and aspect-scales detected text-line crops to `config.rec_image_height`.
///
/// Returns `(scaled_crops, valid_widths)` aligned with `regions`.
pub fn extract_rec_crops(
    img: &ImageBuffer,
    regions: &[DetectedTextRegion],
    config: &CtcConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(Vec<ImageBuffer>, Vec<u32>)> {
    cancel.check("rec_prep_start")?;
    config.validate()?;
    if regions.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REC_REGIONS",
            "at least one detected region is required to prepare recognizer batch",
        ));
    }

    let target_h = config.rec_image_height;
    let align = config.width_align_multiple;
    let mut scaled_crops: Vec<ImageBuffer> = Vec::with_capacity(regions.len());
    let mut valid_widths: Vec<u32> = Vec::with_capacity(regions.len());

    for (idx, region) in regions.iter().enumerate() {
        if idx % 16 == 0 {
            cancel.check("rec_prep_crop")?;
        }
        let crop = if region.angle_deg.abs() > 2.5 {
            match PageQuad::from_points(region.quad)
                .and_then(|q| rectify_perspective(img, &q, limits, cancel))
            {
                Ok(warped) if warped.width >= 2 && warped.height >= 2 => warped,
                _ => crop_image_to_bounds(img, &region.bbox, cancel)?,
            }
        } else {
            crop_image_to_bounds(img, &region.bbox, cancel)?
        };

        let cw = crop.width.max(1);
        let ch = crop.height.max(1);
        let aspect_w = ((f64::from(cw) * f64::from(target_h)) / f64::from(ch))
            .ceil()
            .max(f64::from(align)) as u32;
        let clamped_w = aspect_w.min(config.rec_max_width);

        let resized = scale_document_image(
            &crop,
            &ScalingConfig::lanczos3(clamped_w, target_h),
            limits,
            cancel,
        )?
        .image;

        valid_widths.push(clamped_w);
        scaled_crops.push(resized);
    }

    Ok((scaled_crops, valid_widths))
}

/// Groups crop indices into width-sorted mini-batches of at most `max_batch_size` items (`v1.2-1.3.1`).
///
/// Sorting by width before chunking minimizes wasted right-edge zero-padding across mixed
/// short/long text lines on dense pages.
pub fn group_indices_into_width_buckets(
    valid_widths: &[u32],
    max_batch_size: usize,
) -> Vec<Vec<usize>> {
    if valid_widths.is_empty() {
        return Vec::new();
    }
    let chunk = max_batch_size.max(1);
    let mut order: Vec<usize> = (0..valid_widths.len()).collect();
    order.sort_by_key(|&idx| (valid_widths[idx], idx));
    order.chunks(chunk).map(|c| c.to_vec()).collect()
}

/// Packs pre-scaled crops into a padded `[B, 3, H, W_bucket]` `f32` tensor normalized to `[-1.0, 1.0]`.
pub fn pack_rec_crops_into_tensor(
    crops: &[&ImageBuffer],
    valid_widths: &[u32],
    config: &CtcConfig,
) -> DocIntelResult<(TensorValue, u32)> {
    config.validate()?;
    if crops.is_empty() || crops.len() != valid_widths.len() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_REC_REGIONS",
            "non-empty matching crops and valid_widths are required to pack recognizer tensor",
        ));
    }
    let target_h = config.rec_image_height;
    let align = config.width_align_multiple;
    let mut max_w = align;
    for &w in valid_widths {
        let aligned = w
            .div_ceil(align)
            .saturating_mul(align)
            .min(config.rec_max_width.max(align));
        max_w = max_w.max(aligned);
    }

    let batch_size = crops.len();
    let plane_elems = (target_h as usize) * (max_w as usize);
    let sample_elems = 3 * plane_elems;
    let mut tensor_data = vec![0.0f32; batch_size * sample_elems];

    for (b_idx, crop) in crops.iter().enumerate() {
        let rgb = crop.to_rgb8();
        let cw = (crop.width as usize).min(max_w as usize);
        let ch = (crop.height as usize).min(target_h as usize);
        let base = b_idx * sample_elems;

        for y in 0..ch {
            let src_row = y * (crop.width as usize) * 3;
            let dst_row = y * (max_w as usize);
            for x in 0..cw {
                let px = &rgb[src_row + x * 3..][..3];
                tensor_data[base + dst_row + x] = (f32::from(px[0]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + plane_elems + dst_row + x] =
                    (f32::from(px[1]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + 2 * plane_elems + dst_row + x] =
                    (f32::from(px[2]) / 255.0 - 0.5) / 0.5;
            }
        }
    }

    let tensor = TensorValue::from_f32(
        &[batch_size, 3, target_h as usize, max_w as usize],
        tensor_data,
    )?;
    Ok((tensor, max_w))
}

/// Packs text-line crops into PaddleOCR angle-classifier `[B, 3, cls_h, cls_w]` tensor
/// (`48x192` standard PP-OCR cls input), normalized to `[-1.0, 1.0]` with right-edge zero padding.
pub fn prepare_cls_batch_tensor(
    crops: &[&ImageBuffer],
    cls_h: u32,
    cls_w: u32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<TensorValue> {
    cancel.check("cls_prep_start")?;
    if crops.is_empty() || cls_h < 8 || cls_w < 16 {
        return Err(DocIntelError::invalid_input(
            "INVALID_CLS_BATCH",
            "cls batch requires at least one crop and dimensions >= 8x16",
        ));
    }
    let batch_size = crops.len();
    let plane_elems = (cls_h as usize) * (cls_w as usize);
    let sample_elems = 3 * plane_elems;
    let mut tensor_data = vec![0.0f32; batch_size * sample_elems];

    for (b_idx, crop) in crops.iter().enumerate() {
        if b_idx % 8 == 0 {
            cancel.check("cls_prep_crop")?;
        }
        let cw = crop.width.max(1);
        let ch = crop.height.max(1);
        let scaled_w = ((f64::from(cw) * f64::from(cls_h)) / f64::from(ch))
            .ceil()
            .clamp(1.0, f64::from(cls_w)) as u32;
        let resized = if crop.width == scaled_w && crop.height == cls_h {
            (*crop).clone()
        } else {
            scale_document_image(
                crop,
                &ScalingConfig::lanczos3(scaled_w, cls_h),
                limits,
                cancel,
            )?
            .image
        };
        let rgb = resized.to_rgb8();
        let rw = (resized.width as usize).min(cls_w as usize);
        let rh = (resized.height as usize).min(cls_h as usize);
        let base = b_idx * sample_elems;
        for y in 0..rh {
            let src_row = y * (resized.width as usize) * 3;
            let dst_row = y * (cls_w as usize);
            for x in 0..rw {
                let px = &rgb[src_row + x * 3..][..3];
                tensor_data[base + dst_row + x] = (f32::from(px[0]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + plane_elems + dst_row + x] =
                    (f32::from(px[1]) / 255.0 - 0.5) / 0.5;
                tensor_data[base + 2 * plane_elems + dst_row + x] =
                    (f32::from(px[2]) / 255.0 - 0.5) / 0.5;
            }
        }
    }

    TensorValue::from_f32(
        &[batch_size, 3, cls_h as usize, cls_w as usize],
        tensor_data,
    )
}

/// Returns `true` when a strict majority of text lines on the page were classified as `180°`
/// inverted by `cls_session`, indicating the entire page was scanned upside-down (`2.1.1`).
#[must_use]
pub fn should_flip_page_180(crop_flips: &[bool]) -> bool {
    if crop_flips.is_empty() {
        return false;
    }
    let flipped = crop_flips.iter().filter(|&&f| f).count();
    flipped * 2 > crop_flips.len()
}

/// Decodes PaddleOCR angle-classifier `[B, 2]` outputs into per-crop `rotate_180` decisions.
///
/// Supports both pre-softmax probabilities (`[p0, p180]`) and raw logits. A crop is marked for
/// `180°` rotation when class `1` (`180°`) exceeds class `0` (`0°`) and `prob_180 >= threshold`.
pub fn classify_crop_orientations_180(
    logits: &TensorValue,
    expected_batch: usize,
    threshold: f32,
) -> DocIntelResult<Vec<bool>> {
    let Some(arr) = logits.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_CLS_TENSOR",
            "classifier output tensor must be float32",
        ));
    };
    let shape = arr.shape();
    let flat = arr.as_slice().ok_or_else(|| {
        DocIntelError::invalid_input("NON_CONTIGUOUS_CLS", "classifier logits must be contiguous")
    })?;
    let (batch_n, classes) = match shape {
        [b, c] => (*b, *c),
        [c] => (1, *c),
        _ => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_CLS_SHAPE",
                format!("unsupported classifier output shape {shape:?}"),
            ));
        }
    };
    if batch_n != expected_batch || classes < 2 {
        return Err(DocIntelError::invalid_input(
            "CLS_BATCH_MISMATCH",
            format!(
                "classifier output shape {shape:?} does not match expected batch {expected_batch} with >=2 classes"
            ),
        ));
    }

    let mut flips = Vec::with_capacity(batch_n);
    for b in 0..batch_n {
        let row = &flat[b * classes..(b + 1) * classes];
        let v0 = row[0];
        let v1 = row[1];
        let already_probs = (0.0..=1.001).contains(&v0)
            && (0.0..=1.001).contains(&v1)
            && ((v0 + v1) - 1.0).abs() <= 0.05;
        let prob_180 = if already_probs {
            v1.clamp(0.0, 1.0)
        } else {
            let max_v = v0.max(v1);
            let e0 = (v0 - max_v).exp();
            let e1 = (v1 - max_v).exp();
            e1 / (e0 + e1).max(1e-12)
        };
        flips.push(prob_180 >= threshold && v1 > v0);
    }
    Ok(flips)
}

/// Crops `regions` cleanly from `img` (perspective-rectifying tilted quads when `|angle| > 2.5°`),
/// scales preserving aspect ratio to `config.rec_image_height`, normalizes pixels to `[-1.0, 1.0]`,
/// and returns a packed `[B, 3, H, W_max]` NCHW `f32` tensor alongside exact valid widths.
pub fn prepare_rec_batch_tensor(
    img: &ImageBuffer,
    regions: &[DetectedTextRegion],
    config: &CtcConfig,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(TensorValue, Vec<u32>, u32)> {
    let (scaled_crops, valid_widths) = extract_rec_crops(img, regions, config, limits, cancel)?;
    let refs: Vec<&ImageBuffer> = scaled_crops.iter().collect();
    let (tensor, max_w) = pack_rec_crops_into_tensor(&refs, &valid_widths, config)?;
    Ok((tensor, valid_widths, max_w))
}

/// Decodes batched CTC recognizer logits `[B, T, C]` or Conv outputs `[B, C, 1, T]` into
/// per-line word spans with sub-word [`NormalizedBBox`] bounds and calibrated [`Confidence`] values.
pub fn decode_ctc_batch(
    logits: &TensorValue,
    charset: &[String],
    valid_widths: &[u32],
    batch_width_px: u32,
    line_boxes: &[NormalizedBBox],
    opts: &OcrOptions,
    config: &CtcConfig,
) -> DocIntelResult<Vec<CtcDecodedLine>> {
    let Some(arr) = logits.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_CTC_TENSOR",
            "recognizer output tensor must be float32",
        ));
    };

    let shape = arr.shape();
    let flat = arr.as_slice().ok_or_else(|| {
        DocIntelError::invalid_input("NON_CONTIGUOUS_CTC", "recognizer logits must be contiguous")
    })?;

    // Extract `(batch, timesteps, classes, sample_view)` supporting `[B, T, C]` and `[B, C, 1, T]`.
    let (batch_n, steps, classes, is_nct) = match shape {
        [b, t, c] => (*b, *t, *c, false),
        [b, c, 1, t] => (*b, *t, *c, true),
        [t, c] => (1, *t, *c, false),
        [b, c, h, t] if *h > 1 => (*b, *t, (*c).max(1), true),
        _ => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_CTC_SHAPE",
                format!("unsupported recognizer output shape {shape:?}"),
            ));
        }
    };

    if line_boxes.len() != batch_n || valid_widths.len() != batch_n {
        return Err(DocIntelError::invalid_input(
            "CTC_BATCH_MISMATCH",
            "recognizer batch count does not match input crop regions",
        ));
    }

    let mut out_lines = Vec::with_capacity(batch_n);
    let bw = batch_width_px.max(1) as f64;
    let stride = if shape.len() == 4 {
        shape[1] * shape[2] * shape[3]
    } else {
        steps * classes
    };

    for b in 0..batch_n {
        let sample_slice = &flat[b * stride..(b + 1) * stride];
        let valid_ratio = (f64::from(valid_widths[b]) / bw).clamp(0.05, 1.0);
        let active_steps = ((steps as f64) * valid_ratio).ceil().max(1.0) as usize;
        let active_steps = active_steps.min(steps);

        let mut token_events: Vec<(String, f64, usize)> = Vec::new();
        let mut prev_idx: Option<usize> = None;

        for t in 0..active_steps {
            let (best_idx, best_prob) = if is_nct {
                let row_plane = shape[2] * shape[3];
                let class_probs = (0..classes).map(|c| {
                    if shape.len() == 4 {
                        sample_slice[c * row_plane + t]
                    } else {
                        0.0
                    }
                });
                argmax_softmax_iter(class_probs)
            } else {
                let row = &sample_slice[t * classes..(t + 1) * classes];
                argmax_softmax_iter(row.iter().copied())
            };

            if best_idx == 0 {
                prev_idx = Some(0);
                continue;
            }
            if prev_idx == Some(best_idx) {
                continue;
            }
            prev_idx = Some(best_idx);

            let glyph = if best_idx <= charset.len() {
                charset[best_idx - 1].clone()
            } else if config.append_space_token && best_idx == charset.len() + 1 {
                " ".to_string()
            } else {
                continue;
            };
            token_events.push((glyph, best_prob, t));
        }

        let has_explicit_space_class = config.append_space_token && classes >= charset.len() + 2;
        let effective_blank_gap = if has_explicit_space_class {
            usize::MAX
        } else {
            config.min_blank_gap_for_split
        };
        let decoded_line = build_line_from_tokens(
            &token_events,
            active_steps,
            line_boxes[b],
            opts,
            effective_blank_gap,
        )?;
        out_lines.push(decoded_line);
    }

    Ok(out_lines)
}

fn argmax_softmax_iter(vals: impl Iterator<Item = f32> + Clone) -> (usize, f64) {
    let mut best_idx = 0usize;
    let mut max_val = f32::NEG_INFINITY;
    let mut sum_raw = 0.0f64;
    let mut all_unit = true;
    let mut len = 0usize;

    for (idx, v) in vals.clone().enumerate() {
        let vf = if v.is_finite() { v } else { -100.0 };
        if vf > max_val {
            max_val = vf;
            best_idx = idx;
        }
        if !(0.0..=1.0).contains(&vf) {
            all_unit = false;
        }
        sum_raw += f64::from(vf);
        len += 1;
    }

    if len == 0 {
        return (0, 0.0);
    }
    if all_unit && (sum_raw - 1.0).abs() <= 1e-3 {
        return (best_idx, f64::from(max_val).clamp(0.0, 1.0));
    }

    let mut exp_sum = 0.0f64;
    for v in vals {
        let vf = if v.is_finite() { v } else { -100.0 };
        exp_sum += f64::from(vf - max_val).exp();
    }
    let prob = if exp_sum > 0.0 {
        (1.0 / exp_sum).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (best_idx, prob)
}

fn build_line_from_tokens(
    tokens: &[(String, f64, usize)],
    active_steps: usize,
    line_box: NormalizedBBox,
    opts: &OcrOptions,
    min_blank_gap: usize,
) -> DocIntelResult<CtcDecodedLine> {
    if tokens.is_empty() {
        let conf = Confidence::new(0.15)?;
        let uncertain = true;
        return Ok(CtcDecodedLine {
            text: String::new(),
            words: Vec::new(),
            confidence: conf,
            uncertain,
        });
    }

    let mut words: Vec<OcrWord> = Vec::new();
    let mut cur_text = String::new();
    let mut cur_probs: Vec<f64> = Vec::new();
    let mut cur_start_t = 0usize;
    let mut cur_end_t = 0usize;
    let mut prev_t: Option<usize> = None;

    let flush_word = |text: &mut String,
                      probs: &mut Vec<f64>,
                      start_t: usize,
                      end_t: usize,
                      out_words: &mut Vec<OcrWord>|
     -> DocIntelResult<()> {
        if text.is_empty() {
            probs.clear();
            return Ok(());
        }
        let steps_f = (active_steps.max(1)) as f32;
        let t0 = (start_t as f32 / steps_f).clamp(0.0, 0.99);
        let t1 = (((end_t + 1) as f32) / steps_f).clamp(t0 + 0.005, 1.0);
        let lw = line_box.width();
        let wx0 = (line_box.x0 + lw * t0).clamp(0.0, 1.0);
        let wx1 = (line_box.x0 + lw * t1).clamp(wx0, 1.0);
        let bbox = NormalizedBBox::new(wx0, line_box.y0, wx1, line_box.y1)?;

        let mean_p = probs.iter().sum::<f64>() / (probs.len().max(1) as f64);
        let conf = Confidence::new(mean_p.clamp(0.0, 1.0) as f32)?;
        let uncertain = conf.is_uncertain(opts.uncertainty_threshold);

        out_words.push(OcrWord {
            text: std::mem::take(text),
            bbox,
            confidence: conf,
            uncertain,
            handwriting_suspected: opts.flag_handwriting && uncertain,
            provenance: Provenance::RecoveredOcr,
        });
        probs.clear();
        Ok(())
    };

    for (glyph, prob, t) in tokens {
        if glyph == " " {
            flush_word(
                &mut cur_text,
                &mut cur_probs,
                cur_start_t,
                cur_end_t,
                &mut words,
            )?;
            prev_t = Some(*t);
            continue;
        }
        if let Some(pt) = prev_t {
            if !cur_text.is_empty() && (*t - pt) > min_blank_gap {
                flush_word(
                    &mut cur_text,
                    &mut cur_probs,
                    cur_start_t,
                    cur_end_t,
                    &mut words,
                )?;
            }
        }
        if cur_text.is_empty() {
            cur_start_t = *t;
        }
        cur_end_t = *t;
        cur_text.push_str(glyph);
        cur_probs.push(*prob);
        prev_t = Some(*t);
    }
    flush_word(
        &mut cur_text,
        &mut cur_probs,
        cur_start_t,
        cur_end_t,
        &mut words,
    )?;

    let joined = words
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let line_conf_val = if words.is_empty() {
        0.15
    } else {
        words
            .iter()
            .map(|w| f64::from(w.confidence.value()))
            .sum::<f64>()
            / (words.len() as f64)
    };
    let line_conf = Confidence::new(line_conf_val.clamp(0.0, 1.0) as f32)?;
    let uncertain = words.is_empty() || words.iter().any(|w| w.uncertain);

    Ok(CtcDecodedLine {
        text: joined,
        words,
        confidence: line_conf,
        uncertain,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_space_class_recognizer_does_not_split_intraword_ctc_blanks() -> DocIntelResult<()> {
        // Charset = ['G', 'e', 'n', 'A', 'I']; classes = 7 = blank(0) + 5 chars + explicit space(6).
        let charset: Vec<String> = vec!["G", "e", "n", "A", "I"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let classes = charset.len() + 2;
        let steps = 11usize;
        // Timeline: G @ t=0, <blank,blank,blank> @ t=1..3, e @ t=4, <blank,blank> @ t=5..6, n @ t=7,
        // explicit ' ' @ t=8, A @ t=9, I @ t=10.
        let seq = [1usize, 0, 0, 0, 2, 0, 0, 3, 6, 4, 5];
        let mut flat = vec![0.0_f32; steps * classes];
        for (t, &cls) in seq.iter().enumerate() {
            for c in 0..classes {
                flat[t * classes + c] = if c == cls { 0.94 } else { 0.01 };
            }
        }
        let tensor = TensorValue::from_f32(&[1, steps, classes], flat)?;
        let line_box = NormalizedBBox::new(0.1, 0.1, 0.8, 0.2)?;
        let lines = decode_ctc_batch(
            &tensor,
            &charset,
            &[88],
            88,
            &[line_box],
            &OcrOptions::default(),
            &CtcConfig::default(),
        )?;
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "Gen AI");
        Ok(())
    }
}

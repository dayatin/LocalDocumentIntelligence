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
}

impl Default for CtcConfig {
    fn default() -> Self {
        Self {
            rec_image_height: 48,
            rec_max_width: 640,
            width_align_multiple: 8,
            append_space_token: true,
            min_blank_gap_for_split: 2,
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
        Ok(())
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
    let mut max_w = align;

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
        let aligned_w = clamped_w
            .div_ceil(align)
            .saturating_mul(align)
            .min(config.rec_max_width.max(align));

        let resized = scale_document_image(
            &crop,
            &ScalingConfig::lanczos3(clamped_w, target_h),
            limits,
            cancel,
        )?
        .image;

        valid_widths.push(clamped_w);
        max_w = max_w.max(aligned_w);
        scaled_crops.push(resized);
    }

    let batch_size = scaled_crops.len();
    let plane_elems = (target_h as usize) * (max_w as usize);
    let sample_elems = 3 * plane_elems;
    let mut tensor_data = vec![0.0f32; batch_size * sample_elems];

    for (b_idx, crop) in scaled_crops.iter().enumerate() {
        let rgb = crop.to_rgb8();
        let cw = crop.width as usize;
        let ch = crop.height as usize;
        let base = b_idx * sample_elems;

        for y in 0..ch {
            let src_row = y * cw * 3;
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

        let decoded_line = build_line_from_tokens(
            &token_events,
            active_steps,
            line_boxes[b],
            opts,
            config.min_blank_gap_for_split,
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

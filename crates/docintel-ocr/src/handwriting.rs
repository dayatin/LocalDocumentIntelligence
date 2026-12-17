//! Handwriting stroke morphology analysis, anti-fabrication abstention, and explicit uncertainty
//! indicators (`REQ-OCR-007`).
//!
//! Computes quantitative baseline jitter, stroke-width coefficient of variation, and slant
//! dispersion directly on cropped document ink pixels to separate handwritten / irregular cursive
//! text from uniform typeset text, flags ambiguous spans via [`UncertaintyIndicator`], and abstains
//! from emitting hallucinated characters when recognition confidence falls below safe bounds.

use docintel_image::ImageBuffer;
use docintel_types::{CancelToken, Confidence, DocIntelError, DocIntelResult, NormalizedBBox};
use serde::{Deserialize, Serialize};

use crate::types::{OcrLine, OcrOptions};

/// Configuration governing handwriting morphology scoring and uncertainty abstention.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HandwritingConfig {
    /// Morphology score (`0.0..=1.0`, default `0.54`) above which strokes indicate handwriting.
    pub handwriting_score_threshold: f32,
    /// Confidence strictly below which unintelligible text is redacted/abstained (`default 0.25`)
    /// rather than emitted as fabricated guessed characters.
    pub abstain_below_confidence: f32,
    /// Contrast drop below local bright background treated as ink (`0..=255`, default `40`).
    pub stroke_luma_margin: u8,
    /// Minimum crop width/height in pixels before stroke morphology falls back cleanly (`default 6`).
    pub min_crop_side_px: u32,
}

impl Default for HandwritingConfig {
    fn default() -> Self {
        Self {
            handwriting_score_threshold: 0.54,
            abstain_below_confidence: 0.25,
            stroke_luma_margin: 40,
            min_crop_side_px: 6,
        }
    }
}

impl HandwritingConfig {
    /// Validates caller-supplied handwriting and uncertainty thresholds.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.handwriting_score_threshold.is_finite()
            || !(0.05..=0.98).contains(&self.handwriting_score_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_HW_SCORE_THRESHOLD",
                "handwriting_score_threshold must be within 0.05..=0.98",
            ));
        }
        if !self.abstain_below_confidence.is_finite()
            || !(0.0..=0.95).contains(&self.abstain_below_confidence)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_HW_ABSTAIN_CONF",
                "abstain_below_confidence must be within 0.0..=0.95",
            ));
        }
        if self.min_crop_side_px < 2 || self.min_crop_side_px > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_HW_MIN_CROP",
                "min_crop_side_px must be within 2..=64",
            ));
        }
        Ok(())
    }
}

/// Root cause classification attached to an explicit [`UncertaintyIndicator`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UncertaintyReason {
    /// Crisp/typeset crop rendered at low contrast, blur, or ambiguous glyph shape.
    LowContrastOrNoise,
    /// Handwriting stroke irregularity detected alongside acceptable/moderate confidence.
    HandwritingIrregularity,
    /// Low-confidence handwritten span requiring human review.
    LowConfidenceHandwriting,
    /// Unreadable handwritten/degraded region intentionally abstained (`text` cleared).
    UnreadableAbstained,
    /// Recognizer emitted empty CTC tokens on a region containing visible ink.
    EmptyRecognition,
}

/// Quantitative morphological features measured over an ink region crop.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StrokeMorphologyStats {
    /// Fraction of pixels classified as foreground ink (`0.0..=1.0`).
    pub ink_pixel_fraction: f32,
    /// Standard deviation of column-wise vertical ink centroids normalized by crop height.
    pub baseline_jitter: f32,
    /// Coefficient of variation (`stddev / mean`) of vertical foreground run lengths.
    pub stroke_width_cv: f32,
    /// Ratio of diagonal gradient variance (`|Gx| ~ |Gy|`) indicating slanted/cursive strokes.
    pub slant_dispersion: f32,
    /// Aggregate calibrated handwriting likelihood (`0.0..=1.0`).
    pub handwriting_score: f32,
}

/// Page-localized uncertainty annotation emitted for UI highlighting and QA audits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UncertaintyIndicator {
    /// Normalized page region (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Calibrated OCR confidence for this region (`0.0..=1.0`).
    pub confidence: Confidence,
    /// Measured stroke irregularity / handwriting score (`0.0..=1.0`).
    pub handwriting_score: f32,
    /// Whether handwritten strokes are suspected in this region.
    pub handwriting_suspected: bool,
    /// Whether recognition output was intentionally abstained to avoid hallucination.
    pub abstained: bool,
    /// Classification reason explaining the uncertainty flag.
    pub reason: UncertaintyReason,
}

/// Structured page-level summary of explicit OCR uncertainty and handwriting flags (`REQ-OCR-007`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UncertaintyReport {
    /// Total words recognized across non-abstained lines.
    pub total_words: u32,
    /// Count of words marked `uncertain = true`.
    pub uncertain_word_count: u32,
    /// Count of words marked `handwriting_suspected = true`.
    pub handwritten_word_count: u32,
    /// Count of ink lines whose candidate text was abstained rather than fabricated.
    pub abstained_line_count: u32,
    /// Convenience page flag (`true` if any span triggered handwriting suspicion or handwritten abstention).
    pub handwriting_suspected: bool,
    /// Ordered region-level uncertainty indicators (`uncertain`, `handwriting_suspected`, or `abstained`).
    pub indicators: Vec<UncertaintyIndicator>,
}

/// Analyzes ink stroke morphology inside normalized `bbox` of `img`.
pub fn analyze_crop_stroke_morphology(
    img: &ImageBuffer,
    bbox: NormalizedBBox,
    config: &HandwritingConfig,
) -> StrokeMorphologyStats {
    let w = img.width as usize;
    let h = img.height as usize;
    let bpp = img.format.channels();
    if w == 0 || h == 0 || img.data.len() < w * h * bpp {
        return zero_morphology();
    }

    let x0 = ((bbox.x0 * w as f32).floor() as isize).clamp(0, w as isize - 1) as usize;
    let y0 = ((bbox.y0 * h as f32).floor() as isize).clamp(0, h as isize - 1) as usize;
    let x1 = ((bbox.x1 * w as f32).ceil() as isize).clamp(x0 as isize + 1, w as isize) as usize;
    let y1 = ((bbox.y1 * h as f32).ceil() as isize).clamp(y0 as isize + 1, h as isize) as usize;

    let cw = x1.saturating_sub(x0);
    let ch = y1.saturating_sub(y0);
    if cw < config.min_crop_side_px as usize || ch < config.min_crop_side_px as usize {
        return zero_morphology();
    }

    let mut patch = vec![255u8; cw * ch];
    let mut max_luma = 0u8;
    let mut min_luma = 255u8;
    for ry in 0..ch {
        for rx in 0..cw {
            let p = ((y0 + ry) * w + (x0 + rx)) * bpp;
            let luma = if bpp >= 3 {
                ((u32::from(img.data[p]) * 77
                    + u32::from(img.data[p + 1]) * 150
                    + u32::from(img.data[p + 2]) * 29)
                    >> 8) as u8
            } else {
                img.data[p]
            };
            patch[ry * cw + rx] = luma;
            max_luma = max_luma.max(luma);
            min_luma = min_luma.min(luma);
        }
    }

    // Require genuine contrast between ink strokes and paper background before judging ink geometry.
    if max_luma.saturating_sub(min_luma) < 16 {
        return zero_morphology();
    }
    let thresh = max_luma.saturating_sub(
        config
            .stroke_luma_margin
            .min((max_luma - min_luma) / 2 + 12),
    );

    let mut ink_count = 0usize;
    let mut ink_min_y = ch;
    let mut ink_max_y = 0usize;
    let mut col_centroids: Vec<f64> = Vec::with_capacity(cw);
    let mut run_lengths: Vec<f64> = Vec::new();

    for rx in 0..cw {
        let mut col_y_sum = 0.0f64;
        let mut col_ink = 0usize;
        let mut run = 0usize;
        for ry in 0..ch {
            let is_ink = patch[ry * cw + rx] <= thresh;
            if is_ink {
                ink_count += 1;
                col_ink += 1;
                ink_min_y = ink_min_y.min(ry);
                ink_max_y = ink_max_y.max(ry);
                col_y_sum += ry as f64;
                run += 1;
            } else if run > 0 {
                run_lengths.push(run as f64);
                run = 0;
            }
        }
        if run > 0 {
            run_lengths.push(run as f64);
        }
        if col_ink > 0 {
            col_centroids.push(col_y_sum / col_ink as f64);
        }
    }

    let ink_fraction = (ink_count as f32) / ((cw * ch) as f32);
    if col_centroids.len() < 3 || run_lengths.len() < 2 {
        return StrokeMorphologyStats {
            ink_pixel_fraction: ink_fraction,
            baseline_jitter: 0.0,
            stroke_width_cv: 0.0,
            slant_dispersion: 0.0,
            handwriting_score: 0.0,
        };
    }

    // 1. Baseline / column centroid oscillation normalized by tight ink height (invariant to crop margins).
    let ink_span = (ink_max_y.saturating_sub(ink_min_y) + 1).max(4) as f64;
    let mean_c = col_centroids.iter().sum::<f64>() / col_centroids.len() as f64;
    let var_c = col_centroids
        .iter()
        .map(|&v| {
            let d = (v - mean_c) / ink_span;
            d * d
        })
        .sum::<f64>()
        / col_centroids.len() as f64;
    let baseline_jitter = (var_c.sqrt() * 3.2).clamp(0.0, 1.0) as f32;

    // 2. Vertical run-length coefficient of variation across ink columns.
    let mean_r = run_lengths.iter().sum::<f64>() / run_lengths.len() as f64;
    let stroke_width_cv = if mean_r > 1e-3 {
        let var_r = run_lengths
            .iter()
            .map(|&r| {
                let d = r - mean_r;
                d * d
            })
            .sum::<f64>()
            / run_lengths.len() as f64;
        ((var_r.sqrt() / mean_r) * 0.75).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    // 3. Gradient angle dispersion around foreground pixels (diagonal vs strict axis-aligned strokes).
    let mut diag_energy = 0.0f64;
    let mut total_energy = 0.0f64;
    for ry in 1..ch.saturating_sub(1) {
        for rx in 1..cw.saturating_sub(1) {
            let gx =
                (i32::from(patch[ry * cw + rx + 1]) - i32::from(patch[ry * cw + rx - 1])).abs();
            let gy =
                (i32::from(patch[(ry + 1) * cw + rx]) - i32::from(patch[(ry - 1) * cw + rx])).abs();
            let mag = f64::from(gx + gy);
            if mag > 20.0 {
                total_energy += mag;
                let min_axis = f64::from(gx.min(gy));
                let max_axis = f64::from(gx.max(gy)).max(1.0);
                // Strictly axis-aligned glyphs have min_axis/max_axis ~ 0 at straight edges;
                // slanted/cursive strokes keep min_axis/max_axis higher across stroke interiors.
                diag_energy += mag * (min_axis / max_axis);
            }
        }
    }
    let slant_dispersion = if total_energy > 1.0 {
        ((diag_energy / total_energy) * 2.2).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    let handwriting_score =
        (0.45 * baseline_jitter + 0.30 * stroke_width_cv + 0.25 * slant_dispersion).clamp(0.0, 1.0);

    StrokeMorphologyStats {
        ink_pixel_fraction: ink_fraction,
        baseline_jitter,
        stroke_width_cv,
        slant_dispersion,
        handwriting_score,
    }
}

/// Evaluates all recognized [`OcrLine`]s against pixel stroke morphology, updates
/// `handwriting_suspected` / `uncertain` markers accurately, abstains unintelligible low-confidence
/// spans without fabrication, and compiles a page-wide [`UncertaintyReport`].
pub fn assess_page_handwriting_and_uncertainty(
    img: &ImageBuffer,
    lines: &mut [OcrLine],
    opts: &OcrOptions,
    config: &HandwritingConfig,
    cancel: &CancelToken,
) -> DocIntelResult<UncertaintyReport> {
    cancel.check("hw_uncertainty_start")?;
    config.validate()?;

    let has_multi_lines = lines.len() >= 3;
    let total_word_count: usize = lines.iter().map(|l| l.words.len()).sum();
    let high_conf_word_count: usize = lines
        .iter()
        .flat_map(|l| l.words.iter())
        .filter(|w| w.confidence.value() >= 0.85)
        .count();
    let page_mean_conf: f32 = if lines.is_empty() {
        0.0
    } else {
        lines.iter().map(|l| l.confidence.value()).sum::<f32>() / (lines.len() as f32)
    };
    let clean_printed_page = (lines.len() >= 5
        && total_word_count >= 20
        && page_mean_conf >= 0.90
        && (high_conf_word_count * 100) / total_word_count.max(1) >= 85)
        || (lines.len() >= 6
            && total_word_count >= 40
            && page_mean_conf >= 0.78
            && (high_conf_word_count * 100) / total_word_count.max(1) >= 68);
    let mut report = UncertaintyReport::default();

    for (line_idx, line) in lines.iter_mut().enumerate() {
        if line_idx % 16 == 0 {
            cancel.check("hw_uncertainty_lines")?;
        }
        let line_stats = analyze_crop_stroke_morphology(img, line.bbox, config);
        let high_conf_line = line.confidence.value() >= 0.88;
        let line_hw_thresh = if high_conf_line {
            (config.handwriting_score_threshold + 0.24).clamp(0.76, 0.90)
        } else {
            config.handwriting_score_threshold
        };
        let line_is_hw = opts.flag_handwriting && line_stats.handwriting_score >= line_hw_thresh;

        // Abstain cleanly when confidence falls below safe threshold so garbage text is never fabricated.
        if line.confidence.value() < config.abstain_below_confidence
            && (line_stats.ink_pixel_fraction > 0.002 || !line.text.trim().is_empty())
        {
            let tiny_punct_speck =
                has_multi_lines && line.bbox.width() <= 0.030 && line.bbox.height() <= 0.030;
            let had_hw = line_is_hw || line.words.iter().any(|w| w.handwriting_suspected);
            line.text.clear();
            line.words.clear();
            line.uncertain = !tiny_punct_speck;
            if !tiny_punct_speck {
                report.abstained_line_count += 1;
                if had_hw {
                    report.handwriting_suspected = true;
                }
                report.indicators.push(UncertaintyIndicator {
                    bbox: line.bbox,
                    confidence: line.confidence,
                    handwriting_score: line_stats.handwriting_score,
                    handwriting_suspected: had_hw,
                    abstained: true,
                    reason: UncertaintyReason::UnreadableAbstained,
                });
            }
            continue;
        }

        if line.words.is_empty() {
            line.uncertain = true;
            if line_is_hw {
                report.handwriting_suspected = true;
            }
            report.indicators.push(UncertaintyIndicator {
                bbox: line.bbox,
                confidence: line.confidence,
                handwriting_score: line_stats.handwriting_score,
                handwriting_suspected: line_is_hw,
                abstained: false,
                reason: UncertaintyReason::EmptyRecognition,
            });
            continue;
        }

        let mut line_uncertain = false;
        for word in &mut line.words {
            report.total_words += 1;
            let w_stats = analyze_crop_stroke_morphology(img, word.bbox, config);
            let hw_score = w_stats
                .handwriting_score
                .max(line_stats.handwriting_score * 0.9);
            let low_conf = word.confidence.is_uncertain(opts.uncertainty_threshold);

            // High-confidence machine-recognized words (>= 0.88) from clean printed typefaces often
            // show mild serif/ascender baseline variance without being handwritten; require clear
            // cursive irregularity before flagging high-confidence print.
            let word_hw_thresh = if word.confidence.value() >= 0.88 {
                (config.handwriting_score_threshold + 0.24).clamp(0.76, 0.90)
            } else {
                config.handwriting_score_threshold
            };
            let suspected_hw = if clean_printed_page {
                opts.flag_handwriting
                    && word.confidence.value() < 0.78
                    && hw_score >= (config.handwriting_score_threshold + 0.30).clamp(0.84, 0.94)
            } else {
                opts.flag_handwriting
                    && (hw_score >= word_hw_thresh
                        || (low_conf && hw_score >= config.handwriting_score_threshold * 0.72))
            };

            word.uncertain = low_conf;
            word.handwriting_suspected = suspected_hw;

            if word.uncertain {
                report.uncertain_word_count += 1;
                line_uncertain = true;
            }
            if word.handwriting_suspected {
                report.handwritten_word_count += 1;
                report.handwriting_suspected = true;
            }

            if word.uncertain || word.handwriting_suspected {
                let reason = match (word.uncertain, word.handwriting_suspected) {
                    (true, true) => UncertaintyReason::LowConfidenceHandwriting,
                    (false, true) => UncertaintyReason::HandwritingIrregularity,
                    (true, false) => UncertaintyReason::LowContrastOrNoise,
                    (false, false) => UncertaintyReason::LowContrastOrNoise,
                };
                report.indicators.push(UncertaintyIndicator {
                    bbox: word.bbox,
                    confidence: word.confidence,
                    handwriting_score: hw_score,
                    handwriting_suspected: word.handwriting_suspected,
                    abstained: false,
                    reason,
                });
            }
        }
        line.uncertain = line_uncertain;
    }

    Ok(report)
}

/// Evaluates image regions directly without decoded text (for fast UI/FFI pre-flight or standalone
/// handwriting stroke inspection).
pub fn inspect_image_handwriting_regions(
    img: &ImageBuffer,
    regions: &[NormalizedBBox],
    config: &HandwritingConfig,
    cancel: &CancelToken,
) -> DocIntelResult<UncertaintyReport> {
    cancel.check("hw_inspect_start")?;
    config.validate()?;

    let mut report = UncertaintyReport::default();
    for &bbox in regions {
        cancel.check("hw_inspect_loop")?;
        let stats = analyze_crop_stroke_morphology(img, bbox, config);
        let multi_line_print_block = bbox.height() >= 0.06 || bbox.width() >= 0.25;
        let eff_thresh = if multi_line_print_block {
            (config.handwriting_score_threshold + 0.16).clamp(0.68, 0.86)
        } else {
            config.handwriting_score_threshold
        };
        let suspected = stats.handwriting_score >= eff_thresh;
        if suspected {
            report.handwriting_suspected = true;
        }
        // Without a recognizer output yet, high morphology irregularity flags handwriting indicator.
        if suspected || stats.ink_pixel_fraction > 0.005 {
            let reason = if suspected {
                UncertaintyReason::HandwritingIrregularity
            } else {
                UncertaintyReason::LowContrastOrNoise
            };
            if suspected {
                report.indicators.push(UncertaintyIndicator {
                    bbox,
                    confidence: Confidence::new(
                        (1.0 - stats.handwriting_score * 0.4).clamp(0.0, 1.0),
                    )?,
                    handwriting_score: stats.handwriting_score,
                    handwriting_suspected: true,
                    abstained: false,
                    reason,
                });
            }
        }
    }
    Ok(report)
}

const fn zero_morphology() -> StrokeMorphologyStats {
    StrokeMorphologyStats {
        ink_pixel_fraction: 0.0,
        baseline_jitter: 0.0,
        stroke_width_cv: 0.0,
        slant_dispersion: 0.0,
        handwriting_score: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::OcrWord;
    use docintel_image::PixelFormat;
    use docintel_types::Provenance;

    fn render_printed_word_patch(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        // Clean uniform axis-aligned stems (`4px` wide vertical pillars on rigid `y = 8..40`).
        for col_start in [10usize, 26, 42, 58, 74, 90] {
            for y in 8..40 {
                for x in col_start..(col_start + 4) {
                    let off = (y * (w as usize) + x) * 3;
                    rgb[off] = 15;
                    rgb[off + 1] = 15;
                    rgb[off + 2] = 15;
                }
            }
            // Flat horizontal crossbar
            for y in 22..26 {
                for x in col_start..(col_start + 12) {
                    let off = (y * (w as usize) + x) * 3;
                    rgb[off] = 15;
                    rgb[off + 1] = 15;
                    rgb[off + 2] = 15;
                }
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
    }

    fn render_handwritten_cursive_patch(w: u32, h: u32) -> DocIntelResult<ImageBuffer> {
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        // Wavy sinusoidal cursive strokes with varying thickness and strong diagonal loops!
        for x in 6..(w as usize - 6) {
            let xf = x as f64;
            let yc = (h as f64 * 0.50) + (xf * 0.28).sin() * 14.0;
            let thick = if (x / 7) % 2 == 0 { 1isize } else { 4isize };
            for dy in -thick..=thick {
                let y = (yc.round() as isize + dy).clamp(1, (h as isize) - 2) as usize;
                let off = (y * (w as usize) + x) * 3;
                rgb[off] = 18;
                rgb[off + 1] = 18;
                rgb[off + 2] = 18;
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
    }

    #[test]
    fn distinguishes_cursive_handwriting_from_printed_text_and_abstains_illegible_lines(
    ) -> DocIntelResult<()> {
        let printed = render_printed_word_patch(128, 48)?;
        let handwritten = render_handwritten_cursive_patch(128, 48)?;
        let full_box = NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?;
        let cfg = HandwritingConfig::default();

        let p_stats = analyze_crop_stroke_morphology(&printed, full_box, &cfg);
        let h_stats = analyze_crop_stroke_morphology(&handwritten, full_box, &cfg);
        assert!(
            h_stats.handwriting_score > p_stats.handwriting_score + 0.15,
            "cursive ({:.3}) should outscore printed ({:.3})",
            h_stats.handwriting_score,
            p_stats.handwriting_score
        );
        assert!(h_stats.handwriting_score >= cfg.handwriting_score_threshold);

        // Build side-by-side image (`256x48`): left = readable cursive, right = illegible scribble.
        let mut combo_rgb = vec![248u8; 256 * 48 * 3];
        for y in 0..48usize {
            for x in 0..128usize {
                let src = (y * 128 + x) * 3;
                let dst = (y * 256 + x) * 3;
                combo_rgb[dst..dst + 3].copy_from_slice(&handwritten.data[src..src + 3]);
                let dst_r = (y * 256 + (x + 128)) * 3;
                combo_rgb[dst_r..dst_r + 3].copy_from_slice(&handwritten.data[src..src + 3]);
            }
        }
        let combo = ImageBuffer::new(256, 48, PixelFormat::Rgb8, combo_rgb, None)?;

        let left_box = NormalizedBBox::new(0.0, 0.0, 0.5, 1.0)?;
        let right_box = NormalizedBBox::new(0.5, 0.0, 1.0, 1.0)?;
        let mut lines = vec![
            OcrLine {
                text: "Signed".to_string(),
                words: vec![OcrWord {
                    text: "Signed".to_string(),
                    bbox: left_box,
                    confidence: Confidence::new(0.61)?,
                    uncertain: true,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredOcr,
                }],
                bbox: left_box,
                confidence: Confidence::new(0.61)?,
                reading_order: 0,
                uncertain: true,
            },
            OcrLine {
                text: "xqzzw".to_string(),
                words: vec![OcrWord {
                    text: "xqzzw".to_string(),
                    bbox: right_box,
                    confidence: Confidence::new(0.14)?, // below 0.25 -> must abstain, NEVER fabricate!
                    uncertain: true,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredOcr,
                }],
                bbox: right_box,
                confidence: Confidence::new(0.14)?,
                reading_order: 1,
                uncertain: true,
            },
        ];

        let report = assess_page_handwriting_and_uncertainty(
            &combo,
            &mut lines,
            &OcrOptions::default(),
            &cfg,
            &CancelToken::new(),
        )?;

        assert!(report.handwriting_suspected);
        assert_eq!(report.handwritten_word_count, 1);
        assert_eq!(report.uncertain_word_count, 1);
        assert_eq!(report.abstained_line_count, 1);
        assert_eq!(lines[0].words[0].text, "Signed");
        assert!(lines[0].words[0].handwriting_suspected);
        assert!(lines[0].words[0].uncertain);

        // Illegible low-confidence line must be cleared (never fabricated).
        assert!(lines[1].text.is_empty());
        assert!(lines[1].words.is_empty());
        assert!(lines[1].uncertain);
        assert!(report
            .indicators
            .iter()
            .any(|i| i.abstained && i.reason == UncertaintyReason::UnreadableAbstained));

        // Validation & cancellation guards.
        assert!(HandwritingConfig {
            abstain_below_confidence: 1.5,
            ..HandwritingConfig::default()
        }
        .validate()
        .is_err());

        let canceled = CancelToken::new();
        canceled.cancel();
        assert!(inspect_image_handwriting_regions(&combo, &[left_box], &cfg, &canceled).is_err());
        Ok(())
    }
}

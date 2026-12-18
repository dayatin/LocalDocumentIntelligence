//! PaddleOCR DBNet probability-map binarization, 8-connected component labeling,
//! rotating-calipers minimum-area bounding rectangles, and DBNet unclip expansion (`REQ-OCR-003`).

use docintel_ai::TensorValue;
use docintel_image::{ImageBuffer, PixelFormat, Point2f};
use docintel_types::{CancelToken, DocIntelError, DocIntelResult, NormalizedBBox};

/// Configuration parameters for DBNet probability map decoding.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DbNetConfig {
    /// Pixel binarization threshold applied to the `[H, W]` probability map (`default 0.30`).
    pub binary_thresh: f32,
    /// Minimum mean foreground probability required to retain a candidate box (`default 0.50`).
    pub box_thresh: f32,
    /// DBNet shrunk-kernel expansion multiplier (`1.0` = no expansion; `1.5`..`2.0` default `1.50`
    /// expands each edge outward by `area * unclip_ratio / perimeter`).
    pub unclip_ratio: f32,
    /// Minimum bounding-box shorter side length in probability-map pixels (`default 3`).
    pub min_box_side_px: u32,
    /// IoU suppression threshold `[0.05..=0.95]` used by non-maximum suppression (`default 0.45`)
    /// so redundant overlapping boxes collapse while partial horizontal line halves stay intact (`11.1.1`).
    pub nms_iou_threshold: f32,
    /// Adaptive horizontal padding ratio around text crops (`0.08..=0.12`, default `0.10`) (`17.1.1`).
    pub line_pad_x_ratio: f32,
    /// Adaptive vertical padding ratio around text crops (`0.08..=0.12`, default `0.10`) (`17.1.1`).
    pub line_pad_y_ratio: f32,
    /// Maximum candidate regions emitted per page to defend against noisy-page DoS (`default 1000`).
    pub max_candidates: usize,
}

impl Default for DbNetConfig {
    fn default() -> Self {
        Self {
            binary_thresh: 0.30,
            box_thresh: 0.50,
            unclip_ratio: 1.65,
            min_box_side_px: 3,
            nms_iou_threshold: 0.45,
            line_pad_x_ratio: 0.10,
            line_pad_y_ratio: 0.10,
            max_candidates: 1_000,
        }
    }
}

impl DbNetConfig {
    /// Validates caller-supplied DBNet parameters.
    pub fn validate(&self) -> DocIntelResult<()> {
        if !self.binary_thresh.is_finite() || !(0.01..=0.99).contains(&self.binary_thresh) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_THRESH",
                "binary_thresh must be within 0.01..=0.99",
            ));
        }
        if !self.box_thresh.is_finite() || !(0.0..=1.0).contains(&self.box_thresh) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_BOX_THRESH",
                "box_thresh must be within 0.0..=1.0",
            ));
        }
        if !self.unclip_ratio.is_finite() || !(1.0..=4.0).contains(&self.unclip_ratio) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_UNCLIP",
                "unclip_ratio must be within 1.0..=4.0",
            ));
        }
        if !self.min_box_side_px.gt(&0) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_MIN_SIDE",
                "min_box_side_px must be >= 1",
            ));
        }
        if !self.nms_iou_threshold.is_finite() || !(0.05..=0.95).contains(&self.nms_iou_threshold) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_NMS_IOU",
                "nms_iou_threshold must be finite and within 0.05..=0.95",
            ));
        }
        if !self.line_pad_x_ratio.is_finite() || !(0.0..=0.25).contains(&self.line_pad_x_ratio) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_PAD_X",
                "line_pad_x_ratio must be within 0.0..=0.25",
            ));
        }
        if !self.line_pad_y_ratio.is_finite() || !(0.0..=0.25).contains(&self.line_pad_y_ratio) {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_PAD_Y",
                "line_pad_y_ratio must be within 0.0..=0.25",
            ));
        }
        if self.max_candidates == 0 || self.max_candidates > 10_000 {
            return Err(DocIntelError::invalid_input(
                "INVALID_DBNET_MAX_CANDIDATES",
                "max_candidates must be within 1..=10000",
            ));
        }
        Ok(())
    }
}

/// Extracted and unclipped text region returned by [`extract_dbnet_regions`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectedTextRegion {
    /// Clamped axis-aligned normalized page bounding box (`0.0..=1.0`).
    pub bbox: NormalizedBBox,
    /// Clockwise oriented polygon corners (`top_left, top_right, bottom_right, bottom_left`).
    pub quad: [Point2f; 4],
    /// Mean foreground probability inside the shrunk component core (`0.0..=1.0`).
    pub score: f32,
    /// Orientation angle of the longer text axis in degrees (`-45.0..=+45.0`).
    pub angle_deg: f32,
}

/// Extracts, filters, and unclips text line regions from a DBNet `[1, C, H, W]` or `[H, W]`
/// probability map tensor, ordered in top-to-bottom, left-to-right scan sequence.
pub fn extract_dbnet_regions(
    prob_tensor: &TensorValue,
    config: &DbNetConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<DetectedTextRegion>> {
    cancel.check("dbnet_start")?;
    config.validate()?;

    let Some(arr) = prob_tensor.as_f32() else {
        return Err(DocIntelError::invalid_input(
            "INVALID_DBNET_TENSOR",
            "detector output must be float32 tensor",
        ));
    };

    let shape = arr.shape();
    if shape.len() < 2 {
        return Err(DocIntelError::invalid_input(
            "INVALID_DBNET_RANK",
            "detector output tensor must have at least 2 spatial dimensions",
        ));
    }
    let map_h = shape[shape.len() - 2];
    let map_w = shape[shape.len() - 1];
    if map_h == 0 || map_w == 0 {
        return Ok(Vec::new());
    }

    let slice = arr.as_slice().ok_or_else(|| {
        DocIntelError::invalid_input(
            "NON_CONTIGUOUS_DBNET",
            "detector output tensor must be contiguous in memory",
        )
    })?;
    let plane_len = map_w * map_h;
    if slice.len() < plane_len {
        return Ok(Vec::new());
    }
    let prob = &slice[..plane_len];

    let mut mask = vec![false; plane_len];
    for (idx, &p) in prob.iter().enumerate() {
        if p.is_finite() && p >= config.binary_thresh {
            mask[idx] = true;
        }
    }

    let mut visited = vec![false; plane_len];
    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(256);
    let mut regions: Vec<DetectedTextRegion> = Vec::new();
    let min_side = config.min_box_side_px as f64;

    for y in 0..map_h {
        if y % 64 == 0 {
            cancel.check("dbnet_components")?;
        }
        for x in 0..map_w {
            let start_idx = y * map_w + x;
            if !mask[start_idx] || visited[start_idx] {
                continue;
            }

            visited[start_idx] = true;
            stack.clear();
            stack.push((x, y));

            let mut pts: Vec<(f64, f64)> = Vec::new();
            let mut prob_sum = 0.0f64;
            let mut count = 0usize;
            let mut bx0 = x;
            let mut by0 = y;
            let mut bx1 = x;
            let mut by1 = y;

            while let Some((cx, cy)) = stack.pop() {
                let cidx = cy * map_w + cx;
                prob_sum += f64::from(prob[cidx].clamp(0.0, 1.0));
                count += 1;
                bx0 = bx0.min(cx);
                by0 = by0.min(cy);
                bx1 = bx1.max(cx);
                by1 = by1.max(cy);

                // Keep outer pixel corners for convex hull / rotating calipers accuracy.
                let is_boundary = cx == 0
                    || cy == 0
                    || cx + 1 == map_w
                    || cy + 1 == map_h
                    || !mask[cy * map_w + cx - 1]
                    || !mask[cy * map_w + cx + 1]
                    || !mask[(cy - 1) * map_w + cx]
                    || !mask[(cy + 1) * map_w + cx];
                if is_boundary {
                    pts.push((cx as f64, cy as f64));
                    pts.push(((cx + 1) as f64, (cy + 1) as f64));
                    pts.push(((cx + 1) as f64, cy as f64));
                    pts.push((cx as f64, (cy + 1) as f64));
                }

                let y_min = cy.saturating_sub(1);
                let y_max = (cy + 1).min(map_h - 1);
                let x_min = cx.saturating_sub(1);
                let x_max = (cx + 1).min(map_w - 1);
                for ny in y_min..=y_max {
                    let row = ny * map_w;
                    for nx in x_min..=x_max {
                        let nidx = row + nx;
                        if mask[nidx] && !visited[nidx] {
                            visited[nidx] = true;
                            stack.push((nx, ny));
                        }
                    }
                }
            }

            if count == 0 {
                continue;
            }
            let score = (prob_sum / (count as f64)) as f32;
            if score < config.box_thresh {
                continue;
            }

            let raw_w = (bx1 - bx0 + 1) as f64;
            let raw_h = (by1 - by0 + 1) as f64;
            if raw_w.min(raw_h) < min_side && config.unclip_ratio <= 1.001 {
                continue;
            }

            let hull = convex_hull(&pts);
            let rect = minimum_area_rect(&hull, bx0, by0, bx1 + 1, by1 + 1);
            if rect.width.min(rect.height) < (min_side * 0.5) && config.unclip_ratio <= 1.001 {
                continue;
            }

            let area = rect.width * rect.height;
            let perimeter = 2.0 * (rect.width + rect.height);
            // Cap DBNet unclip expansion to <= 2.5% of map height (min 8px) so normal single
            // text lines get full unclipping while accidental multi-line blobs can never
            // explode by 100+ px across entire paragraphs or diagrams.
            let max_expand = (map_h as f64 * 0.025).max(8.0);
            let expand = if config.unclip_ratio <= 1.001 || perimeter <= 1e-6 {
                0.0
            } else {
                ((area * f64::from(config.unclip_ratio)) / perimeter).min(max_expand)
            };

            let unclipped_w = rect.width + 2.0 * expand;
            let unclipped_h = rect.height + 2.0 * expand;
            if unclipped_w.min(unclipped_h) < min_side {
                continue;
            }

            let hw = unclipped_w * 0.5;
            let hh = unclipped_h * 0.5;
            let (ux, uy) = rect.u_axis;
            let (vx, vy) = rect.v_axis;

            let corners_px = [
                (rect.cx - hw * ux - hh * vx, rect.cy - hw * uy - hh * vy),
                (rect.cx + hw * ux - hh * vx, rect.cy + hw * uy - hh * vy),
                (rect.cx + hw * ux + hh * vx, rect.cy + hw * uy + hh * vy),
                (rect.cx - hw * ux + hh * vx, rect.cy - hw * uy + hh * vy),
            ];

            let w_f = map_w as f64;
            let h_f = map_h as f64;
            let mut quad_pts = [Point2f { x: 0.0, y: 0.0 }; 4];
            let mut nx0 = 1.0f32;
            let mut ny0 = 1.0f32;
            let mut nx1 = 0.0f32;
            let mut ny1 = 0.0f32;

            for (i, (px, py)) in corners_px.into_iter().enumerate() {
                let nx = (px / w_f).clamp(0.0, 1.0) as f32;
                let ny = (py / h_f).clamp(0.0, 1.0) as f32;
                quad_pts[i] = Point2f { x: nx, y: ny };
                nx0 = nx0.min(nx);
                ny0 = ny0.min(ny);
                nx1 = nx1.max(nx);
                ny1 = ny1.max(ny);
            }

            if (nx1 - nx0) < 1e-4 || (ny1 - ny0) < 1e-4 {
                continue;
            }
            let bbox = NormalizedBBox::new(nx0, ny0, nx1, ny1)?;
            let angle_deg = uy.atan2(ux).to_degrees() as f32;

            regions.push(DetectedTextRegion {
                bbox,
                quad: quad_pts,
                score,
                angle_deg,
            });
        }
    }

    regions = apply_dbnet_iou_nms(regions, config.nms_iou_threshold);
    sort_regions_reading_order(&mut regions);

    if regions.len() > config.max_candidates {
        regions.truncate(config.max_candidates);
    }
    Ok(regions)
}

/// Sorts detected text regions in true top-to-bottom, left-to-right reading order without
/// fixed `0.02`-band quantization glitches that swap left/right halves of slightly tilted lines.
fn sort_regions_reading_order(regions: &mut [DetectedTextRegion]) {
    if regions.len() < 2 {
        return;
    }
    // Initial sort by top-to-bottom vertical center.
    regions.sort_by(|a, b| {
        let ay = (a.bbox.y0 + a.bbox.y1) * 0.5;
        let by = (b.bbox.y0 + b.bbox.y1) * 0.5;
        ay.total_cmp(&by)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });
    // Group into same-baseline bands whenever vertical overlap >= 45% of min height
    // or center distance <= 0.50 * min height, then sort each band strictly left-to-right.
    let mut i = 0usize;
    while i < regions.len() {
        let mut band_y0 = regions[i].bbox.y0;
        let mut band_y1 = regions[i].bbox.y1;
        let mut j = i + 1;
        while j < regions.len() {
            let bh = (band_y1 - band_y0).max(1e-4);
            let rh = regions[j].bbox.height().max(1e-4);
            let min_h = bh.min(rh);
            let y_ov = (band_y1.min(regions[j].bbox.y1) - band_y0.max(regions[j].bbox.y0)).max(0.0);
            let band_cy = (band_y0 + band_y1) * 0.5;
            let reg_cy = (regions[j].bbox.y0 + regions[j].bbox.y1) * 0.5;
            if y_ov / min_h >= 0.45 || (reg_cy - band_cy).abs() <= min_h * 0.50 {
                band_y0 = band_y0.min(regions[j].bbox.y0);
                band_y1 = band_y1.max(regions[j].bbox.y1);
                j += 1;
            } else {
                break;
            }
        }
        if j - i > 1 {
            regions[i..j].sort_by(|a, b| a.bbox.x0.total_cmp(&b.bbox.x0));
        }
        i = j;
    }
}

/// Applies non-maximum suppression over DBNet candidate regions using bounding-box `IoU`
/// (`iou >= iou_thresh`) and strict near-total interior containment (`>= 0.90` area inside a
/// higher-scoring enclosing region), while preserving staggered partial-overlap line halves
/// (`IoU < iou_thresh`) for downstream LCS word stitching (`11.1.1`).
#[must_use]
pub fn apply_dbnet_iou_nms(
    regions: Vec<DetectedTextRegion>,
    iou_thresh: f32,
) -> Vec<DetectedTextRegion> {
    if regions.len() < 2 {
        return regions;
    }
    let thresh = if iou_thresh.is_finite() {
        iou_thresh.clamp(0.05, 0.95)
    } else {
        0.45
    };

    let area_of = |b: &NormalizedBBox| -> f32 { (b.width() * b.height()).max(1e-8) };
    let score_bucket = |s: f32| -> i32 {
        if s.is_finite() {
            (s.clamp(0.0, 10.0) / 0.04).floor() as i32
        } else {
            i32::MIN
        }
    };
    let mut order: Vec<usize> = (0..regions.len()).collect();
    order.sort_by(|&ia, &ib| {
        score_bucket(regions[ib].score)
            .cmp(&score_bucket(regions[ia].score))
            .then_with(|| area_of(&regions[ib].bbox).total_cmp(&area_of(&regions[ia].bbox)))
            .then_with(|| regions[ib].score.total_cmp(&regions[ia].score))
            .then_with(|| ia.cmp(&ib))
    });

    let mut kept_indices: Vec<usize> = Vec::with_capacity(regions.len());
    for cand_idx in order {
        let cand = &regions[cand_idx];
        let cand_area = area_of(&cand.bbox);
        let suppressed = kept_indices.iter().any(|&kept_idx| {
            let kept = &regions[kept_idx];
            if cand.bbox.iou(&kept.bbox) >= thresh {
                return true;
            }
            // Only suppress a redundant interior sub-fragment strictly swallowed inside a
            // higher-priority enclosing box on the same line (never staggered line extensions).
            let ix0 = cand.bbox.x0.max(kept.bbox.x0);
            let iy0 = cand.bbox.y0.max(kept.bbox.y0);
            let ix1 = cand.bbox.x1.min(kept.bbox.x1);
            let iy1 = cand.bbox.y1.min(kept.bbox.y1);
            if ix1 <= ix0 || iy1 <= iy0 {
                return false;
            }
            let inter_area = (ix1 - ix0) * (iy1 - iy0);
            let min_h = cand.bbox.height().min(kept.bbox.height()).max(1e-5);
            let y_ov_ratio = (iy1 - iy0) / min_h;
            (inter_area / cand_area) >= 0.90 && y_ov_ratio >= 0.70
        });
        if !suppressed {
            kept_indices.push(cand_idx);
        }
    }

    kept_indices.into_iter().map(|idx| regions[idx]).collect()
}

/// Splits abnormally tall DBNet regions that accidentally bridged 2–3 tightly spaced
/// horizontal text lines into atomic single-line regions using horizontal ink-projection
/// valleys from `img`, while keeping genuine large display headings (which have continuous
/// ink without internal horizontal white valleys) intact.
///
/// After splitting, applies IoU/containment NMS so overlapping sibling detections on the
/// same line band are deduplicated cleanly before SVTR/CTC recognition.
#[must_use]
pub fn split_multiline_dbnet_regions(
    img: &ImageBuffer,
    regions: Vec<DetectedTextRegion>,
    nms_iou_threshold: f32,
) -> Vec<DetectedTextRegion> {
    if regions.is_empty() || img.width < 16 || img.height < 16 {
        return regions;
    }

    let mut horiz_heights: Vec<f32> = regions
        .iter()
        .filter(|r| r.bbox.width() > r.bbox.height() * 1.4 && r.bbox.height() > 0.004)
        .map(|r| r.bbox.height())
        .collect();
    if horiz_heights.is_empty() {
        horiz_heights = regions.iter().map(|r| r.bbox.height()).collect();
    }
    horiz_heights.sort_by(f32::total_cmp);
    // Use the 25th-percentile height (not 50th) as the single-line reference so pages where
    // half or more DBNet boxes accidentally merged 2-4 lines (e.g. dense book scans) do NOT
    // poison the reference height and skip splitting!
    let p25_idx = horiz_heights.len() / 4;
    let median_h = horiz_heights[p25_idx].clamp(0.008, 0.032);
    let median_h_px = (median_h * img.height as f32).max(6.0);

    let img_w = img.width as usize;
    let img_h = img.height as usize;
    let bpp = match img.format {
        PixelFormat::Gray8 => 1usize,
        PixelFormat::Rgb8 => 3usize,
        PixelFormat::Rgba8 => 4usize,
    };
    if img.data.len() < img_w.saturating_mul(img_h).saturating_mul(bpp) {
        return regions;
    }

    let pixel_luma = |x: usize, y: usize| -> u8 {
        let off = (y * img_w + x) * bpp;
        match bpp {
            1 => img.data[off],
            _ => {
                let r = u32::from(img.data[off]);
                let g = u32::from(img.data[off + 1]);
                let b = u32::from(img.data[off + 2]);
                ((r * 77 + g * 150 + b * 29) >> 8) as u8
            }
        }
    };

    let find_bands_in_xrange = |sx0: usize,
                                sx1: usize,
                                y0: usize,
                                y1: usize,
                                ink_thresh: u8,
                                max_single_h: usize,
                                min_band_h: usize,
                                max_valley_ratio: f32|
     -> Option<(Vec<(usize, usize)>, f32)> {
        let sw = sx1.saturating_sub(sx0);
        let ch = y1.saturating_sub(y0);
        if sw < 8 || ch < 12 {
            return None;
        }
        let mut row_ink = vec![0.0f32; ch];
        let mut peak_ink = 0.0f32;
        for (ry, y) in (y0..y1).enumerate() {
            let mut dark = 0u32;
            for x in sx0..sx1 {
                if pixel_luma(x, y) < ink_thresh {
                    dark += 1;
                }
            }
            let frac = dark as f32 / sw as f32;
            row_ink[ry] = frac;
            if frac > peak_ink {
                peak_ink = frac;
            }
        }
        if peak_ink < 0.015 {
            return None;
        }

        let active_thresh = (peak_ink * 0.16).max(0.008);
        let mut raw_bands: Vec<(usize, usize)> = Vec::new();
        let mut in_band = false;
        let mut b_start = 0usize;
        for (ry, &ink) in row_ink.iter().enumerate() {
            if ink >= active_thresh {
                if !in_band {
                    in_band = true;
                    b_start = ry;
                }
            } else if in_band {
                in_band = false;
                raw_bands.push((b_start, ry - 1));
            }
        }
        if in_band {
            raw_bands.push((b_start, ch - 1));
        }

        let mut bands: Vec<(usize, usize)> = Vec::with_capacity(raw_bands.len());
        for (s, e) in raw_bands {
            if let Some(last) = bands.last_mut() {
                let gap = s.saturating_sub(last.1 + 1);
                let merged_h = e.saturating_sub(last.0) + 1;
                if gap <= 1 && merged_h <= max_single_h {
                    last.1 = e;
                    continue;
                }
            }
            bands.push((s, e));
        }
        bands.retain(|&(s, e)| (e - s + 1) >= min_band_h);
        if bands.len() < 2 {
            return None;
        }

        let mut worst_valley_ratio = 0.0f32;
        for pair in bands.windows(2) {
            let v_start = pair[0].1 + 1;
            let v_end = pair[1].0;
            if v_start >= v_end {
                return None;
            }
            let min_valley = row_ink[v_start..v_end]
                .iter()
                .copied()
                .fold(f32::INFINITY, f32::min);
            let ratio = min_valley / peak_ink.max(1e-5);
            if ratio > max_valley_ratio {
                return None;
            }
            worst_valley_ratio = worst_valley_ratio.max(ratio);
        }
        Some((bands, worst_valley_ratio))
    };

    // Fallback valley-minima splitter for stubborn 2-4 line dense boxes where ascenders/descenders
    // or mild curvature keep inter-line ink slightly above `active_thresh`.
    let find_valley_minima_bands = |sx0: usize,
                                    sx1: usize,
                                    y0: usize,
                                    y1: usize,
                                    ink_thresh: u8,
                                    est_line_h: f32,
                                    min_band_h: usize|
     -> Option<Vec<(usize, usize)>> {
        let sw = sx1.saturating_sub(sx0);
        let ch = y1.saturating_sub(y0);
        if sw < 12 || (ch as f32) < est_line_h * 1.75 {
            return None;
        }
        let expected_lines = ((ch as f32) / est_line_h).round().clamp(2.0, 12.0) as usize;
        let mut row_ink = vec![0.0f32; ch];
        let mut peak_ink = 0.0f32;
        for (ry, y) in (y0..y1).enumerate() {
            let mut dark = 0u32;
            for x in sx0..sx1 {
                if pixel_luma(x, y) < ink_thresh {
                    dark += 1;
                }
            }
            let frac = dark as f32 / sw as f32;
            row_ink[ry] = frac;
            if frac > peak_ink {
                peak_ink = frac;
            }
        }
        if peak_ink < 0.02 {
            return None;
        }
        // 3-row box smooth to suppress 1px grain while preserving inter-line valleys.
        let mut smooth = vec![0.0f32; ch];
        for ry in 0..ch {
            let a = row_ink[ry.saturating_sub(1)];
            let b = row_ink[ry];
            let c = row_ink[(ry + 1).min(ch - 1)];
            smooth[ry] = (a + 2.0 * b + c) * 0.25;
        }
        let step = (ch as f32) / (expected_lines as f32);
        let search_rad = (step * 0.32).max(3.0) as usize;
        let mut cuts: Vec<usize> = Vec::with_capacity(expected_lines - 1);
        for k in 1..expected_lines {
            let target = (k as f32 * step).round() as usize;
            let lo = target.saturating_sub(search_rad).max(min_band_h);
            let hi = (target + search_rad).min(ch.saturating_sub(min_band_h + 1));
            if lo >= hi {
                return None;
            }
            let mut best_y = lo;
            let mut best_val = f32::INFINITY;
            for (ry, &val) in smooth.iter().enumerate().take(hi + 1).skip(lo) {
                if val < best_val {
                    best_val = val;
                    best_y = ry;
                }
            }
            if best_val / peak_ink > 0.28 {
                return None;
            }
            cuts.push(best_y);
        }
        let mut bands = Vec::with_capacity(expected_lines);
        let mut start = 0usize;
        for cut in cuts {
            if cut > start + min_band_h {
                bands.push((start, cut.saturating_sub(1)));
            }
            start = (cut + 1).min(ch - 1);
        }
        if ch > start + min_band_h {
            bands.push((start, ch - 1));
        }
        (bands.len() >= 2).then_some(bands)
    };

    let mut split_any = false;
    let mut out: Vec<DetectedTextRegion> = Vec::with_capacity(regions.len() + 8);

    for reg in &regions {
        let h = reg.bbox.height();
        let w = reg.bbox.width();
        let px_w = w * img.width as f32;
        let px_h = h * img.height as f32;
        // Giant multi-paragraph / multi-line blobs (`>= 6%` page height and `>= 24px` wide)
        // often have a 90° vertical rotating-calipers major axis or `h >= w`; always attempt
        // horizontal-line valley splitting on them instead of feeding 15+ stacked lines to SVTR!
        let is_giant_blob = h >= 0.06 && px_w >= 24.0 && px_h >= (median_h_px * 1.8).max(24.0);
        let tall_candidate = is_giant_blob
            || (regions.len() >= 3 && h >= median_h * 1.50)
            || (regions.len() < 3 && px_h >= 28.0 && px_w >= 24.0);
        // Normalize rotating-calipers angle modulo 180° so ±180° horizontal boxes are not skipped!
        let tilt_deg = {
            let a = reg.angle_deg.rem_euclid(180.0);
            a.min(180.0 - a)
        };
        if !tall_candidate || (!is_giant_blob && (w <= h * 1.10 || tilt_deg > 15.0)) {
            let refined = if px_w >= 64.0 && px_h >= 6.0 && px_w > px_h * 2.2 && tilt_deg <= 15.0 {
                refine_single_line_quad_from_image(img, *reg, &pixel_luma)
            } else {
                *reg
            };
            out.push(refined);
            continue;
        }

        let x0 = ((reg.bbox.x0 * img.width as f32).floor() as usize).min(img_w.saturating_sub(1));
        let x1 = ((reg.bbox.x1 * img.width as f32).ceil() as usize).clamp(x0 + 1, img_w);
        let y0 = ((reg.bbox.y0 * img.height as f32).floor() as usize).min(img_h.saturating_sub(1));
        let y1 = ((reg.bbox.y1 * img.height as f32).ceil() as usize).clamp(y0 + 1, img_h);
        let crop_w = x1 - x0;
        let crop_h = y1 - y0;
        if crop_w < 12 || crop_h < 14 {
            out.push(*reg);
            continue;
        }

        // Compute adaptive luma threshold from the crop's [min..max] range so both
        // clean white and slightly shaded scans separate foreground ink reliably.
        let mut min_l = 255u8;
        let mut max_l = 0u8;
        for y in y0..y1 {
            for x in (x0..x1).step_by(2) {
                let l = pixel_luma(x, y);
                min_l = min_l.min(l);
                max_l = max_l.max(l);
            }
        }
        if max_l.saturating_sub(min_l) < 35 {
            out.push(*reg);
            continue;
        }
        let ink_thresh = (((u32::from(min_l) + u32::from(max_l)) / 2).clamp(95, 215)) as u8;
        let max_single_h = (median_h_px * 1.28).max(12.0) as usize;
        let min_band_h = ((median_h_px * 0.32).round() as usize).max(4);

        // Try full-width horizontal projection first; if slight page curvature/skew bridged
        // the full-width valley, probe 5 narrow horizontal strips (20% width each) and track
        // cross-strip vertical slope `dy/dx` so split quads follow tilted/curved book lines
        // without slicing diagonally through adjacent lines.
        let mut band_slope_dy_per_px = 0.0f32;
        let mut band_anchor_x = (x0 + x1) as f32 * 0.5;
        let chosen_bands =
            find_bands_in_xrange(x0, x1, y0, y1, ink_thresh, max_single_h, min_band_h, 0.26)
                .map(|(b, _)| {
                    if crop_w >= 120 {
                        let left_x1 = x0 + (crop_w * 2) / 5;
                        let right_x0 = x0 + (crop_w * 3) / 5;
                        let left_cx = (x0 + left_x1) as f32 * 0.5;
                        let right_cx = (right_x0 + x1) as f32 * 0.5;
                        let mut slope_sum = 0.0f32;
                        let mut slope_cnt = 0usize;
                        for &(bs, be) in &b {
                            if let (Some(yc_l), Some(yc_r)) = (
                                band_ink_y_centroid(
                                    x0,
                                    left_x1,
                                    y0 + bs,
                                    y0 + be + 1,
                                    ink_thresh,
                                    &pixel_luma,
                                ),
                                band_ink_y_centroid(
                                    right_x0,
                                    x1,
                                    y0 + bs,
                                    y0 + be + 1,
                                    ink_thresh,
                                    &pixel_luma,
                                ),
                            ) {
                                slope_sum += (yc_r - yc_l) / (right_cx - left_cx).max(1.0);
                                slope_cnt += 1;
                            }
                        }
                        if slope_cnt > 0 {
                            let s = (slope_sum / (slope_cnt as f32)).clamp(-0.038, 0.038);
                            if (s * (crop_w as f32)).abs() >= 0.8 {
                                band_slope_dy_per_px = s;
                            }
                        }
                    }
                    b
                })
                .or_else(|| {
                    if crop_w < 48 {
                        return None;
                    }
                    type StripBandResult = (f32, Vec<(usize, usize)>, f32);
                    let num_strips = if crop_w >= 260 { 5usize } else { 3usize };
                    let mut strip_results: Vec<StripBandResult> = Vec::new();
                    for si in 0..num_strips {
                        let (sx0, sx1) = if num_strips == 5 {
                            (x0 + (crop_w * si) / 5, x0 + (crop_w * (si + 1)) / 5)
                        } else {
                            match si {
                                0 => (x0, x0 + (crop_w * 2) / 5),
                                1 => (x0 + (crop_w * 3) / 10, x0 + (crop_w * 7) / 10),
                                _ => (x0 + (crop_w * 3) / 5, x1),
                            }
                        };
                        if sx1.saturating_sub(sx0) < 32 {
                            continue;
                        }
                        let scx = (sx0 + sx1) as f32 * 0.5;
                        if let Some((b, v_ratio)) = find_bands_in_xrange(
                            sx0,
                            sx1,
                            y0,
                            y1,
                            ink_thresh,
                            max_single_h,
                            min_band_h,
                            0.28,
                        ) {
                            strip_results.push((scx, b, v_ratio));
                        }
                    }
                    // Require at least 2 strips to agree on >= 2 bands when splitting small/medium boxes
                    // (prevents a single hollow glyph like 'o'/'0' in one strip from splitting a 1-line word).
                    if strip_results.len() < 2 && regions.len() < 4 {
                        strip_results.clear();
                    }
                    if strip_results.is_empty()
                        && regions.len() >= 4
                        && (crop_h as f32) >= median_h_px * 2.05
                    {
                        // Last resort for clearly multi-line dense blobs (>= 2.05x body median height):
                        // local-minimum valley search across left, center, and right strips.
                        let est_h = median_h_px.max(10.0);
                        let strips = [
                            (x0, x0 + crop_w / 3),
                            (x0 + crop_w / 3, x0 + (crop_w * 2) / 3),
                            (x0 + (crop_w * 2) / 3, x1),
                        ];
                        for (sx0, sx1) in strips {
                            if let Some(b) = find_valley_minima_bands(
                                sx0, sx1, y0, y1, ink_thresh, est_h, min_band_h,
                            ) {
                                strip_results.push(((sx0 + sx1) as f32 * 0.5, b, 0.28));
                            }
                        }
                    }
                    if strip_results.is_empty() {
                        return None;
                    }
                    // Pick the cleanest strip (preferring highest consistent band count, then lowest valley ratio).
                    let best_idx = strip_results
                        .iter()
                        .enumerate()
                        .max_by(|(_, a), (_, b)| {
                            a.1.len().cmp(&b.1.len()).then_with(|| b.2.total_cmp(&a.2))
                        })
                        .map(|(i, _)| i)?;
                    let target_len = strip_results[best_idx].1.len();
                    let same_len: Vec<&StripBandResult> = strip_results
                        .iter()
                        .filter(|s| s.1.len() == target_len)
                        .collect();
                    if same_len.len() >= 2 && crop_w >= 120 {
                        let first = same_len[0];
                        let last = same_len[same_len.len() - 1];
                        let dx = (last.0 - first.0).max(1.0);
                        let mut sum_dy = 0.0f32;
                        for k in 0..target_len {
                            let c0 = (first.1[k].0 + first.1[k].1) as f32 * 0.5;
                            let c1 = (last.1[k].0 + last.1[k].1) as f32 * 0.5;
                            sum_dy += c1 - c0;
                        }
                        let avg_dy = sum_dy / (target_len as f32);
                        if avg_dy.abs() >= 2.0 {
                            // Clamp slope to +-2.2 degrees so tilted book lines track cleanly
                            // without inflating axis-aligned box heights.
                            band_slope_dy_per_px = (avg_dy / dx).clamp(-0.038, 0.038);
                        }
                    }
                    band_anchor_x = strip_results[best_idx].0;
                    Some(strip_results[best_idx].1.clone())
                });

        let Some(bands) = chosen_bands else {
            let trimmed = if regions.len() >= 3 && px_h >= median_h_px * 1.30 && crop_w >= 48 {
                trim_single_line_neighbor_bleed(img, *reg, median_h_px, ink_thresh, &pixel_luma)
            } else {
                *reg
            };
            let tw = (trimmed.bbox.width() * (img.width as f32)).max(1.0);
            let th = (trimmed.bbox.height() * (img.height as f32)).max(1.0);
            let refined = if tw >= 64.0 && th >= 6.0 && tw > th * 2.2 && tilt_deg <= 15.0 {
                refine_single_line_quad_from_image(img, trimmed, &pixel_luma)
            } else {
                trimmed
            };
            out.push(refined);
            continue;
        };

        split_any = true;
        let h_inv = 1.0 / (img.height as f32);
        let w_inv = 1.0 / (img.width as f32);

        for (bi, &(bs, be)) in bands.iter().enumerate() {
            let pad_up = if bi == 0 {
                bs.min(2)
            } else {
                (bs.saturating_sub(bands[bi - 1].1 + 1) / 2).min(2)
            };
            let pad_dn = if bi + 1 == bands.len() {
                (crop_h - 1 - be).min(2)
            } else {
                (bands[bi + 1].0.saturating_sub(be + 1) / 2).min(2)
            };
            let abs_y0_anchor = (y0 + bs.saturating_sub(pad_up)) as f32;
            let abs_y1_anchor = (y0 + be + 1 + pad_dn).min(img_h) as f32;

            // Tighten horizontal extent along the slanted band so short tail lines
            // get an accurate width without clipping slanted ends.
            let mut lx0 = x1;
            let mut lx1 = x0;
            for x in x0..x1 {
                let dy = ((x as f32 - band_anchor_x) * band_slope_dy_per_px).round() as isize;
                let sy0 = ((y0 + bs) as isize + dy).clamp(0, img_h as isize - 1) as usize;
                let sy1 =
                    ((y0 + be) as isize + dy).clamp(sy0 as isize, img_h as isize - 1) as usize;
                for y in sy0..=sy1 {
                    if pixel_luma(x, y) < ink_thresh {
                        lx0 = lx0.min(x);
                        lx1 = lx1.max(x + 1);
                        break;
                    }
                }
            }
            let (final_x0, final_x1) = if lx1 > lx0 + 4 {
                (lx0.saturating_sub(3).max(x0), (lx1 + 3).min(x1))
            } else {
                (x0, x1)
            };

            let dy_left = (final_x0 as f32 - band_anchor_x) * band_slope_dy_per_px;
            let dy_right = (final_x1 as f32 - band_anchor_x) * band_slope_dy_per_px;
            let tl_y = ((abs_y0_anchor + dy_left) * h_inv).clamp(0.0, 0.999);
            let tr_y = ((abs_y0_anchor + dy_right) * h_inv).clamp(0.0, 0.999);
            let br_y = ((abs_y1_anchor + dy_right) * h_inv).clamp(tr_y + 1e-4, 1.0);
            let bl_y = ((abs_y1_anchor + dy_left) * h_inv).clamp(tl_y + 1e-4, 1.0);

            let nx0 = (final_x0 as f32 * w_inv).clamp(0.0, 0.999);
            let nx1 = (final_x1 as f32 * w_inv).clamp(nx0 + 1e-4, 1.0);
            // Keep `bbox` height anchored to the true line height (centered at the quad midpoint)
            // so mild page tilt stored in `quad` does not inflate `bbox.height()` and poison
            // downstream typography/heading size estimation.
            let mid_y0 = (tl_y + tr_y) * 0.5;
            let mid_y1 = (bl_y + br_y) * 0.5;
            let ny0 = mid_y0.clamp(0.0, 0.999);
            let ny1 = mid_y1.clamp(ny0 + 1e-4, 1.0);
            let quad_angle = band_slope_dy_per_px.atan().to_degrees();
            if let Ok(sub_bbox) = NormalizedBBox::new(nx0, ny0, nx1, ny1) {
                out.push(DetectedTextRegion {
                    bbox: sub_bbox,
                    quad: [
                        Point2f { x: nx0, y: tl_y },
                        Point2f { x: nx1, y: tr_y },
                        Point2f { x: nx1, y: br_y },
                        Point2f { x: nx0, y: bl_y },
                    ],
                    score: reg.score,
                    angle_deg: quad_angle,
                });
            }
        }
    }

    if !split_any {
        return out;
    }

    let mut deduped = apply_dbnet_iou_nms(out, nms_iou_threshold);
    sort_regions_reading_order(&mut deduped);
    deduped
}

fn band_ink_y_centroid(
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    ink_thresh: u8,
    pixel_luma: &impl Fn(usize, usize) -> u8,
) -> Option<f32> {
    let mut sum_wy = 0.0f64;
    let mut sum_w = 0.0f64;
    for y in y0..y1 {
        let mut dark = 0usize;
        for x in x0..x1 {
            if pixel_luma(x, y) < ink_thresh {
                dark += 1;
            }
        }
        if dark > 0 {
            let w = dark as f64;
            sum_wy += w * (y as f64 + 0.5);
            sum_w += w;
        }
    }
    (sum_w >= 4.0).then_some((sum_wy / sum_w) as f32)
}

/// Trims top/bottom neighbor-line overlap or excess vertical dilation from a single-line region
/// (`height >= 1.30x` body median) by locating clear horizontal ink valleys above and below the
/// central stroke band in the middle X corridor (`23.1.1`). Leaves solid tall headings untouched.
fn trim_single_line_neighbor_bleed(
    img: &ImageBuffer,
    reg: DetectedTextRegion,
    median_h_px: f32,
    ink_thresh: u8,
    pixel_luma: &impl Fn(usize, usize) -> u8,
) -> DetectedTextRegion {
    let img_w = img.width as usize;
    let img_h = img.height as usize;
    if img_w < 8 || img_h < 8 {
        return reg;
    }
    let x0 = ((reg.bbox.x0 * img.width as f32).floor() as usize).min(img_w.saturating_sub(1));
    let x1 = ((reg.bbox.x1 * img.width as f32).ceil() as usize).clamp(x0 + 1, img_w);
    let y0 = ((reg.bbox.y0 * img.height as f32).floor() as usize).min(img_h.saturating_sub(1));
    let y1 = ((reg.bbox.y1 * img.height as f32).ceil() as usize).clamp(y0 + 1, img_h);
    let crop_w = x1 - x0;
    let crop_h = y1 - y0;
    if crop_w < 24 || crop_h < 14 {
        return reg;
    }

    // Measure row ink density in center 60% horizontally so mild page curvature/tilt
    // does not smear inter-line gaps between left and right ends.
    let sx0 = x0 + crop_w / 5;
    let sx1 = (x0 + (crop_w * 4) / 5).max(sx0 + 1);
    let sw = sx1 - sx0;
    let mut row_ink = vec![0.0f32; crop_h];
    for (ry, y) in (y0..y1).enumerate() {
        let mut dark = 0u32;
        for x in sx0..sx1 {
            if pixel_luma(x, y) < ink_thresh {
                dark += 1;
            }
        }
        row_ink[ry] = dark as f32 / sw as f32;
    }

    let mut smooth = vec![0.0f32; crop_h];
    for ry in 0..crop_h {
        let a = row_ink[ry.saturating_sub(1)];
        let b = row_ink[ry];
        let c = row_ink[(ry + 1).min(crop_h - 1)];
        smooth[ry] = (a + 2.0 * b + c) * 0.25;
    }

    let core_lo = crop_h / 5;
    let core_hi = (crop_h * 4 / 5).max(core_lo + 1);
    let mut peak_row = crop_h / 2;
    let mut peak_ink = 0.0f32;
    for (ry, &v) in smooth.iter().enumerate().take(core_hi).skip(core_lo) {
        if v > peak_ink {
            peak_ink = v;
            peak_row = ry;
        }
    }
    if peak_ink < 0.025 {
        return reg;
    }

    // Walk outward from the peak ink plateau (`>= 0.45 * peak_ink`) to locate actual
    // line top/bottom boundaries before searching the surrounding inter-line whitespace gap.
    let plateau_thresh = peak_ink * 0.45;
    let mut core_start = peak_row;
    while core_start > 0 && smooth[core_start - 1] >= plateau_thresh {
        core_start -= 1;
    }
    let mut core_end = peak_row;
    while core_end + 1 < crop_h && smooth[core_end + 1] >= plateau_thresh {
        core_end += 1;
    }

    let valley_cutoff = peak_ink * 0.14;
    let gap_reach = (median_h_px * 0.45).round().max(4.0) as usize;

    let mut new_ry0 = 0usize;
    let mut best_top_val = f32::INFINITY;
    let top_start = core_start.saturating_sub(1);
    let top_end = core_start.saturating_sub(gap_reach);
    for ry in (top_end..=top_start).rev() {
        let v = smooth[ry];
        if v < best_top_val {
            best_top_val = v;
            if v <= valley_cutoff {
                new_ry0 = ry;
            }
        }
    }

    let mut new_ry1 = crop_h - 1;
    let mut best_bot_val = f32::INFINITY;
    let bot_start = (core_end + 1).min(crop_h - 1);
    let bot_end = (core_end + gap_reach).min(crop_h - 1);
    for (ry, &v) in smooth.iter().enumerate().take(bot_end + 1).skip(bot_start) {
        if v < best_bot_val {
            best_bot_val = v;
            if v <= valley_cutoff {
                new_ry1 = ry;
            }
        }
    }

    let new_h = new_ry1.saturating_sub(new_ry0) + 1;
    if new_h + 4 > crop_h || (new_h as f32) < median_h_px * 0.65 {
        return reg;
    }

    let pad_px = 2usize;
    let trim_y0 = (y0 + new_ry0).saturating_sub(pad_px).max(y0);
    let trim_y1 = (y0 + new_ry1 + 1 + pad_px).min(y1);
    if trim_y1 <= trim_y0 + 4 || trim_y1 - trim_y0 + 3 >= crop_h {
        return reg;
    }

    let h_inv = 1.0 / (img.height as f32);
    let ny0 = (trim_y0 as f32 * h_inv).clamp(0.0, 0.999);
    let ny1 = (trim_y1 as f32 * h_inv).clamp(ny0 + 1e-4, 1.0);
    let Ok(trimmed_bbox) = NormalizedBBox::new(reg.bbox.x0, ny0, reg.bbox.x1, ny1) else {
        return reg;
    };
    let dy_top = ny0 - reg.bbox.y0;
    let dy_bot = ny1 - reg.bbox.y1;
    let mut quad = reg.quad;
    quad[0].y = (quad[0].y + dy_top).clamp(0.0, 0.999);
    quad[1].y = (quad[1].y + dy_top).clamp(0.0, 0.999);
    quad[2].y = (quad[2].y + dy_bot).clamp(quad[1].y + 1e-4, 1.0);
    quad[3].y = (quad[3].y + dy_bot).clamp(quad[0].y + 1e-4, 1.0);

    DetectedTextRegion {
        bbox: trimmed_bbox,
        quad,
        score: reg.score,
        angle_deg: reg.angle_deg,
    }
}

/// Refines a single-line DBNet quadrilateral against actual ink stroke centroids on `img` so
/// gently tilted/curved lines (`0.3°..2.5°`) carry accurate `[TL, TR, BR, BL]` quads into CTC
/// perspective-strip cropping rather than axis-aligned rectangles (`21.1.2`).
fn refine_single_line_quad_from_image(
    img: &ImageBuffer,
    reg: DetectedTextRegion,
    pixel_luma: &impl Fn(usize, usize) -> u8,
) -> DetectedTextRegion {
    let img_w = img.width as usize;
    let img_h = img.height as usize;
    let x0 = ((reg.bbox.x0 * img.width as f32).floor() as usize).min(img_w.saturating_sub(1));
    let x1 = ((reg.bbox.x1 * img.width as f32).ceil() as usize).clamp(x0 + 1, img_w);
    let y0 = ((reg.bbox.y0 * img.height as f32).floor() as usize).min(img_h.saturating_sub(1));
    let y1 = ((reg.bbox.y1 * img.height as f32).ceil() as usize).clamp(y0 + 1, img_h);
    let crop_w = x1 - x0;
    let crop_h = y1 - y0;
    if crop_w < 64 || crop_h < 6 {
        return reg;
    }

    let mut min_l = 255u8;
    let mut max_l = 0u8;
    for y in y0..y1 {
        for x in (x0..x1).step_by(2) {
            let l = pixel_luma(x, y);
            min_l = min_l.min(l);
            max_l = max_l.max(l);
        }
    }
    if max_l.saturating_sub(min_l) < 35 {
        return reg;
    }
    let ink_thresh = (((u32::from(min_l) + u32::from(max_l)) / 2).clamp(95, 215)) as u8;

    let mut strip_pts: Vec<(f64, f64, f64)> = Vec::with_capacity(5);
    let mut strip_spans: Vec<f64> = Vec::with_capacity(5);
    for si in 0..5usize {
        let sx0 = x0 + (crop_w * si) / 5;
        let sx1 = x0 + (crop_w * (si + 1)) / 5;
        if sx1 <= sx0 + 4 {
            continue;
        }
        let mut sy_top = usize::MAX;
        let mut sy_bot = 0usize;
        let mut wy_sum = 0.0f64;
        let mut w_sum = 0.0f64;
        for y in y0..y1 {
            let mut dark = 0usize;
            for x in sx0..sx1 {
                if pixel_luma(x, y) < ink_thresh {
                    dark += 1;
                }
            }
            if dark > 0 {
                sy_top = sy_top.min(y);
                sy_bot = sy_bot.max(y + 1);
                let wf = dark as f64;
                wy_sum += wf * (y as f64 + 0.5);
                w_sum += wf;
            }
        }
        if w_sum >= 3.0 && sy_bot > sy_top {
            let cx = 0.5 * ((sx0 + sx1) as f64);
            strip_pts.push((cx, wy_sum / w_sum, w_sum));
            strip_spans.push((sy_bot - sy_top) as f64);
        }
    }

    if strip_pts.len() < 3 {
        return reg;
    }
    let (mut sw, mut sx, mut sy, mut sxx, mut sxy) = (0.0f64, 0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for &(x, y, wt) in &strip_pts {
        sw += wt;
        sx += wt * x;
        sy += wt * y;
        sxx += wt * x * x;
        sxy += wt * x * y;
    }
    let denom = sw * sxx - sx * sx;
    if sw <= 1.0 || denom.abs() <= 1e-6 {
        return reg;
    }
    let slope = (sw * sxy - sx * sy) / denom;
    let intercept = (sy - slope * sx) / sw;

    // Require non-trivial linear tilt (`>= 0.8px` drop across line width) with good linear consistency,
    // or clear tilt refinement compared to axis-aligned DBNet unclip box.
    let drop_px = slope * (crop_w as f64);
    if drop_px.abs() < 0.8 {
        return reg;
    }
    let y_bar = sy / sw;
    let mut ss_res = 0.0f64;
    let mut ss_tot = 0.0f64;
    for &(x, y, wt) in &strip_pts {
        let pred = intercept + slope * x;
        ss_res += wt * (y - pred).powi(2);
        ss_tot += wt * (y - y_bar).powi(2);
    }
    let r2 = if ss_tot > 1e-6 {
        1.0 - ss_res / ss_tot
    } else {
        0.0
    };
    if r2 < 0.45 {
        return reg;
    }

    strip_spans.sort_by(|a, b| a.total_cmp(b));
    let med_span = strip_spans[strip_spans.len() / 2];
    let half_h = (med_span * 0.5 + 1.8).clamp(crop_h as f64 * 0.48, crop_h as f64 * 0.62);
    let y_left = intercept + slope * (x0 as f64);
    let y_right = intercept + slope * (x1 as f64);
    let w_inv = 1.0 / f64::from(img.width.max(1));
    let h_inv = 1.0 / f64::from(img.height.max(1));

    let nx0 = ((x0 as f64) * w_inv).clamp(0.0, 0.999) as f32;
    let nx1 = ((x1 as f64) * w_inv).clamp(f64::from(nx0) + 1e-4, 1.0) as f32;
    let tl_y = (((y_left - half_h) * h_inv).clamp(0.0, 0.999)) as f32;
    let tr_y = (((y_right - half_h) * h_inv).clamp(0.0, 0.999)) as f32;
    let bl_y = (((y_left + half_h) * h_inv).clamp(f64::from(tl_y) + 1e-4, 1.0)) as f32;
    let br_y = (((y_right + half_h) * h_inv).clamp(f64::from(tr_y) + 1e-4, 1.0)) as f32;

    let refined_angle = (slope.atan().to_degrees() as f32).clamp(-15.0, 15.0);
    DetectedTextRegion {
        bbox: reg.bbox,
        quad: [
            Point2f { x: nx0, y: tl_y },
            Point2f { x: nx1, y: tr_y },
            Point2f { x: nx1, y: br_y },
            Point2f { x: nx0, y: bl_y },
        ],
        score: reg.score,
        angle_deg: refined_angle,
    }
}

/// Applies neighbor-safe adaptive padding (`8%..=12%`, bounded by surrounding line corridors)
/// around DBNet line boxes and quads prior to SVTR/CTC cropping so ascenders, descenders,
/// and outer characters (`"non-parametric"`, `"classifies a sample"`) are preserved without pulling
/// neighboring line ink into adjacent tight lines (`17.1.1`).
#[must_use]
pub fn pad_dbnet_regions_adaptive(
    regions: &[DetectedTextRegion],
    pad_x_ratio: f32,
    pad_y_ratio: f32,
) -> Vec<DetectedTextRegion> {
    if regions.is_empty() {
        return Vec::new();
    }
    let px_ratio = if pad_x_ratio.is_finite() {
        pad_x_ratio.clamp(0.0, 0.25)
    } else {
        0.10
    };
    let py_ratio = if pad_y_ratio.is_finite() {
        pad_y_ratio.clamp(0.0, 0.25)
    } else {
        0.10
    };
    if px_ratio <= 1e-5 && py_ratio <= 1e-5 {
        return regions.to_vec();
    }

    let mut out = Vec::with_capacity(regions.len());
    for (idx, cand) in regions.iter().enumerate() {
        let w = cand.bbox.width().max(1e-5);
        let h = cand.bbox.height().max(1e-5);

        let target_y = h * py_ratio;
        // Pad horizontally in proportion to line height (`px_ratio * 2` ~ 2-4px, capped by 12% of width)
        // so short words get full 8%-12% outer clearance without bridging wide horizontal word gaps.
        let target_x =
            (w * px_ratio).clamp(h * px_ratio * 0.5, (h * px_ratio * 2.0).max(h * px_ratio));

        let mut pad_top = target_y;
        let mut pad_bot = target_y;
        let mut pad_left = target_x;
        let mut pad_right = target_x;

        for (other_idx, other) in regions.iter().enumerate() {
            if other_idx == idx {
                continue;
            }
            let ow = other.bbox.width().max(1e-5);
            let oh = other.bbox.height().max(1e-5);

            let x_ov = (cand.bbox.x1.min(other.bbox.x1) - cand.bbox.x0.max(other.bbox.x0)).max(0.0);
            if x_ov / w.min(ow) >= 0.12 {
                let cand_cy = (cand.bbox.y0 + cand.bbox.y1) * 0.5;
                let other_cy = (other.bbox.y0 + other.bbox.y1) * 0.5;
                if other_cy < cand_cy && other.bbox.y0 < cand.bbox.y0 {
                    let gap_top = (cand.bbox.y0 - other.bbox.y1).max(0.0);
                    let safe_top = if gap_top < h * 0.25 {
                        0.0
                    } else {
                        gap_top * 0.28
                    };
                    pad_top = pad_top.min(safe_top);
                }
                if other_cy > cand_cy && other.bbox.y1 > cand.bbox.y1 {
                    let gap_bot = (other.bbox.y0 - cand.bbox.y1).max(0.0);
                    let safe_bot = if gap_bot < h * 0.25 {
                        0.0
                    } else {
                        gap_bot * 0.28
                    };
                    pad_bot = pad_bot.min(safe_bot);
                }
            }

            let y_ov = (cand.bbox.y1.min(other.bbox.y1) - cand.bbox.y0.max(other.bbox.y0)).max(0.0);
            if y_ov / h.min(oh) >= 0.30 {
                if other.bbox.x1 <= cand.bbox.x0 + w * 0.10 {
                    let gap_left = (cand.bbox.x0 - other.bbox.x1).max(0.0);
                    pad_left = pad_left.min(gap_left * 0.30);
                }
                if other.bbox.x0 >= cand.bbox.x1 - w * 0.10 {
                    let gap_right = (other.bbox.x0 - cand.bbox.x1).max(0.0);
                    pad_right = pad_right.min(gap_right * 0.30);
                }
            }
        }

        let nx0 = (cand.bbox.x0 - pad_left).clamp(0.0, 0.999);
        let ny0 = (cand.bbox.y0 - pad_top).clamp(0.0, 0.999);
        let nx1 = (cand.bbox.x1 + pad_right).clamp(nx0 + 1e-4, 1.0);
        let ny1 = (cand.bbox.y1 + pad_bot).clamp(ny0 + 1e-4, 1.0);
        let padded_bbox = NormalizedBBox::new(nx0, ny0, nx1, ny1).unwrap_or(cand.bbox);

        // Expand quad corners outward along local axis directions preserving skew angle.
        let mut padded_quad = cand.quad;
        let ux = (padded_quad[1].x - padded_quad[0].x) as f64;
        let uy = (padded_quad[1].y - padded_quad[0].y) as f64;
        let u_len = ux.hypot(uy);
        let vx = (padded_quad[3].x - padded_quad[0].x) as f64;
        let vy = (padded_quad[3].y - padded_quad[0].y) as f64;
        let v_len = vx.hypot(vy);
        if u_len > 1e-6 && v_len > 1e-6 {
            let (uxn, uyn) = (ux / u_len, uy / u_len);
            let (vxn, vyn) = (vx / v_len, vy / v_len);
            let deltas = [
                (-f64::from(pad_left), -f64::from(pad_top)),
                (f64::from(pad_right), -f64::from(pad_top)),
                (f64::from(pad_right), f64::from(pad_bot)),
                (-f64::from(pad_left), f64::from(pad_bot)),
            ];
            for (c, (du, dv)) in padded_quad.iter_mut().zip(deltas) {
                c.x = ((f64::from(c.x) + du * uxn + dv * vxn).clamp(0.0, 1.0)) as f32;
                c.y = ((f64::from(c.y) + du * uyn + dv * vyn).clamp(0.0, 1.0)) as f32;
            }
        } else {
            padded_quad = [
                Point2f { x: nx0, y: ny0 },
                Point2f { x: nx1, y: ny0 },
                Point2f { x: nx1, y: ny1 },
                Point2f { x: nx0, y: ny1 },
            ];
        }

        out.push(DetectedTextRegion {
            bbox: padded_bbox,
            quad: padded_quad,
            score: cand.score,
            angle_deg: cand.angle_deg,
        });
    }
    out
}

struct OrientedRect {
    cx: f64,
    cy: f64,
    width: f64,
    height: f64,
    u_axis: (f64, f64),
    v_axis: (f64, f64),
}

fn convex_hull(points: &[(f64, f64)]) -> Vec<(f64, f64)> {
    if points.len() <= 3 {
        return points.to_vec();
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    sorted.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9);
    if sorted.len() <= 2 {
        return sorted;
    }

    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| -> f64 {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };

    let mut lower = Vec::with_capacity(sorted.len());
    for &p in &sorted {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper = Vec::with_capacity(sorted.len());
    for &p in sorted.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

fn minimum_area_rect(
    hull: &[(f64, f64)],
    bx0: usize,
    by0: usize,
    bx1: usize,
    by1: usize,
) -> OrientedRect {
    let fallback = OrientedRect {
        cx: ((bx0 + bx1) as f64) * 0.5,
        cy: ((by0 + by1) as f64) * 0.5,
        width: (bx1 - bx0) as f64,
        height: (by1 - by0) as f64,
        u_axis: (1.0, 0.0),
        v_axis: (0.0, 1.0),
    };

    if hull.len() < 3 {
        return fallback;
    }

    let mut best_area = f64::INFINITY;
    let mut best = fallback;

    for i in 0..hull.len() {
        let p0 = hull[i];
        let p1 = hull[(i + 1) % hull.len()];
        let dx = p1.0 - p0.0;
        let dy = p1.1 - p0.1;
        let len = dx.hypot(dy);
        if len <= 1e-9 {
            continue;
        }
        let ux = dx / len;
        let uy = dy / len;
        let vx = -uy;
        let vy = ux;

        let mut min_u = f64::INFINITY;
        let mut max_u = f64::NEG_INFINITY;
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;

        for &(px, py) in hull {
            let pu = px * ux + py * uy;
            let pv = px * vx + py * vy;
            min_u = min_u.min(pu);
            max_u = max_u.max(pu);
            min_v = min_v.min(pv);
            max_v = max_v.max(pv);
        }

        let w = (max_u - min_u).max(1.0);
        let h = (max_v - min_v).max(1.0);
        let area = w * h;
        if area < best_area {
            best_area = area;
            let cu = 0.5 * (min_u + max_u);
            let cv = 0.5 * (min_v + max_v);
            let cx = cu * ux + cv * vx;
            let cy = cu * uy + cv * vy;

            // Canonicalize basis so u_axis represents the horizontal-aligned width edge.
            let (final_w, final_h, mut fu, mut fv) = if w >= h {
                (w, h, (ux, uy), (vx, vy))
            } else {
                (h, w, (vx, vy), (-ux, -uy))
            };
            if fu.0 < 0.0 {
                fu = (-fu.0, -fu.1);
                fv = (-fv.0, -fv.1);
            }
            if fu.0 * fv.1 - fu.1 * fv.0 < 0.0 {
                fv = (-fv.0, -fv.1);
            }

            best = OrientedRect {
                cx,
                cy,
                width: final_w,
                height: final_h,
                u_axis: fu,
                v_axis: fv,
            };
        }
    }

    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_region(
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        score: f32,
    ) -> DocIntelResult<DetectedTextRegion> {
        let bbox = NormalizedBBox::new(x0, y0, x1, y1)?;
        Ok(DetectedTextRegion {
            bbox,
            quad: [
                Point2f { x: x0, y: y0 },
                Point2f { x: x1, y: y0 },
                Point2f { x: x1, y: y1 },
                Point2f { x: x0, y: y1 },
            ],
            score,
            angle_deg: 0.0,
        })
    }

    #[test]
    fn dbnet_iou_nms_suppresses_duplicates_while_preserving_staggered_line_halves(
    ) -> DocIntelResult<()> {
        let left_half = mk_region(0.08, 0.20, 0.60, 0.24, 0.92)?;
        let dup_left = mk_region(0.09, 0.201, 0.58, 0.239, 0.85)?; // IoU > 0.88 -> suppressed
        let nested_core = mk_region(0.18, 0.205, 0.36, 0.235, 0.80)?; // 100% inside left_half -> suppressed
        let right_half = mk_region(0.45, 0.20, 0.92, 0.24, 0.90)?; // Staggered extension (IoU ~ 0.18) -> preserved!

        let out = apply_dbnet_iou_nms(vec![dup_left, left_half, nested_core, right_half], 0.45);
        assert_eq!(
            out.len(),
            2,
            "expected left_half + right_half kept, got {out:?}"
        );
        assert!(out.iter().any(|r| (r.bbox.x0 - 0.08).abs() < 1e-4));
        assert!(out.iter().any(|r| (r.bbox.x1 - 0.92).abs() < 1e-4));
        Ok(())
    }

    #[test]
    fn stage_17_1_1_adaptive_line_padding_expands_8_to_12pct_while_shielding_tight_neighbors(
    ) -> DocIntelResult<()> {
        // Isolated short line ("non-parametric") expands cleanly ~10% vertically and horizontally.
        let isolated = mk_region(0.20, 0.20, 0.40, 0.24, 0.95)?;
        let padded_iso = pad_dbnet_regions_adaptive(&[isolated], 0.10, 0.10);
        let p0 = &padded_iso[0].bbox;
        assert!(
            p0.y0 < 0.20 && p0.y1 > 0.24 && (p0.height() / 0.04 - 1.20).abs() < 0.02,
            "expected ~10% top/bottom pad (1.20x total h), got height={}",
            p0.height()
        );
        assert!(
            p0.x0 < 0.20 && p0.x1 > 0.40 && p0.width() >= 0.215 && p0.width() <= 0.245,
            "expected ~8%-12% adaptive horizontal expansion on short line, got width={}",
            p0.width()
        );

        // Two tightly stacked lines with a small gap (`0.006` < `0.25 * h`): padding must NOT invade neighbor!
        let top_line = mk_region(0.10, 0.50, 0.80, 0.530, 0.95)?;
        let bot_line = mk_region(0.10, 0.536, 0.80, 0.566, 0.95)?;
        let padded_pair = pad_dbnet_regions_adaptive(&[top_line, bot_line], 0.10, 0.10);
        assert!(
            padded_pair[0].bbox.y1 <= bot_line.bbox.y0,
            "top line padding must stay clear of tight bottom line: {:?}",
            padded_pair
        );
        assert!(
            padded_pair[1].bbox.y0 >= top_line.bbox.y1,
            "bottom line padding must stay clear of tight top line: {:?}",
            padded_pair
        );
        assert!(
            padded_pair[0].bbox.y1 <= padded_pair[1].bbox.y0,
            "padded crops must never overlap vertically across tight lines!"
        );
        Ok(())
    }

    #[test]
    fn split_multiline_dbnet_regions_splits_merged_bullets_and_preserves_solid_heading(
    ) -> DocIntelResult<()> {
        // 400x300 clean white page with:
        // - 1 solid tall heading band at y=[20..44] (continuous ink, NO valley -> must NOT split)
        // - 3 single-line body rows at y=[70..80], [92..102], [114..124]
        // - 2 tightly stacked bullet lines at y=[150..160] and [166..176] that DBNet merged into 1 box
        let w = 400u32;
        let h = 300u32;
        let mut data = vec![255u8; (w * h) as usize];
        let mut fill_rect = |x0: u32, y0: u32, x1: u32, y1: u32| {
            for y in y0..y1 {
                for x in x0..x1 {
                    data[(y * w + x) as usize] = 20;
                }
            }
        };
        // Solid heading (24px tall, solid ink)
        fill_rect(40, 20, 220, 44);
        // Normal single lines (10px tall each)
        fill_rect(40, 70, 340, 80);
        fill_rect(40, 92, 340, 102);
        fill_rect(40, 114, 340, 124);
        // Two tight bullet lines (10px tall each, 6px white gap)
        fill_rect(40, 150, 340, 160);
        fill_rect(40, 166, 200, 176);

        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)?;

        let regions = vec![
            mk_region(
                40.0 / 400.0,
                19.0 / 300.0,
                220.0 / 400.0,
                45.0 / 300.0,
                0.96,
            )?,
            mk_region(
                40.0 / 400.0,
                69.0 / 300.0,
                340.0 / 400.0,
                81.0 / 300.0,
                0.95,
            )?,
            mk_region(
                40.0 / 400.0,
                91.0 / 300.0,
                340.0 / 400.0,
                103.0 / 300.0,
                0.95,
            )?,
            mk_region(
                40.0 / 400.0,
                113.0 / 300.0,
                340.0 / 400.0,
                125.0 / 300.0,
                0.95,
            )?,
            // Merged 2-line bullet box covering y=[148..178]
            mk_region(
                38.0 / 400.0,
                148.0 / 300.0,
                342.0 / 400.0,
                178.0 / 300.0,
                0.92,
            )?,
            // Overlapping duplicate sibling on the bottom bullet line (like #12 overlapping #11)
            mk_region(
                40.0 / 400.0,
                165.0 / 300.0,
                200.0 / 400.0,
                177.0 / 300.0,
                0.90,
            )?,
        ];

        let out = split_multiline_dbnet_regions(&img, regions, 0.45);
        assert_eq!(
            out.len(),
            6,
            "expected 1 heading + 3 body + 2 split bullet lines (duplicate deduplicated), got {out:?}"
        );
        // Heading stayed intact (~26px tall -> ~0.0867)
        assert!(out[0].bbox.height() > 0.075);
        // Split bullet lines are single-line height (~10-14px -> < 0.055) and non-overlapping
        assert!(out[4].bbox.height() < 0.055);
        assert!(out[5].bbox.height() < 0.055);
        assert!(out[4].bbox.y1 <= out[5].bbox.y0 + 0.004);
        // Bottom short line tightened horizontally (~200/400 = 0.50)
        assert!(out[5].bbox.x1 < 0.60);
        Ok(())
    }

    #[test]
    fn split_multiline_dbnet_regions_handles_180deg_angle_and_tilted_curved_lines(
    ) -> DocIntelResult<()> {
        // Reproduce a 2-line merged box with rotating-calipers `angle_deg = 180.0` AND
        // a 1.5° tilt across full width (so full-width row projection has NO white valley,
        // only local 1/3 horizontal strips have clean valleys).
        let w = 400u32;
        let h = 300u32;
        let mut data = vec![255u8; (w * h) as usize];
        // 3 normal reference single lines
        for &(ry0, ry1) in &[(40u32, 50u32), (62, 72), (84, 94)] {
            for y in ry0..ry1 {
                for x in 40..360 {
                    data[(y * w + x) as usize] = 20;
                }
            }
        }
        // 2 tightly stacked tilted lines: y drops by 8px across 320px width (gap = 5px,
        // so full-width projection overlaps completely, while each 1/3 strip has a 2-3px gap!)
        for x in 40..360u32 {
            let shift = ((x - 40) * 8) / 320;
            for dy in 0..9u32 {
                let y1 = 150 + shift + dy;
                let y2 = 164 + shift + dy;
                data[(y1 * w + x) as usize] = 20;
                data[(y2 * w + x) as usize] = 20;
            }
        }

        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)?;
        let mut merged = mk_region(
            38.0 / 400.0,
            148.0 / 300.0,
            362.0 / 400.0,
            183.0 / 300.0,
            0.91,
        )?;
        merged.angle_deg = 180.0; // rotating-calipers ±180° wrap!

        let regions = vec![
            mk_region(
                40.0 / 400.0,
                39.0 / 300.0,
                360.0 / 400.0,
                51.0 / 300.0,
                0.95,
            )?,
            mk_region(
                40.0 / 400.0,
                61.0 / 300.0,
                360.0 / 400.0,
                73.0 / 300.0,
                0.95,
            )?,
            mk_region(
                40.0 / 400.0,
                83.0 / 300.0,
                360.0 / 400.0,
                95.0 / 300.0,
                0.95,
            )?,
            merged,
        ];

        let out = split_multiline_dbnet_regions(&img, regions, 0.45);
        assert_eq!(
            out.len(),
            5,
            "180°-wrapped & tilted 2-line box must split into 2 single lines, got {out:?}"
        );
        assert!(out[3].bbox.height() < 0.065);
        assert!(out[4].bbox.height() < 0.065);
        Ok(())
    }

    #[test]
    fn split_multiline_dbnet_regions_splits_giant_60pct_page_blob_with_90deg_axis(
    ) -> DocIntelResult<()> {
        // Reproduce Page 7's failure mode: 1 giant DBNet box spanning 58% of page height
        // with a 90° rotating-calipers major axis covering 6 stacked prose lines.
        let w = 400u32;
        let h = 500u32;
        let mut data = vec![255u8; (w * h) as usize];
        for i in 0..6u32 {
            let ry0 = 150 + i * 26;
            for y in ry0..(ry0 + 10) {
                for x in 36..364 {
                    data[(y * w + x) as usize] = 25;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)?;
        let mut giant = mk_region(0.05, 0.28, 0.95, 0.86, 0.88)?;
        giant.angle_deg = 90.0; // vertical major axis!

        let out = split_multiline_dbnet_regions(&img, vec![giant], 0.45);
        assert_eq!(
            out.len(),
            6,
            "giant 58%-page 90°-axis blob must split cleanly into all 6 single lines, got {out:?}"
        );
        for reg in &out {
            assert!(
                reg.bbox.height() < 0.05,
                "split line height must be single-line, got {:?}",
                reg.bbox
            );
        }
        Ok(())
    }

    #[test]
    fn stage_21_1_2_single_line_quad_refinement_tracks_tilted_line_below_1_2deg(
    ) -> DocIntelResult<()> {
        // Build a wide line with a subtle `0.9°` downward tilt (~7.8px drop across 500px) that
        // previously stayed inside an axis-aligned rectangle (`<= 1.2°` threshold in ctc.rs).
        let w = 560u32;
        let h = 140u32;
        let mut data = vec![248u8; (w * h) as usize];
        for x in 30..530_u32 {
            let cy = 54.0 + (f64::from(x) - 30.0) * (0.9_f64.to_radians().tan());
            let y0 = (cy - 5.0).round() as u32;
            let y1 = (cy + 5.0).round() as u32;
            for y in y0..=y1.min(h - 1) {
                if (x % 7) < 5 {
                    data[(y * w + x) as usize] = 22;
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)?;
        let raw_flat = mk_region(
            30.0 / w as f32,
            44.0 / h as f32,
            530.0 / w as f32,
            72.0 / h as f32,
            0.94,
        )?;
        let out = split_multiline_dbnet_regions(&img, vec![raw_flat], 0.45);
        assert_eq!(out.len(), 1);
        assert!(
            out[0].angle_deg > 0.5 && out[0].angle_deg < 1.5,
            "expected refined quad angle near +0.9°, got {:.3}°",
            out[0].angle_deg
        );
        assert!(
            out[0].quad[1].y > out[0].quad[0].y + (4.0 / h as f32),
            "right quad corner must follow tilted baseline: {:?}",
            out[0].quad
        );
        Ok(())
    }

    #[test]
    fn stage_23_1_1_trims_neighbor_bleed_in_bloated_single_line_and_blocks_overlap_padding(
    ) -> DocIntelResult<()> {
        let w = 640u32;
        let h = 320u32;
        let mut data = vec![252u8; (w * h) as usize];
        // Normal lines at y=[40..54], [64..78], [88..102]; Line 2 detection bloats to [50..92] (overlap >20%).
        for &(ly0, ly1) in &[(40u32, 54u32), (64, 78), (88, 102)] {
            for y in ly0..ly1 {
                for x in 60..580 {
                    if (x % 6) < 4 {
                        data[(y * w + x) as usize] = 24;
                    }
                }
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Gray8, data, None)?;
        let r1 = mk_region(
            60.0 / w as f32,
            40.0 / h as f32,
            580.0 / w as f32,
            54.0 / h as f32,
            0.95,
        )?;
        let r2_bloated = mk_region(
            60.0 / w as f32,
            51.0 / h as f32,
            580.0 / w as f32,
            91.0 / h as f32,
            0.92,
        )?;
        let r3 = mk_region(
            60.0 / w as f32,
            88.0 / h as f32,
            580.0 / w as f32,
            102.0 / h as f32,
            0.95,
        )?;

        let split = split_multiline_dbnet_regions(&img, vec![r1, r2_bloated, r3], 0.45);
        assert_eq!(split.len(), 3);
        let Some(mid) = split.iter().min_by(|a, b| {
            ((a.bbox.y0 + a.bbox.y1) * 0.5 - 71.0 / h as f32)
                .abs()
                .total_cmp(&((b.bbox.y0 + b.bbox.y1) * 0.5 - 71.0 / h as f32).abs())
        }) else {
            return Err(docintel_types::DocIntelError::invalid_input(
                "MISSING_LINE",
                "middle line missing after split",
            ));
        };
        assert!(
            mid.bbox.height() * (h as f32) <= 22.0,
            "bloated single line must trim neighbor bleed down near 14-18px, got {:.1}px",
            mid.bbox.height() * (h as f32)
        );

        let padded = pad_dbnet_regions_adaptive(&[r1, r2_bloated, r3], 0.10, 0.10);
        assert!(
            (padded[1].bbox.y0 - r2_bloated.bbox.y0).abs() < 1e-4
                && (padded[1].bbox.y1 - r2_bloated.bbox.y1).abs() < 1e-4,
            "overlapping neighbor must zero out vertical padding into neighbor lines"
        );

        // Regression lock (`23.2.1`): adversarial score/area triad (`0.90/small`, `0.87/med`,
        // `0.84/large`) must satisfy strict total order in `apply_dbnet_iou_nms` without panicking.
        let tri = vec![
            mk_region(0.10, 0.10, 0.20, 0.12, 0.90)?,
            mk_region(0.30, 0.30, 0.50, 0.34, 0.87)?,
            mk_region(0.10, 0.60, 0.80, 0.70, 0.84)?,
            mk_region(0.12, 0.80, 0.22, 0.82, 0.91)?,
            mk_region(0.40, 0.85, 0.65, 0.89, 0.88)?,
        ];
        assert_eq!(apply_dbnet_iou_nms(tri, 0.45).len(), 5);
        Ok(())
    }
}

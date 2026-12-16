//! PaddleOCR DBNet probability-map binarization, 8-connected component labeling,
//! rotating-calipers minimum-area bounding rectangles, and DBNet unclip expansion (`REQ-OCR-003`).

use docintel_ai::TensorValue;
use docintel_image::Point2f;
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
            let expand = if config.unclip_ratio <= 1.001 || perimeter <= 1e-6 {
                0.0
            } else {
                (area * f64::from(config.unclip_ratio)) / perimeter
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

    // Sort top-to-bottom in reading bands, left-to-right within the same line band.
    regions.sort_by(|a, b| {
        let ay = (a.bbox.y0 + a.bbox.y1) * 0.5;
        let by = (b.bbox.y0 + b.bbox.y1) * 0.5;
        let row_a = (ay / 0.02).round() as i32;
        let row_b = (by / 0.02).round() as i32;
        row_a
            .cmp(&row_b)
            .then_with(|| a.bbox.x0.total_cmp(&b.bbox.x0))
    });

    if regions.len() > config.max_candidates {
        regions.truncate(config.max_candidates);
    }
    Ok(regions)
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
    let mut order: Vec<usize> = (0..regions.len()).collect();
    order.sort_by(|&ia, &ib| {
        let sa = regions[ia].score;
        let sb = regions[ib].score;
        let score_cmp = if (sa - sb).abs() > 0.04 {
            sb.total_cmp(&sa)
        } else {
            area_of(&regions[ib].bbox).total_cmp(&area_of(&regions[ia].bbox))
        };
        score_cmp
            .then_with(|| sb.total_cmp(&sa))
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
}

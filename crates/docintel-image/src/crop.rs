//! Automatic document page boundary detection (`PageQuad`) and rectangular cropping
//! with manual quad override (`REQ-IMG-002`).

use std::collections::VecDeque;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, NormalizedBBox};

use crate::types::ImageBuffer;

/// Normalized 2D point (`0.0..=1.0` top-left origin) on a document image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point2f {
    /// Horizontal normalized coordinate (`0.0` = left, `1.0` = right).
    pub x: f32,
    /// Vertical normalized coordinate (`0.0` = top, `1.0` = bottom).
    pub y: f32,
}

impl Point2f {
    /// Validates and constructs a normalized point within `0.0..=1.0`.
    pub fn new(x: f32, y: f32) -> DocIntelResult<Self> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(DocIntelError::invalid_input(
                "POINT_OUT_OF_RANGE",
                "page quad point coordinates must be finite and within 0.0..=1.0",
            ));
        }
        Ok(Self { x, y })
    }
}

/// Ordered clockwise page boundary quadrilateral in normalized top-left `0.0..=1.0` coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageQuad {
    /// Upper-left page corner.
    pub top_left: Point2f,
    /// Upper-right page corner.
    pub top_right: Point2f,
    /// Lower-right page corner.
    pub bottom_right: Point2f,
    /// Lower-left page corner.
    pub bottom_left: Point2f,
}

impl PageQuad {
    /// Full-frame unit quadrilateral `[0,0]..[1,1]`.
    pub const fn full_frame() -> Self {
        Self {
            top_left: Point2f { x: 0.0, y: 0.0 },
            top_right: Point2f { x: 1.0, y: 0.0 },
            bottom_right: Point2f { x: 1.0, y: 1.0 },
            bottom_left: Point2f { x: 0.0, y: 1.0 },
        }
    }

    /// Orders an arbitrary set of 4 corners clockwise starting from the top-left corner and
    /// validates non-degenerate positive area (`> 1e-4`).
    pub fn from_points(pts: [Point2f; 4]) -> DocIntelResult<Self> {
        let mut validated = [Point2f { x: 0.0, y: 0.0 }; 4];
        for (idx, p) in pts.iter().enumerate() {
            validated[idx] = Point2f::new(p.x, p.y)?;
        }

        let cx = validated.iter().map(|p| p.x).sum::<f32>() * 0.25;
        let cy = validated.iter().map(|p| p.y).sum::<f32>() * 0.25;

        // Sort clockwise around centroid in screen coordinates (x right, y down => atan2 ascending).
        validated.sort_by(|a, b| {
            let ang_a = (a.y - cy).atan2(a.x - cx);
            let ang_b = (b.y - cy).atan2(b.x - cx);
            ang_a.total_cmp(&ang_b)
        });

        // Rotate slice so the vertex closest to (0, 0) becomes top_left.
        let mut tl_idx = 0usize;
        let mut best_dist = f32::INFINITY;
        for (idx, p) in validated.iter().enumerate() {
            let d = p.x * p.x + p.y * p.y;
            if d < best_dist {
                best_dist = d;
                tl_idx = idx;
            }
        }
        validated.rotate_left(tl_idx);

        let quad = Self {
            top_left: validated[0],
            top_right: validated[1],
            bottom_right: validated[2],
            bottom_left: validated[3],
        };
        if quad.area() < 1e-4 {
            return Err(DocIntelError::invalid_input(
                "DEGENERATE_PAGE_QUAD",
                "page quadrilateral area must be non-degenerate",
            ));
        }
        Ok(quad)
    }

    /// Returns vertices in clockwise order: `[top_left, top_right, bottom_right, bottom_left]`.
    pub const fn as_array(&self) -> [Point2f; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    /// Computes normalized polygon area (`0.0..=1.0`) via the shoelace formula.
    pub fn area(&self) -> f32 {
        polygon_area(&self.as_array())
    }

    /// Computes the tight axis-aligned normalized bounding box enclosing all 4 corners.
    pub fn bounding_box(&self) -> DocIntelResult<NormalizedBBox> {
        let pts = self.as_array();
        let x0 = pts.iter().map(|p| p.x).fold(1.0_f32, f32::min);
        let y0 = pts.iter().map(|p| p.y).fold(1.0_f32, f32::min);
        let x1 = pts.iter().map(|p| p.x).fold(0.0_f32, f32::max);
        let y1 = pts.iter().map(|p| p.y).fold(0.0_f32, f32::max);
        NormalizedBBox::new(x0, y0, x1, y1)
    }

    /// Computes exact convex quadrilateral Intersection-over-Union (`0.0..=1.0`).
    pub fn iou(&self, other: &Self) -> f32 {
        let subj = self.as_array();
        let clip = other.as_array();
        let inter_poly = clip_convex_polygon(&subj, &clip);
        let inter_area = polygon_area(&inter_poly);
        let union_area = self.area() + other.area() - inter_area;
        if union_area <= f32::EPSILON {
            0.0
        } else {
            (inter_area / union_area).clamp(0.0, 1.0)
        }
    }
}

/// Configuration for automatic page boundary detection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageDetectConfig {
    /// Maximum edge size of internal analysis mask (`128..=1024`, default `384`).
    pub analysis_max_edge_px: u32,
    /// Minimum fraction of frame area required to accept a page candidate (default `0.12`).
    pub min_page_area_ratio: f32,
}

impl Default for PageDetectConfig {
    fn default() -> Self {
        Self {
            analysis_max_edge_px: 384,
            min_page_area_ratio: 0.12,
        }
    }
}

/// Output of automatic page-boundary analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct PageDetectionResult {
    /// Detected ordered clockwise page corners (or full frame fallback).
    pub quad: PageQuad,
    /// Tight axis-aligned normalized crop rectangle.
    pub bounds: NormalizedBBox,
    /// Detection confidence (`0.0..=1.0`) combining boundary crispness and foreground solidity.
    pub confidence: f32,
    /// `true` when no distinct outer background border existed and full frame was retained.
    pub is_full_frame_fallback: bool,
}

/// Detects the primary document page quadrilateral in an image purely in Rust.
pub fn detect_page_boundary(
    image: &ImageBuffer,
    config: &PageDetectConfig,
    cancel: &CancelToken,
) -> DocIntelResult<PageDetectionResult> {
    cancel.check("page_detect_start")?;
    if image.width < 8 || image.height < 8 {
        return Err(DocIntelError::invalid_input(
            "IMAGE_TOO_SMALL",
            "page detection requires images at least 8x8 pixels",
        ));
    }
    let max_edge = config.analysis_max_edge_px.clamp(64, 1024);

    let gray_full = image.to_gray8();
    let (w, h, gray_small) = downsample_luma_area(&gray_full, image.width, image.height, max_edge);
    cancel.check("page_detect_blur")?;

    let smoothed = box_blur_3x3(&gray_small, w, h);
    let border_stats = sample_border_luma(&smoothed, w, h);

    // Compute Otsu threshold to separate foreground document paper from surrounding surface.
    let otsu_thresh = otsu_threshold(&smoothed);
    let center_mean = sample_center_luma(&smoothed, w, h);

    // Check if the entire frame is already a clean tightly cropped white/uniform page OR only
    // 1-2 outer edges have directional shadow shading (not a surrounding table/desk border on >= 3 edges).
    let contrasting_edges = count_contrasting_border_edges(&smoothed, w, h, center_mean);
    let edge_center_contrast = (center_mean - border_stats.median).abs();
    let full_frame_paper = (border_stats.median >= 170.0
        && edge_center_contrast < 55.0
        && border_stats.iqr < 42.0)
        || contrasting_edges < 3
        || (center_mean >= 140.0 && border_stats.median >= 130.0 && edge_center_contrast < 65.0)
        || (border_stats.median >= 210.0 && center_mean >= 105.0);

    if full_frame_paper {
        let quad = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad,
            bounds: quad.bounding_box()?,
            confidence: 0.90,
            is_full_frame_fallback: true,
        });
    }

    // Determine whether paper is brighter than border background (standard desk/table scan)
    // or darker than a bright lightbox border.
    let paper_brighter = center_mean >= border_stats.median;
    let threshold = if paper_brighter && border_stats.median < 130.0 && center_mean >= 130.0 {
        let low_step =
            (border_stats.median + 0.35 * (center_mean - border_stats.median)).clamp(45.0, 145.0);
        low_step.min(f32::from(otsu_thresh)).round() as u8
    } else {
        let adaptive_mid = ((border_stats.median + center_mean) * 0.5).clamp(20.0, 235.0);
        ((f32::from(otsu_thresh) + adaptive_mid) * 0.5).round() as u8
    };

    let mut mask = vec![0_u8; w * h];
    for (idx, &pix) in smoothed.iter().enumerate() {
        mask[idx] = if paper_brighter {
            u8::from(pix >= threshold)
        } else {
            u8::from(pix <= threshold)
        };
    }

    // Morphological close + exterior hole fill ensures printed text lines inside the paper
    // never create artificial interior voids when computing solidity or page perimeter.
    let closed = fill_interior_holes(&morph_close_3x3(&mask, w, h), w, h);
    cancel.check("page_detect_components")?;

    let min_blob_px = ((w * h) as f32 * config.min_page_area_ratio).max(16.0) as usize;
    let Some((blob_area_px, component_pts)) = find_best_page_component(&closed, w, h, min_blob_px)
    else {
        let quad = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad,
            bounds: quad.bounding_box()?,
            confidence: 0.35,
            is_full_frame_fallback: true,
        });
    };

    cancel.check("page_detect_hull")?;
    let hull = convex_hull_monotone_chain(&component_pts);
    if hull.len() < 4 {
        let quad = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad,
            bounds: quad.bounding_box()?,
            confidence: 0.40,
            is_full_frame_fallback: true,
        });
    }

    let corners = reduce_convex_hull_to_quad(&hull);
    let mut norm_corners = [Point2f { x: 0.0, y: 0.0 }; 4];
    let wf = w as f32;
    let hf = h as f32;
    for (idx, &(cx, cy)) in corners.iter().enumerate() {
        norm_corners[idx] = Point2f::new((cx / wf).clamp(0.0, 1.0), (cy / hf).clamp(0.0, 1.0))?;
    }

    let Ok(quad) = PageQuad::from_points(norm_corners) else {
        let fallback = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad: fallback,
            bounds: fallback.bounding_box()?,
            confidence: 0.35,
            is_full_frame_fallback: true,
        });
    };

    let area_ratio = quad.area();
    if area_ratio < config.min_page_area_ratio {
        let fallback = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad: fallback,
            bounds: fallback.bounding_box()?,
            confidence: 0.35,
            is_full_frame_fallback: true,
        });
    }

    let bounds = quad.bounding_box()?;
    // Guard against uneven lighting/shadow gradients or inverted light-border classification
    // causing `detect_page_boundary` to crop away readable light paper (`>= 120` median luma).
    let wf_f = w as f32;
    let hf_f = h as f32;
    let strip_median = |x0: usize, y0: usize, x1: usize, y1: usize| -> f32 {
        let mut vals = Vec::new();
        for yy in y0.min(h)..y1.min(h) {
            for xx in x0.min(w)..x1.min(w) {
                vals.push(smoothed[yy * w + xx]);
            }
        }
        if vals.is_empty() {
            return 0.0;
        }
        vals.sort_unstable();
        f32::from(vals[vals.len() / 2])
    };
    let trims_light_paper = (bounds.x0 >= 0.08
        && strip_median(0, 0, (bounds.x0 * wf_f) as usize, h) >= 120.0)
        || (bounds.x1 <= 0.92 && strip_median((bounds.x1 * wf_f) as usize, 0, w, h) >= 120.0)
        || (bounds.y0 >= 0.08 && strip_median(0, 0, w, (bounds.y0 * hf_f) as usize) >= 120.0)
        || (bounds.y1 <= 0.92 && strip_median(0, (bounds.y1 * hf_f) as usize, w, h) >= 120.0);
    // Zero-clip guard (`10.2.1`): never accept a crop that slices across printed text, captions,
    // headers/footers, page numbers, or thin line-art diagrams in any trimmed border band.
    let trims_foreground_ink = (bounds.x0 >= 0.015
        && strip_contains_foreground_ink(&gray_small, w, h, 0, 0, (bounds.x0 * wf_f) as usize, h))
        || (bounds.x1 <= 0.985
            && strip_contains_foreground_ink(
                &gray_small,
                w,
                h,
                (bounds.x1 * wf_f) as usize,
                0,
                w,
                h,
            ))
        || (bounds.y0 >= 0.015
            && strip_contains_foreground_ink(
                &gray_small,
                w,
                h,
                0,
                0,
                w,
                (bounds.y0 * hf_f) as usize,
            ))
        || (bounds.y1 <= 0.985
            && strip_contains_foreground_ink(
                &gray_small,
                w,
                h,
                0,
                (bounds.y1 * hf_f) as usize,
                w,
                h,
            ));
    if trims_light_paper || trims_foreground_ink {
        let fallback = PageQuad::full_frame();
        return Ok(PageDetectionResult {
            quad: fallback,
            bounds: fallback.bounding_box()?,
            confidence: 0.40,
            is_full_frame_fallback: true,
        });
    }

    let blob_px = blob_area_px as f32;
    let expected_px = area_ratio * (w * h) as f32;
    let solidity = (blob_px / expected_px.max(1.0)).clamp(0.0, 1.0);
    let contrast = ((center_mean - border_stats.median).abs() / 128.0).clamp(0.0, 1.0);
    let confidence = (0.55 * solidity + 0.45 * contrast).clamp(0.45, 0.99);

    Ok(PageDetectionResult {
        quad,
        bounds,
        confidence,
        is_full_frame_fallback: false,
    })
}

/// Detects contiguous dark outer scanner margins or asymmetric book-gutter shadow strips hugging
/// any edge of a light paper document (`2.1.2`), returning `Ok(None)` cleanly on borderless pages.
///
/// Uses the per-column/row median luminance over the middle `[10%..90%]` span so dark glyph
/// strokes printed near white margins never trigger false cropping.
pub fn detect_dark_margin_bounds(
    image: &ImageBuffer,
    config: &PageDetectConfig,
    cancel: &CancelToken,
) -> DocIntelResult<Option<NormalizedBBox>> {
    cancel.check("dark_margin_detect_start")?;
    if image.width < 16 || image.height < 16 {
        return Ok(None);
    }

    let max_edge = config.analysis_max_edge_px.clamp(64, 1024);
    let gray_full = image.to_gray8();
    let (w, h, gray_small) = downsample_luma_area(&gray_full, image.width, image.height, max_edge);
    if w < 16 || h < 16 {
        return Ok(None);
    }
    let smoothed = box_blur_3x3(&gray_small, w, h);
    let center_mean = sample_center_luma(&smoothed, w, h);
    if center_mean < 120.0 {
        return Ok(None);
    }

    // Dark border/gutter must be genuinely dark charcoal/black border (`<= 65` luma), never
    // cropping away readable paper falling under a deep cast shadow (~70-150 luma).
    let dark_thresh = (center_mean - 95.0).clamp(25.0, 65.0) as u8;
    let y_lo = (h / 10).max(1);
    let y_hi = ((h * 9) / 10).min(h).max(y_lo + 1);
    let x_lo = (w / 10).max(1);
    let x_hi = ((w * 9) / 10).min(w).max(x_lo + 1);

    let max_lr = (w * 28) / 100;
    let max_tb = (h * 25) / 100;

    let paper_floor = (center_mean - 38.0).clamp(95.0, 210.0) as u8;
    let is_uniform_dark_col = |x: usize, s: &mut Vec<u8>| -> bool {
        let (med, q75, transitions, bright_count) =
            col_margin_stats(&gray_small, w, x, y_lo, y_hi, paper_floor, s);
        let span = y_hi.saturating_sub(y_lo).max(1);
        med <= dark_thresh
            && q75 <= dark_thresh.saturating_add(36)
            && !(transitions >= 3 && bright_count * 10 >= span)
    };
    let is_uniform_dark_row = |y: usize, s: &mut Vec<u8>| -> bool {
        let (med, q75, transitions, bright_count) =
            row_margin_stats(&gray_small, w, y, x_lo, x_hi, paper_floor, s);
        let span = x_hi.saturating_sub(x_lo).max(1);
        med <= dark_thresh
            && q75 <= dark_thresh.saturating_add(36)
            && !(transitions >= 3 && bright_count * 10 >= span)
    };

    let mut scratch = Vec::with_capacity(w.max(h));
    let mut left = 0usize;
    while left < max_lr && is_uniform_dark_col(left, &mut scratch) {
        left += 1;
    }

    let mut right = 0usize;
    while right < max_lr
        && (w - 1 - right) > left
        && is_uniform_dark_col(w - 1 - right, &mut scratch)
    {
        right += 1;
    }

    cancel.check("dark_margin_detect_tb")?;
    let mut top = 0usize;
    while top < max_tb && is_uniform_dark_row(top, &mut scratch) {
        top += 1;
    }

    let mut bottom = 0usize;
    while bottom < max_tb
        && (h - 1 - bottom) > top
        && is_uniform_dark_row(h - 1 - bottom, &mut scratch)
    {
        bottom += 1;
    }

    let wf = w as f32;
    let hf = h as f32;
    let mut x0 = if left >= 3 && (left as f32 / wf) >= 0.015 {
        (left as f32 / wf).clamp(0.0, 0.35)
    } else {
        0.0
    };
    let mut x1 = if right >= 3 && (right as f32 / wf) >= 0.015 {
        1.0 - (right as f32 / wf).clamp(0.0, 0.35)
    } else {
        1.0
    };
    let mut y0 = if top >= 3 && (top as f32 / hf) >= 0.015 {
        (top as f32 / hf).clamp(0.0, 0.35)
    } else {
        0.0
    };
    let mut y1 = if bottom >= 3 && (bottom as f32 / hf) >= 0.015 {
        1.0 - (bottom as f32 / hf).clamp(0.0, 0.35)
    } else {
        1.0
    };

    // Border-ink guard (`10.2.1`): never trim a strip containing foreground text, captions,
    // headers/footers, or diagrams (e.g., wide page numbers / thin borders in shaded margins).
    if x0 > 0.0 && strip_contains_foreground_ink(&gray_small, w, h, 0, 0, left, h) {
        x0 = 0.0;
    }
    if x1 < 1.0 && strip_contains_foreground_ink(&gray_small, w, h, w - right, 0, w, h) {
        x1 = 1.0;
    }
    if y0 > 0.0 && strip_contains_foreground_ink(&gray_small, w, h, 0, 0, w, top) {
        y0 = 0.0;
    }
    if y1 < 1.0 && strip_contains_foreground_ink(&gray_small, w, h, 0, h - bottom, w, h) {
        y1 = 1.0;
    }

    let trimmed_any = x0 > 0.0 || x1 < 1.0 || y0 > 0.0 || y1 < 1.0;
    if !trimmed_any {
        return Ok(None);
    }
    let rem_w = x1 - x0;
    let rem_h = y1 - y0;
    if rem_w < 0.50 || rem_h < 0.50 || (rem_w * rem_h) < 0.45 {
        return Ok(None);
    }

    Ok(Some(NormalizedBBox::new(x0, y0, x1, y1)?))
}

fn count_contrasting_border_edges(img: &[u8], w: usize, h: usize, center_mean: f32) -> usize {
    let ring = ((w.min(h)) / 24).clamp(2, 10);
    let x_lo = w / 5;
    let x_hi = (w * 4 / 5).max(x_lo + 1);
    let y_lo = h / 5;
    let y_hi = (h * 4 / 5).max(y_lo + 1);
    let mut scratch = Vec::with_capacity(w.max(h) * 4);

    let edge_sign = |samples: &mut Vec<u8>| -> i8 {
        if samples.is_empty() {
            return 0;
        }
        samples.sort_unstable();
        let med = f32::from(samples[samples.len() / 2]);
        let diff = med - center_mean;
        if diff <= -38.0 {
            -1
        } else if diff >= 38.0 {
            1
        } else {
            0
        }
    };

    let mut dark_edges = 0usize;
    let mut light_edges = 0usize;
    let mut record = |s: i8| {
        if s < 0 {
            dark_edges += 1;
        } else if s > 0 {
            light_edges += 1;
        }
    };

    // Top edge
    scratch.clear();
    for y in 0..ring {
        scratch.extend_from_slice(&img[y * w + x_lo..y * w + x_hi]);
    }
    record(edge_sign(&mut scratch));
    // Bottom edge
    scratch.clear();
    for y in (h.saturating_sub(ring))..h {
        scratch.extend_from_slice(&img[y * w + x_lo..y * w + x_hi]);
    }
    record(edge_sign(&mut scratch));
    // Left edge
    scratch.clear();
    for y in y_lo..y_hi {
        scratch.extend_from_slice(&img[y * w..y * w + ring.min(w)]);
    }
    record(edge_sign(&mut scratch));
    // Right edge
    scratch.clear();
    for y in y_lo..y_hi {
        scratch.extend_from_slice(&img[y * w + w.saturating_sub(ring)..(y + 1) * w]);
    }
    record(edge_sign(&mut scratch));
    dark_edges.max(light_edges)
}

/// Returns `true` when an outer strip (`[x0..x1, y0..y1]`) contains crisp bi-modal dark
/// ink/figure strokes contrasting sharply against light or shaded paper, preventing auto-crop
/// from clipping margin notes, headers, footers, captions, or diagrams (`10.2.1`).
pub(crate) fn strip_contains_foreground_ink(
    gray: &[u8],
    w: usize,
    h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> bool {
    let sx0 = x0.min(w);
    let sx1 = x1.min(w);
    let sy0 = y0.min(h);
    let sy1 = y1.min(h);
    if sx1 <= sx0 + 1 || sy1 <= sy0 + 1 {
        return false;
    }
    let y_lo = sy0.max(h / 20);
    let y_hi = sy1.min((h * 19) / 20);
    let x_lo = sx0.max(w / 20);
    let x_hi = sx1.min((w * 19) / 20);
    if y_hi <= y_lo + 1 || x_hi <= x_lo + 1 {
        return false;
    }

    let mut total = 0usize;
    let mut light_px = 0usize;
    let mut dark_px = 0usize;
    let mut sharp_edges = 0usize;
    for y in y_lo..y_hi {
        let row = &gray[y * w..];
        let mut prev = row[x_lo];
        for &p in &row[x_lo..x_hi] {
            total += 1;
            if p >= 135 {
                light_px += 1;
            } else if p <= 75 {
                dark_px += 1;
            }
            if p.abs_diff(prev) >= 52 {
                sharp_edges += 1;
            }
            prev = p;
        }
    }
    if total < 24 {
        return false;
    }
    let has_light_paper = light_px * 10 >= total;
    let has_ink_strokes = dark_px * 100 >= total * 2 || sharp_edges * 200 >= total * 3;
    has_light_paper && has_ink_strokes && sharp_edges >= 6
}

fn col_margin_stats(
    img: &[u8],
    w: usize,
    x: usize,
    y_lo: usize,
    y_hi: usize,
    paper_floor: u8,
    scratch: &mut Vec<u8>,
) -> (u8, u8, usize, usize) {
    scratch.clear();
    let mut transitions = 0usize;
    let mut bright_count = 0usize;
    let mut prev = img.get(y_lo * w + x).copied().unwrap_or(255);
    for y in y_lo..y_hi {
        let p = img[y * w + x];
        scratch.push(p);
        if p >= paper_floor {
            bright_count += 1;
        }
        if p.abs_diff(prev) >= 55 {
            transitions += 1;
        }
        prev = p;
    }
    if scratch.is_empty() {
        return (255, 255, 0, 0);
    }
    scratch.sort_unstable();
    let n = scratch.len();
    (
        scratch[n / 2],
        scratch[(n * 3) / 4],
        transitions,
        bright_count,
    )
}

fn row_margin_stats(
    img: &[u8],
    w: usize,
    y: usize,
    x_lo: usize,
    x_hi: usize,
    paper_floor: u8,
    scratch: &mut Vec<u8>,
) -> (u8, u8, usize, usize) {
    scratch.clear();
    let row = &img[y * w..];
    scratch.extend_from_slice(&row[x_lo..x_hi]);
    let mut transitions = 0usize;
    let mut bright_count = 0usize;
    let mut prev = row.get(x_lo).copied().unwrap_or(255);
    for &p in &row[x_lo..x_hi] {
        if p >= paper_floor {
            bright_count += 1;
        }
        if p.abs_diff(prev) >= 55 {
            transitions += 1;
        }
        prev = p;
    }
    if scratch.is_empty() {
        return (255, 255, 0, 0);
    }
    scratch.sort_unstable();
    let n = scratch.len();
    (
        scratch[n / 2],
        scratch[(n * 3) / 4],
        transitions,
        bright_count,
    )
}

/// Crops `image` to a manual or detected [`PageQuad`] bounding region with optional normalized
/// padding (`margin_ratio` within `0.0..=0.25`), preserving original [`PixelFormat`].
pub fn crop_image_by_quad(
    image: &ImageBuffer,
    quad: &PageQuad,
    margin_ratio: f32,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    if !margin_ratio.is_finite() || !(0.0..=0.25).contains(&margin_ratio) {
        return Err(DocIntelError::invalid_input(
            "INVALID_CROP_MARGIN",
            "crop margin_ratio must be finite and within 0.0..=0.25",
        ));
    }
    let bbox = quad.bounding_box()?;
    let pad_w = bbox.width() * margin_ratio;
    let pad_h = bbox.height() * margin_ratio;
    let padded = NormalizedBBox::new(
        (bbox.x0 - pad_w).clamp(0.0, 1.0),
        (bbox.y0 - pad_h).clamp(0.0, 1.0),
        (bbox.x1 + pad_w).clamp(0.0, 1.0),
        (bbox.y1 + pad_h).clamp(0.0, 1.0),
    )?;
    crop_image_to_bounds(image, &padded, cancel)
}

/// Crops `image` strictly to an axis-aligned normalized rectangle [`NormalizedBBox`], preserving
/// original pixel resolution and channel layout.
pub fn crop_image_to_bounds(
    image: &ImageBuffer,
    bounds: &NormalizedBBox,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("image_crop_start")?;
    let valid = NormalizedBBox::new(bounds.x0, bounds.y0, bounds.x1, bounds.y1)?;
    let x0 = ((valid.x0 * image.width as f32).floor() as u32).min(image.width.saturating_sub(1));
    let y0 = ((valid.y0 * image.height as f32).floor() as u32).min(image.height.saturating_sub(1));
    let x1 = ((valid.x1 * image.width as f32).ceil() as u32).clamp(x0 + 1, image.width);
    let y1 = ((valid.y1 * image.height as f32).ceil() as u32).clamp(y0 + 1, image.height);

    let crop_w = x1 - x0;
    let crop_h = y1 - y0;
    let ch = image.format.channels();
    let src_stride = image.width as usize * ch;
    let row_bytes = crop_w as usize * ch;

    let mut out = Vec::with_capacity(crop_h as usize * row_bytes);
    for row in y0..y1 {
        if row % 256 == 0 {
            cancel.check("image_crop_rows")?;
        }
        let start = row as usize * src_stride + x0 as usize * ch;
        out.extend_from_slice(&image.data[start..start + row_bytes]);
    }

    let mut cropped = ImageBuffer::new(crop_w, crop_h, image.format, out, image.header.clone())?;
    if valid.width() >= 0.50
        && valid.height() >= 0.50
        && (valid.width() * valid.height()) >= 0.45
        && crop_w >= 200
        && crop_h >= 240
    {
        let _ = clean_photocopy_cut_bars(&mut cropped, cancel)?;
    }
    Ok(cropped)
}

/// Scans the top 3% and bottom 3% horizontal strips of a cropped page image for dark horizontal
/// photocopy cut-bars (`width > 40%`, `height < 1.2%`) bordered by whitespace and paints them
/// `#FFFFFF` without clipping headers, footers, or sub-page figures (`21.2.1`).
pub fn clean_photocopy_cut_bars(
    image: &mut ImageBuffer,
    cancel: &CancelToken,
) -> DocIntelResult<usize> {
    cancel.check("photocopy_cut_bar_start")?;
    let w = image.width as usize;
    let h = image.height as usize;
    if w < 32 || h < 64 {
        return Ok(0);
    }

    let ch = image.format.channels();
    let expected = w * h * ch;
    if image.data.len() < expected {
        return Ok(0);
    }

    let strip_h = ((h as f32) * 0.03).ceil() as usize;
    let max_bar_h = ((h as f32) * 0.012).floor() as usize;
    let min_run_w = ((w * 40) / 100) + 1;
    if strip_h == 0 || max_bar_h == 0 || min_run_w >= w {
        return Ok(0);
    }

    let pixel_luma = |data: &[u8], x: usize, y: usize| -> u8 {
        let p = (y * w + x) * ch;
        if ch >= 3 {
            ((u32::from(data[p]) * 77 + u32::from(data[p + 1]) * 150 + u32::from(data[p + 2]) * 29)
                >> 8) as u8
        } else {
            data[p]
        }
    };

    // Estimate local edge paper brightness from the 75th percentile across top/bottom 3% strips.
    let mut samples = Vec::with_capacity((strip_h.min(h) * 2) * ((w / 4).max(1)));
    for y in (0..strip_h.min(h)).chain(h.saturating_sub(strip_h)..h) {
        for x in (0..w).step_by(4) {
            samples.push(pixel_luma(&image.data, x, y));
        }
    }
    if samples.is_empty() {
        return Ok(0);
    }
    samples.sort_unstable();
    let paper_luma = samples[(samples.len() * 3) / 4];
    if paper_luma < 140 {
        return Ok(0);
    }
    let dark_thresh = paper_luma.saturating_sub(42).min(175);
    let white_thresh = paper_luma.saturating_sub(28);

    // Inspect each row inside [y_band0..y_band1] for a dark horizontal run spanning > 40% width.
    let mut cleaned_bands = 0usize;
    let top_band = 0..strip_h.min(h);
    let bot_band = h.saturating_sub(strip_h)..h;

    for (band_start, band_end) in [
        (top_band.start, top_band.end),
        (bot_band.start, bot_band.end),
    ] {
        cancel.check("photocopy_cut_bar_band")?;
        if band_end <= band_start {
            continue;
        }
        let mut row_runs: Vec<Option<(usize, usize)>> = Vec::with_capacity(band_end - band_start);
        for y in band_start..band_end {
            let mut best_span: Option<(usize, usize)> = None;
            let mut run_s: Option<usize> = None;
            let mut last_dark = 0usize;
            let mut gap_allow = 0usize;
            for x in 0..w {
                if pixel_luma(&image.data, x, y) <= dark_thresh {
                    if run_s.is_none() {
                        run_s = Some(x);
                    }
                    last_dark = x + 1;
                    gap_allow = 2;
                } else if gap_allow > 0 && run_s.is_some() {
                    gap_allow -= 1;
                } else if let Some(s) = run_s.take() {
                    if last_dark > s
                        && (last_dark - s) >= min_run_w
                        && best_span.is_none_or(|(bs, be)| (last_dark - s) > (be - bs))
                    {
                        best_span = Some((s, last_dark));
                    }
                }
            }
            if let Some(s) = run_s {
                if last_dark > s
                    && (last_dark - s) >= min_run_w
                    && best_span.is_none_or(|(bs, be)| (last_dark - s) > (be - bs))
                {
                    best_span = Some((s, last_dark));
                }
            }
            row_runs.push(best_span);
        }

        let mut ri = 0usize;
        while ri < row_runs.len() {
            let Some((mut x0, mut x1)) = row_runs[ri] else {
                ri += 1;
                continue;
            };
            let start_ri = ri;
            let mut end_ri = ri;
            while end_ri + 1 < row_runs.len() {
                let Some((nx0, nx1)) = row_runs[end_ri + 1] else {
                    break;
                };
                let overlap = x1.min(nx1).saturating_sub(x0.max(nx0));
                if overlap * 100 >= (w * 35) {
                    x0 = x0.min(nx0);
                    x1 = x1.max(nx1);
                    end_ri += 1;
                } else {
                    break;
                }
            }
            ri = end_ri + 1;

            let ry0 = band_start + start_ri;
            let ry1 = band_start + end_ri;
            let bar_h = ry1 - ry0 + 1;
            if bar_h > max_bar_h || (bar_h as f32) >= (h as f32) * 0.012 {
                continue;
            }

            let is_white_row = |data: &[u8], y: usize, rx0: usize, rx1: usize| -> bool {
                let span = rx1.saturating_sub(rx0).max(1);
                let bright = (rx0..rx1)
                    .filter(|&x| pixel_luma(data, x, y) >= white_thresh)
                    .count();
                bright * 100 >= span * 82
            };

            let above_ok = if ry0 == 0 {
                true
            } else {
                (ry0.saturating_sub(2)..ry0).any(|y| is_white_row(&image.data, y, x0, x1))
            };
            let below_ok = if ry1 + 1 >= h {
                true
            } else {
                ((ry1 + 1)..(ry1 + 3).min(h)).any(|y| is_white_row(&image.data, y, x0, x1))
            };
            if !above_ok || !below_ok || (ry0 == 0 && ry1 + 1 >= h) {
                continue;
            }

            let paint_y0 = ry0.saturating_sub(1);
            let paint_y1 = (ry1 + 2).min(h);
            for y in paint_y0..paint_y1 {
                for x in x0..x1 {
                    let is_bar_core = y >= ry0 && y <= ry1;
                    let is_edge_fringe =
                        pixel_luma(&image.data, x, y) < paper_luma.saturating_sub(20);
                    if is_bar_core || is_edge_fringe {
                        let off = (y * w + x) * ch;
                        if ch >= 3 {
                            image.data[off] = 255;
                            image.data[off + 1] = 255;
                            image.data[off + 2] = 255;
                        } else {
                            image.data[off] = 255;
                        }
                    }
                }
            }
            cleaned_bands += 1;
        }
    }

    Ok(cleaned_bands)
}

/// Runs border-seeded 4-connected flood fill from outer `3%` edge pixels with luma `< L_paper - 20`
/// after illumination normalization & white balance (`28.2.1`), painting any border-connected dark
/// component `#FFFFFF` when its bounding box stays within the outer `12%` corner/edge margin
/// without entering interior ink (`[0.12..0.88]`).
pub fn clean_outer_corner_wedges(
    image: &mut ImageBuffer,
    cancel: &CancelToken,
) -> DocIntelResult<usize> {
    cancel.check("outer_corner_wedge_start")?;
    let w = image.width as usize;
    let h = image.height as usize;
    let ch = image.format.channels();
    if w < 32 || h < 32 || ch == 0 || image.data.len() < w * h * ch {
        return Ok(0);
    }

    let pixel_luma = |data: &[u8], x: usize, y: usize| -> u8 {
        let p = (y * w + x) * ch;
        if ch >= 3 {
            ((u32::from(data[p]) * 77 + u32::from(data[p + 1]) * 150 + u32::from(data[p + 2]) * 29)
                >> 8) as u8
        } else {
            data[p]
        }
    };
    let pixel_shadow_score = |data: &[u8], x: usize, y: usize| -> u8 {
        let p = (y * w + x) * ch;
        if ch >= 3 {
            let luma = ((u32::from(data[p]) * 77
                + u32::from(data[p + 1]) * 150
                + u32::from(data[p + 2]) * 29)
                >> 8) as u8;
            luma.min(data[p].min(data[p + 1]).min(data[p + 2]))
        } else {
            data[p]
        }
    };

    let int_x0 = ((w as f32) * 0.12).floor() as usize;
    let int_x1 = ((w as f32) * 0.88).ceil() as usize;
    let int_y0 = ((h as f32) * 0.12).floor() as usize;
    let int_y1 = ((h as f32) * 0.88).ceil() as usize;
    if int_x1 <= int_x0 || int_y1 <= int_y0 {
        return Ok(0);
    }

    // Estimate `L_paper` from the interior `[0.12..0.88]` 75th percentile luma.
    let mut interior_samples =
        Vec::with_capacity(((int_y1 - int_y0) / 4 + 1) * ((int_x1 - int_x0) / 4 + 1));
    for y in (int_y0..int_y1).step_by(4) {
        for x in (int_x0..int_x1).step_by(4) {
            interior_samples.push(pixel_luma(&image.data, x, y));
        }
    }
    if interior_samples.is_empty() {
        return Ok(0);
    }
    interior_samples.sort_unstable();
    let paper_luma = interior_samples[(interior_samples.len() * 3) / 4];
    if paper_luma < 140 {
        return Ok(0);
    }
    let dark_thresh = paper_luma.saturating_sub(22);
    let fringe_thresh = paper_luma.saturating_sub(10);

    let strip_x = (((w as f32) * 0.03).ceil() as usize).clamp(1, int_x0.max(1));
    let strip_y = (((h as f32) * 0.03).ceil() as usize).clamp(1, int_y0.max(1));
    let rim_tol = (w.min(h) / 80).clamp(3, 16);

    let total_px = w * h;
    let mut visited = vec![0u8; total_px.div_ceil(8)];
    let is_visited = |bits: &[u8], idx: usize| -> bool { (bits[idx >> 3] >> (idx & 7)) & 1 != 0 };
    let mark_visited = |bits: &mut [u8], idx: usize| {
        bits[idx >> 3] |= 1u8 << (idx & 7);
    };

    // Protect both the body interior (`[0.12..0.88]`) and running header/footer bands
    // (`x in [0.15..0.85]`, `y in [0.05..0.94]`) so corner/edge shadow wedges never erase
    // headers or footers.
    let hf_x0 = (w * 15) / 100;
    let hf_x1 = (w * 85) / 100;
    let hf_y0 = (h * 5) / 100;
    let hf_y1 = (h * 94) / 100;
    let in_interior = |x: usize, y: usize| -> bool {
        (x >= int_x0 && x < int_x1 && y >= int_y0 && y < int_y1)
            || (x >= hf_x0 && x < hf_x1 && y >= hf_y0 && y < hf_y1)
    };

    let mut queue: VecDeque<usize> = VecDeque::new();
    let mut comp_pixels: Vec<usize> = Vec::new();
    let mut painted_pixels = 0usize;
    let mut bfs_iters = 0usize;

    // Seed strictly from outer 3% strips: top, bottom, left, right.
    let try_seed = |sx: usize,
                    sy: usize,
                    data: &mut [u8],
                    visited: &mut [u8],
                    queue: &mut VecDeque<usize>,
                    comp_pixels: &mut Vec<usize>,
                    painted_pixels: &mut usize,
                    bfs_iters: &mut usize|
     -> DocIntelResult<()> {
        let s_idx = sy * w + sx;
        if is_visited(visited, s_idx) || pixel_shadow_score(data, sx, sy) >= dark_thresh {
            return Ok(());
        }
        mark_visited(visited, s_idx);
        queue.clear();
        comp_pixels.clear();
        queue.push_back(s_idx);

        let mut touches_interior = false;
        let mut min_x = sx;
        let mut max_x = sx;
        let mut min_y = sy;
        let mut max_y = sy;

        while let Some(cur) = queue.pop_front() {
            *bfs_iters += 1;
            if (*bfs_iters & 4095) == 0 {
                cancel.check("outer_corner_wedge_bfs")?;
            }
            let cx = cur % w;
            let cy = cur / w;
            if in_interior(cx, cy) {
                touches_interior = true;
            }
            min_x = min_x.min(cx);
            max_x = max_x.max(cx);
            min_y = min_y.min(cy);
            max_y = max_y.max(cy);
            comp_pixels.push(cur);

            if cx > 0 {
                let n = cur - 1;
                if !is_visited(visited, n) && pixel_shadow_score(data, cx - 1, cy) < dark_thresh {
                    mark_visited(visited, n);
                    queue.push_back(n);
                }
            }
            if cx + 1 < w {
                let n = cur + 1;
                if !is_visited(visited, n) && pixel_shadow_score(data, cx + 1, cy) < dark_thresh {
                    mark_visited(visited, n);
                    queue.push_back(n);
                }
            }
            if cy > 0 {
                let n = cur - w;
                if !is_visited(visited, n) && pixel_shadow_score(data, cx, cy - 1) < dark_thresh {
                    mark_visited(visited, n);
                    queue.push_back(n);
                }
            }
            if cy + 1 < h {
                let n = cur + w;
                if !is_visited(visited, n) && pixel_shadow_score(data, cx, cy + 1) < dark_thresh {
                    mark_visited(visited, n);
                    queue.push_back(n);
                }
            }
        }

        if touches_interior || comp_pixels.is_empty() {
            return Ok(());
        }
        let touches_rim = min_x <= rim_tol
            || max_x + rim_tol + 1 >= w
            || min_y <= rim_tol
            || max_y + rim_tol + 1 >= h;
        let in_corner_zone =
            (max_x < int_x0 || min_x >= int_x1) && (max_y < int_y0 || min_y >= int_y1);
        if !touches_rim && !(in_corner_zone && comp_pixels.len() >= 16) {
            return Ok(());
        }

        for &idx in comp_pixels.iter() {
            let off = idx * ch;
            if ch >= 3 {
                data[off] = 255;
                data[off + 1] = 255;
                data[off + 2] = 255;
            } else {
                data[off] = 255;
            }
        }
        *painted_pixels += comp_pixels.len();

        // Clean immediate 1px anti-aliased halo outside `[0.12..0.88]` so cut wedges leave `#FFFFFF`.
        for &idx in comp_pixels.iter() {
            let cx = idx % w;
            let cy = idx / w;
            for (nx, ny) in [
                (cx.saturating_sub(1), cy),
                ((cx + 1).min(w - 1), cy),
                (cx, cy.saturating_sub(1)),
                (cx, (cy + 1).min(h - 1)),
            ] {
                if !in_interior(nx, ny) && pixel_shadow_score(data, nx, ny) < fringe_thresh {
                    let noff = (ny * w + nx) * ch;
                    if ch >= 3 {
                        data[noff] = 255;
                        data[noff + 1] = 255;
                        data[noff + 2] = 255;
                    } else {
                        data[noff] = 255;
                    }
                }
            }
        }
        Ok(())
    };

    for y in 0..strip_y {
        for x in 0..w {
            try_seed(
                x,
                y,
                &mut image.data,
                &mut visited,
                &mut queue,
                &mut comp_pixels,
                &mut painted_pixels,
                &mut bfs_iters,
            )?;
        }
    }
    for y in h.saturating_sub(strip_y)..h {
        for x in 0..w {
            try_seed(
                x,
                y,
                &mut image.data,
                &mut visited,
                &mut queue,
                &mut comp_pixels,
                &mut painted_pixels,
                &mut bfs_iters,
            )?;
        }
    }
    for y in strip_y..h.saturating_sub(strip_y) {
        for x in 0..strip_x {
            try_seed(
                x,
                y,
                &mut image.data,
                &mut visited,
                &mut queue,
                &mut comp_pixels,
                &mut painted_pixels,
                &mut bfs_iters,
            )?;
        }
        for x in w.saturating_sub(strip_x)..w {
            try_seed(
                x,
                y,
                &mut image.data,
                &mut visited,
                &mut queue,
                &mut comp_pixels,
                &mut painted_pixels,
                &mut bfs_iters,
            )?;
        }
    }

    Ok(painted_pixels)
}

pub(crate) fn downsample_luma_area(
    gray: &[u8],
    width: u32,
    height: u32,
    max_edge: u32,
) -> (usize, usize, Vec<u8>) {
    let long = width.max(height);
    if long <= max_edge {
        return (width as usize, height as usize, gray.to_vec());
    }
    let scale = max_edge as f32 / long as f32;
    let dst_w = ((width as f32 * scale).round() as usize).max(16);
    let dst_h = ((height as f32 * scale).round() as usize).max(16);
    let src_w = width as usize;
    let src_h = height as usize;

    let mut out = vec![0_u8; dst_w * dst_h];
    for dy in 0..dst_h {
        let sy0 = (dy * src_h) / dst_h;
        let sy1 = (((dy + 1) * src_h) / dst_h).max(sy0 + 1).min(src_h);
        for dx in 0..dst_w {
            let sx0 = (dx * src_w) / dst_w;
            let sx1 = (((dx + 1) * src_w) / dst_w).max(sx0 + 1).min(src_w);
            let mut sum = 0_u32;
            let mut count = 0_u32;
            for sy in sy0..sy1 {
                let row = &gray[sy * src_w..];
                for &v in &row[sx0..sx1] {
                    sum += u32::from(v);
                    count += 1;
                }
            }
            out[dy * dst_w + dx] = (sum / count.max(1)) as u8;
        }
    }
    (dst_w, dst_h, out)
}

fn box_blur_3x3(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut dst = vec![0_u8; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut sum = 0_u32;
            let mut count = 0_u32;
            for ny in y0..=y1 {
                for nx in x0..=x1 {
                    sum += u32::from(src[ny * w + nx]);
                    count += 1;
                }
            }
            dst[y * w + x] = (sum / count) as u8;
        }
    }
    dst
}

struct BorderStats {
    median: f32,
    iqr: f32,
}

fn sample_border_luma(img: &[u8], w: usize, h: usize) -> BorderStats {
    let ring = ((w.min(h)) / 24).clamp(2, 12);
    let mut samples = Vec::with_capacity(w * ring * 2 + h * ring * 2);
    for y in 0..h {
        let in_top_or_bot = y < ring || y >= h - ring;
        for x in 0..w {
            if in_top_or_bot || x < ring || x >= w - ring {
                samples.push(img[y * w + x]);
            }
        }
    }
    samples.sort_unstable();
    if samples.is_empty() {
        return BorderStats {
            median: 128.0,
            iqr: 0.0,
        };
    }
    let q25 = f32::from(samples[samples.len() / 4]);
    let median = f32::from(samples[samples.len() / 2]);
    let q75 = f32::from(samples[(samples.len() * 3) / 4]);
    BorderStats {
        median,
        iqr: (q75 - q25).abs(),
    }
}

fn sample_center_luma(img: &[u8], w: usize, h: usize) -> f32 {
    let x0 = w / 4;
    let x1 = (w * 3) / 4;
    let y0 = h / 4;
    let y1 = (h * 3) / 4;
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += u64::from(img[y * w + x]);
            count += 1;
        }
    }
    if count == 0 {
        128.0
    } else {
        sum as f32 / count as f32
    }
}

pub(crate) fn otsu_threshold(img: &[u8]) -> u8 {
    let mut hist = [0_u64; 256];
    for &p in img {
        hist[usize::from(p)] += 1;
    }
    let total = img.len() as f64;
    let sum_all: f64 = hist
        .iter()
        .enumerate()
        .map(|(i, &c)| i as f64 * c as f64)
        .sum();

    let mut sum_bg = 0.0_f64;
    let mut weight_bg = 0.0_f64;
    let mut best_var = -1.0_f64;
    let mut best_thresh = 128_u8;

    for (t, &cnt) in hist.iter().enumerate() {
        weight_bg += cnt as f64;
        if weight_bg <= 0.0 {
            continue;
        }
        let weight_fg = total - weight_bg;
        if weight_fg <= 0.0 {
            break;
        }
        sum_bg += t as f64 * cnt as f64;
        let mean_bg = sum_bg / weight_bg;
        let mean_fg = (sum_all - sum_bg) / weight_fg;
        let diff = mean_bg - mean_fg;
        let var = weight_bg * weight_fg * diff * diff;
        if var > best_var {
            best_var = var;
            best_thresh = t as u8;
        }
    }
    best_thresh
}

fn morph_close_3x3(mask: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut dilated = vec![0_u8; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut any_on = false;
            'nbr: for ny in y0..=y1 {
                for nx in x0..=x1 {
                    if mask[ny * w + nx] != 0 {
                        any_on = true;
                        break 'nbr;
                    }
                }
            }
            dilated[y * w + x] = u8::from(any_on);
        }
    }

    let mut eroded = vec![0_u8; w * h];
    for y in 0..h {
        let y0 = y.saturating_sub(1);
        let y1 = (y + 1).min(h - 1);
        for x in 0..w {
            let x0 = x.saturating_sub(1);
            let x1 = (x + 1).min(w - 1);
            let mut all_on = true;
            'nbr_e: for ny in y0..=y1 {
                for nx in x0..=x1 {
                    if dilated[ny * w + nx] == 0 {
                        all_on = false;
                        break 'nbr_e;
                    }
                }
            }
            eroded[y * w + x] = u8::from(all_on);
        }
    }
    eroded
}

fn fill_interior_holes(mask: &[u8], w: usize, h: usize) -> Vec<u8> {
    let mut is_exterior_bg = vec![false; w * h];
    let mut queue = VecDeque::new();

    for x in 0..w {
        for y in [0, h.saturating_sub(1)] {
            let idx = y * w + x;
            if mask[idx] == 0 && !is_exterior_bg[idx] {
                is_exterior_bg[idx] = true;
                queue.push_back((x, y));
            }
        }
    }
    for y in 0..h {
        for x in [0, w.saturating_sub(1)] {
            let idx = y * w + x;
            if mask[idx] == 0 && !is_exterior_bg[idx] {
                is_exterior_bg[idx] = true;
                queue.push_back((x, y));
            }
        }
    }

    while let Some((px, py)) = queue.pop_front() {
        let nbrs = [
            (px.wrapping_sub(1), py, px > 0),
            (px + 1, py, px + 1 < w),
            (px, py.wrapping_sub(1), py > 0),
            (px, py + 1, py + 1 < h),
        ];
        for (nx, ny, in_bounds) in nbrs {
            if !in_bounds {
                continue;
            }
            let nidx = ny * w + nx;
            if mask[nidx] == 0 && !is_exterior_bg[nidx] {
                is_exterior_bg[nidx] = true;
                queue.push_back((nx, ny));
            }
        }
    }

    is_exterior_bg
        .into_iter()
        .map(|outside| u8::from(!outside))
        .collect()
}

fn find_best_page_component(
    mask: &[u8],
    w: usize,
    h: usize,
    min_blob_px: usize,
) -> Option<(usize, Vec<(f32, f32)>)> {
    let mut visited = vec![false; w * h];
    let mut best_pts: Option<(usize, Vec<(f32, f32)>)> = None;
    let mut best_score = 0.0_f32;
    let mut queue = VecDeque::new();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;

    for y in 0..h {
        for x in 0..w {
            let start = y * w + x;
            if mask[start] == 0 || visited[start] {
                continue;
            }
            visited[start] = true;
            queue.push_back((x, y));
            let mut blob_boundary = Vec::new();
            let mut area = 0usize;
            let mut sum_x = 0.0_f32;
            let mut sum_y = 0.0_f32;

            while let Some((px, py)) = queue.pop_front() {
                area += 1;
                sum_x += px as f32;
                sum_y += py as f32;

                let mut is_edge = px == 0 || py == 0 || px + 1 == w || py + 1 == h;
                let nbrs = [
                    (px.wrapping_sub(1), py, px > 0),
                    (px + 1, py, px + 1 < w),
                    (px, py.wrapping_sub(1), py > 0),
                    (px, py + 1, py + 1 < h),
                ];
                for (nx, ny, in_bounds) in nbrs {
                    if !in_bounds {
                        continue;
                    }
                    let nidx = ny * w + nx;
                    if mask[nidx] == 0 {
                        is_edge = true;
                    } else if !visited[nidx] {
                        visited[nidx] = true;
                        queue.push_back((nx, ny));
                    }
                }
                if is_edge {
                    blob_boundary.push((px as f32 + 0.5, py as f32 + 0.5));
                }
            }

            if area < min_blob_px {
                continue;
            }
            let bx = sum_x / area as f32;
            let by = sum_y / area as f32;
            let norm_dist = (((bx - cx) / w as f32).powi(2) + ((by - cy) / h as f32).powi(2))
                .sqrt()
                .clamp(0.0, 1.0);
            let centrality_weight = 1.0 - 0.35 * norm_dist;
            let score = area as f32 * centrality_weight;
            if score > best_score {
                best_score = score;
                best_pts = Some((area, blob_boundary));
            }
        }
    }

    best_pts
}

fn convex_hull_monotone_chain(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    if points.len() <= 3 {
        return points.to_vec();
    }
    let mut sorted = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    sorted.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4);

    let cross = |o: (f32, f32), a: (f32, f32), b: (f32, f32)| -> f32 {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };

    let mut lower = Vec::new();
    for &p in &sorted {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }

    let mut upper = Vec::new();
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

/// Simplifies a convex hull by iteratively removing the vertex that contributes the least
/// triangle area until exactly 4 sharp corners remain.
fn reduce_convex_hull_to_quad(hull: &[(f32, f32)]) -> [(f32, f32); 4] {
    let mut verts = hull.to_vec();
    while verts.len() > 4 {
        let n = verts.len();
        let mut best_remove = 0usize;
        let mut min_loss = f32::INFINITY;
        for i in 0..n {
            let prev = verts[(i + n - 1) % n];
            let curr = verts[i];
            let next = verts[(i + 1) % n];
            let loss = 0.5
                * ((prev.0 * (curr.1 - next.1)
                    + curr.0 * (next.1 - prev.1)
                    + next.0 * (prev.1 - curr.1))
                    .abs());
            if loss < min_loss {
                min_loss = loss;
                best_remove = i;
            }
        }
        verts.remove(best_remove);
    }
    [verts[0], verts[1], verts[2], verts[3]]
}

fn polygon_area(pts: &[Point2f]) -> f32 {
    if pts.len() < 3 {
        return 0.0;
    }
    let n = pts.len();
    let mut acc = 0.0_f32;
    for i in 0..n {
        let j = (i + 1) % n;
        acc += pts[i].x * pts[j].y - pts[j].x * pts[i].y;
    }
    0.5 * acc.abs()
}

/// Sutherland-Hodgman polygon clipping between two clockwise normalized convex quadrilaterals.
fn clip_convex_polygon(subject: &[Point2f], clip: &[Point2f]) -> Vec<Point2f> {
    let mut output = subject.to_vec();
    if clip.len() < 3 {
        return Vec::new();
    }
    for i in 0..clip.len() {
        let cp1 = clip[i];
        let cp2 = clip[(i + 1) % clip.len()];
        let input = output;
        output = Vec::new();
        if input.is_empty() {
            break;
        }
        let mut s = *input.last().unwrap_or(&input[0]);
        for &e in &input {
            if is_inside_cw_edge(e, cp1, cp2) {
                if !is_inside_cw_edge(s, cp1, cp2) {
                    if let Some(ix) = line_intersection(s, e, cp1, cp2) {
                        output.push(ix);
                    }
                }
                output.push(e);
            } else if is_inside_cw_edge(s, cp1, cp2) {
                if let Some(ix) = line_intersection(s, e, cp1, cp2) {
                    output.push(ix);
                }
            }
            s = e;
        }
    }
    output
}

#[inline]
fn is_inside_cw_edge(p: Point2f, a: Point2f, b: Point2f) -> bool {
    // In screen space (x right, y down), clockwise interior lies on non-negative right-hand cross side.
    (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x) >= -1e-6
}

fn line_intersection(p1: Point2f, p2: Point2f, p3: Point2f, p4: Point2f) -> Option<Point2f> {
    let a1 = p2.y - p1.y;
    let b1 = p1.x - p2.x;
    let c1 = a1 * p1.x + b1 * p1.y;

    let a2 = p4.y - p3.y;
    let b2 = p3.x - p4.x;
    let c2 = a2 * p3.x + b2 * p3.y;

    let det = a1 * b2 - a2 * b1;
    if det.abs() <= 1e-8 {
        return None;
    }
    Some(Point2f {
        x: ((b2 * c1 - b1 * c2) / det).clamp(0.0, 1.0),
        y: ((a1 * c2 - a2 * c1) / det).clamp(0.0, 1.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::PixelFormat;

    fn point_in_convex_quad(px: f32, py: f32, quad: &PageQuad) -> bool {
        let edges = quad.as_array();
        for i in 0..4 {
            let a = edges[i];
            let b = edges[(i + 1) % 4];
            if !is_inside_cw_edge(Point2f { x: px, y: py }, a, b) {
                return false;
            }
        }
        true
    }

    /// Synthesizes a realistic camera scan buffer with textured background desk,
    /// arbitrary perspective/rotated `PageQuad`, printed text lines inside paper, and noise.
    fn synthesize_scan_fixture(
        w: u32,
        h: u32,
        gt_quad: &PageQuad,
        dark_desk: bool,
        add_noise: bool,
    ) -> DocIntelResult<ImageBuffer> {
        let mut rgba = vec![0_u8; (w * h * 4) as usize];
        for y in 0..h {
            let ny = (y as f32 + 0.5) / h as f32;
            for x in 0..w {
                let nx = (x as f32 + 0.5) / w as f32;
                let inside = point_in_convex_quad(nx, ny, gt_quad);
                let hash = (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663)) & 0xFF;
                let jitter = if add_noise { (hash % 19) as i16 - 9 } else { 0 };

                let (r, g, b) = if inside {
                    // Cream/white paper with dark horizontal printed text bands cleanly inset from edges
                    let is_text_line =
                        nx > 0.25 && nx < 0.75 && ny > 0.24 && ny < 0.76 && (y % 28 < 5);
                    let base = if is_text_line { 48_i16 } else { 244_i16 };
                    let v = (base + jitter).clamp(0, 255) as u8;
                    (v, v.saturating_sub(2), v.saturating_sub(4))
                } else if dark_desk {
                    let stripe = ((x + y) % 16) as i16 / 2;
                    let base = 42_i16 + stripe + jitter;
                    (
                        (base + 6).clamp(0, 255) as u8,
                        base.clamp(0, 255) as u8,
                        (base - 6).clamp(0, 255) as u8,
                    )
                } else {
                    let base = 240_i16 + jitter;
                    (
                        base.clamp(0, 255) as u8,
                        base.clamp(0, 255) as u8,
                        base.clamp(0, 255) as u8,
                    )
                };
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = 255;
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgba8, rgba, None)
    }

    #[test]
    fn detects_page_boundaries_across_clean_perspective_rotated_and_noisy_scans_with_high_iou(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let cfg = PageDetectConfig::default();

        let scenarios = [
            (
                "upright_dark_desk",
                PageQuad::from_points([
                    Point2f::new(0.14, 0.10)?,
                    Point2f::new(0.86, 0.10)?,
                    Point2f::new(0.86, 0.90)?,
                    Point2f::new(0.14, 0.90)?,
                ])?,
                false,
            ),
            (
                "perspective_trapezoid_noisy",
                PageQuad::from_points([
                    Point2f::new(0.20, 0.12)?,
                    Point2f::new(0.80, 0.14)?,
                    Point2f::new(0.90, 0.88)?,
                    Point2f::new(0.10, 0.86)?,
                ])?,
                true,
            ),
            (
                "rotated_16deg_scan",
                PageQuad::from_points([
                    Point2f::new(0.26, 0.08)?,
                    Point2f::new(0.88, 0.24)?,
                    Point2f::new(0.74, 0.92)?,
                    Point2f::new(0.12, 0.76)?,
                ])?,
                true,
            ),
        ];

        for (label, gt_quad, noisy) in scenarios {
            let img = synthesize_scan_fixture(640, 480, &gt_quad, true, noisy)?;
            let detected = detect_page_boundary(&img, &cfg, &cancel)?;
            assert!(
                !detected.is_full_frame_fallback,
                "{label}: unexpectedly fell back to full frame"
            );
            assert!(
                detected.confidence > 0.65,
                "{label}: confidence {} too low",
                detected.confidence
            );
            let iou = detected.quad.iou(&gt_quad);
            assert!(
                iou >= 0.90,
                "{label}: expected IoU >= 0.90, got {iou:.4} (detected={:?})",
                detected.quad
            );
        }

        Ok(())
    }

    #[test]
    fn supports_full_frame_fallback_manual_quad_override_and_pixel_crop() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let full = PageQuad::full_frame();
        let cropped_scan = synthesize_scan_fixture(320, 420, &full, false, false)?;
        let detected = detect_page_boundary(&cropped_scan, &PageDetectConfig::default(), &cancel)?;
        assert!(detected.is_full_frame_fallback);
        assert!(detected.quad.iou(&full) > 0.99);

        // Manual quad override crop around known sub-region extracts exact white/desk interior
        let gt_quad = PageQuad::from_points([
            Point2f::new(0.20, 0.20)?,
            Point2f::new(0.70, 0.20)?,
            Point2f::new(0.70, 0.80)?,
            Point2f::new(0.20, 0.80)?,
        ])?;
        let desk_scan = synthesize_scan_fixture(400, 300, &gt_quad, true, false)?;
        let cropped = crop_image_by_quad(&desk_scan, &gt_quad, 0.0, &cancel)?;
        assert_eq!(cropped.width, 200);
        assert_eq!(cropped.height, 180);
        assert_eq!(cropped.format, PixelFormat::Rgba8);

        // Verify top-left pixel inside cropped document is white paper, not dark desk!
        assert!(cropped.data[0] > 220 && cropped.data[1] > 220 && cropped.data[2] > 220);

        Ok(())
    }

    #[test]
    fn crop_and_quad_guards_enforce_validation_and_cancellation() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let tiny = ImageBuffer::new(4, 4, PixelFormat::Gray8, vec![200; 16], None)?;
        assert!(detect_page_boundary(&tiny, &PageDetectConfig::default(), &cancel).is_err());

        // Collinear quad must be rejected
        let collinear = PageQuad::from_points([
            Point2f::new(0.1, 0.1)?,
            Point2f::new(0.3, 0.1)?,
            Point2f::new(0.6, 0.1)?,
            Point2f::new(0.9, 0.1)?,
        ]);
        assert!(collinear.is_err());

        // Margin out of bounds rejected
        let valid_img = ImageBuffer::new(40, 40, PixelFormat::Gray8, vec![200; 1600], None)?;
        assert!(crop_image_by_quad(&valid_img, &PageQuad::full_frame(), 0.5, &cancel).is_err());

        // Cancelled token honored cleanly
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(matches!(
            detect_page_boundary(&valid_img, &PageDetectConfig::default(), &cancelled),
            Err(DocIntelError::Cancelled { .. })
        ));
        Ok(())
    }

    #[test]
    fn dark_margin_gutter_trim_strips_spine_and_preserves_clean_pages() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let cfg = PageDetectConfig::default();

        // Clean white page with dark text lines near margin must NOT be trimmed.
        let (w, h) = (256_usize, 180_usize);
        let mut clean = vec![248_u8; w * h];
        for y in 40..88 {
            for x in [16_usize, 17, 26, 27, 36, 37] {
                clean[y * w + x] = 18;
            }
        }
        let clean_img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Gray8, clean, None)?;
        assert_eq!(detect_dark_margin_bounds(&clean_img, &cfg, &cancel)?, None);

        // White page with 12% dark left book-spine gutter (~30px) and 6% dark bottom border (~11px).
        let mut guttered = vec![244_u8; w * h];
        for y in 0..h {
            for x in 0..30 {
                guttered[y * w + x] = 28;
            }
        }
        for y in (h - 11)..h {
            for x in 0..w {
                guttered[y * w + x] = 30;
            }
        }
        // Keep interior dark text lines intact inside paper area.
        for row in [45_usize, 75, 105] {
            for x in 56..210 {
                guttered[row * w + x] = 20;
            }
        }
        let gutter_img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Gray8, guttered, None)?;
        let bounds = detect_dark_margin_bounds(&gutter_img, &cfg, &cancel)?
            .ok_or_else(|| DocIntelError::invalid_input("NO_GUTTER", "expected gutter trim"))?;
        assert!(bounds.x0 >= 0.09 && bounds.x0 <= 0.14, "x0={}", bounds.x0);
        assert!(bounds.y1 <= 0.96, "y1={}", bounds.y1);

        let cropped = crop_image_to_bounds(&gutter_img, &bounds, &cancel)?;
        // Outer left edge of cropped page should now be bright white paper!
        assert!(
            cropped.data[(cropped.height as usize / 2) * cropped.width as usize] > 200,
            "left gutter still present after crop"
        );
        Ok(())
    }

    #[test]
    fn camera_page_with_white_margins_and_shaded_interior_never_crops_or_shifts_right(
    ) -> DocIntelResult<()> {
        // Reproduces smartphone book photo padded inside white PDF margins on top/left/bottom
        // and dark desk strip on right, which previously inverted `paper_brighter = false`
        // and cropped ~18% off the left side of readable book paper.
        let cancel = CancelToken::new();
        let (w, h) = (320_usize, 440_usize);
        let mut gray = vec![252_u8; w * h];
        for y in 16..(h - 16) {
            for x in 14..w {
                if x >= w - 12 || y >= h - 22 {
                    gray[y * w + x] = 24;
                } else {
                    let xf = x as f32 / w as f32;
                    let paper = if xf < 0.28 {
                        205.0 - xf * 60.0
                    } else {
                        170.0 - (xf - 0.28) * 35.0
                    };
                    gray[y * w + x] = paper.round().clamp(115.0, 225.0) as u8;
                }
            }
        }
        let img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Gray8, gray, None)?;
        let det = detect_page_boundary(&img, &PageDetectConfig::default(), &cancel)?;
        assert!(
            det.is_full_frame_fallback && det.bounds.x0 == 0.0,
            "light-padded shaded book scan unexpectedly cropped: {:?}",
            det.bounds
        );
        Ok(())
    }

    #[test]
    fn zero_clip_border_ink_guard_protects_margin_text_and_edge_diagrams() -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let (w, h) = (320_usize, 440_usize);
        let mut gray = vec![246_u8; w * h];
        // Outer dark scanner rim (`< 12px` / `0.0375` L/R, `< 14px` / `0.0318` T/B) with
        // foreground margin header (`y=18..42`) and left margin callout strokes (`x=18..40`).
        for y in 0..h {
            for x in 0..w {
                if x < 12 || x >= w - 12 || y < 14 || y >= h - 14 {
                    gray[y * w + x] = 28;
                }
            }
        }
        // Paint crisp foreground header & left-margin callout/figure strokes right inside paper edge.
        for y in 18..42 {
            for x in 18..(w - 18) {
                gray[y * w + x] = if (x / 6) % 2 == 0 { 22 } else { 228 };
            }
        }
        for y in 40..(h - 40) {
            if y % 12 < 5 {
                for x in 18..40 {
                    gray[y * w + x] = if (x + y) % 3 == 0 { 20 } else { 220 };
                }
            }
        }
        let img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Gray8, gray, None)?;
        let gutter = detect_dark_margin_bounds(&img, &PageDetectConfig::default(), &cancel)?;
        if let Some(b) = gutter {
            assert!(
                b.x0 <= 18.0 / w as f32 && b.y0 <= 18.0 / h as f32,
                "gutter guard clipped foreground margin strokes: {b:?}"
            );
        }

        let det = detect_page_boundary(&img, &PageDetectConfig::default(), &cancel)?;
        if !det.is_full_frame_fallback {
            assert!(
                det.bounds.x0 <= 18.0 / w as f32 && det.bounds.y0 <= 18.0 / h as f32,
                "page boundary cropped edge text/diagram strokes: {:?}",
                det.bounds
            );
        }
        Ok(())
    }

    #[test]
    fn stage_21_2_1_photocopy_cut_bars_painted_white_preserving_header_and_footer(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        // Use a realistic A4-like vertical page height (`800px`) where:
        // - top 3% = rows `0..24`, `< 1.2%` = `< 9.6px` (so 5px bar is within `< 1.2%`)
        // - bottom 3% = rows `776..800`
        let (w, h) = (600_usize, 800_usize);
        let mut rgb = vec![248_u8; w * h * 3];

        // 1. Top photocopy cut-bar at rows `4..8` (5px < 9.6px, width 420/600 = 70% > 40%),
        //    bordered by white margins at rows `0..3` and `9..13`.
        for y in 4..=8 {
            for x in 90..510 {
                let off = (y * w + x) * 3;
                rgb[off] = 24;
                rgb[off + 1] = 24;
                rgb[off + 2] = 26;
            }
        }

        // 2. Running header inside top 3% band below whitespace at rows `14..22` (discrete letters).
        for y in 14..=22 {
            for x in 70..320 {
                if (x % 9) < 4 {
                    let off = (y * w + x) * 3;
                    rgb[off] = 20;
                    rgb[off + 1] = 20;
                    rgb[off + 2] = 22;
                }
            }
        }

        // 3. Running footer inside bottom 3% band at rows `778..786`.
        for y in 778..=786 {
            for x in 80..360 {
                if (x % 10) < 4 {
                    let off = (y * w + x) * 3;
                    rgb[off] = 18;
                    rgb[off + 1] = 18;
                    rgb[off + 2] = 20;
                }
            }
        }

        // 4. Bottom photocopy cut-bar at rows `792..796` (5px < 9.6px, width 380/600 = 63% > 40%).
        for y in 792..=796 {
            for x in 100..480 {
                let off = (y * w + x) * 3;
                rgb[off] = 28;
                rgb[off + 1] = 28;
                rgb[off + 2] = 30;
            }
        }

        let scan = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let full_bounds = NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?;
        let full_crop = crop_image_to_bounds(&scan, &full_bounds, &cancel)?;

        // Both top and bottom photocopy cut-bars must be painted `#FFFFFF` `[255, 255, 255]`.
        let top_bar_px = &full_crop.data[(6 * w + 280) * 3..(6 * w + 280) * 3 + 3];
        let bot_bar_px = &full_crop.data[(794 * w + 280) * 3..(794 * w + 280) * 3 + 3];
        assert_eq!(
            top_bar_px,
            &[255, 255, 255],
            "top photocopy cut-bar must be painted #FFFFFF"
        );
        assert_eq!(
            bot_bar_px,
            &[255, 255, 255],
            "bottom photocopy cut-bar must be painted #FFFFFF"
        );

        // Header & footer discrete dark glyphs inside top 3% & bottom 3% remain unclipped!
        let header_ink = full_crop.data[(18 * w + 72) * 3];
        let footer_ink = full_crop.data[(782 * w + 82) * 3];
        assert!(
            header_ink < 35,
            "header text inside top 3% clipped: {header_ink}"
        );
        assert!(
            footer_ink < 35,
            "footer text inside bottom 3% clipped: {footer_ink}"
        );
        Ok(())
    }

    #[test]
    fn stage_28_2_1_outer_corner_wedges_flood_fill_clean_white_and_preserve_interior(
    ) -> DocIntelResult<()> {
        let cancel = CancelToken::new();
        let (w, h) = (500_usize, 700_usize);
        let mut rgb = vec![250_u8; w * h * 3];

        // 1. Top-left triangular dark scanner wedge extending up to ~7% (inside 12% margin).
        for y in 0..46 {
            for x in 0..(46 - y) {
                let off = (y * w + x) * 3;
                rgb[off] = 65;
                rgb[off + 1] = 75;
                rgb[off + 2] = 90;
            }
        }
        // 2. Bottom-right dark desk/table wedge (x >= 320, y >= 672 -> within bottom 12% margin).
        for y in 672..h {
            for x in 320..w {
                let off = (y * w + x) * 3;
                rgb[off] = 110;
                rgb[off + 1] = 88;
                rgb[off + 2] = 70;
            }
        }
        // 3. Centered interior text inside `[0.12..0.88]` plus a rim-connected line reaching x=200.
        for y in 180..200 {
            for x in 120..360 {
                let off = (y * w + x) * 3;
                rgb[off] = 20;
                rgb[off + 1] = 20;
                rgb[off + 2] = 20;
            }
        }
        for y in 2..=120 {
            for x in 90..95 {
                let off = (y * w + x) * 3;
                rgb[off] = 22;
                rgb[off + 1] = 22;
                rgb[off + 2] = 22;
            }
        }
        // Centered small footer separated from bottom rim by > 16px (at y=676..682? keep y=665..673 outside rim_tol).
        for y in 660..668 {
            for x in 240..260 {
                let off = (y * w + x) * 3;
                rgb[off] = 18;
                rgb[off + 1] = 18;
                rgb[off + 2] = 18;
            }
        }

        let mut img = ImageBuffer::new(w as u32, h as u32, PixelFormat::Rgb8, rgb, None)?;
        let cleaned = clean_outer_corner_wedges(&mut img, &cancel)?;
        assert!(cleaned > 2000, "expected corner wedges painted: {cleaned}");

        // Top-left & bottom-right corners must be pure #FFFFFF.
        for (px, py) in [(4usize, 4usize), (15, 10), (495, 695), (340, 685)] {
            let off = (py * w + px) * 3;
            assert_eq!(
                &img.data[off..off + 3],
                &[255, 255, 255],
                "corner ({px},{py}) must be pure #FFFFFF"
            );
        }
        // Interior text & rim-touching interior stroke `[0.12..0.88]` remain preserved.
        let inner_off = (190 * w + 180) * 3;
        assert!(img.data[inner_off] < 35, "interior ink was erased");
        let bridge_off = (50 * w + 92) * 3;
        assert!(
            img.data[bridge_off] < 35,
            "border-connected interior ink reaching [0.12..0.88] must be preserved"
        );
        let footer_off = (664 * w + 250) * 3;
        assert!(
            img.data[footer_off] < 35,
            "centered non-rim footer ink must be preserved"
        );
        Ok(())
    }
}

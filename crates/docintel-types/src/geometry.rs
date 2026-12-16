//! Normalized geometry, calibrated confidence scores, and recovery provenance.

use serde::{Deserialize, Serialize};

use crate::error::{DocIntelError, DocIntelResult};

/// Normalized page bounding box with coordinates in `0.0..=1.0` (`x0 <= x1`, `y0 <= y1`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedBBox {
    /// Left edge (`0.0..=1.0`).
    pub x0: f32,
    /// Top edge (`0.0..=1.0`).
    pub y0: f32,
    /// Right edge (`0.0..=1.0`).
    pub x1: f32,
    /// Bottom edge (`0.0..=1.0`).
    pub y1: f32,
}

impl NormalizedBBox {
    /// Validates and constructs a normalized bounding box.
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> DocIntelResult<Self> {
        let coords = [x0, y0, x1, y1];
        if coords
            .iter()
            .any(|v| !v.is_finite() || *v < 0.0 || *v > 1.0)
        {
            return Err(DocIntelError::invalid_input(
                "BBOX_OUT_OF_RANGE",
                "bounding box coordinates must be finite and within 0.0..=1.0",
            ));
        }
        if x0 > x1 || y0 > y1 {
            return Err(DocIntelError::invalid_input(
                "BBOX_INVERTED",
                "bounding box requires x0 <= x1 and y0 <= y1",
            ));
        }
        Ok(Self { x0, y0, x1, y1 })
    }

    /// Returns normalized box width.
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }

    /// Returns normalized box height.
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }

    /// Returns normalized area (`width * height`).
    pub fn area(&self) -> f32 {
        self.width() * self.height()
    }

    /// Computes Intersection-over-Union (`0.0..=1.0`) with another box.
    pub fn iou(&self, other: &Self) -> f32 {
        let ix0 = self.x0.max(other.x0);
        let iy0 = self.y0.max(other.y0);
        let ix1 = self.x1.min(other.x1);
        let iy1 = self.y1.min(other.y1);
        let inter_w = (ix1 - ix0).max(0.0);
        let inter_h = (iy1 - iy0).max(0.0);
        let inter = inter_w * inter_h;
        let union = self.area() + other.area() - inter;
        if union <= 0.0 {
            0.0
        } else {
            inter / union
        }
    }
}

/// Calibrated confidence score strictly bounded in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Confidence(f32);

impl Confidence {
    /// Validates and constructs a [`Confidence`] value in `0.0..=1.0`.
    pub fn new(value: f32) -> DocIntelResult<Self> {
        if !value.is_finite() || !(0.0..=1.0).contains(&value) {
            return Err(DocIntelError::invalid_input(
                "CONFIDENCE_OUT_OF_RANGE",
                "confidence must be finite and within 0.0..=1.0",
            ));
        }
        Ok(Self(value))
    }

    /// Returns the underlying `f32` value.
    pub const fn value(self) -> f32 {
        self.0
    }

    /// Returns `true` when confidence falls below the supplied uncertainty threshold.
    pub fn is_uncertain(self, threshold: f32) -> bool {
        self.0 < threshold
    }
}

/// Distinguishes directly recovered information from inferred layout/typography (Stage 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provenance {
    /// Extracted directly from embedded digital PDF text/objects.
    RecoveredDirect,
    /// Recognized via local OCR from raster/scanned page content.
    RecoveredOcr,
    /// Structure/reading order inferred by local layout analysis.
    InferredLayout,
    /// Font family/size/style estimated when exact font metadata was absent.
    InferredTypography,
}

impl Provenance {
    /// Returns `true` if this provenance represents inferred rather than directly recovered data.
    pub const fn is_inferred(self) -> bool {
        matches!(self, Self::InferredLayout | Self::InferredTypography)
    }
}

/// Normalized 2D point (`0.0..=1.0`, top-left origin) on a page raster or frame.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormalizedPoint2f {
    /// Horizontal normalized coordinate (`0.0` = left, `1.0` = right).
    pub x: f32,
    /// Vertical normalized coordinate (`0.0` = top, `1.0` = bottom).
    pub y: f32,
}

impl NormalizedPoint2f {
    /// Validates and constructs a normalized point within `0.0..=1.0`.
    pub fn new(x: f32, y: f32) -> DocIntelResult<Self> {
        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(DocIntelError::invalid_input(
                "POINT_OUT_OF_RANGE",
                "normalized point coordinates must be finite and within 0.0..=1.0",
            ));
        }
        Ok(Self { x, y })
    }
}

/// Row-major `3x3` projective / affine coordinate transformation matrix in `f64` precision.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjectiveMatrix3x3 {
    /// Row-major entries `[m00, m01, m02, m10, m11, m12, m20, m21, m22]`.
    pub entries: [f64; 9],
}

impl Default for ProjectiveMatrix3x3 {
    fn default() -> Self {
        Self::identity()
    }
}

impl ProjectiveMatrix3x3 {
    /// Identity projective matrix.
    #[must_use]
    pub const fn identity() -> Self {
        Self {
            entries: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        }
    }

    /// Pure 2D affine scale-and-translate matrix `(sx * x + tx, sy * y + ty)`.
    #[must_use]
    pub const fn from_scale_translate(sx: f64, sy: f64, tx: f64, ty: f64) -> Self {
        Self {
            entries: [sx, 0.0, tx, 0.0, sy, ty, 0.0, 0.0, 1.0],
        }
    }

    /// Applies projective mapping `(x, y) -> (x', y')`.
    #[inline]
    #[must_use]
    pub fn transform_point(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let m = &self.entries;
        let denom = m[6] * x + m[7] * y + m[8];
        if !denom.is_finite() || denom.abs() <= 1e-12 {
            return None;
        }
        let nx = (m[0] * x + m[1] * y + m[2]) / denom;
        let ny = (m[3] * x + m[4] * y + m[5]) / denom;
        if nx.is_finite() && ny.is_finite() {
            Some((nx, ny))
        } else {
            None
        }
    }

    /// Multiplies `self * rhs` (applies `rhs` first, then `self`).
    #[must_use]
    pub fn multiply(&self, rhs: &Self) -> Self {
        let a = &self.entries;
        let b = &rhs.entries;
        let mut out = [0.0_f64; 9];
        for r in 0..3 {
            for c in 0..3 {
                out[r * 3 + c] =
                    a[r * 3] * b[c] + a[r * 3 + 1] * b[3 + c] + a[r * 3 + 2] * b[6 + c];
            }
        }
        Self { entries: out }
    }

    /// Computes exact adjugate inverse `M^-1` normalized so `m22` stays well-conditioned.
    #[must_use]
    pub fn invert(&self) -> Option<Self> {
        let m = &self.entries;
        let c00 = m[4] * m[8] - m[5] * m[7];
        let c01 = -(m[3] * m[8] - m[5] * m[6]);
        let c02 = m[3] * m[7] - m[4] * m[6];

        let c10 = -(m[1] * m[8] - m[2] * m[7]);
        let c11 = m[0] * m[8] - m[2] * m[6];
        let c12 = -(m[0] * m[7] - m[1] * m[6]);

        let c20 = m[1] * m[5] - m[2] * m[4];
        let c21 = -(m[0] * m[5] - m[2] * m[3]);
        let c22 = m[0] * m[4] - m[1] * m[3];

        let det = m[0] * c00 + m[1] * c01 + m[2] * c02;
        if !det.is_finite() || det.abs() <= 1e-15 {
            return None;
        }
        let inv_det = 1.0 / det;
        let mut inv = [
            c00 * inv_det,
            c10 * inv_det,
            c20 * inv_det,
            c01 * inv_det,
            c11 * inv_det,
            c21 * inv_det,
            c02 * inv_det,
            c12 * inv_det,
            c22 * inv_det,
        ];
        if inv[8].abs() > 1e-12 && inv[8].is_finite() {
            let s = inv[8];
            for v in &mut inv {
                *v /= s;
            }
        }
        Some(Self { entries: inv })
    }
}

/// Complete reversible geometric mapping between:
/// 1. Raw input scan (`source_width_px × source_height_px`),
/// 2. Unified upright **post-deskew, pre-crop** canonical space (`post_deskew_width_px × post_deskew_height_px`), and
/// 3. Cropped / perspective-flattened OCR inference raster (`cropped_width_px × cropped_height_px`).
///
/// Guarantees sub-pixel (`< 2.0 px`) forward/inverse coordinate round-trip fidelity across
/// coarse `0°/90°/180°/270°` orientation, fine subpixel deskew, keystone homography, and dark-margin crops.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageGeometryTransform {
    /// Original unrotated source image width in pixels.
    pub source_width_px: u32,
    /// Original unrotated source image height in pixels.
    pub source_height_px: u32,
    /// Canonical post-deskew, pre-crop image width in pixels.
    pub post_deskew_width_px: u32,
    /// Canonical post-deskew, pre-crop image height in pixels.
    pub post_deskew_height_px: u32,
    /// Final cropped/flattened image width fed to OCR in pixels.
    pub cropped_width_px: u32,
    /// Final cropped/flattened image height fed to OCR in pixels.
    pub cropped_height_px: u32,
    /// Coarse clockwise orientation rotation applied (`0`, `90`, `180`, `270`).
    pub coarse_rotation_deg: u16,
    /// Estimated fine clockwise tilt angle (degrees); pixels rotated `-deskew_angle_deg`.
    pub deskew_angle_deg: f32,
    /// Tight axis-aligned crop bounds in post-deskew, pre-crop `[0..1]` space (`None` if uncropped).
    pub crop_bounds: Option<NormalizedBBox>,
    /// `true` if non-affine 4-point projective perspective rectification was applied.
    pub applied_perspective: bool,
    /// Projective matrix mapping cropped `[0..1]` -> post-deskew pre-crop `[0..1]`.
    pub crop_to_post_deskew_norm: ProjectiveMatrix3x3,
    /// Inverse projective matrix mapping post-deskew pre-crop `[0..1]` -> cropped `[0..1]`.
    pub post_deskew_to_crop_norm: ProjectiveMatrix3x3,
    /// Affine/projective matrix mapping post-deskew pre-crop `[0..1]` -> source `[0..1]`.
    pub post_deskew_to_source_norm: ProjectiveMatrix3x3,
    /// Inverse matrix mapping source `[0..1]` -> post-deskew pre-crop `[0..1]`.
    pub source_to_post_deskew_norm: ProjectiveMatrix3x3,
}

impl PageGeometryTransform {
    /// Builds an identity transform for an untransformed `width_px × height_px` frame.
    #[must_use]
    pub const fn identity(width_px: u32, height_px: u32) -> Self {
        let id = ProjectiveMatrix3x3::identity();
        Self {
            source_width_px: width_px,
            source_height_px: height_px,
            post_deskew_width_px: width_px,
            post_deskew_height_px: height_px,
            cropped_width_px: width_px,
            cropped_height_px: height_px,
            coarse_rotation_deg: 0,
            deskew_angle_deg: 0.0,
            crop_bounds: None,
            applied_perspective: false,
            crop_to_post_deskew_norm: id,
            post_deskew_to_crop_norm: id,
            post_deskew_to_source_norm: id,
            source_to_post_deskew_norm: id,
        }
    }

    /// Composes `crop -> source` matrix (`post_deskew_to_source_norm * crop_to_post_deskew_norm`).
    #[must_use]
    pub fn crop_to_source_norm(&self) -> ProjectiveMatrix3x3 {
        self.post_deskew_to_source_norm
            .multiply(&self.crop_to_post_deskew_norm)
    }

    /// Composes `source -> crop` matrix (`post_deskew_to_crop_norm * source_to_post_deskew_norm`).
    #[must_use]
    pub fn source_to_crop_norm(&self) -> ProjectiveMatrix3x3 {
        self.post_deskew_to_crop_norm
            .multiply(&self.source_to_post_deskew_norm)
    }

    /// Maps an axis-aligned [`NormalizedBBox`] via a projective matrix, clamping cleanly to `[0..1]`.
    pub fn map_bbox_with_matrix(
        bbox: NormalizedBBox,
        matrix: &ProjectiveMatrix3x3,
    ) -> DocIntelResult<NormalizedBBox> {
        let corners = [
            (f64::from(bbox.x0), f64::from(bbox.y0)),
            (f64::from(bbox.x1), f64::from(bbox.y0)),
            (f64::from(bbox.x1), f64::from(bbox.y1)),
            (f64::from(bbox.x0), f64::from(bbox.y1)),
        ];
        let mut x0 = 1.0_f64;
        let mut y0 = 1.0_f64;
        let mut x1 = 0.0_f64;
        let mut y1 = 0.0_f64;
        let mut mapped_any = false;
        for (px, py) in corners {
            if let Some((mx, my)) = matrix.transform_point(px, py) {
                x0 = x0.min(mx);
                y0 = y0.min(my);
                x1 = x1.max(mx);
                y1 = y1.max(my);
                mapped_any = true;
            }
        }
        if !mapped_any {
            return Ok(bbox);
        }
        let cx0 = (x0 as f32).clamp(0.0, 0.9999);
        let cy0 = (y0 as f32).clamp(0.0, 0.9999);
        let cx1 = (x1 as f32).clamp((cx0 + 1e-4).min(1.0), 1.0);
        let cy1 = (y1 as f32).clamp((cy0 + 1e-4).min(1.0), 1.0);
        NormalizedBBox::new(cx0, cy0, cx1, cy1)
    }

    /// Maps a bounding box from cropped OCR raster space into the unified post-deskew, pre-crop space.
    pub fn map_bbox_crop_to_post_deskew(
        &self,
        bbox: NormalizedBBox,
    ) -> DocIntelResult<NormalizedBBox> {
        Self::map_bbox_with_matrix(bbox, &self.crop_to_post_deskew_norm)
    }

    /// Maps a bounding box from post-deskew, pre-crop space back into cropped OCR raster space.
    pub fn map_bbox_post_deskew_to_crop(
        &self,
        bbox: NormalizedBBox,
    ) -> DocIntelResult<NormalizedBBox> {
        Self::map_bbox_with_matrix(bbox, &self.post_deskew_to_crop_norm)
    }

    /// Maps a bounding box from post-deskew, pre-crop space into unrotated source scan space.
    pub fn map_bbox_post_deskew_to_source(
        &self,
        bbox: NormalizedBBox,
    ) -> DocIntelResult<NormalizedBBox> {
        Self::map_bbox_with_matrix(bbox, &self.post_deskew_to_source_norm)
    }

    /// Maps a bounding box from cropped OCR raster space directly into unrotated source scan space.
    pub fn map_bbox_crop_to_source(&self, bbox: NormalizedBBox) -> DocIntelResult<NormalizedBBox> {
        let m = self.crop_to_source_norm();
        Self::map_bbox_with_matrix(bbox, &m)
    }

    /// Maps a bounding box from unrotated source scan space into unified post-deskew, pre-crop space.
    pub fn map_bbox_source_to_post_deskew(
        &self,
        bbox: NormalizedBBox,
    ) -> DocIntelResult<NormalizedBBox> {
        Self::map_bbox_with_matrix(bbox, &self.source_to_post_deskew_norm)
    }

    /// Maps normalized 4-corner polygon vertices `[Point2f; 4]` using `matrix`.
    #[must_use]
    pub fn map_quad_with_matrix(
        quad: [NormalizedPoint2f; 4],
        matrix: &ProjectiveMatrix3x3,
    ) -> [NormalizedPoint2f; 4] {
        let mut out = quad;
        for (idx, pt) in quad.iter().enumerate() {
            if let Some((nx, ny)) = matrix.transform_point(f64::from(pt.x), f64::from(pt.y)) {
                out[idx] = NormalizedPoint2f {
                    x: (nx as f32).clamp(0.0, 1.0),
                    y: (ny as f32).clamp(0.0, 1.0),
                };
            }
        }
        out
    }

    /// Computes worst-case forward + inverse round-trip error in pixels across sampled interior
    /// coordinates (`0.1..0.9`) through both `crop <-> post_deskew` and `post_deskew <-> source`.
    #[must_use]
    pub fn round_trip_max_error_px(&self) -> f64 {
        let cw = f64::from(self.cropped_width_px.max(1));
        let ch = f64::from(self.cropped_height_px.max(1));
        let dw = f64::from(self.post_deskew_width_px.max(1));
        let dh = f64::from(self.post_deskew_height_px.max(1));
        let sw = f64::from(self.source_width_px.max(1));
        let sh = f64::from(self.source_height_px.max(1));

        let crop_to_src = self.crop_to_source_norm();
        let src_to_crop = self.source_to_crop_norm();
        let samples = [0.10_f64, 0.25, 0.50, 0.75, 0.90];
        let mut max_err = 0.0_f64;

        for &u in &samples {
            for &v in &samples {
                // 1. crop <-> post_deskew
                if let Some((du, dv)) = self.crop_to_post_deskew_norm.transform_point(u, v) {
                    if let Some((ru, rv)) = self.post_deskew_to_crop_norm.transform_point(du, dv) {
                        let ex = (ru - u) * cw;
                        let ey = (rv - v) * ch;
                        max_err = max_err.max(ex.hypot(ey));
                    } else {
                        max_err = max_err.max(cw.max(ch));
                    }
                }
                // 2. post_deskew <-> source
                if let Some((su, sv)) = self.post_deskew_to_source_norm.transform_point(u, v) {
                    if let Some((ru, rv)) = self.source_to_post_deskew_norm.transform_point(su, sv)
                    {
                        let ex = (ru - u) * dw;
                        let ey = (rv - v) * dh;
                        max_err = max_err.max(ex.hypot(ey));
                    } else {
                        max_err = max_err.max(dw.max(dh));
                    }
                }
                // 3. full crop -> source -> crop & source -> crop -> source
                if let Some((su, sv)) = crop_to_src.transform_point(u, v) {
                    if let Some((ru, rv)) = src_to_crop.transform_point(su, sv) {
                        let ex = (ru - u) * cw;
                        let ey = (rv - v) * ch;
                        max_err = max_err.max(ex.hypot(ey));
                    }
                }
                if let Some((cu, cv)) = src_to_crop.transform_point(u, v) {
                    if let Some((rsu, rsv)) = crop_to_src.transform_point(cu, cv) {
                        let ex = (rsu - u) * sw;
                        let ey = (rsv - v) * sh;
                        max_err = max_err.max(ex.hypot(ey));
                    }
                }
            }
        }
        max_err
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_bbox_validates_and_computes_iou() {
        let a = NormalizedBBox::new(0.0, 0.0, 0.5, 0.5);
        let b = NormalizedBBox::new(0.25, 0.0, 0.75, 0.5);
        assert!(a.is_ok() && b.is_ok());

        if let (Ok(box_a), Ok(box_b)) = (a, b) {
            assert!((box_a.area() - 0.25).abs() < 1e-6);
            // Intersection = 0.25 * 0.5 = 0.125; union = 0.25 + 0.25 - 0.125 = 0.375; IoU = 1/3
            assert!((box_a.iou(&box_b) - (1.0 / 3.0)).abs() < 1e-5);
            assert!((box_a.iou(&box_a) - 1.0).abs() < 1e-6);
        }

        assert!(NormalizedBBox::new(-0.1, 0.0, 0.5, 0.5).is_err());
        assert!(NormalizedBBox::new(0.0, 0.0, 1.1, 0.5).is_err());
        assert!(NormalizedBBox::new(0.6, 0.0, 0.5, 0.5).is_err());
        assert!(NormalizedBBox::new(f32::NAN, 0.0, 0.5, 0.5).is_err());
    }

    #[test]
    fn confidence_and_provenance_behave_accurately() {
        let low = Confidence::new(0.45);
        let high = Confidence::new(0.96);
        assert!(low.is_ok() && high.is_ok());
        if let (Ok(c_low), Ok(c_high)) = (low, high) {
            assert!(c_low.is_uncertain(0.75));
            assert!(!c_high.is_uncertain(0.75));
            assert!((c_high.value() - 0.96).abs() < 1e-6);
        }

        assert!(Confidence::new(-0.01).is_err());
        assert!(Confidence::new(1.01).is_err());
        assert!(Confidence::new(f32::INFINITY).is_err());

        assert!(!Provenance::RecoveredDirect.is_inferred());
        assert!(!Provenance::RecoveredOcr.is_inferred());
        assert!(Provenance::InferredLayout.is_inferred());
        assert!(Provenance::InferredTypography.is_inferred());
    }

    #[test]
    fn projective_matrix_and_page_geometry_transform_round_trip_under_2px() -> DocIntelResult<()> {
        let crop_to_post = ProjectiveMatrix3x3::from_scale_translate(0.84, 0.90, 0.08, 0.05);
        let post_to_crop = crop_to_post
            .invert()
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "invert failed"))?;
        let post_to_src = ProjectiveMatrix3x3 {
            // Simulate 90 deg rotation + mild 2 deg deskew scale/shear
            entries: [0.0, 1.0, 0.0, -1.0, 0.0, 1.0, 0.0, 0.0, 1.0],
        };
        let src_to_post = post_to_src
            .invert()
            .ok_or_else(|| DocIntelError::invalid_input("TEST", "invert src failed"))?;

        let xform = PageGeometryTransform {
            source_width_px: 1240,
            source_height_px: 1754,
            post_deskew_width_px: 1754,
            post_deskew_height_px: 1240,
            cropped_width_px: 1473,
            cropped_height_px: 1116,
            coarse_rotation_deg: 90,
            deskew_angle_deg: 2.0,
            crop_bounds: Some(NormalizedBBox::new(0.08, 0.05, 0.92, 0.95)?),
            applied_perspective: false,
            crop_to_post_deskew_norm: crop_to_post,
            post_deskew_to_crop_norm: post_to_crop,
            post_deskew_to_source_norm: post_to_src,
            source_to_post_deskew_norm: src_to_post,
        };
        assert!(
            xform.round_trip_max_error_px() < 0.01,
            "round-trip error too large: {}",
            xform.round_trip_max_error_px()
        );
        let sample = NormalizedBBox::new(0.10, 0.20, 0.80, 0.30)?;
        let post = xform.map_bbox_crop_to_post_deskew(sample)?;
        let src = xform.map_bbox_post_deskew_to_source(post)?;
        let back_post = xform.map_bbox_source_to_post_deskew(src)?;
        let back_crop = xform.map_bbox_post_deskew_to_crop(back_post)?;
        assert!((back_crop.x0 - sample.x0).abs() < 1e-4);
        assert!((back_crop.y0 - sample.y0).abs() < 1e-4);
        assert!((back_crop.x1 - sample.x1).abs() < 1e-4);
        assert!((back_crop.y1 - sample.y1).abs() < 1e-4);
        Ok(())
    }
}

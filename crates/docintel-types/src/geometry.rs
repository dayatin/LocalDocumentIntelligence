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
}

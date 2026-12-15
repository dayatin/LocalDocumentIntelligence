//! Core image buffer, format, EXIF orientation, and metadata types for `docintel-image` (`REQ-IMG-001`).

use docintel_types::{DocIntelError, DocIntelResult};
use image::metadata::Orientation;
use image::ImageFormat;

/// Image container formats supported cleanly offline by the pure-Rust decoder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormatKind {
    /// Lossless PNG.
    Png,
    /// ISO JPEG / JFIF.
    Jpeg,
    /// Baseline / LZW / PackBits / multi-page TIFF.
    Tiff,
    /// Lossy / lossless WebP.
    WebP,
    /// Uncompressed / RLE Windows BMP.
    Bmp,
}

impl ImageFormatKind {
    /// Maps an `image::ImageFormat` into a supported [`ImageFormatKind`].
    pub const fn from_image_format(fmt: ImageFormat) -> Option<Self> {
        match fmt {
            ImageFormat::Png => Some(Self::Png),
            ImageFormat::Jpeg => Some(Self::Jpeg),
            ImageFormat::Tiff => Some(Self::Tiff),
            ImageFormat::WebP => Some(Self::WebP),
            ImageFormat::Bmp => Some(Self::Bmp),
            _ => None,
        }
    }

    /// Canonical lowercase extension without leading dot.
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Tiff => "tiff",
            Self::WebP => "webp",
            Self::Bmp => "bmp",
        }
    }
}

/// Memory layout of pixel channels inside [`ImageBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// 4 channels per pixel: Red, Green, Blue, Alpha (`u8`).
    Rgba8,
    /// 3 channels per pixel: Red, Green, Blue (`u8`).
    Rgb8,
    /// 1 luminance channel per pixel (`u8`).
    Gray8,
}

impl PixelFormat {
    /// Byte stride per pixel.
    pub const fn channels(self) -> usize {
        match self {
            Self::Rgba8 => 4,
            Self::Rgb8 => 3,
            Self::Gray8 => 1,
        }
    }
}

/// Canonical EXIF orientation tag values (`1..=8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExifOrientationTag {
    /// Tag 1: Upright normal orientation.
    TopLeft = 1,
    /// Tag 2: Mirrored horizontally.
    TopRight = 2,
    /// Tag 3: Rotated 180 degrees.
    BottomRight = 3,
    /// Tag 4: Mirrored vertically.
    BottomLeft = 4,
    /// Tag 5: Mirrored horizontally then rotated 270° CW (transposed).
    LeftTop = 5,
    /// Tag 6: Rotated 90° CW in display (pixel stream stored 270° CW).
    RightTop = 6,
    /// Tag 7: Mirrored horizontally then rotated 90° CW (transverse).
    RightBottom = 7,
    /// Tag 8: Rotated 270° CW in display (pixel stream stored 90° CW).
    LeftBottom = 8,
}

impl ExifOrientationTag {
    /// Converts a raw EXIF integer tag (`1..=8`) into [`ExifOrientationTag`].
    pub const fn from_u8(tag: u8) -> Option<Self> {
        match tag {
            1 => Some(Self::TopLeft),
            2 => Some(Self::TopRight),
            3 => Some(Self::BottomRight),
            4 => Some(Self::BottomLeft),
            5 => Some(Self::LeftTop),
            6 => Some(Self::RightTop),
            7 => Some(Self::RightBottom),
            8 => Some(Self::LeftBottom),
            _ => None,
        }
    }

    /// Maps an `image::metadata::Orientation` to [`ExifOrientationTag`].
    pub const fn from_image_orientation(orient: Orientation) -> Self {
        match orient {
            Orientation::NoTransforms => Self::TopLeft,
            Orientation::FlipHorizontal => Self::TopRight,
            Orientation::Rotate180 => Self::BottomRight,
            Orientation::FlipVertical => Self::BottomLeft,
            Orientation::Rotate90FlipH => Self::LeftTop,
            Orientation::Rotate90 => Self::RightTop,
            Orientation::Rotate270FlipH => Self::RightBottom,
            Orientation::Rotate270 => Self::LeftBottom,
        }
    }

    /// Maps into `image::metadata::Orientation`.
    pub const fn to_image_orientation(self) -> Orientation {
        match self {
            Self::TopLeft => Orientation::NoTransforms,
            Self::TopRight => Orientation::FlipHorizontal,
            Self::BottomRight => Orientation::Rotate180,
            Self::BottomLeft => Orientation::FlipVertical,
            Self::LeftTop => Orientation::Rotate90FlipH,
            Self::RightTop => Orientation::Rotate90,
            Self::RightBottom => Orientation::Rotate270FlipH,
            Self::LeftBottom => Orientation::Rotate270,
        }
    }

    /// Returns `true` when normalizing EXIF orientation swaps width and height (`5..=8`).
    pub const fn swaps_axes(self) -> bool {
        matches!(
            self,
            Self::LeftTop | Self::RightTop | Self::RightBottom | Self::LeftBottom
        )
    }
}

/// Pre-decode header metadata inspected prior to allocating pixel memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageHeaderInfo {
    /// Detected container format.
    pub format: ImageFormatKind,
    /// Stored container pixel width prior to EXIF rotation.
    pub raw_width: u32,
    /// Stored container pixel height prior to EXIF rotation.
    pub raw_height: u32,
    /// Display width after EXIF orientation normalization.
    pub oriented_width: u32,
    /// Display height after EXIF orientation normalization.
    pub oriented_height: u32,
    /// Human-readable color model tag reported by codec header.
    pub color_type_label: String,
    /// Parsed EXIF orientation tag (`TopLeft` when absent).
    pub exif_orientation: ExifOrientationTag,
    /// Whether an embedded ICC color profile was detected.
    pub has_icc_profile: bool,
    /// Byte length of embedded ICC profile (`0` when absent).
    pub icc_profile_bytes: usize,
}

/// Validated, upright image pixel buffer shared across Stage 3/4/5 pipelines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageBuffer {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Pixel channel packing format.
    pub format: PixelFormat,
    /// Tightly packed row-major pixels (`width * height * format.channels()` bytes).
    pub data: Vec<u8>,
    /// Optional container header provenance from decode.
    pub header: Option<ImageHeaderInfo>,
}

impl ImageBuffer {
    /// Validates geometry/buffer invariants and constructs an [`ImageBuffer`].
    pub fn new(
        width: u32,
        height: u32,
        format: PixelFormat,
        data: Vec<u8>,
        header: Option<ImageHeaderInfo>,
    ) -> DocIntelResult<Self> {
        if width == 0 || height == 0 {
            return Err(DocIntelError::invalid_input(
                "IMAGE_ZERO_DIMENSION",
                "image buffer width and height must be non-zero",
            ));
        }
        let expected_len = usize::try_from(width)
            .ok()
            .and_then(|w| w.checked_mul(usize::try_from(height).ok()?))
            .and_then(|px| px.checked_mul(format.channels()))
            .ok_or_else(|| {
                DocIntelError::limit_exceeded("max_image_buffer_bytes", u64::MAX, u64::MAX - 1)
            })?;
        if data.len() != expected_len {
            return Err(DocIntelError::invalid_input(
                "IMAGE_BUFFER_LEN_MISMATCH",
                format!(
                    "expected {} pixel bytes for {}x{} {:?}, got {}",
                    expected_len,
                    width,
                    height,
                    format,
                    data.len()
                ),
            ));
        }
        Ok(Self {
            width,
            height,
            format,
            data,
            header,
        })
    }

    /// Converts pixel buffer cleanly into tightly packed RGBA8888 bytes.
    pub fn to_rgba8(&self) -> Vec<u8> {
        match self.format {
            PixelFormat::Rgba8 => self.data.clone(),
            PixelFormat::Rgb8 => {
                let mut out = Vec::with_capacity((self.data.len() / 3) * 4);
                for px in self.data.chunks_exact(3) {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                out
            }
            PixelFormat::Gray8 => {
                let mut out = Vec::with_capacity(self.data.len() * 4);
                for &g in &self.data {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
        }
    }

    /// Converts pixel buffer cleanly into tightly packed RGB888 bytes.
    pub fn to_rgb8(&self) -> Vec<u8> {
        match self.format {
            PixelFormat::Rgb8 => self.data.clone(),
            PixelFormat::Rgba8 => {
                let mut out = Vec::with_capacity((self.data.len() / 4) * 3);
                for px in self.data.chunks_exact(4) {
                    out.extend_from_slice(&[px[0], px[1], px[2]]);
                }
                out
            }
            PixelFormat::Gray8 => {
                let mut out = Vec::with_capacity(self.data.len() * 3);
                for &g in &self.data {
                    out.extend_from_slice(&[g, g, g]);
                }
                out
            }
        }
    }

    /// Converts pixel buffer cleanly into BT.601 luma Gray8 bytes.
    pub fn to_gray8(&self) -> Vec<u8> {
        match self.format {
            PixelFormat::Gray8 => self.data.clone(),
            PixelFormat::Rgb8 => self
                .data
                .chunks_exact(3)
                .map(|px| luma_bt601(px[0], px[1], px[2]))
                .collect(),
            PixelFormat::Rgba8 => self
                .data
                .chunks_exact(4)
                .map(|px| luma_bt601(px[0], px[1], px[2]))
                .collect(),
        }
    }
}

#[inline]
fn luma_bt601(r: u8, g: u8, b: u8) -> u8 {
    let acc = 299_u32 * u32::from(r) + 587_u32 * u32::from(g) + 114_u32 * u32::from(b) + 500_u32;
    (acc / 1_000_u32) as u8
}

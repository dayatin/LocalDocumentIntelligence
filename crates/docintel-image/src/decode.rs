//! Bomb-hardened pure-Rust multi-format decoder (`PNG`, `JPEG`, `TIFF`, `WebP`)
//! with pre-allocation `ResourceLimits` enforcement and EXIF orientation normalization
//! (`REQ-IMG-001`, `REQ-SEC-007`).

use std::fs;
use std::io::Cursor;
use std::path::Path;

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, ResourceLimits};
use image::{DynamicImage, ImageDecoder, ImageReader, Limits};

use crate::types::{
    ExifOrientationTag, ImageBuffer, ImageFormatKind, ImageHeaderInfo, PixelFormat,
};

/// Options controlling local image decoding and preprocessing normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageDecodeOptions {
    /// Target pixel channel format in the output [`ImageBuffer`].
    pub target_format: PixelFormat,
    /// When `true`, rotates/flips pixels to upright physical orientation using EXIF tags `1..=8`.
    pub normalize_exif: bool,
    /// Optional compressed input byte cap (`None` falls back to `limits.max_pdf_file_bytes`).
    pub max_compressed_bytes: Option<u64>,
}

impl Default for ImageDecodeOptions {
    fn default() -> Self {
        Self {
            target_format: PixelFormat::Rgba8,
            normalize_exif: true,
            max_compressed_bytes: None,
        }
    }
}

/// Primary pure-Rust offline image decoder adhering to `0.2.3` `ResourceLimits` & `CancelToken`.
#[derive(Debug, Clone, Default)]
pub struct PureRustImageDecoder;

impl PureRustImageDecoder {
    /// Decodes an image file from disk with bounded pre-flight size, header, and EXIF checks.
    pub fn decode(
        &self,
        path: &Path,
        limits: &ResourceLimits,
        cancel: &CancelToken,
    ) -> DocIntelResult<ImageBuffer> {
        decode_image_from_file(path, &ImageDecodeOptions::default(), limits, cancel)
    }

    /// Inspects image header metadata without decoding full pixel planes.
    pub fn inspect_header(
        &self,
        bytes: &[u8],
        limits: &ResourceLimits,
    ) -> DocIntelResult<ImageHeaderInfo> {
        inspect_image_header(bytes, limits)
    }
}

/// Validates input byte size, container format, header dimensions, EXIF orientation, and ICC metadata
/// without allocating pixel decode buffers.
pub fn inspect_image_header(
    bytes: &[u8],
    limits: &ResourceLimits,
) -> DocIntelResult<ImageHeaderInfo> {
    let (_decoder, header) =
        prepare_validated_decoder(bytes, true, limits.max_pdf_file_bytes, limits)?;
    Ok(header)
}

/// Decodes raw image bytes (`PNG`, `JPEG`, `TIFF`, `WebP`) with pre-flight bomb guards,
/// cooperative cancellation, and optional EXIF orientation normalization.
pub fn decode_image_from_bytes(
    bytes: &[u8],
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("image_decode_start")?;
    let max_bytes = options
        .max_compressed_bytes
        .unwrap_or(limits.max_pdf_file_bytes);
    let (decoder, header) =
        prepare_validated_decoder(bytes, options.normalize_exif, max_bytes, limits)?;

    cancel.check("image_decode_pixels")?;
    let mut dyn_img = DynamicImage::from_decoder(decoder).map_err(map_image_decode_error)?;
    cancel.check("image_decode_orient")?;

    if options.normalize_exif && header.exif_orientation != ExifOrientationTag::TopLeft {
        dyn_img.apply_orientation(header.exif_orientation.to_image_orientation());
    }

    let (final_w, final_h, raw_bytes) = match options.target_format {
        PixelFormat::Rgba8 => {
            let rgba = dyn_img.into_rgba8();
            (rgba.width(), rgba.height(), rgba.into_raw())
        }
        PixelFormat::Rgb8 => {
            let rgb = dyn_img.into_rgb8();
            (rgb.width(), rgb.height(), rgb.into_raw())
        }
        PixelFormat::Gray8 => {
            let luma = dyn_img.into_luma8();
            (luma.width(), luma.height(), luma.into_raw())
        }
    };

    limits.validate_image_dimensions(final_w, final_h)?;
    ImageBuffer::new(
        final_w,
        final_h,
        options.target_format,
        raw_bytes,
        Some(header),
    )
}

/// Reads and decodes a local image file after checking file size before reading bytes into RAM.
pub fn decode_image_from_file(
    path: &Path,
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("image_decode_stat")?;
    let max_bytes = options
        .max_compressed_bytes
        .unwrap_or(limits.max_pdf_file_bytes);
    let meta = fs::metadata(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("IMAGE_STAT_{:?}", err.kind()),
    })?;
    if meta.len() > max_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_image_file_bytes",
            meta.len(),
            max_bytes,
        ));
    }

    let bytes = fs::read(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("IMAGE_READ_{:?}", err.kind()),
    })?;
    decode_image_from_bytes(&bytes, options, limits, cancel)
}

/// Counts the number of image frames/pages in `bytes` (`1` for PNG/JPEG/BMP/WebP; `>= 1` for
/// multi-page TIFF containers) while enforcing `ResourceLimits` without allocating pixel buffers.
pub fn count_image_frames_from_bytes(bytes: &[u8], limits: &ResourceLimits) -> DocIntelResult<u32> {
    let header = inspect_image_header(bytes, limits)?;
    if header.format != ImageFormatKind::Tiff {
        return Ok(1);
    }

    let mut tiff_limits = tiff::decoder::Limits::default();
    tiff_limits.decoding_buffer_size =
        usize::try_from(limits.max_image_total_pixels.saturating_mul(8)).unwrap_or(usize::MAX);
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes))
        .map_err(|err| {
            DocIntelError::invalid_input(
                "MALFORMED_TIFF",
                format!("failed opening TIFF container: {err}"),
            )
        })?
        .with_limits(tiff_limits);

    let mut count = 1u32;
    let max_frames = limits.max_pdf_pages_per_batch.max(1);
    while decoder.more_images() {
        if count >= max_frames {
            return Err(DocIntelError::limit_exceeded(
                "max_image_frames",
                u64::from(count + 1),
                u64::from(max_frames),
            ));
        }
        decoder.next_image().map_err(|err| {
            DocIntelError::invalid_input(
                "MALFORMED_TIFF_IFD",
                format!("failed advancing to TIFF frame {count}: {err}"),
            )
        })?;
        count += 1;
    }
    Ok(count)
}

/// Decodes a single zero-based frame (`frame_index`) from single-image or multi-page TIFF bytes.
pub fn decode_image_frame_from_bytes(
    bytes: &[u8],
    frame_index: u32,
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("image_decode_frame_start")?;
    let max_bytes = options
        .max_compressed_bytes
        .unwrap_or(limits.max_pdf_file_bytes);
    let (_dec, header) =
        prepare_validated_decoder(bytes, options.normalize_exif, max_bytes, limits)?;

    if header.format != ImageFormatKind::Tiff {
        if frame_index != 0 {
            return Err(DocIntelError::invalid_input(
                "INVALID_FRAME_INDEX",
                format!("frame_index {frame_index} out of range for single-frame image"),
            ));
        }
        return decode_image_from_bytes(bytes, options, limits, cancel);
    }

    let mut tiff_limits = tiff::decoder::Limits::default();
    tiff_limits.decoding_buffer_size =
        usize::try_from(limits.max_image_total_pixels.saturating_mul(8)).unwrap_or(usize::MAX);
    let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes))
        .map_err(|err| {
            DocIntelError::invalid_input(
                "MALFORMED_TIFF",
                format!("failed opening TIFF container: {err}"),
            )
        })?
        .with_limits(tiff_limits);

    let target_idx = usize::try_from(frame_index).map_err(|_| {
        DocIntelError::invalid_input("INVALID_FRAME_INDEX", "TIFF frame index overflow")
    })?;
    if frame_index >= limits.max_pdf_pages_per_batch.max(1) {
        return Err(DocIntelError::limit_exceeded(
            "max_image_frames",
            u64::from(frame_index + 1),
            u64::from(limits.max_pdf_pages_per_batch.max(1)),
        ));
    }
    decoder.seek_to_image(target_idx).map_err(|err| {
        DocIntelError::invalid_input(
            "INVALID_FRAME_INDEX",
            format!("failed seeking to TIFF frame {frame_index}: {err}"),
        )
    })?;

    decode_current_tiff_frame(&mut decoder, options, limits, cancel)
}

/// Decodes all frames of a single-image or multi-page TIFF payload into upright [`ImageBuffer`]s.
pub fn decode_image_frames_from_bytes(
    bytes: &[u8],
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ImageBuffer>> {
    cancel.check("image_decode_frames_start")?;
    let total = count_image_frames_from_bytes(bytes, limits)?;
    if total == 1 {
        return Ok(vec![decode_image_from_bytes(
            bytes, options, limits, cancel,
        )?]);
    }
    let mut frames = Vec::with_capacity(usize::try_from(total).unwrap_or(1));
    for idx in 0..total {
        cancel.check("image_decode_frames_iter")?;
        frames.push(decode_image_frame_from_bytes(
            bytes, idx, options, limits, cancel,
        )?);
    }
    Ok(frames)
}

/// Reads a local image file (including multi-page TIFF) and decodes all frames under `ResourceLimits`.
pub fn decode_image_frames_from_file(
    path: &Path,
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<Vec<ImageBuffer>> {
    cancel.check("image_decode_frames_stat")?;
    let max_bytes = options
        .max_compressed_bytes
        .unwrap_or(limits.max_pdf_file_bytes);
    let meta = fs::metadata(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("IMAGE_STAT_{:?}", err.kind()),
    })?;
    if meta.len() > max_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_image_file_bytes",
            meta.len(),
            max_bytes,
        ));
    }
    let bytes = fs::read(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("IMAGE_READ_{:?}", err.kind()),
    })?;
    decode_image_frames_from_bytes(&bytes, options, limits, cancel)
}

fn decode_current_tiff_frame<R: std::io::Read + std::io::Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    options: &ImageDecodeOptions,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageBuffer> {
    cancel.check("tiff_frame_header")?;
    let (raw_w, raw_h) = decoder.dimensions().map_err(|err| {
        DocIntelError::invalid_input(
            "MALFORMED_TIFF_DIM",
            format!("failed reading TIFF frame dimensions: {err}"),
        )
    })?;
    limits.validate_image_dimensions(raw_w, raw_h)?;

    let colortype = decoder.colortype().map_err(|err| {
        DocIntelError::invalid_input(
            "MALFORMED_TIFF_COLOR",
            format!("unsupported TIFF frame color type: {err}"),
        )
    })?;
    let orient = decoder
        .get_tag_u32(tiff::tags::Tag::Orientation)
        .ok()
        .and_then(|v| u8::try_from(v).ok())
        .and_then(ExifOrientationTag::from_u8)
        .unwrap_or(ExifOrientationTag::TopLeft);

    cancel.check("tiff_frame_decode")?;
    let decoded = decoder.read_image().map_err(|err| {
        DocIntelError::invalid_input(
            "MALFORMED_TIFF_PIXELS",
            format!("failed decoding TIFF frame pixels: {err}"),
        )
    })?;

    let raw_u8: Vec<u8> = match decoded {
        tiff::decoder::DecodingResult::U8(buf) => buf,
        tiff::decoder::DecodingResult::U16(buf) => {
            buf.into_iter().map(|v| (v >> 8) as u8).collect()
        }
        _ => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_TIFF_SAMPLE_FMT",
                "only 8-bit and 16-bit integer TIFF frames are supported",
            ));
        }
    };

    let mut dyn_img = match colortype {
        tiff::ColorType::Gray(_) => {
            image::GrayImage::from_raw(raw_w, raw_h, raw_u8).map(DynamicImage::ImageLuma8)
        }
        tiff::ColorType::RGB(_) => {
            image::RgbImage::from_raw(raw_w, raw_h, raw_u8).map(DynamicImage::ImageRgb8)
        }
        tiff::ColorType::RGBA(_) => {
            image::RgbaImage::from_raw(raw_w, raw_h, raw_u8).map(DynamicImage::ImageRgba8)
        }
        tiff::ColorType::GrayA(_) => {
            image::GrayAlphaImage::from_raw(raw_w, raw_h, raw_u8).map(DynamicImage::ImageLumaA8)
        }
        other => {
            return Err(DocIntelError::invalid_input(
                "UNSUPPORTED_TIFF_COLOR",
                format!("unsupported TIFF color type: {other:?}"),
            ));
        }
    }
    .ok_or_else(|| {
        DocIntelError::invalid_input(
            "TIFF_BUFFER_LEN_MISMATCH",
            "decoded TIFF pixel buffer length did not match frame dimensions",
        )
    })?;

    if options.normalize_exif && orient != ExifOrientationTag::TopLeft {
        dyn_img.apply_orientation(orient.to_image_orientation());
    }

    let (final_w, final_h, raw_bytes) = match options.target_format {
        PixelFormat::Rgba8 => {
            let rgba = dyn_img.into_rgba8();
            (rgba.width(), rgba.height(), rgba.into_raw())
        }
        PixelFormat::Rgb8 => {
            let rgb = dyn_img.into_rgb8();
            (rgb.width(), rgb.height(), rgb.into_raw())
        }
        PixelFormat::Gray8 => {
            let luma = dyn_img.into_luma8();
            (luma.width(), luma.height(), luma.into_raw())
        }
    };

    limits.validate_image_dimensions(final_w, final_h)?;
    let (oriented_w, oriented_h) = if options.normalize_exif && orient.swaps_axes() {
        (raw_h, raw_w)
    } else {
        (raw_w, raw_h)
    };
    let header = ImageHeaderInfo {
        format: ImageFormatKind::Tiff,
        raw_width: raw_w,
        raw_height: raw_h,
        oriented_width: oriented_w,
        oriented_height: oriented_h,
        color_type_label: format!("{colortype:?}"),
        exif_orientation: orient,
        has_icc_profile: false,
        icc_profile_bytes: 0,
    };
    ImageBuffer::new(
        final_w,
        final_h,
        options.target_format,
        raw_bytes,
        Some(header),
    )
}

fn prepare_validated_decoder<'a>(
    bytes: &'a [u8],
    normalize_exif: bool,
    max_compressed_bytes: u64,
    limits: &ResourceLimits,
) -> DocIntelResult<(impl ImageDecoder + 'a, ImageHeaderInfo)> {
    if bytes.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_IMAGE_INPUT",
            "image payload must not be empty",
        ));
    }
    let len_u64 = bytes.len() as u64;
    if len_u64 > max_compressed_bytes {
        return Err(DocIntelError::limit_exceeded(
            "max_image_file_bytes",
            len_u64,
            max_compressed_bytes,
        ));
    }

    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| {
            DocIntelError::invalid_input(
                "IMAGE_FORMAT_PROBE_FAILED",
                "failed to inspect image container header",
            )
        })?;
    let detected = reader.format().ok_or_else(|| {
        DocIntelError::invalid_input(
            "UNRECOGNIZED_IMAGE_FORMAT",
            "unrecognized or malformed image container header",
        )
    })?;
    let kind = ImageFormatKind::from_image_format(detected).ok_or_else(|| {
        DocIntelError::invalid_input(
            "UNSUPPORTED_IMAGE_FORMAT",
            "only PNG, JPEG, TIFF, BMP, and WebP containers are supported",
        )
    })?;

    let mut codec_limits = Limits::no_limits();
    codec_limits.max_image_width = Some(limits.max_image_dimension_px);
    codec_limits.max_image_height = Some(limits.max_image_dimension_px);
    codec_limits.max_alloc = limits.max_image_total_pixels.checked_mul(8);

    let mut bounded_reader = ImageReader::new(Cursor::new(bytes));
    bounded_reader.set_format(detected);
    bounded_reader.limits(codec_limits);

    let mut decoder = bounded_reader
        .into_decoder()
        .map_err(map_image_decode_error)?;
    let (raw_width, raw_height) = decoder.dimensions();
    limits.validate_image_dimensions(raw_width, raw_height)?;

    let color_type_label = format!("{:?}", decoder.color_type());
    let orientation = decoder
        .orientation()
        .map(ExifOrientationTag::from_image_orientation)
        .unwrap_or(ExifOrientationTag::TopLeft);
    let icc_profile_bytes = decoder
        .icc_profile()
        .ok()
        .flatten()
        .map_or(0usize, |p| p.len());

    let (oriented_width, oriented_height) = if normalize_exif && orientation.swaps_axes() {
        (raw_height, raw_width)
    } else {
        (raw_width, raw_height)
    };

    let header = ImageHeaderInfo {
        format: kind,
        raw_width,
        raw_height,
        oriented_width,
        oriented_height,
        color_type_label,
        exif_orientation: orientation,
        has_icc_profile: icc_profile_bytes > 0,
        icc_profile_bytes,
    };

    Ok((decoder, header))
}

fn map_image_decode_error(err: image::ImageError) -> DocIntelError {
    match err {
        image::ImageError::Limits(_) => DocIntelError::limit_exceeded("image_decoder_limits", 1, 0),
        other => DocIntelError::invalid_input(
            "MALFORMED_IMAGE_DATA",
            format!("failed to decode image stream: {other}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgba, RgbaImage};

    /// Builds a deterministic asymmetric 6x4 RGBA test pattern with distinct quadrant colors:
    /// top-left `(0..3, 0..2)` = red `[230, 30, 30, 255]`
    /// top-right `(3..6, 0..2)` = green `[30, 210, 40, 255]`
    /// bottom-left `(0..3, 2..4)` = blue `[30, 60, 230, 255]`
    /// bottom-right `(3..6, 2..4)` = gold `[240, 200, 40, 255]`
    fn build_asymmetric_quadrant_image() -> RgbaImage {
        let mut img = RgbaImage::new(6, 4);
        for y in 0..4 {
            for x in 0..6 {
                let px = match (x < 3, y < 2) {
                    (true, true) => Rgba([230, 30, 30, 255]),
                    (false, true) => Rgba([30, 210, 40, 255]),
                    (true, false) => Rgba([30, 60, 230, 255]),
                    (false, false) => Rgba([240, 200, 40, 255]),
                };
                img.put_pixel(x, y, px);
            }
        }
        img
    }

    fn encode_image(img: &DynamicImage, fmt: ImageFormat) -> DocIntelResult<Vec<u8>> {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, fmt)
            .map_err(|err| DocIntelError::invalid_input("ENCODE_TEST_FIXTURE", err.to_string()))?;
        Ok(buf.into_inner())
    }

    /// Injects a valid big-endian `APP1 Exif\0\0` TIFF IFD segment with EXIF Orientation `tag` (`1..=8`)
    /// directly after the JPEG `SOI` marker (`FF D8`).
    fn inject_jpeg_exif_orientation(jpeg_bytes: &[u8], exif_tag: u8) -> DocIntelResult<Vec<u8>> {
        if jpeg_bytes.len() < 2 || jpeg_bytes[0] != 0xFF || jpeg_bytes[1] != 0xD8 {
            return Err(DocIntelError::invalid_input(
                "TEST_BAD_JPEG",
                "expected JPEG SOI marker",
            ));
        }
        // Exif\0\0 + MM*\0 + IFD0 offset (8) + entry count (1) + Tag 0x0112 SHORT(3) count(1) val(exif_tag) + next IFD (0)
        let app1_payload: Vec<u8> = vec![
            b'E', b'x', b'i', b'f', 0x00, 0x00, // Exif header
            b'M', b'M', 0x00, 0x2A, // Big-endian TIFF
            0x00, 0x00, 0x00, 0x08, // IFD0 offset = 8
            0x00, 0x01, // 1 IFD entry
            0x01, 0x12, // Tag 0x0112 (Orientation)
            0x00, 0x03, // Type SHORT (3)
            0x00, 0x00, 0x00, 0x01, // Count = 1
            0x00, exif_tag, 0x00, 0x00, // Value = exif_tag (left-aligned big-endian u16)
            0x00, 0x00, 0x00, 0x00, // Next IFD = 0
        ];
        let seg_len = u16::try_from(app1_payload.len() + 2).map_err(|_| {
            DocIntelError::invalid_input("TEST_EXIF_LEN", "payload exceeded u16 length")
        })?;
        let mut out = Vec::with_capacity(jpeg_bytes.len() + app1_payload.len() + 4);
        out.extend_from_slice(&[0xFF, 0xD8, 0xFF, 0xE1]);
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(&app1_payload);
        out.extend_from_slice(&jpeg_bytes[2..]);
        Ok(out)
    }

    /// Computes inverse display transform so saving `img` stored-as-inverse + `Orientation = tag`
    /// recovers the original upright `img` upon decode+normalize.
    fn apply_inverse_exif_for_storage(img: &DynamicImage, tag: ExifOrientationTag) -> DynamicImage {
        match tag {
            ExifOrientationTag::TopLeft => img.clone(),
            ExifOrientationTag::TopRight => img.fliph(),
            ExifOrientationTag::BottomRight => img.rotate180(),
            ExifOrientationTag::BottomLeft => img.flipv(),
            ExifOrientationTag::LeftTop => img.rotate90().fliph(),
            ExifOrientationTag::RightTop => img.rotate270(),
            ExifOrientationTag::RightBottom => img.rotate270().fliph(),
            ExifOrientationTag::LeftBottom => img.rotate90(),
        }
    }

    /// Minimal CRC32 (ISO 3309 / PNG) for forging valid PNG header-bomb IHDR chunks without allocating pixels.
    fn png_crc32(data: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn build_forged_png_header_bomb(width: u32, height: u32) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        // IHDR length = 13
        out.extend_from_slice(&13_u32.to_be_bytes());
        let mut ihdr = Vec::with_capacity(17);
        ihdr.extend_from_slice(b"IHDR");
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
        let ihdr_crc = png_crc32(&ihdr);
        out.extend_from_slice(&ihdr);
        out.extend_from_slice(&ihdr_crc.to_be_bytes());
        // Minimal dummy IDAT chunk so `png` reader completes header parsing without allocating image RAM
        let idat_payload = [
            b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01,
        ];
        out.extend_from_slice(&8_u32.to_be_bytes());
        out.extend_from_slice(&idat_payload);
        out.extend_from_slice(&png_crc32(&idat_payload).to_be_bytes());
        out.extend_from_slice(&0_u32.to_be_bytes());
        out.extend_from_slice(b"IEND");
        out.extend_from_slice(&png_crc32(b"IEND").to_be_bytes());
        out
    }

    #[test]
    fn decodes_png_jpeg_tiff_and_webp_accurately_and_converts_formats() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();
        let src_rgba = build_asymmetric_quadrant_image();
        let dyn_rgba = DynamicImage::ImageRgba8(src_rgba);

        for (fmt, expected_kind) in [
            (ImageFormat::Png, ImageFormatKind::Png),
            (ImageFormat::Jpeg, ImageFormatKind::Jpeg),
            (ImageFormat::Tiff, ImageFormatKind::Tiff),
            (ImageFormat::WebP, ImageFormatKind::WebP),
            (ImageFormat::Bmp, ImageFormatKind::Bmp),
        ] {
            let encoded_input = if matches!(fmt, ImageFormat::Jpeg | ImageFormat::Bmp) {
                DynamicImage::ImageRgb8(dyn_rgba.to_rgb8())
            } else {
                dyn_rgba.clone()
            };
            let bytes = encode_image(&encoded_input, fmt)?;

            let header = inspect_image_header(&bytes, &limits)?;
            assert_eq!(header.format, expected_kind);
            assert_eq!(header.raw_width, 6);
            assert_eq!(header.raw_height, 4);

            let decoded =
                decode_image_from_bytes(&bytes, &ImageDecodeOptions::default(), &limits, &cancel)?;
            assert_eq!(decoded.width, 6);
            assert_eq!(decoded.height, 4);
            assert_eq!(decoded.format, PixelFormat::Rgba8);
            assert_eq!(decoded.data.len(), 6 * 4 * 4);

            // Verify red quadrant dominance at (0, 0) even across lossy JPEG/WebP codecs
            assert!(decoded.data[0] > 180, "{expected_kind:?} red R too low");
            assert!(decoded.data[1] < 80, "{expected_kind:?} red G too high");

            let gray = decoded.to_gray8();
            assert_eq!(gray.len(), 6 * 4);
            let rgb = decoded.to_rgb8();
            assert_eq!(rgb.len(), 6 * 4 * 3);
        }

        // Verify file-based decode via PureRustImageDecoder
        let tmp = tempfile::Builder::new()
            .prefix("docintel_img_decode_")
            .tempdir()
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("TMP_{:?}", err.kind()),
            })?;
        let png_path = tmp.path().join("sample.png");
        let png_bytes = encode_image(&dyn_rgba, ImageFormat::Png)?;
        std::fs::write(&png_path, &png_bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("WRITE_{:?}", err.kind()),
        })?;
        let file_buf = PureRustImageDecoder.decode(&png_path, &limits, &cancel)?;
        assert_eq!(file_buf.width, 6);
        assert_eq!(file_buf.height, 4);

        Ok(())
    }

    #[test]
    fn normalizes_all_eight_exif_orientations_to_upright_geometry() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();
        // Use a larger 32x16 block-quadrant JPEG so 8x8 JPEG MCU macroblocks stay clean in each corner.
        let mut large = RgbaImage::new(32, 16);
        for y in 0..16 {
            for x in 0..32 {
                let px = match (x < 16, y < 8) {
                    (true, true) => Rgba([230, 30, 30, 255]),  // Top-Left: Red
                    (false, true) => Rgba([30, 210, 40, 255]), // Top-Right: Green
                    (true, false) => Rgba([30, 50, 230, 255]), // Bottom-Left: Blue
                    (false, false) => Rgba([240, 220, 40, 255]), // Bottom-Right: Gold
                };
                large.put_pixel(x, y, px);
            }
        }
        let upright = DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(large).to_rgb8());

        for tag_num in 1_u8..=8 {
            let tag = ExifOrientationTag::from_u8(tag_num).ok_or_else(|| {
                DocIntelError::invalid_input("INVALID_TAG", "unexpected test tag")
            })?;
            let stored = apply_inverse_exif_for_storage(&upright, tag);
            let raw_jpeg = encode_image(&stored, ImageFormat::Jpeg)?;
            let exif_jpeg = inject_jpeg_exif_orientation(&raw_jpeg, tag_num)?;

            let header = inspect_image_header(&exif_jpeg, &limits)?;
            assert_eq!(header.exif_orientation, tag);
            assert_eq!(header.oriented_width, 32, "tag {tag_num} width");
            assert_eq!(header.oriented_height, 16, "tag {tag_num} height");

            let decoded = decode_image_from_bytes(
                &exif_jpeg,
                &ImageDecodeOptions::default(),
                &limits,
                &cancel,
            )?;
            assert_eq!(decoded.width, 32, "decoded tag {tag_num} width");
            assert_eq!(decoded.height, 16, "decoded tag {tag_num} height");

            // Check corner pixel (x=2, y=2 -> Top-Left Red; x=28, y=2 -> Top-Right Green; x=2, y=13 -> Bottom-Left Blue)
            let tl = (2 * 32 + 2) * 4;
            let tr = (2 * 32 + 28) * 4;
            let bl = (13 * 32 + 2) * 4;
            assert!(
                decoded.data[tl] > 180 && decoded.data[tl + 1] < 80,
                "tag {tag_num}: expected Red at top-left, got {:?}",
                &decoded.data[tl..tl + 3]
            );
            assert!(
                decoded.data[tr + 1] > 160 && decoded.data[tr] < 80,
                "tag {tag_num}: expected Green at top-right, got {:?}",
                &decoded.data[tr..tr + 3]
            );
            assert!(
                decoded.data[bl + 2] > 180 && decoded.data[bl] < 80,
                "tag {tag_num}: expected Blue at bottom-left, got {:?}",
                &decoded.data[bl..bl + 3]
            );
        }

        Ok(())
    }

    #[test]
    fn rejects_decompression_bombs_corrupt_inputs_and_cancellation_before_allocating() {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        // 1. Forged 30,000 x 30,000 PNG IHDR bomb (> max_image_dimension_px 12,000 & > 50 MP)
        let dim_bomb = build_forged_png_header_bomb(30_000, 30_000);
        let res =
            decode_image_from_bytes(&dim_bomb, &ImageDecodeOptions::default(), &limits, &cancel);
        assert!(matches!(
            res,
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));

        // 2. Forged 10,000 x 8,000 PNG (each dim < 12,000, but 80 MP > 50 MP mobile pixel limit!)
        let pixel_bomb = build_forged_png_header_bomb(10_000, 8_000);
        let res2 = inspect_image_header(&pixel_bomb, &limits);
        assert!(matches!(
            res2,
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));

        // 3. Empty, garbage, truncated header, and missing file
        assert!(
            decode_image_from_bytes(&[], &ImageDecodeOptions::default(), &limits, &cancel).is_err()
        );
        assert!(decode_image_from_bytes(
            b"NOT_AN_IMAGE_PAYLOAD",
            &ImageDecodeOptions::default(),
            &limits,
            &cancel
        )
        .is_err());
        assert!(decode_image_from_bytes(
            &[0x89, b'P', b'N', b'G'],
            &ImageDecodeOptions::default(),
            &limits,
            &cancel
        )
        .is_err());
        assert!(PureRustImageDecoder
            .decode(Path::new("nonexistent_scan.png"), &limits, &cancel)
            .is_err());

        // 4. Cooperative cancellation
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let img = build_asymmetric_quadrant_image();
        let valid_png = encode_image(&DynamicImage::ImageRgba8(img), ImageFormat::Png);
        assert!(valid_png.is_ok());
        if let Ok(bytes) = valid_png {
            let canceled_res = decode_image_from_bytes(
                &bytes,
                &ImageDecodeOptions::default(),
                &limits,
                &cancelled,
            );
            assert!(matches!(canceled_res, Err(DocIntelError::Cancelled { .. })));
        }
    }

    #[test]
    fn decodes_multipage_tiff_frames_and_enforces_frame_bounds() -> DocIntelResult<()> {
        let limits = ResourceLimits::mobile_default();
        let cancel = CancelToken::new();

        // Build a 3-page RGB8 TIFF where each page has a distinct solid color and size.
        let mut tiff_buf = Cursor::new(Vec::new());
        {
            let mut enc = tiff::encoder::TiffEncoder::new(&mut tiff_buf)
                .map_err(|err| DocIntelError::invalid_input("TIFF_TEST_ENC", err.to_string()))?;
            let p0 = [220u8, 30, 30].repeat(16 * 12);
            enc.write_image::<tiff::encoder::colortype::RGB8>(16, 12, &p0)
                .map_err(|err| DocIntelError::invalid_input("TIFF_TEST_P0", err.to_string()))?;
            let p1 = [30u8, 210, 40].repeat(20 * 14);
            enc.write_image::<tiff::encoder::colortype::RGB8>(20, 14, &p1)
                .map_err(|err| DocIntelError::invalid_input("TIFF_TEST_P1", err.to_string()))?;
            let p2 = [30u8, 60, 230].repeat(12 * 18);
            enc.write_image::<tiff::encoder::colortype::RGB8>(12, 18, &p2)
                .map_err(|err| DocIntelError::invalid_input("TIFF_TEST_P2", err.to_string()))?;
        }
        let tiff_bytes = tiff_buf.into_inner();

        assert_eq!(count_image_frames_from_bytes(&tiff_bytes, &limits)?, 3);
        let frames = decode_image_frames_from_bytes(
            &tiff_bytes,
            &ImageDecodeOptions {
                target_format: PixelFormat::Rgb8,
                ..ImageDecodeOptions::default()
            },
            &limits,
            &cancel,
        )?;
        assert_eq!(frames.len(), 3);
        assert_eq!((frames[0].width, frames[0].height), (16, 12));
        assert!(frames[0].data[0] > 200 && frames[0].data[1] < 50);
        assert_eq!((frames[1].width, frames[1].height), (20, 14));
        assert!(frames[1].data[1] > 190 && frames[1].data[0] < 50);
        assert_eq!((frames[2].width, frames[2].height), (12, 18));
        assert!(frames[2].data[2] > 200 && frames[2].data[0] < 50);

        // Out-of-range frame index fails cleanly.
        assert!(decode_image_frame_from_bytes(
            &tiff_bytes,
            3,
            &ImageDecodeOptions::default(),
            &limits,
            &cancel
        )
        .is_err());
        Ok(())
    }
}

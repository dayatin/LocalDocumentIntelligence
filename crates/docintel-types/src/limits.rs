//! Device hardware tiers and anti-DoS `ResourceLimits` (`docs/architecture/0.2.4`).

use serde::{Deserialize, Serialize};

use crate::error::{DocIntelError, DocIntelResult};

/// Hardware capability tier probed at runtime (`0.2.4`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DeviceTier {
    /// Tier A: Entry mobile devices (3–4 GB RAM, <= 450 MB RSS budget, 1 worker).
    LowResourceMobile,
    /// Tier B: Standard mobile/tablet/laptop (8 GB RAM, <= 900 MB mobile / 1.5 GB laptop).
    StandardMobileOrLaptop,
    /// Tier C: High-spec desktop/workstation (16+ GB RAM, <= 3.0 GB RSS budget).
    HighSpecDesktop,
}

impl DeviceTier {
    /// Returns the recommended peak RSS budget in mebibytes.
    pub const fn peak_rss_mb(self) -> u32 {
        match self {
            Self::LowResourceMobile => 450,
            Self::StandardMobileOrLaptop => 900,
            Self::HighSpecDesktop => 3_072,
        }
    }

    /// Returns the recommended tile/bitmap cache cap in mebibytes.
    pub const fn tile_cache_mb(self) -> u32 {
        match self {
            Self::LowResourceMobile => 96,
            Self::StandardMobileOrLaptop => 256,
            Self::HighSpecDesktop => 512,
        }
    }

    /// Computes bounded page worker concurrency for a given logical CPU count.
    pub const fn max_page_workers(self, logical_cores: u32) -> u32 {
        match self {
            Self::LowResourceMobile => 1,
            Self::StandardMobileOrLaptop => {
                let half = logical_cores / 2;
                if half < 1 {
                    1
                } else if half > 2 {
                    2
                } else {
                    half
                }
            }
            Self::HighSpecDesktop => {
                let reserved = logical_cores.saturating_sub(2);
                if reserved < 1 {
                    1
                } else if reserved > 6 {
                    6
                } else {
                    reserved
                }
            }
        }
    }
}

/// Hard anti-DoS limits enforced before decoding untrusted PDFs, images, or archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceLimits {
    /// Maximum allowed width or height in pixels for a single decoded image.
    pub max_image_dimension_px: u32,
    /// Maximum allowed total pixels (`width * height`) for a single decoded image.
    pub max_image_total_pixels: u64,
    /// Maximum uncompressed bytes allowed from an archive/DOCX container.
    pub max_archive_uncompressed_bytes: u64,
    /// Maximum allowed expansion ratio (`uncompressed / compressed`).
    pub max_archive_compression_ratio: u32,
    /// Maximum PDF input file size in bytes.
    pub max_pdf_file_bytes: u64,
    /// Maximum PDF pages processed in a single batch.
    pub max_pdf_pages_per_batch: u32,
    /// Maximum PDF object graph nesting depth.
    pub max_pdf_object_nesting_depth: u32,
    /// Maximum temporary working disk space in bytes.
    pub max_temp_disk_bytes: u64,
}

impl ResourceLimits {
    /// Returns conservative mobile defaults (Tier A / Tier B).
    pub const fn mobile_default() -> Self {
        Self {
            max_image_dimension_px: 12_000,
            max_image_total_pixels: 50_000_000,
            max_archive_uncompressed_bytes: 256 * 1024 * 1024,
            max_archive_compression_ratio: 100,
            max_pdf_file_bytes: 512 * 1024 * 1024,
            max_pdf_pages_per_batch: 500,
            max_pdf_object_nesting_depth: 128,
            max_temp_disk_bytes: 1_024 * 1024 * 1024,
        }
    }

    /// Returns high-spec desktop defaults (Tier C).
    pub const fn desktop_default() -> Self {
        Self {
            max_image_dimension_px: 24_000,
            max_image_total_pixels: 150_000_000,
            max_archive_uncompressed_bytes: 1_024 * 1024 * 1024,
            max_archive_compression_ratio: 100,
            max_pdf_file_bytes: 2_048 * 1024 * 1024,
            max_pdf_pages_per_batch: 5_000,
            max_pdf_object_nesting_depth: 128,
            max_temp_disk_bytes: 4_096 * 1024 * 1024,
        }
    }

    /// Returns defaults appropriate for the given [`DeviceTier`].
    pub const fn for_tier(tier: DeviceTier) -> Self {
        match tier {
            DeviceTier::LowResourceMobile | DeviceTier::StandardMobileOrLaptop => {
                Self::mobile_default()
            }
            DeviceTier::HighSpecDesktop => Self::desktop_default(),
        }
    }

    /// Validates image header dimensions before allocating any pixel buffer.
    pub fn validate_image_dimensions(&self, width: u32, height: u32) -> DocIntelResult<()> {
        if width == 0 || height == 0 {
            return Err(DocIntelError::invalid_input(
                "IMAGE_ZERO_DIMENSION",
                "image width and height must be non-zero",
            ));
        }
        if width > self.max_image_dimension_px {
            return Err(DocIntelError::limit_exceeded(
                "max_image_dimension_px",
                u64::from(width),
                u64::from(self.max_image_dimension_px),
            ));
        }
        if height > self.max_image_dimension_px {
            return Err(DocIntelError::limit_exceeded(
                "max_image_dimension_px",
                u64::from(height),
                u64::from(self.max_image_dimension_px),
            ));
        }
        let total_pixels = u64::from(width).saturating_mul(u64::from(height));
        if total_pixels > self.max_image_total_pixels {
            return Err(DocIntelError::limit_exceeded(
                "max_image_total_pixels",
                total_pixels,
                self.max_image_total_pixels,
            ));
        }
        Ok(())
    }

    /// Validates compressed/uncompressed archive sizes to defeat ZIP/DOCX decompression bombs.
    pub fn validate_archive_entry(
        &self,
        compressed_bytes: u64,
        uncompressed_bytes: u64,
    ) -> DocIntelResult<()> {
        if uncompressed_bytes > self.max_archive_uncompressed_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_archive_uncompressed_bytes",
                uncompressed_bytes,
                self.max_archive_uncompressed_bytes,
            ));
        }
        if uncompressed_bytes == 0 {
            return Ok(());
        }
        if compressed_bytes == 0 {
            return Err(DocIntelError::invalid_input(
                "ARCHIVE_ZERO_COMPRESSED_BOMB",
                "non-empty archive entry declared zero compressed bytes",
            ));
        }
        let ratio = uncompressed_bytes / compressed_bytes;
        if ratio > u64::from(self.max_archive_compression_ratio) {
            return Err(DocIntelError::limit_exceeded(
                "max_archive_compression_ratio",
                ratio,
                u64::from(self.max_archive_compression_ratio),
            ));
        }
        Ok(())
    }

    /// Validates PDF file size, page count, and object nesting depth.
    pub fn validate_pdf_limits(
        &self,
        file_bytes: u64,
        page_count: u32,
        nesting_depth: u32,
    ) -> DocIntelResult<()> {
        if file_bytes > self.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                file_bytes,
                self.max_pdf_file_bytes,
            ));
        }
        if page_count > self.max_pdf_pages_per_batch {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_pages_per_batch",
                u64::from(page_count),
                u64::from(self.max_pdf_pages_per_batch),
            ));
        }
        if nesting_depth > self.max_pdf_object_nesting_depth {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_object_nesting_depth",
                u64::from(nesting_depth),
                u64::from(self.max_pdf_object_nesting_depth),
            ));
        }
        Ok(())
    }

    /// Rejects archive/export relative paths containing traversal (`..`), absolute prefixes, or NUL bytes.
    pub fn validate_safe_relative_path(rel_path: &str) -> DocIntelResult<()> {
        if rel_path.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_RELATIVE_PATH",
                "relative path must not be empty",
            ));
        }
        if rel_path.contains('\0') {
            return Err(DocIntelError::invalid_input(
                "NUL_BYTE_PATH",
                "path must not contain NUL bytes",
            ));
        }
        if rel_path.starts_with('/') || rel_path.starts_with('\\') {
            return Err(DocIntelError::invalid_input(
                "ABSOLUTE_PATH_FORBIDDEN",
                "archive/export path must be relative",
            ));
        }
        if rel_path.as_bytes().get(1) == Some(&b':') {
            return Err(DocIntelError::invalid_input(
                "DRIVE_PREFIX_FORBIDDEN",
                "Windows drive-qualified path is forbidden in relative entries",
            ));
        }
        for segment in rel_path.split(['/', '\\']) {
            if segment == ".." {
                return Err(DocIntelError::invalid_input(
                    "PATH_TRAVERSAL",
                    "parent directory traversal ('..') is forbidden",
                ));
            }
        }
        Ok(())
    }
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self::mobile_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_tier_budgets_and_worker_caps_match_spec() {
        assert_eq!(DeviceTier::LowResourceMobile.peak_rss_mb(), 450);
        assert_eq!(DeviceTier::StandardMobileOrLaptop.tile_cache_mb(), 256);
        assert_eq!(DeviceTier::HighSpecDesktop.tile_cache_mb(), 512);

        assert_eq!(DeviceTier::LowResourceMobile.max_page_workers(8), 1);
        assert_eq!(DeviceTier::StandardMobileOrLaptop.max_page_workers(1), 1);
        assert_eq!(DeviceTier::StandardMobileOrLaptop.max_page_workers(8), 2);
        assert_eq!(DeviceTier::HighSpecDesktop.max_page_workers(2), 1);
        assert_eq!(DeviceTier::HighSpecDesktop.max_page_workers(6), 4);
        assert_eq!(DeviceTier::HighSpecDesktop.max_page_workers(16), 6);
    }

    #[test]
    fn image_dimension_and_pixel_bomb_guards_work() {
        let mobile = ResourceLimits::for_tier(DeviceTier::LowResourceMobile);
        assert!(mobile.validate_image_dimensions(2_480, 3_508).is_ok());

        assert!(matches!(
            mobile.validate_image_dimensions(0, 100),
            Err(DocIntelError::InvalidInput { .. })
        ));
        assert!(matches!(
            mobile.validate_image_dimensions(12_001, 100),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
        assert!(matches!(
            mobile.validate_image_dimensions(100, 12_001),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
        // 10,000 x 10,000 = 100 MP > 50 MP mobile cap
        assert!(matches!(
            mobile.validate_image_dimensions(10_000, 10_000),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));

        let desktop = ResourceLimits::for_tier(DeviceTier::HighSpecDesktop);
        assert!(desktop.validate_image_dimensions(10_000, 10_000).is_ok());
    }

    #[test]
    fn archive_bomb_and_pdf_limits_work() {
        let limits = ResourceLimits::default();
        assert!(limits.validate_archive_entry(0, 0).is_ok());
        assert!(limits.validate_archive_entry(1_000, 50_000).is_ok());
        assert!(matches!(
            limits.validate_archive_entry(0, 1024),
            Err(DocIntelError::InvalidInput { .. })
        ));
        assert!(matches!(
            limits.validate_archive_entry(100, 20_000),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
        assert!(matches!(
            limits.validate_archive_entry(10_000_000, 300 * 1024 * 1024),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));

        assert!(limits.validate_pdf_limits(10_000, 50, 32).is_ok());
        assert!(matches!(
            limits.validate_pdf_limits(limits.max_pdf_file_bytes + 1, 1, 1),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
        assert!(matches!(
            limits.validate_pdf_limits(1024, limits.max_pdf_pages_per_batch + 1, 1),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
        assert!(matches!(
            limits.validate_pdf_limits(1024, 1, limits.max_pdf_object_nesting_depth + 1),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));
    }

    #[test]
    fn safe_relative_path_rejects_traversal_and_absolute_paths() {
        assert!(ResourceLimits::validate_safe_relative_path("word/document.xml").is_ok());
        assert!(ResourceLimits::validate_safe_relative_path("nested/a_b/file.png").is_ok());

        for bad in [
            "",
            "/etc/passwd",
            "\\windows\\system32",
            "C:\\Users\\evil",
            "../secret.txt",
            "word/../../evil.xml",
            "word\\..\\evil.xml",
            "good\0evil.xml",
        ] {
            assert!(
                ResourceLimits::validate_safe_relative_path(bad).is_err(),
                "expected path `{bad}` to be rejected"
            );
        }
    }
}

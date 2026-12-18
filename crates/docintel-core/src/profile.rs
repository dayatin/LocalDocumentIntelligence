//! Unified `ProcessingProfile` adapters translating high-level presets/user profiles cleanly
//! into concrete `docintel-image`, `docintel-ocr`, `docintel-pdf`, `docintel-reconstruct`, and
//! `docintel-core` execution configs (`4.1.1`).

use std::path::PathBuf;

use docintel_ai::ExecutionProviderPref;
use docintel_image::OcrPreprocessConfig;
use docintel_ocr::OcrOptions;
use docintel_pdf::RasterImageCompression;
use docintel_reconstruct::{
    DocxEmitConfig, IrBuildConfig, PageLayoutConfig, PdfEmitConfig, PreserveMediaConfig,
    ReconstructTextConfig,
};
use docintel_types::{
    ProcessingAccuracyTier, ProcessingPresetKind, ProcessingProfile, ProfileCompanionFormat,
    ProfileCompressionKind, ProfileEpPreference, ProfileOutputMode,
};

use crate::batch_ocr::BatchOcrConfig;
use crate::image_ocr::{ImageOcrRequest, ImageOutputMode};
use crate::output_validator::OcrExportFormat;
use crate::pdf_ocr::{PdfOcrRequest, PdfSynthesisMode};

/// Translates [`ProcessingProfile`] hardware EP selection into [`ExecutionProviderPref`].
#[must_use]
pub const fn profile_to_ep_pref(pref: ProfileEpPreference) -> ExecutionProviderPref {
    match pref {
        ProfileEpPreference::Auto => ExecutionProviderPref::Auto,
        ProfileEpPreference::CpuOnly => ExecutionProviderPref::CpuOnly,
        ProfileEpPreference::DirectML => ExecutionProviderPref::DirectML,
        ProfileEpPreference::CoreML => ExecutionProviderPref::CoreML,
        ProfileEpPreference::Xnnpack => ExecutionProviderPref::Xnnpack,
    }
}

/// Translates [`ProcessingProfile`] PDF synthesis mode into [`PdfSynthesisMode`].
#[must_use]
pub const fn profile_to_synthesis_mode(mode: ProfileOutputMode) -> PdfSynthesisMode {
    match mode {
        ProfileOutputMode::CleanDigitalReconstructed => PdfSynthesisMode::CleanDigitalReconstructed,
        ProfileOutputMode::PreserveOriginalScan => PdfSynthesisMode::PreserveOriginalScan,
    }
}

/// Maps a [`ProcessingProfile`] preset and output mode to the default [`PdfSynthesisMode`].
///
/// Scanned presets (`CleanDigitalBook`) default PDF synthesis to [`PdfSynthesisMode::EnhancedScanMrc`]
/// (`#FFFFFF` restoration + invisible `3 Tr` searchable OCR layer), while preserving Clean Digital
/// reconstruction for companion `.docx`/Markdown exports and explicit overrides.
#[must_use]
pub const fn profile_synthesis_mode_for_profile(profile: &ProcessingProfile) -> PdfSynthesisMode {
    match profile.output_mode {
        ProfileOutputMode::PreserveOriginalScan => PdfSynthesisMode::PreserveOriginalScan,
        ProfileOutputMode::CleanDigitalReconstructed => match profile.preset {
            ProcessingPresetKind::CleanDigitalBook => PdfSynthesisMode::EnhancedScanMrc,
            _ => PdfSynthesisMode::CleanDigitalReconstructed,
        },
    }
}

/// Translates [`ProcessingProfile`] compression setting into [`RasterImageCompression`].
#[must_use]
pub const fn profile_to_raster_compression(
    compression: ProfileCompressionKind,
) -> RasterImageCompression {
    match compression {
        ProfileCompressionKind::Flate | ProfileCompressionKind::Auto => {
            RasterImageCompression::Flate
        }
        ProfileCompressionKind::Jpeg => RasterImageCompression::Jpeg { quality: 88 },
    }
}

/// Translates [`ProcessingProfile`] image restoration flags into an optional [`OcrPreprocessConfig`].
///
/// Returns `None` when every restoration toggle is disabled so clean digital renders bypass
/// unnecessary bitmap passes cleanly.
#[must_use]
pub fn profile_to_ocr_preprocess_config(
    profile: &ProcessingProfile,
) -> Option<OcrPreprocessConfig> {
    let any_enabled = profile.auto_orient_90_180
        || profile.deskew
        || profile.auto_crop_page
        || profile.remove_dark_margins
        || profile.rectify_perspective
        || profile.denoise
        || profile.remove_shadows
        || profile.whiten_background
        || profile.adaptive_threshold;
    if !any_enabled {
        return None;
    }

    let mut cfg = OcrPreprocessConfig::restoration_defaults();
    cfg.auto_orient_90 = profile.auto_orient_90_180;
    cfg.deskew = profile.deskew;
    cfg.auto_crop_page = profile.auto_crop_page;
    cfg.remove_dark_margins = profile.remove_dark_margins;
    cfg.rectify_perspective = profile.rectify_perspective;
    cfg.dewarp_book_spine = profile.rectify_perspective || profile.remove_dark_margins;
    cfg.denoise = profile.denoise;
    cfg.suppress_bleed_through =
        profile.whiten_background || profile.remove_shadows || profile.denoise;
    cfg.normalize_background = profile.remove_shadows || profile.whiten_background;
    cfg.remove_shadows = profile.remove_shadows;
    cfg.deblur =
        !profile.adaptive_threshold && !matches!(profile.preset, ProcessingPresetKind::FastScan);
    cfg.enhance_contrast = profile.whiten_background || profile.remove_shadows;
    cfg.whiten_background = profile.whiten_background;
    cfg.adaptive_threshold = profile.adaptive_threshold;
    cfg.preserve_color_regions = profile.preserve_color_regions;
    Some(cfg)
}

/// Translates [`ProcessingProfile`] OCR parameters into [`OcrOptions`].
#[must_use]
pub fn profile_to_ocr_options(profile: &ProcessingProfile) -> OcrOptions {
    let max_det_side_px = match profile.accuracy_tier {
        ProcessingAccuracyTier::Tiny => 640,
        ProcessingAccuracyTier::Standard => 960,
        ProcessingAccuracyTier::Accurate => 1_280,
    };
    let languages = if profile.languages.is_empty() {
        vec!["en".to_string()]
    } else {
        profile.languages.clone()
    };
    OcrOptions {
        languages,
        ep_pref: profile_to_ep_pref(profile.ep_preference),
        uncertainty_threshold: profile.uncertainty_threshold.clamp(0.0, 1.0),
        detect_orientation: profile.auto_orient_90_180,
        flag_handwriting: profile.detect_handwriting,
        max_det_side_px,
        ..OcrOptions::default()
    }
}

/// Maps [`ProcessingProfile::companion_formats`] into [`OcrExportFormat`] entries, preserving
/// insertion order while deduplicating formats.
#[must_use]
pub fn profile_to_companion_exports(profile: &ProcessingProfile) -> Vec<OcrExportFormat> {
    let mut out = Vec::with_capacity(profile.companion_formats.len());
    for fmt in &profile.companion_formats {
        let mapped = match fmt {
            ProfileCompanionFormat::Txt => OcrExportFormat::Txt,
            ProfileCompanionFormat::Docx => OcrExportFormat::Docx,
            ProfileCompanionFormat::Json => OcrExportFormat::Json,
            ProfileCompanionFormat::Csv => OcrExportFormat::Csv,
            ProfileCompanionFormat::Tsv => OcrExportFormat::Tsv,
            ProfileCompanionFormat::Xlsx => OcrExportFormat::Xlsx,
            ProfileCompanionFormat::Markdown => OcrExportFormat::Markdown,
            ProfileCompanionFormat::Html => OcrExportFormat::Html,
            ProfileCompanionFormat::ExtractedFigures => OcrExportFormat::ExtractedFigures,
        };
        if !out.contains(&mapped) {
            out.push(mapped);
        }
    }
    out
}

/// Concrete `docintel-reconstruct` bundle derived from a [`ProcessingProfile`].
#[derive(Debug, Clone)]
pub struct ReconstructProfileConfigs {
    /// IR provenance and layout tagging config.
    pub ir_build: IrBuildConfig,
    /// Semantic text/reading-order config.
    pub text: ReconstructTextConfig,
    /// Figure/table preservation toggles.
    pub media: PreserveMediaConfig,
    /// Solved multi-column layout config.
    pub page_layout: PageLayoutConfig,
    /// Digital PDF emitter settings.
    pub pdf: PdfEmitConfig,
    /// OOXML DOCX emitter settings.
    pub docx: DocxEmitConfig,
}

/// Translates [`ProcessingProfile`] reconstruction/layout toggles into [`ReconstructProfileConfigs`].
#[must_use]
pub fn profile_to_reconstruct_configs(profile: &ProcessingProfile) -> ReconstructProfileConfigs {
    let unc = profile.uncertainty_threshold.clamp(0.0, 1.0);
    ReconstructProfileConfigs {
        ir_build: IrBuildConfig {
            uncertainty_threshold: unc,
            ..IrBuildConfig::default()
        },
        text: ReconstructTextConfig::default(),
        media: PreserveMediaConfig::default(),
        page_layout: PageLayoutConfig::default(),
        pdf: PdfEmitConfig {
            embed_ofl_fonts: profile.embed_ofl_fonts,
            emit_outlines: profile.emit_outlines,
            embed_figures: profile.isolate_figures,
            draw_table_rules: profile.draw_table_rules && profile.detect_tables,
            preserve_document_metadata: true,
        },
        docx: DocxEmitConfig {
            include_provenance_comments: profile.include_provenance_comments,
            uncertainty_comment_threshold: unc,
            embed_figures: profile.isolate_figures,
            ..DocxEmitConfig::default()
        },
    }
}

impl PdfOcrRequest {
    /// Applies a [`ProcessingProfile`] across render DPI, synthesis mode, preprocessing, OCR,
    /// and companion export settings on this PDF OCR request.
    #[must_use]
    pub fn with_processing_profile(mut self, profile: &ProcessingProfile) -> Self {
        self.synthesis_mode = profile_synthesis_mode_for_profile(profile);
        self.render_dpi = profile.render_dpi.clamp(72, 600);
        self.force_ocr_all_pages = profile.force_ocr_all_pages;
        self.worker_threads = u8::try_from(profile.worker_threads.min(16)).unwrap_or(16);
        self.preprocess = profile_to_ocr_preprocess_config(profile);
        self.ocr_options = profile_to_ocr_options(profile);
        self.additional_exports = profile_to_companion_exports(profile);
        self
    }
}

impl ImageOcrRequest {
    /// Applies a [`ProcessingProfile`] across synthesis mode, compression, DPI, preprocessing,
    /// OCR options, and companion exports on this Image OCR request.
    #[must_use]
    pub fn with_processing_profile(mut self, profile: &ProcessingProfile) -> Self {
        self.output_mode = if profile.combine_images_into_pdf {
            ImageOutputMode::CombinedPdf
        } else {
            ImageOutputMode::IndividualPdfs
        };
        self.synthesis_mode = profile_synthesis_mode_for_profile(profile);
        self.compression = profile_to_raster_compression(profile.compression);
        self.dpi = f32::from(profile.render_dpi.clamp(72, 600));
        self.worker_threads = u8::try_from(profile.worker_threads.min(16)).unwrap_or(16);
        self.preprocess = profile_to_ocr_preprocess_config(profile);
        self.ocr_options = profile_to_ocr_options(profile);
        self.additional_exports = profile_to_companion_exports(profile);
        self
    }
}

impl BatchOcrConfig {
    /// Builds a [`BatchOcrConfig`] configured from `profile` writing outputs into `output_dir`.
    #[must_use]
    pub fn from_processing_profile(output_dir: PathBuf, profile: &ProcessingProfile) -> Self {
        let mut cfg = Self::new(output_dir);
        cfg.synthesis_mode = profile_synthesis_mode_for_profile(profile);
        cfg.ocr_options = profile_to_ocr_options(profile);
        cfg.preprocess = profile_to_ocr_preprocess_config(profile);
        cfg.render_dpi = profile.render_dpi.clamp(72, 600);
        cfg.additional_exports = profile_to_companion_exports(profile);
        cfg.max_concurrent_jobs = (profile.batch_concurrency > 0)
            .then_some(usize::try_from(profile.batch_concurrency.min(16)).unwrap_or(1));
        cfg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_adapters_map_presets_cleanly_to_core_requests() {
        let fast = ProcessingProfile::fast_scan();
        let pdf_fast = PdfOcrRequest::new(PathBuf::from("in.pdf"), PathBuf::from("out"))
            .with_processing_profile(&fast);
        assert_eq!(pdf_fast.render_dpi, 150);
        assert_eq!(pdf_fast.ocr_options.max_det_side_px, 640);
        assert_eq!(
            pdf_fast.synthesis_mode,
            PdfSynthesisMode::CleanDigitalReconstructed
        );
        assert!(pdf_fast
            .preprocess
            .as_ref()
            .is_some_and(|p| !p.auto_crop_page && !p.deblur && p.suppress_bleed_through));

        let book_default = ProcessingProfile::clean_digital_book();
        let pdf_book = PdfOcrRequest::new(PathBuf::from("book.pdf"), PathBuf::from("out"))
            .with_processing_profile(&book_default);
        assert_eq!(pdf_book.synthesis_mode, PdfSynthesisMode::EnhancedScanMrc);
        assert!(pdf_book.preprocess.as_ref().is_some_and(|p| {
            p.dewarp_book_spine && p.deblur && p.suppress_bleed_through && p.whiten_background
        }));

        let archival = ProcessingProfile::archival_high_accuracy();
        let img_arch = ImageOcrRequest::new(vec![PathBuf::from("scan.png")], PathBuf::from("out"))
            .with_processing_profile(&archival);
        assert!((img_arch.dpi - 300.0).abs() < 0.01);
        assert_eq!(img_arch.ocr_options.max_det_side_px, 1_280);
        assert!(img_arch
            .preprocess
            .as_ref()
            .is_some_and(|p| p.denoise && p.auto_crop_page));
        assert!(img_arch.additional_exports.contains(&OcrExportFormat::Docx));

        let mut raw_overlay = ProcessingProfile::clean_digital_book();
        raw_overlay.output_mode = ProfileOutputMode::PreserveOriginalScan;
        raw_overlay.combine_images_into_pdf = false;
        raw_overlay.compression = ProfileCompressionKind::Jpeg;
        raw_overlay.batch_concurrency = 3;
        raw_overlay
            .companion_formats
            .push(ProfileCompanionFormat::Tsv);
        raw_overlay
            .companion_formats
            .push(ProfileCompanionFormat::Xlsx);
        raw_overlay
            .companion_formats
            .push(ProfileCompanionFormat::Html);
        let img_raw = ImageOcrRequest::new(vec![PathBuf::from("a.png")], PathBuf::from("out"))
            .with_processing_profile(&raw_overlay);
        assert_eq!(img_raw.output_mode, ImageOutputMode::IndividualPdfs);
        assert_eq!(
            img_raw.synthesis_mode,
            PdfSynthesisMode::PreserveOriginalScan
        );
        assert_eq!(
            img_raw.compression,
            RasterImageCompression::Jpeg { quality: 88 }
        );
        assert!(img_raw.additional_exports.contains(&OcrExportFormat::Tsv));
        assert!(img_raw.additional_exports.contains(&OcrExportFormat::Xlsx));
        assert!(img_raw.additional_exports.contains(&OcrExportFormat::Html));
        let batch_cfg = BatchOcrConfig::from_processing_profile(PathBuf::from("out"), &raw_overlay);
        assert_eq!(batch_cfg.max_concurrent_jobs, Some(3));
        assert_eq!(
            batch_cfg.synthesis_mode,
            PdfSynthesisMode::PreserveOriginalScan
        );
        assert!(batch_cfg.additional_exports.contains(&OcrExportFormat::Tsv));
        assert!(batch_cfg
            .additional_exports
            .contains(&OcrExportFormat::Xlsx));
    }
}

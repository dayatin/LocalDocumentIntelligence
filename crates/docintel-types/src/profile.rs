//! Unified processing configuration and preset profiles shared across offline Rust engines
//! and Dart configuration UI (`4.1.1`, `REQ-OCR-001`..`REQ-REC-007`).

use serde::{Deserialize, Serialize};

use crate::{DocIntelError, DocIntelResult};

/// Canonical preset profile identifier for Fast Scan.
pub const PRESET_ID_FAST_SCAN: &str = "preset_fast_scan";
/// Canonical preset profile identifier for Clean Digital Book.
pub const PRESET_ID_CLEAN_DIGITAL_BOOK: &str = "preset_clean_digital_book";
/// Canonical preset profile identifier for Archival High-Accuracy.
pub const PRESET_ID_ARCHIVAL_HIGH_ACCURACY: &str = "preset_archival_high_accuracy";

/// Named preset category governing a [`ProcessingProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProcessingPresetKind {
    /// Low-latency draft/triage scan (`150 DPI`, tiny tier, lightweight restoration).
    FastScan,
    /// Balanced default clean-white `#FFFFFF` digital synthesis (`200 DPI`, standard tier).
    #[default]
    CleanDigitalBook,
    /// Maximum precision archival preset (`300 DPI`, accurate tier, multi-format exports).
    ArchivalHighAccuracy,
    /// User-customized profile persisted locally in SQLite.
    Custom,
}

impl ProcessingPresetKind {
    /// Stable SQLite / serialized slug.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FastScan => "fast_scan",
            Self::CleanDigitalBook => "clean_digital_book",
            Self::ArchivalHighAccuracy => "archival_high_accuracy",
            Self::Custom => "custom",
        }
    }

    /// Parses a persisted slug safely, defaulting unknown values to `Custom`.
    #[must_use]
    pub fn from_slug(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "fast_scan" => Self::FastScan,
            "clean_digital_book" => Self::CleanDigitalBook,
            "archival_high_accuracy" => Self::ArchivalHighAccuracy,
            _ => Self::Custom,
        }
    }
}

/// OCR model accuracy/memory trade-off tier matching `docintel-ai` model selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProcessingAccuracyTier {
    /// Fast INT8 / compact detector resolution (`640 px`).
    Tiny,
    /// Balanced speed & accuracy (`960 px` default).
    #[default]
    Standard,
    /// Highest precision (`1280 px` detector input + 300 DPI preset).
    Accurate,
}

/// Primary synthesized PDF output mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProfileOutputMode {
    /// Default clean `#FFFFFF` digital reconstructed PDF (`pdf_emitter.rs`).
    #[default]
    CleanDigitalReconstructed,
    /// Explicit "Preserve Original Scan" raster with invisible `3 Tr` text overlay (`SearchablePdfWriter`).
    PreserveOriginalScan,
}

/// Adaptive per-page & per-region reconstruction strategy controlling when uncertain or
/// degraded regions are preserved as clean `#FFFFFF` Stream-A raster crops vs digital text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ReconstructionStrategy {
    /// Preserve any uncertain (`conf < 0.72`) or garbled region as a clean `#FFFFFF` raster crop
    /// in-place alongside selectable high-confidence digital text and tables.
    FidelityFirst,
    /// Reconstruct all readable text, headings, lists, and tables as digital typography while
    /// preserving intact figures and replacing only severely degraded/garbled regions (`conf < 0.52`)
    /// in-place with `#FFFFFF` Stream-A crops before any full-page fallback.
    #[default]
    BalancedReconstruction,
    /// Emit 100% editable digital text/tables without region-level raster substitution (still
    /// isolating true diagrams/figures and surfacing honest uncertainty indicators).
    FullyEditable,
}

/// Stream compression strategy applied to raster streams / PDFs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProfileCompressionKind {
    /// Lossless zlib/Flate encoding for crisp sharp text and archival fidelity.
    #[default]
    Flate,
    /// Compact lossy DCT JPEG encoding suited for mobile-sized photographic scans.
    Jpeg,
    /// Balanced automatic selection based on document page modality.
    Auto,
}

/// Hardware execution provider preference propagated to ONNX Runtime (`docintel-ai`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum ProfileEpPreference {
    /// Select fastest verified hardware EP automatically with CPU fallback.
    #[default]
    Auto,
    /// Deterministic CPU execution provider only.
    CpuOnly,
    /// Windows DirectML GPU/NPU acceleration with CPU fallback.
    DirectML,
    /// Apple CoreML ANE/GPU acceleration with CPU fallback.
    CoreML,
    /// ARM/x86 XNNPACK acceleration with CPU fallback.
    Xnnpack,
}

/// Companion structured export formats selectable alongside the primary PDF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProfileCompanionFormat {
    /// Plain extracted UTF-8 text (`.txt`).
    Txt,
    /// Editable OOXML Word document (`.docx`).
    Docx,
    /// Structured JSON OCR / layout payload (`.json`).
    Json,
    /// Extracted structured tables as CSV (`.csv`).
    Csv,
    /// Extracted structured tables as TSV (`.tsv`).
    Tsv,
    /// Multi-sheet OOXML Excel workbook (`.xlsx`).
    Xlsx,
    /// Semantic GitHub-Flavored Markdown (`.md`).
    Markdown,
    /// Self-contained responsive offline HTML5 document (`.html`).
    Html,
    /// Cropped isolated diagrams/figures (`.png`).
    ExtractedFigures,
}

/// Unified end-to-end offline processing profile shared across Rust crates, SQLite storage,
/// FFI bridges, and Flutter configuration UI (`4.1.1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessingProfile {
    /// Stable profile identifier (`preset_*` for built-ins, `custom_*` for user presets).
    pub id: String,
    /// Human-readable preset label shown in UI selectors.
    pub name: String,
    /// Preset family classification.
    pub preset: ProcessingPresetKind,

    // --- OCR Accuracy & Languages ---
    /// Model accuracy tier (`Tiny`, `Standard`, `Accurate`).
    pub accuracy_tier: ProcessingAccuracyTier,
    /// Ordered BCP-47 / ISO-639 OCR language tags (e.g., `["en"]`).
    pub languages: Vec<String>,
    /// Force OCR even on PDF pages that already contain embedded digital text.
    pub force_ocr_all_pages: bool,

    // --- Semantic Layout & Reconstruction ---
    /// Enable XY-cut multi-column reading-order reconstruction.
    pub preserve_layout_columns: bool,
    /// Enable ruled and borderless table extraction/normalization.
    pub detect_tables: bool,
    /// Mask text regions and isolate non-text figures/diagrams/charts cleanly.
    pub isolate_figures: bool,
    /// Flag suspected handwritten/degraded strokes without fabricated certainty.
    pub detect_handwriting: bool,
    /// Embed SIL OFL-1.1 vector fonts into clean digital reconstructed PDFs.
    pub embed_ofl_fonts: bool,
    /// Emit OOXML provenance/uncertainty review comments in `.docx` output.
    pub include_provenance_comments: bool,
    /// Draw header shading and border grid rules around reconstructed PDF tables.
    pub draw_table_rules: bool,
    /// Emit hierarchical `/Outlines` bookmarks for reconstructed headings.
    pub emit_outlines: bool,
    /// Confidence threshold (`0.0..=1.0`, default `0.72`) below which spans flag uncertain.
    pub uncertainty_threshold: f32,

    // --- Photo-Safe Image Restoration Toggles ---
    /// Auto-correct `0° / 90° / 180° / 270°` coarse rotation and 180° `cls` orientation.
    pub auto_orient_90_180: bool,
    /// Fine projection-profile deskew (`±15°`).
    pub deskew: bool,
    /// Detect outer page edges and crop excess scanner borders cleanly.
    pub auto_crop_page: bool,
    /// Trim dark scanner margins and book-spine gutter shadows.
    pub remove_dark_margins: bool,
    /// Apply trapezoidal keystone perspective rectification when warped.
    pub rectify_perspective: bool,
    /// Edge-preserving noise suppression prior to OCR.
    pub denoise: bool,
    /// Van Herk uneven illumination and cast shadow removal.
    pub remove_shadows: bool,
    /// Sauvola-guided `#FFFFFF` paper whitening (preserves anti-aliased glyph edges).
    pub whiten_background: bool,
    /// Protect embedded color photos, stamps, and chromatic charts during whitening.
    pub preserve_color_regions: bool,
    /// Hard B&W Sauvola binarization (best for legacy archival scans / Tesseract).
    pub adaptive_threshold: bool,

    // --- Output Mode, Companion Formats & Compression ---
    /// Default Clean `#FFFFFF` Digital Reconstructed PDF vs explicit Original Scan overlay.
    pub output_mode: ProfileOutputMode,
    /// Adaptive per-page & per-region reconstruction strategy (`FidelityFirst`, `BalancedReconstruction`, `FullyEditable`).
    #[serde(default)]
    pub reconstruction_strategy: ReconstructionStrategy,
    /// Additional companion outputs written alongside the primary PDF.
    pub companion_formats: Vec<ProfileCompanionFormat>,
    /// Combine multi-image / multi-page TIFF inputs into a single multi-page PDF.
    pub combine_images_into_pdf: bool,
    /// PDF raster/overlay stream compression strategy.
    pub compression: ProfileCompressionKind,
    /// Target PDF render DPI (`72..=600`, default `200`).
    pub render_dpi: u16,

    // --- Hardware Execution & Batch Concurrency ---
    /// Preferred local hardware execution provider.
    pub ep_preference: ProfileEpPreference,
    /// Intra-pipeline worker thread hint (`0` = adaptive runtime default, max `16`).
    pub worker_threads: u32,
    /// Max concurrent batch documents (`0` = bounded `DeviceTier` default, max `16`).
    pub batch_concurrency: u32,
}

impl Default for ProcessingProfile {
    fn default() -> Self {
        Self::clean_digital_book()
    }
}

impl ProcessingProfile {
    /// Built-in preset: **Fast Scan** (low latency, 150 DPI, compact memory footprint).
    #[must_use]
    pub fn fast_scan() -> Self {
        Self {
            id: PRESET_ID_FAST_SCAN.to_string(),
            name: "Fast Scan".to_string(),
            preset: ProcessingPresetKind::FastScan,
            accuracy_tier: ProcessingAccuracyTier::Tiny,
            languages: vec!["en".to_string()],
            force_ocr_all_pages: false,
            preserve_layout_columns: true,
            detect_tables: true,
            isolate_figures: true,
            detect_handwriting: false,
            embed_ofl_fonts: true,
            include_provenance_comments: false,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.70,
            auto_orient_90_180: true,
            deskew: true,
            auto_crop_page: false,
            remove_dark_margins: false,
            rectify_perspective: false,
            denoise: false,
            remove_shadows: true,
            whiten_background: true,
            preserve_color_regions: true,
            adaptive_threshold: false,
            output_mode: ProfileOutputMode::CleanDigitalReconstructed,
            reconstruction_strategy: ReconstructionStrategy::BalancedReconstruction,
            companion_formats: vec![ProfileCompanionFormat::Txt],
            combine_images_into_pdf: true,
            compression: ProfileCompressionKind::Jpeg,
            render_dpi: 150,
            ep_preference: ProfileEpPreference::Auto,
            worker_threads: 0,
            batch_concurrency: 0,
        }
    }

    /// Built-in default preset: **Clean Digital Book** (`200 DPI`, `#FFFFFF` clean digital PDF,
    /// full photo-safe shadow/crop/deskew/perspective restoration, multi-column + tables + figures).
    #[must_use]
    pub fn clean_digital_book() -> Self {
        Self {
            id: PRESET_ID_CLEAN_DIGITAL_BOOK.to_string(),
            name: "Clean Digital Book".to_string(),
            preset: ProcessingPresetKind::CleanDigitalBook,
            accuracy_tier: ProcessingAccuracyTier::Standard,
            languages: vec!["en".to_string()],
            force_ocr_all_pages: false,
            preserve_layout_columns: true,
            detect_tables: true,
            isolate_figures: true,
            detect_handwriting: true,
            embed_ofl_fonts: true,
            include_provenance_comments: true,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.72,
            auto_orient_90_180: true,
            deskew: true,
            auto_crop_page: true,
            remove_dark_margins: true,
            rectify_perspective: true,
            denoise: false,
            remove_shadows: true,
            whiten_background: true,
            preserve_color_regions: true,
            adaptive_threshold: false,
            output_mode: ProfileOutputMode::CleanDigitalReconstructed,
            reconstruction_strategy: ReconstructionStrategy::BalancedReconstruction,
            companion_formats: vec![ProfileCompanionFormat::Txt],
            combine_images_into_pdf: true,
            compression: ProfileCompressionKind::Flate,
            render_dpi: 200,
            ep_preference: ProfileEpPreference::Auto,
            worker_threads: 0,
            batch_concurrency: 0,
        }
    }

    /// Built-in preset: **Archival High-Accuracy** (`300 DPI`, `Accurate` tier, lossless `Flate`,
    /// denoise + full restoration + `.docx` / `.md` / `.json` / `.txt` archival outputs).
    #[must_use]
    pub fn archival_high_accuracy() -> Self {
        Self {
            id: PRESET_ID_ARCHIVAL_HIGH_ACCURACY.to_string(),
            name: "Archival High-Accuracy".to_string(),
            preset: ProcessingPresetKind::ArchivalHighAccuracy,
            accuracy_tier: ProcessingAccuracyTier::Accurate,
            languages: vec!["en".to_string()],
            force_ocr_all_pages: false,
            preserve_layout_columns: true,
            detect_tables: true,
            isolate_figures: true,
            detect_handwriting: true,
            embed_ofl_fonts: true,
            include_provenance_comments: true,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.75,
            auto_orient_90_180: true,
            deskew: true,
            auto_crop_page: true,
            remove_dark_margins: true,
            rectify_perspective: true,
            denoise: true,
            remove_shadows: true,
            whiten_background: true,
            preserve_color_regions: true,
            adaptive_threshold: false,
            output_mode: ProfileOutputMode::CleanDigitalReconstructed,
            reconstruction_strategy: ReconstructionStrategy::FidelityFirst,
            companion_formats: vec![
                ProfileCompanionFormat::Txt,
                ProfileCompanionFormat::Docx,
                ProfileCompanionFormat::Markdown,
                ProfileCompanionFormat::Json,
            ],
            combine_images_into_pdf: true,
            compression: ProfileCompressionKind::Flate,
            render_dpi: 300,
            ep_preference: ProfileEpPreference::Auto,
            worker_threads: 0,
            batch_concurrency: 0,
        }
    }

    /// Returns all canonical built-in presets in display order.
    #[must_use]
    pub fn builtin_presets() -> Vec<Self> {
        vec![
            Self::fast_scan(),
            Self::clean_digital_book(),
            Self::archival_high_accuracy(),
        ]
    }

    /// Returns `true` when `id` corresponds to a protected built-in preset.
    #[must_use]
    pub fn is_builtin_id(id: &str) -> bool {
        matches!(
            id.trim(),
            PRESET_ID_FAST_SCAN | PRESET_ID_CLEAN_DIGITAL_BOOK | PRESET_ID_ARCHIVAL_HIGH_ACCURACY
        )
    }

    /// Validates all fields of the processing profile strictly.
    pub fn validate(&self) -> DocIntelResult<()> {
        let id_trimmed = self.id.trim();
        if id_trimmed.is_empty()
            || id_trimmed.len() > 64
            || !id_trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_ID",
                "profile id must be 1..=64 ASCII alphanumeric, hyphen, or underscore characters",
            ));
        }
        let name_trimmed = self.name.trim();
        if name_trimmed.is_empty() || name_trimmed.chars().count() > 64 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_NAME",
                "profile name must be 1..=64 characters",
            ));
        }
        if self.languages.is_empty() || self.languages.len() > 16 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_LANGUAGES",
                "languages must contain between 1 and 16 entries",
            ));
        }
        for lang in &self.languages {
            let trimmed = lang.trim();
            if trimmed.is_empty()
                || trimmed.len() > 32
                || !trimmed
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(DocIntelError::invalid_input(
                    "INVALID_PROFILE_LANGUAGE_TAG",
                    "language tags must be non-empty ASCII alphanumeric, hyphen, or underscore",
                ));
            }
        }
        if !self.uncertainty_threshold.is_finite()
            || !(0.0..=1.0).contains(&self.uncertainty_threshold)
        {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_UNCERTAINTY",
                "uncertainty_threshold must be within 0.0..=1.0",
            ));
        }
        if !(72..=600).contains(&self.render_dpi) {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_DPI",
                "render_dpi must be within 72..=600",
            ));
        }
        if self.worker_threads > 16 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_THREADS",
                "worker_threads must be within 0..=16",
            ));
        }
        if self.batch_concurrency > 16 {
            return Err(DocIntelError::invalid_input(
                "INVALID_PROFILE_CONCURRENCY",
                "batch_concurrency must be within 0..=16",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_presets_validate_and_round_trip_json() -> DocIntelResult<()> {
        for preset in ProcessingProfile::builtin_presets() {
            preset.validate()?;
            let encoded =
                serde_json::to_string(&preset).map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "types".to_string(),
                    code: "PROFILE_JSON".to_string(),
                    detail: format!("failed serializing preset: {err}"),
                })?;
            let decoded: ProcessingProfile =
                serde_json::from_str(&encoded).map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "types".to_string(),
                    code: "PROFILE_JSON".to_string(),
                    detail: format!("failed deserializing preset: {err}"),
                })?;
            assert_eq!(preset, decoded);
            assert!(ProcessingProfile::is_builtin_id(&preset.id));
        }
        Ok(())
    }

    #[test]
    fn profile_validation_rejects_out_of_bounds_inputs() {
        let p = ProcessingProfile {
            render_dpi: 20,
            ..Default::default()
        };
        assert!(p.validate().is_err());

        let p = ProcessingProfile {
            uncertainty_threshold: 1.5,
            ..Default::default()
        };
        assert!(p.validate().is_err());

        let p = ProcessingProfile {
            worker_threads: 99,
            ..Default::default()
        };
        assert!(p.validate().is_err());

        let p = ProcessingProfile {
            id: "../bad".to_string(),
            ..Default::default()
        };
        assert!(p.validate().is_err());

        let p = ProcessingProfile {
            languages: Vec::new(),
            ..Default::default()
        };
        assert!(p.validate().is_err());
    }
}

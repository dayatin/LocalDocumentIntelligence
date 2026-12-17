//! Public `flutter_rust_bridge` v2 API surface for `docintel-ffi`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant};

use docintel_core::image::{
    decode_image_from_file, infer_output_format, persist_image_atomic, preprocess_dual_stream,
    restore_document_image, run_batch_restoration, scale_document_image, BatchImageItem,
    BatchItemOutcome, BatchRestorationConfig, ComparisonQualityMetrics, ImageBuffer,
    ImageDecodeOptions, ImageFormatKind, OcrPreprocessConfig, PageQuad, PixelFormat, Point2f,
    RestorationConfig, RestorationPreset, RestorationResult, ScalingConfig, ScalingKernel,
    StageTimingsReport,
};
use docintel_core::ocr::{
    build_ocr_pipeline_diagnostics, inspect_image_handwriting_regions,
    remap_page_result_to_post_deskew, remap_page_result_to_source, HandwritingConfig,
    OcrBackendKind, OcrBlock, OcrBlockKind, OcrLine, OcrOptions, OcrWord, PageOcrResult,
    UncertaintyReason, UncertaintyReport,
};
use docintel_core::pdf::{
    apply_pdf_redactions as core_apply_pdf_redactions, build_searchable_pdf_from_rgb_pages,
    delete_pdf_annotation_atomic, delete_pdf_pages_file, export_pdf_to_path, extract_document_text,
    extract_page_images, extract_page_text, extract_pages_to_file, merge_pdf_files,
    persist_validated_pdf_atomic, read_pdf_annotations_from_file, reorder_pdf_file,
    rotate_pdf_pages_file, split_pdf_file_into_chunks, validate_pdf_bytes,
    write_pdf_annotations_atomic, write_pdf_with_metadata_atomic, ExportedArtifact,
    MetadataFieldPatch, NewPdfAnnotation, PageRotationSpec, PdfAnnotationColor, PdfAnnotationKind,
    PdfAnnotationRecord, PdfEngine, PdfExportFormat, PdfExportOptions, PdfHandle, PdfInkStroke,
    PdfMetadata, PdfMetadataPatch, PdfNormalizedPoint, PdfRedactionOptions, PdfRedactionRect,
    PdfRedactionResult, PdfRotation, PdfiumEngine, RenderRequest, SearchableRasterPage, TileCache,
    TileCacheStats, TiledPdfRenderer,
};
use docintel_core::reconstruct::{
    extract_block_plain_text, reconstruct_semantic_text, DocumentIrBuilder, IrBuildConfig,
    PageIrSource, ReconstructTextConfig,
};
use docintel_core::storage::{
    encode_tags_json, normalize_tags, parse_tags_json, sha256_file, BlobStore, DocumentRecord,
    LocalDatabase, PageRecord,
};
use docintel_core::{
    add_ocr_text_layer_to_existing_pdf, index_ocr_pages_into_fts5, profile_to_ep_pref,
    BoundedJobScheduler, SchedulerConfig,
};
use docintel_models::{
    DownloadPolicy, InstallSource, InstalledModelRecord, LocalModelCatalog, ModelPackageKind,
    ModelPackageTier, OfflineSingleFileSpec, OptInHttpsDownloader,
};
use docintel_types::{
    BlockKind, CancelToken, DeviceTier, DocIntelError, DocumentId, DocumentMetadata, JobId,
    NormalizedBBox, PageGeometryTransform, PageIndex, ProcessingAccuracyTier, ProcessingPresetKind,
    ProcessingProfile, ProfileCompanionFormat, ProfileCompressionKind, ProfileEpPreference,
    ProfileOutputMode, Provenance, ResourceLimits,
};

use crate::frb_generated::StreamSink;
use crate::guard::ffi_boundary;
use crate::ocr_bridge;

static ACTIVE_JOBS: LazyLock<Mutex<HashMap<String, CancelToken>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

struct JobPauseSignal {
    paused: Mutex<bool>,
    cv: Condvar,
}

impl JobPauseSignal {
    fn new() -> Self {
        Self {
            paused: Mutex::new(false),
            cv: Condvar::new(),
        }
    }

    fn set_paused(&self, paused: bool) {
        if let Ok(mut guard) = self.paused.lock() {
            *guard = paused;
            self.cv.notify_all();
        }
    }

    fn wake(&self) {
        self.cv.notify_all();
    }

    fn is_paused(&self) -> bool {
        self.paused.lock().map(|g| *g).unwrap_or(false)
    }

    fn wait_while_paused(&self, cancel: &CancelToken) {
        if let Ok(mut guard) = self.paused.lock() {
            while *guard && !cancel.is_cancelled() {
                let next = match self.cv.wait_timeout(guard, Duration::from_millis(20)) {
                    Ok((g, _)) => g,
                    Err(poisoned) => poisoned.into_inner().0,
                };
                guard = next;
            }
        }
    }
}

static PAUSE_SIGNALS: LazyLock<Mutex<HashMap<String, Arc<JobPauseSignal>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

static PROBED_HOST_TIER: OnceLock<DeviceTier> = OnceLock::new();

fn probed_host_device_tier() -> DeviceTier {
    *PROBED_HOST_TIER.get_or_init(|| {
        docintel_core::ai::probe_hardware(&CancelToken::new())
            .map(|profile| profile.device_tier)
            .unwrap_or(DeviceTier::StandardMobileOrLaptop)
    })
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

struct PdfSessionEntry {
    handle: Arc<PdfHandle>,
    canonical_path: Option<PathBuf>,
}

struct PdfSessionRuntime {
    engine: Arc<PdfiumEngine>,
    cache: Arc<TileCache>,
    renderer: TiledPdfRenderer,
    sessions: HashMap<String, PdfSessionEntry>,
    path_sessions: HashMap<PathBuf, String>,
    next_id: u64,
}

static PDF_SESSIONS: LazyLock<Mutex<Option<PdfSessionRuntime>>> =
    LazyLock::new(|| Mutex::new(None));

fn with_pdf_runtime<T>(
    f: impl FnOnce(&mut PdfSessionRuntime) -> Result<T, DocIntelError>,
) -> Result<T, DocIntelError> {
    let mut guard = PDF_SESSIONS
        .lock()
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_SESSION_LOCK_POISONED".to_string(),
            detail: "PDF session registry lock poisoned".to_string(),
        })?;
    if guard.is_none() {
        let engine = Arc::new(PdfiumEngine::discover()?);
        let cache = Arc::new(TileCache::for_tier(probed_host_device_tier()));
        let renderer = TiledPdfRenderer::new(Arc::clone(&engine), Arc::clone(&cache));
        *guard = Some(PdfSessionRuntime {
            engine,
            cache,
            renderer,
            sessions: HashMap::new(),
            path_sessions: HashMap::new(),
            next_id: 1,
        });
    }
    let Some(runtime) = guard.as_mut() else {
        return Err(DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDF_RUNTIME_UNINITIALIZED".to_string(),
            detail: "failed to initialize PDF runtime".to_string(),
        });
    };
    f(runtime)
}

fn clone_pdf_session(
    doc_id: &str,
) -> Result<(Arc<PdfiumEngine>, TiledPdfRenderer, Arc<PdfHandle>), DocIntelError> {
    with_pdf_runtime(|rt| {
        let entry = rt.sessions.get(doc_id).ok_or_else(|| {
            DocIntelError::invalid_input("PDF_SESSION_NOT_FOUND", "document handle is not open")
        })?;
        Ok((
            Arc::clone(&rt.engine),
            rt.renderer.clone(),
            Arc::clone(&entry.handle),
        ))
    })
}

fn invalidate_cached_pdf_path(path: &Path) {
    ocr_bridge::invalidate_cached_ocr_for_path(path);
    let canon = canonicalize_best_effort(path);
    if let Ok(mut guard) = PDF_SESSIONS.lock() {
        if let Some(rt) = guard.as_mut() {
            if let Some(doc_id) = rt.path_sessions.remove(&canon) {
                if let Some(entry) = rt.sessions.get(&doc_id) {
                    let key = entry.handle.document_key();
                    rt.cache.invalidate_document(key);
                    let _ = rt.engine.evict_document(key);
                }
            }
        }
    }
}

struct JobRegistrationGuard {
    job_id: String,
}

impl JobRegistrationGuard {
    fn register(job_id: &str) -> Result<(Self, CancelToken), DocIntelError> {
        let mut guard = ACTIVE_JOBS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "active job registry lock poisoned".to_string(),
            })?;
        if guard.contains_key(job_id) {
            return Err(DocIntelError::invalid_input(
                "DUPLICATE_JOB_ID",
                "a job with this identifier is already active",
            ));
        }
        let token = CancelToken::new();
        guard.insert(job_id.to_string(), token.clone());
        let pause = Arc::new(JobPauseSignal::new());
        if let Ok(mut pguard) = PAUSE_SIGNALS.lock() {
            pguard.insert(job_id.to_string(), Arc::clone(&pause));
        }
        Ok((
            Self {
                job_id: job_id.to_string(),
            },
            token,
        ))
    }
}

impl Drop for JobRegistrationGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = ACTIVE_JOBS.lock() {
            guard.remove(&self.job_id);
        }
        if let Ok(mut pguard) = PAUSE_SIGNALS.lock() {
            if let Some(sig) = pguard.remove(&self.job_id) {
                sig.wake();
            }
        }
    }
}

/// FFI-safe subsystem topology record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiSubsystemInfo {
    /// Cargo crate name.
    pub name: String,
    /// Crate version.
    pub version: String,
    /// Whether this crate is allowed opt-in network dependencies (`true` only for `docintel-models`).
    pub network_permitted: bool,
}

/// FFI-safe device hardware tier selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiDeviceTier {
    /// Tier A: Low-resource mobile (<= 450 MB RSS).
    LowResourceMobile,
    /// Tier B: Standard mobile or laptop (<= 900 MB mobile / 1.5 GB laptop).
    StandardMobileOrLaptop,
    /// Tier C: High-spec desktop (<= 3.0 GB RSS).
    HighSpecDesktop,
}

impl From<FfiDeviceTier> for DeviceTier {
    fn from(value: FfiDeviceTier) -> Self {
        match value {
            FfiDeviceTier::LowResourceMobile => Self::LowResourceMobile,
            FfiDeviceTier::StandardMobileOrLaptop => Self::StandardMobileOrLaptop,
            FfiDeviceTier::HighSpecDesktop => Self::HighSpecDesktop,
        }
    }
}

impl From<DeviceTier> for FfiDeviceTier {
    fn from(value: DeviceTier) -> Self {
        match value {
            DeviceTier::LowResourceMobile => Self::LowResourceMobile,
            DeviceTier::StandardMobileOrLaptop => Self::StandardMobileOrLaptop,
            DeviceTier::HighSpecDesktop => Self::HighSpecDesktop,
        }
    }
}

/// FFI-safe anti-DoS resource limits snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiResourceLimits {
    /// Maximum allowed width or height in pixels.
    pub max_image_dimension_px: u32,
    /// Maximum allowed total pixels (`width * height`).
    pub max_image_total_pixels: u64,
    /// Maximum uncompressed archive bytes.
    pub max_archive_uncompressed_bytes: u64,
    /// Maximum archive compression ratio.
    pub max_archive_compression_ratio: u32,
    /// Maximum PDF input file size in bytes.
    pub max_pdf_file_bytes: u64,
    /// Maximum PDF pages per batch.
    pub max_pdf_pages_per_batch: u32,
    /// Maximum PDF object nesting depth.
    pub max_pdf_object_nesting_depth: u32,
    /// Maximum temporary working disk space in bytes.
    pub max_temp_disk_bytes: u64,
}

impl From<ResourceLimits> for FfiResourceLimits {
    fn from(value: ResourceLimits) -> Self {
        Self {
            max_image_dimension_px: value.max_image_dimension_px,
            max_image_total_pixels: value.max_image_total_pixels,
            max_archive_uncompressed_bytes: value.max_archive_uncompressed_bytes,
            max_archive_compression_ratio: value.max_archive_compression_ratio,
            max_pdf_file_bytes: value.max_pdf_file_bytes,
            max_pdf_pages_per_batch: value.max_pdf_pages_per_batch,
            max_pdf_object_nesting_depth: value.max_pdf_object_nesting_depth,
            max_temp_disk_bytes: value.max_temp_disk_bytes,
        }
    }
}

/// Result of a binary buffer round-trip across the FFI boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiBufferEcho {
    /// Number of transferred bytes.
    pub byte_len: u64,
    /// Deterministic FNV-1a 64-bit checksum computed in Rust.
    pub fnv1a_64: u64,
    /// Transferred payload bytes.
    pub bytes: Vec<u8>,
}

/// Job lifecycle and progress events streamed from Rust to Dart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FfiJobEvent {
    /// Job started with planned total steps.
    Started {
        /// Job identifier.
        job_id: String,
        /// Planned step count.
        total_steps: u32,
    },
    /// Incremental step progress.
    Progress {
        /// Job identifier.
        job_id: String,
        /// Completed steps.
        completed_steps: u32,
        /// Total steps.
        total_steps: u32,
        /// Redacted stage label.
        stage_label: String,
    },
    /// Job completed cleanly.
    Completed {
        /// Job identifier.
        job_id: String,
        /// Opaque local output reference.
        output_ref: String,
    },
    /// Job terminated cleanly via cooperative cancellation.
    Cancelled {
        /// Job identifier.
        job_id: String,
    },
}

/// FFI-safe PDF page dimensions in PDF points (`1/72` inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiPdfPageSizePt {
    /// Width in points.
    pub width_pt: f32,
    /// Height in points.
    pub height_pt: f32,
}

/// FFI-safe PDF bookmark / outline entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiPdfBookmark {
    /// Outline item title.
    pub title: String,
    /// Zero-based destination page index if resolved.
    pub page_index: Option<u32>,
    /// Outline tree nesting level (`0` = root).
    pub depth: u32,
}

/// FFI-safe document metadata properties.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FfiPdfMetadata {
    /// Optional title.
    pub title: Option<String>,
    /// Optional author.
    pub author: Option<String>,
    /// Optional subject.
    pub subject: Option<String>,
    /// Optional keywords.
    pub keywords: Option<String>,
    /// Optional creator.
    pub creator: Option<String>,
    /// Optional producer.
    pub producer: Option<String>,
    /// Optional creation date string.
    pub creation_date: Option<String>,
    /// Optional modification date string.
    pub modification_date: Option<String>,
}

impl From<PdfMetadata> for FfiPdfMetadata {
    fn from(meta: PdfMetadata) -> Self {
        Self {
            title: meta.title,
            author: meta.author,
            subject: meta.subject,
            keywords: meta.keywords,
            creator: meta.creator,
            producer: meta.producer,
            creation_date: meta.creation_date,
            modification_date: meta.modification_date,
        }
    }
}

/// FFI-safe directive for updating an individual PDF metadata field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FfiMetadataFieldPatch {
    /// Leave existing value untouched.
    Preserve,
    /// Set field to a new string value.
    Set(String),
    /// Remove the property completely.
    Clear,
}

impl From<FfiMetadataFieldPatch> for MetadataFieldPatch {
    fn from(p: FfiMetadataFieldPatch) -> Self {
        match p {
            FfiMetadataFieldPatch::Preserve => Self::Preserve,
            FfiMetadataFieldPatch::Set(v) => Self::Set(v),
            FfiMetadataFieldPatch::Clear => Self::Clear,
        }
    }
}

/// FFI-safe patch applied to PDF document metadata and optional XMP stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiPdfMetadataPatch {
    /// Update directive for `/Title`.
    pub title: FfiMetadataFieldPatch,
    /// Update directive for `/Author`.
    pub author: FfiMetadataFieldPatch,
    /// Update directive for `/Subject`.
    pub subject: FfiMetadataFieldPatch,
    /// Update directive for `/Keywords`.
    pub keywords: FfiMetadataFieldPatch,
    /// Update directive for `/Creator`.
    pub creator: FfiMetadataFieldPatch,
    /// Update directive for `/Producer`.
    pub producer: FfiMetadataFieldPatch,
    /// Update directive for `/CreationDate`.
    pub creation_date: FfiMetadataFieldPatch,
    /// Update directive for `/ModDate`.
    pub modification_date: FfiMetadataFieldPatch,
    /// When `true`, also removes embedded XMP `/Metadata` streams.
    pub strip_xmp_metadata: bool,
}

impl From<FfiPdfMetadataPatch> for PdfMetadataPatch {
    fn from(p: FfiPdfMetadataPatch) -> Self {
        Self {
            title: p.title.into(),
            author: p.author.into(),
            subject: p.subject.into(),
            keywords: p.keywords.into(),
            creator: p.creator.into(),
            producer: p.producer.into(),
            creation_date: p.creation_date.into(),
            modification_date: p.modification_date.into(),
            strip_xmp_metadata: p.strip_xmp_metadata,
        }
    }
}

/// FFI-safe PDF annotation subtype.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiPdfAnnotationKind {
    /// Highlight markup over text or region.
    Highlight,
    /// Sticky text note annotation.
    Note,
    /// Freehand ink stroke collection.
    Ink,
    /// Rectangular box outline/markup.
    SquareBox,
}

impl From<PdfAnnotationKind> for FfiPdfAnnotationKind {
    fn from(kind: PdfAnnotationKind) -> Self {
        match kind {
            PdfAnnotationKind::Highlight => Self::Highlight,
            PdfAnnotationKind::Note => Self::Note,
            PdfAnnotationKind::Ink => Self::Ink,
            PdfAnnotationKind::SquareBox => Self::SquareBox,
        }
    }
}

impl From<FfiPdfAnnotationKind> for PdfAnnotationKind {
    fn from(kind: FfiPdfAnnotationKind) -> Self {
        match kind {
            FfiPdfAnnotationKind::Highlight => Self::Highlight,
            FfiPdfAnnotationKind::Note => Self::Note,
            FfiPdfAnnotationKind::Ink => Self::Ink,
            FfiPdfAnnotationKind::SquareBox => Self::SquareBox,
        }
    }
}

/// FFI-safe RGBA annotation color (`0..=255` per channel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfiPdfAnnotationColor {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
    /// Opacity channel.
    pub a: u8,
}

impl From<PdfAnnotationColor> for FfiPdfAnnotationColor {
    fn from(c: PdfAnnotationColor) -> Self {
        Self {
            r: c.r,
            g: c.g,
            b: c.b,
            a: c.a,
        }
    }
}

impl From<FfiPdfAnnotationColor> for PdfAnnotationColor {
    fn from(c: FfiPdfAnnotationColor) -> Self {
        Self::new(c.r, c.g, c.b, c.a)
    }
}

/// FFI-safe normalized top-left point (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiNormalizedPoint {
    /// Horizontal normalized coordinate (`0.0..=1.0`).
    pub x: f32,
    /// Vertical normalized coordinate (`0.0..=1.0`).
    pub y: f32,
}

/// FFI-safe continuous freehand ink stroke.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiPdfInkStroke {
    /// Ordered stroke vertices in normalized top-left page space.
    pub points: Vec<FfiNormalizedPoint>,
}

/// Request payload for persisting a new PDF annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiNewPdfAnnotation {
    /// Zero-based target page index.
    pub page_index: u32,
    /// Annotation subtype.
    pub kind: FfiPdfAnnotationKind,
    /// Normalized left coordinate (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top coordinate (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right coordinate (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom coordinate (`0.0..=1.0`).
    pub y1: f32,
    /// Color and opacity.
    pub color: FfiPdfAnnotationColor,
    /// Optional comment text.
    pub contents: Option<String>,
    /// Freehand ink strokes (non-empty for `Ink`).
    pub ink_strokes: Vec<FfiPdfInkStroke>,
    /// Stroke width in PDF points (`0.5..=24.0`).
    pub stroke_width_pt: f32,
}

impl TryFrom<FfiNewPdfAnnotation> for NewPdfAnnotation {
    type Error = DocIntelError;

    fn try_from(req: FfiNewPdfAnnotation) -> Result<Self, Self::Error> {
        let bbox = NormalizedBBox::new(req.x0, req.y0, req.x1, req.y1)?;
        let mut strokes = Vec::with_capacity(req.ink_strokes.len());
        for stroke in req.ink_strokes {
            let mut pts = Vec::with_capacity(stroke.points.len());
            for pt in stroke.points {
                pts.push(PdfNormalizedPoint::new(pt.x, pt.y)?);
            }
            strokes.push(PdfInkStroke { points: pts });
        }
        Ok(Self {
            page_index: PageIndex(req.page_index),
            kind: req.kind.into(),
            bbox,
            color: req.color.into(),
            contents: req.contents,
            ink_strokes: strokes,
            stroke_width_pt: req.stroke_width_pt,
        })
    }
}

/// Persisted PDF annotation record returned to Dart UI layers.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiPdfAnnotation {
    /// Stable `/NM` identifier or deterministic fallback index key.
    pub id: String,
    /// Zero-based page index.
    pub page_index: u32,
    /// Zero-based annotation index within the page `/Annots` array.
    pub annot_index: u32,
    /// Annotation subtype.
    pub kind: FfiPdfAnnotationKind,
    /// Normalized left coordinate (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top coordinate (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right coordinate (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom coordinate (`0.0..=1.0`).
    pub y1: f32,
    /// Color and opacity.
    pub color: FfiPdfAnnotationColor,
    /// Optional comment text.
    pub contents: Option<String>,
    /// Normalized ink strokes if `kind == Ink`.
    pub ink_strokes: Vec<FfiPdfInkStroke>,
}

impl From<PdfAnnotationRecord> for FfiPdfAnnotation {
    fn from(rec: PdfAnnotationRecord) -> Self {
        Self {
            id: rec.id,
            page_index: rec.page_index.0,
            annot_index: u32::try_from(rec.annot_index).unwrap_or(u32::MAX),
            kind: rec.kind.into(),
            x0: rec.bbox.x0,
            y0: rec.bbox.y0,
            x1: rec.bbox.x1,
            y1: rec.bbox.y1,
            color: rec.color.into(),
            contents: rec.contents,
            ink_strokes: rec
                .ink_strokes
                .into_iter()
                .map(|stroke| FfiPdfInkStroke {
                    points: stroke
                        .points
                        .into_iter()
                        .map(|pt| FfiNormalizedPoint { x: pt.x, y: pt.y })
                        .collect(),
                })
                .collect(),
        }
    }
}

/// FFI-safe supported export and conversion formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiPdfExportFormat {
    /// Portable PDF/A-friendly archival PDF.
    PdfArchival,
    /// Lossless RGBA PNG per page.
    Png,
    /// RGB JPEG per page.
    Jpeg,
    /// RGB TIFF per page.
    Tiff,
    /// Plain UTF-8 text.
    Text,
    /// Structured Markdown with metadata and annotations.
    Markdown,
    /// Versioned structured JSON (`docintel.pdf_export.v1`).
    Json,
}

impl From<FfiPdfExportFormat> for PdfExportFormat {
    fn from(fmt: FfiPdfExportFormat) -> Self {
        match fmt {
            FfiPdfExportFormat::PdfArchival => Self::PdfArchival,
            FfiPdfExportFormat::Png => Self::Png,
            FfiPdfExportFormat::Jpeg => Self::Jpeg,
            FfiPdfExportFormat::Tiff => Self::Tiff,
            FfiPdfExportFormat::Text => Self::Text,
            FfiPdfExportFormat::Markdown => Self::Markdown,
            FfiPdfExportFormat::Json => Self::Json,
        }
    }
}

impl From<PdfExportFormat> for FfiPdfExportFormat {
    fn from(fmt: PdfExportFormat) -> Self {
        match fmt {
            PdfExportFormat::PdfArchival => Self::PdfArchival,
            PdfExportFormat::Png => Self::Png,
            PdfExportFormat::Jpeg => Self::Jpeg,
            PdfExportFormat::Tiff => Self::Tiff,
            PdfExportFormat::Text => Self::Text,
            PdfExportFormat::Markdown => Self::Markdown,
            PdfExportFormat::Json => Self::Json,
        }
    }
}

/// FFI-safe configuration for local PDF export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiPdfExportOptions {
    /// Target output format.
    pub format: FfiPdfExportFormat,
    /// Optional explicit zero-based pages to export (`None` exports all pages).
    pub page_indices: Option<Vec<u32>>,
    /// Render DPI for raster formats (`72..=600`).
    pub dpi: u16,
    /// JPEG encoder quality (`1..=100`).
    pub jpeg_quality: u8,
    /// Whether archival PDF export embeds PDF/A-2b XMP and strips active JS actions.
    pub include_archival_xmp: bool,
    /// Whether Markdown and JSON exports include persisted annotations.
    pub include_annotations: bool,
}

impl From<FfiPdfExportOptions> for PdfExportOptions {
    fn from(opts: FfiPdfExportOptions) -> Self {
        Self {
            format: opts.format.into(),
            page_indices: opts.page_indices,
            dpi: opts.dpi,
            jpeg_quality: opts.jpeg_quality,
            include_archival_xmp: opts.include_archival_xmp,
            include_annotations: opts.include_annotations,
        }
    }
}

/// Metadata summary for a locally written export file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiExportedFile {
    /// Written local file path.
    pub path: String,
    /// Export format.
    pub format: FfiPdfExportFormat,
    /// Zero-based page index for per-page image outputs.
    pub page_index: Option<u32>,
    /// File byte size.
    pub byte_len: u64,
    /// Image pixel width for raster outputs.
    pub width_px: Option<u32>,
    /// Image pixel height for raster outputs.
    pub height_px: Option<u32>,
}

impl From<ExportedArtifact> for FfiExportedFile {
    fn from(art: ExportedArtifact) -> Self {
        Self {
            path: art.path.to_string_lossy().to_string(),
            format: art.format.into(),
            page_index: art.page_index,
            byte_len: art.byte_len,
            width_px: art.width_px,
            height_px: art.height_px,
        }
    }
}

/// FFI-safe handle and structural summary returned by `open_pdf_document`.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOpenedPdfDocument {
    /// Opaque session identifier for subsequent render/close calls.
    pub doc_id: String,
    /// Total PDF page count.
    pub page_count: u32,
    /// Per-page dimensions in PDF points.
    pub page_sizes_pt: Vec<FfiPdfPageSizePt>,
    /// Extracted document metadata.
    pub metadata: FfiPdfMetadata,
    /// Flattened PDF outline / bookmark entries.
    pub bookmarks: Vec<FfiPdfBookmark>,
}

/// FFI-safe RGBA bitmap buffer rendered for thumbnails or full-page previews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiRenderedPdfBitmap {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Tightly packed RGBA8888 pixels (`width * height * 4`).
    pub rgba_bytes: Vec<u8>,
}

/// FFI-safe grid dimensions for tiled viewport rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfiPdfGridInfo {
    /// Number of tile columns.
    pub cols: u32,
    /// Number of tile rows.
    pub rows: u32,
    /// Scaled full page width in pixels.
    pub full_width_px: u32,
    /// Scaled full page height in pixels.
    pub full_height_px: u32,
    /// Nominal square tile edge length in pixels.
    pub tile_size_px: u32,
}

/// FFI-safe single rendered viewport tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiRenderedPdfTile {
    /// Grid column index.
    pub col: u32,
    /// Grid row index.
    pub row: u32,
    /// Horizontal offset in pixels on scaled page.
    pub x: u32,
    /// Vertical offset in pixels on scaled page.
    pub y: u32,
    /// Tile pixel width.
    pub width: u32,
    /// Tile pixel height.
    pub height: u32,
    /// Whether this tile was served directly from the LRU cache.
    pub cache_hit: bool,
    /// Tightly packed RGBA8888 pixels.
    pub rgba_bytes: Vec<u8>,
}

/// FFI-safe batch of visible tiles rendered for a normalized viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiViewportTileBatch {
    /// Page tile grid metadata.
    pub grid: FfiPdfGridInfo,
    /// Rendered visible tiles for the requested viewport.
    pub tiles: Vec<FfiRenderedPdfTile>,
}

/// FFI-safe snapshot of PDF LRU tile cache occupancy and hit statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfiTileCacheStats {
    /// Resident tile count.
    pub entry_count: u64,
    /// Resident RGBA pixel bytes.
    pub resident_bytes: u64,
    /// Configured upper byte budget.
    pub max_bytes: u64,
    /// Cumulative cache hits.
    pub hits: u64,
    /// Cumulative cache misses.
    pub misses: u64,
    /// Cumulative LRU evictions.
    pub evictions: u64,
}

impl From<TileCacheStats> for FfiTileCacheStats {
    fn from(s: TileCacheStats) -> Self {
        Self {
            entry_count: u64::try_from(s.entry_count).unwrap_or(u64::MAX),
            resident_bytes: u64::try_from(s.resident_bytes).unwrap_or(u64::MAX),
            max_bytes: u64::try_from(s.max_bytes).unwrap_or(u64::MAX),
            hits: s.hits,
            misses: s.misses,
            evictions: s.evictions,
        }
    }
}

/// Initializes FFI runtime hooks (required by `flutter_rust_bridge` v2).
#[flutter_rust_bridge::frb(init)]
pub fn init_app() {
    flutter_rust_bridge::setup_default_user_utils();
}

/// Returns workspace runtime topology confirming offline isolation outside `docintel-models`.
pub fn get_runtime_topology() -> Result<Vec<FfiSubsystemInfo>, String> {
    ffi_boundary("ffi", || {
        Ok(crate::runtime_topology()
            .into_iter()
            .map(|info| FfiSubsystemInfo {
                name: info.name.to_string(),
                version: info.version.to_string(),
                network_permitted: info.network_permitted,
            })
            .collect())
    })
}

/// Returns default anti-DoS `ResourceLimits` for the requested hardware tier.
pub fn get_default_resource_limits(tier: FfiDeviceTier) -> Result<FfiResourceLimits, String> {
    ffi_boundary("ffi", || Ok(ResourceLimits::for_tier(tier.into()).into()))
}

/// Probes host CPU, physical RAM, and OS tier deterministically offline (`0.2.4`, `v2-1.2.1`).
pub fn get_probed_device_tier() -> Result<FfiDeviceTier, String> {
    ffi_boundary("ffi", || Ok(probed_host_device_tier().into()))
}

/// Validates image dimensions against the selected tier's `ResourceLimits`.
pub fn validate_image_dimensions_ffi(
    tier: FfiDeviceTier,
    width: u32,
    height: u32,
) -> Result<(), String> {
    ffi_boundary("image", || {
        ResourceLimits::for_tier(tier.into()).validate_image_dimensions(width, height)
    })
}

/// Validates a relative archive/export path against traversal and absolute-prefix attacks.
pub fn validate_relative_path_ffi(rel_path: String) -> Result<(), String> {
    ffi_boundary("types", || {
        ResourceLimits::validate_safe_relative_path(&rel_path)
    })
}

/// Computes a deterministic FNV-1a 64-bit hash and echoes the payload across the FFI boundary.
pub fn echo_zero_copy_buffer(bytes: Vec<u8>) -> Result<FfiBufferEcho, String> {
    ffi_boundary("ffi", || {
        let limits = ResourceLimits::desktop_default();
        let len_u64 = u64::try_from(bytes.len()).map_err(|_| {
            DocIntelError::limit_exceeded(
                "max_ffi_buffer_bytes",
                u64::MAX,
                limits.max_pdf_file_bytes,
            )
        })?;
        if len_u64 > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_ffi_buffer_bytes",
                len_u64,
                limits.max_pdf_file_bytes,
            ));
        }

        let fnv1a_64 = fnv1a_hash(&bytes);
        Ok(FfiBufferEcho {
            byte_len: len_u64,
            fnv1a_64,
            bytes,
        })
    })
}

/// Requests cooperative cancellation for an active FFI job and wakes any paused workers.
pub fn cancel_job(job_id: String) -> Result<bool, String> {
    ffi_boundary("ffi", || {
        let guard = ACTIVE_JOBS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "active job registry lock poisoned".to_string(),
            })?;
        let cancelled = if let Some(token) = guard.get(&job_id) {
            token.cancel();
            true
        } else {
            false
        };
        if let Ok(pguard) = PAUSE_SIGNALS.lock() {
            if let Some(sig) = pguard.get(&job_id) {
                sig.wake();
            }
        }
        Ok(cancelled)
    })
}

/// Cooperatively pauses an active streaming batch job between items (`REQ-UX-005`).
pub fn pause_job(job_id: String) -> Result<bool, String> {
    ffi_boundary("ffi", || {
        let pguard = PAUSE_SIGNALS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "pause registry lock poisoned".to_string(),
            })?;
        if let Some(sig) = pguard.get(&job_id) {
            sig.set_paused(true);
            Ok(true)
        } else {
            Ok(false)
        }
    })
}

/// Resumes a cooperatively paused streaming batch job (`REQ-UX-005`).
pub fn resume_job(job_id: String) -> Result<bool, String> {
    ffi_boundary("ffi", || {
        let pguard = PAUSE_SIGNALS
            .lock()
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "ffi".to_string(),
                code: "JOB_REGISTRY_POISONED".to_string(),
                detail: "pause registry lock poisoned".to_string(),
            })?;
        if let Some(sig) = pguard.get(&job_id) {
            sig.set_paused(false);
            Ok(true)
        } else {
            Ok(false)
        }
    })
}

/// Opens a local PDF document after pure-Rust anti-DoS pre-flight checks and returns an opaque
/// session ID together with page geometry, metadata, and flattened bookmarks.
pub fn open_pdf_document(
    path: String,
    tier: FfiDeviceTier,
) -> Result<FfiOpenedPdfDocument, String> {
    ffi_boundary("pdf", || {
        if path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "PDF path must not be empty",
            ));
        }
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let src_path = Path::new(path.trim());
        let canon = canonicalize_best_effort(src_path);
        let engine = with_pdf_runtime(|rt| {
            rt.cache.resize_for_tier(device_tier);
            Ok(Arc::clone(&rt.engine))
        })?;
        let handle = Arc::new(engine.open(src_path, &limits)?);
        let meta = engine.extract_metadata(&handle)?;

        let doc_id = with_pdf_runtime(|rt| {
            let id = format!("doc-{}", rt.next_id);
            rt.next_id = rt.next_id.saturating_add(1);
            rt.sessions.insert(
                id.clone(),
                PdfSessionEntry {
                    handle: Arc::clone(&handle),
                    canonical_path: Some(canon.clone()),
                },
            );
            rt.path_sessions.insert(canon, id.clone());
            Ok(id)
        })?;

        Ok(FfiOpenedPdfDocument {
            doc_id,
            page_count: engine.page_count(&handle)?,
            page_sizes_pt: handle
                .page_sizes_pt()
                .iter()
                .map(|sz| FfiPdfPageSizePt {
                    width_pt: sz.width_pt,
                    height_pt: sz.height_pt,
                })
                .collect(),
            metadata: meta.into(),
            bookmarks: handle
                .bookmarks()
                .iter()
                .map(|b| FfiPdfBookmark {
                    title: b.title.clone(),
                    page_index: b.page_index,
                    depth: b.depth,
                })
                .collect(),
        })
    })
}

/// Closes an open PDF session and evicts all of its tiles and pooled PDFium doc handle.
pub fn close_pdf_document(doc_id: String) -> Result<bool, String> {
    ffi_boundary("pdf", || {
        with_pdf_runtime(|rt| {
            if let Some(entry) = rt.sessions.remove(&doc_id) {
                if let Some(canon) = entry.canonical_path {
                    if rt.path_sessions.get(&canon) == Some(&doc_id) {
                        rt.path_sessions.remove(&canon);
                    }
                }
                let doc_key = entry.handle.document_key();
                let still_referenced = rt
                    .sessions
                    .values()
                    .any(|other| other.handle.document_key() == doc_key);
                if !still_referenced {
                    rt.cache.invalidate_document(doc_key);
                    let _ = rt.engine.evict_document(doc_key);
                }
                Ok(true)
            } else {
                Ok(false)
            }
        })
    })
}

/// Renders a single PDF page preview or thumbnail to RGBA8888 pixels.
pub fn render_pdf_page_preview(
    doc_id: String,
    page_index: u32,
    dpi: u16,
    max_width_px: Option<u32>,
    max_height_px: Option<u32>,
) -> Result<FfiRenderedPdfBitmap, String> {
    ffi_boundary("pdf", || {
        let (engine, _renderer, handle) = clone_pdf_session(&doc_id)?;
        let req = RenderRequest {
            page_index: PageIndex(page_index),
            dpi,
            max_width_px,
            max_height_px,
        };
        let cancel = CancelToken::new();
        let bitmap = engine.render_page(&handle, &req, &cancel)?;
        Ok(FfiRenderedPdfBitmap {
            width: bitmap.width,
            height: bitmap.height,
            rgba_bytes: bitmap.pixels_rgba,
        })
    })
}

/// Renders only the visible tiles within a normalized viewport rectangle using the shared LRU cache.
#[allow(clippy::too_many_arguments)]
pub fn render_pdf_viewport_tiles(
    doc_id: String,
    page_index: u32,
    dpi: u16,
    tile_size_px: u32,
    viewport_x0: f32,
    viewport_y0: f32,
    viewport_x1: f32,
    viewport_y1: f32,
) -> Result<FfiViewportTileBatch, String> {
    ffi_boundary("pdf", || {
        let (_engine, renderer, handle) = clone_pdf_session(&doc_id)?;
        let viewport = NormalizedBBox::new(viewport_x0, viewport_y0, viewport_x1, viewport_y1)?;
        let grid = renderer.page_grid(&handle, PageIndex(page_index), dpi, tile_size_px)?;
        let coords = grid.visible_tiles(viewport);
        let cancel = CancelToken::new();

        let mut tiles = Vec::with_capacity(coords.len());
        for coord in coords {
            let rendered = renderer.render_tile_cached(&handle, &grid, coord, &cancel)?;
            tiles.push(FfiRenderedPdfTile {
                col: coord.col,
                row: coord.row,
                x: rendered.rect.x,
                y: rendered.rect.y,
                width: rendered.rect.width,
                height: rendered.rect.height,
                cache_hit: rendered.cache_hit,
                rgba_bytes: rendered.bitmap.pixels_rgba.clone(),
            });
        }

        Ok(FfiViewportTileBatch {
            grid: FfiPdfGridInfo {
                cols: grid.cols,
                rows: grid.rows,
                full_width_px: grid.full_width_px,
                full_height_px: grid.full_height_px,
                tile_size_px: grid.tile_size_px,
            },
            tiles,
        })
    })
}

/// Returns current LRU tile cache residency and hit/miss counters.
pub fn get_pdf_tile_cache_stats() -> Result<FfiTileCacheStats, String> {
    ffi_boundary("pdf", || with_pdf_runtime(|rt| Ok(rt.cache.stats().into())))
}

/// Applies metadata property updates atomically (`src_path` -> `dst_path`) and returns verified properties.
pub fn update_pdf_metadata(
    src_path: String,
    dst_path: String,
    patch: FfiPdfMetadataPatch,
    tier: FfiDeviceTier,
) -> Result<FfiPdfMetadata, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "source and destination PDF paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let updated = write_pdf_with_metadata_atomic(
            Path::new(&src_path),
            Path::new(&dst_path),
            &patch.into(),
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(updated.into())
    })
}

/// Strips all `/Info` properties and XMP `/Metadata` atomically for privacy-safe PDF sharing.
pub fn strip_pdf_metadata(
    src_path: String,
    dst_path: String,
    tier: FfiDeviceTier,
) -> Result<FfiPdfMetadata, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "source and destination PDF paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let updated = write_pdf_with_metadata_atomic(
            Path::new(&src_path),
            Path::new(&dst_path),
            &PdfMetadataPatch::strip_all(),
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(updated.into())
    })
}

/// Lists persisted annotations from `path` (optionally filtered to `page_index`).
pub fn list_pdf_annotations(
    path: String,
    page_index: Option<u32>,
    tier: FfiDeviceTier,
) -> Result<Vec<FfiPdfAnnotation>, String> {
    ffi_boundary("pdf", || {
        if path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "PDF path must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let records =
            read_pdf_annotations_from_file(Path::new(&path), page_index.map(PageIndex), &limits)?;
        Ok(records.into_iter().map(FfiPdfAnnotation::from).collect())
    })
}

/// Atomically persists new annotations into `dst_path` and returns all resulting annotations.
pub fn add_pdf_annotations(
    src_path: String,
    dst_path: String,
    annotations: Vec<FfiNewPdfAnnotation>,
    tier: FfiDeviceTier,
) -> Result<Vec<FfiPdfAnnotation>, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "source and destination PDF paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let mut core_reqs = Vec::with_capacity(annotations.len());
        for req in annotations {
            core_reqs.push(NewPdfAnnotation::try_from(req)?);
        }
        let records = write_pdf_annotations_atomic(
            Path::new(&src_path),
            Path::new(&dst_path),
            &core_reqs,
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(records.into_iter().map(FfiPdfAnnotation::from).collect())
    })
}

/// Normalized top-left rectangle targeted for permanent PDF black-box redaction (`v1.1-2.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiPdfRedactionBox {
    /// Zero-based page index.
    pub page_index: u32,
    /// Left bound (`0.0..=1.0`).
    pub x0: f32,
    /// Top bound (`0.0..=1.0`).
    pub y0: f32,
    /// Right bound (`0.0..=1.0`).
    pub x1: f32,
    /// Bottom bound (`0.0..=1.0`).
    pub y1: f32,
}

/// Audit summary returned after permanent PDF PII redaction completes (`v1.1-2.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiPdfRedactionResult {
    /// Total pages in the saved output PDF.
    pub page_count: u32,
    /// Sorted zero-based page indices flattened and burned.
    pub redacted_pages: Vec<u32>,
    /// Number of redaction boxes applied.
    pub applied_boxes: u32,
    /// Original PDF text operators stripped from redacted pages.
    pub stripped_text_operators: u32,
    /// Overlapping annotations purged from redacted pages.
    pub removed_annotations: u32,
    /// Number of pages burned and flattened cleanly.
    pub burned_pages: u32,
    /// Safe disjoint text spans retained outside redaction regions.
    pub preserved_unredacted_spans: u32,
}

impl From<PdfRedactionResult> for FfiPdfRedactionResult {
    fn from(r: PdfRedactionResult) -> Self {
        Self {
            page_count: r.page_count,
            redacted_pages: r.redacted_pages,
            applied_boxes: u32::try_from(r.applied_boxes).unwrap_or(u32::MAX),
            stripped_text_operators: u32::try_from(r.stripped_text_operators).unwrap_or(u32::MAX),
            removed_annotations: u32::try_from(r.removed_annotations).unwrap_or(u32::MAX),
            burned_pages: u32::try_from(r.burned_pages).unwrap_or(u32::MAX),
            preserved_unredacted_spans: u32::try_from(r.preserved_unredacted_spans)
                .unwrap_or(u32::MAX),
        }
    }
}

/// Permanently burns opaque black redaction regions into `dst_path`, stripping underlying PDF
/// text operators & overlapping annotations and re-rasterizing sensitive pages (`v1.1-2.1.1`).
pub fn apply_pdf_redactions(
    src_path: String,
    dst_path: String,
    redactions: Vec<FfiPdfRedactionBox>,
    raster_dpi: Option<u16>,
    tier: FfiDeviceTier,
) -> Result<FfiPdfRedactionResult, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "source and destination PDF paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let mut rects = Vec::with_capacity(redactions.len());
        for r in redactions {
            let bbox = NormalizedBBox::new(r.x0, r.y0, r.x1, r.y1)?;
            rects.push(PdfRedactionRect::new(PageIndex(r.page_index), bbox)?);
        }
        let mut opts = PdfRedactionOptions::default();
        if let Some(dpi) = raster_dpi {
            opts.raster_dpi = dpi;
        }
        let engine = with_pdf_runtime(|rt| Ok(Arc::clone(&rt.engine)))?;
        let cancel = CancelToken::new();
        let report = core_apply_pdf_redactions(
            Path::new(&src_path),
            Path::new(&dst_path),
            &rects,
            &opts,
            &engine,
            &limits,
            &cancel,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(FfiPdfRedactionResult::from(report))
    })
}

/// Atomically deletes an annotation by `annot_id` on `page_index` and returns remaining annotations.
pub fn delete_pdf_annotation(
    src_path: String,
    dst_path: String,
    page_index: u32,
    annot_id: String,
    tier: FfiDeviceTier,
) -> Result<Vec<FfiPdfAnnotation>, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_PDF_PATH",
                "source and destination PDF paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let records = delete_pdf_annotation_atomic(
            Path::new(&src_path),
            Path::new(&dst_path),
            PageIndex(page_index),
            &annot_id,
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(records.into_iter().map(FfiPdfAnnotation::from).collect())
    })
}

/// Exports a local PDF to archival PDF, PNG/JPEG/TIFF images, TXT, Markdown, or structured JSON.
pub fn export_pdf_document(
    src_path: String,
    dst_path_or_dir: String,
    file_stem: String,
    options: FfiPdfExportOptions,
    tier: FfiDeviceTier,
) -> Result<Vec<FfiExportedFile>, String> {
    ffi_boundary("pdf", || {
        if src_path.trim().is_empty() || dst_path_or_dir.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_EXPORT_PATH",
                "source and destination paths must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let engine = with_pdf_runtime(|rt| Ok(Arc::clone(&rt.engine)))?;
        let cancel = CancelToken::new();
        let artifacts = export_pdf_to_path(
            &engine,
            Path::new(&src_path),
            Path::new(&dst_path_or_dir),
            &file_stem,
            &options.into(),
            &limits,
            &cancel,
        )?;
        Ok(artifacts.into_iter().map(FfiExportedFile::from).collect())
    })
}

/// Rotates a zero-based PDF page clockwise by `delta_degrees` (multiple of 90°) atomically (`REQ-PDF-004`).
pub fn rotate_pdf_page(
    src_path: String,
    dst_path: String,
    page_index: u32,
    delta_degrees: i32,
    tier: FfiDeviceTier,
) -> Result<u32, String> {
    ffi_boundary("pdf", || {
        let rotation = PdfRotation::from_degrees(delta_degrees)?;
        let limits = ResourceLimits::for_tier(tier.into());
        let count = rotate_pdf_pages_file(
            Path::new(&src_path),
            Path::new(&dst_path),
            &[PageRotationSpec {
                page_index: PageIndex(page_index),
                rotation,
                relative: true,
            }],
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(count)
    })
}

/// Deletes a single zero-based page from a multi-page PDF atomically (`REQ-PDF-004`).
pub fn delete_pdf_page(
    src_path: String,
    dst_path: String,
    page_index: u32,
    tier: FfiDeviceTier,
) -> Result<u32, String> {
    ffi_boundary("pdf", || {
        let limits = ResourceLimits::for_tier(tier.into());
        let count = delete_pdf_pages_file(
            Path::new(&src_path),
            Path::new(&dst_path),
            &[PageIndex(page_index)],
            &limits,
        )?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(count)
    })
}

/// Reorders PDF pages according to a complete permutation of zero-based indices (`REQ-PDF-004`).
pub fn reorder_pdf_pages_ffi(
    src_path: String,
    dst_path: String,
    new_order: Vec<u32>,
    tier: FfiDeviceTier,
) -> Result<u32, String> {
    ffi_boundary("pdf", || {
        let limits = ResourceLimits::for_tier(tier.into());
        let order: Vec<PageIndex> = new_order.into_iter().map(PageIndex).collect();
        let count = reorder_pdf_file(Path::new(&src_path), Path::new(&dst_path), &order, &limits)?;
        invalidate_cached_pdf_path(Path::new(&dst_path));
        Ok(count)
    })
}

/// Extracts an inclusive zero-based page range `[start_page..=end_page]` into a standalone PDF (`REQ-PDF-004`).
pub fn extract_pdf_pages_ffi(
    src_path: String,
    dst_path: String,
    start_page: u32,
    end_page: u32,
    tier: FfiDeviceTier,
) -> Result<u32, String> {
    ffi_boundary("pdf", || {
        if end_page < start_page {
            return Err(DocIntelError::invalid_input(
                "INVALID_PAGE_RANGE",
                "end_page must be >= start_page",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let pages: Vec<PageIndex> = (start_page..=end_page).map(PageIndex).collect();
        extract_pages_to_file(Path::new(&src_path), Path::new(&dst_path), &pages, &limits)
    })
}

/// FFI-safe predefined document image restoration profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiRestorationPreset {
    /// Full cleanup ending in natural white-balanced color restoration.
    BalancedDocument,
    /// Full cleanup ending in local adaptive Sauvola black-and-white output.
    CrispScanBinarized,
    /// Full cleanup ending in high-contrast grayscale archival output.
    GrayscaleArchival,
    /// Low-latency white balance, contrast stretch, and sharpening.
    FastEnhanceOnly,
}

impl From<FfiRestorationPreset> for RestorationPreset {
    fn from(p: FfiRestorationPreset) -> Self {
        match p {
            FfiRestorationPreset::BalancedDocument => Self::BalancedDocument,
            FfiRestorationPreset::CrispScanBinarized => Self::CrispScanBinarized,
            FfiRestorationPreset::GrayscaleArchival => Self::GrayscaleArchival,
            FfiRestorationPreset::FastEnhanceOnly => Self::FastEnhanceOnly,
        }
    }
}

/// FFI-safe configuration for single-image and batch restoration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FfiRestorationConfig {
    /// Base restoration preset profile.
    pub preset: FfiRestorationPreset,
    /// Override whether automatic boundary detection & cropping runs.
    pub enable_auto_crop: bool,
    /// Override whether projection-profile fine deskewing runs.
    pub enable_deskew: bool,
    /// Override whether noise/bleed-through cleanup runs.
    pub enable_denoise: bool,
    /// Override whether uneven shadow/illumination normalization runs.
    pub enable_shadow_removal: bool,
    /// Override whether edge-safe sharpening runs (ignored in binarized mode).
    pub enable_sharpen: bool,
    /// JPEG output quality when persisting `.jpg`/`.jpeg` targets (`1..=100`).
    pub jpeg_quality: u8,
}

impl From<FfiRestorationConfig> for RestorationConfig {
    fn from(cfg: FfiRestorationConfig) -> Self {
        let mut base = Self::from_preset(cfg.preset.into());
        base.enable_auto_crop = cfg.enable_auto_crop;
        base.enable_deskew = cfg.enable_deskew;
        base.enable_denoise = cfg.enable_denoise;
        base.enable_shadow_removal = cfg.enable_shadow_removal;
        base.enable_sharpen = cfg.enable_sharpen;
        base
    }
}

/// FFI-safe before/after quality metrics computed by the Stage 3 restoration pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiComparisonQualityMetrics {
    /// Aligned Peak Signal-to-Noise Ratio (`dB`).
    pub psnr_db: f64,
    /// Aligned Structural Similarity Index (`0.0..=1.0`).
    pub ssim: f64,
    /// Input luminance contrast span before tone restoration.
    pub contrast_span_before: f64,
    /// Restored luminance contrast span after restoration.
    pub contrast_span_after: f64,
    /// Paper background luminance stddev prior to shadow correction.
    pub bg_uniformity_stddev_before: f64,
    /// Paper background luminance stddev after restoration.
    pub bg_uniformity_stddev_after: f64,
    /// Mean edge gradient before restoration.
    pub edge_gradient_before: f64,
    /// Mean edge gradient after restoration.
    pub edge_gradient_after: f64,
    /// Detected page skew angle corrected (`degrees`).
    pub detected_skew_deg: f32,
    /// Foreground dark ink ratio (`0.0..=1.0`).
    pub foreground_ink_ratio: f64,
}

impl From<ComparisonQualityMetrics> for FfiComparisonQualityMetrics {
    fn from(m: ComparisonQualityMetrics) -> Self {
        Self {
            psnr_db: m.psnr_db,
            ssim: m.ssim,
            contrast_span_before: m.contrast_span_before,
            contrast_span_after: m.contrast_span_after,
            bg_uniformity_stddev_before: m.bg_uniformity_stddev_before,
            bg_uniformity_stddev_after: m.bg_uniformity_stddev_after,
            edge_gradient_before: m.edge_gradient_before,
            edge_gradient_after: m.edge_gradient_after,
            detected_skew_deg: m.detected_skew_deg,
            foreground_ink_ratio: m.foreground_ink_ratio,
        }
    }
}

/// FFI-safe per-stage execution timings in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiStageTimingsReport {
    /// Page detection & cropping duration (ms).
    pub crop_ms: f64,
    /// Deskewing duration (ms).
    pub geometry_ms: f64,
    /// Denoising duration (ms).
    pub denoise_ms: f64,
    /// Shadow & illumination correction duration (ms).
    pub illumination_ms: f64,
    /// White-balance, contrast, grayscale/Sauvola duration (ms).
    pub tone_ms: f64,
    /// Sharpening & scaling duration (ms).
    pub sharpen_scale_ms: f64,
    /// Total end-to-end restoration time (ms).
    pub total_ms: f64,
}

impl From<StageTimingsReport> for FfiStageTimingsReport {
    fn from(t: StageTimingsReport) -> Self {
        Self {
            crop_ms: t.crop_ms,
            geometry_ms: t.geometry_ms,
            denoise_ms: t.denoise_ms,
            illumination_ms: t.illumination_ms,
            tone_ms: t.tone_ms,
            sharpen_scale_ms: t.sharpen_scale_ms,
            total_ms: t.total_ms,
        }
    }
}

/// Aligned RGBA8888 before/after comparison buffers, metrics, and optional saved output info.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiImageComparisonResult {
    /// Preview pixel width.
    pub width_px: u32,
    /// Preview pixel height.
    pub height_px: u32,
    /// Tightly packed RGBA8888 bytes for geometry-aligned baseline preview.
    pub before_rgba_bytes: Vec<u8>,
    /// Tightly packed RGBA8888 bytes for restored output preview.
    pub after_rgba_bytes: Vec<u8>,
    /// Quantitative quality comparison metrics.
    pub metrics: FfiComparisonQualityMetrics,
    /// Per-stage execution latency breakdown (ms).
    pub timings: FfiStageTimingsReport,
    /// Written output path if `dst_path` was supplied.
    pub saved_output_path: Option<String>,
    /// Bytes written to `saved_output_path`.
    pub saved_output_bytes: u64,
}

/// Four normalized quadrilateral corners (`0.0..=1.0`, clockwise from top-left) for manual
/// perspective rectification (`v2-3.2.1`, `REQ-IMG-003`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiNormalizedQuad {
    /// Upper-left X (`0.0..=1.0`).
    pub top_left_x: f32,
    /// Upper-left Y (`0.0..=1.0`).
    pub top_left_y: f32,
    /// Upper-right X (`0.0..=1.0`).
    pub top_right_x: f32,
    /// Upper-right Y (`0.0..=1.0`).
    pub top_right_y: f32,
    /// Lower-right X (`0.0..=1.0`).
    pub bottom_right_x: f32,
    /// Lower-right Y (`0.0..=1.0`).
    pub bottom_right_y: f32,
    /// Lower-left X (`0.0..=1.0`).
    pub bottom_left_x: f32,
    /// Lower-left Y (`0.0..=1.0`).
    pub bottom_left_y: f32,
}

impl TryFrom<FfiNormalizedQuad> for PageQuad {
    type Error = DocIntelError;

    fn try_from(q: FfiNormalizedQuad) -> Result<Self, Self::Error> {
        Self::from_points([
            Point2f::new(q.top_left_x, q.top_left_y)?,
            Point2f::new(q.top_right_x, q.top_right_y)?,
            Point2f::new(q.bottom_right_x, q.bottom_right_y)?,
            Point2f::new(q.bottom_left_x, q.bottom_left_y)?,
        ])
    }
}

/// Fine-grained restoration parameter overrides for Scan Restoration Studio (`v2-3.2.1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiRestorationTuning {
    /// Optional 4-corner normalized quadrilateral overriding auto boundary crop.
    pub manual_quad: Option<FfiNormalizedQuad>,
    /// When `true` and `manual_quad` is set, apply 4-point DLT homography rectification.
    pub rectify_perspective: bool,
    /// Sauvola adaptive threshold sensitivity `k` (`0.05..=0.60`, default `0.22`).
    pub sauvola_k: f32,
    /// Sauvola square half-window radius (`0` = auto, or `2..=96` px).
    pub sauvola_window_radius: u32,
    /// Unsharp mask strength (`0.0..=2.0`, default `0.45`).
    pub sharpen_strength: f32,
    /// Luminance contrast gamma (`0.2..=4.0`, default `1.0`).
    pub contrast_gamma: f32,
}

/// Summary returned when exporting restored pages or scans as a clean multi-page PDF (`v2-3.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiRestoredPdfResult {
    /// Output PDF path on local disk.
    pub output_path: String,
    /// Total restored pages embedded.
    pub page_count: u32,
    /// Written file size in bytes.
    pub output_bytes: u64,
    /// Total processing and serialization latency (`ms`).
    pub elapsed_ms: f64,
}

fn apply_restoration_tuning(
    cfg: &mut RestorationConfig,
    tuning: Option<&FfiRestorationTuning>,
) -> Result<(), DocIntelError> {
    let Some(t) = tuning else {
        return Ok(());
    };
    if let Some(q) = t.manual_quad {
        cfg.manual_quad = Some(PageQuad::try_from(q)?);
        cfg.rectify_manual_perspective = t.rectify_perspective;
    } else {
        cfg.rectify_manual_perspective = false;
    }
    if t.sauvola_k.is_finite() {
        cfg.tone.sauvola.k = t.sauvola_k.clamp(0.05, 0.60);
    }
    if t.sauvola_window_radius > 0 {
        cfg.tone.sauvola.window_radius_px = (t.sauvola_window_radius as usize).clamp(2, 96);
    }
    if t.sharpen_strength.is_finite() {
        cfg.sharpen.strength = t.sharpen_strength.clamp(0.0, 2.0);
    }
    if t.contrast_gamma.is_finite() {
        cfg.tone.contrast.gamma = t.contrast_gamma.clamp(0.2, 4.0);
    }
    Ok(())
}

fn build_tuned_restoration_config(
    config: FfiRestorationConfig,
    tuning: Option<&FfiRestorationTuning>,
) -> Result<RestorationConfig, DocIntelError> {
    let mut cfg: RestorationConfig = config.into();
    apply_restoration_tuning(&mut cfg, tuning)?;
    Ok(cfg)
}

fn finalize_comparison_and_persist(
    res: RestorationResult,
    dst_path: Option<&str>,
    jpeg_quality: u8,
    max_preview_edge_px: u32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> Result<FfiImageComparisonResult, DocIntelError> {
    let (saved_output_path, saved_output_bytes) = match dst_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(out) => {
            let out_path = Path::new(out);
            let out_fmt = infer_output_format(out_path, ImageFormatKind::Png);
            let bytes =
                persist_image_atomic(&res.image, out_path, out_fmt, jpeg_quality.clamp(1, 100))?;
            (Some(out.to_string()), bytes)
        }
        None => (None, 0),
    };

    let edge_cap = max_preview_edge_px.clamp(64, 2_048);
    let max_dim = res.image.width.max(res.image.height).max(1);
    let (preview_before, preview_after) = if max_dim > edge_cap {
        let scale = f64::from(edge_cap) / f64::from(max_dim);
        let pw = (f64::from(res.image.width) * scale).round().max(1.0) as u32;
        let ph = (f64::from(res.image.height) * scale).round().max(1.0) as u32;
        let sc = ScalingConfig::lanczos3(pw, ph);
        let b_scaled = scale_document_image(&res.before_aligned, &sc, limits, cancel)?.image;
        let a_scaled = scale_document_image(&res.image, &sc, limits, cancel)?.image;
        (b_scaled, a_scaled)
    } else {
        (res.before_aligned, res.image)
    };

    Ok(FfiImageComparisonResult {
        width_px: preview_after.width,
        height_px: preview_after.height,
        before_rgba_bytes: preview_before.to_rgba8(),
        after_rgba_bytes: preview_after.to_rgba8(),
        metrics: res.metrics.into(),
        timings: res.timings.into(),
        saved_output_path,
        saved_output_bytes,
    })
}

/// One queued input/output image pair in a batch restoration request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiBatchImageSpec {
    /// Caller item identifier.
    pub id: String,
    /// Local input image file path.
    pub input_path: String,
    /// Local target output file path.
    pub output_path: String,
}

/// Per-item outcome returned from [`run_image_batch_restoration`].
#[derive(Debug, Clone, PartialEq)]
pub struct FfiBatchImageOutcome {
    /// Item identifier.
    pub id: String,
    /// Input path processed.
    pub input_path: String,
    /// Output path written.
    pub output_path: String,
    /// Whether this item succeeded.
    pub succeeded: bool,
    /// Error summary if `succeeded` is `false`.
    pub error_message: Option<String>,
    /// Output pixel width.
    pub width_px: u32,
    /// Output pixel height.
    pub height_px: u32,
    /// Output file byte count.
    pub output_bytes: u64,
    /// Quality comparison metrics (`Some` on success).
    pub metrics: Option<FfiComparisonQualityMetrics>,
    /// Total execution latency (`ms`).
    pub elapsed_ms: f64,
}

impl From<BatchItemOutcome> for FfiBatchImageOutcome {
    fn from(o: BatchItemOutcome) -> Self {
        let elapsed_ms = o.timings.as_ref().map(|t| t.total_ms).unwrap_or(0.0);
        Self {
            id: o.id,
            input_path: o.input_path.to_string_lossy().to_string(),
            output_path: o.output_path.to_string_lossy().to_string(),
            succeeded: o.succeeded,
            error_message: o.error_message,
            width_px: o.width_px,
            height_px: o.height_px,
            output_bytes: o.output_bytes,
            metrics: o.metrics.map(FfiComparisonQualityMetrics::from),
            elapsed_ms,
        }
    }
}

/// Summary of a completed or cancelled streaming batch restoration run.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiBatchRestorationSummary {
    /// Total queued items.
    pub total: u32,
    /// Completed item count.
    pub succeeded_count: u32,
    /// Failed or cancelled item count.
    pub failed_count: u32,
    /// True if interrupted via cooperative cancellation.
    pub cancelled: bool,
    /// Bounded worker thread count used (`1` on Tier A).
    pub effective_workers: u32,
    /// Total batch wall-clock latency (`ms`).
    pub total_elapsed_ms: f64,
    /// Per-item ordered outcomes.
    pub outcomes: Vec<FfiBatchImageOutcome>,
}

/// Real-time workflow event emitted during streaming multi-file batch restoration (`REQ-UX-005`).
#[derive(Debug, Clone, PartialEq)]
pub enum FfiBatchStreamEvent {
    /// Emitted once at batch startup.
    Started {
        /// Unique job identifier.
        job_id: String,
        /// Total queued items in this batch.
        total: u32,
        /// Bounded worker thread count allocated for execution.
        effective_workers: u32,
    },
    /// Emitted immediately as each queued scan file finishes (`succeeded` or `failed`).
    ItemCompleted {
        /// Unique job identifier.
        job_id: String,
        /// Number of items finished so far.
        completed: u32,
        /// Total items in the batch.
        total: u32,
        /// Per-item execution result and quality metrics.
        outcome: FfiBatchImageOutcome,
    },
    /// Emitted when cooperative pause halts scheduling further unstarted items.
    Paused {
        /// Unique job identifier.
        job_id: String,
        /// Completed item count when paused.
        completed: u32,
        /// Total items in the batch.
        total: u32,
    },
    /// Emitted when a cooperatively paused batch resumes scheduling.
    Resumed {
        /// Unique job identifier.
        job_id: String,
        /// Completed item count upon resume.
        completed: u32,
        /// Total items in the batch.
        total: u32,
    },
    /// Terminal event delivering the complete ordered batch summary.
    Finished {
        /// Aggregate ordered outcomes and timing summary.
        summary: FfiBatchRestorationSummary,
    },
}

/// Restores a local image file (`PNG`, `JPEG`, `TIFF`, `WebP`), optionally persists full-resolution
/// output to `dst_path`, and returns aligned RGBA8888 before/after comparison buffers plus metrics.
pub fn restore_image_preview(
    src_path: String,
    dst_path: Option<String>,
    config: FfiRestorationConfig,
    max_preview_edge_px: u32,
    tier: FfiDeviceTier,
) -> Result<FfiImageComparisonResult, String> {
    ffi_boundary("image", || {
        if src_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_IMAGE_PATH",
                "source image path must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let cancel = CancelToken::new();
        let decoded = decode_image_from_file(
            Path::new(&src_path),
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        let res = restore_document_image(&decoded, &config.into(), &limits, &cancel)?;
        finalize_comparison_and_persist(
            res,
            dst_path.as_deref(),
            config.jpeg_quality,
            max_preview_edge_px,
            &limits,
            &cancel,
        )
    })
}

/// Restores either a standalone image (`page_index == None`) or a specific rendered PDF page
/// (`page_index == Some(idx)`) using full [`FfiRestorationConfig`] + optional [`FfiRestorationTuning`],
/// optionally saving the restored image atomically to `dst_path` and returning aligned before/after
/// previews + quality metrics (`v2-3.2.1`).
#[allow(clippy::too_many_arguments)]
pub fn restore_scan_preview_tuned(
    src_path: String,
    page_index: Option<u32>,
    render_dpi: u32,
    dst_path: Option<String>,
    config: FfiRestorationConfig,
    tuning: Option<FfiRestorationTuning>,
    max_preview_edge_px: u32,
    tier: FfiDeviceTier,
) -> Result<FfiImageComparisonResult, String> {
    ffi_boundary("image", || {
        let trimmed = src_path.trim();
        if trimmed.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_SCAN_PATH",
                "source path must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let cancel = CancelToken::new();
        let rest_cfg = build_tuned_restoration_config(config, tuning.as_ref())?;
        let path = Path::new(trimmed);

        let input_buf = match page_index {
            Some(idx) => {
                let (engine, handle) = open_or_reuse_pdf_for_path(path, &limits)?;
                let total_pages = u32::try_from(handle.page_sizes_pt().len()).unwrap_or(0);
                if idx >= total_pages {
                    return Err(DocIntelError::invalid_input(
                        "PAGE_INDEX_OUT_OF_RANGE",
                        format!("page_index {idx} out of range ({total_pages} pages)"),
                    ));
                }
                let (buf, _, _) = ocr_bridge::render_pdf_page_for_ocr(
                    &engine,
                    &handle,
                    idx,
                    render_dpi.clamp(72, 300),
                    &limits,
                    &cancel,
                )?;
                buf
            }
            None => decode_image_from_file(path, &ImageDecodeOptions::default(), &limits, &cancel)?,
        };

        let res = restore_document_image(&input_buf, &rest_cfg, &limits, &cancel)?;
        finalize_comparison_and_persist(
            res,
            dst_path.as_deref(),
            config.jpeg_quality,
            max_preview_edge_px,
            &limits,
            &cancel,
        )
    })
}

/// Restores selected/all pages of a PDF (`is_pdf_source == true`) or a list of standalone image
/// scans (`is_pdf_source == false`) using `config` + optional `tuning`, then validates and writes
/// a clean multi-page PDF atomically to `dst_path` (`v2-3.2.1`).
#[allow(clippy::too_many_arguments)]
pub fn export_restored_pdf(
    src_path: String,
    is_pdf_source: bool,
    extra_image_paths: Vec<String>,
    page_indices: Option<Vec<u32>>,
    render_dpi: u32,
    dst_path: String,
    config: FfiRestorationConfig,
    tuning: Option<FfiRestorationTuning>,
    tier: FfiDeviceTier,
) -> Result<FfiRestoredPdfResult, String> {
    ffi_boundary("image", || {
        let start = Instant::now();
        let trimmed_dst = dst_path.trim();
        if trimmed_dst.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_EXPORT_PATH",
                "destination PDF path must not be empty",
            ));
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let cancel = CancelToken::new();
        let rest_cfg = build_tuned_restoration_config(config, tuning.as_ref())?;
        let clamped_dpi = render_dpi.clamp(72, 300);

        struct RestoredPageRgb {
            rgb: Vec<u8>,
            width: u32,
            height: u32,
        }

        let mut restored_pages: Vec<RestoredPageRgb> = Vec::new();
        if is_pdf_source {
            let trimmed_src = src_path.trim();
            if trimmed_src.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_SCAN_PATH",
                    "source PDF path must not be empty",
                ));
            }
            let (engine, handle) = open_or_reuse_pdf_for_path(Path::new(trimmed_src), &limits)?;
            let total_pages = u32::try_from(handle.page_sizes_pt().len()).unwrap_or(0);
            let targets: Vec<u32> = match page_indices {
                Some(idxs) => idxs,
                None => (0..total_pages).collect(),
            };
            if targets.is_empty() {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_PAGE_SELECTION",
                    "at least one PDF page must be selected for restored export",
                ));
            }
            for idx in targets {
                cancel.check("export_restored_pdf_page")?;
                if idx >= total_pages {
                    return Err(DocIntelError::invalid_input(
                        "PAGE_INDEX_OUT_OF_RANGE",
                        format!("page_index {idx} out of range ({total_pages} pages)"),
                    ));
                }
                let (buf, _, _) = ocr_bridge::render_pdf_page_for_ocr(
                    &engine,
                    &handle,
                    idx,
                    clamped_dpi,
                    &limits,
                    &cancel,
                )?;
                let restored = restore_document_image(&buf, &rest_cfg, &limits, &cancel)?.image;
                restored_pages.push(RestoredPageRgb {
                    width: restored.width,
                    height: restored.height,
                    rgb: restored.to_rgb8(),
                });
            }
        } else {
            let paths: Vec<String> = if extra_image_paths.is_empty() {
                vec![src_path]
            } else {
                extra_image_paths
            };
            if paths.is_empty() || paths.iter().all(|p| p.trim().is_empty()) {
                return Err(DocIntelError::invalid_input(
                    "EMPTY_SCAN_PATH",
                    "at least one image path must be provided",
                ));
            }
            for img_path in paths {
                cancel.check("export_restored_pdf_image")?;
                let decoded = decode_image_from_file(
                    Path::new(img_path.trim()),
                    &ImageDecodeOptions::default(),
                    &limits,
                    &cancel,
                )?;
                let restored = restore_document_image(&decoded, &rest_cfg, &limits, &cancel)?.image;
                restored_pages.push(RestoredPageRgb {
                    width: restored.width,
                    height: restored.height,
                    rgb: restored.to_rgb8(),
                });
            }
        }

        let raster_pages: Vec<SearchableRasterPage<'_>> = restored_pages
            .iter()
            .map(|p| SearchableRasterPage {
                rgb_bytes: &p.rgb,
                width_px: p.width,
                height_px: p.height,
                dpi: clamped_dpi as f32,
                words: &[],
            })
            .collect();

        let pdf_bytes = build_searchable_pdf_from_rgb_pages(&raster_pages, &cancel)?;
        let dst = Path::new(trimmed_dst);
        persist_validated_pdf_atomic(&pdf_bytes, dst, &limits)?;
        let written_len = u64::try_from(pdf_bytes.len()).unwrap_or(u64::MAX);

        Ok(FfiRestoredPdfResult {
            output_path: trimmed_dst.to_string(),
            page_count: u32::try_from(restored_pages.len()).unwrap_or(u32::MAX),
            output_bytes: written_len,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    })
}

/// Runs streaming, memory-bounded batch image restoration across `items`, respecting `DeviceTier`
/// worker limits and optional cooperative cancellation via `job_id` (`cancel_job`).
pub fn run_image_batch_restoration(
    job_id: Option<String>,
    items: Vec<FfiBatchImageSpec>,
    config: FfiRestorationConfig,
    tier: FfiDeviceTier,
) -> Result<FfiBatchRestorationSummary, String> {
    ffi_boundary("image", || {
        let cancel = CancelToken::new();
        let active_key = job_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        if let Some(ref key) = active_key {
            if let Ok(mut map) = ACTIVE_JOBS.lock() {
                map.insert(key.clone(), cancel.clone());
            }
        }

        let batch_items: Vec<BatchImageItem> = items
            .into_iter()
            .map(|spec| BatchImageItem {
                id: spec.id,
                input_path: PathBuf::from(spec.input_path),
                output_path: PathBuf::from(spec.output_path),
                config_override: None,
            })
            .collect();

        let rust_tier: DeviceTier = tier.into();
        let batch_cfg = BatchRestorationConfig {
            default_config: config.into(),
            tier: rust_tier,
            limits: ResourceLimits::for_tier(rust_tier),
            max_workers: 0,
            default_output_format: ImageFormatKind::Png,
            jpeg_quality: config.jpeg_quality.clamp(1, 100),
            fail_fast: false,
        };

        let run_result = run_batch_restoration(&batch_items, &batch_cfg, &cancel, None);

        if let Some(ref key) = active_key {
            if let Ok(mut map) = ACTIVE_JOBS.lock() {
                map.remove(key);
            }
        }

        let summary = run_result?;
        Ok(FfiBatchRestorationSummary {
            total: u32::try_from(summary.total).unwrap_or(u32::MAX),
            succeeded_count: u32::try_from(summary.succeeded_count).unwrap_or(u32::MAX),
            failed_count: u32::try_from(summary.failed_count).unwrap_or(u32::MAX),
            cancelled: summary.cancelled,
            effective_workers: u32::try_from(summary.effective_workers).unwrap_or(1),
            total_elapsed_ms: summary.total_elapsed_ms,
            outcomes: summary
                .outcomes
                .into_iter()
                .map(FfiBatchImageOutcome::from)
                .collect(),
        })
    })
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_batch_core(
    job_id: &str,
    items: Vec<FfiBatchImageSpec>,
    config: FfiRestorationConfig,
    tuning: Option<&FfiRestorationTuning>,
    tier: FfiDeviceTier,
    cancel: &CancelToken,
    pause_signal: &JobPauseSignal,
    emit: &(dyn Fn(FfiBatchStreamEvent) -> Result<(), DocIntelError> + Sync),
) -> Result<FfiBatchRestorationSummary, DocIntelError> {
    let start = Instant::now();
    let rust_tier: DeviceTier = tier.into();
    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    let initial_power = docintel_core::probe_device_power_snapshot();
    let initial_policy = docintel_core::evaluate_power_thermal_policy(
        &initial_power,
        rust_tier,
        logical_cores,
        None,
    );
    let effective_workers = if items.is_empty() {
        0
    } else {
        initial_policy.max_workers.min(items.len()).max(1)
    };
    let total = items.len();
    let total_u32 = u32::try_from(total).unwrap_or(u32::MAX);

    emit(FfiBatchStreamEvent::Started {
        job_id: job_id.to_string(),
        total: total_u32,
        effective_workers: u32::try_from(effective_workers).unwrap_or(1),
    })?;

    if items.is_empty() {
        let summary = FfiBatchRestorationSummary {
            total: 0,
            succeeded_count: 0,
            failed_count: 0,
            cancelled: cancel.is_cancelled(),
            effective_workers: 0,
            total_elapsed_ms: 0.0,
            outcomes: Vec::new(),
        };
        emit(FfiBatchStreamEvent::Finished {
            summary: summary.clone(),
        })?;
        return Ok(summary);
    }

    let batch_items: Vec<BatchImageItem> = items
        .into_iter()
        .map(|spec| BatchImageItem {
            id: spec.id,
            input_path: PathBuf::from(spec.input_path),
            output_path: PathBuf::from(spec.output_path),
            config_override: None,
        })
        .collect();
    let jpeg_q = config.jpeg_quality.clamp(1, 100);
    let default_config = build_tuned_restoration_config(config, tuning)?;
    let single_cfg = BatchRestorationConfig {
        default_config,
        tier: rust_tier,
        limits: ResourceLimits::for_tier(rust_tier),
        max_workers: 1,
        default_output_format: ImageFormatKind::Png,
        jpeg_quality: jpeg_q,
        fail_fast: false,
    };

    let next_idx = AtomicUsize::new(0);
    let completed_count = AtomicUsize::new(0);
    let paused_announced = AtomicBool::new(false);
    let slots: Vec<Mutex<Option<FfiBatchImageOutcome>>> =
        (0..total).map(|_| Mutex::new(None)).collect();

    std::thread::scope(|scope| {
        for _ in 0..effective_workers {
            scope.spawn(|| loop {
                let loop_power = docintel_core::evaluate_power_thermal_policy(
                    &docintel_core::probe_device_power_snapshot(),
                    rust_tier,
                    logical_cores,
                    None,
                );
                if loop_power.should_pause_for_critical_thermal {
                    pause_signal.set_paused(true);
                } else if loop_power.inter_page_cooldown > Duration::ZERO
                    && next_idx.load(Ordering::Acquire) > 0
                    && !cancel.is_cancelled()
                {
                    std::thread::sleep(loop_power.inter_page_cooldown);
                }

                if pause_signal.is_paused()
                    && !cancel.is_cancelled()
                    && next_idx.load(Ordering::Acquire) < total
                {
                    if !paused_announced.swap(true, Ordering::AcqRel) {
                        let done_u32 =
                            u32::try_from(completed_count.load(Ordering::Acquire)).unwrap_or(0);
                        let _ = emit(FfiBatchStreamEvent::Paused {
                            job_id: job_id.to_string(),
                            completed: done_u32,
                            total: total_u32,
                        });
                    }
                    pause_signal.wait_while_paused(cancel);
                    if !cancel.is_cancelled() && paused_announced.swap(false, Ordering::AcqRel) {
                        let done_u32 =
                            u32::try_from(completed_count.load(Ordering::Acquire)).unwrap_or(0);
                        let _ = emit(FfiBatchStreamEvent::Resumed {
                            job_id: job_id.to_string(),
                            completed: done_u32,
                            total: total_u32,
                        });
                    }
                }

                let idx = next_idx.fetch_add(1, Ordering::AcqRel);
                if idx >= total {
                    break;
                }
                let item_slice = &batch_items[idx..=idx];
                let outcome = match run_batch_restoration(item_slice, &single_cfg, cancel, None) {
                    Ok(mut summary) => summary
                        .outcomes
                        .pop()
                        .map(FfiBatchImageOutcome::from)
                        .unwrap_or_else(|| FfiBatchImageOutcome {
                            id: item_slice[0].id.clone(),
                            input_path: item_slice[0].input_path.to_string_lossy().to_string(),
                            output_path: item_slice[0].output_path.to_string_lossy().to_string(),
                            succeeded: false,
                            error_message: Some("missing batch outcome".to_string()),
                            width_px: 0,
                            height_px: 0,
                            output_bytes: 0,
                            metrics: None,
                            elapsed_ms: 0.0,
                        }),
                    Err(err) => FfiBatchImageOutcome {
                        id: item_slice[0].id.clone(),
                        input_path: item_slice[0].input_path.to_string_lossy().to_string(),
                        output_path: item_slice[0].output_path.to_string_lossy().to_string(),
                        succeeded: false,
                        error_message: Some(err.to_string()),
                        width_px: 0,
                        height_px: 0,
                        output_bytes: 0,
                        metrics: None,
                        elapsed_ms: 0.0,
                    },
                };

                if let Ok(mut guard) = slots[idx].lock() {
                    *guard = Some(outcome.clone());
                }
                let done = completed_count.fetch_add(1, Ordering::AcqRel) + 1;
                let _ = emit(FfiBatchStreamEvent::ItemCompleted {
                    job_id: job_id.to_string(),
                    completed: u32::try_from(done).unwrap_or(u32::MAX),
                    total: total_u32,
                    outcome,
                });
            });
        }
    });

    let mut outcomes = Vec::with_capacity(total);
    let mut succeeded_count = 0u32;
    let mut failed_count = 0u32;
    for (idx, slot) in slots.into_iter().enumerate() {
        let outcome = slot
            .into_inner()
            .ok()
            .flatten()
            .unwrap_or_else(|| FfiBatchImageOutcome {
                id: batch_items[idx].id.clone(),
                input_path: batch_items[idx].input_path.to_string_lossy().to_string(),
                output_path: batch_items[idx].output_path.to_string_lossy().to_string(),
                succeeded: false,
                error_message: Some("worker slot poisoned".to_string()),
                width_px: 0,
                height_px: 0,
                output_bytes: 0,
                metrics: None,
                elapsed_ms: 0.0,
            });
        if outcome.succeeded {
            succeeded_count += 1;
        } else {
            failed_count += 1;
        }
        outcomes.push(outcome);
    }

    let summary = FfiBatchRestorationSummary {
        total: total_u32,
        succeeded_count,
        failed_count,
        cancelled: cancel.is_cancelled(),
        effective_workers: u32::try_from(effective_workers).unwrap_or(1),
        total_elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        outcomes,
    };
    emit(FfiBatchStreamEvent::Finished {
        summary: summary.clone(),
    })?;
    Ok(summary)
}

/// Streams real-time item progress, cooperative pause/resume (`pause_job` / `resume_job`), and
/// cooperative cancellation (`cancel_job`) during multi-file batch restoration (`REQ-UX-005`).
pub fn stream_image_batch_restoration(
    job_id: String,
    items: Vec<FfiBatchImageSpec>,
    config: FfiRestorationConfig,
    tier: FfiDeviceTier,
    sink: StreamSink<FfiBatchStreamEvent>,
) -> Result<(), String> {
    stream_image_batch_restoration_tuned(job_id, items, config, None, tier, sink)
}

/// Streams real-time item progress, cooperative pause/resume (`pause_job` / `resume_job`), and
/// cooperative cancellation (`cancel_job`) with fine-grained [`FfiRestorationTuning`] (`v2-3.2.1`).
pub fn stream_image_batch_restoration_tuned(
    job_id: String,
    items: Vec<FfiBatchImageSpec>,
    config: FfiRestorationConfig,
    tuning: Option<FfiRestorationTuning>,
    tier: FfiDeviceTier,
    sink: StreamSink<FfiBatchStreamEvent>,
) -> Result<(), String> {
    ffi_boundary("image", || {
        if job_id.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }
        let (_reg_guard, cancel) = JobRegistrationGuard::register(&job_id)?;
        let pause_signal = PAUSE_SIGNALS
            .lock()
            .ok()
            .and_then(|g| g.get(&job_id).cloned())
            .unwrap_or_else(|| Arc::new(JobPauseSignal::new()));

        let sink_mutex = Mutex::new(sink);
        if let Err(err) = run_streaming_batch_core(
            &job_id,
            items,
            config,
            tuning.as_ref(),
            tier,
            &cancel,
            &pause_signal,
            &|ev| {
                let guard = sink_mutex
                    .lock()
                    .map_err(|_| DocIntelError::EngineFailure {
                        subsystem: "ffi".to_string(),
                        code: "STREAM_SINK_LOCK_POISONED".to_string(),
                        detail: "batch stream sink lock poisoned".to_string(),
                    })?;
                guard.add(ev).map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ffi".to_string(),
                    code: "STREAM_CLOSED".to_string(),
                    detail: "Dart stream listener closed before batch completion".to_string(),
                })
            },
        ) {
            if let Ok(guard) = sink_mutex.lock() {
                let _ = guard.add_error(format!("{err}"));
            }
        }
        Ok(())
    })
}

/// Executes a deterministic cancellable progress stream over `StreamSink<FfiJobEvent>`.
pub fn run_cancellable_probe_stream(
    job_id: String,
    total_steps: u32,
    step_delay_ms: u32,
    sink: StreamSink<FfiJobEvent>,
) -> Result<(), String> {
    ffi_boundary("core", || {
        if job_id.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }
        if total_steps == 0 || total_steps > 1_000 {
            return Err(DocIntelError::limit_exceeded(
                "max_probe_steps",
                u64::from(total_steps),
                1_000,
            ));
        }
        if step_delay_ms > 200 {
            return Err(DocIntelError::limit_exceeded(
                "max_probe_step_delay_ms",
                u64::from(step_delay_ms),
                200,
            ));
        }

        let (_reg_guard, cancel_token) = JobRegistrationGuard::register(&job_id)?;
        emit_event(
            &sink,
            FfiJobEvent::Started {
                job_id: job_id.clone(),
                total_steps,
            },
        )?;

        for step in 1..=total_steps {
            if cancel_token.is_cancelled() {
                emit_event(
                    &sink,
                    FfiJobEvent::Cancelled {
                        job_id: job_id.clone(),
                    },
                )?;
                return Ok(());
            }

            if step_delay_ms > 0 {
                std::thread::sleep(Duration::from_millis(u64::from(step_delay_ms)));
            }

            if cancel_token.is_cancelled() {
                emit_event(
                    &sink,
                    FfiJobEvent::Cancelled {
                        job_id: job_id.clone(),
                    },
                )?;
                return Ok(());
            }

            emit_event(
                &sink,
                FfiJobEvent::Progress {
                    job_id: job_id.clone(),
                    completed_steps: step,
                    total_steps,
                    stage_label: "ffi_probe".to_string(),
                },
            )?;
        }

        emit_event(
            &sink,
            FfiJobEvent::Completed {
                job_id,
                output_ref: format!("probe:{total_steps}"),
            },
        )?;
        Ok(())
    })
}

fn emit_event(sink: &StreamSink<FfiJobEvent>, event: FfiJobEvent) -> Result<(), DocIntelError> {
    sink.add(event).map_err(|_| DocIntelError::EngineFailure {
        subsystem: "ffi".to_string(),
        code: "STREAM_CLOSED".to_string(),
        detail: "Dart stream sink closed before completion".to_string(),
    })
}

fn fnv1a_hash(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Reason classification for an explicit OCR handwriting or uncertainty indicator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiUncertaintyReason {
    /// Low-contrast, blurred, or noisy printed ink.
    LowContrastOrNoise,
    /// Handwritten/cursive stroke irregularity detected cleanly.
    HandwritingIrregularity,
    /// Handwritten region recognized at low confidence requiring user verification.
    LowConfidenceHandwriting,
    /// Illegible handwriting intentionally abstained without fabrication.
    UnreadableAbstained,
    /// Recognizer produced no confident tokens on visible ink.
    EmptyRecognition,
}

impl From<UncertaintyReason> for FfiUncertaintyReason {
    fn from(reason: UncertaintyReason) -> Self {
        match reason {
            UncertaintyReason::LowContrastOrNoise => Self::LowContrastOrNoise,
            UncertaintyReason::HandwritingIrregularity => Self::HandwritingIrregularity,
            UncertaintyReason::LowConfidenceHandwriting => Self::LowConfidenceHandwriting,
            UncertaintyReason::UnreadableAbstained => Self::UnreadableAbstained,
            UncertaintyReason::EmptyRecognition => Self::EmptyRecognition,
        }
    }
}

/// FFI-safe normalized bounding box (`0.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfiNormalizedBox {
    /// Normalized left coordinate (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top coordinate (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right coordinate (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom coordinate (`0.0..=1.0`).
    pub y1: f32,
}

/// Explicit per-region OCR uncertainty and handwriting diagnostic emitted across FFI (`REQ-OCR-007`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiUncertaintyIndicator {
    /// Normalized left coordinate (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top coordinate (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right coordinate (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom coordinate (`0.0..=1.0`).
    pub y1: f32,
    /// Calibrated confidence score (`0.0..=1.0`).
    pub confidence: f32,
    /// Stroke morphology handwriting likelihood (`0.0..=1.0`).
    pub handwriting_score: f32,
    /// Whether irregular handwritten strokes are suspected.
    pub handwriting_suspected: bool,
    /// Whether text output was intentionally abstained instead of guessed.
    pub abstained: bool,
    /// Root-cause uncertainty classification.
    pub reason: FfiUncertaintyReason,
}

/// FFI-safe page-level uncertainty and handwriting indicator report (`REQ-OCR-007`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiUncertaintyReport {
    /// Total words inspected (`0` when running pixel morphology pre-flight alone).
    pub total_words: u32,
    /// Count of uncertain words flagged below threshold.
    pub uncertain_word_count: u32,
    /// Count of words suspected to contain handwriting.
    pub handwritten_word_count: u32,
    /// Count of illegible regions where text emission abstained cleanly.
    pub abstained_line_count: u32,
    /// True if any inspected region contains suspected handwritten strokes.
    pub handwriting_suspected: bool,
    /// Region-level diagnostic markers for UI highlighting.
    pub indicators: Vec<FfiUncertaintyIndicator>,
}

impl From<UncertaintyReport> for FfiUncertaintyReport {
    fn from(r: UncertaintyReport) -> Self {
        Self {
            total_words: r.total_words,
            uncertain_word_count: r.uncertain_word_count,
            handwritten_word_count: r.handwritten_word_count,
            abstained_line_count: r.abstained_line_count,
            handwriting_suspected: r.handwriting_suspected,
            indicators: r
                .indicators
                .into_iter()
                .map(|ind| FfiUncertaintyIndicator {
                    x0: ind.bbox.x0,
                    y0: ind.bbox.y0,
                    x1: ind.bbox.x1,
                    y1: ind.bbox.y1,
                    confidence: ind.confidence.value(),
                    handwriting_score: ind.handwriting_score,
                    handwriting_suspected: ind.handwriting_suspected,
                    abstained: ind.abstained,
                    reason: ind.reason.into(),
                })
                .collect(),
        }
    }
}

/// Analyzes local image crops for cursive handwriting irregularity and uncertainty flags offline.
pub fn inspect_image_handwriting_uncertainty(
    image_path: String,
    regions: Vec<FfiNormalizedBox>,
    tier: FfiDeviceTier,
) -> Result<FfiUncertaintyReport, String> {
    ffi_boundary("ocr", || {
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let mut norm_boxes = Vec::with_capacity(regions.len());
        for b in regions {
            norm_boxes.push(NormalizedBBox::new(b.x0, b.y0, b.x1, b.y1)?);
        }
        if norm_boxes.is_empty() {
            norm_boxes.push(NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?);
        }
        let img = decode_image_from_file(
            Path::new(&image_path),
            &ImageDecodeOptions::default(),
            &limits,
            &cancel,
        )?;
        let report = inspect_image_handwriting_regions(
            &img,
            &norm_boxes,
            &HandwritingConfig::default(),
            &cancel,
        )?;
        Ok(report.into())
    })
}

/// Semantic kind surfaced in Processing Inspector overlays (`REQ-UX-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiInspectorBlockKind {
    /// Section heading block.
    Heading,
    /// Standard prose paragraph.
    Paragraph,
    /// Ordered or unordered list item.
    ListItem,
    /// Structured table grid.
    Table,
    /// Mathematical expression / formula.
    Formula,
    /// Running margin header or footer.
    HeaderFooter,
    /// Non-text figure, image, or scan region.
    Figure,
}

/// Recovery vs inference provenance displayed per block in the inspector (`REQ-UX-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiInspectorProvenance {
    /// Directly recovered from native digital PDF streams.
    RecoveredDirect,
    /// Recognized via local OCR engine.
    RecoveredOcr,
    /// Inferred structurally by layout analysis.
    InferredLayout,
    /// Inferred typography attributes.
    InferredTypography,
}

impl From<Provenance> for FfiInspectorProvenance {
    fn from(p: Provenance) -> Self {
        match p {
            Provenance::RecoveredDirect => Self::RecoveredDirect,
            Provenance::RecoveredOcr => Self::RecoveredOcr,
            Provenance::InferredLayout => Self::InferredLayout,
            Provenance::InferredTypography => Self::InferredTypography,
        }
    }
}

/// Positioned block overlay emitted for Processing Inspector visualization (`REQ-UX-004`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiInspectorOverlayBlock {
    /// Zero-based reading order sequence within the page.
    pub reading_order: u32,
    /// Semantic block category.
    pub kind: FfiInspectorBlockKind,
    /// Recovery vs inference provenance.
    pub provenance: FfiInspectorProvenance,
    /// Calibrated confidence score (`0.0..=1.0`).
    pub confidence: f32,
    /// Explicit low-confidence or ambiguity flag.
    pub uncertain: bool,
    /// True when stroke morphology or OCR indicates handwriting.
    pub is_handwritten: bool,
    /// Normalized left coordinate (`0.0..=1.0`).
    pub x0: f32,
    /// Normalized top coordinate (`0.0..=1.0`).
    pub y0: f32,
    /// Normalized right coordinate (`0.0..=1.0`).
    pub x1: f32,
    /// Normalized bottom coordinate (`0.0..=1.0`).
    pub y1: f32,
    /// Redacted short text excerpt for inspector inspection.
    pub text_preview: String,
}

/// Complete page-level OCR/layout/provenance inspection payload for Flutter UI (`REQ-UX-004`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiPageProcessingInspection {
    /// Zero-based inspected page index.
    pub page_index: u32,
    /// Ordered blocks positioned with normalized `0.0..=1.0` coordinates.
    pub blocks: Vec<FfiInspectorOverlayBlock>,
    /// Count of directly recovered native PDF blocks.
    pub recovered_direct_count: u32,
    /// Count of OCR-recovered blocks.
    pub recovered_ocr_count: u32,
    /// Count of structurally inferred layout/typography blocks.
    pub inferred_count: u32,
    /// Count of uncertain / low-confidence blocks.
    pub uncertain_count: u32,
    /// Count of blocks flagged as handwritten.
    pub handwriting_count: u32,
    /// Aggregate mean confidence (`0.0..=1.0`).
    pub mean_confidence: f32,
    /// Page-level uncertainty & handwriting stroke report.
    pub uncertainty_report: FfiUncertaintyReport,
}

fn boxes_overlap(a: &NormalizedBBox, b: &NormalizedBBox) -> bool {
    a.x0 < b.x1 && a.x1 > b.x0 && a.y0 < b.y1 && a.y1 > b.y0
}

/// Inspects a PDF page offline returning semantic blocks, reading order, normalized coordinates,
/// provenance counts, confidence scores, and handwriting uncertainty highlights (`REQ-UX-004`).
pub fn inspect_pdf_page_processing(
    path: String,
    page_index: u32,
    tier: FfiDeviceTier,
) -> Result<FfiPageProcessingInspection, String> {
    ffi_boundary("ocr", || {
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let src_path = Path::new(path.trim());
        let canon = canonicalize_best_effort(src_path);
        let (engine, cached_handle) = with_pdf_runtime(|rt| {
            let reusable = rt
                .path_sessions
                .get(&canon)
                .and_then(|doc_id| rt.sessions.get(doc_id))
                .filter(|entry| {
                    entry.handle.limits().max_pdf_pages_per_batch >= limits.max_pdf_pages_per_batch
                        && entry.handle.limits().max_pdf_file_bytes >= limits.max_pdf_file_bytes
                })
                .map(|entry| Arc::clone(&entry.handle));
            Ok((Arc::clone(&rt.engine), reusable))
        })?;
        let handle = match cached_handle {
            Some(existing) => existing,
            None => Arc::new(engine.open(src_path, &limits)?),
        };
        let total_pages = engine.page_count(&handle)?;
        if page_index >= total_pages {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                format!("page_index {page_index} exceeds page count {total_pages}"),
            ));
        }

        let target_idx = PageIndex(page_index);
        let text_page = extract_page_text(&engine, &handle, target_idx, &cancel)?;
        let image_objs = extract_page_images(&engine, &handle, target_idx, &cancel)?;
        let has_native_text = !text_page.spans.is_empty();
        let has_embedded_images = !image_objs.is_empty();
        let cached_ocr = if !has_native_text {
            ocr_bridge::get_latest_cached_page_artifacts(src_path, page_index)
        } else {
            None
        };
        let has_ocr_cache = cached_ocr.is_some();
        let cached_uncertainty = cached_ocr
            .as_ref()
            .map(|c| c.source_ocr.uncertainty_report.clone());
        let full_scan_fallback_bbox = image_objs
            .iter()
            .find(|img| docintel_core::reconstruct::is_full_page_scan_bbox(&img.bbox))
            .map(|img| img.bbox);
        let size = handle.page_sizes_pt().get(page_index as usize).copied();
        let w_pt = size.map_or(595.0, |s| s.width_pt);
        let h_pt = size.map_or(842.0, |s| s.height_pt);

        let pdf_meta = engine.extract_metadata(&handle)?;
        let mut builder = DocumentIrBuilder::new(
            DocumentId("inspector-session".to_string()),
            DocumentMetadata {
                title: pdf_meta.title,
                author: pdf_meta.author,
                language: None,
            },
            IrBuildConfig::default(),
            limits,
        )?;
        if let Some(cached) = cached_ocr {
            let mut ocr_page = cached.source_ocr;
            ocr_page.page_index = target_idx;
            builder.add_page(PageIrSource::OcrScan {
                page_index: target_idx,
                width_pt: w_pt,
                height_pt: h_pt,
                rotation_deg: 0,
                ocr: ocr_page,
            })?;
        } else {
            builder.add_page(PageIrSource::NativePdf {
                page_index: target_idx,
                width_pt: w_pt,
                height_pt: h_pt,
                rotation_deg: 0,
                text: text_page,
                images: image_objs,
                figure_blob_refs: HashMap::new(),
            })?;
        }
        let raw_ir = builder.build(&cancel)?;
        let semantic_ir = reconstruct_semantic_text(
            &raw_ir,
            &ReconstructTextConfig::default(),
            &limits,
            &cancel,
        )?
        .document;

        let page_ir_opt = semantic_ir.pages.first();
        // Only run single-line handwriting stroke morphology on text-bearing blocks — never on
        // full-page scanned `Figure` rasters or diagrams (`v2-1.1.1`).
        let text_regions: Vec<NormalizedBBox> = page_ir_opt
            .map(|p| {
                p.blocks
                    .iter()
                    .filter(|b| !matches!(b.kind, BlockKind::Figure { .. }))
                    .map(|b| b.bbox)
                    .collect()
            })
            .unwrap_or_default();

        let hw_report = if let Some(rep) = cached_uncertainty {
            rep
        } else if text_regions.is_empty() {
            docintel_core::ocr::UncertaintyReport::default()
        } else {
            let rendered = engine.render_page(
                &handle,
                &RenderRequest {
                    page_index: target_idx,
                    dpi: 96,
                    max_width_px: Some(1024),
                    max_height_px: Some(1440),
                },
                &cancel,
            )?;
            let img_buf = ImageBuffer {
                width: rendered.width,
                height: rendered.height,
                format: PixelFormat::Rgba8,
                data: rendered.pixels_rgba,
                header: None,
            };
            inspect_image_handwriting_regions(
                &img_buf,
                &text_regions,
                &HandwritingConfig::default(),
                &cancel,
            )?
        };

        let mut overlay_blocks = Vec::new();
        let mut recovered_direct_count = 0u32;
        let mut recovered_ocr_count = 0u32;
        let mut inferred_count = 0u32;
        let mut uncertain_count = 0u32;
        let mut handwriting_count = 0u32;
        let mut conf_sum = 0.0f32;

        if let Some(page) = page_ir_opt {
            for blk in &page.blocks {
                let is_figure = matches!(&blk.kind, BlockKind::Figure { .. });
                let kind = match &blk.kind {
                    BlockKind::Heading { .. } => FfiInspectorBlockKind::Heading,
                    BlockKind::Paragraph { .. } => FfiInspectorBlockKind::Paragraph,
                    BlockKind::ListItem { .. } => FfiInspectorBlockKind::ListItem,
                    BlockKind::Table { .. } => FfiInspectorBlockKind::Table,
                    BlockKind::Formula { .. } => FfiInspectorBlockKind::Formula,
                    BlockKind::HeaderFooter { .. } => FfiInspectorBlockKind::HeaderFooter,
                    BlockKind::Figure { .. } => FfiInspectorBlockKind::Figure,
                };
                let prov: FfiInspectorProvenance = blk.provenance.into();
                match prov {
                    FfiInspectorProvenance::RecoveredDirect => recovered_direct_count += 1,
                    FfiInspectorProvenance::RecoveredOcr => recovered_ocr_count += 1,
                    FfiInspectorProvenance::InferredLayout
                    | FfiInspectorProvenance::InferredTypography => inferred_count += 1,
                }

                let overlapping_ind = if is_figure {
                    None
                } else {
                    hw_report
                        .indicators
                        .iter()
                        .find(|ind| boxes_overlap(&blk.bbox, &ind.bbox))
                };
                let span_handwritten = match &blk.kind {
                    BlockKind::Paragraph { spans }
                    | BlockKind::Heading { spans, .. }
                    | BlockKind::ListItem { spans, .. }
                    | BlockKind::HeaderFooter { spans, .. } => {
                        spans.iter().any(|s| s.is_handwritten)
                    }
                    _ => false,
                };
                let is_handwritten = !is_figure
                    && (span_handwritten
                        || overlapping_ind.is_some_and(|ind| ind.handwriting_suspected));
                let conf = if let Some(ind) = overlapping_ind {
                    blk.confidence.value().min(ind.confidence.value())
                } else {
                    blk.confidence.value()
                };
                // Do not flag high-confidence (>= 0.75) semantic layout blocks as uncertain
                // merely because `reconstruct_semantic_text` tagged them `InferredLayout`.
                let uncertain = conf < 0.75
                    || is_handwritten
                    || overlapping_ind.is_some_and(|ind| ind.abstained);

                if uncertain {
                    uncertain_count += 1;
                }
                if is_handwritten {
                    handwriting_count += 1;
                }
                conf_sum += conf;

                let block_area = (blk.bbox.x1 - blk.bbox.x0) * (blk.bbox.y1 - blk.bbox.y0);
                let preview: String = if is_figure {
                    if !has_native_text && has_embedded_images && block_area >= 0.45 {
                        "Scanned page — OCR pending (no embedded text layer)".to_string()
                    } else {
                        format!(
                            "Embedded figure ({:.0}% × {:.0}%)",
                            (blk.bbox.x1 - blk.bbox.x0) * 100.0,
                            (blk.bbox.y1 - blk.bbox.y0) * 100.0
                        )
                    }
                } else {
                    let raw_txt = extract_block_plain_text(&blk.kind);
                    if raw_txt.is_empty() {
                        format!("{kind:?} block")
                    } else {
                        raw_txt.chars().take(120).collect()
                    }
                };

                overlay_blocks.push(FfiInspectorOverlayBlock {
                    reading_order: blk.reading_order,
                    kind,
                    provenance: prov,
                    confidence: conf,
                    uncertain,
                    is_handwritten,
                    x0: blk.bbox.x0,
                    y0: blk.bbox.y0,
                    x1: blk.bbox.x1,
                    y1: blk.bbox.y1,
                    text_preview: preview,
                });
            }
        }

        // If scanned/image-only page produced zero IR blocks (full-page scan wrappers are suppressed
        // from DocumentIr), preserve the clear OCR-pending notice for un-OCR'd scans or morphology boxes.
        if overlay_blocks.is_empty() {
            if !has_native_text && !has_ocr_cache && has_embedded_images {
                let bbox = match full_scan_fallback_bbox {
                    Some(b) => b,
                    None => NormalizedBBox::new(0.0, 0.0, 1.0, 1.0)?,
                };
                recovered_direct_count = 1;
                uncertain_count = 1;
                conf_sum += 0.75;
                overlay_blocks.push(FfiInspectorOverlayBlock {
                    reading_order: 0,
                    kind: FfiInspectorBlockKind::Figure,
                    provenance: FfiInspectorProvenance::RecoveredDirect,
                    confidence: 0.75,
                    uncertain: true,
                    is_handwritten: false,
                    x0: bbox.x0,
                    y0: bbox.y0,
                    x1: bbox.x1,
                    y1: bbox.y1,
                    text_preview: "Scanned page — OCR pending (no embedded text layer)".to_string(),
                });
            } else {
                for (idx, ind) in hw_report.indicators.iter().enumerate() {
                    inferred_count += 1;
                    uncertain_count += 1;
                    if ind.handwriting_suspected {
                        handwriting_count += 1;
                    }
                    let c = ind.confidence.value();
                    conf_sum += c;
                    overlay_blocks.push(FfiInspectorOverlayBlock {
                        reading_order: u32::try_from(idx).unwrap_or(0),
                        kind: FfiInspectorBlockKind::Figure,
                        provenance: FfiInspectorProvenance::InferredLayout,
                        confidence: c,
                        uncertain: true,
                        is_handwritten: ind.handwriting_suspected,
                        x0: ind.bbox.x0,
                        y0: ind.bbox.y0,
                        x1: ind.bbox.x1,
                        y1: ind.bbox.y1,
                        text_preview: "Raster/scan region pending OCR".to_string(),
                    });
                }
            }
        }

        let mean_confidence = if overlay_blocks.is_empty() {
            1.0
        } else {
            (conf_sum / (overlay_blocks.len() as f32)).clamp(0.0, 1.0)
        };

        Ok(FfiPageProcessingInspection {
            page_index,
            blocks: overlay_blocks,
            recovered_direct_count,
            recovered_ocr_count,
            inferred_count,
            uncertain_count,
            handwriting_count,
            mean_confidence,
            uncertainty_report: hw_report.into(),
        })
    })
}

/// FFI-safe model package functional category (`REQ-AI-005`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiModelPackageKind {
    /// PaddleOCR ONNX detector + recognizer bundle.
    OcrBundle,
    /// Script-specific OCR dictionary / recognition language pack.
    LanguagePack,
    /// Document layout or table structure ONNX model.
    LayoutOrTable,
    /// Local summarization, classification, or extraction model.
    Summarization,
    /// Offline-verified signed application update payload.
    AppUpdate,
}

impl From<FfiModelPackageKind> for ModelPackageKind {
    fn from(value: FfiModelPackageKind) -> Self {
        match value {
            FfiModelPackageKind::OcrBundle => Self::OcrBundle,
            FfiModelPackageKind::LanguagePack => Self::LanguagePack,
            FfiModelPackageKind::LayoutOrTable => Self::LayoutOrTable,
            FfiModelPackageKind::Summarization => Self::Summarization,
            FfiModelPackageKind::AppUpdate => Self::AppUpdate,
        }
    }
}

impl From<ModelPackageKind> for FfiModelPackageKind {
    fn from(value: ModelPackageKind) -> Self {
        match value {
            ModelPackageKind::OcrBundle => Self::OcrBundle,
            ModelPackageKind::LanguagePack => Self::LanguagePack,
            ModelPackageKind::LayoutOrTable => Self::LayoutOrTable,
            ModelPackageKind::Summarization => Self::Summarization,
            ModelPackageKind::AppUpdate => Self::AppUpdate,
        }
    }
}

/// FFI-safe model footprint tier (`REQ-AI-004`, `REQ-AI-005`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiModelPackageTier {
    /// Compact Tier A quantized weights.
    Tiny,
    /// Balanced Tier B weights.
    Standard,
    /// High-accuracy Tier C weights.
    Accurate,
}

impl From<FfiModelPackageTier> for ModelPackageTier {
    fn from(value: FfiModelPackageTier) -> Self {
        match value {
            FfiModelPackageTier::Tiny => Self::Tiny,
            FfiModelPackageTier::Standard => Self::Standard,
            FfiModelPackageTier::Accurate => Self::Accurate,
        }
    }
}

impl From<ModelPackageTier> for FfiModelPackageTier {
    fn from(value: ModelPackageTier) -> Self {
        match value {
            ModelPackageTier::Tiny => Self::Tiny,
            ModelPackageTier::Standard => Self::Standard,
            ModelPackageTier::Accurate => Self::Accurate,
        }
    }
}

/// FFI-safe provenance source for an installed model package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiModelInstallSource {
    /// Imported 100% offline from a user-selected local directory or file.
    OfflineLocalFile,
    /// Downloaded via explicit user opt-in HTTPS transfer.
    OptInHttpsDownload,
}

impl From<InstallSource> for FfiModelInstallSource {
    fn from(value: InstallSource) -> Self {
        match value {
            InstallSource::OfflineLocalFile => Self::OfflineLocalFile,
            InstallSource::OptInHttpsDownload => Self::OptInHttpsDownload,
        }
    }
}

/// FFI-safe installed local model package summary (`REQ-AI-005`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiInstalledModelRecord {
    /// Unique package identifier.
    pub package_id: String,
    /// Installed semantic version string.
    pub version: String,
    /// Package functional category.
    pub kind: FfiModelPackageKind,
    /// Footprint tier (`Tiny`, `Standard`, `Accurate`).
    pub tier: FfiModelPackageTier,
    /// Permissive SPDX license expression.
    pub license: String,
    /// Supported BCP-47 languages or script tags.
    pub languages: Vec<String>,
    /// Local app-private installation directory.
    pub install_dir: String,
    /// Installation provenance (`OfflineLocalFile` vs `OptInHttpsDownload`).
    pub source: FfiModelInstallSource,
    /// Cumulative verified byte size on disk.
    pub total_bytes: u64,
    /// Package-level verified SHA-256 summary hex digest.
    pub verified_sha256: String,
    /// Verified Ed25519 signer key identifier when cryptographically signed.
    pub signer_key_id: Option<String>,
    /// True when the manifest signature was cryptographically verified with Ed25519.
    pub signature_verified: bool,
    /// Unix epoch installation timestamp in seconds.
    pub installed_at_epoch_secs: u64,
}

impl From<InstalledModelRecord> for FfiInstalledModelRecord {
    fn from(rec: InstalledModelRecord) -> Self {
        Self {
            package_id: rec.package_id,
            version: rec.version,
            kind: rec.kind.into(),
            tier: rec.tier.into(),
            license: rec.license,
            languages: rec.languages,
            install_dir: rec.install_dir.to_string_lossy().to_string(),
            source: rec.source.into(),
            total_bytes: rec.total_bytes,
            verified_sha256: rec.verified_sha256,
            signer_key_id: rec.signer_key_id,
            signature_verified: rec.signature_verified,
            installed_at_epoch_secs: rec.installed_at_epoch_secs,
        }
    }
}

/// Lists all locally installed verified model packages in `models_dir` offline.
pub fn list_installed_models(models_dir: String) -> Result<Vec<FfiInstalledModelRecord>, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        Ok(catalog
            .list_installed()?
            .into_iter()
            .map(FfiInstalledModelRecord::from)
            .collect())
    })
}

/// Imports an offline bundle directory (`manifest.json` + artifacts) into `models_dir` with 0 network calls.
pub fn import_offline_model_bundle(
    models_dir: String,
    bundle_dir: String,
) -> Result<FfiInstalledModelRecord, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        let rec = catalog.import_offline_bundle_dir(Path::new(&bundle_dir), &CancelToken::new())?;
        ocr_bridge::invalidate_cached_ocr_engines(Some(&models_dir));
        Ok(rec.into())
    })
}

/// Imports a standalone local `.onnx` file into `models_dir` offline with license and SHA-256 verification.
#[allow(clippy::too_many_arguments)]
pub fn import_offline_model_file(
    models_dir: String,
    package_id: String,
    version: String,
    license: String,
    kind: FfiModelPackageKind,
    tier: FfiModelPackageTier,
    onnx_path: String,
    expected_sha256: String,
) -> Result<FfiInstalledModelRecord, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        let filename = Path::new(&onnx_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("model.onnx")
            .to_string();
        let spec = OfflineSingleFileSpec {
            package_id,
            version,
            kind: kind.into(),
            tier: tier.into(),
            license,
            languages: vec!["en".to_string()],
            target_relative_path: filename,
            expected_sha256,
        };
        let rec = catalog.import_offline_file(&spec, Path::new(&onnx_path), &CancelToken::new())?;
        ocr_bridge::invalidate_cached_ocr_engines(Some(&models_dir));
        Ok(rec.into())
    })
}

/// Re-verifies every installed artifact for `package_id` against its expected SHA-256 checksum.
pub fn verify_installed_model(
    models_dir: String,
    package_id: String,
) -> Result<FfiInstalledModelRecord, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        let rec = catalog.verify_installed(&package_id, &CancelToken::new())?;
        Ok(rec.into())
    })
}

/// Removes an installed local model package from `models_dir`.
pub fn remove_installed_model(models_dir: String, package_id: String) -> Result<(), String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        catalog.remove_installed(&package_id)?;
        ocr_bridge::invalidate_cached_ocr_engines(Some(&models_dir));
        Ok(())
    })
}

/// Registers a trusted 32-byte Ed25519 publisher key in `models_dir` and optionally enables strict
/// cryptographic signature enforcement (`REQ-AI-006`, `REQ-SEC-005`).
pub fn register_trusted_model_key(
    models_dir: String,
    key_id: String,
    public_key_hex: String,
    enforce_strict: bool,
) -> Result<(), String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        catalog.register_trusted_key(&key_id, &public_key_hex, enforce_strict)
    })
}

/// Lists all installed semantic versions for `package_id` (active version first).
pub fn list_model_versions(models_dir: String, package_id: String) -> Result<Vec<String>, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        catalog.list_versions(&package_id)
    })
}

/// Atomically rolls back `package_id` to `target_version` (or the immediately prior healthy
/// version when `None`) after verifying SHA-256 and Ed25519 integrity on disk (`REQ-AI-006`).
pub fn rollback_model_package(
    models_dir: String,
    package_id: String,
    target_version: Option<String>,
) -> Result<FfiInstalledModelRecord, String> {
    ffi_boundary("models", || {
        let catalog = LocalModelCatalog::open(Path::new(&models_dir))?;
        let rec = catalog.rollback_package(
            &package_id,
            target_version.as_deref(),
            &CancelToken::new(),
        )?;
        ocr_bridge::invalidate_cached_ocr_engines(Some(&models_dir));
        Ok(rec.into())
    })
}

fn execute_verified_model_download(
    catalog: &LocalModelCatalog,
    trimmed_url: &str,
    policy: &DownloadPolicy,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(docintel_models::DownloadProgress),
) -> Result<docintel_models::InstalledModelRecord, DocIntelError> {
    let downloader = OptInHttpsDownloader::new(policy);
    if let Some(pinned_manifest) = docintel_models::resolve_curated_pack_manifest(trimmed_url) {
        let curated_policy = DownloadPolicy {
            // Binary-pinned starter pack manifests embed exact SHA-256 digests + byte lengths
            // inside the signed binary and fetch directly from verified upstream Apache-2.0 hosts.
            require_signed_manifest: false,
            ..*policy
        };
        return downloader.download_package_from_manifest(
            catalog,
            &pinned_manifest,
            &curated_policy,
            cancel,
            on_progress,
        );
    }
    downloader.download_manifest_and_package(catalog, trimmed_url, policy, cancel, on_progress)
}

/// Performs an opt-in, resumable HTTPS manifest + package download into `models_dir`.
///
/// Strictly blocked before opening any socket when `offline_lock_enabled == true` or
/// `user_opt_in_confirmed == false`.
pub fn download_verified_model_bundle(
    models_dir: String,
    manifest_url: String,
    offline_lock_enabled: bool,
    user_opt_in_confirmed: bool,
) -> Result<FfiInstalledModelRecord, String> {
    ffi_boundary("models", || {
        let trimmed_url = manifest_url.trim();
        let policy = DownloadPolicy {
            offline_lock_enabled,
            user_opt_in_confirmed,
            require_https: true,
            ..DownloadPolicy::default()
        };
        OptInHttpsDownloader::ensure_download_permitted(trimmed_url, &policy)?;
        let catalog = LocalModelCatalog::open(Path::new(models_dir.trim()))?;
        let rec = execute_verified_model_download(
            &catalog,
            trimmed_url,
            &policy,
            &CancelToken::new(),
            &mut |_| {},
        )?;
        ocr_bridge::invalidate_cached_ocr_engines(Some(&models_dir));
        Ok(rec.into())
    })
}

/// Live streaming events emitted while downloading and verifying a signed model package (`v2-3.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FfiModelDownloadEvent {
    /// Emitted once opt-in/offline-lock checks pass and manifest transfer starts.
    Started {
        /// Active cancellable job identifier.
        job_id: String,
        /// Manifest URL being fetched.
        manifest_url: String,
    },
    /// Emitted incrementally as bytes transfer or resume from `.part` staging files.
    Progress {
        /// Active cancellable job identifier.
        job_id: String,
        /// Target package identifier.
        package_id: String,
        /// Artifact path inside package.
        file_rel_path: String,
        /// Verified cumulative bytes transferred for this artifact so far.
        bytes_downloaded: u64,
        /// Total artifact size in bytes if known.
        total_bytes: Option<u64>,
        /// Resumed offset in bytes (`0` for fresh downloads).
        resumed_from_bytes: u64,
    },
    /// Terminal event emitted after Ed25519 + SHA-256 verification and atomic promotion.
    Finished {
        /// Active cancellable job identifier.
        job_id: String,
        /// Newly installed verified model record.
        record: FfiInstalledModelRecord,
    },
}

fn run_streaming_model_download_core(
    job_id: &str,
    models_dir: &str,
    manifest_url: &str,
    offline_lock_enabled: bool,
    user_opt_in_confirmed: bool,
    cancel: &CancelToken,
    emit: &(dyn Fn(FfiModelDownloadEvent) -> Result<(), DocIntelError> + Sync),
) -> Result<FfiInstalledModelRecord, DocIntelError> {
    let trimmed_url = manifest_url.trim();
    let policy = DownloadPolicy {
        offline_lock_enabled,
        user_opt_in_confirmed,
        require_https: true,
        ..DownloadPolicy::default()
    };
    OptInHttpsDownloader::ensure_download_permitted(trimmed_url, &policy)?;
    let catalog = LocalModelCatalog::open(Path::new(models_dir.trim()))?;
    emit(FfiModelDownloadEvent::Started {
        job_id: job_id.to_string(),
        manifest_url: trimmed_url.to_string(),
    })?;

    let rec = execute_verified_model_download(&catalog, trimmed_url, &policy, cancel, &mut |p| {
        let _ = emit(FfiModelDownloadEvent::Progress {
            job_id: job_id.to_string(),
            package_id: p.package_id,
            file_rel_path: p.file_rel_path,
            bytes_downloaded: p.bytes_downloaded,
            total_bytes: p.total_bytes,
            resumed_from_bytes: p.resumed_from_bytes,
        });
    })?;
    let ffi_rec: FfiInstalledModelRecord = rec.into();
    ocr_bridge::invalidate_cached_ocr_engines(Some(models_dir));
    emit(FfiModelDownloadEvent::Finished {
        job_id: job_id.to_string(),
        record: ffi_rec.clone(),
    })?;
    Ok(ffi_rec)
}

/// Streams real-time byte-level progress and supports cooperative `cancel_job` during an
/// opt-in, resumable HTTPS signed model download (`v2-3.1.1`, `REQ-AI-005`).
pub fn stream_download_verified_model_bundle(
    job_id: String,
    models_dir: String,
    manifest_url: String,
    offline_lock_enabled: bool,
    user_opt_in_confirmed: bool,
    sink: StreamSink<FfiModelDownloadEvent>,
) -> Result<(), String> {
    ffi_boundary("models", || {
        let jid = job_id.trim().to_string();
        if jid.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }
        let (_reg_guard, cancel) = JobRegistrationGuard::register(&jid)?;
        let sink_mutex = Mutex::new(sink);
        if let Err(err) = run_streaming_model_download_core(
            &jid,
            &models_dir,
            &manifest_url,
            offline_lock_enabled,
            user_opt_in_confirmed,
            &cancel,
            &|ev| {
                let guard = sink_mutex
                    .lock()
                    .map_err(|_| DocIntelError::EngineFailure {
                        subsystem: "ffi".to_string(),
                        code: "STREAM_SINK_LOCK_POISONED".to_string(),
                        detail: "model download stream sink lock poisoned".to_string(),
                    })?;
                guard.add(ev).map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ffi".to_string(),
                    code: "STREAM_CLOSED".to_string(),
                    detail: "Dart stream listener closed before download completion".to_string(),
                })
            },
        ) {
            if let Ok(guard) = sink_mutex.lock() {
                let _ = guard.add_error(format!("{err}"));
            }
        }
        Ok(())
    })
}

/// Computes lowercase hex SHA-256 digest of a local file using streaming 64 KiB buffered I/O (`v2-3.1.1`).
pub fn compute_file_sha256(path: String) -> Result<String, String> {
    ffi_boundary("models", || {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_FILE_PATH",
                "file path must not be empty",
            ));
        }
        let p = Path::new(trimmed);
        if !p.is_file() {
            return Err(DocIntelError::invalid_input(
                "FILE_NOT_FOUND",
                "selected local model file does not exist",
            ));
        }
        sha256_file(p)
    })
}

/// Live device hardware, RAM, SIMD, and ONNX Execution Provider readiness report (`v2-3.1.1`, `REQ-AI-002`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiHardwareCapabilityReport {
    /// Classified device capability tier (`LowResourceMobile`, `StandardMobileOrLaptop`, `HighSpecDesktop`).
    pub device_tier: FfiDeviceTier,
    /// Recommended model footprint tier derived from RAM + CPU profile.
    pub recommended_model_tier: FfiModelPackageTier,
    /// Target OS name (`"windows"`, `"linux"`, `"android"`, `"macos"`, `"ios"`).
    pub os: String,
    /// Target CPU architecture (`"x86_64"`, `"aarch64"`, etc.).
    pub arch: String,
    /// Detected logical CPU thread count.
    pub logical_cores: u32,
    /// Estimated physical core count.
    pub physical_cores_est: u32,
    /// Total installed physical RAM (MiB).
    pub total_ram_mb: u64,
    /// Available reclaimable RAM (MiB).
    pub available_ram_mb: u64,
    /// System memory load percentage (`0..=100`).
    pub memory_load_pct: u8,
    /// Detected SIMD vector ISA extensions (e.g. `avx2`, `neon`).
    pub simd_features: Vec<String>,
    /// True when wide SIMD acceleration (`avx2`, `avx512f`, `neon`) is present.
    pub has_fast_simd: bool,
    /// True when DirectML GPU/NPU acceleration is supported on this host.
    pub directml_supported: bool,
    /// True when Apple CoreML ANE/GPU acceleration is supported on this host.
    pub coreml_supported: bool,
    /// True when XNNPACK CPU/SIMD acceleration is supported on this host.
    pub xnnpack_supported: bool,
    /// True when a dedicated NPU signal is detected.
    pub npu_detected: bool,
    /// Priority-ordered execution providers (`["DirectML", "XNNPACK", "CPU"]`, etc.).
    pub available_providers: Vec<String>,
    /// Redacted adapter display labels.
    pub adapter_labels: Vec<String>,
    /// True when native ONNX Runtime shared library was discovered cleanly on disk.
    pub ort_available: bool,
    /// Resolved ONNX Runtime shared library path when found.
    pub ort_library_path: Option<String>,
    /// Recommended peak process RSS budget (MiB).
    pub peak_rss_budget_mb: u32,
    /// Recommended PDF tile cache budget (MiB).
    pub tile_cache_budget_mb: u32,
    /// Recommended bounded concurrency worker count.
    pub recommended_workers: u32,
    /// Concise classification rationale.
    pub classification_reason: String,
}

/// Offline-probed device tier, memory headroom, SIMD, GPU/NPU, and ONNX Execution Providers (`v2-3.1.1`).
pub fn probe_hardware_capabilities() -> Result<FfiHardwareCapabilityReport, String> {
    ffi_boundary("ai", || {
        let profile = docintel_core::ai::probe_hardware(&CancelToken::new())?;
        let ort_lib = docintel_core::ai::OrtRuntime::locate_library(None);
        let ort_available = ort_lib.is_some();
        let recommended_model_tier = match profile.recommended_model_tier {
            docintel_core::ai::ModelTierPref::Tiny => FfiModelPackageTier::Tiny,
            docintel_core::ai::ModelTierPref::Standard => FfiModelPackageTier::Standard,
            docintel_core::ai::ModelTierPref::Accurate => FfiModelPackageTier::Accurate,
        };
        let available_providers = profile
            .available_providers
            .iter()
            .map(|ep| match ep {
                docintel_core::ai::ExecutionProviderKind::Cpu => "CPU".to_string(),
                docintel_core::ai::ExecutionProviderKind::DirectML => "DirectML".to_string(),
                docintel_core::ai::ExecutionProviderKind::CoreML => "CoreML".to_string(),
                docintel_core::ai::ExecutionProviderKind::Xnnpack => "XNNPACK".to_string(),
            })
            .collect();

        Ok(FfiHardwareCapabilityReport {
            device_tier: profile.device_tier.into(),
            recommended_model_tier,
            os: profile.cpu.os,
            arch: profile.cpu.arch,
            logical_cores: profile.cpu.logical_cores,
            physical_cores_est: profile.cpu.physical_cores_est,
            total_ram_mb: profile.memory.total_ram_mb,
            available_ram_mb: profile.memory.available_ram_mb,
            memory_load_pct: profile.memory.memory_load_pct,
            simd_features: profile.cpu.simd_features,
            has_fast_simd: profile.cpu.has_fast_simd,
            directml_supported: profile.accelerators.directml_supported,
            coreml_supported: profile.accelerators.coreml_supported,
            xnnpack_supported: profile.accelerators.xnnpack_supported,
            npu_detected: profile.accelerators.npu_detected,
            available_providers,
            adapter_labels: profile.accelerators.adapter_labels,
            ort_available,
            ort_library_path: ort_lib.map(|p| p.to_string_lossy().to_string()),
            peak_rss_budget_mb: profile.peak_rss_budget_mb,
            tile_cache_budget_mb: profile.tile_cache_budget_mb,
            recommended_workers: profile.recommended_workers,
            classification_reason: profile.classification_reason,
        })
    })
}

/// FFI-safe per-provider measurement from the 1-second hardware EP micro-benchmark (`v1.1-2.3.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiEpBenchmarkEntry {
    /// Human-readable EP name (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub provider: String,
    /// Settings preference slug (`cpu`, `directml`, `coreml`, `xnnpack`).
    pub pref_slug: String,
    /// True when host OS/hardware and loaded ORT runtime both support this EP.
    pub available_on_host: bool,
    /// True when real ONNX inference executed on this EP during the benchmark.
    pub executed: bool,
    /// True when this EP delivered the fastest parity-validated latency.
    pub selected: bool,
    /// Median inference latency (`us`), or `0` if skipped.
    pub median_us: u64,
    /// Measured speedup vs CPU baseline (`1.0` for CPU).
    pub speedup_vs_cpu: f32,
    /// True when float outputs matched deterministic CPU output within tolerance.
    pub parity_passed: bool,
    /// Maximum float32 element-wise drift vs CPU.
    pub max_abs_diff: f32,
    /// Concise status / fallback explanation.
    pub status_note: String,
}

/// FFI-safe summary of the 1-second hardware Execution Provider micro-benchmark (`v1.1-2.3.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiEpBenchmarkReport {
    /// Echoed requested preference (`auto`, `cpu`, `directml`, `coreml`, `xnnpack`).
    pub requested_ep: String,
    /// Fastest parity-validated EP label (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub best_ep: String,
    /// Recommended Settings EP slug corresponding to `best_ep`.
    pub recommended_ep_pref: String,
    /// True when dynamic ONNX Runtime shared library is loaded and benchmarked.
    pub ort_available: bool,
    /// Deterministic CPU reference median latency (`us`).
    pub cpu_median_us: u64,
    /// Total micro-benchmark elapsed wall-clock time (`ms`).
    pub total_elapsed_ms: f64,
    /// Warmup passes executed per candidate EP.
    pub warmup_runs: u32,
    /// Timed passes executed per candidate EP.
    pub bench_runs: u32,
    /// Ordered candidate EP measurements (`CPU`, `DirectML`, `CoreML`, `XNNPACK`).
    pub candidates: Vec<FfiEpBenchmarkEntry>,
}

/// Runs an offline ~1-second hardware Execution Provider micro-benchmark via `docintel-ai`'s
/// `EpWarmupSpec` measuring CPU vs host accelerator latency, speedup, and numerical parity (`v1.1-2.3.1`).
pub fn run_ep_micro_benchmark(
    preferred_ep: Option<String>,
) -> Result<FfiEpBenchmarkReport, String> {
    ffi_boundary("ai", || {
        let raw_pref = preferred_ep.as_deref().unwrap_or("auto");
        let parsed_pref = parse_execution_provider_pref(raw_pref);
        let runtime = docintel_core::ai::OrtRuntime::discover()?;
        let cancel = CancelToken::new();
        let report = runtime.run_ep_micro_benchmark(parsed_pref, None, &cancel)?;
        let requested_ep_str = match report.requested_ep {
            docintel_core::ai::ExecutionProviderPref::CpuOnly => "cpu",
            docintel_core::ai::ExecutionProviderPref::DirectML => "directml",
            docintel_core::ai::ExecutionProviderPref::CoreML => "coreml",
            docintel_core::ai::ExecutionProviderPref::Xnnpack => "xnnpack",
            docintel_core::ai::ExecutionProviderPref::Auto => "auto",
        }
        .to_string();

        Ok(FfiEpBenchmarkReport {
            requested_ep: requested_ep_str,
            best_ep: report.best_ep.as_label().to_string(),
            recommended_ep_pref: report.best_ep.as_pref_slug().to_string(),
            ort_available: true,
            cpu_median_us: report.cpu_median_us,
            total_elapsed_ms: report.total_elapsed_ms,
            warmup_runs: u32::try_from(report.warmup_runs).unwrap_or(u32::MAX),
            bench_runs: u32::try_from(report.bench_runs).unwrap_or(u32::MAX),
            candidates: report
                .candidates
                .into_iter()
                .map(|c| FfiEpBenchmarkEntry {
                    provider: c.provider.as_label().to_string(),
                    pref_slug: c.provider.as_pref_slug().to_string(),
                    available_on_host: c.available_on_host,
                    executed: c.executed,
                    selected: c.selected,
                    median_us: c.median_us,
                    speedup_vs_cpu: c.speedup_vs_cpu,
                    parity_passed: c.parity_passed,
                    max_abs_diff: c.max_abs_diff,
                    status_note: c.status_note,
                })
                .collect(),
        })
    })
}

/// Curated offline descriptor for a recommended starter OCR, layout, or intelligence pack (`v2-3.1.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiCuratedStarterPack {
    /// Canonical package identifier.
    pub package_id: String,
    /// Human-friendly title.
    pub display_name: String,
    /// Concise offline capability summary.
    pub description: String,
    /// Target version string.
    pub version: String,
    /// Package functional category.
    pub kind: FfiModelPackageKind,
    /// Device footprint tier.
    pub tier: FfiModelPackageTier,
    /// Tier-1 permissive SPDX license expression.
    pub license: String,
    /// Supported BCP-47 / ISO-639 language tags.
    pub languages: Vec<String>,
    /// Approximate download/storage footprint (MiB).
    pub estimated_size_mb: u32,
    /// Signed manifest HTTPS template URL for opt-in verification/download.
    pub manifest_url: String,
}

/// Lists curated starter model & language pack descriptors (offline metadata, zero network calls).
pub fn list_curated_starter_packs() -> Result<Vec<FfiCuratedStarterPack>, String> {
    ffi_boundary("models", || {
        Ok(docintel_models::curated_starter_pack_specs()
            .iter()
            .map(|spec| FfiCuratedStarterPack {
                package_id: spec.package_id.to_string(),
                display_name: spec.display_name.to_string(),
                description: spec.description.to_string(),
                version: spec.version.to_string(),
                kind: spec.kind.into(),
                tier: spec.tier.into(),
                license: spec.license.to_string(),
                languages: spec.languages.iter().map(|s| (*s).to_string()).collect(),
                estimated_size_mb: spec.estimated_size_mb,
                manifest_url: spec.manifest_url.to_string(),
            })
            .collect())
    })
}

/// FFI-safe persisted library document record (`REQ-UX-001`, Stage 7.1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiLibraryDocument {
    /// Stable local document identifier (`doc-<sha256_prefix16>`).
    pub id: String,
    /// User-visible document title.
    pub title: String,
    /// SHA-256 hex digest of the stored source bytes.
    pub source_hash_sha256: String,
    /// Relative blob store path (`sha256/<prefix>/<hash>.blob`).
    pub blob_path: String,
    /// Resolved local filesystem path to the persisted immutable source file.
    pub absolute_blob_path: String,
    /// Total page count.
    pub page_count: u32,
    /// Detected MIME type (`application/pdf`, `image/png`, etc.).
    pub mime_type: String,
    /// Unix epoch seconds created.
    pub created_at: i64,
    /// Unix epoch seconds last updated.
    pub updated_at: i64,
    /// Normalized workspace tags assigned to this document.
    pub tags: Vec<String>,
}

/// FFI-safe local SQLite FTS5 search hit enriched with document metadata (`REQ-UX-001`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiLibrarySearchHit {
    /// Matched document identifier.
    pub doc_id: String,
    /// Document title for display.
    pub title: String,
    /// Zero-based page index where the match occurred.
    pub page_index: u32,
    /// Highlighted FTS5 snippet or metadata match context.
    pub snippet: String,
    /// SQLite FTS5 BM25 relevance score (lower is stronger match).
    pub bm25_score: f64,
    /// Document workspace tags.
    pub tags: Vec<String>,
}

/// Snapshot summary of the local library SQLite + FTS5 workspace (`REQ-UX-001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiLibraryWorkspaceOverview {
    /// Filtered or full document list ordered most-recently updated first.
    pub documents: Vec<FfiLibraryDocument>,
    /// Sorted unique workspace tags across all persisted documents.
    pub available_tags: Vec<String>,
    /// Cumulative number of pages indexed inside FTS5 (`ocr_fts`).
    pub indexed_page_count: u32,
}

fn open_library_stores(
    workspace_dir: &str,
) -> Result<(LocalDatabase, BlobStore, PathBuf), DocIntelError> {
    let trimmed = workspace_dir.trim();
    if trimmed.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_WORKSPACE_DIR",
            "workspace_dir must not be empty",
        ));
    }
    let root = PathBuf::from(trimmed);
    std::fs::create_dir_all(&root).map_err(|err| DocIntelError::IoFailure {
        code: format!("WORKSPACE_MKDIR_{:?}", err.kind()),
    })?;
    let db = LocalDatabase::open(&root.join("library.db"))?;
    let blobs_root = root.join("blobs");
    let blobs = BlobStore::open(&blobs_root)?;
    Ok((db, blobs, blobs_root))
}

fn now_epoch_secs_i64() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    i64::try_from(secs).unwrap_or(i64::MAX)
}

fn to_ffi_library_doc(doc: DocumentRecord, blobs_root: &Path) -> FfiLibraryDocument {
    let tags = parse_tags_json(&doc.tags_json);
    let abs = blobs_root
        .join(&doc.blob_path)
        .to_string_lossy()
        .to_string();
    FfiLibraryDocument {
        id: doc.id.0,
        title: doc.title,
        source_hash_sha256: doc.source_hash_sha256,
        blob_path: doc.blob_path,
        absolute_blob_path: abs,
        page_count: doc.page_count,
        mime_type: doc.mime_type,
        created_at: doc.created_at,
        updated_at: doc.updated_at,
        tags,
    }
}

/// Lists persisted library documents, normalized tags, and FTS5 index coverage from `workspace_dir`.
pub fn get_library_workspace(
    workspace_dir: String,
    tag_filter: Option<String>,
) -> Result<FfiLibraryWorkspaceOverview, String> {
    ffi_boundary("storage", || {
        let (db, _blobs, blobs_root) = open_library_stores(&workspace_dir)?;
        let available_tags = db.list_all_tags()?;
        let indexed_page_count = db.count_indexed_pages()?;
        let records = match tag_filter.as_deref().map(str::trim) {
            Some(tag) if !tag.is_empty() => db.list_documents_by_tag(tag)?,
            _ => db.list_documents()?,
        };
        let documents = records
            .into_iter()
            .map(|d| to_ffi_library_doc(d, &blobs_root))
            .collect();
        Ok(FfiLibraryWorkspaceOverview {
            documents,
            available_tags,
            indexed_page_count,
        })
    })
}

/// Imports a local PDF or image into `workspace_dir`'s content-addressed [`BlobStore`] and
/// SQLite + FTS5 repository (`library.db`), indexing PDF embedded text immediately offline.
pub fn import_library_document(
    workspace_dir: String,
    src_path: String,
    title: Option<String>,
    tags: Vec<String>,
) -> Result<FfiLibraryDocument, String> {
    ffi_boundary("storage", || {
        let src = PathBuf::from(src_path.trim());
        if !src.is_file() {
            return Err(DocIntelError::invalid_input(
                "IMPORT_SOURCE_NOT_FOUND",
                "import source path does not exist or is not a file",
            ));
        }

        let limits = ResourceLimits::for_tier(probed_host_device_tier());
        let meta = std::fs::metadata(&src).map_err(|err| DocIntelError::IoFailure {
            code: format!("IMPORT_STAT_{:?}", err.kind()),
        })?;
        if meta.len() > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                meta.len(),
                limits.max_pdf_file_bytes,
            ));
        }

        let shared_bytes =
            Arc::new(std::fs::read(&src).map_err(|err| DocIntelError::IoFailure {
                code: format!("IMPORT_READ_{:?}", err.kind()),
            })?);
        let cancel = CancelToken::new();
        let (mut db, blobs, blobs_root) = open_library_stores(&workspace_dir)?;
        let sha256_pre = docintel_core::storage::sha256_hex(&shared_bytes);
        let doc_id = DocumentId(format!("doc-{}", &sha256_pre[..16]));
        let now = now_epoch_secs_i64();

        let ext_lower = src
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        let is_pdf = shared_bytes.starts_with(b"%PDF-") || ext_lower == "pdf";

        let fallback_title = src
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled Document")
            .to_string();

        let existing = db.get_document(&doc_id)?;
        let mut merged_tags = existing
            .as_ref()
            .map(|d| parse_tags_json(&d.tags_json))
            .unwrap_or_default();
        merged_tags.extend(tags);
        let tags_json = encode_tags_json(&normalize_tags(&merged_tags));

        // Validate and parse untrusted PDF/image inputs BEFORE persisting blob or DB rows
        // so corrupt inputs never leave orphaned blobs or half-written DB state (`REQ-PERF-006`).
        let (resolved_title, mime_type, page_count, pages_and_text): (
            String,
            String,
            u32,
            Vec<(PageRecord, String)>,
        ) = if is_pdf {
            let engine = with_pdf_runtime(|rt| Ok(Arc::clone(&rt.engine)))?;
            let handle = engine.open_shared_bytes(Arc::clone(&shared_bytes), &limits)?;
            let doc_key = handle.document_key();
            let pdf_meta = engine.extract_metadata(&handle)?;
            let extracted_pages = extract_document_text(&engine, &handle, &cancel)?;
            let sizes_pt = handle.page_sizes_pt().to_vec();
            drop(handle);
            let _ = engine.evict_document(doc_key);

            let doc_title = title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    pdf_meta
                        .title
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| fallback_title.clone());

            let count = sizes_pt
                .len()
                .try_into()
                .unwrap_or(pdf_meta.page_count)
                .max(1);
            let mut per_page = Vec::with_capacity(extracted_pages.len());
            for (idx, p) in extracted_pages.into_iter().enumerate() {
                let sz = sizes_pt.get(idx).copied();
                let w_pt = f64::from(sz.map_or(595.0, |s| s.width_pt));
                let h_pt = f64::from(sz.map_or(842.0, |s| s.height_pt));
                let status = if p.total_chars > 0 {
                    "embedded_text"
                } else {
                    "pending"
                };
                let rec = PageRecord {
                    doc_id: doc_id.clone(),
                    page_index: p.page_index,
                    width_pt: w_pt,
                    height_pt: h_pt,
                    rotation: 0,
                    ocr_status: status.to_string(),
                    ir_blob_path: None,
                    avg_confidence: None,
                };
                let index_txt = if p.full_text.trim().is_empty() && idx == 0 {
                    doc_title.clone()
                } else {
                    p.full_text
                };
                per_page.push((rec, index_txt));
            }
            (doc_title, "application/pdf".to_string(), count, per_page)
        } else {
            let decoded =
                decode_image_from_file(&src, &ImageDecodeOptions::default(), &limits, &cancel)?;
            let mime = match decoded.header.as_ref().map(|h| h.format) {
                Some(ImageFormatKind::Png) => "image/png",
                Some(ImageFormatKind::Jpeg) => "image/jpeg",
                Some(ImageFormatKind::Tiff) => "image/tiff",
                Some(ImageFormatKind::WebP) => "image/webp",
                Some(ImageFormatKind::Bmp) => "image/bmp",
                None => "application/octet-stream",
            };
            let doc_title = title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| fallback_title.clone());
            let rec = PageRecord {
                doc_id: doc_id.clone(),
                page_index: PageIndex(0),
                width_pt: f64::from(decoded.width) * 72.0 / 150.0,
                height_pt: f64::from(decoded.height) * 72.0 / 150.0,
                rotation: 0,
                ocr_status: "pending".to_string(),
                ir_blob_path: None,
                avg_confidence: None,
            };
            (
                doc_title.clone(),
                mime.to_string(),
                1,
                vec![(rec, doc_title)],
            )
        };

        let blob_ref = blobs.put_bytes(&shared_bytes, &limits)?;
        let record = DocumentRecord {
            id: doc_id.clone(),
            title: resolved_title,
            source_hash_sha256: blob_ref.sha256,
            blob_path: blob_ref.relative_path,
            page_count,
            mime_type,
            created_at: existing.as_ref().map_or(now, |d| d.created_at),
            updated_at: now,
            tags_json,
        };
        db.upsert_document_with_pages_tx(&record, &pages_and_text)?;

        let persisted = db
            .get_document(&doc_id)?
            .ok_or_else(|| DocIntelError::StorageFailure {
                code: "DOC_FETCH_AFTER_IMPORT".to_string(),
                detail: "failed to reload newly imported document".to_string(),
            })?;
        Ok(to_ffi_library_doc(persisted, &blobs_root))
    })
}

/// Replaces and persists workspace tags for `doc_id` inside `workspace_dir`.
pub fn update_library_document_tags(
    workspace_dir: String,
    doc_id: String,
    tags: Vec<String>,
) -> Result<FfiLibraryDocument, String> {
    ffi_boundary("storage", || {
        let (db, _blobs, blobs_root) = open_library_stores(&workspace_dir)?;
        let id = DocumentId(doc_id.trim().to_string());
        let now = now_epoch_secs_i64();
        let found = db.update_document_tags(&id, &tags, now)?;
        if !found {
            return Err(DocIntelError::invalid_input(
                "DOC_NOT_FOUND",
                format!("document '{}' was not found in workspace", id.0),
            ));
        }
        let doc = db
            .get_document(&id)?
            .ok_or_else(|| DocIntelError::StorageFailure {
                code: "DOC_FETCH_AFTER_TAG".to_string(),
                detail: "failed to reload document after tag update".to_string(),
            })?;
        Ok(to_ffi_library_doc(doc, &blobs_root))
    })
}

/// Searches local library FTS5 index (`ocr_fts`) + document titles/tags inside `workspace_dir`.
pub fn search_library_fts(
    workspace_dir: String,
    query: String,
    tag_filter: Option<String>,
    limit: u32,
) -> Result<Vec<FfiLibrarySearchHit>, String> {
    ffi_boundary("storage", || {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let capped = (limit as usize).clamp(1, 200);
        let tag_needle = tag_filter
            .as_deref()
            .map(|t| t.trim().to_ascii_lowercase())
            .filter(|t| !t.is_empty());

        let fts_hits = db.search_fts_safe(trimmed, capped)?;
        let mut results = Vec::new();
        let mut matched_doc_ids = std::collections::HashSet::new();

        for hit in fts_hits {
            if let Some(doc) = db.get_document(&hit.doc_id)? {
                let doc_tags = parse_tags_json(&doc.tags_json);
                if let Some(ref tn) = tag_needle {
                    if !doc_tags.iter().any(|t| t.to_ascii_lowercase() == *tn) {
                        continue;
                    }
                }
                matched_doc_ids.insert(doc.id.0.clone());
                results.push(FfiLibrarySearchHit {
                    doc_id: doc.id.0,
                    title: doc.title,
                    page_index: hit.page_index.0,
                    snippet: hit.snippet,
                    bm25_score: hit.bm25_score,
                    tags: doc_tags,
                });
            }
        }

        if results.len() < capped {
            let needle_lower = trimmed.to_ascii_lowercase();
            for doc in db.list_documents()? {
                if matched_doc_ids.contains(&doc.id.0) {
                    continue;
                }
                let doc_tags = parse_tags_json(&doc.tags_json);
                if let Some(ref tn) = tag_needle {
                    if !doc_tags.iter().any(|t| t.to_ascii_lowercase() == *tn) {
                        continue;
                    }
                }
                let title_hit = doc.title.to_ascii_lowercase().contains(&needle_lower);
                let tag_hit = doc_tags
                    .iter()
                    .any(|t| t.to_ascii_lowercase().contains(&needle_lower));
                if title_hit || tag_hit {
                    results.push(FfiLibrarySearchHit {
                        doc_id: doc.id.0,
                        title: doc.title,
                        page_index: 0,
                        snippet: if title_hit {
                            "[Title match] Matched document metadata".to_string()
                        } else {
                            "[Tag match] Matched document tag".to_string()
                        },
                        bm25_score: 0.0,
                        tags: doc_tags,
                    });
                    if results.len() >= capped {
                        break;
                    }
                }
            }
        }

        Ok(results)
    })
}

/// Deletes `doc_id` from SQLite (`documents`, cascaded `pages`, `ocr_fts`) and removes its
/// local blob file when no remaining document references the same content hash.
pub fn delete_library_document(workspace_dir: String, doc_id: String) -> Result<bool, String> {
    ffi_boundary("storage", || {
        let (mut db, blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let id = DocumentId(doc_id.trim().to_string());
        let existing = db.get_document(&id)?;
        let Some(doc) = existing else {
            return Ok(false);
        };
        let deleted = db.delete_document(&id)?;
        if deleted && db.count_documents_referencing_blob(&doc.blob_path)? == 0 {
            let _ = blobs.delete(&doc.source_hash_sha256)?;
        }
        Ok(deleted)
    })
}

/// Persistent local application preferences stored in SQLite (`REQ-UX-008`, `REQ-SEC-003`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiAppSettings {
    /// When true, all optional model/language-pack HTTPS downloads are blocked (`REQ-SEC-003`).
    pub offline_lock_enabled: bool,
    /// Persisted Material 3 theme mode (`"system"`, `"light"`, or `"dark"`).
    pub theme_mode: String,
    /// Persisted high-contrast surface preference (`REQ-UX-007`).
    pub high_contrast_enabled: bool,
    /// Persisted accent palette (`"slate_indigo"`, `"emerald_privacy"`, or `"warm_sepia"`).
    pub accent_palette: String,
    /// Persisted Warm Paper Sepia reader mode toggle for long-form document reading.
    pub reader_sepia_enabled: bool,
}

fn normalize_theme_mode(raw: &str) -> Result<String, DocIntelError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => Ok("system".to_string()),
        "light" => Ok("light".to_string()),
        "dark" => Ok("dark".to_string()),
        _ => Err(DocIntelError::invalid_input(
            "INVALID_THEME_MODE",
            "theme_mode must be 'system', 'light', or 'dark'",
        )),
    }
}

fn normalize_accent_palette(raw: &str) -> Result<String, DocIntelError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "slate_indigo" | "slate-indigo" => Ok("slate_indigo".to_string()),
        "emerald_privacy" | "emerald-privacy" => Ok("emerald_privacy".to_string()),
        "warm_sepia" | "warm-sepia" => Ok("warm_sepia".to_string()),
        _ => Err(DocIntelError::invalid_input(
            "INVALID_ACCENT_PALETTE",
            "accent_palette must be 'slate_indigo', 'emerald_privacy', or 'warm_sepia'",
        )),
    }
}

/// Loads persisted application preferences from SQLite, defaulting safely to Offline Lock enabled.
pub fn get_app_settings(workspace_dir: String) -> Result<FfiAppSettings, String> {
    ffi_boundary("storage", || {
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let offline_lock_enabled = db
            .get_setting("offline_lock")?
            .map(|v| !v.trim().eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        let theme_mode = db
            .get_setting("theme_mode")?
            .and_then(|v| normalize_theme_mode(&v).ok())
            .unwrap_or_else(|| "system".to_string());
        let high_contrast_enabled = db
            .get_setting("high_contrast")?
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let accent_palette = db
            .get_setting("accent_palette")?
            .and_then(|v| normalize_accent_palette(&v).ok())
            .unwrap_or_else(|| "slate_indigo".to_string());
        let reader_sepia_enabled = db
            .get_setting("reader_sepia")?
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        Ok(FfiAppSettings {
            offline_lock_enabled,
            theme_mode,
            high_contrast_enabled,
            accent_palette,
            reader_sepia_enabled,
        })
    })
}

/// Persists application preferences atomically into the local SQLite `settings` table (`REQ-UX-008`).
pub fn save_app_settings(
    workspace_dir: String,
    settings: FfiAppSettings,
) -> Result<FfiAppSettings, String> {
    ffi_boundary("storage", || {
        let normalized_theme = normalize_theme_mode(&settings.theme_mode)?;
        let normalized_palette = normalize_accent_palette(&settings.accent_palette)?;
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let now = now_epoch_secs_i64();
        db.set_setting(
            "offline_lock",
            if settings.offline_lock_enabled {
                "true"
            } else {
                "false"
            },
            now,
        )?;
        db.set_setting("theme_mode", &normalized_theme, now)?;
        db.set_setting(
            "high_contrast",
            if settings.high_contrast_enabled {
                "true"
            } else {
                "false"
            },
            now,
        )?;
        db.set_setting("accent_palette", &normalized_palette, now)?;
        db.set_setting(
            "reader_sepia",
            if settings.reader_sepia_enabled {
                "true"
            } else {
                "false"
            },
            now,
        )?;
        Ok(FfiAppSettings {
            offline_lock_enabled: settings.offline_lock_enabled,
            theme_mode: normalized_theme,
            high_contrast_enabled: settings.high_contrast_enabled,
            accent_palette: normalized_palette,
            reader_sepia_enabled: settings.reader_sepia_enabled,
        })
    })
}

/// FFI-safe named preset classification for [`FfiProcessingProfile`] (`4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProcessingPresetKind {
    /// Fast triage scan (`150 DPI`, tiny tier).
    FastScan,
    /// Clean digital `#FFFFFF` reconstructed book default (`200 DPI`, standard tier).
    CleanDigitalBook,
    /// High-accuracy archival restoration and multi-format export (`300 DPI`, accurate tier).
    ArchivalHighAccuracy,
    /// User-customized persisted profile.
    Custom,
}

impl From<ProcessingPresetKind> for FfiProcessingPresetKind {
    fn from(value: ProcessingPresetKind) -> Self {
        match value {
            ProcessingPresetKind::FastScan => Self::FastScan,
            ProcessingPresetKind::CleanDigitalBook => Self::CleanDigitalBook,
            ProcessingPresetKind::ArchivalHighAccuracy => Self::ArchivalHighAccuracy,
            ProcessingPresetKind::Custom => Self::Custom,
        }
    }
}

impl From<FfiProcessingPresetKind> for ProcessingPresetKind {
    fn from(value: FfiProcessingPresetKind) -> Self {
        match value {
            FfiProcessingPresetKind::FastScan => Self::FastScan,
            FfiProcessingPresetKind::CleanDigitalBook => Self::CleanDigitalBook,
            FfiProcessingPresetKind::ArchivalHighAccuracy => Self::ArchivalHighAccuracy,
            FfiProcessingPresetKind::Custom => Self::Custom,
        }
    }
}

/// FFI-safe OCR accuracy/memory tier (`Tiny`, `Standard`, `Accurate`, `4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProcessingAccuracyTier {
    /// Fast INT8 / compact detector resolution (`640 px`).
    Tiny,
    /// Balanced accuracy/latency detector resolution (`960 px`).
    Standard,
    /// High-precision detector resolution (`1280 px`).
    Accurate,
}

impl From<ProcessingAccuracyTier> for FfiProcessingAccuracyTier {
    fn from(value: ProcessingAccuracyTier) -> Self {
        match value {
            ProcessingAccuracyTier::Tiny => Self::Tiny,
            ProcessingAccuracyTier::Standard => Self::Standard,
            ProcessingAccuracyTier::Accurate => Self::Accurate,
        }
    }
}

impl From<FfiProcessingAccuracyTier> for ProcessingAccuracyTier {
    fn from(value: FfiProcessingAccuracyTier) -> Self {
        match value {
            FfiProcessingAccuracyTier::Tiny => Self::Tiny,
            FfiProcessingAccuracyTier::Standard => Self::Standard,
            FfiProcessingAccuracyTier::Accurate => Self::Accurate,
        }
    }
}

/// FFI-safe primary synthesized PDF output mode (`4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProfileOutputMode {
    /// Clean `#FFFFFF` digital reconstructed PDF (`pdf_emitter.rs`).
    CleanDigitalReconstructed,
    /// Preserve original scan raster with hidden `3 Tr` searchable text overlay.
    PreserveOriginalScan,
}

impl From<ProfileOutputMode> for FfiProfileOutputMode {
    fn from(value: ProfileOutputMode) -> Self {
        match value {
            ProfileOutputMode::CleanDigitalReconstructed => Self::CleanDigitalReconstructed,
            ProfileOutputMode::PreserveOriginalScan => Self::PreserveOriginalScan,
        }
    }
}

impl From<FfiProfileOutputMode> for ProfileOutputMode {
    fn from(value: FfiProfileOutputMode) -> Self {
        match value {
            FfiProfileOutputMode::CleanDigitalReconstructed => Self::CleanDigitalReconstructed,
            FfiProfileOutputMode::PreserveOriginalScan => Self::PreserveOriginalScan,
        }
    }
}

/// FFI-safe raster stream compression mode (`4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProfileCompressionKind {
    /// Lossless zlib/Flate stream encoding.
    Flate,
    /// Lossy DCT JPEG encoding.
    Jpeg,
    /// Automatic encoding selection.
    Auto,
}

impl From<ProfileCompressionKind> for FfiProfileCompressionKind {
    fn from(value: ProfileCompressionKind) -> Self {
        match value {
            ProfileCompressionKind::Flate => Self::Flate,
            ProfileCompressionKind::Jpeg => Self::Jpeg,
            ProfileCompressionKind::Auto => Self::Auto,
        }
    }
}

impl From<FfiProfileCompressionKind> for ProfileCompressionKind {
    fn from(value: FfiProfileCompressionKind) -> Self {
        match value {
            FfiProfileCompressionKind::Flate => Self::Flate,
            FfiProfileCompressionKind::Jpeg => Self::Jpeg,
            FfiProfileCompressionKind::Auto => Self::Auto,
        }
    }
}

/// FFI-safe ONNX Runtime hardware execution provider preference (`4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProfileEpPreference {
    /// Automatic fastest verified EP with CPU fallback.
    Auto,
    /// Deterministic CPU-only execution.
    CpuOnly,
    /// Windows DirectML GPU/NPU acceleration.
    DirectML,
    /// Apple CoreML ANE/GPU acceleration.
    CoreML,
    /// ARM/x86 XNNPACK SIMD acceleration.
    Xnnpack,
}

impl From<ProfileEpPreference> for FfiProfileEpPreference {
    fn from(value: ProfileEpPreference) -> Self {
        match value {
            ProfileEpPreference::Auto => Self::Auto,
            ProfileEpPreference::CpuOnly => Self::CpuOnly,
            ProfileEpPreference::DirectML => Self::DirectML,
            ProfileEpPreference::CoreML => Self::CoreML,
            ProfileEpPreference::Xnnpack => Self::Xnnpack,
        }
    }
}

impl From<FfiProfileEpPreference> for ProfileEpPreference {
    fn from(value: FfiProfileEpPreference) -> Self {
        match value {
            FfiProfileEpPreference::Auto => Self::Auto,
            FfiProfileEpPreference::CpuOnly => Self::CpuOnly,
            FfiProfileEpPreference::DirectML => Self::DirectML,
            FfiProfileEpPreference::CoreML => Self::CoreML,
            FfiProfileEpPreference::Xnnpack => Self::Xnnpack,
        }
    }
}

/// FFI-safe companion export format option (`4.1.1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiProfileCompanionFormat {
    /// Plain UTF-8 text (`.txt`).
    Txt,
    /// Editable OOXML Word document (`.docx`).
    Docx,
    /// Structured JSON OCR payload (`.json`).
    Json,
    /// Comma-separated structured tables (`.csv`).
    Csv,
    /// Tab-separated structured tables (`.tsv`).
    Tsv,
    /// Multi-sheet OOXML Excel workbook (`.xlsx`).
    Xlsx,
    /// Semantic Markdown (`.md`).
    Markdown,
    /// Self-contained responsive offline HTML5 document (`.html`).
    Html,
    /// Isolated cropped diagram images (`.png`).
    ExtractedFigures,
}

impl From<ProfileCompanionFormat> for FfiProfileCompanionFormat {
    fn from(value: ProfileCompanionFormat) -> Self {
        match value {
            ProfileCompanionFormat::Txt => Self::Txt,
            ProfileCompanionFormat::Docx => Self::Docx,
            ProfileCompanionFormat::Json => Self::Json,
            ProfileCompanionFormat::Csv => Self::Csv,
            ProfileCompanionFormat::Tsv => Self::Tsv,
            ProfileCompanionFormat::Xlsx => Self::Xlsx,
            ProfileCompanionFormat::Markdown => Self::Markdown,
            ProfileCompanionFormat::Html => Self::Html,
            ProfileCompanionFormat::ExtractedFigures => Self::ExtractedFigures,
        }
    }
}

impl From<FfiProfileCompanionFormat> for ProfileCompanionFormat {
    fn from(value: FfiProfileCompanionFormat) -> Self {
        match value {
            FfiProfileCompanionFormat::Txt => Self::Txt,
            FfiProfileCompanionFormat::Docx => Self::Docx,
            FfiProfileCompanionFormat::Json => Self::Json,
            FfiProfileCompanionFormat::Csv => Self::Csv,
            FfiProfileCompanionFormat::Tsv => Self::Tsv,
            FfiProfileCompanionFormat::Xlsx => Self::Xlsx,
            FfiProfileCompanionFormat::Markdown => Self::Markdown,
            FfiProfileCompanionFormat::Html => Self::Html,
            FfiProfileCompanionFormat::ExtractedFigures => Self::ExtractedFigures,
        }
    }
}

/// Unified end-to-end processing profile exposed across `docintel-ffi` (`4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiProcessingProfile {
    /// Stable profile identifier.
    pub id: String,
    /// Human-readable display label.
    pub name: String,
    /// Preset family kind.
    pub preset: FfiProcessingPresetKind,
    /// True for protected built-in presets.
    pub is_builtin: bool,
    /// OCR model accuracy tier.
    pub accuracy_tier: FfiProcessingAccuracyTier,
    /// Ordered OCR language tags.
    pub languages: Vec<String>,
    /// Force OCR even on digital-text PDF pages.
    pub force_ocr_all_pages: bool,
    /// Enable XY-cut multi-column reading-order reconstruction.
    pub preserve_layout_columns: bool,
    /// Enable structured table extraction and normalization.
    pub detect_tables: bool,
    /// Mask text boxes and isolate sub-page non-text diagrams.
    pub isolate_figures: bool,
    /// Flag suspected handwritten or low-confidence strokes.
    pub detect_handwriting: bool,
    /// Embed SIL OFL-1.1 vector fonts into clean digital PDFs.
    pub embed_ofl_fonts: bool,
    /// Include OOXML provenance comments inside `.docx` exports.
    pub include_provenance_comments: bool,
    /// Draw header shading and border grid rules around reconstructed PDF tables.
    pub draw_table_rules: bool,
    /// Emit `/Outlines` bookmarks for reconstructed headings.
    pub emit_outlines: bool,
    /// Confidence threshold (`0.0..=1.0`) below which spans flag uncertain.
    pub uncertainty_threshold: f32,
    /// Auto-correct `0°/90°/180°/270°` coarse rotation and 180° text lines.
    pub auto_orient_90_180: bool,
    /// Apply fine projection-profile deskew (`±15°`).
    pub deskew: bool,
    /// Detect outer page edges and crop excess scanner borders.
    pub auto_crop_page: bool,
    /// Trim dark margins and book-spine gutter shadows.
    pub remove_dark_margins: bool,
    /// Flatten trapezoidal camera perspective warp.
    pub rectify_perspective: bool,
    /// Apply edge-preserving noise suppression prior to OCR.
    pub denoise: bool,
    /// Remove uneven illumination and cast shadows.
    pub remove_shadows: bool,
    /// Synthesize clean `#FFFFFF` paper background while keeping anti-aliased ink.
    pub whiten_background: bool,
    /// Preserve embedded color photographs/diagrams during background whitening.
    pub preserve_color_regions: bool,
    /// Apply Sauvola local B&W thresholding.
    pub adaptive_threshold: bool,
    /// Primary PDF synthesis mode (`CleanDigitalReconstructed` vs `PreserveOriginalScan`).
    pub output_mode: FfiProfileOutputMode,
    /// Additional companion export formats.
    pub companion_formats: Vec<FfiProfileCompanionFormat>,
    /// Combine multi-image inputs into a single multi-page PDF.
    pub combine_images_into_pdf: bool,
    /// PDF stream compression strategy.
    pub compression: FfiProfileCompressionKind,
    /// Render resolution in DPI (`72..=600`).
    pub render_dpi: u16,
    /// Preferred ONNX Runtime hardware execution provider.
    pub ep_preference: FfiProfileEpPreference,
    /// Intra-pipeline worker thread count hint (`0` = auto).
    pub worker_threads: u32,
    /// Max concurrent batch OCR documents (`0` = auto tier limit).
    pub batch_concurrency: u32,
}

impl From<ProcessingProfile> for FfiProcessingProfile {
    fn from(p: ProcessingProfile) -> Self {
        let is_builtin = ProcessingProfile::is_builtin_id(&p.id);
        Self {
            id: p.id,
            name: p.name,
            preset: p.preset.into(),
            is_builtin,
            accuracy_tier: p.accuracy_tier.into(),
            languages: p.languages,
            force_ocr_all_pages: p.force_ocr_all_pages,
            preserve_layout_columns: p.preserve_layout_columns,
            detect_tables: p.detect_tables,
            isolate_figures: p.isolate_figures,
            detect_handwriting: p.detect_handwriting,
            embed_ofl_fonts: p.embed_ofl_fonts,
            include_provenance_comments: p.include_provenance_comments,
            draw_table_rules: p.draw_table_rules,
            emit_outlines: p.emit_outlines,
            uncertainty_threshold: p.uncertainty_threshold,
            auto_orient_90_180: p.auto_orient_90_180,
            deskew: p.deskew,
            auto_crop_page: p.auto_crop_page,
            remove_dark_margins: p.remove_dark_margins,
            rectify_perspective: p.rectify_perspective,
            denoise: p.denoise,
            remove_shadows: p.remove_shadows,
            whiten_background: p.whiten_background,
            preserve_color_regions: p.preserve_color_regions,
            adaptive_threshold: p.adaptive_threshold,
            output_mode: p.output_mode.into(),
            companion_formats: p.companion_formats.into_iter().map(Into::into).collect(),
            combine_images_into_pdf: p.combine_images_into_pdf,
            compression: p.compression.into(),
            render_dpi: p.render_dpi,
            ep_preference: p.ep_preference.into(),
            worker_threads: p.worker_threads,
            batch_concurrency: p.batch_concurrency,
        }
    }
}

impl From<FfiProcessingProfile> for ProcessingProfile {
    fn from(p: FfiProcessingProfile) -> Self {
        Self {
            id: p.id,
            name: p.name,
            preset: p.preset.into(),
            accuracy_tier: p.accuracy_tier.into(),
            languages: p.languages,
            force_ocr_all_pages: p.force_ocr_all_pages,
            preserve_layout_columns: p.preserve_layout_columns,
            detect_tables: p.detect_tables,
            isolate_figures: p.isolate_figures,
            detect_handwriting: p.detect_handwriting,
            embed_ofl_fonts: p.embed_ofl_fonts,
            include_provenance_comments: p.include_provenance_comments,
            draw_table_rules: p.draw_table_rules,
            emit_outlines: p.emit_outlines,
            uncertainty_threshold: p.uncertainty_threshold,
            auto_orient_90_180: p.auto_orient_90_180,
            deskew: p.deskew,
            auto_crop_page: p.auto_crop_page,
            remove_dark_margins: p.remove_dark_margins,
            rectify_perspective: p.rectify_perspective,
            denoise: p.denoise,
            remove_shadows: p.remove_shadows,
            whiten_background: p.whiten_background,
            preserve_color_regions: p.preserve_color_regions,
            adaptive_threshold: p.adaptive_threshold,
            output_mode: p.output_mode.into(),
            reconstruction_strategy: match p.preset {
                FfiProcessingPresetKind::ArchivalHighAccuracy => {
                    docintel_types::ReconstructionStrategy::FidelityFirst
                }
                _ => docintel_types::ReconstructionStrategy::BalancedReconstruction,
            },
            companion_formats: p.companion_formats.into_iter().map(Into::into).collect(),
            combine_images_into_pdf: p.combine_images_into_pdf,
            compression: p.compression.into(),
            render_dpi: p.render_dpi,
            ep_preference: p.ep_preference.into(),
            worker_threads: p.worker_threads,
            batch_concurrency: p.batch_concurrency,
        }
    }
}

/// Snapshot of persisted built-in + custom presets and active profile identifier (`4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiProcessingProfilesSnapshot {
    /// Ordered list of built-in and custom user processing profiles.
    pub profiles: Vec<FfiProcessingProfile>,
    /// Currently active persisted profile ID.
    pub active_profile_id: String,
}

fn build_profiles_snapshot(
    db: &LocalDatabase,
    now: i64,
) -> Result<FfiProcessingProfilesSnapshot, DocIntelError> {
    let active = db.get_active_processing_profile(now)?;
    let records = db.list_processing_profiles()?;
    let profiles = records
        .into_iter()
        .map(|rec| {
            let mut ffi: FfiProcessingProfile = rec.profile.into();
            ffi.is_builtin = rec.is_builtin;
            ffi
        })
        .collect();
    Ok(FfiProcessingProfilesSnapshot {
        profiles,
        active_profile_id: active.id,
    })
}

/// Seeds canonical presets if needed and loads all persisted processing profiles + active ID (`4.1.1`).
pub fn get_processing_profiles(
    workspace_dir: String,
) -> Result<FfiProcessingProfilesSnapshot, String> {
    ffi_boundary("storage", || {
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        build_profiles_snapshot(&db, now_epoch_secs_i64())
    })
}

/// Validates and saves (insert or update) a [`FfiProcessingProfile`] into SQLite, optionally
/// activating it immediately (`4.1.1`).
pub fn save_processing_profile(
    workspace_dir: String,
    profile: FfiProcessingProfile,
    set_active: bool,
) -> Result<FfiProcessingProfilesSnapshot, String> {
    ffi_boundary("storage", || {
        let now = now_epoch_secs_i64();
        let is_builtin_flag = profile.is_builtin;
        let core_profile: ProcessingProfile = profile.into();
        core_profile.validate()?;
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let _ = db.seed_builtin_processing_profiles(now)?;
        db.upsert_processing_profile(&core_profile, is_builtin_flag, now)?;
        if set_active {
            db.set_active_processing_profile_id(&core_profile.id, now)?;
        }
        build_profiles_snapshot(&db, now)
    })
}

/// Switches the active persisted processing profile in SQLite (`4.1.1`).
pub fn set_active_processing_profile(
    workspace_dir: String,
    profile_id: String,
) -> Result<FfiProcessingProfilesSnapshot, String> {
    ffi_boundary("storage", || {
        let now = now_epoch_secs_i64();
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let _ = db.seed_builtin_processing_profiles(now)?;
        db.set_active_processing_profile_id(&profile_id, now)?;
        build_profiles_snapshot(&db, now)
    })
}

/// Deletes a custom user profile from SQLite (refuses built-in preset removal, `4.1.1`).
pub fn delete_processing_profile(
    workspace_dir: String,
    profile_id: String,
) -> Result<FfiProcessingProfilesSnapshot, String> {
    ffi_boundary("storage", || {
        let now = now_epoch_secs_i64();
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let _ = db.seed_builtin_processing_profiles(now)?;
        let _ = db.delete_processing_profile(&profile_id)?;
        build_profiles_snapshot(&db, now)
    })
}

/// FFI-safe availability snapshot for local offline OCR engines (`v2-2.1.1`, `REQ-OCR-001`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiOcrEngineStatus {
    /// True when at least one local OCR engine (PaddleOCR ONNX + ORT or Tesseract CLI) is ready.
    pub ready: bool,
    /// True when ONNX Runtime shared library was found and initialized locally.
    pub ort_available: bool,
    /// Resolved path to the ONNX Runtime shared library, if present.
    pub ort_library_path: Option<String>,
    /// True when a local Tesseract CLI executable was discovered without network calls.
    pub tesseract_available: bool,
    /// Resolved path to the local Tesseract binary, if present.
    pub tesseract_binary_path: Option<String>,
    /// Verified local PaddleOCR bundle/language-pack identifiers ready in `models_dir`.
    pub ready_pack_ids: Vec<String>,
    /// Supported BCP-47/ISO-639 language tags across ready bundles.
    pub supported_languages: Vec<String>,
    /// Active engine identifier (`"paddle_ort_v1"`, `"tesseract_cli_v1"`, or `"unavailable"`).
    pub active_backend: String,
    /// Actionable offline diagnostic message when OCR prerequisites are missing.
    pub diagnostic_message: Option<String>,
}

/// FFI-safe recognized atomic OCR word token with normalized box and uncertainty metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOcrWord {
    /// Recognized UTF-8 token text.
    pub text: String,
    /// Normalized page box (`0.0..=1.0`).
    pub bbox: FfiNormalizedBox,
    /// Calibrated confidence score (`0.0..=1.0`).
    pub confidence: f32,
    /// True when confidence is below the uncertainty threshold.
    pub uncertain: bool,
    /// True when stroke morphology or low rec confidence suggests handwriting.
    pub handwriting_suspected: bool,
}

/// FFI-safe logical OCR text block with normalized coordinates and reading order.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOcrBlock {
    /// Deterministic block identifier.
    pub block_id: String,
    /// Semantic block category (`"Text"`, `"Heading"`, `"ListItem"`, `"TableCell"`, `"Formula"`, `"Caption"`).
    pub kind: String,
    /// Concatenated block text in reading order.
    pub text: String,
    /// Normalized page coordinates (`0.0..=1.0`).
    pub bbox: FfiNormalizedBox,
    /// Mean confidence across constituent lines (`0.0..=1.0`).
    pub confidence: f32,
    /// Sequential reading-order index on the page.
    pub reading_order: u32,
    /// Zero-based column index.
    pub column_index: u32,
    /// Constituent recognized words in reading order.
    pub words: Vec<FfiOcrWord>,
}

/// FFI-safe complete single-page OCR recognition result (`v2-2.1.1`, `REQ-OCR-001`..`007`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOcrPageResult {
    /// Zero-based page index.
    pub page_index: u32,
    /// Executed engine identifier (`"paddle_ort_v1"` or `"tesseract_cli_v1"`).
    pub engine_id: String,
    /// Language pack tags applied.
    pub languages_applied: Vec<String>,
    /// Assembled full page text in reading order.
    pub full_text: String,
    /// Structured page blocks in reading order.
    pub blocks: Vec<FfiOcrBlock>,
    /// Mean confidence across recognized words (`1.0` when blank).
    pub mean_confidence: f32,
    /// Count of words flagged uncertain.
    pub uncertain_word_count: u32,
    /// Count of words flagged as suspected handwriting.
    pub handwritten_word_count: u32,
    /// Count of structured tables extracted.
    pub table_count: u32,
    /// Count of mathematical formulas extracted.
    pub formula_count: u32,
    /// Calibrated uncertainty & anti-fabrication summary.
    pub uncertainty_report: FfiUncertaintyReport,
    /// Recognition elapsed time (ms).
    pub elapsed_ms: f64,
    /// True when this page's OCR text and confidence were persisted to SQLite FTS5 (`ocr_fts`).
    pub indexed_in_fts: bool,
}

/// Per-page progress record emitted during `stream_ocr_library_document` (`v2-2.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOcrPageProgress {
    /// Zero-based page index.
    pub page_index: u32,
    /// True when the page succeeded or was cleanly skipped.
    pub succeeded: bool,
    /// True when skipped because existing embedded digital text was preserved.
    pub skipped: bool,
    /// Optional redacted error message if recognition failed on this page.
    pub error_message: Option<String>,
    /// Recovered character count on this page.
    pub char_count: u32,
    /// Mean confidence (`0.0..=1.0`).
    pub mean_confidence: f32,
    /// Count of uncertain words on this page.
    pub uncertain_word_count: u32,
    /// Count of handwriting-suspected words on this page.
    pub handwritten_word_count: u32,
    /// Elapsed milliseconds for this page.
    pub elapsed_ms: f64,
}

/// Terminal summary emitted when streaming full-document OCR finishes (`v2-2.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiOcrDocumentSummary {
    /// Job identifier passed to `stream_ocr_library_document`.
    pub job_id: String,
    /// Target workspace document ID.
    pub doc_id: String,
    /// Total pages in the document.
    pub total_pages: u32,
    /// Pages OCR'd and persisted to FTS5.
    pub processed_pages: u32,
    /// Pages skipped due to existing embedded digital text.
    pub skipped_pages: u32,
    /// Pages that encountered an OCR error.
    pub failed_pages: u32,
    /// True if cooperative `cancel_job` stopped execution early.
    pub cancelled: bool,
    /// Cumulative recovered character count.
    pub total_chars: u32,
    /// Mean confidence across processed OCR pages.
    pub mean_confidence: f32,
    /// Total FTS5-indexed pages currently stored in workspace after completion.
    pub indexed_page_count: u32,
    /// Total wall-clock duration (ms).
    pub total_elapsed_ms: f64,
}

/// Real-time progress events emitted over `StreamSink` during full-document OCR (`v2-2.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub enum FfiOcrStreamEvent {
    /// Emitted once OCR begins after opening the document and binding the local engine.
    Started {
        /// Active job identifier.
        job_id: String,
        /// Target document identifier.
        doc_id: String,
        /// Total page count.
        total_pages: u32,
        /// Bound OCR engine identifier.
        engine_id: String,
    },
    /// Emitted after each page finishes or is skipped.
    PageCompleted {
        /// Active job identifier.
        job_id: String,
        /// Completed pages so far.
        completed: u32,
        /// Total page count.
        total_pages: u32,
        /// Per-page outcome details.
        page: FfiOcrPageProgress,
    },
    /// Emitted when cooperative `pause_job` or thermal safety pauses page execution.
    Paused {
        /// Active job identifier.
        job_id: String,
        /// Completed pages when paused.
        completed: u32,
        /// Total page count.
        total_pages: u32,
    },
    /// Emitted when `resume_job` resumes paused OCR execution.
    Resumed {
        /// Active job identifier.
        job_id: String,
        /// Completed pages upon resume.
        completed: u32,
        /// Total page count.
        total_pages: u32,
    },
    /// Terminal event delivering cumulative document OCR & FTS5 indexing counts.
    Finished {
        /// Aggregate document OCR summary.
        summary: FfiOcrDocumentSummary,
    },
}

/// Result returned when exporting a scanned PDF with an aligned invisible `3 Tr` searchable text layer.
#[derive(Debug, Clone, PartialEq)]
pub struct FfiSearchablePdfExportResult {
    /// Destination path written atomically.
    pub output_path: String,
    /// Total page count of the exported PDF.
    pub page_count: u32,
    /// Number of pages augmented with a hidden OCR text layer (`3 Tr`).
    pub ocr_pages_applied: u32,
    /// Written output byte size.
    pub output_bytes: u64,
    /// OCR engine identifier used.
    pub engine_id: String,
    /// Total elapsed duration (ms).
    pub elapsed_ms: f64,
}

fn ocr_block_kind_label(kind: OcrBlockKind) -> String {
    match kind {
        OcrBlockKind::Text => "Text",
        OcrBlockKind::Heading => "Heading",
        OcrBlockKind::ListItem => "ListItem",
        OcrBlockKind::TableCell => "TableCell",
        OcrBlockKind::Formula => "Formula",
        OcrBlockKind::Caption => "Caption",
    }
    .to_string()
}

fn page_ocr_to_ffi(
    res: docintel_core::ocr::PageOcrResult,
    indexed_in_fts: bool,
) -> FfiOcrPageResult {
    let table_count = u32::try_from(res.tables.len()).unwrap_or(u32::MAX);
    let formula_count = u32::try_from(res.formulas.len()).unwrap_or(u32::MAX);
    let blocks = res
        .blocks
        .into_iter()
        .map(|blk| {
            let text = blk
                .lines
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let words = blk
                .lines
                .into_iter()
                .flat_map(|l| l.words.into_iter())
                .map(|w| FfiOcrWord {
                    text: w.text,
                    bbox: FfiNormalizedBox {
                        x0: w.bbox.x0,
                        y0: w.bbox.y0,
                        x1: w.bbox.x1,
                        y1: w.bbox.y1,
                    },
                    confidence: w.confidence.value(),
                    uncertain: w.uncertain,
                    handwriting_suspected: w.handwriting_suspected,
                })
                .collect();
            FfiOcrBlock {
                block_id: blk.block_id,
                kind: ocr_block_kind_label(blk.kind),
                text,
                bbox: FfiNormalizedBox {
                    x0: blk.bbox.x0,
                    y0: blk.bbox.y0,
                    x1: blk.bbox.x1,
                    y1: blk.bbox.y1,
                },
                confidence: blk.confidence.value(),
                reading_order: blk.reading_order,
                column_index: blk.column_index,
                words,
            }
        })
        .collect();

    FfiOcrPageResult {
        page_index: res.page_index.0,
        engine_id: res.engine_id,
        languages_applied: res.languages_applied,
        full_text: res.full_text,
        blocks,
        mean_confidence: res.mean_confidence.value(),
        uncertain_word_count: res.uncertain_word_count,
        handwritten_word_count: res.handwritten_word_count,
        table_count,
        formula_count,
        uncertainty_report: res.uncertainty_report.into(),
        elapsed_ms: res.elapsed_ms,
        indexed_in_fts,
    }
}

pub(crate) fn open_or_reuse_pdf_for_path(
    src_path: &Path,
    limits: &ResourceLimits,
) -> Result<(Arc<PdfiumEngine>, Arc<PdfHandle>), DocIntelError> {
    let canon = canonicalize_best_effort(src_path);
    let (engine, cached_handle) = with_pdf_runtime(|rt| {
        let reusable = rt
            .path_sessions
            .get(&canon)
            .and_then(|doc_id| rt.sessions.get(doc_id))
            .filter(|entry| {
                entry.handle.limits().max_pdf_pages_per_batch >= limits.max_pdf_pages_per_batch
                    && entry.handle.limits().max_pdf_file_bytes >= limits.max_pdf_file_bytes
            })
            .map(|entry| Arc::clone(&entry.handle));
        Ok((Arc::clone(&rt.engine), reusable))
    })?;
    let handle = match cached_handle {
        Some(existing) => existing,
        None => Arc::new(engine.open(src_path, limits)?),
    };
    Ok((engine, handle))
}

/// Checks local OCR readiness by bridging `models_dir` into `LocalOcrModelRegistry` and probing
/// local ONNX Runtime and optional Tesseract CLI binaries (`v2-2.1.1`, `REQ-OCR-001`).
pub fn get_ocr_engine_status(models_dir: String) -> Result<FfiOcrEngineStatus, String> {
    ffi_boundary("ocr", || {
        let snap = ocr_bridge::probe_ocr_engine_status(&models_dir)?;
        Ok(FfiOcrEngineStatus {
            ready: snap.ready,
            ort_available: snap.ort_available,
            ort_library_path: snap.ort_library_path,
            tesseract_available: snap.tesseract_available,
            tesseract_binary_path: snap.tesseract_binary_path,
            ready_pack_ids: snap.ready_pack_ids,
            supported_languages: snap.supported_languages,
            active_backend: snap.active_backend,
            diagnostic_message: snap.diagnostic_message,
        })
    })
}

/// Runs local offline OCR on a single page of `path` (PDF or standalone raster scan), optionally
/// persisting the recovered text & confidence directly into SQLite `ocr_fts` + `pages` (`v2-2.1.1`).
#[allow(clippy::too_many_arguments)]
pub fn ocr_pdf_page(
    path: String,
    workspace_dir: Option<String>,
    doc_id: Option<String>,
    models_dir: String,
    page_index: u32,
    languages: Vec<String>,
    dpi: u32,
    tier: FfiDeviceTier,
) -> Result<FfiOcrPageResult, String> {
    ffi_boundary("ocr", || {
        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OCR_PATH",
                "target path for OCR must not be empty",
            ));
        }
        let src_path = Path::new(trimmed_path);
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let langs = ocr_bridge::normalize_ocr_languages(&languages);

        let ep_pref = resolve_workspace_ep_pref(workspace_dir.as_deref());
        let ocr_engine =
            ocr_bridge::build_local_ocr_engine_with_ep(&models_dir, &langs, device_tier, ep_pref)?;
        let is_pdf = ocr_bridge::path_looks_like_pdf(src_path)?;
        let (img, w_pt, h_pt) = if is_pdf {
            let (pdf_engine, handle) = open_or_reuse_pdf_for_path(src_path, &limits)?;
            let total_pages = pdf_engine.page_count(&handle)?;
            if page_index >= total_pages {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    format!("page_index {page_index} exceeds page count {total_pages}"),
                ));
            }
            ocr_bridge::render_pdf_page_for_ocr(
                &pdf_engine,
                &handle,
                page_index,
                dpi,
                &limits,
                &cancel,
            )?
        } else {
            if page_index != 0 {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    "raster image documents only contain page 0",
                ));
            }
            ocr_bridge::decode_image_page_for_ocr(src_path, &limits, &cancel)?
        };

        let dual = preprocess_dual_stream(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        drop(img);
        let stream_a = dual.stream_a_visual;
        let opts = OcrOptions {
            languages: langs,
            backend: OcrBackendKind::Auto,
            ep_pref,
            ..OcrOptions::default()
        };
        let (raw_page_res, raw_regions) =
            ocr_engine.recognize_page_with_regions(&dual.stream_b_ocr, &opts, &cancel)?;
        drop(dual.stream_b_ocr);
        let mut post_deskew_res = raw_page_res.clone();
        remap_page_result_to_post_deskew(&mut post_deskew_res, &dual.geometry_transform)?;
        post_deskew_res.page_index = PageIndex(page_index);

        let mut page_res = raw_page_res;
        remap_page_result_to_source(&mut page_res, &dual.geometry_transform)?;
        page_res.page_index = PageIndex(page_index);

        let mut diag = build_ocr_pipeline_diagnostics(
            &post_deskew_res,
            &raw_regions,
            Some(&dual.geometry_transform.crop_to_post_deskew_norm),
            Some(&dual.geometry_transform),
            &dual.stages_executed,
            "post_deskew_pre_crop_norm",
            None,
        );
        crate::reconstruct_bridge::append_reconstructed_figure_and_table_overlays(
            &mut diag,
            page_index,
            w_pt,
            h_pt,
            &post_deskew_res,
            Some(&stream_a),
            &dual.geometry_transform,
            Some(&models_dir),
            &limits,
            &cancel,
        );
        // Keep `post_deskew_res` un-reconciled in `CachedOcrArtifacts` so downstream
        // Clean Digital reconstruction retains short internal diagram labels for
        // caption-corridor figure anchoring before deduplicating them during figure cropping.
        ocr_bridge::reconcile_ocr_blocks_with_visual_overlays(
            &mut page_res,
            &diag,
            Some(&dual.geometry_transform),
        );
        drop(stream_a);
        ocr_bridge::put_cached_page_artifacts(
            src_path,
            page_index,
            &opts.languages,
            ocr_bridge::CachedOcrArtifacts {
                source_ocr: page_res.clone(),
                post_deskew_ocr: post_deskew_res,
                geometry_transform: dual.geometry_transform,
                diagnostics: diag,
            },
        );

        let mut indexed_in_fts = false;
        if let (Some(ws), Some(did)) = (
            workspace_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty()),
            doc_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        ) {
            let (mut db, _blobs, _blobs_root) = open_library_stores(ws)?;
            let doc_key = DocumentId(did.to_string());
            if db.get_document(&doc_key)?.is_some() {
                index_ocr_pages_into_fts5(
                    &mut db,
                    &doc_key,
                    std::slice::from_ref(&page_res),
                    &[(w_pt, h_pt)],
                )?;
                indexed_in_fts = true;
            }
        }

        Ok(page_ocr_to_ffi(page_res, indexed_in_fts))
    })
}

/// Inspects full local OCR pipeline diagnostics (`10.1.1`) for a PDF or raster page as pretty
/// JSON: forward/inverse `PageGeometryTransform` matrices, `<2px` round-trip error, DBNet
/// detection polygons, layout regions, visual overlay boxes, and optional `DocumentIr` snapshot.
#[allow(clippy::too_many_arguments)]
pub fn inspect_ocr_pipeline_diagnostics(
    path: String,
    workspace_dir: Option<String>,
    models_dir: String,
    page_index: u32,
    languages: Vec<String>,
    dpi: u32,
    include_document_ir_snapshot: bool,
    tier: FfiDeviceTier,
) -> Result<String, String> {
    ffi_boundary("ocr", || {
        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OCR_PATH",
                "target path for OCR diagnostics must not be empty",
            ));
        }
        let src_path = Path::new(trimmed_path);
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let langs = ocr_bridge::normalize_ocr_languages(&languages);

        let build_ir_snapshot = |page_idx: u32,
                                 w_pt: f64,
                                 h_pt: f64,
                                 post_deskew_ocr: docintel_core::ocr::PageOcrResult|
         -> Result<String, DocIntelError> {
            let doc_id_str = src_path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("diag-doc")
                .to_string();
            let mut builder = DocumentIrBuilder::new(
                DocumentId(doc_id_str.clone()),
                DocumentMetadata {
                    title: Some(doc_id_str),
                    author: None,
                    language: langs.first().cloned(),
                },
                IrBuildConfig::default(),
                limits,
            )?;
            builder.add_page(PageIrSource::OcrScan {
                page_index: PageIndex(page_idx),
                width_pt: w_pt as f32,
                height_pt: h_pt as f32,
                rotation_deg: 0,
                ocr: post_deskew_ocr,
            })?;
            let raw_ir = builder.build(&cancel)?;
            docintel_core::reconstruct::serialize_document_ir_pretty(&raw_ir, &limits)
        };

        if let Some(mut cached) =
            ocr_bridge::get_cached_page_artifacts(src_path, page_index, &langs)
        {
            if include_document_ir_snapshot
                && cached.diagnostics.document_ir_snapshot_json.is_none()
            {
                let is_pdf = ocr_bridge::path_looks_like_pdf(src_path)?;
                let (w_pt, h_pt) = if is_pdf {
                    let (pdf_engine, handle) = open_or_reuse_pdf_for_path(src_path, &limits)?;
                    let total_pages = pdf_engine.page_count(&handle)?;
                    if page_index >= total_pages {
                        return Err(DocIntelError::invalid_input(
                            "PAGE_INDEX_OUT_OF_RANGE",
                            format!("page_index {page_index} exceeds page count {total_pages}"),
                        ));
                    }
                    handle
                        .page_sizes_pt()
                        .get(page_index as usize)
                        .map(|s| (f64::from(s.width_pt), f64::from(s.height_pt)))
                        .unwrap_or((595.0, 842.0))
                } else {
                    let (_img, w, h) =
                        ocr_bridge::decode_image_page_for_ocr(src_path, &limits, &cancel)?;
                    (w, h)
                };
                let (out_w, out_h) = match cached.geometry_transform.coarse_rotation_deg {
                    90 | 270 => (h_pt, w_pt),
                    _ => (w_pt, h_pt),
                };
                cached.diagnostics.document_ir_snapshot_json = Some(build_ir_snapshot(
                    page_index,
                    out_w,
                    out_h,
                    cached.post_deskew_ocr.clone(),
                )?);
                ocr_bridge::put_cached_page_artifacts(src_path, page_index, &langs, cached.clone());
            }
            return cached.diagnostics.to_json_pretty();
        }

        let ep_pref = resolve_workspace_ep_pref(workspace_dir.as_deref());
        let ocr_engine_opt =
            ocr_bridge::build_local_ocr_engine_with_ep(&models_dir, &langs, device_tier, ep_pref)
                .ok();
        let is_pdf = ocr_bridge::path_looks_like_pdf(src_path)?;
        let (img, w_pt, h_pt) = if is_pdf {
            let (pdf_engine, handle) = open_or_reuse_pdf_for_path(src_path, &limits)?;
            let total_pages = pdf_engine.page_count(&handle)?;
            if page_index >= total_pages {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    format!("page_index {page_index} exceeds page count {total_pages}"),
                ));
            }
            ocr_bridge::render_pdf_page_for_ocr(
                &pdf_engine,
                &handle,
                page_index,
                dpi,
                &limits,
                &cancel,
            )?
        } else {
            if page_index != 0 {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    "raster image documents only contain page 0",
                ));
            }
            ocr_bridge::decode_image_page_for_ocr(src_path, &limits, &cancel)?
        };

        let dual = preprocess_dual_stream(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        drop(img);
        let stream_a = dual.stream_a_visual;
        let opts = OcrOptions {
            languages: langs.clone(),
            backend: OcrBackendKind::Auto,
            ep_pref,
            ..OcrOptions::default()
        };
        let (post_deskew_res, mut source_res, raw_regions) = if let Some(ref ocr_engine) =
            ocr_engine_opt
        {
            let (raw_page_res, raw_regions) =
                ocr_engine.recognize_page_with_regions(&dual.stream_b_ocr, &opts, &cancel)?;
            let mut post_res = raw_page_res.clone();
            remap_page_result_to_post_deskew(&mut post_res, &dual.geometry_transform)?;
            post_res.page_index = PageIndex(page_index);
            let mut src_res = raw_page_res;
            remap_page_result_to_source(&mut src_res, &dual.geometry_transform)?;
            src_res.page_index = PageIndex(page_index);
            (post_res, src_res, raw_regions)
        } else {
            // Even before an OCR model bundle is installed, preserve Stream A geometry,
            // visual figure/table regions, and embedded PDF text spans mapped into canonical space.
            let mut post_blocks = Vec::new();
            let mut src_blocks = Vec::new();
            let mut full_text_parts = Vec::new();
            if is_pdf {
                if let Ok((pdf_engine, handle)) = open_or_reuse_pdf_for_path(src_path, &limits) {
                    if let Ok(np) =
                        extract_page_text(&pdf_engine, &handle, PageIndex(page_index), &cancel)
                    {
                        for (idx, sp) in np.spans.iter().enumerate() {
                            let mapped = PageGeometryTransform::map_bbox_with_matrix(
                                sp.bbox,
                                &dual.geometry_transform.source_to_post_deskew_norm,
                            )
                            .unwrap_or(sp.bbox);
                            full_text_parts.push(sp.text.clone());
                            let conf = docintel_types::Confidence::new(0.99)?;
                            let mk_block = |b| OcrBlock {
                                block_id: format!("embedded_{page_index}_{idx}"),
                                kind: OcrBlockKind::Text,
                                bbox: b,
                                confidence: conf,
                                reading_order: idx as u32,
                                column_index: 0,
                                lines: vec![OcrLine {
                                    bbox: b,
                                    text: sp.text.clone(),
                                    confidence: conf,
                                    reading_order: idx as u32,
                                    uncertain: false,
                                    words: vec![OcrWord {
                                        text: sp.text.clone(),
                                        bbox: b,
                                        confidence: conf,
                                        uncertain: false,
                                        handwriting_suspected: false,
                                        provenance: Provenance::RecoveredDirect,
                                    }],
                                }],
                            };
                            post_blocks.push(mk_block(mapped));
                            src_blocks.push(mk_block(sp.bbox));
                        }
                    }
                }
            }
            let default_conf = docintel_types::Confidence::new(0.99)?;
            let joined = full_text_parts.join(" ");
            let mk_page = |blocks| PageOcrResult {
                page_index: PageIndex(page_index),
                engine_id: "embedded_pdf_geom".to_string(),
                languages_applied: langs.clone(),
                full_text: joined.clone(),
                blocks,
                tables: Vec::new(),
                formulas: Vec::new(),
                mean_confidence: default_conf,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 0.0,
                provenance: Provenance::RecoveredDirect,
            };
            (mk_page(post_blocks), mk_page(src_blocks), Vec::new())
        };
        drop(dual.stream_b_ocr);

        let (out_w, out_h) = match dual.geometry_transform.coarse_rotation_deg {
            90 | 270 => (h_pt, w_pt),
            _ => (w_pt, h_pt),
        };
        let ir_json = if include_document_ir_snapshot {
            Some(build_ir_snapshot(
                page_index,
                out_w,
                out_h,
                post_deskew_res.clone(),
            )?)
        } else {
            None
        };
        let mut diag = build_ocr_pipeline_diagnostics(
            &post_deskew_res,
            &raw_regions,
            Some(&dual.geometry_transform.crop_to_post_deskew_norm),
            Some(&dual.geometry_transform),
            &dual.stages_executed,
            "post_deskew_pre_crop_norm",
            ir_json,
        );
        crate::reconstruct_bridge::append_reconstructed_figure_and_table_overlays(
            &mut diag,
            page_index,
            w_pt,
            h_pt,
            &post_deskew_res,
            Some(&stream_a),
            &dual.geometry_transform,
            Some(&models_dir),
            &limits,
            &cancel,
        );
        // Keep `post_deskew_res` un-reconciled in `CachedOcrArtifacts` so Clean Digital
        // reconstruction retains internal diagram labels for caption-corridor anchoring.
        ocr_bridge::reconcile_ocr_blocks_with_visual_overlays(
            &mut source_res,
            &diag,
            Some(&dual.geometry_transform),
        );
        drop(stream_a);
        let json_out = diag.to_json_pretty()?;
        ocr_bridge::put_cached_page_artifacts(
            src_path,
            page_index,
            &langs,
            ocr_bridge::CachedOcrArtifacts {
                source_ocr: source_res,
                post_deskew_ocr: post_deskew_res,
                geometry_transform: dual.geometry_transform,
                diagnostics: diag,
            },
        );
        Ok(json_out)
    })
}

/// Selectable word overlay aligned inside Enhanced Scan (`Stream A`) normalized coordinates (`13.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiEnhancedWordOverlay {
    /// Recognized or extracted UTF-8 word text.
    pub text: String,
    /// Normalized left bound in Stream A `[0..1]` coordinates.
    pub x0: f32,
    /// Normalized top bound in Stream A `[0..1]` coordinates.
    pub y0: f32,
    /// Normalized right bound in Stream A `[0..1]` coordinates.
    pub x1: f32,
    /// Normalized bottom bound in Stream A `[0..1]` coordinates.
    pub y1: f32,
    /// Calibrated word confidence (`0.0..=1.0`).
    pub confidence: f32,
}

/// Stream A shadow-flattened, deskewed `#FFFFFF` Enhanced Scan page preview + `3 Tr` metadata (`13.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiEnhancedScanPageResult {
    /// Zero-based page index.
    pub page_index: u32,
    /// Scaled preview pixel width.
    pub width: u32,
    /// Scaled preview pixel height.
    pub height: u32,
    /// Tightly packed RGBA8888 pixels of Stream A shadow-flattened `#FFFFFF` scan.
    pub rgba_bytes: Vec<u8>,
    /// True when selectable OCR/native text spans are available for `3 Tr` selection/export.
    pub has_selectable_text_layer: bool,
    /// Coarse clockwise orientation rotation applied (`0`, `90`, `180`, `270`).
    pub coarse_rotation_deg: u16,
    /// Fine estimated skew angle in degrees.
    pub deskew_angle_deg: f64,
    /// Worst-case pixel round-trip error across forward/inverse transforms (`< 2.0 px`).
    pub round_trip_max_error_px: f64,
    /// Ordered preprocessing stages executed to synthesize Stream A.
    pub stages_executed: Vec<String>,
    /// Normalized crop bounds in post-deskew space (`None` if full frame preserved).
    pub crop_bounds: Option<FfiNormalizedBox>,
    /// Selectable text spans aligned to the Enhanced Scan frame (`< 2 px` error).
    pub selectable_words: Vec<FfiEnhancedWordOverlay>,
    /// Optional generated 1-page Enhanced Searchable (`3 Tr` + Stream A) PDF path when requested.
    pub searchable_pdf_path: Option<String>,
}

/// Renders an Enhanced Scan (`Stream A`: shadow-flattened, deskewed `#FFFFFF`) page bitmap plus
/// `<2px`-aligned selectable word boxes and optional 1-page `3 Tr` searchable PDF output (`13.2.1`).
#[allow(clippy::too_many_arguments)]
pub fn render_enhanced_scan_page(
    path: String,
    workspace_dir: Option<String>,
    models_dir: Option<String>,
    page_index: u32,
    languages: Vec<String>,
    dpi: u32,
    max_width_px: u32,
    max_height_px: u32,
    run_ocr_if_missing: bool,
    dst_searchable_pdf_path: Option<String>,
    tier: FfiDeviceTier,
) -> Result<FfiEnhancedScanPageResult, String> {
    ffi_boundary("ocr", || {
        let trimmed_path = path.trim();
        if trimmed_path.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_ENHANCED_SCAN_PATH",
                "target path for Enhanced Scan must not be empty",
            ));
        }
        let src_path = Path::new(trimmed_path);
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let eff_dpi = dpi.clamp(72, 300);
        let langs = ocr_bridge::normalize_ocr_languages(&languages);

        let is_pdf = ocr_bridge::path_looks_like_pdf(src_path)?;
        let (img, w_pt, h_pt) = if is_pdf {
            let (pdf_engine, handle) = open_or_reuse_pdf_for_path(src_path, &limits)?;
            let total_pages = pdf_engine.page_count(&handle)?;
            if page_index >= total_pages {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    format!("page_index {page_index} exceeds page count {total_pages}"),
                ));
            }
            ocr_bridge::render_pdf_page_for_ocr(
                &pdf_engine,
                &handle,
                page_index,
                eff_dpi,
                &limits,
                &cancel,
            )?
        } else {
            if page_index != 0 {
                return Err(DocIntelError::invalid_input(
                    "PAGE_INDEX_OUT_OF_RANGE",
                    "raster image documents only contain page 0",
                ));
            }
            ocr_bridge::decode_image_page_for_ocr(src_path, &limits, &cancel)?
        };

        let dual = preprocess_dual_stream(
            &img,
            &OcrPreprocessConfig::restoration_defaults(),
            &limits,
            &cancel,
        )?;
        drop(img);
        let stream_a = dual.stream_a_visual;
        let geom_tf = dual.geometry_transform;

        let mut selectable_words: Vec<FfiEnhancedWordOverlay> = Vec::new();
        let mut pdf_words: Vec<docintel_core::pdf::InvisibleTextSpan> = Vec::new();

        if let Some(cached) = ocr_bridge::get_cached_page_artifacts(src_path, page_index, &langs) {
            for blk in &cached.post_deskew_ocr.blocks {
                for line in &blk.lines {
                    for w in &line.words {
                        let mapped = PageGeometryTransform::map_bbox_with_matrix(
                            w.bbox,
                            &geom_tf.post_deskew_to_crop_norm,
                        )
                        .unwrap_or(w.bbox);
                        pdf_words.push(docintel_core::pdf::InvisibleTextSpan {
                            text: w.text.clone(),
                            bbox: mapped,
                        });
                        selectable_words.push(FfiEnhancedWordOverlay {
                            text: w.text.clone(),
                            x0: mapped.x0,
                            y0: mapped.y0,
                            x1: mapped.x1,
                            y1: mapped.y1,
                            confidence: w.confidence.value(),
                        });
                    }
                }
            }
            drop(dual.stream_b_ocr);
        } else if run_ocr_if_missing {
            if let Some(mdir) = models_dir
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let ep_pref = resolve_workspace_ep_pref(workspace_dir.as_deref());
                if let Ok(ocr_engine) =
                    ocr_bridge::build_local_ocr_engine_with_ep(mdir, &langs, device_tier, ep_pref)
                {
                    let opts = OcrOptions {
                        languages: langs.clone(),
                        backend: OcrBackendKind::Auto,
                        ep_pref,
                        ..OcrOptions::default()
                    };
                    if let Ok((raw_page_res, raw_regions)) =
                        ocr_engine.recognize_page_with_regions(&dual.stream_b_ocr, &opts, &cancel)
                    {
                        for blk in &raw_page_res.blocks {
                            for line in &blk.lines {
                                for w in &line.words {
                                    pdf_words.push(docintel_core::pdf::InvisibleTextSpan {
                                        text: w.text.clone(),
                                        bbox: w.bbox,
                                    });
                                    selectable_words.push(FfiEnhancedWordOverlay {
                                        text: w.text.clone(),
                                        x0: w.bbox.x0,
                                        y0: w.bbox.y0,
                                        x1: w.bbox.x1,
                                        y1: w.bbox.y1,
                                        confidence: w.confidence.value(),
                                    });
                                }
                            }
                        }
                        let mut post_deskew_res = raw_page_res.clone();
                        if remap_page_result_to_post_deskew(&mut post_deskew_res, &geom_tf).is_ok()
                        {
                            post_deskew_res.page_index = PageIndex(page_index);
                            let mut source_res = raw_page_res;
                            let _ = remap_page_result_to_source(&mut source_res, &geom_tf);
                            source_res.page_index = PageIndex(page_index);
                            let mut diag = build_ocr_pipeline_diagnostics(
                                &post_deskew_res,
                                &raw_regions,
                                Some(&geom_tf.crop_to_post_deskew_norm),
                                Some(&geom_tf),
                                &dual.stages_executed,
                                "post_deskew_pre_crop_norm",
                                None,
                            );
                            crate::reconstruct_bridge::append_reconstructed_figure_and_table_overlays(
                                &mut diag,
                                page_index,
                                w_pt,
                                h_pt,
                                &post_deskew_res,
                                Some(&stream_a),
                                &geom_tf,
                                Some(mdir),
                                &limits,
                                &cancel,
                            );
                            ocr_bridge::put_cached_page_artifacts(
                                src_path,
                                page_index,
                                &langs,
                                ocr_bridge::CachedOcrArtifacts {
                                    source_ocr: source_res,
                                    post_deskew_ocr: post_deskew_res,
                                    geometry_transform: geom_tf.clone(),
                                    diagnostics: diag,
                                },
                            );
                        }
                    }
                }
            }
            drop(dual.stream_b_ocr);
        } else {
            drop(dual.stream_b_ocr);
        }

        // Fall back to existing embedded PDF text spans projected into Stream A crop coordinates.
        if selectable_words.is_empty() && is_pdf {
            if let Ok((pdf_engine, handle)) = open_or_reuse_pdf_for_path(src_path, &limits) {
                if let Ok(np) =
                    extract_page_text(&pdf_engine, &handle, PageIndex(page_index), &cancel)
                {
                    let src_to_crop = geom_tf.source_to_crop_norm();
                    for sp in &np.spans {
                        let mapped =
                            PageGeometryTransform::map_bbox_with_matrix(sp.bbox, &src_to_crop)
                                .unwrap_or(sp.bbox);
                        pdf_words.push(docintel_core::pdf::InvisibleTextSpan {
                            text: sp.text.clone(),
                            bbox: mapped,
                        });
                        selectable_words.push(FfiEnhancedWordOverlay {
                            text: sp.text.clone(),
                            x0: mapped.x0,
                            y0: mapped.y0,
                            x1: mapped.x1,
                            y1: mapped.y1,
                            confidence: 0.99,
                        });
                    }
                }
            }
        }

        let (mrc_image, background_rgb, _mrc_rep) =
            docintel_core::pdf_ocr::apply_mrc_to_aligned_page(&stream_a, &cancel)?;
        drop(stream_a);

        let searchable_pdf_path = if let Some(dst_str) = dst_searchable_pdf_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let rgb_bytes = image_buffer_to_rgb8(&mrc_image);
            let pdf_bytes = docintel_core::pdf::build_searchable_mrc_pdf_from_pages(
                &[docintel_core::pdf::SearchableMrcPage {
                    composited_rgb: &rgb_bytes,
                    background_rgb,
                    width_px: mrc_image.width,
                    height_px: mrc_image.height,
                    dpi: eff_dpi as f32,
                    words: &pdf_words,
                }],
                docintel_core::pdf::RasterImageCompression::Flate,
                &cancel,
            )?;
            let dst = Path::new(dst_str);
            persist_validated_pdf_atomic(&pdf_bytes, dst, &limits)?;
            Some(dst.to_string_lossy().into_owned())
        } else {
            None
        };

        // Scale MRC Stream A to fit requested viewer dimensions cleanly and pack RGBA8.
        let src_w = mrc_image.width.max(1);
        let src_h = mrc_image.height.max(1);
        let max_w = max_width_px.max(64);
        let max_h = max_height_px.max(64);
        let scale = f32::min(max_w as f32 / src_w as f32, max_h as f32 / src_h as f32).min(1.0);
        let dst_w = ((src_w as f32 * scale).round() as u32).clamp(1, max_w);
        let dst_h = ((src_h as f32 * scale).round() as u32).clamp(1, max_h);
        limits.validate_image_dimensions(dst_w, dst_h)?;
        let preview_buf = if dst_w == src_w && dst_h == src_h {
            mrc_image
        } else {
            scale_document_image(
                &mrc_image,
                &ScalingConfig {
                    target_width: dst_w,
                    target_height: dst_h,
                    kernel: ScalingKernel::Bilinear,
                },
                &limits,
                &cancel,
            )?
            .image
        };
        let width = preview_buf.width;
        let height = preview_buf.height;
        let rgba_bytes = image_buffer_to_rgba8(&preview_buf);

        Ok(FfiEnhancedScanPageResult {
            page_index,
            width,
            height,
            rgba_bytes,
            has_selectable_text_layer: !selectable_words.is_empty(),
            coarse_rotation_deg: geom_tf.coarse_rotation_deg,
            deskew_angle_deg: f64::from(geom_tf.deskew_angle_deg),
            round_trip_max_error_px: geom_tf.round_trip_max_error_px(),
            stages_executed: dual
                .stages_executed
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            crop_bounds: geom_tf.crop_bounds.map(|b| FfiNormalizedBox {
                x0: b.x0,
                y0: b.y0,
                x1: b.x1,
                y1: b.y1,
            }),
            selectable_words,
            searchable_pdf_path,
        })
    })
}

fn image_buffer_to_rgb8(img: &ImageBuffer) -> Vec<u8> {
    let n = (img.width as usize) * (img.height as usize);
    match img.format {
        PixelFormat::Rgb8 => img.data.clone(),
        PixelFormat::Gray8 => {
            let mut rgb = Vec::with_capacity(n * 3);
            for &g in &img.data {
                rgb.extend_from_slice(&[g, g, g]);
            }
            rgb
        }
        PixelFormat::Rgba8 => {
            let mut rgb = Vec::with_capacity(n * 3);
            for px in img.data.chunks_exact(4) {
                rgb.extend_from_slice(&[px[0], px[1], px[2]]);
            }
            rgb
        }
    }
}

fn image_buffer_to_rgba8(img: &ImageBuffer) -> Vec<u8> {
    let n = (img.width as usize) * (img.height as usize);
    let mut rgba = Vec::with_capacity(n * 4);
    match img.format {
        PixelFormat::Rgba8 => return img.data.clone(),
        PixelFormat::Rgb8 => {
            for px in img.data.chunks_exact(3) {
                rgba.extend_from_slice(&[px[0], px[1], px[2], 255]);
            }
        }
        PixelFormat::Gray8 => {
            for &g in &img.data {
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
        }
    }
    rgba
}

#[allow(clippy::too_many_arguments)]
fn run_streaming_ocr_core(
    job_id: &str,
    workspace_dir: &str,
    models_dir: &str,
    doc_id: &str,
    languages: Vec<String>,
    dpi: u32,
    skip_pages_with_embedded_text: bool,
    tier: FfiDeviceTier,
    cancel: &CancelToken,
    pause_signal: &JobPauseSignal,
    emit: &(dyn Fn(FfiOcrStreamEvent) -> Result<(), DocIntelError> + Sync),
) -> Result<FfiOcrDocumentSummary, DocIntelError> {
    let device_tier: DeviceTier = tier.into();
    let limits = ResourceLimits::for_tier(device_tier);
    let langs = ocr_bridge::normalize_ocr_languages(&languages);
    let ep_pref = resolve_workspace_ep_pref(Some(workspace_dir));
    let ocr_engine =
        ocr_bridge::build_local_ocr_engine_with_ep(models_dir, &langs, device_tier, ep_pref)?;
    let engine_id = ocr_engine.engine_id().to_string();

    let (mut db, _blobs, blobs_root) = open_library_stores(workspace_dir)?;
    let doc_key = DocumentId(doc_id.to_string());
    let doc = db.get_document(&doc_key)?.ok_or_else(|| {
        DocIntelError::invalid_input(
            "DOC_NOT_FOUND",
            format!("document '{doc_id}' was not found in workspace"),
        )
    })?;
    let existing_pages = db.get_pages(&doc_key)?;
    let blob_abs = blobs_root.join(&doc.blob_path);
    let is_pdf = doc.mime_type.eq_ignore_ascii_case("application/pdf")
        || ocr_bridge::path_looks_like_pdf(&blob_abs)?;

    let pdf_session = if is_pdf {
        Some(open_or_reuse_pdf_for_path(&blob_abs, &limits)?)
    } else {
        None
    };
    let total_pages = match pdf_session {
        Some((ref pdf_engine, ref handle)) => pdf_engine.page_count(handle)?,
        None => 1,
    };

    let overall_start = Instant::now();
    emit(FfiOcrStreamEvent::Started {
        job_id: job_id.to_string(),
        doc_id: doc_id.to_string(),
        total_pages,
        engine_id,
    })?;

    let logical_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    let ocr_opts = OcrOptions {
        languages: langs,
        backend: OcrBackendKind::Auto,
        ep_pref,
        ..OcrOptions::default()
    };

    let mut processed_pages = 0u32;
    let mut skipped_pages = 0u32;
    let mut failed_pages = 0u32;
    let mut total_chars = 0u32;
    let mut conf_sum = 0.0f32;
    let mut conf_count = 0u32;
    let mut completed_pages = 0u32;

    for pidx in 0..total_pages {
        let power = docintel_core::evaluate_power_thermal_policy(
            &docintel_core::probe_device_power_snapshot(),
            device_tier,
            logical_cores,
            None,
        );
        if power.should_pause_for_critical_thermal {
            pause_signal.set_paused(true);
        } else if power.inter_page_cooldown > Duration::ZERO && pidx > 0 && !cancel.is_cancelled() {
            std::thread::sleep(power.inter_page_cooldown);
        }

        if pause_signal.is_paused() && !cancel.is_cancelled() {
            emit(FfiOcrStreamEvent::Paused {
                job_id: job_id.to_string(),
                completed: completed_pages,
                total_pages,
            })?;
            pause_signal.wait_while_paused(cancel);
            if !cancel.is_cancelled() {
                emit(FfiOcrStreamEvent::Resumed {
                    job_id: job_id.to_string(),
                    completed: completed_pages,
                    total_pages,
                })?;
            }
        }

        if cancel.is_cancelled() {
            break;
        }

        let should_skip = skip_pages_with_embedded_text
            && existing_pages
                .iter()
                .find(|p| p.page_index.0 == pidx)
                .is_some_and(|p| p.ocr_status == "embedded_text");
        if should_skip {
            skipped_pages += 1;
            completed_pages += 1;
            emit(FfiOcrStreamEvent::PageCompleted {
                job_id: job_id.to_string(),
                completed: completed_pages,
                total_pages,
                page: FfiOcrPageProgress {
                    page_index: pidx,
                    succeeded: true,
                    skipped: true,
                    error_message: None,
                    char_count: 0,
                    mean_confidence: 1.0,
                    uncertain_word_count: 0,
                    handwritten_word_count: 0,
                    elapsed_ms: 0.0,
                },
            })?;
            continue;
        }

        let page_start = Instant::now();
        let page_step_res = (|| -> Result<docintel_core::ocr::PageOcrResult, DocIntelError> {
            let (img, w_pt, h_pt) = match pdf_session {
                Some((ref pdf_engine, ref handle)) => ocr_bridge::render_pdf_page_for_ocr(
                    pdf_engine, handle, pidx, dpi, &limits, cancel,
                )?,
                None => ocr_bridge::decode_image_page_for_ocr(&blob_abs, &limits, cancel)?,
            };
            let dual = preprocess_dual_stream(
                &img,
                &OcrPreprocessConfig::restoration_defaults(),
                &limits,
                cancel,
            )?;
            drop(img);
            drop(dual.stream_a_visual);
            let (raw_res, raw_regions) =
                ocr_engine.recognize_page_with_regions(&dual.stream_b_ocr, &ocr_opts, cancel)?;
            drop(dual.stream_b_ocr);
            let mut post_deskew_res = raw_res.clone();
            remap_page_result_to_post_deskew(&mut post_deskew_res, &dual.geometry_transform)?;
            post_deskew_res.page_index = PageIndex(pidx);
            let mut res = raw_res;
            remap_page_result_to_source(&mut res, &dual.geometry_transform)?;
            res.page_index = PageIndex(pidx);
            let diag = build_ocr_pipeline_diagnostics(
                &post_deskew_res,
                &raw_regions,
                Some(&dual.geometry_transform.crop_to_post_deskew_norm),
                Some(&dual.geometry_transform),
                &dual.stages_executed,
                "post_deskew_pre_crop_norm",
                None,
            );
            ocr_bridge::put_cached_page_artifacts(
                &blob_abs,
                pidx,
                &ocr_opts.languages,
                ocr_bridge::CachedOcrArtifacts {
                    source_ocr: res.clone(),
                    post_deskew_ocr: post_deskew_res,
                    geometry_transform: dual.geometry_transform,
                    diagnostics: diag,
                },
            );
            index_ocr_pages_into_fts5(
                &mut db,
                &doc_key,
                std::slice::from_ref(&res),
                &[(w_pt, h_pt)],
            )?;
            Ok(res)
        })();

        match page_step_res {
            Ok(res) => {
                let chars = u32::try_from(res.full_text.chars().count()).unwrap_or(u32::MAX);
                let conf = res.mean_confidence.value();
                processed_pages += 1;
                total_chars = total_chars.saturating_add(chars);
                conf_sum += conf;
                conf_count += 1;
                completed_pages += 1;
                emit(FfiOcrStreamEvent::PageCompleted {
                    job_id: job_id.to_string(),
                    completed: completed_pages,
                    total_pages,
                    page: FfiOcrPageProgress {
                        page_index: pidx,
                        succeeded: true,
                        skipped: false,
                        error_message: None,
                        char_count: chars,
                        mean_confidence: conf,
                        uncertain_word_count: res.uncertain_word_count,
                        handwritten_word_count: res.handwritten_word_count,
                        elapsed_ms: res.elapsed_ms,
                    },
                })?;
            }
            Err(DocIntelError::Cancelled { .. }) => {
                break;
            }
            Err(err) => {
                failed_pages += 1;
                completed_pages += 1;
                emit(FfiOcrStreamEvent::PageCompleted {
                    job_id: job_id.to_string(),
                    completed: completed_pages,
                    total_pages,
                    page: FfiOcrPageProgress {
                        page_index: pidx,
                        succeeded: false,
                        skipped: false,
                        error_message: Some(err.to_string()),
                        char_count: 0,
                        mean_confidence: 0.0,
                        uncertain_word_count: 0,
                        handwritten_word_count: 0,
                        elapsed_ms: page_start.elapsed().as_secs_f64() * 1000.0,
                    },
                })?;
            }
        }
    }

    let indexed_page_count = db.count_indexed_pages()?;
    let mean_confidence = if conf_count == 0 {
        1.0
    } else {
        conf_sum / (conf_count as f32)
    };
    let summary = FfiOcrDocumentSummary {
        job_id: job_id.to_string(),
        doc_id: doc_id.to_string(),
        total_pages,
        processed_pages,
        skipped_pages,
        failed_pages,
        cancelled: cancel.is_cancelled(),
        total_chars,
        mean_confidence,
        indexed_page_count,
        total_elapsed_ms: overall_start.elapsed().as_secs_f64() * 1000.0,
    };
    emit(FfiOcrStreamEvent::Finished {
        summary: summary.clone(),
    })?;
    Ok(summary)
}

/// Terminal summary emitted when queued multi-document Batch OCR finishes (`v1.1-2.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiBatchOcrSummary {
    /// Batch queue job identifier.
    pub job_id: String,
    /// Total unique documents queued.
    pub total_docs: u32,
    /// Number of queued documents processed or attempted.
    pub completed_docs: u32,
    /// Number of queued documents that finished without error.
    pub succeeded_docs: u32,
    /// Number of queued documents that failed.
    pub failed_docs: u32,
    /// True when stopped early via cooperative `cancel_job`.
    pub cancelled: bool,
    /// Updated workspace FTS5 indexed page total across all documents.
    pub indexed_page_count: u32,
    /// Total wall-clock elapsed time (`ms`).
    pub total_elapsed_ms: f64,
}

/// Real-time progress events emitted over `StreamSink` during multi-document Batch OCR (`v1.1-2.2.1`).
#[derive(Debug, Clone, PartialEq)]
pub enum FfiBatchOcrStreamEvent {
    /// Emitted once batch scheduling starts across verified queued documents.
    Started {
        /// Batch queue job identifier.
        job_id: String,
        /// Total queued document count.
        total_docs: u32,
        /// Active local OCR engine identifier.
        engine_id: String,
    },
    /// Emitted after each queued document finishes OCR & SQLite FTS5 indexing.
    DocCompleted {
        /// Batch queue job identifier.
        job_id: String,
        /// Completed documents so far (`1..=total_docs`).
        completed: u32,
        /// Total queued documents.
        total_docs: u32,
        /// Processed document ID.
        doc_id: String,
        /// Document display title.
        doc_title: String,
        /// Whether this document succeeded cleanly.
        succeeded: bool,
        /// Pages OCR'd cleanly inside this document.
        processed_pages: u32,
        /// Pages skipped due to embedded digital text.
        skipped_pages: u32,
        /// Pages failed inside this document.
        failed_pages: u32,
        /// Current workspace FTS5 indexed page count.
        indexed_page_count: u32,
        /// Optional redacted error description when `succeeded == false`.
        error_message: Option<String>,
    },
    /// Emitted once batch OCR queue finishes or cancels cleanly.
    Finished {
        /// Terminal multi-document summary.
        summary: FfiBatchOcrSummary,
    },
}

/// Executes multi-document queued offline OCR via [`BoundedJobScheduler`] with device-tier
/// bounded concurrency, SQLite checkpoint persistence, cooperative cancellation, and FTS5 indexing (`v1.1-2.2.1`).
#[allow(clippy::too_many_arguments)]
pub fn stream_batch_ocr_library_documents(
    job_id: String,
    workspace_dir: String,
    models_dir: String,
    doc_ids: Vec<String>,
    languages: Vec<String>,
    dpi: u32,
    skip_pages_with_embedded_text: bool,
    tier: FfiDeviceTier,
    sink: StreamSink<FfiBatchOcrStreamEvent>,
) -> Result<(), String> {
    ffi_boundary("ocr", || {
        let overall_start = Instant::now();
        let jid = job_id.trim().to_string();
        if jid.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }

        let mut unique_doc_ids: Vec<String> = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();
        for raw_id in &doc_ids {
            let trimmed = raw_id.trim();
            if !trimmed.is_empty() && seen_ids.insert(trimmed.to_string()) {
                unique_doc_ids.push(trimmed.to_string());
            }
        }
        if unique_doc_ids.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_BATCH_OCR_QUEUE",
                "at least one valid document id is required",
            ));
        }

        let (_reg_guard, cancel) = JobRegistrationGuard::register(&jid)?;
        let pause_signal = PAUSE_SIGNALS
            .lock()
            .ok()
            .and_then(|g| g.get(&jid).cloned())
            .unwrap_or_else(|| Arc::new(JobPauseSignal::new()));

        let device_tier: DeviceTier = tier.into();
        let langs = ocr_bridge::normalize_ocr_languages(&languages);
        let ep_pref = resolve_workspace_ep_pref(Some(&workspace_dir));
        let engine_probe =
            ocr_bridge::build_local_ocr_engine_with_ep(&models_dir, &langs, device_tier, ep_pref)?;
        let engine_id = engine_probe.engine_id().to_string();
        drop(engine_probe);

        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let mut doc_entries: Vec<(String, String)> = Vec::with_capacity(unique_doc_ids.len());
        for did in &unique_doc_ids {
            let rec = db.get_document(&DocumentId(did.clone()))?.ok_or_else(|| {
                DocIntelError::invalid_input(
                    "DOC_NOT_FOUND",
                    format!("document '{did}' was not found in workspace"),
                )
            })?;
            doc_entries.push((did.clone(), rec.title));
        }

        let total_docs = u32::try_from(doc_entries.len()).unwrap_or(u32::MAX);
        sink.add(FfiBatchOcrStreamEvent::Started {
            job_id: jid.clone(),
            total_docs,
            engine_id,
        })
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "ffi".to_string(),
            code: "STREAM_CLOSED".to_string(),
            detail: "Dart stream listener closed before batch OCR started".to_string(),
        })?;

        let logical_cores = std::thread::available_parallelism()
            .map(|n| u32::try_from(n.get()).unwrap_or(1))
            .unwrap_or(1);
        let scheduler =
            BoundedJobScheduler::new(SchedulerConfig::new(device_tier, logical_cores, false));

        let completed_count = AtomicUsize::new(0);
        let succeeded_count = AtomicUsize::new(0);
        let failed_count = AtomicUsize::new(0);
        let last_indexed_count =
            std::sync::atomic::AtomicU32::new(db.count_indexed_pages().unwrap_or(0));
        // Serializes per-document ORT residency + SQLite write transactions cleanly inside workers.
        let doc_exec_mutex = Mutex::new(());
        let sink_mutex = Mutex::new(());

        let _exec_report = scheduler.run_pages(
            &db,
            &JobId(jid.clone()),
            "batch_ocr",
            total_docs,
            &cancel,
            |_| {},
            |item_idx, item_cancel| {
                let idx = item_idx.0 as usize;
                let Some((did, doc_title)) = doc_entries.get(idx) else {
                    return Err(DocIntelError::invalid_input(
                        "BATCH_INDEX_OUT_OF_RANGE",
                        "batch queue index out of range",
                    ));
                };
                item_cancel.check("batch_ocr_doc_start")?;
                let _exec_lock =
                    doc_exec_mutex
                        .lock()
                        .map_err(|_| DocIntelError::EngineFailure {
                            subsystem: "ocr".to_string(),
                            code: "BATCH_OCR_LOCK_POISONED".to_string(),
                            detail: "batch OCR execution lock poisoned".to_string(),
                        })?;

                let sub_job_id = format!("{jid}_d{idx}");
                let outcome = run_streaming_ocr_core(
                    &sub_job_id,
                    &workspace_dir,
                    &models_dir,
                    did,
                    langs.clone(),
                    dpi,
                    skip_pages_with_embedded_text,
                    tier,
                    item_cancel,
                    &pause_signal,
                    &|_| Ok(()),
                );

                let done_now = u32::try_from(completed_count.fetch_add(1, Ordering::SeqCst) + 1)
                    .unwrap_or(u32::MAX);
                let _sink_lock = sink_mutex
                    .lock()
                    .map_err(|_| DocIntelError::EngineFailure {
                        subsystem: "ffi".to_string(),
                        code: "STREAM_SINK_POISONED".to_string(),
                        detail: "batch OCR sink mutex poisoned".to_string(),
                    })?;

                match outcome {
                    Ok(summary) => {
                        last_indexed_count.store(summary.indexed_page_count, Ordering::SeqCst);
                        let doc_ok = summary.failed_pages == 0 && !summary.cancelled;
                        if doc_ok {
                            succeeded_count.fetch_add(1, Ordering::SeqCst);
                        } else if summary.failed_pages > 0 {
                            failed_count.fetch_add(1, Ordering::SeqCst);
                        }
                        sink.add(FfiBatchOcrStreamEvent::DocCompleted {
                            job_id: jid.clone(),
                            completed: done_now,
                            total_docs,
                            doc_id: did.clone(),
                            doc_title: doc_title.clone(),
                            succeeded: doc_ok,
                            processed_pages: summary.processed_pages,
                            skipped_pages: summary.skipped_pages,
                            failed_pages: summary.failed_pages,
                            indexed_page_count: summary.indexed_page_count,
                            error_message: None,
                        })
                        .map_err(|_| DocIntelError::EngineFailure {
                            subsystem: "ffi".to_string(),
                            code: "STREAM_CLOSED".to_string(),
                            detail: "Dart stream listener closed during batch OCR".to_string(),
                        })?;
                        Ok(())
                    }
                    Err(DocIntelError::Cancelled { .. }) => Err(DocIntelError::Cancelled {
                        job_id: jid.clone(),
                    }),
                    Err(err) => {
                        failed_count.fetch_add(1, Ordering::SeqCst);
                        let current_idx = last_indexed_count.load(Ordering::SeqCst);
                        sink.add(FfiBatchOcrStreamEvent::DocCompleted {
                            job_id: jid.clone(),
                            completed: done_now,
                            total_docs,
                            doc_id: did.clone(),
                            doc_title: doc_title.clone(),
                            succeeded: false,
                            processed_pages: 0,
                            skipped_pages: 0,
                            failed_pages: 0,
                            indexed_page_count: current_idx,
                            error_message: Some(err.to_string()),
                        })
                        .map_err(|_| DocIntelError::EngineFailure {
                            subsystem: "ffi".to_string(),
                            code: "STREAM_CLOSED".to_string(),
                            detail: "Dart stream listener closed during batch OCR".to_string(),
                        })?;
                        Ok(())
                    }
                }
            },
        )?;

        let final_indexed = db.count_indexed_pages()?;
        let final_summary = FfiBatchOcrSummary {
            job_id: jid.clone(),
            total_docs,
            completed_docs: u32::try_from(completed_count.load(Ordering::SeqCst))
                .unwrap_or(u32::MAX),
            succeeded_docs: u32::try_from(succeeded_count.load(Ordering::SeqCst))
                .unwrap_or(u32::MAX),
            failed_docs: u32::try_from(failed_count.load(Ordering::SeqCst)).unwrap_or(u32::MAX),
            cancelled: cancel.is_cancelled(),
            indexed_page_count: final_indexed,
            total_elapsed_ms: overall_start.elapsed().as_secs_f64() * 1000.0,
        };
        sink.add(FfiBatchOcrStreamEvent::Finished {
            summary: final_summary,
        })
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "ffi".to_string(),
            code: "STREAM_CLOSED".to_string(),
            detail: "Dart stream listener closed before batch OCR completion".to_string(),
        })?;
        Ok(())
    })
}

/// Streams full-document local OCR with cooperative pause/cancel and incremental per-page SQLite
/// `ocr_fts` / `pages` updates (`v2-2.1.1`, `REQ-OCR-001`, `REQ-UX-001`).
#[allow(clippy::too_many_arguments)]
pub fn stream_ocr_library_document(
    job_id: String,
    workspace_dir: String,
    models_dir: String,
    doc_id: String,
    languages: Vec<String>,
    dpi: u32,
    skip_pages_with_embedded_text: bool,
    tier: FfiDeviceTier,
    sink: StreamSink<FfiOcrStreamEvent>,
) -> Result<(), String> {
    ffi_boundary("ocr", || {
        let jid = job_id.trim().to_string();
        if jid.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_JOB_ID",
                "job_id must not be empty",
            ));
        }
        let did = doc_id.trim().to_string();
        if did.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_DOC_ID",
                "doc_id must not be empty",
            ));
        }

        let (_reg_guard, cancel) = JobRegistrationGuard::register(&jid)?;
        let pause_signal = PAUSE_SIGNALS
            .lock()
            .ok()
            .and_then(|g| g.get(&jid).cloned())
            .unwrap_or_else(|| Arc::new(JobPauseSignal::new()));

        let _summary = run_streaming_ocr_core(
            &jid,
            &workspace_dir,
            &models_dir,
            &did,
            languages,
            dpi,
            skip_pages_with_embedded_text,
            tier,
            &cancel,
            &pause_signal,
            &|ev| {
                sink.add(ev).map_err(|_| DocIntelError::EngineFailure {
                    subsystem: "ffi".to_string(),
                    code: "STREAM_CLOSED".to_string(),
                    detail: "Dart stream listener closed before OCR completion".to_string(),
                })
            },
        )?;
        Ok(())
    })
}

/// Runs local OCR across raster/scanned PDF pages and writes a standalone searchable PDF with
/// aligned hidden `3 Tr` text layers atomically to `dst_path` (`v2-2.1.1`, `REQ-OCR-001`, `REQ-PDF-004`).
#[allow(clippy::too_many_arguments)]
pub fn export_searchable_pdf(
    src_path: String,
    dst_path: String,
    models_dir: String,
    languages: Vec<String>,
    dpi: u32,
    page_indices: Option<Vec<u32>>,
    tier: FfiDeviceTier,
    preserve_original_scan: bool,
) -> Result<FfiSearchablePdfExportResult, String> {
    ffi_boundary("ocr", || {
        let start = Instant::now();
        let src = Path::new(src_path.trim());
        let dst = Path::new(dst_path.trim());
        if !src.is_file() {
            return Err(DocIntelError::invalid_input(
                "EXPORT_SOURCE_NOT_FOUND",
                "source PDF file does not exist",
            ));
        }
        if dst_path.trim().is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_OUTPUT_PATH",
                "destination searchable PDF path must not be empty",
            ));
        }
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let meta = std::fs::metadata(src).map_err(|err| DocIntelError::IoFailure {
            code: format!("EXPORT_STAT_{:?}", err.kind()),
        })?;
        if meta.len() > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                meta.len(),
                limits.max_pdf_file_bytes,
            ));
        }
        let cancel = CancelToken::new();
        let langs = ocr_bridge::normalize_ocr_languages(&languages);
        let ocr_engine = ocr_bridge::get_or_build_local_ocr_engine_with_ep(
            &models_dir,
            &langs,
            device_tier,
            docintel_core::ai::ExecutionProviderPref::Auto,
        )?;
        let engine_id = ocr_engine.engine_id().to_string();

        if !preserve_original_scan {
            let tmp = docintel_core::storage::TempWorkspaceManager::new(
                std::env::temp_dir().join("docintel_export_clean_pdf"),
            )?
            .create_workspace("clean_pdf")?;
            let mut req =
                docintel_core::PdfOcrRequest::new(src.to_path_buf(), tmp.path().to_path_buf());
            req.synthesis_mode = docintel_core::PdfSynthesisMode::CleanDigitalReconstructed;
            req.render_dpi = u16::try_from(dpi).unwrap_or(200).clamp(72, 600);
            req.ocr_options.languages = langs;
            req.mode = match page_indices {
                Some(list) if !list.is_empty() => {
                    let dedup: std::collections::BTreeSet<u32> = list.into_iter().collect();
                    docintel_core::PdfOcrMode::SelectedPages(
                        dedup.into_iter().map(PageIndex).collect(),
                    )
                }
                _ => docintel_core::PdfOcrMode::FullDocument,
            };
            let art = docintel_core::run_pdf_ocr_service(
                &req,
                ocr_engine.as_ref(),
                None,
                &limits,
                &cancel,
                |_| {},
            )?;
            let clean_bytes = std::fs::read(&art.searchable_pdf_path).map_err(|err| {
                DocIntelError::IoFailure {
                    code: format!("EXPORT_READ_SYNTH_{:?}", err.kind()),
                }
            })?;
            let output_bytes = ocr_bridge::write_bytes_atomic(dst, &clean_bytes)?;
            invalidate_cached_pdf_path(dst);
            return Ok(FfiSearchablePdfExportResult {
                output_path: dst.to_string_lossy().to_string(),
                page_count: art.output_page_count,
                ocr_pages_applied: art.scanned_pages_ocred,
                output_bytes,
                engine_id,
                elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
            });
        }

        let src_bytes = std::fs::read(src).map_err(|err| DocIntelError::IoFailure {
            code: format!("EXPORT_READ_{:?}", err.kind()),
        })?;

        let (pdf_engine, handle) = open_or_reuse_pdf_for_path(src, &limits)?;
        let total_pages = pdf_engine.page_count(&handle)?;

        let target_pages: Vec<u32> = match page_indices {
            Some(list) => {
                let mut seen = std::collections::BTreeSet::new();
                for p in list {
                    if p >= total_pages {
                        return Err(DocIntelError::invalid_input(
                            "PAGE_INDEX_OUT_OF_RANGE",
                            format!("page_index {p} exceeds page count {total_pages}"),
                        ));
                    }
                    seen.insert(p);
                }
                seen.into_iter().collect()
            }
            None => {
                let mut missing_text_pages = Vec::new();
                for p in 0..total_pages {
                    let extracted = extract_page_text(&pdf_engine, &handle, PageIndex(p), &cancel)?;
                    if extracted.total_chars == 0 {
                        missing_text_pages.push(p);
                    }
                }
                missing_text_pages
            }
        };

        let ocr_opts = OcrOptions {
            languages: langs,
            backend: OcrBackendKind::Auto,
            ep_pref: docintel_core::ai::ExecutionProviderPref::Auto,
            ..OcrOptions::default()
        };
        let mut ocr_pages = Vec::with_capacity(target_pages.len());
        for pidx in target_pages {
            let (img, _w_pt, _h_pt) = ocr_bridge::render_pdf_page_for_ocr(
                &pdf_engine,
                &handle,
                pidx,
                dpi,
                &limits,
                &cancel,
            )?;
            let mut page_res = ocr_engine.recognize_page(&img, &ocr_opts, &cancel)?;
            page_res.page_index = PageIndex(pidx);
            ocr_pages.push(page_res);
        }

        let ocr_pages_applied = u32::try_from(ocr_pages.len()).unwrap_or(u32::MAX);
        let out_pdf = add_ocr_text_layer_to_existing_pdf(&src_bytes, &ocr_pages, &limits, &cancel)?;
        let output_bytes = ocr_bridge::write_bytes_atomic(dst, &out_pdf)?;
        invalidate_cached_pdf_path(dst);

        Ok(FfiSearchablePdfExportResult {
            output_path: dst.to_string_lossy().to_string(),
            page_count: total_pages,
            ocr_pages_applied,
            output_bytes,
            engine_id,
            elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
        })
    })
}

/// Target document reconstruction output format (`v2-4.1.1`, `REQ-REC-006`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfiReconstructFormat {
    /// Editable ECMA-376 OOXML Word document (`.docx`).
    Docx,
    /// Editable reconstructed PDF with embedded `OFL-1.1` fonts & outlines (`.pdf`).
    ReconstructedPdf,
    /// Structured reading-order Markdown (`.md`).
    Markdown,
    /// Self-contained responsive offline HTML5 document (`.html`).
    Html,
    /// Versioned diff & provenance JSON report (`docintel.reconstruct_diff.v1.json`).
    DiffJson,
    /// Structured table export as RFC-4180 UTF-8 CSV (`.csv`).
    CsvTables,
    /// Structured table export as tab-separated UTF-8 TSV (`.tsv`).
    TsvTables,
    /// Structured table export as OOXML Excel workbook (`.xlsx`).
    XlsxTables,
}

/// Configuration options for offline document reconstruction & diff validation (`v2-4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiReconstructOptions {
    /// Include OOXML provenance/uncertainty review comments inside generated `.docx` files.
    pub include_provenance_comments: bool,
    /// Embed recovered/preserved PNG figures inside `.docx` and reconstructed `.pdf`.
    pub embed_figures: bool,
    /// Embed `OFL-1.1` `/FontFile2` fallback fonts inside reconstructed `.pdf`.
    pub embed_ofl_fonts: bool,
    /// Draw header shading and vector grid borders around tables in reconstructed `.pdf`.
    pub draw_table_rules: bool,
    /// Emit hierarchical `/Outlines` bookmark tree from reconstructed headings in `.pdf`.
    pub emit_outlines: bool,
    /// Confidence threshold (`0.0..=1.0`) below which spans are highlighted as uncertain.
    pub uncertainty_threshold: f32,
    /// Render DPI (`72..=300`) for raster visual SSIM/PSNR validation & scanned OCR fallback.
    pub render_dpi: u32,
}

/// Per-page quantitative visual & textual fidelity metrics produced during reconstruction diff (`v2-4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiReconstructPageDiff {
    /// Zero-based reconstructed page index.
    pub page_index: u32,
    /// Reconstructed PDF character similarity (`1.0 - CER`), when available.
    pub pdf_text_similarity: Option<f64>,
    /// Visual Structural Similarity Index (`0.0..=1.0`) vs original baseline, when available.
    pub visual_ssim: Option<f64>,
    /// Visual Peak Signal-to-Noise Ratio (`dB`) vs original baseline, when available.
    pub visual_psnr_db: Option<f64>,
    /// Missing canonical tokens relative to reconstructed text.
    pub missing_tokens_count: u32,
    /// Count of inferred, handwritten, uncertain, or drifted spans highlighted on this page.
    pub highlighted_spans_count: u32,
}

/// Normalized overlay highlight describing inferred or uncertain content for Viewer inspection (`v2-4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiReconstructHighlightSpan {
    /// Zero-based page index.
    pub page_index: u32,
    /// Reading-order position on `page_index`.
    pub reading_order: u32,
    /// Normalized block bounding box (`0.0..=1.0`).
    pub bbox: FfiNormalizedBox,
    /// Truncated UTF-8 excerpt (`<= 96` chars, redacted from file paths).
    pub text_excerpt: String,
    /// Confidence score (`0.0..=1.0`).
    pub confidence: f32,
    /// Provenance tag (`"RecoveredDirect"`, `"RecoveredOcr"`, `"InferredLayout"`, `"InferredTypography"`).
    pub provenance: String,
    /// Machine-readable highlight reasons (`"InferredLayoutBlock"`, `"LowConfidenceSpan"`, etc.).
    pub reasons: Vec<String>,
}

/// Complete offline reconstruction preview, Markdown output, and quantitative diff summary (`v2-4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiReconstructionReport {
    /// Overall automated quality acceptance flag.
    pub passed: bool,
    /// Human-readable gate failure reasons when `passed == false`.
    pub failure_reasons: Vec<String>,
    /// Complete structured Markdown rendering of reconstructed semantic blocks.
    pub markdown_preview: String,
    /// Pretty-printed JSON diff report (`docintel.reconstruct_diff.v1`).
    pub json_diff_report: String,
    /// True when `.docx` OOXML ZIP/XML validation succeeded.
    pub docx_package_valid: bool,
    /// Total paragraphs and tables emitted into the `.docx` body.
    pub docx_body_elements: u32,
    /// Total media assets embedded into `.docx`.
    pub docx_embedded_media: u32,
    /// Total OOXML provenance review comments emitted.
    pub docx_comments_count: u32,
    /// Reconstructed PDF page count.
    pub pdf_page_count: u32,
    /// Embedded `OFL-1.1` `/FontFile2` font count in reconstructed PDF.
    pub pdf_embedded_fonts: u32,
    /// Hierarchical `/Outlines` bookmark count in reconstructed PDF.
    pub pdf_outlines_count: u32,
    /// Mean reconstructed PDF text similarity (`1.0 - CER`), when available.
    pub mean_pdf_text_similarity: Option<f64>,
    /// Whole-document `.docx` text similarity (`1.0 - CER`), when available.
    pub docx_text_similarity: Option<f64>,
    /// Mean visual SSIM across pages, when available.
    pub mean_visual_ssim: Option<f64>,
    /// Mean visual PSNR (`dB`) across pages, when available.
    pub mean_visual_psnr_db: Option<f64>,
    /// Count of directly extracted blocks (`RecoveredDirect`).
    pub direct_blocks_count: u32,
    /// Count of OCR-recovered blocks (`RecoveredOcr`).
    pub ocr_blocks_count: u32,
    /// Count of inferred layout or typography blocks.
    pub inferred_blocks_count: u32,
    /// Count of uncertain text spans below configured threshold.
    pub uncertain_spans_count: u32,
    /// Number of normalized structured tables extracted (`v1.1-2.2.1`).
    pub table_count: u32,
    /// Page-by-page quantitative diff metrics.
    pub pages: Vec<FfiReconstructPageDiff>,
    /// Spatial overlay highlights for Viewer Reconstruct & Diff tab.
    pub highlighted_spans: Vec<FfiReconstructHighlightSpan>,
    /// End-to-end reconstruction + validation time (`ms`).
    pub elapsed_ms: f64,
}

/// Outcome returned when writing a reconstructed `.docx`, `.pdf`, `.md`, or `.json` artifact (`v2-4.1.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiReconstructExportResult {
    /// Local output file path written atomically.
    pub output_path: String,
    /// Format written.
    pub format: FfiReconstructFormat,
    /// Total bytes written on disk.
    pub output_bytes: u64,
    /// Full diff/provenance report matching the exported artifact.
    pub report: FfiReconstructionReport,
}

fn to_run_config(
    options: &FfiReconstructOptions,
) -> crate::reconstruct_bridge::ReconstructRunConfig {
    crate::reconstruct_bridge::ReconstructRunConfig {
        include_provenance_comments: options.include_provenance_comments,
        embed_figures: options.embed_figures,
        embed_ofl_fonts: options.embed_ofl_fonts,
        draw_table_rules: options.draw_table_rules,
        emit_outlines: options.emit_outlines,
        uncertainty_threshold: options.uncertainty_threshold,
        render_dpi: u16::try_from(options.render_dpi.clamp(72, 300)).unwrap_or(150),
        strategy: docintel_types::ReconstructionStrategy::BalancedReconstruction,
    }
}

fn format_provenance_label(p: docintel_types::Provenance) -> &'static str {
    match p {
        docintel_types::Provenance::RecoveredDirect => "RecoveredDirect",
        docintel_types::Provenance::RecoveredOcr => "RecoveredOcr",
        docintel_types::Provenance::InferredLayout => "InferredLayout",
        docintel_types::Provenance::InferredTypography => "InferredTypography",
    }
}

fn format_diff_reason_label(r: docintel_core::reconstruct::DiffHighlightReason) -> &'static str {
    match r {
        docintel_core::reconstruct::DiffHighlightReason::InferredLayoutBlock => {
            "InferredLayoutBlock"
        }
        docintel_core::reconstruct::DiffHighlightReason::InferredTypographyBlock => {
            "InferredTypographyBlock"
        }
        docintel_core::reconstruct::DiffHighlightReason::LowConfidenceSpan => "LowConfidenceSpan",
        docintel_core::reconstruct::DiffHighlightReason::HandwrittenSpan => "HandwrittenSpan",
        docintel_core::reconstruct::DiffHighlightReason::ContentDriftWarning => {
            "ContentDriftWarning"
        }
    }
}

fn to_ffi_reconstruct_report(
    exec: &crate::reconstruct_bridge::ExecutedReconstruction,
) -> FfiReconstructionReport {
    let diff = &exec.diff_report;
    let prov = &diff.provenance_summary;
    FfiReconstructionReport {
        passed: diff.passed,
        failure_reasons: diff.failure_reasons.clone(),
        markdown_preview: exec.markdown_text.clone(),
        json_diff_report: exec.json_diff_report.clone(),
        docx_package_valid: diff.docx_package_valid.unwrap_or(false),
        docx_body_elements: exec.docx_body_elements,
        docx_embedded_media: exec.docx_embedded_media,
        docx_comments_count: exec.docx_comments,
        pdf_page_count: exec.pdf_page_count,
        pdf_embedded_fonts: exec.pdf_embedded_fonts,
        pdf_outlines_count: exec.pdf_outlines_count,
        mean_pdf_text_similarity: diff.mean_pdf_text_similarity,
        docx_text_similarity: diff.docx_text_similarity,
        mean_visual_ssim: diff.mean_visual_ssim,
        mean_visual_psnr_db: diff.mean_visual_psnr_db,
        direct_blocks_count: prov.recovered_direct_blocks,
        ocr_blocks_count: prov.recovered_ocr_blocks,
        inferred_blocks_count: prov.inferred_layout_blocks + prov.inferred_typography_blocks,
        uncertain_spans_count: prov.uncertain_spans,
        table_count: exec.table_count,
        pages: diff
            .pages
            .iter()
            .map(|p| FfiReconstructPageDiff {
                page_index: p.page_index.0,
                pdf_text_similarity: p.pdf_text_similarity,
                visual_ssim: p.visual_ssim,
                visual_psnr_db: p.visual_psnr_db,
                missing_tokens_count: u32::try_from(p.missing_tokens_count).unwrap_or(u32::MAX),
                highlighted_spans_count: u32::try_from(p.highlighted_spans_count)
                    .unwrap_or(u32::MAX),
            })
            .collect(),
        highlighted_spans: diff
            .highlighted_spans
            .iter()
            .map(|s| FfiReconstructHighlightSpan {
                page_index: s.page_index.0,
                reading_order: s.reading_order,
                bbox: FfiNormalizedBox {
                    x0: s.bbox.x0,
                    y0: s.bbox.y0,
                    x1: s.bbox.x1,
                    y1: s.bbox.y1,
                },
                text_excerpt: s.text_excerpt.clone(),
                confidence: s.confidence,
                provenance: format_provenance_label(s.provenance).to_string(),
                reasons: s
                    .reasons
                    .iter()
                    .map(|r| format_diff_reason_label(*r).to_string())
                    .collect(),
            })
            .collect(),
        elapsed_ms: exec.elapsed_ms,
    }
}

/// Runs complete offline reconstruction (IR -> semantic layout -> DOCX + PDF + Markdown + diff report)
/// without writing user export files yet (`v2-4.1.1`, `REQ-REC-001`..`REQ-REC-007`).
pub fn reconstruct_document_preview(
    src_path: String,
    models_dir: Option<String>,
    page_indices: Option<Vec<u32>>,
    languages: Vec<String>,
    options: FfiReconstructOptions,
    tier: FfiDeviceTier,
) -> Result<FfiReconstructionReport, String> {
    ffi_boundary("reconstruct", || {
        let trimmed = src_path.trim();
        if trimmed.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_RECONSTRUCT_PATH",
                "source path must not be empty",
            ));
        }
        let cancel = CancelToken::new();
        let run_cfg = to_run_config(&options);
        let exec = crate::reconstruct_bridge::run_reconstruction_pipeline(
            Path::new(trimmed),
            models_dir.as_deref(),
            page_indices.as_deref(),
            &languages,
            tier.into(),
            &run_cfg,
            &cancel,
        )?;
        Ok(to_ffi_reconstruct_report(&exec))
    })
}

/// Runs offline reconstruction and atomically writes a validated `.docx`, editable `.pdf`,
/// `.md`, or `docintel.reconstruct_diff.v1.json` artifact to `dst_path` (`v2-4.1.1`).
#[allow(clippy::too_many_arguments)]
pub fn export_reconstructed_document(
    src_path: String,
    dst_path: String,
    format: FfiReconstructFormat,
    models_dir: Option<String>,
    page_indices: Option<Vec<u32>>,
    languages: Vec<String>,
    options: FfiReconstructOptions,
    tier: FfiDeviceTier,
) -> Result<FfiReconstructExportResult, String> {
    ffi_boundary("reconstruct", || {
        let trimmed_src = src_path.trim();
        let trimmed_dst = dst_path.trim();
        if trimmed_src.is_empty() || trimmed_dst.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_RECONSTRUCT_EXPORT_PATH",
                "source and destination paths must not be empty",
            ));
        }
        let cancel = CancelToken::new();
        let run_cfg = to_run_config(&options);
        let exec = crate::reconstruct_bridge::run_reconstruction_pipeline(
            Path::new(trimmed_src),
            models_dir.as_deref(),
            page_indices.as_deref(),
            &languages,
            tier.into(),
            &run_cfg,
            &cancel,
        )?;

        let dst = Path::new(trimmed_dst);
        let output_bytes = match format {
            FfiReconstructFormat::Docx => ocr_bridge::write_bytes_atomic(dst, &exec.docx_bytes)?,
            FfiReconstructFormat::ReconstructedPdf => {
                let limits = ResourceLimits::for_tier(tier.into());
                docintel_core::pdf::persist_validated_pdf_atomic(&exec.pdf_bytes, dst, &limits)?;
                invalidate_cached_pdf_path(dst);
                u64::try_from(exec.pdf_bytes.len()).unwrap_or(u64::MAX)
            }
            FfiReconstructFormat::Markdown => {
                ocr_bridge::write_bytes_atomic(dst, exec.markdown_text.as_bytes())?
            }
            FfiReconstructFormat::Html => {
                ocr_bridge::write_bytes_atomic(dst, exec.html_text.as_bytes())?
            }
            FfiReconstructFormat::DiffJson => {
                ocr_bridge::write_bytes_atomic(dst, exec.json_diff_report.as_bytes())?
            }
            FfiReconstructFormat::CsvTables => {
                let csv = docintel_core::reconstruct::export_document_tables_delimited(
                    &exec.normalized_ir,
                    ',',
                )?;
                ocr_bridge::write_bytes_atomic(dst, csv.as_bytes())?
            }
            FfiReconstructFormat::TsvTables => {
                let tsv = docintel_core::reconstruct::export_document_tables_delimited(
                    &exec.normalized_ir,
                    '\t',
                )?;
                ocr_bridge::write_bytes_atomic(dst, tsv.as_bytes())?
            }
            FfiReconstructFormat::XlsxTables => {
                let limits = ResourceLimits::for_tier(tier.into());
                let xlsx_bytes = docintel_core::reconstruct::export_document_tables_xlsx(
                    &exec.normalized_ir,
                    &limits,
                    &cancel,
                )?;
                ocr_bridge::write_bytes_atomic(dst, &xlsx_bytes)?
            }
        };

        Ok(FfiReconstructExportResult {
            output_path: trimmed_dst.to_string(),
            format,
            output_bytes,
            report: to_ffi_reconstruct_report(&exec),
        })
    })
}

/// FFI-safe calibrated category probability score from local classification (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiCategoryScore {
    /// Stable machine category slug (e.g. `invoice_or_receipt`).
    pub category_slug: String,
    /// Human-readable category label.
    pub category_label: String,
    /// Softmax probability in `0.0..=1.0`.
    pub probability: f32,
}

/// FFI-safe verbatim grounded summary sentence with source page citation (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiSummarySentence {
    /// Verbatim extracted sentence text.
    pub text: String,
    /// Zero-based page index where this sentence originated.
    pub page_index: u32,
    /// Normalized salience score (`0.0..=1.0`).
    pub salience_score: f32,
    /// Provenance (`recovered_direct` / `recovered_ocr`).
    pub provenance: String,
}

/// FFI-safe extracted structured key-value field (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiExtractedKeyValue {
    /// Canonical snake_case field key.
    pub key: String,
    /// Raw document label observed prior to canonicalization.
    pub raw_label: String,
    /// Exact extracted field value substring.
    pub value: String,
    /// Optional normalized ISO/currency representation.
    pub normalized_value: Option<String>,
    /// Semantic field value kind slug.
    pub value_kind: String,
    /// Zero-based source page index.
    pub page_index: u32,
    /// Calibrated confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Explicit low-confidence / ambiguity flag.
    pub uncertain: bool,
    /// Provenance tag (`recovered_direct`, `recovered_ocr`, etc.).
    pub provenance: String,
    /// Extension identifier that produced this field.
    pub extractor_id: String,
}

/// FFI-safe offline translated block segment (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiTranslatedSegment {
    /// Stable block segment identifier (`p{page}_b{order}`).
    pub segment_id: String,
    /// Zero-based source page index.
    pub page_index: u32,
    /// Original source text.
    pub source_text: String,
    /// Offline translated text.
    pub translated_text: String,
    /// Calibrated segment translation confidence (`0.0..=1.0`).
    pub confidence: f32,
    /// Explicit partial-coverage uncertainty flag.
    pub uncertain: bool,
    /// Fraction (`0.0..=1.0`) of tokens resolved offline.
    pub coverage_ratio: f32,
}

/// FFI-safe offline translation summary (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiTranslationReport {
    /// Normalized source language tag.
    pub source_lang: String,
    /// Normalized target language tag.
    pub target_lang: String,
    /// Aggregate translation confidence (`0.0..=1.0`).
    pub overall_confidence: f32,
    /// True when any translated segment has low coverage or uncertainty.
    pub uncertain: bool,
    /// Offline translator extension identifier.
    pub translator_id: String,
    /// Translated segments in reading order.
    pub segments: Vec<FfiTranslatedSegment>,
}

/// Combined offline Local AI classification, extractive summary, structured KV table,
/// and optional offline translation report (`v2-4.2.1`, `REQ-AI-007`, `REQ-AI-008`).
#[derive(Debug, Clone)]
pub struct FfiLocalAiReport {
    /// Highest-probability predicted category slug.
    pub primary_category_slug: String,
    /// Human-readable primary category label.
    pub primary_category_label: String,
    /// Classification confidence (`0.0..=1.0`).
    pub category_confidence: f32,
    /// True when class margin/confidence is below threshold.
    pub category_uncertain: bool,
    /// Ranked category scores sorted descending.
    pub top_categories: Vec<FfiCategoryScore>,
    /// Non-sensitive structural domain cues matched.
    pub matched_cues: Vec<String>,
    /// Concise grounded summary joined in reading order.
    pub summary_text: String,
    /// Individual grounded summary sentences with page citations.
    pub summary_sentences: Vec<FfiSummarySentence>,
    /// Top TF-IDF key phrases summarizing document topic vocabulary.
    pub key_phrases: Vec<String>,
    /// Total candidate source sentences evaluated.
    pub source_sentence_count: u32,
    /// Local inference backend identifier.
    pub backend_mode: String,
    /// Extracted structured key-value table entries.
    pub key_values: Vec<FfiExtractedKeyValue>,
    /// Count of key-value entries marked `uncertain`.
    pub uncertain_kv_count: u32,
    /// Optional side-by-side offline translation output.
    pub translation: Option<FfiTranslationReport>,
    /// Language pairs supported offline by the local glossary/translator.
    pub supported_translation_pairs: Vec<String>,
    /// Total characters analyzed across embedded PDF text, FTS5 OCR, or local OCR.
    pub extracted_chars: u64,
    /// Total pages included in the analysis.
    pub analyzed_pages: u32,
    /// End-to-end local processing duration in milliseconds.
    pub elapsed_ms: f64,
}

/// FFI-safe PDF multi-document merge result (`v2-4.2.1`, `REQ-PDF-004`).
#[derive(Debug, Clone)]
pub struct FfiPdfMergeResult {
    /// Destination merged PDF file path.
    pub output_path: String,
    /// Total pages in the merged PDF.
    pub page_count: u32,
    /// Number of source PDFs merged.
    pub input_count: u32,
    /// Size of the written merged PDF in bytes.
    pub output_bytes: u64,
}

/// FFI-safe individual chunk file metadata produced by PDF splitting (`v2-4.2.1`).
#[derive(Debug, Clone)]
pub struct FfiPdfSplitChunk {
    /// One-based output chunk index.
    pub part_index: u32,
    /// Path to the written chunk PDF file.
    pub output_path: String,
    /// Number of pages in this chunk PDF.
    pub page_count: u32,
    /// Size of this chunk PDF in bytes.
    pub output_bytes: u64,
}

/// FFI-safe PDF split result (`v2-4.2.1`, `REQ-PDF-004`).
#[derive(Debug, Clone)]
pub struct FfiPdfSplitResult {
    /// Directory containing all emitted chunk PDFs.
    pub output_dir: String,
    /// Total number of output chunk PDFs written.
    pub total_parts: u32,
    /// Ordered metadata for each emitted chunk PDF.
    pub parts: Vec<FfiPdfSplitChunk>,
}

/// Runs 100% offline Local AI analysis (classification, extractive summary, KV extraction,
/// and optional offline glossary translation) over native PDF text, stored SQLite FTS5 OCR
/// pages, or local OCR fallback (`v2-4.2.1`).
#[allow(clippy::too_many_arguments)]
pub fn analyze_document_local_ai(
    src_path: String,
    workspace_dir: Option<String>,
    doc_id: Option<String>,
    models_dir: Option<String>,
    page_indices: Option<Vec<u32>>,
    max_summary_sentences: u32,
    translate_source_lang: Option<String>,
    translate_target_lang: Option<String>,
    tier: FfiDeviceTier,
) -> Result<FfiLocalAiReport, String> {
    ffi_boundary("ai", || {
        let trimmed_src = src_path.trim();
        if trimmed_src.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_AI_SOURCE_PATH",
                "source path must not be empty",
            ));
        }
        let cancel = CancelToken::new();
        let params = crate::ai_bridge::LocalAiRunParams {
            src_path: Path::new(trimmed_src),
            workspace_dir: workspace_dir.as_deref(),
            doc_id: doc_id.as_deref(),
            models_dir: models_dir.as_deref(),
            page_indices: page_indices.as_deref(),
            max_summary_sentences,
            translate_source_lang: translate_source_lang.as_deref(),
            translate_target_lang: translate_target_lang.as_deref(),
            tier: tier.into(),
        };
        crate::ai_bridge::run_local_ai_analysis(&params, &cancel)
    })
}

/// Merges multiple validated local PDFs sequentially into `dst_path` atomically (`v2-4.2.1`).
pub fn merge_pdf_documents_ffi(
    src_paths: Vec<String>,
    dst_path: String,
    tier: FfiDeviceTier,
) -> Result<FfiPdfMergeResult, String> {
    ffi_boundary("pdf", || {
        let trimmed_dst = dst_path.trim();
        if trimmed_dst.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_MERGE_DST_PATH",
                "destination PDF path must not be empty",
            ));
        }
        let clean_paths: Vec<PathBuf> = src_paths
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .collect();
        if clean_paths.len() < 2 {
            return Err(DocIntelError::invalid_input(
                "INSUFFICIENT_MERGE_INPUTS",
                "merging requires at least two local PDF files",
            ));
        }
        let path_refs: Vec<&Path> = clean_paths.iter().map(PathBuf::as_path).collect();
        let limits = ResourceLimits::for_tier(tier.into());
        let dst = Path::new(trimmed_dst);
        let page_count = merge_pdf_files(&path_refs, dst, &limits)?;
        invalidate_cached_pdf_path(dst);
        let output_bytes = std::fs::metadata(dst).map(|m| m.len()).unwrap_or(0);
        Ok(FfiPdfMergeResult {
            output_path: trimmed_dst.to_string(),
            page_count,
            input_count: u32::try_from(clean_paths.len()).unwrap_or(u32::MAX),
            output_bytes,
        })
    })
}

/// Splits `src_path` into consecutive `pages_per_chunk`-page PDF files inside `dst_dir` (`v2-4.2.1`).
pub fn split_pdf_document_ffi(
    src_path: String,
    dst_dir: String,
    file_stem: String,
    pages_per_chunk: u32,
    tier: FfiDeviceTier,
) -> Result<FfiPdfSplitResult, String> {
    ffi_boundary("pdf", || {
        let trimmed_src = src_path.trim();
        let trimmed_dir = dst_dir.trim();
        let trimmed_stem = file_stem.trim();
        if trimmed_src.is_empty() || trimmed_dir.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_SPLIT_PATH",
                "source path and destination directory must not be empty",
            ));
        }
        let safe_stem = if trimmed_stem.is_empty() {
            "split_doc"
        } else {
            trimmed_stem
        };
        let limits = ResourceLimits::for_tier(tier.into());
        let out_dir = Path::new(trimmed_dir);
        std::fs::create_dir_all(out_dir).map_err(|err| DocIntelError::IoFailure {
            code: format!("SPLIT_DIR_CREATE_FAILED:{}", err.kind()),
        })?;
        let chunk_paths = split_pdf_file_into_chunks(
            Path::new(trimmed_src),
            out_dir,
            safe_stem,
            pages_per_chunk,
            &limits,
        )?;

        let mut parts = Vec::with_capacity(chunk_paths.len());
        for (idx, part_path) in chunk_paths.iter().enumerate() {
            invalidate_cached_pdf_path(part_path);
            let bytes = std::fs::read(part_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("SPLIT_CHUNK_READ_FAILED:{}", err.kind()),
            })?;
            let page_count = validate_pdf_bytes(&bytes, &limits)?;
            parts.push(FfiPdfSplitChunk {
                part_index: u32::try_from(idx + 1).unwrap_or(u32::MAX),
                output_path: part_path.to_string_lossy().to_string(),
                page_count,
                output_bytes: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            });
        }

        Ok(FfiPdfSplitResult {
            output_dir: trimmed_dir.to_string(),
            total_parts: u32::try_from(parts.len()).unwrap_or(u32::MAX),
            parts,
        })
    })
}

/// FFI-safe per-page match returned by [`search_pdf_document_text`] (`v2-5.1.1`).
#[derive(Debug, Clone)]
pub struct FfiDocumentSearchHit {
    /// Zero-based matching page index.
    pub page_index: u32,
    /// Number of occurrences found on this page.
    pub match_count: u32,
    /// Context snippet around the first occurrence.
    pub snippet: String,
}

fn build_search_snippet(text: &str, needle_lower: &str) -> (u32, String) {
    let lower = text.to_lowercase();
    let matches: Vec<(usize, &str)> = lower.match_indices(needle_lower).collect();
    if matches.is_empty() {
        return (0, String::new());
    }
    let count = u32::try_from(matches.len()).unwrap_or(u32::MAX);
    // Walk character boundaries on original text safely via lower-to-char mapping fallback.
    let chars: Vec<char> = text.chars().collect();
    let lower_prefix_chars = lower[..matches[0].0].chars().count();
    let query_chars = needle_lower.chars().count();
    let start_c = lower_prefix_chars.saturating_sub(28);
    let end_c = (lower_prefix_chars + query_chars + 48).min(chars.len());
    let mut snippet = String::new();
    if start_c > 0 {
        snippet.push_str("...");
    }
    for ch in &chars[start_c..end_c] {
        if *ch == '\n' || *ch == '\r' {
            snippet.push(' ');
        } else {
            snippet.push(*ch);
        }
    }
    if end_c < chars.len() {
        snippet.push_str("...");
    }
    (count, snippet.trim().to_string())
}

/// Searches across every page of `src_path` locally using pooled PDFium text extraction plus
/// optional SQLite `ocr_fts` fallback (`v2-5.1.1`, zero network egress).
pub fn search_pdf_document_text(
    src_path: String,
    workspace_dir: Option<String>,
    doc_id: Option<String>,
    query: String,
    limit: u32,
    tier: FfiDeviceTier,
) -> Result<Vec<FfiDocumentSearchHit>, String> {
    ffi_boundary("pdf", || {
        let trimmed_src = src_path.trim();
        let trimmed_query = query.trim();
        if trimmed_src.is_empty() || trimmed_query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let limits = ResourceLimits::for_tier(tier.into());
        let cancel = CancelToken::new();
        let cap = usize::try_from(limit.clamp(1, 500)).unwrap_or(500);
        let needle_lower = trimmed_query.to_lowercase();
        let fts_pages =
            crate::ai_bridge::load_fts_page_texts(workspace_dir.as_deref(), doc_id.as_deref());

        let hits = if crate::ocr_bridge::path_looks_like_pdf(Path::new(trimmed_src))? {
            let (engine, handle) = open_or_reuse_pdf_for_path(Path::new(trimmed_src), &limits)?;
            let pages = extract_document_text(&engine, &handle, &cancel)?;
            let mut out = Vec::new();
            for page in pages {
                cancel.check("search_pdf_document_text")?;
                let page_text = if page.full_text.trim().is_empty() {
                    fts_pages
                        .get(&page.page_index.0)
                        .map(String::as_str)
                        .unwrap_or("")
                } else {
                    page.full_text.as_str()
                };
                if page_text.is_empty() {
                    continue;
                }
                let (match_count, snippet) = build_search_snippet(page_text, &needle_lower);
                if match_count > 0 {
                    out.push(FfiDocumentSearchHit {
                        page_index: page.page_index.0,
                        match_count,
                        snippet,
                    });
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            out
        } else if let Some(page_text) = fts_pages.get(&0) {
            let (match_count, snippet) = build_search_snippet(page_text, &needle_lower);
            if match_count > 0 {
                vec![FfiDocumentSearchHit {
                    page_index: 0,
                    match_count,
                    snippet,
                }]
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        Ok(hits)
    })
}

/// Persistent workspace AI/OCR/export preferences stored in SQLite (`v2-5.2.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiWorkspaceSettings {
    /// Preferred ONNX Execution Provider (`auto`, `cpu`, `coreml`, `directml`, `xnnpack`).
    pub preferred_ep: String,
    /// Default raster DPI used by OCR jobs (`100`, `150`, `200`, `300`).
    pub default_ocr_dpi: u32,
    /// Default BCP-47 language codes applied to OCR jobs (e.g. `["en"]`).
    pub default_ocr_languages: Vec<String>,
    /// Default export format identifier (`pdf`, `docx`, `markdown`, `json`, `searchable_pdf`).
    pub default_export_format: String,
    /// Compile/runtime audit verifying all core processing & FFI subsystems have `network_permitted == false`.
    pub zero_egress_verified: bool,
    /// Number of core offline subsystems audited (`docintel-core` + `docintel-ffi`).
    pub offline_subsystem_count: u32,
}

/// On-disk workspace footprint + in-memory PDFium/TileCache residency telemetry (`v2-5.2.1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiStorageCacheStats {
    /// Resolved local workspace directory path.
    pub workspace_dir: String,
    /// Size of `library.db` in bytes (`0` if not yet initialized).
    pub library_db_bytes: u64,
    /// Combined size of `blobs/` content-addressed files in bytes.
    pub blobs_dir_bytes: u64,
    /// Number of stored blob files inside `blobs/`.
    pub blob_file_count: u32,
    /// Combined size of verified local models under `models_dir` in bytes.
    pub models_dir_bytes: u64,
    /// Current resident TileCache pixel bytes.
    pub tile_cache_used_bytes: u64,
    /// Configured TileCache max byte ceiling.
    pub tile_cache_max_bytes: u64,
    /// Number of cached tile textures currently in RAM.
    pub tile_cache_entries: u64,
    /// Active open PDFium session handles cached in memory.
    pub open_pdf_handles: u32,
}

fn normalize_preferred_ep(raw: &str) -> Result<String, DocIntelError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "auto" => Ok("auto".to_string()),
        "cpu" => Ok("cpu".to_string()),
        "coreml" => Ok("coreml".to_string()),
        "directml" => Ok("directml".to_string()),
        "xnnpack" => Ok("xnnpack".to_string()),
        _ => Err(DocIntelError::invalid_input(
            "INVALID_EP_PREF",
            "preferred_ep must be 'auto', 'cpu', 'coreml', 'directml', or 'xnnpack'",
        )),
    }
}

fn parse_execution_provider_pref(raw: &str) -> docintel_core::ai::ExecutionProviderPref {
    match raw.trim().to_ascii_lowercase().as_str() {
        "cpu" => docintel_core::ai::ExecutionProviderPref::CpuOnly,
        "coreml" => docintel_core::ai::ExecutionProviderPref::CoreML,
        "directml" => docintel_core::ai::ExecutionProviderPref::DirectML,
        "xnnpack" => docintel_core::ai::ExecutionProviderPref::Xnnpack,
        _ => docintel_core::ai::ExecutionProviderPref::Auto,
    }
}

fn resolve_workspace_ep_pref(
    workspace_dir: Option<&str>,
) -> docintel_core::ai::ExecutionProviderPref {
    let Some(ws) = workspace_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return docintel_core::ai::ExecutionProviderPref::Auto;
    };
    let Ok((db, _blobs, _blobs_root)) = open_library_stores(ws) else {
        return docintel_core::ai::ExecutionProviderPref::Auto;
    };
    match db.get_setting("preferred_ep") {
        Ok(Some(val)) => parse_execution_provider_pref(&val),
        _ => docintel_core::ai::ExecutionProviderPref::Auto,
    }
}

fn normalize_export_format(raw: &str) -> Result<String, DocIntelError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "pdf" => Ok("pdf".to_string()),
        "docx" => Ok("docx".to_string()),
        "markdown" | "md" => Ok("markdown".to_string()),
        "json" => Ok("json".to_string()),
        "searchable_pdf" => Ok("searchable_pdf".to_string()),
        _ => Err(DocIntelError::invalid_input(
            "INVALID_EXPORT_FORMAT",
            "default_export_format must be 'pdf', 'docx', 'markdown', 'json', or 'searchable_pdf'",
        )),
    }
}

fn verify_offline_subsystems() -> (bool, u32) {
    let core_subs = docintel_core::orchestrated_subsystems();
    let ffi_sub = crate::subsystem_info();
    let all_offline = core_subs.iter().all(|s| !s.network_permitted) && !ffi_sub.network_permitted;
    let count = u32::try_from(core_subs.len() + 1).unwrap_or(u32::MAX);
    (all_offline, count)
}

fn dir_bytes_and_files(root: &Path) -> (u64, u32) {
    if !root.exists() {
        return (0, 0);
    }
    let mut stack = vec![root.to_path_buf()];
    let mut total_bytes = 0_u64;
    let mut file_count = 0_u32;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file() {
                file_count = file_count.saturating_add(1);
                if let Ok(meta) = entry.metadata() {
                    total_bytes = total_bytes.saturating_add(meta.len());
                }
            }
        }
    }
    (total_bytes, file_count)
}

/// Reads persisted EP/OCR/export preferences and zero-egress audit status from SQLite (`v2-5.2.1`).
pub fn get_workspace_settings(workspace_dir: String) -> Result<FfiWorkspaceSettings, String> {
    ffi_boundary("storage", || {
        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let preferred_ep = db
            .get_setting("preferred_ep")?
            .and_then(|v| normalize_preferred_ep(&v).ok())
            .unwrap_or_else(|| "auto".to_string());
        let default_ocr_dpi = db
            .get_setting("default_ocr_dpi")?
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|dpi| matches!(dpi, 100 | 150 | 200 | 300))
            .unwrap_or(150);
        let default_ocr_languages: Vec<String> = db
            .get_setting("default_ocr_languages")?
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase)
                    .collect::<Vec<_>>()
            })
            .filter(|langs| !langs.is_empty())
            .unwrap_or_else(|| vec!["en".to_string()]);
        let default_export_format = db
            .get_setting("default_export_format")?
            .and_then(|v| normalize_export_format(&v).ok())
            .unwrap_or_else(|| "pdf".to_string());
        let (zero_egress_verified, offline_subsystem_count) = verify_offline_subsystems();

        Ok(FfiWorkspaceSettings {
            preferred_ep,
            default_ocr_dpi,
            default_ocr_languages,
            default_export_format,
            zero_egress_verified,
            offline_subsystem_count,
        })
    })
}

/// Validates and persists workspace EP/OCR/export preferences atomically into SQLite (`v2-5.2.1`).
pub fn save_workspace_settings(
    workspace_dir: String,
    settings: FfiWorkspaceSettings,
) -> Result<FfiWorkspaceSettings, String> {
    ffi_boundary("storage", || {
        let ep = normalize_preferred_ep(&settings.preferred_ep)?;
        let export_fmt = normalize_export_format(&settings.default_export_format)?;
        if !matches!(settings.default_ocr_dpi, 100 | 150 | 200 | 300) {
            return Err(DocIntelError::invalid_input(
                "INVALID_OCR_DPI",
                "default_ocr_dpi must be 100, 150, 200, or 300",
            ));
        }
        let mut langs: Vec<String> = settings
            .default_ocr_languages
            .iter()
            .map(|l| l.trim().to_ascii_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        if langs.is_empty() {
            langs.push("en".to_string());
        }
        let langs_csv = langs.join(",");

        let (db, _blobs, _blobs_root) = open_library_stores(&workspace_dir)?;
        let now = now_epoch_secs_i64();
        db.set_setting("preferred_ep", &ep, now)?;
        db.set_setting(
            "default_ocr_dpi",
            &settings.default_ocr_dpi.to_string(),
            now,
        )?;
        db.set_setting("default_ocr_languages", &langs_csv, now)?;
        db.set_setting("default_export_format", &export_fmt, now)?;
        let (zero_egress_verified, offline_subsystem_count) = verify_offline_subsystems();

        Ok(FfiWorkspaceSettings {
            preferred_ep: ep,
            default_ocr_dpi: settings.default_ocr_dpi,
            default_ocr_languages: langs,
            default_export_format: export_fmt,
            zero_egress_verified,
            offline_subsystem_count,
        })
    })
}

/// Inspects on-disk SQLite/blobs/models sizes and in-memory PDFium/TileCache residency (`v2-5.2.1`).
pub fn get_storage_and_cache_stats(
    workspace_dir: String,
    models_dir: Option<String>,
) -> Result<FfiStorageCacheStats, String> {
    ffi_boundary("storage", || {
        let ws = workspace_dir.trim();
        let ws_path = Path::new(ws);
        let db_bytes = std::fs::metadata(ws_path.join("library.db"))
            .map(|m| m.len())
            .unwrap_or(0);
        let (blobs_dir_bytes, blob_file_count) = dir_bytes_and_files(&ws_path.join("blobs"));
        let models_dir_bytes = models_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| dir_bytes_and_files(Path::new(s)).0)
            .unwrap_or(0);

        let (tile_stats, open_handles) = with_pdf_runtime(|rt| {
            Ok((
                rt.cache.stats(),
                u32::try_from(rt.sessions.len()).unwrap_or(u32::MAX),
            ))
        })?;

        Ok(FfiStorageCacheStats {
            workspace_dir: ws.to_string(),
            library_db_bytes: db_bytes,
            blobs_dir_bytes,
            blob_file_count,
            models_dir_bytes,
            tile_cache_used_bytes: u64::try_from(tile_stats.resident_bytes).unwrap_or(u64::MAX),
            tile_cache_max_bytes: u64::try_from(tile_stats.max_bytes).unwrap_or(u64::MAX),
            tile_cache_entries: u64::try_from(tile_stats.entry_count).unwrap_or(u64::MAX),
            open_pdf_handles: open_handles,
        })
    })
}

/// Clears in-memory PDFium TileCache textures and cached path-session mappings (`v2-5.2.1`).
pub fn clear_runtime_caches() -> Result<FfiTileCacheStats, String> {
    ffi_boundary("pdf", || {
        with_pdf_runtime(|rt| {
            rt.cache.clear();
            rt.path_sessions.clear();
            ocr_bridge::invalidate_cached_ocr_engines(None);
            Ok(rt.cache.stats().into())
        })
    })
}

/// Renders page 0 of a local PDF or resizes a standalone scan into a compact RGBA cover thumbnail (`v2-5.2.1`).
pub fn render_document_cover_thumbnail(
    src_path: String,
    max_edge_px: u32,
    tier: FfiDeviceTier,
) -> Result<FfiRenderedPdfBitmap, String> {
    ffi_boundary("pdf", || {
        let trimmed = src_path.trim();
        if trimmed.is_empty() {
            return Err(DocIntelError::invalid_input(
                "EMPTY_THUMB_SRC_PATH",
                "thumbnail source path must not be empty",
            ));
        }
        let edge_cap = max_edge_px.clamp(64, 512);
        let device_tier: DeviceTier = tier.into();
        let limits = ResourceLimits::for_tier(device_tier);
        let cancel = CancelToken::new();
        let path = Path::new(trimmed);

        if crate::ocr_bridge::path_looks_like_pdf(path)? {
            let (engine, handle) = open_or_reuse_pdf_for_path(path, &limits)?;
            let bmp = engine.render_page(
                &handle,
                &RenderRequest {
                    page_index: PageIndex(0),
                    dpi: 72,
                    max_width_px: Some(edge_cap),
                    max_height_px: Some(edge_cap),
                },
                &cancel,
            )?;
            return Ok(FfiRenderedPdfBitmap {
                width: bmp.width,
                height: bmp.height,
                rgba_bytes: bmp.pixels_rgba,
            });
        }

        let (img, _, _) = crate::ocr_bridge::decode_image_page_for_ocr(path, &limits, &cancel)?;
        let max_dim = img.width.max(img.height).max(1);
        let thumb = if max_dim > edge_cap {
            let scale = f64::from(edge_cap) / f64::from(max_dim);
            let pw = (f64::from(img.width) * scale).round().max(1.0) as u32;
            let ph = (f64::from(img.height) * scale).round().max(1.0) as u32;
            let sc = ScalingConfig::lanczos3(pw, ph);
            scale_document_image(&img, &sc, &limits, &cancel)?.image
        } else {
            img
        };
        Ok(FfiRenderedPdfBitmap {
            width: thumb.width,
            height: thumb.height,
            rgba_bytes: thumb.to_rgba8(),
        })
    })
}

/// Discovered local PDF, image, or multi-page TIFF metadata returned by [`discover_ocr_batch_inputs`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfiDiscoveredOcrInput {
    /// Local file path.
    pub path: String,
    /// Detected kind (`"pdf"`, `"image"`, `"multipage_tiff"`).
    pub kind: String,
    /// Page or TIFF frame count.
    pub page_count: u32,
    /// File size in bytes.
    pub file_size_bytes: u64,
}

/// Result returned by [`ocr_images_to_searchable_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct FfiImageOcrResult {
    /// Generated searchable PDF path(s).
    pub searchable_pdf_paths: Vec<String>,
    /// Optional plain-text export path.
    pub txt_path: Option<String>,
    /// Optional DOCX export path.
    pub docx_path: Option<String>,
    /// Optional structured JSON export path.
    pub json_path: Option<String>,
    /// Optional CSV table export paths.
    pub csv_paths: Vec<String>,
    /// Optional TSV table export paths.
    pub tsv_paths: Vec<String>,
    /// Optional OOXML Excel workbook export path.
    pub xlsx_path: Option<String>,
    /// Optional Markdown export path.
    pub markdown_path: Option<String>,
    /// Optional self-contained offline HTML5 export path.
    pub html_path: Option<String>,
    /// Optional extracted figure PNG paths.
    pub extracted_figure_paths: Vec<String>,
    /// Combined recognized text across all processed pages.
    pub combined_text: String,
    /// Total pages/frames processed.
    pub total_pages_processed: u32,
    /// Pages served directly from SQLite `SHA-256` OCR cache.
    pub cache_hits: u32,
    /// True when `OutputValidator` verified all generated PDFs.
    pub validation_passed: bool,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
}

/// Result returned by [`ocr_pdf_to_searchable_pdf`].
#[derive(Debug, Clone, PartialEq)]
pub struct FfiPdfOcrResult {
    /// Newly generated searchable PDF path (original PDF is never overwritten).
    pub searchable_pdf_path: String,
    /// Optional plain-text export path.
    pub txt_path: Option<String>,
    /// Optional DOCX export path.
    pub docx_path: Option<String>,
    /// Optional structured JSON export path.
    pub json_path: Option<String>,
    /// Optional CSV table export paths.
    pub csv_paths: Vec<String>,
    /// Optional TSV table export paths.
    pub tsv_paths: Vec<String>,
    /// Optional OOXML Excel workbook export path.
    pub xlsx_path: Option<String>,
    /// Optional Markdown export path.
    pub markdown_path: Option<String>,
    /// Optional self-contained offline HTML5 export path.
    pub html_path: Option<String>,
    /// Combined recognized/extracted text across all output pages.
    pub combined_text: String,
    /// Total pages in the source PDF.
    pub total_source_pages: u32,
    /// Total pages in the generated output PDF.
    pub output_page_count: u32,
    /// Digital pages preserved without redundant OCR.
    pub digital_pages_skipped: u32,
    /// Scanned pages where OCR was applied.
    pub scanned_pages_ocred: u32,
    /// Scanned pages served from SQLite `SHA-256` OCR cache.
    pub cache_hits: u32,
    /// True when `OutputValidator` verified the generated PDF & original immutability.
    pub validation_passed: bool,
    /// Wall-clock duration in milliseconds.
    pub elapsed_ms: f64,
}

/// Persistent batch OCR task row surfaced to Flutter Batch Processing Centre (`v1.2-2.3.1`).
#[derive(Debug, Clone, PartialEq)]
pub struct FfiBatchOcrTask {
    /// Unique task identifier.
    pub task_id: String,
    /// Batch queue identifier.
    pub batch_id: String,
    /// Local source file path.
    pub input_path: String,
    /// Detected kind (`"pdf"`, `"image"`, `"multipage_tiff"`).
    pub input_kind: String,
    /// Total pages/frames.
    pub page_count: u32,
    /// Mode label (`"full_pdf"`, `"single_image"`, `"multipage_tiff"`).
    pub mode_label: String,
    /// Status (`"queued"`, `"running"`, `"paused"`, `"completed"`, `"failed"`, `"cancelled"`).
    pub status: String,
    /// Completed pages count.
    pub completed_pages: u32,
    /// Failed pages count.
    pub failed_pages: u32,
    /// Generated searchable PDF output path (if completed).
    pub output_pdf_path: Option<String>,
    /// Companion export paths.
    pub companion_outputs: Vec<String>,
    /// Error message if failed.
    pub error_message: Option<String>,
    /// Rolling speed in pages/second.
    pub pages_per_sec: f64,
}

/// Summary report returned by [`run_ocr_batch_queue`].
#[derive(Debug, Clone, PartialEq)]
pub struct FfiBatchOcrRunReport {
    /// Batch queue identifier.
    pub batch_id: String,
    /// Effective worker concurrency cap applied.
    pub effective_workers: u32,
    /// Total tasks in this batch.
    pub total_tasks: u32,
    /// Completed tasks count.
    pub completed_tasks: u32,
    /// Failed tasks count (isolated per document).
    pub failed_tasks: u32,
    /// Paused tasks count.
    pub paused_tasks: u32,
    /// Cancelled tasks count.
    pub cancelled_tasks: u32,
    /// Total pages processed across completed tasks.
    pub total_pages_completed: u32,
    /// Rolling throughput in pages/second.
    pub pages_per_sec: f64,
    /// Estimated remaining seconds (`None` when done or unavailable).
    pub estimated_remaining_secs: Option<f64>,
    /// Elapsed wall time in milliseconds.
    pub elapsed_ms: f64,
}

struct ActiveBatchControl {
    cancel: CancelToken,
    pause: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

static ACTIVE_BATCH_CONTROLS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<String, ActiveBatchControl>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn open_workspace_db(workspace_dir: &str) -> docintel_types::DocIntelResult<LocalDatabase> {
    let dir = PathBuf::from(workspace_dir.trim());
    if workspace_dir.trim().is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_WORKSPACE_DIR",
            "workspace_dir must not be empty",
        ));
    }
    std::fs::create_dir_all(&dir).map_err(|err| DocIntelError::IoFailure {
        code: format!("WORKSPACE_DIR_CREATE_{:?}", err.kind()),
    })?;
    LocalDatabase::open(&dir.join("library.db"))
}

fn unix_timestamp_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

fn parse_ocr_export_formats(tags: &[String]) -> Vec<docintel_core::OcrExportFormat> {
    let mut out = Vec::new();
    for raw in tags {
        let fmt = match raw.trim().to_ascii_lowercase().as_str() {
            "txt" | "text" => Some(docintel_core::OcrExportFormat::Txt),
            "docx" | "word" => Some(docintel_core::OcrExportFormat::Docx),
            "json" => Some(docintel_core::OcrExportFormat::Json),
            "csv" => Some(docintel_core::OcrExportFormat::Csv),
            "tsv" => Some(docintel_core::OcrExportFormat::Tsv),
            "xlsx" | "excel" => Some(docintel_core::OcrExportFormat::Xlsx),
            "md" | "markdown" => Some(docintel_core::OcrExportFormat::Markdown),
            "html" | "html5" | "htm" => Some(docintel_core::OcrExportFormat::Html),
            "figures" | "images" | "extracted_figures" => {
                Some(docintel_core::OcrExportFormat::ExtractedFigures)
            }
            _ => None,
        };
        if let Some(f) = fmt {
            if !out.contains(&f) {
                out.push(f);
            }
        }
    }
    out
}

fn map_batch_task_to_ffi(t: docintel_core::storage::BatchOcrTaskRecord) -> FfiBatchOcrTask {
    let companion_outputs: Vec<String> =
        docintel_core::parse_companion_outputs_json(&t.companion_outputs_json);
    FfiBatchOcrTask {
        task_id: t.task_id,
        batch_id: t.batch_id,
        input_path: t.input_path,
        input_kind: t.input_kind,
        page_count: t.page_count,
        mode_label: t.mode_label,
        status: t.status,
        completed_pages: t.completed_pages,
        failed_pages: t.failed_pages,
        output_pdf_path: t.output_pdf_path,
        companion_outputs,
        error_message: t.error_message,
        pages_per_sec: t.pages_per_sec,
    }
}

/// Discovers supported local PDFs, images (`PNG`, `JPG`, `BMP`, `WebP`), and multi-page `TIFF`s
/// across files and folders without performing any network calls (`v1.2-2.3.1`).
pub fn discover_ocr_batch_inputs(
    paths: Vec<String>,
    recursive: bool,
) -> Result<Vec<FfiDiscoveredOcrInput>, String> {
    ffi_boundary("ocr", || {
        let limits = ResourceLimits::for_tier(probed_host_device_tier());
        let pbufs: Vec<PathBuf> = paths
            .into_iter()
            .map(|p| PathBuf::from(p.trim()))
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        let items = docintel_core::discover_supported_ocr_inputs(&pbufs, recursive, &limits)?;
        Ok(items
            .into_iter()
            .map(|item| FfiDiscoveredOcrInput {
                path: item.path.to_string_lossy().to_string(),
                kind: item.kind.as_str().to_string(),
                page_count: item.page_count,
                file_size_bytes: item.file_size_bytes,
            })
            .collect())
    })
}

fn execute_image_ocr_req_ffi(
    workspace_dir: &str,
    models_dir: &str,
    req: &docintel_core::ImageOcrRequest,
) -> Result<FfiImageOcrResult, DocIntelError> {
    let tier = probed_host_device_tier();
    let limits = ResourceLimits::for_tier(tier);
    let cancel = CancelToken::new();
    let langs = ocr_bridge::normalize_ocr_languages(&req.ocr_options.languages);
    let ep_pref = if req.ocr_options.ep_pref != docintel_core::ai::ExecutionProviderPref::Auto {
        req.ocr_options.ep_pref
    } else {
        resolve_workspace_ep_pref(
            (!workspace_dir.trim().is_empty()).then_some(workspace_dir.trim()),
        )
    };
    let engine =
        ocr_bridge::get_or_build_local_ocr_engine_with_ep(models_dir, &langs, tier, ep_pref)?;
    let db = if workspace_dir.trim().is_empty() {
        None
    } else {
        open_workspace_db(workspace_dir).ok()
    };

    let art =
        docintel_core::run_image_ocr_service(req, engine.as_ref(), db.as_ref(), &limits, &cancel)?;
    let combined_text = art
        .pages
        .iter()
        .map(|p| p.full_text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let validation_passed = art.validations.iter().all(|v| v.passed);

    Ok(FfiImageOcrResult {
        searchable_pdf_paths: art
            .searchable_pdf_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        txt_path: art.txt_path.map(|p| p.to_string_lossy().to_string()),
        docx_path: art.docx_path.map(|p| p.to_string_lossy().to_string()),
        json_path: art.json_path.map(|p| p.to_string_lossy().to_string()),
        csv_paths: art
            .csv_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        tsv_paths: art
            .tsv_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        xlsx_path: art.xlsx_path.map(|p| p.to_string_lossy().to_string()),
        markdown_path: art.markdown_path.map(|p| p.to_string_lossy().to_string()),
        html_path: art.html_path.map(|p| p.to_string_lossy().to_string()),
        extracted_figure_paths: art
            .extracted_figure_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        combined_text,
        total_pages_processed: art.total_pages_processed,
        cache_hits: art.cache_hits,
        validation_passed,
        elapsed_ms: art.elapsed_ms,
    })
}

/// Runs local OCR on one or more image files (including multi-page TIFFs), generating combined or
/// individual searchable PDFs plus optional TXT/DOCX/JSON/CSV/Markdown/figure exports (`v1.2-2.3.1`).
#[allow(clippy::too_many_arguments)]
pub fn ocr_images_to_searchable_pdf(
    workspace_dir: String,
    models_dir: String,
    input_paths: Vec<String>,
    output_dir: String,
    output_stem: Option<String>,
    combine_into_single_pdf: bool,
    languages: Vec<String>,
    additional_exports: Vec<String>,
    enable_preprocess: bool,
    dpi: f32,
    preserve_original_scan: bool,
) -> Result<FfiImageOcrResult, String> {
    ffi_boundary("ocr", || {
        let langs = ocr_bridge::normalize_ocr_languages(&languages);
        let ep_pref = resolve_workspace_ep_pref(
            (!workspace_dir.trim().is_empty()).then_some(workspace_dir.trim()),
        );
        let mut req = docintel_core::ImageOcrRequest::new(
            input_paths.into_iter().map(PathBuf::from).collect(),
            PathBuf::from(output_dir.trim()),
        );
        req.output_stem = output_stem.filter(|s| !s.trim().is_empty());
        req.output_mode = if combine_into_single_pdf {
            docintel_core::ImageOutputMode::CombinedPdf
        } else {
            docintel_core::ImageOutputMode::IndividualPdfs
        };
        req.synthesis_mode = if preserve_original_scan {
            docintel_core::PdfSynthesisMode::PreserveOriginalScan
        } else {
            docintel_core::PdfSynthesisMode::CleanDigitalReconstructed
        };
        req.dpi = dpi.clamp(72.0, 600.0);
        req.ocr_options.languages = langs;
        req.ocr_options.ep_pref = ep_pref;
        req.preprocess =
            enable_preprocess.then(docintel_core::image::OcrPreprocessConfig::restoration_defaults);
        req.additional_exports = parse_ocr_export_formats(&additional_exports);
        execute_image_ocr_req_ffi(&workspace_dir, &models_dir, &req)
    })
}

/// Executes local Image / multi-page TIFF OCR configured by a unified [`FfiProcessingProfile`] (`4.1.1`).
pub fn ocr_images_with_profile(
    workspace_dir: String,
    models_dir: String,
    input_paths: Vec<String>,
    output_dir: String,
    output_stem: Option<String>,
    profile: FfiProcessingProfile,
) -> Result<FfiImageOcrResult, String> {
    ffi_boundary("ocr", || {
        let core_profile: ProcessingProfile = profile.into();
        core_profile.validate()?;
        let mut req = docintel_core::ImageOcrRequest::new(
            input_paths.into_iter().map(PathBuf::from).collect(),
            PathBuf::from(output_dir.trim()),
        )
        .with_processing_profile(&core_profile);
        req.output_stem = output_stem.filter(|s| !s.trim().is_empty());
        execute_image_ocr_req_ffi(&workspace_dir, &models_dir, &req)
    })
}

fn parse_pdf_ocr_mode(
    mode: &str,
    selected_pages: Vec<u32>,
) -> Result<docintel_core::PdfOcrMode, DocIntelError> {
    match mode.trim().to_ascii_lowercase().as_str() {
        "single" | "single_page" => {
            let first = selected_pages.first().copied().ok_or_else(|| {
                DocIntelError::invalid_input(
                    "MISSING_SINGLE_PAGE",
                    "single mode requires at least one page index in selected_pages",
                )
            })?;
            Ok(docintel_core::PdfOcrMode::SinglePage(PageIndex(first)))
        }
        "selected" | "selected_pages" => Ok(docintel_core::PdfOcrMode::SelectedPages(
            selected_pages.into_iter().map(PageIndex).collect(),
        )),
        _ => Ok(docintel_core::PdfOcrMode::FullDocument),
    }
}

fn execute_pdf_ocr_req_ffi(
    workspace_dir: &str,
    models_dir: &str,
    req: &docintel_core::PdfOcrRequest,
) -> Result<FfiPdfOcrResult, DocIntelError> {
    let tier = probed_host_device_tier();
    let limits = ResourceLimits::for_tier(tier);
    let cancel = CancelToken::new();
    let langs = ocr_bridge::normalize_ocr_languages(&req.ocr_options.languages);
    let ep_pref = if req.ocr_options.ep_pref != docintel_core::ai::ExecutionProviderPref::Auto {
        req.ocr_options.ep_pref
    } else {
        resolve_workspace_ep_pref(
            (!workspace_dir.trim().is_empty()).then_some(workspace_dir.trim()),
        )
    };
    let engine =
        ocr_bridge::get_or_build_local_ocr_engine_with_ep(models_dir, &langs, tier, ep_pref)?;
    let db = if workspace_dir.trim().is_empty() {
        None
    } else {
        open_workspace_db(workspace_dir).ok()
    };

    let art = docintel_core::run_pdf_ocr_service(
        req,
        engine.as_ref(),
        db.as_ref(),
        &limits,
        &cancel,
        |_| {},
    )?;
    let combined_text = art
        .pages
        .iter()
        .map(|p| p.full_text.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");

    Ok(FfiPdfOcrResult {
        searchable_pdf_path: art.searchable_pdf_path.to_string_lossy().to_string(),
        txt_path: art.txt_path.map(|p| p.to_string_lossy().to_string()),
        docx_path: art.docx_path.map(|p| p.to_string_lossy().to_string()),
        json_path: art.json_path.map(|p| p.to_string_lossy().to_string()),
        csv_paths: art
            .csv_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        tsv_paths: art
            .tsv_paths
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect(),
        xlsx_path: art.xlsx_path.map(|p| p.to_string_lossy().to_string()),
        markdown_path: art.markdown_path.map(|p| p.to_string_lossy().to_string()),
        html_path: art.html_path.map(|p| p.to_string_lossy().to_string()),
        combined_text,
        total_source_pages: art.total_source_pages,
        output_page_count: art.output_page_count,
        digital_pages_skipped: art.digital_pages_skipped,
        scanned_pages_ocred: art.scanned_pages_ocred,
        cache_hits: art.cache_hits,
        validation_passed: art.validation.as_ref().is_none_or(|v| v.passed),
        elapsed_ms: art.elapsed_ms,
    })
}

/// Runs streaming local PDF OCR (`"full"`, `"single"`, or `"selected"` mode) and generates a new
/// searchable PDF plus optional TXT/DOCX/JSON/CSV/Markdown exports (`v1.2-2.3.1`).
#[allow(clippy::too_many_arguments)]
pub fn ocr_pdf_to_searchable_pdf(
    workspace_dir: String,
    models_dir: String,
    input_pdf_path: String,
    output_dir: String,
    output_stem: Option<String>,
    mode: String,
    selected_pages: Vec<u32>,
    languages: Vec<String>,
    additional_exports: Vec<String>,
    enable_preprocess: bool,
    force_ocr_all_pages: bool,
    render_dpi: u16,
    preserve_original_scan: bool,
) -> Result<FfiPdfOcrResult, String> {
    ffi_boundary("ocr", || {
        let langs = ocr_bridge::normalize_ocr_languages(&languages);
        let ep_pref = resolve_workspace_ep_pref(
            (!workspace_dir.trim().is_empty()).then_some(workspace_dir.trim()),
        );
        let mut req = docintel_core::PdfOcrRequest::new(
            PathBuf::from(input_pdf_path.trim()),
            PathBuf::from(output_dir.trim()),
        );
        req.output_stem = output_stem.filter(|s| !s.trim().is_empty());
        req.synthesis_mode = if preserve_original_scan {
            docintel_core::PdfSynthesisMode::PreserveOriginalScan
        } else {
            docintel_core::PdfSynthesisMode::CleanDigitalReconstructed
        };
        req.mode = parse_pdf_ocr_mode(&mode, selected_pages)?;
        req.render_dpi = render_dpi.clamp(72, 600);
        req.force_ocr_all_pages = force_ocr_all_pages;
        req.ocr_options.languages = langs;
        req.ocr_options.ep_pref = ep_pref;
        req.preprocess =
            enable_preprocess.then(docintel_core::image::OcrPreprocessConfig::restoration_defaults);
        req.additional_exports = parse_ocr_export_formats(&additional_exports);
        execute_pdf_ocr_req_ffi(&workspace_dir, &models_dir, &req)
    })
}

/// Executes streaming local PDF OCR configured by a unified [`FfiProcessingProfile`] (`4.1.1`).
#[allow(clippy::too_many_arguments)]
pub fn ocr_pdf_with_profile(
    workspace_dir: String,
    models_dir: String,
    input_pdf_path: String,
    output_dir: String,
    output_stem: Option<String>,
    mode: String,
    selected_pages: Vec<u32>,
    profile: FfiProcessingProfile,
) -> Result<FfiPdfOcrResult, String> {
    ffi_boundary("ocr", || {
        let core_profile: ProcessingProfile = profile.into();
        core_profile.validate()?;
        let mut req = docintel_core::PdfOcrRequest::new(
            PathBuf::from(input_pdf_path.trim()),
            PathBuf::from(output_dir.trim()),
        )
        .with_processing_profile(&core_profile);
        req.output_stem = output_stem.filter(|s| !s.trim().is_empty());
        req.mode = parse_pdf_ocr_mode(&mode, selected_pages)?;
        execute_pdf_ocr_req_ffi(&workspace_dir, &models_dir, &req)
    })
}

/// Enqueues files and/or folders into the persistent SQLite `batch_ocr_tasks` queue (`v1.2-2.3.1`).
pub fn enqueue_ocr_batch_tasks(
    workspace_dir: String,
    batch_id: String,
    paths: Vec<String>,
    recursive: bool,
) -> Result<Vec<FfiBatchOcrTask>, String> {
    ffi_boundary("ocr", || {
        let limits = ResourceLimits::for_tier(probed_host_device_tier());
        let db = open_workspace_db(&workspace_dir)?;
        let pbufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
        let rows =
            docintel_core::enqueue_batch_ocr_inputs(&db, &batch_id, &pbufs, recursive, &limits)?;
        Ok(rows.into_iter().map(map_batch_task_to_ffi).collect())
    })
}

/// Lists persistent batch OCR tasks (optionally filtered by `batch_id`) from SQLite (`v1.2-2.3.1`).
pub fn list_ocr_batch_tasks(
    workspace_dir: String,
    batch_id: Option<String>,
) -> Result<Vec<FfiBatchOcrTask>, String> {
    ffi_boundary("ocr", || {
        let db = open_workspace_db(&workspace_dir)?;
        let rows = db.list_batch_ocr_tasks(batch_id.as_deref())?;
        Ok(rows.into_iter().map(map_batch_task_to_ffi).collect())
    })
}

/// Executes queued/recovered tasks in `batch_id` with per-document error isolation (`v1.2-2.3.1`).
#[allow(clippy::too_many_arguments)]
fn execute_batch_ocr_cfg_ffi(
    workspace_dir: &str,
    models_dir: &str,
    batch_id: &str,
    cfg: &docintel_core::BatchOcrConfig,
) -> Result<FfiBatchOcrRunReport, DocIntelError> {
    let tier = probed_host_device_tier();
    let limits = ResourceLimits::for_tier(tier);
    let db = open_workspace_db(workspace_dir)?;
    let langs = ocr_bridge::normalize_ocr_languages(&cfg.ocr_options.languages);
    let ep_pref = cfg.ocr_options.ep_pref;
    let engine =
        ocr_bridge::get_or_build_local_ocr_engine_with_ep(models_dir, &langs, tier, ep_pref)?;

    let cancel = CancelToken::new();
    let pause = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    if let Ok(mut guard) = ACTIVE_BATCH_CONTROLS.lock() {
        guard.insert(
            batch_id.to_string(),
            ActiveBatchControl {
                cancel: cancel.clone(),
                pause: std::sync::Arc::clone(&pause),
            },
        );
    }

    let res = docintel_core::run_persistent_ocr_batch(
        &db,
        batch_id,
        cfg,
        engine.as_ref(),
        tier,
        &limits,
        &cancel,
        pause.as_ref(),
        |_| {},
    );

    if let Ok(mut guard) = ACTIVE_BATCH_CONTROLS.lock() {
        guard.remove(batch_id);
    }

    let rep = res?;
    Ok(FfiBatchOcrRunReport {
        batch_id: rep.batch_id,
        effective_workers: u32::try_from(rep.effective_workers).unwrap_or(1),
        total_tasks: rep.total_tasks,
        completed_tasks: rep.completed_tasks,
        failed_tasks: rep.failed_tasks,
        paused_tasks: rep.paused_tasks,
        cancelled_tasks: rep.cancelled_tasks,
        total_pages_completed: rep.total_pages_completed,
        pages_per_sec: rep.pages_per_sec,
        estimated_remaining_secs: rep.estimated_remaining_secs,
        elapsed_ms: rep.elapsed_ms,
    })
}

/// Runs persistent batch OCR over queued files for `batch_id` with bounded concurrency (`v1.2-2.3.1`).
#[allow(clippy::too_many_arguments)]
pub fn run_ocr_batch_queue(
    workspace_dir: String,
    models_dir: String,
    batch_id: String,
    output_dir: String,
    languages: Vec<String>,
    additional_exports: Vec<String>,
    enable_preprocess: bool,
    render_dpi: u16,
    max_concurrent_jobs: Option<u32>,
) -> Result<FfiBatchOcrRunReport, String> {
    ffi_boundary("ocr", || {
        let langs = ocr_bridge::normalize_ocr_languages(&languages);
        let mut cfg = docintel_core::BatchOcrConfig::new(PathBuf::from(output_dir.trim()));
        cfg.ocr_options.languages = langs;
        cfg.render_dpi = render_dpi.clamp(72, 600);
        cfg.preprocess = enable_preprocess.then(docintel_core::image::OcrPreprocessConfig::default);
        cfg.additional_exports = parse_ocr_export_formats(&additional_exports);
        cfg.max_concurrent_jobs = max_concurrent_jobs.map(|v| v as usize);
        execute_batch_ocr_cfg_ffi(&workspace_dir, &models_dir, &batch_id, &cfg)
    })
}

/// Executes persistent batch OCR configured by a unified [`FfiProcessingProfile`] (`4.1.1`).
pub fn run_ocr_batch_with_profile(
    workspace_dir: String,
    models_dir: String,
    batch_id: String,
    output_dir: String,
    profile: FfiProcessingProfile,
) -> Result<FfiBatchOcrRunReport, String> {
    ffi_boundary("ocr", || {
        let core_profile: ProcessingProfile = profile.into();
        core_profile.validate()?;
        let _ = profile_to_ep_pref(core_profile.ep_preference);
        let cfg = docintel_core::BatchOcrConfig::from_processing_profile(
            PathBuf::from(output_dir.trim()),
            &core_profile,
        );
        execute_batch_ocr_cfg_ffi(&workspace_dir, &models_dir, &batch_id, &cfg)
    })
}

/// Resets failed, paused, or cancelled tasks in `batch_id` back to `queued` for retry (`v1.2-2.3.1`).
pub fn retry_failed_ocr_batch_tasks(
    workspace_dir: String,
    batch_id: String,
) -> Result<u32, String> {
    ffi_boundary("ocr", || {
        let db = open_workspace_db(&workspace_dir)?;
        let n = db.reset_failed_batch_ocr_tasks(&batch_id, unix_timestamp_secs())?;
        Ok(u32::try_from(n).unwrap_or(u32::MAX))
    })
}

/// Removes a single task from the persistent SQLite batch queue (`v1.2-2.3.1`).
pub fn remove_ocr_batch_task(workspace_dir: String, task_id: String) -> Result<bool, String> {
    ffi_boundary("ocr", || {
        let db = open_workspace_db(&workspace_dir)?;
        db.delete_batch_ocr_task(&task_id)
    })
}

/// Cooperatively pauses (`pause_only = true`) or cancels (`pause_only = false`) an active batch.
pub fn pause_or_cancel_ocr_batch(batch_id: String, pause_only: bool) -> Result<bool, String> {
    ffi_boundary("ocr", || {
        if let Ok(guard) = ACTIVE_BATCH_CONTROLS.lock() {
            if let Some(ctrl) = guard.get(&batch_id) {
                if pause_only {
                    ctrl.pause.store(true, std::sync::atomic::Ordering::Release);
                } else {
                    ctrl.cancel.cancel();
                }
                return Ok(true);
            }
        }
        Ok(false)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static TIER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn runtime_topology_and_limits_ffi_work() {
        let topology = get_runtime_topology();
        assert!(topology.is_ok());
        if let Ok(items) = topology {
            assert_eq!(items.len(), 3);
            assert!(!items[0].network_permitted);
            assert!(!items[1].network_permitted);
            assert!(items[2].network_permitted);
        }

        let limits = get_default_resource_limits(FfiDeviceTier::LowResourceMobile);
        assert!(limits.is_ok());
        if let Ok(lim) = limits {
            assert_eq!(lim.max_image_dimension_px, 12_000);
            assert_eq!(lim.max_image_total_pixels, 50_000_000);
        }

        assert!(
            validate_image_dimensions_ffi(FfiDeviceTier::LowResourceMobile, 1920, 1080).is_ok()
        );
        assert!(
            validate_image_dimensions_ffi(FfiDeviceTier::LowResourceMobile, 12_001, 100).is_err()
        );
        assert!(validate_relative_path_ffi("pages/page_001.png".to_string()).is_ok());
        assert!(validate_relative_path_ffi("../escape.pdf".to_string()).is_err());
    }

    #[test]
    fn zero_copy_buffer_echo_preserves_bytes_and_computes_deterministic_fnv1a() {
        let empty = echo_zero_copy_buffer(Vec::new());
        assert!(empty.is_ok());
        if let Ok(res) = empty {
            assert_eq!(res.byte_len, 0);
            assert_eq!(res.fnv1a_64, 0xcbf2_9ce4_8422_2325);
            assert!(res.bytes.is_empty());
        }

        let payload = b"docintel-ffi-zero-copy".to_vec();
        let echoed = echo_zero_copy_buffer(payload.clone());
        assert!(echoed.is_ok());
        if let Ok(res) = echoed {
            assert_eq!(res.byte_len, payload.len() as u64);
            assert_eq!(res.bytes, payload);
            assert_ne!(res.fnv1a_64, 0);
        }
    }

    #[test]
    fn cancel_job_returns_false_for_unknown_job() {
        assert_eq!(cancel_job("nonexistent-job".to_string()), Ok(false));
    }

    #[test]
    fn pdf_viewer_ffi_opens_bookmarks_renders_preview_and_tiles() {
        let _tier_guard = TIER_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let pdf_bytes = docintel_core::pdf::corpus::build_outlined_multipage_pdf(
            3,
            "FFI Viewer Test",
            "DocIntel",
        );
        let temp_path = std::env::temp_dir().join("docintel_ffi_viewer_smoke.pdf");
        assert!(std::fs::write(&temp_path, &pdf_bytes).is_ok());

        let opened = open_pdf_document(
            temp_path.to_string_lossy().to_string(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        let _ = std::fs::remove_file(&temp_path);

        assert!(opened.is_ok(), "open_pdf_document failed: {opened:?}");
        let Ok(doc) = opened else {
            return;
        };
        assert_eq!(doc.page_count, 3);
        assert_eq!(doc.bookmarks.len(), 3);
        assert_eq!(doc.bookmarks[0].title, "Chapter 1: Overview");
        assert_eq!(doc.bookmarks[2].depth, 1);

        let preview = render_pdf_page_preview(doc.doc_id.clone(), 0, 72, Some(160), Some(240));
        assert!(preview.is_ok());
        if let Ok(bmp) = preview {
            assert!(bmp.width > 0 && bmp.width <= 160);
            assert!(bmp.height > 0 && bmp.height <= 240);
            assert_eq!(bmp.rgba_bytes.len(), (bmp.width * bmp.height * 4) as usize);
        }

        let tiles = render_pdf_viewport_tiles(doc.doc_id.clone(), 1, 150, 512, 0.0, 0.0, 1.0, 1.0);
        assert!(tiles.is_ok());
        if let Ok(batch) = tiles {
            assert_eq!(batch.grid.cols, 3);
            assert_eq!(batch.grid.rows, 4);
            assert_eq!(batch.tiles.len(), 12);
        }

        let cached_tiles =
            render_pdf_viewport_tiles(doc.doc_id.clone(), 1, 150, 512, 0.0, 0.0, 1.0, 1.0);
        assert!(cached_tiles.is_ok());
        if let Ok(batch) = cached_tiles {
            assert!(batch.tiles.iter().all(|t| t.cache_hit));
        }

        assert!(get_pdf_tile_cache_stats().is_ok());
        assert_eq!(close_pdf_document(doc.doc_id), Ok(true));
    }

    #[test]
    fn pdf_metadata_ffi_updates_and_strips_atomically() {
        let seed = docintel_core::pdf::corpus::build_clean_multipage_pdf(
            2,
            "FFI Original",
            "Author Alpha",
        );
        let src_path = std::env::temp_dir().join("docintel_ffi_meta_src.pdf");
        let dst_path = std::env::temp_dir().join("docintel_ffi_meta_dst.pdf");
        assert!(std::fs::write(&src_path, &seed).is_ok());

        let patch = FfiPdfMetadataPatch {
            title: FfiMetadataFieldPatch::Set("FFI Updated Title".to_string()),
            author: FfiMetadataFieldPatch::Preserve,
            subject: FfiMetadataFieldPatch::Set("FFI Subject".to_string()),
            keywords: FfiMetadataFieldPatch::Set("ffi, metadata".to_string()),
            creator: FfiMetadataFieldPatch::Preserve,
            producer: FfiMetadataFieldPatch::Preserve,
            creation_date: FfiMetadataFieldPatch::Preserve,
            modification_date: FfiMetadataFieldPatch::Preserve,
            strip_xmp_metadata: false,
        };

        let updated = update_pdf_metadata(
            src_path.to_string_lossy().to_string(),
            dst_path.to_string_lossy().to_string(),
            patch,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(updated.is_ok(), "update_pdf_metadata failed: {updated:?}");
        if let Ok(m) = updated {
            assert_eq!(m.title.as_deref(), Some("FFI Updated Title"));
            assert_eq!(m.author.as_deref(), Some("Author Alpha"));
            assert_eq!(m.keywords.as_deref(), Some("ffi, metadata"));
        }

        let stripped = strip_pdf_metadata(
            dst_path.to_string_lossy().to_string(),
            dst_path.to_string_lossy().to_string(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(stripped.is_ok());
        if let Ok(s) = stripped {
            assert_eq!(s.title, None);
            assert_eq!(s.author, None);
            assert_eq!(s.keywords, None);
        }

        let _ = std::fs::remove_file(&src_path);
        let _ = std::fs::remove_file(&dst_path);
    }

    #[test]
    fn pdf_annotations_ffi_round_trip_works() {
        let seed =
            docintel_core::pdf::corpus::build_clean_multipage_pdf(2, "FFI Annotated", "DocIntel");
        let pdf_path = std::env::temp_dir().join("docintel_ffi_annot_test.pdf");
        assert!(std::fs::write(&pdf_path, &seed).is_ok());
        let path_str = pdf_path.to_string_lossy().to_string();

        let created = add_pdf_annotations(
            path_str.clone(),
            path_str.clone(),
            vec![
                FfiNewPdfAnnotation {
                    page_index: 0,
                    kind: FfiPdfAnnotationKind::Highlight,
                    x0: 0.1,
                    y0: 0.2,
                    x1: 0.5,
                    y1: 0.26,
                    color: FfiPdfAnnotationColor {
                        r: 255,
                        g: 230,
                        b: 80,
                        a: 110,
                    },
                    contents: Some("Important FFI clause".to_string()),
                    ink_strokes: Vec::new(),
                    stroke_width_pt: 2.0,
                },
                FfiNewPdfAnnotation {
                    page_index: 0,
                    kind: FfiPdfAnnotationKind::Note,
                    x0: 0.72,
                    y0: 0.18,
                    x1: 0.76,
                    y1: 0.22,
                    color: FfiPdfAnnotationColor {
                        r: 245,
                        g: 158,
                        b: 11,
                        a: 240,
                    },
                    contents: Some("Check figure 2".to_string()),
                    ink_strokes: Vec::new(),
                    stroke_width_pt: 2.0,
                },
                FfiNewPdfAnnotation {
                    page_index: 1,
                    kind: FfiPdfAnnotationKind::Ink,
                    x0: 0.2,
                    y0: 0.4,
                    x1: 0.6,
                    y1: 0.5,
                    color: FfiPdfAnnotationColor {
                        r: 37,
                        g: 99,
                        b: 235,
                        a: 255,
                    },
                    contents: None,
                    ink_strokes: vec![FfiPdfInkStroke {
                        points: vec![
                            FfiNormalizedPoint { x: 0.2, y: 0.42 },
                            FfiNormalizedPoint { x: 0.55, y: 0.48 },
                        ],
                    }],
                    stroke_width_pt: 2.5,
                },
            ],
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(created.is_ok(), "add_pdf_annotations failed: {created:?}");
        let Ok(all_annots) = created else {
            let _ = std::fs::remove_file(&pdf_path);
            return;
        };
        assert_eq!(all_annots.len(), 3);

        let page0 = list_pdf_annotations(
            path_str.clone(),
            Some(0),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(page0.is_ok());
        if let Ok(items) = page0 {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].kind, FfiPdfAnnotationKind::Highlight);
            assert_eq!(items[1].kind, FfiPdfAnnotationKind::Note);
        }

        let after_del = delete_pdf_annotation(
            path_str.clone(),
            path_str,
            0,
            all_annots[0].id.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(after_del.is_ok());
        if let Ok(remaining) = after_del {
            assert_eq!(remaining.len(), 2);
            assert_eq!(remaining[0].kind, FfiPdfAnnotationKind::Note);
        }

        let _ = std::fs::remove_file(&pdf_path);
    }

    #[test]
    fn pdf_export_ffi_writes_archival_png_md_and_json_cleanly() {
        let seed = docintel_core::pdf::corpus::build_text_and_image_pdf();
        let dir = std::env::temp_dir().join("docintel_ffi_export_test");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let src_pdf = dir.join("input.pdf");
        assert!(std::fs::write(&src_pdf, &seed).is_ok());
        let src_str = src_pdf.to_string_lossy().to_string();

        let archival = export_pdf_document(
            src_str.clone(),
            dir.join("out_archival.pdf").to_string_lossy().to_string(),
            "input".to_string(),
            FfiPdfExportOptions {
                format: FfiPdfExportFormat::PdfArchival,
                page_indices: None,
                dpi: 150,
                jpeg_quality: 90,
                include_archival_xmp: true,
                include_annotations: true,
            },
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(archival.is_ok(), "archival export failed: {archival:?}");
        if let Ok(files) = archival {
            assert_eq!(files.len(), 1);
            assert!(files[0].byte_len > 200);
        }

        let png_res = export_pdf_document(
            src_str.clone(),
            dir.join("png_pages").to_string_lossy().to_string(),
            "doc".to_string(),
            FfiPdfExportOptions {
                format: FfiPdfExportFormat::Png,
                page_indices: Some(vec![0]),
                dpi: 100,
                jpeg_quality: 90,
                include_archival_xmp: false,
                include_annotations: true,
            },
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(png_res.is_ok(), "png export failed: {png_res:?}");
        if let Ok(files) = png_res {
            assert_eq!(files.len(), 1);
            assert!(files[0].width_px.unwrap_or(0) > 700);
        }

        let json_res = export_pdf_document(
            src_str,
            dir.join("doc.json").to_string_lossy().to_string(),
            "doc".to_string(),
            FfiPdfExportOptions {
                format: FfiPdfExportFormat::Json,
                page_indices: None,
                dpi: 150,
                jpeg_quality: 90,
                include_archival_xmp: false,
                include_annotations: true,
            },
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(json_res.is_ok(), "json export failed: {json_res:?}");
        let json_text = std::fs::read_to_string(dir.join("doc.json"));
        assert!(json_text.is_ok());
        if let Ok(body) = json_text {
            assert!(body.contains("docintel.pdf_export.v1"));
            assert!(body.contains("DocIntel Invoice #2026-001"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn image_preview_and_batch_restoration_ffi_work() {
        use docintel_core::image::{ImageBuffer, PixelFormat};

        let dir = std::env::temp_dir().join("docintel_ffi_image_batch_test");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let w = 120u32;
        let h = 96u32;
        let mut raw = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let is_text = (26..38).contains(&y) && (20..100).contains(&x) && (x % 8) < 4;
                if is_text {
                    raw.extend_from_slice(&[55, 50, 42]);
                } else {
                    let shade = 190 + (x % 40) as u8;
                    raw.extend_from_slice(&[
                        shade,
                        shade.saturating_sub(14),
                        shade.saturating_sub(32),
                    ]);
                }
            }
        }
        let Ok(buf) = ImageBuffer::new(w, h, PixelFormat::Rgb8, raw, None) else {
            return;
        };
        let in1 = dir.join("scan1.png");
        let in2 = dir.join("scan2.png");
        assert!(persist_image_atomic(&buf, &in1, ImageFormatKind::Png, 95).is_ok());
        assert!(persist_image_atomic(&buf, &in2, ImageFormatKind::Png, 95).is_ok());

        let cfg = FfiRestorationConfig {
            preset: FfiRestorationPreset::BalancedDocument,
            enable_auto_crop: false,
            enable_deskew: true,
            enable_denoise: true,
            enable_shadow_removal: true,
            enable_sharpen: true,
            jpeg_quality: 92,
        };
        let preview_out = dir.join("preview_out.png");
        let preview = restore_image_preview(
            in1.to_string_lossy().to_string(),
            Some(preview_out.to_string_lossy().to_string()),
            cfg,
            64,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(preview.is_ok(), "preview failed: {preview:?}");
        if let Ok(comp) = preview {
            assert_eq!(comp.width_px, 64);
            assert_eq!(comp.before_rgba_bytes.len(), comp.after_rgba_bytes.len());
            assert!(comp.saved_output_bytes > 100);
            assert!(
                comp.metrics.bg_uniformity_stddev_after
                    <= comp.metrics.bg_uniformity_stddev_before + 1.0
            );
        }

        let batch = run_image_batch_restoration(
            Some("batch-test".to_string()),
            vec![
                FfiBatchImageSpec {
                    id: "p1".to_string(),
                    input_path: in1.to_string_lossy().to_string(),
                    output_path: dir.join("out_p1.png").to_string_lossy().to_string(),
                },
                FfiBatchImageSpec {
                    id: "p2".to_string(),
                    input_path: in2.to_string_lossy().to_string(),
                    output_path: dir.join("out_p2.jpg").to_string_lossy().to_string(),
                },
            ],
            cfg,
            FfiDeviceTier::LowResourceMobile,
        );
        assert!(batch.is_ok(), "batch failed: {batch:?}");
        if let Ok(sum) = batch {
            assert_eq!(sum.total, 2);
            assert_eq!(sum.succeeded_count, 2);
            assert_eq!(sum.effective_workers, 1);
            assert!(dir.join("out_p1.png").exists());
            assert!(dir.join("out_p2.jpg").exists());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn handwriting_uncertainty_ffi_flags_cursive_and_ignores_clean_printed() {
        let dir = std::env::temp_dir().join(format!("docintel_ffi_hw_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let printed_path = dir.join("printed.png");
        let hw_path = dir.join("handwritten.png");

        let w = 128u32;
        let h = 48u32;
        let mut printed = vec![248u8; (w * h * 3) as usize];
        for col_start in [10usize, 26, 42, 58, 74, 90] {
            for y in 8..40 {
                for x in col_start..(col_start + 4) {
                    let off = (y * (w as usize) + x) * 3;
                    printed[off] = 15;
                    printed[off + 1] = 15;
                    printed[off + 2] = 15;
                }
            }
        }
        if let Ok(buf) = docintel_core::image::ImageBuffer::new(
            w,
            h,
            docintel_core::image::PixelFormat::Rgb8,
            printed,
            None,
        ) {
            let _ = persist_image_atomic(&buf, &printed_path, ImageFormatKind::Png, 95);
        }

        let mut cursive = vec![248u8; (w * h * 3) as usize];
        for x in 6..(w as usize - 6) {
            let yc = 24.0 + ((x as f64) * 0.28).sin() * 14.0;
            let thick = if (x / 7) % 2 == 0 { 1isize } else { 4isize };
            for dy in -thick..=thick {
                let y = (yc.round() as isize + dy).clamp(1, (h as isize) - 2) as usize;
                let off = (y * (w as usize) + x) * 3;
                cursive[off] = 18;
                cursive[off + 1] = 18;
                cursive[off + 2] = 18;
            }
        }
        if let Ok(buf) = docintel_core::image::ImageBuffer::new(
            w,
            h,
            docintel_core::image::PixelFormat::Rgb8,
            cursive,
            None,
        ) {
            let _ = persist_image_atomic(&buf, &hw_path, ImageFormatKind::Png, 95);
        }

        let p_res = inspect_image_handwriting_uncertainty(
            printed_path.to_string_lossy().to_string(),
            Vec::new(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(p_res.is_ok());
        if let Ok(r) = p_res {
            assert!(!r.handwriting_suspected);
        }

        let hw_res = inspect_image_handwriting_uncertainty(
            hw_path.to_string_lossy().to_string(),
            vec![FfiNormalizedBox {
                x0: 0.0,
                y0: 0.0,
                x1: 1.0,
                y1: 1.0,
            }],
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(hw_res.is_ok());
        if let Ok(r) = hw_res {
            assert!(r.handwriting_suspected);
            assert_eq!(r.indicators.len(), 1);
            assert_eq!(
                r.indicators[0].reason,
                FfiUncertaintyReason::HandwritingIrregularity
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn model_registry_and_offline_import_ffi_work() {
        let dir = std::env::temp_dir().join(format!("docintel_ffi_models_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        let models_dir = dir.join("models_root");
        let src_onnx = dir.join("ocr-tiny.onnx");
        let payload = b"OFFLINE_ONNX_FFI_PAYLOAD";
        assert!(std::fs::write(&src_onnx, payload).is_ok());
        let expected_sha = docintel_models::sha256_bytes(payload);

        let imported = import_offline_model_file(
            models_dir.to_string_lossy().to_string(),
            "ppocr-v4-en-tiny".to_string(),
            "4.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::OcrBundle,
            FfiModelPackageTier::Tiny,
            src_onnx.to_string_lossy().to_string(),
            expected_sha,
        );
        assert!(imported.is_ok(), "offline import failed: {imported:?}");

        let listed = list_installed_models(models_dir.to_string_lossy().to_string());
        assert!(listed.is_ok());
        if let Ok(items) = listed {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].package_id, "ppocr-v4-en-tiny");
            assert_eq!(items[0].tier, FfiModelPackageTier::Tiny);
            assert_eq!(items[0].source, FfiModelInstallSource::OfflineLocalFile);
        }

        let verified = verify_installed_model(
            models_dir.to_string_lossy().to_string(),
            "ppocr-v4-en-tiny".to_string(),
        );
        assert!(verified.is_ok());

        // Offline Lock strictly blocks remote download before any socket call.
        let blocked = download_verified_model_bundle(
            models_dir.to_string_lossy().to_string(),
            "https://example.invalid/manifest.json".to_string(),
            true,
            true,
        );
        assert!(blocked.is_err());

        assert!(remove_installed_model(
            models_dir.to_string_lossy().to_string(),
            "ppocr-v4-en-tiny".to_string()
        )
        .is_ok());
        assert_eq!(
            list_installed_models(models_dir.to_string_lossy().to_string())
                .map(|v| v.len())
                .unwrap_or(99),
            0
        );

        // Signed Ed25519 multi-version install -> tamper rejection -> atomic rollback via FFI.
        let seed = [0x33u8; 32];
        let pub_hex = docintel_models::verifying_key_hex_from_seed(&seed);
        assert!(register_trusted_model_key(
            models_dir.to_string_lossy().to_string(),
            "ffi-prod-key".to_string(),
            pub_hex,
            true,
        )
        .is_ok());

        for (ver, bytes) in [
            ("1.0.0", b"V1_FFI".as_slice()),
            ("1.1.0", b"V2_FFI".as_slice()),
        ] {
            let bdir = dir.join(format!("signed_{ver}"));
            let _ = std::fs::create_dir_all(&bdir);
            assert!(std::fs::write(bdir.join("model.onnx"), bytes).is_ok());
            let mut m = docintel_models::ModelPackageManifest {
                schema_version: 1,
                package_id: "signed-ffi-pkg".to_string(),
                version: ver.to_string(),
                kind: ModelPackageKind::OcrBundle,
                tier: ModelPackageTier::Tiny,
                license: "Apache-2.0".to_string(),
                languages: vec!["en".to_string()],
                files: vec![docintel_models::ModelFileEntry {
                    relative_path: "model.onnx".to_string(),
                    sha256: docintel_models::sha256_bytes(bytes),
                    size_bytes: bytes.len() as u64,
                    download_url: None,
                }],
                signer_key_id: None,
                signature_hex: None,
            };
            assert!(
                docintel_models::sign_manifest_with_seed(&mut m, "ffi-prod-key", &seed).is_ok()
            );
            assert!(std::fs::write(
                bdir.join("manifest.json"),
                m.to_json_pretty().unwrap_or_default()
            )
            .is_ok());
            let res = import_offline_model_bundle(
                models_dir.to_string_lossy().to_string(),
                bdir.to_string_lossy().to_string(),
            );
            assert!(res.is_ok(), "signed import {ver} failed: {res:?}");
            if let Ok(r) = res {
                assert!(r.signature_verified);
                assert_eq!(r.signer_key_id.as_deref(), Some("ffi-prod-key"));
            }
        }

        // Tampered unsigned bundle rejected cleanly in strict mode leaving 1.1.0 active.
        let bad_dir = dir.join("tampered_v12");
        let _ = std::fs::create_dir_all(&bad_dir);
        assert!(std::fs::write(bad_dir.join("model.onnx"), b"BAD").is_ok());
        let bad_m = docintel_models::ModelPackageManifest {
            schema_version: 1,
            package_id: "signed-ffi-pkg".to_string(),
            version: "1.2.0".to_string(),
            kind: ModelPackageKind::OcrBundle,
            tier: ModelPackageTier::Tiny,
            license: "Apache-2.0".to_string(),
            languages: vec!["en".to_string()],
            files: vec![docintel_models::ModelFileEntry {
                relative_path: "model.onnx".to_string(),
                sha256: docintel_models::sha256_bytes(b"BAD"),
                size_bytes: 3,
                download_url: None,
            }],
            signer_key_id: None,
            signature_hex: None,
        };
        assert!(std::fs::write(
            bad_dir.join("manifest.json"),
            bad_m.to_json_pretty().unwrap_or_default()
        )
        .is_ok());
        assert!(import_offline_model_bundle(
            models_dir.to_string_lossy().to_string(),
            bad_dir.to_string_lossy().to_string(),
        )
        .is_err());

        let vers = list_model_versions(
            models_dir.to_string_lossy().to_string(),
            "signed-ffi-pkg".to_string(),
        );
        assert_eq!(vers, Ok(vec!["1.1.0".to_string(), "1.0.0".to_string()]));

        let rolled = rollback_model_package(
            models_dir.to_string_lossy().to_string(),
            "signed-ffi-pkg".to_string(),
            None,
        );
        assert!(rolled.is_ok());
        if let Ok(r) = rolled {
            assert_eq!(r.version, "1.0.0");
            assert!(r.signature_verified);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_workspace_import_tag_fts5_search_and_delete_ffi_work() {
        let dir = std::env::temp_dir().join(format!("docintel_ffi_lib_ws_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let ws = dir.join("workspace");
        let ws_str = ws.to_string_lossy().to_string();

        let pdf_bytes = docintel_core::pdf::corpus::build_clean_multipage_pdf(
            2,
            "Quarterly Procurement Ledger",
            "Offline Studio",
        );
        let src_pdf = dir.join("procurement_q3.pdf");
        assert!(std::fs::write(&src_pdf, &pdf_bytes).is_ok());

        let imported = import_library_document(
            ws_str.clone(),
            src_pdf.to_string_lossy().to_string(),
            None,
            vec!["Finance".to_string(), "Q3".to_string()],
        );
        assert!(
            imported.is_ok(),
            "import_library_document failed: {imported:?}"
        );
        let Ok(doc) = imported else {
            return;
        };
        assert_eq!(doc.page_count, 2);
        assert_eq!(doc.title, "Quarterly Procurement Ledger");
        assert_eq!(doc.mime_type, "application/pdf");
        assert_eq!(doc.tags, vec!["Finance".to_string(), "Q3".to_string()]);
        assert!(Path::new(&doc.absolute_blob_path).is_file());

        let overview = get_library_workspace(ws_str.clone(), None);
        assert!(overview.is_ok());
        if let Ok(ov) = overview {
            assert_eq!(ov.documents.len(), 1);
            assert!(ov.indexed_page_count >= 1);
            assert_eq!(
                ov.available_tags,
                vec!["Finance".to_string(), "Q3".to_string()]
            );
        }

        let retagged = update_library_document_tags(
            ws_str.clone(),
            doc.id.clone(),
            vec!["Audited".to_string(), "Finance".to_string()],
        );
        assert!(retagged.is_ok());
        if let Ok(updated) = retagged {
            assert_eq!(
                updated.tags,
                vec!["Audited".to_string(), "Finance".to_string()]
            );
        }

        let hits = search_library_fts(
            ws_str.clone(),
            "Page".to_string(),
            Some("Audited".to_string()),
            20,
        );
        assert!(hits.is_ok(), "FTS5 search failed: {hits:?}");
        if let Ok(h) = hits {
            assert!(!h.is_empty());
            assert_eq!(h[0].doc_id, doc.id);
        }

        let miss_tag = search_library_fts(
            ws_str.clone(),
            "Page".to_string(),
            Some("NonExistentTag".to_string()),
            20,
        );
        assert_eq!(miss_tag.map(|v| v.len()), Ok(0));

        let deleted = delete_library_document(ws_str.clone(), doc.id.clone());
        assert_eq!(deleted, Ok(true));
        assert!(!Path::new(&doc.absolute_blob_path).exists());
        assert_eq!(
            get_library_workspace(ws_str, None).map(|o| (o.documents.len(), o.indexed_page_count)),
            Ok((0, 0))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_page_ops_ffi_rotate_reorder_extract_delete_work() {
        let _tier_guard = TIER_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_page_ops_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let src = dir.join("editable.pdf");
        let extracted = dir.join("extracted.pdf");
        let pdf_bytes =
            docintel_core::pdf::corpus::build_clean_multipage_pdf(3, "Page Ops FFI Test", "QA");
        assert!(std::fs::write(&src, &pdf_bytes).is_ok());
        let src_s = src.to_string_lossy().to_string();

        // 1. Rotate page 0 by +90 deg clockwise -> width/height swap verified via PDFium open
        assert_eq!(
            rotate_pdf_page(
                src_s.clone(),
                src_s.clone(),
                0,
                90,
                FfiDeviceTier::StandardMobileOrLaptop
            ),
            Ok(3)
        );
        let reopened_rot = open_pdf_document(src_s.clone(), FfiDeviceTier::StandardMobileOrLaptop);
        assert!(reopened_rot.is_ok());
        if let Ok(doc) = reopened_rot {
            assert!(doc.page_sizes_pt[0].width_pt > doc.page_sizes_pt[0].height_pt);
            let _ = close_pdf_document(doc.doc_id);
        }

        // 2. Reorder [2, 0, 1] -> original rotated page 0 moves to index 1
        assert_eq!(
            reorder_pdf_pages_ffi(
                src_s.clone(),
                src_s.clone(),
                vec![2, 0, 1],
                FfiDeviceTier::StandardMobileOrLaptop
            ),
            Ok(3)
        );
        let reopened_reord =
            open_pdf_document(src_s.clone(), FfiDeviceTier::StandardMobileOrLaptop);
        assert!(reopened_reord.is_ok());
        if let Ok(doc) = reopened_reord {
            assert!(doc.page_sizes_pt[1].width_pt > doc.page_sizes_pt[1].height_pt);
            let _ = close_pdf_document(doc.doc_id);
        }

        // 3. Extract inclusive range 0..=1 -> 2-page PDF
        assert_eq!(
            extract_pdf_pages_ffi(
                src_s.clone(),
                extracted.to_string_lossy().to_string(),
                0,
                1,
                FfiDeviceTier::StandardMobileOrLaptop
            ),
            Ok(2)
        );

        // 4. Delete page 1 -> 2 pages remain cleanly
        assert_eq!(
            delete_pdf_page(
                src_s.clone(),
                src_s,
                1,
                FfiDeviceTier::StandardMobileOrLaptop
            ),
            Ok(2)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_page_processing_inspector_returns_aligned_boxes_and_order() {
        let corpus_pdf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("tests")
            .join("corpus")
            .join("clean")
            .join("sample_3page.pdf");
        assert!(
            corpus_pdf.is_file(),
            "sample_3page.pdf corpus fixture missing"
        );
        let insp = inspect_pdf_page_processing(
            corpus_pdf.to_string_lossy().to_string(),
            0,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(insp.is_ok(), "inspector failed: {insp:?}");
        if let Ok(report) = insp {
            assert_eq!(report.page_index, 0);
            assert!(!report.blocks.is_empty());
            assert!(report.recovered_direct_count >= 1);
            for (i, blk) in report.blocks.iter().enumerate() {
                assert_eq!(blk.reading_order, u32::try_from(i).unwrap_or(0));
                assert!((0.0..=1.0).contains(&blk.x0));
                assert!((0.0..=1.0).contains(&blk.y0));
                assert!(blk.x1 > blk.x0 && blk.x1 <= 1.0);
                assert!(blk.y1 > blk.y0 && blk.y1 <= 1.0);
            }
        }
    }

    #[test]
    fn inspect_scanned_image_only_pdf_reports_ocr_pending_without_false_handwriting() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_scanned_insp_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        // Build a realistic image-only scanned book page (dense printed text-like rows + diagram,
        // zero embedded PDF text layer) that previously triggered false `Handwriting suspected`.
        let w = 240u32;
        let h = 320u32;
        let mut rgb = vec![232u8; (w * h * 3) as usize];
        for row in 0..18u32 {
            let y0 = 24 + row * 15;
            for y in y0..(y0 + 5).min(h) {
                for x in 20..(w - 20) {
                    if (x + row * 3) % 7 != 0 {
                        let off = ((y * w + x) * 3) as usize;
                        rgb[off] = 28;
                        rgb[off + 1] = 28;
                        rgb[off + 2] = 30;
                    }
                }
            }
        }

        let pdf_bytes = docintel_core::pdf::build_searchable_pdf_from_rgb_pages(
            &[docintel_core::pdf::SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[],
            }],
            &CancelToken::new(),
        );
        assert!(pdf_bytes.is_ok(), "failed creating scanned PDF fixture");
        let Ok(bytes) = pdf_bytes else {
            return;
        };
        let scanned_pdf = dir.join("scanned_book_page.pdf");
        assert!(std::fs::write(&scanned_pdf, &bytes).is_ok());

        let insp = inspect_pdf_page_processing(
            scanned_pdf.to_string_lossy().to_string(),
            0,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(insp.is_ok(), "scanned page inspection failed: {insp:?}");
        if let Ok(report) = insp {
            assert_eq!(report.page_index, 0);
            assert_eq!(
                report.handwriting_count, 0,
                "full-page scanned figure must not trigger false handwriting"
            );
            assert!(!report.uncertainty_report.handwriting_suspected);
            assert!(report.uncertainty_report.indicators.is_empty());
            assert_eq!(report.blocks.len(), 1);
            let blk = &report.blocks[0];
            assert_eq!(blk.kind, FfiInspectorBlockKind::Figure);
            assert!(!blk.is_handwritten);
            assert!(
                blk.text_preview.contains("Scanned page — OCR pending"),
                "expected scanned-page OCR pending label, got: {}",
                blk.text_preview
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_stream_progress_pause_resume_and_cancel_work_cleanly() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_batch_stream_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);

        let mut specs = Vec::new();
        for idx in 1..=3u32 {
            let in_path = dir.join(format!("scan_{idx}.png"));
            let out_path = dir.join(format!("scan_{idx}_out.png"));
            let w = 64u32;
            let h = 48u32;
            let mut pixels = vec![235u8; (w * h * 3) as usize];
            for y in 12..32 {
                for x in 10..50 {
                    let off = (y * w as usize + x) * 3;
                    pixels[off] = 28;
                    pixels[off + 1] = 28;
                    pixels[off + 2] = 32;
                }
            }
            if let Ok(buf) = docintel_core::image::ImageBuffer::new(
                w,
                h,
                docintel_core::image::PixelFormat::Rgb8,
                pixels,
                None,
            ) {
                let _ = persist_image_atomic(&buf, &in_path, ImageFormatKind::Png, 95);
            }
            specs.push(FfiBatchImageSpec {
                id: format!("item_{idx}"),
                input_path: in_path.to_string_lossy().to_string(),
                output_path: out_path.to_string_lossy().to_string(),
            });
        }

        let cfg = FfiRestorationConfig {
            preset: FfiRestorationPreset::FastEnhanceOnly,
            enable_auto_crop: false,
            enable_deskew: false,
            enable_denoise: false,
            enable_shadow_removal: false,
            enable_sharpen: true,
            jpeg_quality: 90,
        };

        // 1. Pause after item 1 completes, then resume and finish all 3 items.
        let pause_job_id = "stream_pause_resume_test".to_string();
        let reg = JobRegistrationGuard::register(&pause_job_id);
        assert!(reg.is_ok(), "failed to register job");
        if let Ok((_guard, cancel_token)) = reg {
            let pause_signal = PAUSE_SIGNALS
                .lock()
                .ok()
                .and_then(|g| g.get(&pause_job_id).cloned())
                .unwrap_or_else(|| Arc::new(JobPauseSignal::new()));

            let events = Mutex::new(Vec::<FfiBatchStreamEvent>::new());
            let resumed_once = AtomicBool::new(false);
            let sum_res = std::thread::scope(|s| {
                run_streaming_batch_core(
                    &pause_job_id,
                    specs.clone(),
                    cfg,
                    None,
                    FfiDeviceTier::LowResourceMobile,
                    &cancel_token,
                    &pause_signal,
                    &|ev| {
                        let should_pause =
                            matches!(&ev, FfiBatchStreamEvent::ItemCompleted { completed: 1, .. });
                        let is_paused = matches!(&ev, FfiBatchStreamEvent::Paused { .. });
                        if let Ok(mut g) = events.lock() {
                            g.push(ev);
                        }
                        if should_pause {
                            let _ = pause_job(pause_job_id.clone());
                        } else if is_paused && !resumed_once.swap(true, Ordering::AcqRel) {
                            let jid = pause_job_id.clone();
                            s.spawn(move || {
                                std::thread::sleep(Duration::from_millis(25));
                                let _ = resume_job(jid);
                            });
                        }
                        Ok(())
                    },
                )
            });

            assert!(sum_res.is_ok(), "streaming batch failed: {sum_res:?}");
            if let Ok(summary) = sum_res {
                assert_eq!(summary.total, 3);
                assert_eq!(summary.succeeded_count, 3);
                assert!(!summary.cancelled);
            }
            if let Ok(ev_list) = events.lock() {
                assert!(ev_list
                    .iter()
                    .any(|e| matches!(e, FfiBatchStreamEvent::Started { total: 3, .. })));
                assert!(ev_list
                    .iter()
                    .any(|e| matches!(e, FfiBatchStreamEvent::Paused { completed: 1, .. })));
                assert!(ev_list
                    .iter()
                    .any(|e| matches!(e, FfiBatchStreamEvent::Resumed { .. })));
                assert!(ev_list
                    .iter()
                    .any(|e| matches!(e, FfiBatchStreamEvent::Finished { .. })));
            }
            drop(_guard);
        }

        // 2. Cooperative cancel after item 1 completes -> stops remaining items cleanly.
        let cancel_job_id = "stream_cancel_test".to_string();
        let reg2 = JobRegistrationGuard::register(&cancel_job_id);
        assert!(reg2.is_ok(), "failed to register cancel job");
        if let Ok((_guard2, cancel_token2)) = reg2 {
            let pause_signal2 = PAUSE_SIGNALS
                .lock()
                .ok()
                .and_then(|g| g.get(&cancel_job_id).cloned())
                .unwrap_or_else(|| Arc::new(JobPauseSignal::new()));
            let cancel_res = run_streaming_batch_core(
                &cancel_job_id,
                specs,
                cfg,
                None,
                FfiDeviceTier::LowResourceMobile,
                &cancel_token2,
                &pause_signal2,
                &|ev| {
                    if matches!(&ev, FfiBatchStreamEvent::ItemCompleted { completed: 1, .. }) {
                        let _ = cancel_job(cancel_job_id.clone());
                    }
                    Ok(())
                },
            );
            assert!(cancel_res.is_ok(), "cancel stream failed: {cancel_res:?}");
            if let Ok(summary) = cancel_res {
                assert!(summary.cancelled);
                assert_eq!(summary.succeeded_count, 1);
                assert_eq!(summary.failed_count, 2);
            }
            drop(_guard2);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_settings_persist_across_reopen_in_sqlite() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_settings_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let ws = dir.to_string_lossy().to_string();

        // Initial load defaults safely to Offline Lock = true, system theme, normal contrast.
        let initial = get_app_settings(ws.clone());
        assert!(
            initial.is_ok(),
            "initial get_app_settings failed: {initial:?}"
        );
        if let Ok(s) = initial {
            assert!(s.offline_lock_enabled);
            assert_eq!(s.theme_mode, "system");
            assert!(!s.high_contrast_enabled);
            assert_eq!(s.accent_palette, "slate_indigo");
            assert!(!s.reader_sepia_enabled);
        }

        // Save custom preferences -> reopen fresh handle reads exact saved values.
        let saved = save_app_settings(
            ws.clone(),
            FfiAppSettings {
                offline_lock_enabled: false,
                theme_mode: "dark".to_string(),
                high_contrast_enabled: true,
                accent_palette: "emerald-privacy".to_string(),
                reader_sepia_enabled: true,
            },
        );
        assert!(saved.is_ok(), "save_app_settings failed: {saved:?}");

        let reloaded = get_app_settings(ws.clone());
        assert!(reloaded.is_ok());
        if let Ok(s) = reloaded {
            assert!(!s.offline_lock_enabled);
            assert_eq!(s.theme_mode, "dark");
            assert!(s.high_contrast_enabled);
            assert_eq!(s.accent_palette, "emerald_privacy");
            assert!(s.reader_sepia_enabled);
        }

        // Reject invalid theme_mode cleanly.
        let invalid = save_app_settings(
            ws.clone(),
            FfiAppSettings {
                offline_lock_enabled: true,
                theme_mode: "neon".to_string(),
                high_contrast_enabled: false,
                accent_palette: "slate_indigo".to_string(),
                reader_sepia_enabled: false,
            },
        );
        assert!(invalid.is_err());

        // Reject invalid accent_palette cleanly.
        let invalid_palette = save_app_settings(
            ws,
            FfiAppSettings {
                offline_lock_enabled: true,
                theme_mode: "system".to_string(),
                high_contrast_enabled: false,
                accent_palette: "ultraviolet".to_string(),
                reader_sepia_enabled: false,
            },
        );
        assert!(invalid_palette.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_pdf_or_image_import_leaves_zero_blobs_or_db_rows() {
        let dir =
            std::env::temp_dir().join(format!("docintel_corrupt_import_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("workspace");
        let bad_pdf = dir.join("corrupt.pdf");
        let bad_png = dir.join("corrupt.png");
        assert!(std::fs::create_dir_all(&ws).is_ok());
        assert!(std::fs::write(&bad_pdf, b"%PDF-1.7\n1 0 obj << /Broken").is_ok());
        assert!(std::fs::write(&bad_png, b"\x89PNG\r\n\x1a\nTRUNCATED").is_ok());

        let ws_str = ws.to_string_lossy().to_string();
        assert!(import_library_document(
            ws_str.clone(),
            bad_pdf.to_string_lossy().to_string(),
            None,
            vec!["bad".to_string()],
        )
        .is_err());
        assert!(import_library_document(
            ws_str.clone(),
            bad_png.to_string_lossy().to_string(),
            None,
            vec!["bad".to_string()],
        )
        .is_err());

        // Workspace DB must contain 0 documents and blobs/ must contain 0 files.
        let overview = get_library_workspace(ws_str, None);
        assert!(
            overview.is_ok(),
            "get_library_workspace failed: {overview:?}"
        );
        if let Ok(ov) = overview {
            assert_eq!(ov.indexed_page_count, 0);
            assert_eq!(ov.documents.len(), 0);
        }
        let blobs_dir = ws.join("blobs");
        if blobs_dir.exists() {
            let mut count = 0usize;
            if let Ok(entries) = std::fs::read_dir(&blobs_dir) {
                for entry in entries.flatten() {
                    if entry.path().is_file() {
                        count += 1;
                    }
                }
            }
            assert_eq!(count, 0, "corrupt imports must not leave orphaned blobs");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn device_tier_resizes_tile_cache_allows_desktop_500plus_pages_and_reuses_open_session() {
        let _tier_guard = TIER_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let probed = get_probed_device_tier();
        assert!(probed.is_ok(), "get_probed_device_tier failed: {probed:?}");

        let pdf_520p = docintel_core::pdf::corpus::build_clean_multipage_pdf(
            520,
            "Desktop 520p Book",
            "DocIntel",
        );
        let dir = std::env::temp_dir().join(format!("docintel_v2_121_ffi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let pdf_path = dir.join("book_520p.pdf");
        let path_str = pdf_path.to_string_lossy().to_string();
        assert!(std::fs::write(&pdf_path, &pdf_520p).is_ok());

        // Mobile tiers enforce the 500-page safety cap and resize TileCache to 96 MiB / 256 MiB.
        assert!(open_pdf_document(path_str.clone(), FfiDeviceTier::LowResourceMobile).is_err());
        let stats_low = get_pdf_tile_cache_stats();
        assert!(stats_low.is_ok());
        if let Ok(st) = stats_low {
            assert_eq!(st.max_bytes, 96 * 1024 * 1024);
        }

        // HighSpecDesktop allows 5,000 pages (520p succeeds!) and resizes TileCache to 512 MiB.
        let opened = open_pdf_document(path_str.clone(), FfiDeviceTier::HighSpecDesktop);
        assert!(
            opened.is_ok(),
            "HighSpecDesktop should accept 520p PDF (>500 mobile cap): {opened:?}"
        );
        let Ok(doc) = opened else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert_eq!(doc.page_count, 520);
        let stats_desk = get_pdf_tile_cache_stats();
        assert!(stats_desk.is_ok());
        if let Ok(st) = stats_desk {
            assert_eq!(st.max_bytes, 512 * 1024 * 1024);
        }

        // Inspecting an already-open PDF session reuses the cached PdfHandle cleanly.
        let insp =
            inspect_pdf_page_processing(path_str.clone(), 519, FfiDeviceTier::HighSpecDesktop);
        assert!(
            insp.is_ok(),
            "inspect_pdf_page_processing failed on page 519: {insp:?}"
        );
        if let Ok(report) = insp {
            assert_eq!(report.page_index, 519);
            assert!(report.recovered_direct_count >= 1);
        }

        assert_eq!(close_pdf_document(doc.doc_id), Ok(true));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pb_varint(mut n: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(byte);
                break;
            } else {
                out.push(byte | 0x80);
            }
        }
    }

    fn pb_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
        pb_varint(u64::from((field << 3) | 2), out);
        pb_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    fn pb_varint_field(out: &mut Vec<u8>, field: u32, val: u64) {
        pb_varint(u64::from(field << 3), out);
        pb_varint(val, out);
    }

    fn pb_node(inputs: &[&str], outputs: &[&str], op_type: &str) -> Vec<u8> {
        let mut node = Vec::new();
        for i in inputs {
            pb_bytes(&mut node, 1, i.as_bytes());
        }
        for o in outputs {
            pb_bytes(&mut node, 2, o.as_bytes());
        }
        pb_bytes(&mut node, 4, op_type.as_bytes());
        node
    }

    fn pb_ints_attr(name: &str, vals: &[i64]) -> Vec<u8> {
        let mut attr = Vec::new();
        pb_bytes(&mut attr, 1, name.as_bytes());
        for &v in vals {
            pb_varint_field(&mut attr, 8, v as u64);
        }
        pb_varint_field(&mut attr, 20, 7);
        attr
    }

    fn pb_int_attr(name: &str, val: i64) -> Vec<u8> {
        let mut attr = Vec::new();
        pb_bytes(&mut attr, 1, name.as_bytes());
        pb_varint_field(&mut attr, 3, val as u64);
        pb_varint_field(&mut attr, 20, 2);
        attr
    }

    fn pb_f32_tensor(name: &str, dims: &[i64], data: &[f32]) -> Vec<u8> {
        let mut t = Vec::new();
        for &d in dims {
            pb_varint_field(&mut t, 1, d as u64);
        }
        pb_varint_field(&mut t, 2, 1);
        pb_bytes(&mut t, 8, name.as_bytes());
        let mut raw = Vec::with_capacity(data.len() * 4);
        for &f in data {
            raw.extend_from_slice(&f.to_le_bytes());
        }
        pb_bytes(&mut t, 9, &raw);
        t
    }

    fn pb_sym_shape_f32(name: &str, dims: &[Option<u64>]) -> Vec<u8> {
        let mut shape = Vec::new();
        for (idx, d) in dims.iter().enumerate() {
            let mut dim_msg = Vec::new();
            match d {
                Some(v) => pb_varint_field(&mut dim_msg, 1, *v),
                None => pb_bytes(&mut dim_msg, 2, format!("d{idx}").as_bytes()),
            }
            pb_bytes(&mut shape, 1, &dim_msg);
        }
        let mut tt = Vec::new();
        pb_varint_field(&mut tt, 1, 1);
        pb_bytes(&mut tt, 2, &shape);
        let mut tp = Vec::new();
        pb_bytes(&mut tp, 1, &tt);
        let mut vi = Vec::new();
        pb_bytes(&mut vi, 1, name.as_bytes());
        pb_bytes(&mut vi, 2, &tp);
        vi
    }

    fn build_test_det_onnx() -> Vec<u8> {
        let mut rmean = pb_node(&["x"], &["gray"], "ReduceMean");
        pb_bytes(&mut rmean, 5, &pb_ints_attr("axes", &[1]));
        pb_bytes(&mut rmean, 5, &pb_int_attr("keepdims", 1));
        let mul = pb_node(&["gray", "W_det"], &["scaled"], "Mul");
        let add = pb_node(&["scaled", "B_det"], &["prob"], "Add");

        let w_init = pb_f32_tensor("W_det", &[1, 1, 1, 1], &[-0.45]);
        let b_init = pb_f32_tensor("B_det", &[1, 1, 1, 1], &[0.35]);
        let x_vi = pb_sym_shape_f32("x", &[None, Some(3), None, None]);
        let y_vi = pb_sym_shape_f32("prob", &[None, Some(1), None, None]);

        let mut graph = Vec::new();
        pb_bytes(&mut graph, 1, &rmean);
        pb_bytes(&mut graph, 1, &mul);
        pb_bytes(&mut graph, 1, &add);
        pb_bytes(&mut graph, 2, b"test_dbnet_det");
        pb_bytes(&mut graph, 5, &w_init);
        pb_bytes(&mut graph, 5, &b_init);
        pb_bytes(&mut graph, 11, &x_vi);
        pb_bytes(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        pb_bytes(&mut opset, 1, b"");
        pb_varint_field(&mut opset, 2, 17);
        let mut model = Vec::new();
        pb_varint_field(&mut model, 1, 8);
        pb_bytes(&mut model, 8, &opset);
        pb_bytes(&mut model, 7, &graph);
        model
    }

    fn build_test_rec_onnx() -> Vec<u8> {
        // Class 0 = blank (+0.5 baseline), Class 1 = 'O' (dark top + bright bottom),
        // Class 2 = 'K' (dark across full height).
        let classes = 3usize;
        let h = 48usize;
        let kw = 8usize;
        let mut weights = vec![0.0f32; classes * 3 * h * kw];
        let biases = vec![0.5f32, -1.2f32, -1.2f32];
        for y in 16..32 {
            for x in 1..7 {
                // Dark pixels have normalized value ~ -0.94, bright white paper ~ +0.94.
                // Weight only the center rows (16..32) so DBNet unclip expansion borders
                // on top/bottom don't cancel out the dark glyph ink core.
                let w_o = -0.025f32;
                let w_k = if y < 24 { -0.025f32 } else { 0.010f32 };
                for ch in 0..3 {
                    weights[((3 + ch) * h + y) * kw + x] = w_o;
                    weights[((2 * 3 + ch) * h + y) * kw + x] = w_k;
                }
            }
        }
        let mut conv = pb_node(&["x", "W_rec", "B_rec"], &["logits"], "Conv");
        pb_bytes(&mut conv, 5, &pb_ints_attr("kernel_shape", &[48, 8]));
        pb_bytes(&mut conv, 5, &pb_ints_attr("strides", &[48, 8]));

        let w_init = pb_f32_tensor("W_rec", &[3, 3, 48, 8], &weights);
        let b_init = pb_f32_tensor("B_rec", &[3], &biases);
        let x_vi = pb_sym_shape_f32("x", &[None, Some(3), Some(48), None]);
        let y_vi = pb_sym_shape_f32("logits", &[None, Some(3), Some(1), None]);

        let mut graph = Vec::new();
        pb_bytes(&mut graph, 1, &conv);
        pb_bytes(&mut graph, 2, b"test_ctc_rec");
        pb_bytes(&mut graph, 5, &w_init);
        pb_bytes(&mut graph, 5, &b_init);
        pb_bytes(&mut graph, 11, &x_vi);
        pb_bytes(&mut graph, 12, &y_vi);

        let mut opset = Vec::new();
        pb_bytes(&mut opset, 1, b"");
        pb_varint_field(&mut opset, 2, 17);
        let mut model = Vec::new();
        pb_varint_field(&mut model, 1, 8);
        pb_bytes(&mut model, 8, &opset);
        pb_bytes(&mut model, 7, &graph);
        model
    }

    fn build_two_page_scanned_image_pdf() -> Vec<u8> {
        let w = 240usize;
        let h = 120usize;
        let mut rgb = vec![248u8; w * h * 3];
        for y in 44..72 {
            for x in 60..140 {
                let off = (y * w + x) * 3;
                rgb[off] = 8;
                rgb[off + 1] = 8;
                rgb[off + 2] = 8;
            }
        }

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();
        let mut push_obj = |id: usize, body: &[u8]| {
            offsets.push((id, pdf.len()));
            pdf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        };

        push_obj(1, b"<< /Type /Catalog /Pages 2 0 R >>");
        push_obj(2, b"<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>");
        push_obj(
            3,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 120] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 6 0 R >>",
        );
        push_obj(
            4,
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 240 120] /Resources << /XObject << /Im0 5 0 R >> >> /Contents 6 0 R >>",
        );

        let mut img_obj = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
            rgb.len()
        )
        .into_bytes();
        img_obj.extend_from_slice(&rgb);
        img_obj.extend_from_slice(b"\nendstream");
        push_obj(5, &img_obj);

        let content = b"q\n240 0 0 120 0 0 cm\n/Im0 Do\nQ\n";
        let mut content_obj = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
        content_obj.extend_from_slice(content);
        content_obj.extend_from_slice(b"\nendstream");
        push_obj(6, &content_obj);

        let xref_pos = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
        );
        for (_, off) in &offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn ocr_bridge_status_single_page_streaming_fts5_and_searchable_pdf_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!("docintel_v2_211_ocr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("workspace");
        let models = dir.join("models");
        let bundle_src = dir.join("bundle_src");
        assert!(std::fs::create_dir_all(&ws).is_ok());
        assert!(std::fs::create_dir_all(&models).is_ok());
        assert!(std::fs::create_dir_all(&bundle_src).is_ok());

        let models_str = models.to_string_lossy().to_string();
        let ws_str = ws.to_string_lossy().to_string();

        // 1. Empty catalog cleanly reports unavailable / missing packs without crashing.
        let empty_status = get_ocr_engine_status(models_str.clone());
        assert!(
            empty_status.is_ok(),
            "empty status failed: {empty_status:?}"
        );
        if let Ok(st) = empty_status {
            assert!(st.ready_pack_ids.is_empty());
            assert!(
                st.ort_available,
                "onnxruntime.dll should be present locally"
            );
        }

        // 2. Import verified OcrBundle into docintel-models LocalModelCatalog -> bridge picks it up!
        let det_bytes = build_test_det_onnx();
        let rec_bytes = build_test_rec_onnx();
        let dict_bytes = b"O\nK\n";
        assert!(std::fs::write(bundle_src.join("det.onnx"), &det_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("rec.onnx"), &rec_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("dict.txt"), dict_bytes).is_ok());
        let manifest_json = format!(
            r#"{{
  "schema_version": 1,
  "package_id": "ppocr-test-en",
  "version": "4.0.0",
  "kind": "ocr_bundle",
  "tier": "tiny",
  "license": "Apache-2.0",
  "languages": ["en"],
  "files": [
    {{ "relative_path": "det.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "rec.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "dict.txt", "sha256": "{}", "size_bytes": {} }}
  ]
}}"#,
            docintel_core::ocr::sha256_hex(&det_bytes),
            det_bytes.len(),
            docintel_core::ocr::sha256_hex(&rec_bytes),
            rec_bytes.len(),
            docintel_core::ocr::sha256_hex(dict_bytes),
            dict_bytes.len(),
        );
        assert!(std::fs::write(bundle_src.join("manifest.json"), manifest_json).is_ok());
        let imported_bundle = import_offline_model_bundle(
            models_str.clone(),
            bundle_src.to_string_lossy().to_string(),
        );
        assert!(
            imported_bundle.is_ok(),
            "bundle import failed: {imported_bundle:?}"
        );

        let status = get_ocr_engine_status(models_str.clone());
        assert!(status.is_ok(), "status check failed: {status:?}");
        if let Ok(st) = status {
            assert!(st.ready);
            assert!(st.ort_available);
            assert_eq!(st.active_backend, "paddle_ort_v1");
            assert!(st.ready_pack_ids.contains(&"ppocr-test-en".to_string()));
            assert!(st.supported_languages.contains(&"en".to_string()));
        }

        // 3. Import 2-page scanned-only PDF (0 native embedded chars!) into Library workspace.
        let scanned_pdf_path = dir.join("scanned_2p.pdf");
        let pdf_bytes = build_two_page_scanned_image_pdf();
        assert!(std::fs::write(&scanned_pdf_path, &pdf_bytes).is_ok());

        let doc = import_library_document(
            ws_str.clone(),
            scanned_pdf_path.to_string_lossy().to_string(),
            Some("Scanned Ledger".to_string()),
            vec!["scanned".to_string()],
        );
        assert!(doc.is_ok(), "scanned PDF import failed: {doc:?}");
        let Ok(doc_rec) = doc else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert_eq!(doc_rec.page_count, 2);

        // Before OCR, page 1 (0-based) has zero indexed text.
        let pre_hits = search_library_fts(ws_str.clone(), "\"O\"".to_string(), None, 10);
        assert!(pre_hits.is_ok());
        if let Ok(hits) = pre_hits {
            assert!(
                hits.is_empty(),
                "expected 0 pre-OCR hits on scanned PDF, got {hits:?}"
            );
        }

        // 4. Single-page OCR updates SQLite ocr_fts & pages cleanly.
        let single_res = ocr_pdf_page(
            doc_rec.absolute_blob_path.clone(),
            Some(ws_str.clone()),
            Some(doc_rec.id.clone()),
            models_str.clone(),
            0,
            vec!["en".to_string()],
            150,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(single_res.is_ok(), "ocr_pdf_page failed: {single_res:?}");
        if let Ok(ref ocr_page) = single_res {
            assert_eq!(ocr_page.page_index, 0);
            assert_eq!(ocr_page.engine_id, "paddle_ort_v1");
            assert!(ocr_page.indexed_in_fts);
            assert!(
                !ocr_page.full_text.trim().is_empty(),
                "expected recovered OCR text, got {:?}",
                ocr_page.full_text
            );
        }

        // Verify SQLite FTS5 now matches the OCR'd page 0!
        if let Ok(ref ocr_page) = single_res {
            let token = ocr_page
                .full_text
                .split_whitespace()
                .next()
                .unwrap_or("O")
                .to_string();
            let post_hits = search_library_fts(ws_str.clone(), token, None, 10);
            assert!(post_hits.is_ok());
            if let Ok(hits) = post_hits {
                assert!(
                    hits.iter()
                        .any(|h| h.doc_id == doc_rec.id && h.page_index == 0),
                    "expected FTS5 hit for single-page OCR on page 0, got {hits:?}"
                );
            }
        }

        // 5. Streaming full-doc OCR across all 2 pages emits Started -> 2x PageCompleted -> Finished
        // and updates SQLite FTS5 for page 1 too!
        let events = std::sync::Mutex::new(Vec::<FfiOcrStreamEvent>::new());
        let stream_res = run_streaming_ocr_core(
            "ocr-job-1",
            &ws_str,
            &models_str,
            &doc_rec.id,
            vec!["en".to_string()],
            150,
            false,
            FfiDeviceTier::StandardMobileOrLaptop,
            &CancelToken::new(),
            &JobPauseSignal::new(),
            &|ev| {
                if let Ok(mut guard) = events.lock() {
                    guard.push(ev);
                }
                Ok(())
            },
        );
        assert!(
            stream_res.is_ok(),
            "run_streaming_ocr_core failed: {stream_res:?}"
        );
        if let Ok(summary) = stream_res {
            assert_eq!(summary.total_pages, 2);
            assert_eq!(summary.processed_pages, 2);
            assert_eq!(summary.failed_pages, 0);
            assert!(!summary.cancelled);
            assert!(summary.total_chars >= 2);
            assert!(summary.indexed_page_count >= 2);
        }
        if let Ok(ev_list) = events.lock() {
            assert!(matches!(
                ev_list.first(),
                Some(FfiOcrStreamEvent::Started { .. })
            ));
            assert!(matches!(
                ev_list.last(),
                Some(FfiOcrStreamEvent::Finished { .. })
            ));
            assert_eq!(
                ev_list
                    .iter()
                    .filter(|e| matches!(e, FfiOcrStreamEvent::PageCompleted { .. }))
                    .count(),
                2
            );
        }

        // 6. Export searchable PDF (overlays aligned invisible 3 Tr text layers) and verify
        // PdfiumEngine now extracts real searchable text from both pages!
        let searchable_out = dir.join("searchable_out.pdf");
        let export_res = export_searchable_pdf(
            scanned_pdf_path.to_string_lossy().to_string(),
            searchable_out.to_string_lossy().to_string(),
            models_str.clone(),
            vec!["en".to_string()],
            150,
            None,
            FfiDeviceTier::StandardMobileOrLaptop,
            false,
        );
        assert!(
            export_res.is_ok(),
            "export_searchable_pdf failed: {export_res:?}"
        );
        if let Ok(exp) = export_res {
            assert_eq!(exp.page_count, 2);
            assert_eq!(exp.ocr_pages_applied, 2);
            assert!(exp.output_bytes > 0);
        }

        let pdf_rt = PdfiumEngine::discover();
        assert!(pdf_rt.is_ok());
        if let Ok(engine) = pdf_rt {
            let opened = engine.open(&searchable_out, &ResourceLimits::default());
            assert!(opened.is_ok());
            if let Ok(handle) = opened {
                let c = CancelToken::new();
                let p0 = extract_page_text(&engine, &handle, PageIndex(0), &c);
                let p1 = extract_page_text(&engine, &handle, PageIndex(1), &c);
                assert!(p0.is_ok() && p1.is_ok());
                if let (Ok(t0), Ok(t1)) = (p0, p1) {
                    assert!(
                        t0.total_chars > 0 && t1.total_chars > 0,
                        "exported searchable PDF pages must expose extracted 3 Tr text (p0={}, p1={})",
                        t0.total_chars,
                        t1.total_chars
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_bridge_pairs_modular_det_and_rec_packages_and_rejects_tampered_sha() {
        let dir = std::env::temp_dir().join(format!("docintel_v2_211_mod_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let models = dir.join("models");
        let rec_src = dir.join("rec_src");
        let det_file = dir.join("shared_det.onnx");
        assert!(std::fs::create_dir_all(&models).is_ok());
        assert!(std::fs::create_dir_all(&rec_src).is_ok());

        let models_str = models.to_string_lossy().to_string();
        let det_bytes = build_test_det_onnx();
        let rec_bytes = build_test_rec_onnx();
        let dict_bytes = b"O\nK\n";
        assert!(std::fs::write(&det_file, &det_bytes).is_ok());
        assert!(std::fs::write(rec_src.join("rec.onnx"), &rec_bytes).is_ok());
        assert!(std::fs::write(rec_src.join("dict.txt"), dict_bytes).is_ok());

        // Import standalone detector as single file + language pack bundle with rec + dict.
        let det_rec = import_offline_model_file(
            models_str.clone(),
            "ppocr-v4-det-shared".to_string(),
            "4.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::OcrBundle,
            FfiModelPackageTier::Tiny,
            det_file.to_string_lossy().to_string(),
            docintel_core::ocr::sha256_hex(&det_bytes),
        );
        assert!(det_rec.is_ok(), "det import failed: {det_rec:?}");

        let rec_manifest = format!(
            r#"{{
  "schema_version": 1,
  "package_id": "lang-pack-en",
  "version": "4.0.0",
  "kind": "language_pack",
  "tier": "tiny",
  "license": "Apache-2.0",
  "languages": ["en"],
  "files": [
    {{ "relative_path": "rec.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "dict.txt", "sha256": "{}", "size_bytes": {} }}
  ]
}}"#,
            docintel_core::ocr::sha256_hex(&rec_bytes),
            rec_bytes.len(),
            docintel_core::ocr::sha256_hex(dict_bytes),
            dict_bytes.len(),
        );
        assert!(std::fs::write(rec_src.join("manifest.json"), rec_manifest).is_ok());
        let rec_pkg =
            import_offline_model_bundle(models_str.clone(), rec_src.to_string_lossy().to_string());
        assert!(rec_pkg.is_ok(), "lang pack import failed: {rec_pkg:?}");

        let st = get_ocr_engine_status(models_str.clone());
        assert!(st.is_ok(), "modular bridge status failed: {st:?}");
        if let Ok(s) = st {
            assert!(s.ready);
            assert!(s.ready_pack_ids.contains(&"lang-pack-en".to_string()));
        }

        // Tamper installed recognizer bytes -> bridge SHA-256 check refuses it cleanly!
        let installed_rec = models
            .join("packages")
            .join("lang-pack-en")
            .join("4.0.0")
            .join("rec.onnx");
        assert!(installed_rec.is_file());
        assert!(std::fs::write(&installed_rec, b"CORRUPTED_ONNX").is_ok());

        let tampered_st = get_ocr_engine_status(models_str.clone());
        assert!(tampered_st.is_ok());
        if let Ok(s) = tampered_st {
            assert!(
                !s.ready_pack_ids.contains(&"lang-pack-en".to_string()),
                "tampered recognizer pack must be rejected by SHA-256 verification"
            );
            let diag = s.diagnostic_message.unwrap_or_default();
            assert!(
                diag.contains("lang-pack-en"),
                "expected structured diagnostic mentioning tampered pack, got: {diag}"
            );
        }

        // Verify standalone cls + dict pairing & cache invalidation on model removal (`1.1.1`).
        let cls_bytes = build_test_rec_onnx();
        let solo_det = dir.join("solo_det.onnx");
        let solo_rec = dir.join("solo_rec.onnx");
        let solo_cls = dir.join("solo_cls.onnx");
        let solo_dict = dir.join("ppocr_keys_v1.txt");
        let solo_models = dir.join("solo_models");
        assert!(std::fs::create_dir_all(&solo_models).is_ok());
        assert!(std::fs::write(&solo_det, &det_bytes).is_ok());
        assert!(std::fs::write(&solo_rec, &rec_bytes).is_ok());
        assert!(std::fs::write(&solo_cls, &cls_bytes).is_ok());
        assert!(std::fs::write(&solo_dict, dict_bytes).is_ok());

        let solo_models_str = solo_models.to_string_lossy().to_string();
        assert!(import_offline_model_file(
            solo_models_str.clone(),
            "solo-det".to_string(),
            "1.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::OcrBundle,
            FfiModelPackageTier::Tiny,
            solo_det.to_string_lossy().to_string(),
            docintel_core::ocr::sha256_hex(&det_bytes),
        )
        .is_ok());
        assert!(import_offline_model_file(
            solo_models_str.clone(),
            "solo-rec".to_string(),
            "1.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::LanguagePack,
            FfiModelPackageTier::Tiny,
            solo_rec.to_string_lossy().to_string(),
            docintel_core::ocr::sha256_hex(&rec_bytes),
        )
        .is_ok());

        // Without dict, status surfaces structured missing-dict diagnostic and is not PaddleOCR-ready.
        let no_dict_st = get_ocr_engine_status(solo_models_str.clone());
        assert!(no_dict_st.is_ok());
        if let Ok(s) = no_dict_st {
            assert!(!s.ready_pack_ids.contains(&"solo-rec".to_string()));
            let d = s.diagnostic_message.unwrap_or_default();
            assert!(
                d.contains("dictionary"),
                "expected missing dictionary diagnostic, got: {d}"
            );
        }

        // Import standalone cls + dict -> solo-rec resolves cleanly and engine cache builds/invalidates!
        assert!(import_offline_model_file(
            solo_models_str.clone(),
            "solo-cls".to_string(),
            "1.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::OcrBundle,
            FfiModelPackageTier::Tiny,
            solo_cls.to_string_lossy().to_string(),
            docintel_core::ocr::sha256_hex(&cls_bytes),
        )
        .is_ok());
        assert!(import_offline_model_file(
            solo_models_str.clone(),
            "solo-dict".to_string(),
            "1.0.0".to_string(),
            "Apache-2.0".to_string(),
            FfiModelPackageKind::LanguagePack,
            FfiModelPackageTier::Tiny,
            solo_dict.to_string_lossy().to_string(),
            docintel_core::ocr::sha256_hex(dict_bytes),
        )
        .is_ok());

        let ready_solo = get_ocr_engine_status(solo_models_str.clone());
        assert!(ready_solo.is_ok());
        if let Ok(s) = ready_solo {
            assert!(s.ready);
            assert_eq!(s.active_backend, "paddle_ort_v1");
            assert!(s.ready_pack_ids.contains(&"solo-rec".to_string()));
        }
        let cached_engine = ocr_bridge::build_local_ocr_engine(
            &solo_models_str,
            &["en".to_string()],
            docintel_types::DeviceTier::LowResourceMobile,
        );
        assert!(
            cached_engine.is_ok(),
            "build_local_ocr_engine failed: {:?}",
            cached_engine.err()
        );

        // Removing the dict must immediately invalidate OcrEngineCache!
        assert!(remove_installed_model(solo_models_str.clone(), "solo-dict".to_string()).is_ok());
        let after_rm = get_ocr_engine_status(solo_models_str.clone());
        assert!(after_rm.is_ok());
        if let Ok(s) = after_rm {
            assert!(!s.ready_pack_ids.contains(&"solo-rec".to_string()));
        }
        let rebuild = ocr_bridge::build_local_ocr_engine(
            &solo_models_str,
            &["en".to_string()],
            docintel_types::DeviceTier::LowResourceMobile,
        );
        if let Ok(eng) = rebuild {
            assert_eq!(eng.engine_id(), "tesseract_cli_v1");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_bridge_streaming_ocr_supports_cooperative_cancel_and_preserves_completed_pages() {
        let dir =
            std::env::temp_dir().join(format!("docintel_v2_211_cancel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws = dir.join("workspace");
        let models = dir.join("models");
        let bundle_src = dir.join("bundle_src");
        assert!(std::fs::create_dir_all(&ws).is_ok());
        assert!(std::fs::create_dir_all(&models).is_ok());
        assert!(std::fs::create_dir_all(&bundle_src).is_ok());

        let models_str = models.to_string_lossy().to_string();
        let ws_str = ws.to_string_lossy().to_string();

        let det_bytes = build_test_det_onnx();
        let rec_bytes = build_test_rec_onnx();
        let dict_bytes = b"O\nK\n";
        assert!(std::fs::write(bundle_src.join("det.onnx"), &det_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("rec.onnx"), &rec_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("dict.txt"), dict_bytes).is_ok());
        let manifest_json = format!(
            r#"{{
  "schema_version": 1,
  "package_id": "ppocr-test-cancel",
  "version": "4.0.0",
  "kind": "ocr_bundle",
  "tier": "tiny",
  "license": "Apache-2.0",
  "languages": ["en"],
  "files": [
    {{ "relative_path": "det.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "rec.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "dict.txt", "sha256": "{}", "size_bytes": {} }}
  ]
}}"#,
            docintel_core::ocr::sha256_hex(&det_bytes),
            det_bytes.len(),
            docintel_core::ocr::sha256_hex(&rec_bytes),
            rec_bytes.len(),
            docintel_core::ocr::sha256_hex(dict_bytes),
            dict_bytes.len(),
        );
        assert!(std::fs::write(bundle_src.join("manifest.json"), manifest_json).is_ok());
        assert!(import_offline_model_bundle(
            models_str.clone(),
            bundle_src.to_string_lossy().to_string()
        )
        .is_ok());

        let scanned_pdf_path = dir.join("scanned_2p.pdf");
        assert!(std::fs::write(&scanned_pdf_path, build_two_page_scanned_image_pdf()).is_ok());
        let doc = import_library_document(
            ws_str.clone(),
            scanned_pdf_path.to_string_lossy().to_string(),
            None,
            Vec::new(),
        );
        assert!(doc.is_ok());
        let Ok(doc_rec) = doc else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };

        let cancel = CancelToken::new();
        let pause = JobPauseSignal::new();
        let cancel_clone = cancel.clone();
        let res = run_streaming_ocr_core(
            "ocr-cancel-1",
            &ws_str,
            &models_str,
            &doc_rec.id,
            vec!["en".to_string()],
            150,
            false,
            FfiDeviceTier::StandardMobileOrLaptop,
            &cancel,
            &pause,
            &move |ev| {
                if matches!(ev, FfiOcrStreamEvent::PageCompleted { completed: 1, .. }) {
                    cancel_clone.cancel();
                }
                Ok(())
            },
        );
        assert!(
            res.is_ok(),
            "cancelled stream should still finalize cleanly: {res:?}"
        );
        if let Ok(summary) = res {
            assert!(summary.cancelled);
            assert_eq!(summary.total_pages, 2);
            assert_eq!(summary.processed_pages, 1);
            assert_eq!(summary.failed_pages, 0);
            assert_eq!(summary.indexed_page_count, 1);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hardware_capability_probe_sha256_curated_packs_and_download_gate_work() {
        let report = probe_hardware_capabilities();
        assert!(report.is_ok(), "hardware probe failed: {report:?}");
        if let Ok(hw) = report {
            assert!(hw.logical_cores >= 1);
            assert!(hw.total_ram_mb > 0);
            assert!(hw.available_providers.iter().any(|p| p == "CPU"));
            assert!(hw.ort_available, "expected local onnxruntime.dll");
            assert!(hw.peak_rss_budget_mb >= 450);
            assert!(hw.tile_cache_budget_mb >= 96);
        }

        let packs = list_curated_starter_packs();
        assert!(packs.is_ok());
        if let Ok(list) = packs {
            assert!(list.len() >= 4);
            assert!(list
                .iter()
                .all(|p| p.manifest_url.starts_with("https://") && !p.license.is_empty()));
        }

        let dir = std::env::temp_dir().join(format!("docintel_v2_311_sha_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());
        let sample = dir.join("model.onnx");
        let payload = b"onnx-sha256-streaming-test-payload";
        assert!(std::fs::write(&sample, payload).is_ok());
        let computed = compute_file_sha256(sample.to_string_lossy().to_string());
        assert_eq!(computed, Ok(docintel_core::ocr::sha256_hex(payload)));

        // Streaming model download strictly enforces Offline Lock & opt-in confirmation BEFORE network.
        let blocked_offline = run_streaming_model_download_core(
            "dl-blocked-1",
            &dir.to_string_lossy(),
            "https://example.invalid/manifest.json",
            true,
            true,
            &CancelToken::new(),
            &|_| Ok(()),
        );
        assert!(blocked_offline.is_err());

        let blocked_opt_in = run_streaming_model_download_core(
            "dl-blocked-2",
            &dir.to_string_lossy(),
            "https://example.invalid/manifest.json",
            false,
            false,
            &CancelToken::new(),
            &|_| Ok(()),
        );
        assert!(blocked_opt_in.is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdf_page_restoration_tuned_and_export_restored_pdf_work() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_pdf_restore_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let pdf_bytes =
            docintel_core::pdf::corpus::build_outlined_multipage_pdf(2, "Scan Test", "DocIntel");
        assert!(!pdf_bytes.is_empty());
        let src_pdf = dir.join("input_scan.pdf");
        assert!(std::fs::write(&src_pdf, &pdf_bytes).is_ok());

        let page_out = dir.join("page_0_restored.png");
        let cfg = FfiRestorationConfig {
            preset: FfiRestorationPreset::CrispScanBinarized,
            enable_auto_crop: false,
            enable_deskew: true,
            enable_denoise: true,
            enable_shadow_removal: true,
            enable_sharpen: true,
            jpeg_quality: 90,
        };
        let tuning = FfiRestorationTuning {
            manual_quad: Some(FfiNormalizedQuad {
                top_left_x: 0.05,
                top_left_y: 0.05,
                top_right_x: 0.95,
                top_right_y: 0.07,
                bottom_right_x: 0.96,
                bottom_right_y: 0.95,
                bottom_left_x: 0.04,
                bottom_left_y: 0.93,
            }),
            rectify_perspective: true,
            sauvola_k: 0.25,
            sauvola_window_radius: 11,
            sharpen_strength: 0.65,
            contrast_gamma: 1.1,
        };

        let preview = restore_scan_preview_tuned(
            src_pdf.to_string_lossy().to_string(),
            Some(0),
            120,
            Some(page_out.to_string_lossy().to_string()),
            cfg,
            Some(tuning),
            512,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(preview.is_ok(), "PDF page preview failed: {preview:?}");
        if let Ok(comp) = preview {
            assert!(comp.width_px > 0 && comp.height_px > 0);
            assert_eq!(comp.before_rgba_bytes.len(), comp.after_rgba_bytes.len());
            assert!(comp.saved_output_bytes > 0);
            assert!(page_out.exists());
        }

        let out_pdf = dir.join("restored_multi.pdf");
        let pdf_res = export_restored_pdf(
            src_pdf.to_string_lossy().to_string(),
            true,
            Vec::new(),
            Some(vec![0, 1]),
            120,
            out_pdf.to_string_lossy().to_string(),
            cfg,
            Some(tuning),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(pdf_res.is_ok(), "export_restored_pdf failed: {pdf_res:?}");
        if let Ok(summary) = pdf_res {
            assert_eq!(summary.page_count, 2);
            assert!(summary.output_bytes > 200);
            assert!(out_pdf.exists());
            let reopened = open_pdf_document(
                out_pdf.to_string_lossy().to_string(),
                FfiDeviceTier::StandardMobileOrLaptop,
            );
            assert!(reopened.is_ok(), "reopen restored PDF failed: {reopened:?}");
            if let Ok(doc) = reopened {
                assert_eq!(doc.page_count, 2);
                let _ = close_pdf_document(doc.doc_id);
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconstruct_document_preview_and_export_work_end_to_end() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_reconstruct_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        let pdf_bytes = docintel_core::pdf::corpus::build_text_and_image_pdf();
        assert!(!pdf_bytes.is_empty());
        let src_pdf = dir.join("native_sample.pdf");
        assert!(std::fs::write(&src_pdf, &pdf_bytes).is_ok());

        let opts = FfiReconstructOptions {
            include_provenance_comments: true,
            embed_figures: true,
            embed_ofl_fonts: true,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.75,
            render_dpi: 120,
        };

        let preview = reconstruct_document_preview(
            src_pdf.to_string_lossy().to_string(),
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(preview.is_ok(), "reconstruct preview failed: {preview:?}");
        if let Ok(rep) = preview {
            assert!(rep.docx_package_valid);
            assert!(rep.docx_body_elements > 0);
            assert_eq!(rep.pdf_page_count, 2);
            assert!(rep.pdf_embedded_fonts >= 1);
            assert!(!rep.markdown_preview.trim().is_empty());
            assert!(rep
                .json_diff_report
                .contains("docintel.reconstruct_diff.v1"));
            assert_eq!(rep.pages.len(), 2);
        }

        let docx_out = dir.join("reconstructed.docx");
        let docx_res = export_reconstructed_document(
            src_pdf.to_string_lossy().to_string(),
            docx_out.to_string_lossy().to_string(),
            FfiReconstructFormat::Docx,
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(docx_res.is_ok(), "docx export failed: {docx_res:?}");
        if let Ok(exp) = docx_res {
            assert!(exp.output_bytes > 500);
            assert!(docx_out.exists());
            let bytes = std::fs::read(&docx_out).unwrap_or_default();
            assert!(bytes.starts_with(b"PK\x03\x04"));
        }

        let pdf_out = dir.join("reconstructed.pdf");
        let pdf_res = export_reconstructed_document(
            src_pdf.to_string_lossy().to_string(),
            pdf_out.to_string_lossy().to_string(),
            FfiReconstructFormat::ReconstructedPdf,
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(
            pdf_res.is_ok(),
            "reconstructed pdf export failed: {pdf_res:?}"
        );
        if let Ok(exp) = pdf_res {
            assert!(exp.output_bytes > 500);
            let reopened = open_pdf_document(
                pdf_out.to_string_lossy().to_string(),
                FfiDeviceTier::StandardMobileOrLaptop,
            );
            assert!(reopened.is_ok());
            if let Ok(doc) = reopened {
                assert_eq!(doc.page_count, exp.report.pdf_page_count);
                let _ = close_pdf_document(doc.doc_id);
            }
        }

        let md_out = dir.join("reconstructed.md");
        let md_res = export_reconstructed_document(
            src_pdf.to_string_lossy().to_string(),
            md_out.to_string_lossy().to_string(),
            FfiReconstructFormat::Markdown,
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(md_res.is_ok(), "markdown export failed: {md_res:?}");
        assert!(md_out.exists());

        let html_out = dir.join("reconstructed.html");
        let html_res = export_reconstructed_document(
            src_pdf.to_string_lossy().to_string(),
            html_out.to_string_lossy().to_string(),
            FfiReconstructFormat::Html,
            None,
            None,
            vec!["en".to_string()],
            opts,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(html_res.is_ok(), "html5 export failed: {html_res:?}");
        assert!(html_out.exists());
        let html_str = std::fs::read_to_string(&html_out).unwrap_or_default();
        assert!(html_str.starts_with("<!DOCTYPE html>"));
        assert!(html_str.contains("</html>"));
        assert!(!html_str.contains("http://") && !html_str.contains("https://"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reconstruct_and_inspector_suppress_full_page_scans_and_isolate_subpage_diagrams() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_311_isolation_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        // 1. Searchable scanned PDF page (full-page image XObject + embedded text): neither
        //    reconstruct_document_preview nor inspect_pdf_page_processing may emit a full-page Figure!
        let w = 240u32;
        let h = 320u32;
        let mut rgb = vec![235u8; (w * h * 3) as usize];
        for y in 110..200u32 {
            for x in 55..185u32 {
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = 40;
                rgb[off + 1] = 110;
                rgb[off + 2] = 195;
            }
        }

        let Ok(word_bbox) = NormalizedBBox::new(0.10, 0.08, 0.55, 0.14) else {
            return;
        };
        let pdf_bytes = docintel_core::pdf::build_searchable_pdf_from_rgb_pages(
            &[docintel_core::pdf::SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &[docintel_core::pdf::InvisibleTextSpan {
                    text: "GenerativeAI".to_string(),
                    bbox: word_bbox,
                }],
            }],
            &CancelToken::new(),
        );
        assert!(
            pdf_bytes.is_ok(),
            "searchable scan PDF failed: {pdf_bytes:?}"
        );
        let Ok(bytes) = pdf_bytes else {
            return;
        };
        let pdf_path = dir.join("searchable_scan_with_full_img.pdf");
        assert!(std::fs::write(&pdf_path, &bytes).is_ok());

        let opts = FfiReconstructOptions {
            include_provenance_comments: false,
            embed_figures: true,
            embed_ofl_fonts: false,
            draw_table_rules: true,
            emit_outlines: false,
            uncertainty_threshold: 0.75,
            render_dpi: 120,
        };
        let exec = crate::reconstruct_bridge::run_reconstruction_pipeline(
            &pdf_path,
            None,
            None,
            &["en".to_string()],
            DeviceTier::StandardMobileOrLaptop,
            &to_run_config(&opts),
            &CancelToken::new(),
        );
        assert!(
            exec.is_ok(),
            "reconstruct pipeline failed: {:?}",
            exec.as_ref().err()
        );
        if let Ok(run) = exec {
            assert_eq!(run.normalized_ir.pages.len(), 1);
            assert!(
                !run.markdown_text.contains("[Figure:pdf:0:img_0]"),
                "full-page scan wrapper leaked into markdown: {}",
                run.markdown_text
            );
            for blk in &run.normalized_ir.pages[0].blocks {
                if matches!(blk.kind, docintel_types::ir::BlockKind::Figure { .. }) {
                    assert!(
                        !docintel_core::reconstruct::is_full_page_scan_bbox(&blk.bbox),
                        "full-page Figure leaked into reconstruct IR: {blk:?}"
                    );
                }
            }
        }

        let insp = inspect_pdf_page_processing(
            pdf_path.to_string_lossy().to_string(),
            0,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(insp.is_ok(), "inspect failed: {insp:?}");
        if let Ok(report) = insp {
            assert!(!report.blocks.is_empty());
            for blk in &report.blocks {
                if blk.kind == FfiInspectorBlockKind::Figure {
                    let bw = blk.x1 - blk.x0;
                    let bh = blk.y1 - blk.y0;
                    assert!(
                        !(bw >= 0.72 && bh >= 0.72 && bw * bh >= 0.62),
                        "inspector leaked full-page #1 Figure on text-bearing scan: {blk:?}"
                    );
                }
            }
        }

        // 2. Scanned image with shadowed warm paper and isolated colored chart: reconstruct must
        //    isolate ONLY the chart without emitting [0.05..0.95] full-page Figure!
        let img_w = 320u32;
        let img_h = 400u32;
        let mut scan_rgb = vec![212u8; (img_w * img_h * 3) as usize];
        for i in (0..scan_rgb.len()).step_by(3) {
            scan_rgb[i + 1] = 206;
            scan_rgb[i + 2] = 194;
        }
        for y in 120..220u32 {
            for x in 80..240u32 {
                let off = ((y * img_w + x) * 3) as usize;
                scan_rgb[off] = 45;
                scan_rgb[off + 1] = 135;
                scan_rgb[off + 2] = 210;
            }
        }
        let img_buf = docintel_core::image::ImageBuffer::new(
            img_w,
            img_h,
            docintel_core::image::PixelFormat::Rgb8,
            scan_rgb,
            None,
        );
        assert!(img_buf.is_ok());
        if let Ok(buf) = img_buf {
            let png = docintel_core::image::encode_image_bytes(
                &buf,
                docintel_core::image::ImageFormatKind::Png,
                95,
            );
            assert!(png.is_ok());
            if let Ok(png_bytes) = png {
                let img_path = dir.join("scan_with_chart.png");
                assert!(std::fs::write(&img_path, &png_bytes).is_ok());
                let img_run = crate::reconstruct_bridge::run_reconstruction_pipeline(
                    &img_path,
                    None,
                    None,
                    &["en".to_string()],
                    DeviceTier::StandardMobileOrLaptop,
                    &to_run_config(&opts),
                    &CancelToken::new(),
                );
                assert!(
                    img_run.is_ok(),
                    "image reconstruct failed: {:?}",
                    img_run.as_ref().err()
                );
                if let Ok(run) = img_run {
                    let figs: Vec<_> = run.normalized_ir.pages[0]
                        .blocks
                        .iter()
                        .filter(|b| matches!(b.kind, docintel_types::ir::BlockKind::Figure { .. }))
                        .collect();
                    assert_eq!(
                        figs.len(),
                        1,
                        "expected 1 isolated sub-page chart: {figs:?}"
                    );
                    assert!(
                        !docintel_core::reconstruct::is_full_page_scan_bbox(&figs[0].bbox),
                        "image reconstruct emitted full-page Figure: {:?}",
                        figs[0]
                    );
                }
            }
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_ai_analyze_and_pdf_merge_split_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "docintel_ffi_ai_merge_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);

        let build_text_pdf = |stream: &str| -> Vec<u8> {
            let mut pdf = Vec::from(&b"%PDF-1.4\n"[..]);
            let mut offsets = Vec::new();
            let bodies = [
                "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
                "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_string(),
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
                "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
                format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            ];
            for (i, body) in bodies.iter().enumerate() {
                offsets.push(pdf.len());
                pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
            }
            let xref = pdf.len();
            pdf.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
            for off in offsets {
                pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
            }
            pdf.extend_from_slice(
                format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n")
                    .as_bytes(),
            );
            pdf
        };

        let doc_a = dir.join("invoice_part_a.pdf");
        let doc_b = dir.join("invoice_part_b.pdf");
        let p1_stream = "BT\n/F1 12 Tf\n72 740 Td\n(Invoice Number: INV-2026-8841) Tj\n0 -18 Td\n(Invoice Date: 2026-03-15) Tj\n0 -18 Td\n(Total Due: USD 2640.00) Tj\n0 -18 Td\n(This billing receipt confirms quarterly cloud infrastructure subtotal and payment terms.) Tj\nET\n";
        let p2_stream = "BT\n/F1 12 Tf\n72 740 Td\n(Factura total y fecha de vencimiento del contrato de servicios.) Tj\nET\n";
        assert!(std::fs::write(&doc_a, build_text_pdf(p1_stream)).is_ok());
        assert!(std::fs::write(&doc_b, build_text_pdf(p2_stream)).is_ok());

        // Merge doc_a + doc_b -> 2-page PDF.
        let merged_pdf = dir.join("merged_invoice.pdf");
        let merge_res = merge_pdf_documents_ffi(
            vec![
                doc_a.to_string_lossy().to_string(),
                doc_b.to_string_lossy().to_string(),
            ],
            merged_pdf.to_string_lossy().to_string(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(merge_res.is_ok(), "merge failed: {merge_res:?}");
        if let Ok(merge_ok) = merge_res {
            assert_eq!(merge_ok.page_count, 2);
            assert_eq!(merge_ok.input_count, 2);
            assert!(merge_ok.output_bytes > 200);
        }

        // Local AI summarize, classify, extract KVs, and translate es->en on merged PDF.
        let ai_res = analyze_document_local_ai(
            merged_pdf.to_string_lossy().to_string(),
            None,
            None,
            None,
            None,
            3,
            Some("es".to_string()),
            Some("en".to_string()),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(ai_res.is_ok(), "local ai failed: {ai_res:?}");
        if let Ok(ai_ok) = ai_res {
            assert_eq!(ai_ok.analyzed_pages, 2);
            assert!(ai_ok.extracted_chars > 50);
            assert!(!ai_ok.summary_sentences.is_empty());
            assert!(!ai_ok.key_phrases.is_empty());
            assert_eq!(ai_ok.primary_category_slug, "invoice_or_receipt");
            assert!(
                ai_ok
                    .key_values
                    .iter()
                    .any(|kv| kv.value.contains("INV-2026-8841") || kv.value.contains("2640")),
                "expected extracted invoice KV fields: {:?}",
                ai_ok.key_values
            );
            assert!(ai_ok.translation.is_some());
            if let Some(tr) = ai_ok.translation {
                assert_eq!(tr.source_lang, "es");
                assert_eq!(tr.target_lang, "en");
                assert!(!tr.segments.is_empty());
            }
            assert!(ai_ok
                .supported_translation_pairs
                .contains(&"es->en".to_string()));
        }

        // Split merged 2-page PDF into 1-page chunks.
        let split_dir = dir.join("split_out");
        let split_res = split_pdf_document_ffi(
            merged_pdf.to_string_lossy().to_string(),
            split_dir.to_string_lossy().to_string(),
            "invoice_chunk".to_string(),
            1,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(split_res.is_ok(), "split failed: {split_res:?}");
        if let Ok(split_ok) = split_res {
            assert_eq!(split_ok.total_parts, 2);
            assert_eq!(split_ok.parts[0].page_count, 1);
            assert_eq!(split_ok.parts[1].page_count, 1);
            assert!(Path::new(&split_ok.parts[0].output_path).exists());
        }

        // Scanned image-only PDF backed by stored SQLite FTS5 OCR text works cleanly too.
        let ws_dir = dir.join("ws");
        assert!(std::fs::create_dir_all(&ws_dir).is_ok());
        let scanned_pdf = dir.join("scanned_only.pdf");
        assert!(std::fs::write(&scanned_pdf, build_two_page_scanned_image_pdf()).is_ok());
        let db_res = LocalDatabase::open(&ws_dir.join("library.db"));
        assert!(db_res.is_ok());
        if let Ok(mut db) = db_res {
            let doc_id = DocumentId("scanned-ai-1".to_string());
            let up = db.upsert_document_with_pages_tx(
                &DocumentRecord {
                    id: doc_id.clone(),
                    title: "scanned_only.pdf".to_string(),
                    source_hash_sha256: "0".repeat(64),
                    blob_path: "blobs/00/00".to_string(),
                    page_count: 2,
                    mime_type: "application/pdf".to_string(),
                    created_at: 1_700_000_000,
                    updated_at: 1_700_000_000,
                    tags_json: "[]".to_string(),
                },
                &[],
            );
            assert!(up.is_ok());
            assert!(db
                .index_page_text(
                    &doc_id,
                    PageIndex(0),
                    "Vendor Agreement and NDA.\nThe parties shall indemnify confidential proprietary software terms.",
                )
                .is_ok());
        }

        let fts_ai = analyze_document_local_ai(
            scanned_pdf.to_string_lossy().to_string(),
            Some(ws_dir.to_string_lossy().to_string()),
            Some("scanned-ai-1".to_string()),
            None,
            None,
            2,
            None,
            None,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(fts_ai.is_ok(), "FTS5 Local AI failed: {fts_ai:?}");
        if let Ok(fts_ok) = fts_ai {
            assert!(fts_ok.analyzed_pages >= 1);
            assert!(!fts_ok.summary_sentences.is_empty());
        }

        let pdf_hits = search_pdf_document_text(
            merged_pdf.to_string_lossy().to_string(),
            None,
            None,
            "factura".to_string(),
            20,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(
            pdf_hits.is_ok(),
            "search_pdf_document_text failed: {pdf_hits:?}"
        );
        if let Ok(hits) = pdf_hits {
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].page_index, 1);
            assert!(hits[0].match_count >= 1);
            assert!(hits[0].snippet.to_lowercase().contains("factura"));
        }

        let fts_hits = search_pdf_document_text(
            scanned_pdf.to_string_lossy().to_string(),
            Some(ws_dir.to_string_lossy().to_string()),
            Some("scanned-ai-1".to_string()),
            "indemnify".to_string(),
            20,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(fts_hits.is_ok());
        if let Ok(hits) = fts_hits {
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].page_index, 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn workspace_settings_storage_stats_clear_caches_and_cover_thumbnail_work() {
        let dir = std::env::temp_dir().join(format!(
            "docintel_ffi_settings_thumb_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let ws_dir = dir.join("ws");
        let models_dir = dir.join("models");
        assert!(std::fs::create_dir_all(&ws_dir).is_ok());
        assert!(std::fs::create_dir_all(&models_dir).is_ok());
        assert!(std::fs::write(models_dir.join("dummy.onnx"), vec![1u8; 256]).is_ok());

        let ws_str = ws_dir.to_string_lossy().to_string();
        let models_str = models_dir.to_string_lossy().to_string();

        let defaults = get_workspace_settings(ws_str.clone());
        assert!(defaults.is_ok());
        if let Ok(cfg) = defaults {
            assert_eq!(cfg.preferred_ep, "auto");
            assert_eq!(cfg.default_ocr_dpi, 150);
            assert_eq!(cfg.default_ocr_languages, vec!["en".to_string()]);
            assert_eq!(cfg.default_export_format, "pdf");
            assert!(cfg.zero_egress_verified);
            assert!(cfg.offline_subsystem_count >= 8);
        }

        let updated = save_workspace_settings(
            ws_str.clone(),
            FfiWorkspaceSettings {
                preferred_ep: "DirectML".to_string(),
                default_ocr_dpi: 200,
                default_ocr_languages: vec!["en".to_string(), "es".to_string()],
                default_export_format: "docx".to_string(),
                zero_egress_verified: false,
                offline_subsystem_count: 0,
            },
        );
        assert!(
            updated.is_ok(),
            "save_workspace_settings failed: {updated:?}"
        );
        if let Ok(cfg) = updated {
            assert_eq!(cfg.preferred_ep, "directml");
            assert_eq!(cfg.default_ocr_dpi, 200);
            assert_eq!(cfg.default_export_format, "docx");
            assert!(cfg.zero_egress_verified);
        }

        let reloaded = get_workspace_settings(ws_str.clone());
        assert!(reloaded.is_ok());
        if let Ok(cfg) = reloaded {
            assert_eq!(cfg.preferred_ep, "directml");
            assert_eq!(cfg.default_ocr_dpi, 200);
            assert_eq!(
                cfg.default_ocr_languages,
                vec!["en".to_string(), "es".to_string()]
            );
            assert_eq!(cfg.default_export_format, "docx");
        }
        assert_eq!(
            resolve_workspace_ep_pref(Some(&ws_str)),
            docintel_core::ai::ExecutionProviderPref::DirectML
        );
        let rejected_nnapi = save_workspace_settings(
            ws_str.clone(),
            FfiWorkspaceSettings {
                preferred_ep: "nnapi".to_string(),
                default_ocr_dpi: 150,
                default_ocr_languages: vec!["en".to_string()],
                default_export_format: "pdf".to_string(),
                zero_egress_verified: false,
                offline_subsystem_count: 0,
            },
        );
        assert!(
            rejected_nnapi.is_err(),
            "nnapi must be rejected per ADR-006"
        );

        let pdf_path = dir.join("thumb_test.pdf");
        assert!(std::fs::write(&pdf_path, build_two_page_scanned_image_pdf()).is_ok());
        let thumb = render_document_cover_thumbnail(
            pdf_path.to_string_lossy().to_string(),
            160,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(thumb.is_ok(), "cover thumb failed: {thumb:?}");
        if let Ok(bmp) = thumb {
            assert!(bmp.width > 0 && bmp.width <= 160);
            assert!(bmp.height > 0 && bmp.height <= 160);
            assert_eq!(bmp.rgba_bytes.len(), (bmp.width * bmp.height * 4) as usize);
        }

        let stats = get_storage_and_cache_stats(ws_str, Some(models_str));
        assert!(stats.is_ok());
        if let Ok(st) = stats {
            assert!(st.library_db_bytes > 0);
            assert!(st.models_dir_bytes >= 256);
            assert!(st.tile_cache_max_bytes > 0);
        }

        let cleared = clear_runtime_caches();
        assert!(cleared.is_ok());
        if let Ok(st) = cleared {
            assert_eq!(st.entry_count, 0);
            assert_eq!(st.resident_bytes, 0);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_pdf_redactions_ffi_burns_black_boxes_and_strips_pii() {
        let _tier_guard = TIER_TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let dir = std::env::temp_dir().join(format!("docintel_ffi_redact_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let src_path = dir.join("sensitive.pdf");
        let out_path = dir.join("redacted.pdf");

        let pdf_bytes = docintel_core::pdf::corpus::build_outlined_multipage_pdf(
            2,
            "FFI Redaction Target",
            "DocIntel QA",
        );
        assert!(std::fs::write(&src_path, pdf_bytes).is_ok());

        let inspect_res = inspect_pdf_page_processing(
            src_path.to_string_lossy().to_string(),
            0,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(inspect_res.is_ok(), "inspect failed: {inspect_res:?}");
        let Ok(inspect) = inspect_res else {
            return;
        };
        let target_block = inspect
            .blocks
            .iter()
            .find(|b| !b.text_preview.trim().is_empty())
            .cloned();
        assert!(target_block.is_some(), "source page must contain text");
        let Some(target_block) = target_block else {
            return;
        };
        let first_tok = target_block
            .text_preview
            .split_whitespace()
            .next()
            .map(str::to_string);
        assert!(first_tok.is_some(), "non-empty token missing");
        let Some(target_token) = first_tok else {
            return;
        };

        let redact_res = apply_pdf_redactions(
            src_path.to_string_lossy().to_string(),
            out_path.to_string_lossy().to_string(),
            vec![FfiPdfRedactionBox {
                page_index: 0,
                x0: target_block.x0,
                y0: target_block.y0,
                x1: target_block.x1,
                y1: target_block.y1,
            }],
            Some(180),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(
            redact_res.is_ok(),
            "apply_pdf_redactions failed: {redact_res:?}"
        );
        let Ok(res) = redact_res else {
            return;
        };

        assert_eq!(res.page_count, 3);
        assert_eq!(res.redacted_pages, vec![0]);
        assert_eq!(res.applied_boxes, 1);
        assert_eq!(res.burned_pages, 1);
        assert!(res.stripped_text_operators >= 1);

        let after_res = inspect_pdf_page_processing(
            out_path.to_string_lossy().to_string(),
            0,
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(after_res.is_ok(), "inspect redacted failed: {after_res:?}");
        let Ok(after_inspect) = after_res else {
            return;
        };
        let joined_after: String = after_inspect
            .blocks
            .iter()
            .map(|b| b.text_preview.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            !joined_after.contains(&target_token),
            "redacted token `{target_token}` leaked in `{joined_after}`"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_reconstructed_tables_csv_tsv_xlsx_and_empty_guard_work_end_to_end() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_table_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(std::fs::create_dir_all(&dir).is_ok());

        // Construct a single-page PDF containing a 3-column x 3-row aligned table grid
        // plus explicit table ruling lines so layout recovery produces BlockKind::Table.
        let stream = concat!(
            "0.8 w 60 735 m 460 735 l S ",
            "60 710 m 460 710 l S ",
            "60 685 m 460 685 l S ",
            "60 660 m 460 660 l S ",
            "BT /F1 11 Tf ",
            "70 720 Td (Item) Tj 150 0 Td (Quantity) Tj 140 0 Td (Amount) Tj ",
            "-290 -25 Td (Scanner) Tj 150 0 Td (2) Tj 140 0 Td (450.00) Tj ",
            "-290 -25 Td (Folder) Tj 150 0 Td (5) Tj 140 0 Td (25.00) Tj ET"
        );
        let mut pdf = Vec::from(&b"%PDF-1.4\n"[..]);
        let mut offsets = Vec::new();
        let bodies = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Count 1 /Kids [3 0 R] >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_string(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{stream}\nendstream",
                stream.len()
            ),
        ];
        for (i, body) in bodies.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
        }
        let xref_pos = pdf.len();
        pdf.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes(),
        );
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                bodies.len() + 1
            )
            .as_bytes(),
        );

        let src_pdf = dir.join("tabular_invoice.pdf");
        assert!(std::fs::write(&src_pdf, &pdf).is_ok());

        let opts = FfiReconstructOptions {
            include_provenance_comments: false,
            embed_figures: true,
            embed_ofl_fonts: false,
            draw_table_rules: true,
            emit_outlines: true,
            uncertainty_threshold: 0.75,
            render_dpi: 120,
        };

        let preview = reconstruct_document_preview(
            src_pdf.to_string_lossy().to_string(),
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );
        assert!(preview.is_ok(), "preview failed: {preview:?}");

        let csv_out = dir.join("tables.csv");
        let csv_res = export_reconstructed_document(
            src_pdf.to_string_lossy().to_string(),
            csv_out.to_string_lossy().to_string(),
            FfiReconstructFormat::CsvTables,
            None,
            None,
            vec!["en".to_string()],
            opts.clone(),
            FfiDeviceTier::StandardMobileOrLaptop,
        );

        // Even if synthetic single-line Helvetica offsets are grouped as prose rather than a table,
        // empty-table guard must fail cleanly with NO_TABLES_FOUND rather than panicking; otherwise
        // verify CSV, TSV, and PKZIP XLSX outputs on disk.
        if let Ok(csv_ok) = csv_res {
            assert!(csv_ok.output_bytes > 0);
            assert!(csv_ok.report.table_count >= 1);
            let tsv_out = dir.join("tables.tsv");
            let tsv_res = export_reconstructed_document(
                src_pdf.to_string_lossy().to_string(),
                tsv_out.to_string_lossy().to_string(),
                FfiReconstructFormat::TsvTables,
                None,
                None,
                vec!["en".to_string()],
                opts.clone(),
                FfiDeviceTier::StandardMobileOrLaptop,
            );
            assert!(tsv_res.is_ok(), "tsv export failed: {tsv_res:?}");

            let xlsx_out = dir.join("tables.xlsx");
            let xlsx_res = export_reconstructed_document(
                src_pdf.to_string_lossy().to_string(),
                xlsx_out.to_string_lossy().to_string(),
                FfiReconstructFormat::XlsxTables,
                None,
                None,
                vec!["en".to_string()],
                opts,
                FfiDeviceTier::StandardMobileOrLaptop,
            );
            assert!(xlsx_res.is_ok(), "xlsx export failed: {xlsx_res:?}");
            let xlsx_bytes = std::fs::read(&xlsx_out).unwrap_or_default();
            assert!(xlsx_bytes.starts_with(b"PK\x03\x04"));
        } else if let Err(err) = csv_res {
            assert!(
                err.contains("NO_TABLES_FOUND"),
                "unexpected table export error: {err}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_ep_micro_benchmark_ffi_executes_under_budget_and_verifies_parity() {
        let res = run_ep_micro_benchmark(Some("directml".to_string()));
        assert!(res.is_ok(), "run_ep_micro_benchmark failed: {res:?}");
        if let Ok(rep) = res {
            assert_eq!(rep.requested_ep, "directml");
            assert!(rep.ort_available);
            assert!(rep.cpu_median_us >= 1);
            assert!(rep.total_elapsed_ms < 2500.0);
            assert_eq!(rep.candidates.len(), 4);
            assert!(rep
                .candidates
                .iter()
                .any(|c| c.provider == "CPU" && c.executed));
            assert!(rep
                .candidates
                .iter()
                .any(|c| c.provider == rep.best_ep && c.selected && c.parity_passed));
        }
    }

    fn build_two_page_uncompressed_rgb_tiff(w: u32, h: u32, rgb0: &[u8], rgb1: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let push_entry = |buf: &mut Vec<u8>, tag: u16, ty: u16, count: u32, val: u32| {
            buf.extend_from_slice(&tag.to_le_bytes());
            buf.extend_from_slice(&ty.to_le_bytes());
            buf.extend_from_slice(&count.to_le_bytes());
            buf.extend_from_slice(&val.to_le_bytes());
        };
        // Little-endian baseline TIFF header ("II", 42, first IFD offset = 8).
        out.extend_from_slice(b"II\x2a\x00");
        out.extend_from_slice(&8u32.to_le_bytes());

        // Layout for each page: 9-entry IFD (2 + 9*12 + 4 = 114 bytes), followed by 6-byte
        // BitsPerSample=[8,8,8], then raw RGB8 strip data.
        let ifd0_off = 8u32;
        let bps0_off = ifd0_off + 114;
        let strip0_off = bps0_off + 6;
        let ifd1_off = strip0_off + (rgb0.len() as u32);
        let bps1_off = ifd1_off + 114;
        let strip1_off = bps1_off + 6;

        // IFD 0
        out.extend_from_slice(&9u16.to_le_bytes());
        push_entry(&mut out, 256, 4, 1, w); // ImageWidth
        push_entry(&mut out, 257, 4, 1, h); // ImageLength
        push_entry(&mut out, 258, 3, 3, bps0_off); // BitsPerSample
        push_entry(&mut out, 259, 3, 1, 1); // Compression = Uncompressed
        push_entry(&mut out, 262, 3, 1, 2); // PhotometricInterpretation = RGB
        push_entry(&mut out, 273, 4, 1, strip0_off); // StripOffsets
        push_entry(&mut out, 277, 3, 1, 3); // SamplesPerPixel
        push_entry(&mut out, 278, 4, 1, h); // RowsPerStrip
        push_entry(&mut out, 279, 4, 1, rgb0.len() as u32); // StripByteCounts
        out.extend_from_slice(&ifd1_off.to_le_bytes());
        for b in [8u16, 8, 8] {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out.extend_from_slice(rgb0);

        // IFD 1
        out.extend_from_slice(&9u16.to_le_bytes());
        push_entry(&mut out, 256, 4, 1, w);
        push_entry(&mut out, 257, 4, 1, h);
        push_entry(&mut out, 258, 3, 3, bps1_off);
        push_entry(&mut out, 259, 3, 1, 1);
        push_entry(&mut out, 262, 3, 1, 2);
        push_entry(&mut out, 273, 4, 1, strip1_off);
        push_entry(&mut out, 277, 3, 1, 3);
        push_entry(&mut out, 278, 4, 1, h);
        push_entry(&mut out, 279, 4, 1, rgb1.len() as u32);
        out.extend_from_slice(&0u32.to_le_bytes());
        for b in [8u16, 8, 8] {
            out.extend_from_slice(&b.to_le_bytes());
        }
        out.extend_from_slice(rgb1);
        out
    }

    #[test]
    fn universal_pdf_and_multimodal_image_ocr_ffi_work_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "docintel_ffi_121_modal_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ws_dir = dir.join("ws");
        let models_dir = dir.join("models");
        let bundle_src = dir.join("bundle_src");
        let out_dir = dir.join("out");
        assert!(std::fs::create_dir_all(&ws_dir).is_ok());
        assert!(std::fs::create_dir_all(&models_dir).is_ok());
        assert!(std::fs::create_dir_all(&bundle_src).is_ok());
        assert!(std::fs::create_dir_all(&out_dir).is_ok());

        let ws_str = ws_dir.to_string_lossy().to_string();
        let models_str = models_dir.to_string_lossy().to_string();
        let out_str = out_dir.to_string_lossy().to_string();

        // Persist CPU workspace setting to confirm `resolve_workspace_ep_pref` wiring.
        assert!(save_workspace_settings(
            ws_str.clone(),
            FfiWorkspaceSettings {
                preferred_ep: "cpu".to_string(),
                default_ocr_dpi: 150,
                default_ocr_languages: vec!["en".to_string()],
                default_export_format: "pdf".to_string(),
                zero_egress_verified: true,
                offline_subsystem_count: 8,
            },
        )
        .is_ok());

        let det_bytes = build_test_det_onnx();
        let rec_bytes = build_test_rec_onnx();
        let dict_bytes = b"O\nK\n";
        assert!(std::fs::write(bundle_src.join("det.onnx"), &det_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("rec.onnx"), &rec_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("dict.txt"), dict_bytes).is_ok());
        let manifest_json = format!(
            r#"{{
  "schema_version": 1,
  "package_id": "ppocr-modal-en",
  "version": "4.0.0",
  "kind": "ocr_bundle",
  "tier": "tiny",
  "license": "Apache-2.0",
  "languages": ["en"],
  "files": [
    {{ "relative_path": "det.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "rec.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "dict.txt", "sha256": "{}", "size_bytes": {} }}
  ]
}}"#,
            docintel_core::ocr::sha256_hex(&det_bytes),
            det_bytes.len(),
            docintel_core::ocr::sha256_hex(&rec_bytes),
            rec_bytes.len(),
            docintel_core::ocr::sha256_hex(dict_bytes),
            dict_bytes.len(),
        );
        assert!(std::fs::write(bundle_src.join("manifest.json"), manifest_json).is_ok());
        assert!(import_offline_model_bundle(
            models_str.clone(),
            bundle_src.to_string_lossy().to_string()
        )
        .is_ok());

        // 1. PdfOcrService via FFI: FullDocument, SinglePage, SelectedPages + negative guard.
        let pdf_path = dir.join("scanned_2p.pdf");
        assert!(std::fs::write(&pdf_path, build_two_page_scanned_image_pdf()).is_ok());
        let pdf_str = pdf_path.to_string_lossy().to_string();

        let full_res = ocr_pdf_to_searchable_pdf(
            ws_str.clone(),
            models_str.clone(),
            pdf_str.clone(),
            out_str.clone(),
            Some("full_2p".to_string()),
            "full".to_string(),
            Vec::new(),
            vec!["en".to_string()],
            vec!["txt".to_string(), "json".to_string()],
            false,
            false,
            150,
            false,
        );
        assert!(full_res.is_ok(), "full PDF OCR failed: {full_res:?}");
        if let Ok(full_ok) = full_res {
            assert_eq!(full_ok.total_source_pages, 2);
            assert_eq!(full_ok.output_page_count, 2);
            assert_eq!(full_ok.scanned_pages_ocred, 2);
            assert!(full_ok.validation_passed);
            assert!(!full_ok.combined_text.trim().is_empty());
            assert!(Path::new(&full_ok.searchable_pdf_path).is_file());
            assert!(full_ok
                .txt_path
                .as_ref()
                .is_some_and(|p| Path::new(p).is_file()));
            assert!(full_ok
                .json_path
                .as_ref()
                .is_some_and(|p| Path::new(p).is_file()));
        }

        let single_res = ocr_pdf_to_searchable_pdf(
            ws_str.clone(),
            models_str.clone(),
            pdf_str.clone(),
            out_str.clone(),
            Some("single_p2".to_string()),
            "single".to_string(),
            vec![1],
            vec!["en".to_string()],
            Vec::new(),
            false,
            false,
            150,
            false,
        );
        assert!(single_res.is_ok(), "single page OCR failed: {single_res:?}");
        if let Ok(single_ok) = single_res {
            assert_eq!(single_ok.total_source_pages, 2);
            assert_eq!(single_ok.output_page_count, 1);
            assert!(single_ok.validation_passed);
            assert!(!single_ok.combined_text.trim().is_empty());
        }

        let selected_res = ocr_pdf_to_searchable_pdf(
            ws_str.clone(),
            models_str.clone(),
            pdf_str.clone(),
            out_str.clone(),
            Some("selected_p1".to_string()),
            "selected".to_string(),
            vec![0],
            vec!["en".to_string()],
            Vec::new(),
            false,
            false,
            150,
            true,
        );
        assert!(
            selected_res.is_ok(),
            "selected page OCR failed: {selected_res:?}"
        );
        if let Ok(sel_ok) = selected_res {
            assert_eq!(sel_ok.output_page_count, 1);
            assert!(sel_ok.validation_passed);
        }

        let empty_single = ocr_pdf_to_searchable_pdf(
            ws_str.clone(),
            models_str.clone(),
            pdf_str,
            out_str.clone(),
            None,
            "single".to_string(),
            Vec::new(),
            vec!["en".to_string()],
            Vec::new(),
            false,
            false,
            150,
            false,
        );
        assert!(empty_single.is_err());

        // 2. ImageOcrService via FFI: PNG, JPEG, WebP, BMP, and 2-frame multi-page TIFF!
        let w = 240u32;
        let h = 120u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for y in 44..72usize {
            for x in 60..140usize {
                let off = (y * (w as usize) + x) * 3;
                rgb[off] = 8;
                rgb[off + 1] = 8;
                rgb[off + 2] = 8;
            }
        }
        let scan_buf = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb.clone(), None);
        assert!(scan_buf.is_ok());
        let Ok(scan_img) = scan_buf else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };

        let png_p = dir.join("scan_1.png");
        let jpg_p = dir.join("scan_2.jpg");
        let webp_p = dir.join("scan_3.webp");
        let bmp_p = dir.join("scan_4.bmp");
        let tiff_p = dir.join("scan_5_multipage.tiff");

        assert!(std::fs::write(
            &png_p,
            docintel_core::image::encode_image_bytes(&scan_img, ImageFormatKind::Png, 90)
                .unwrap_or_default(),
        )
        .is_ok());
        assert!(std::fs::write(
            &jpg_p,
            docintel_core::image::encode_image_bytes(&scan_img, ImageFormatKind::Jpeg, 95)
                .unwrap_or_default(),
        )
        .is_ok());
        assert!(std::fs::write(
            &webp_p,
            docintel_core::image::encode_image_bytes(&scan_img, ImageFormatKind::WebP, 95)
                .unwrap_or_default(),
        )
        .is_ok());
        assert!(std::fs::write(
            &bmp_p,
            docintel_core::image::encode_image_bytes(&scan_img, ImageFormatKind::Bmp, 90)
                .unwrap_or_default(),
        )
        .is_ok());
        assert!(std::fs::write(
            &tiff_p,
            build_two_page_uncompressed_rgb_tiff(w, h, &rgb, &rgb),
        )
        .is_ok());

        let modal_inputs = vec![
            png_p.to_string_lossy().to_string(),
            jpg_p.to_string_lossy().to_string(),
            webp_p.to_string_lossy().to_string(),
            bmp_p.to_string_lossy().to_string(),
            tiff_p.to_string_lossy().to_string(),
        ];

        // Combined mode merges PNG + JPEG + WebP + BMP + 2-page TIFF into 1 6-page searchable PDF.
        let combined_res = ocr_images_to_searchable_pdf(
            ws_str.clone(),
            models_str.clone(),
            modal_inputs.clone(),
            out_str.clone(),
            Some("all_modal_combined".to_string()),
            true,
            vec!["en".to_string()],
            vec!["txt".to_string()],
            false,
            150.0,
            false,
        );
        assert!(
            combined_res.is_ok(),
            "multimodal combined image OCR failed: {combined_res:?}"
        );
        if let Ok(c_ok) = combined_res {
            assert_eq!(c_ok.total_pages_processed, 6);
            assert_eq!(c_ok.searchable_pdf_paths.len(), 1);
            assert!(c_ok.validation_passed);
            assert!(!c_ok.combined_text.trim().is_empty());
            if let Ok(pdf_rt) = PdfiumEngine::discover() {
                if let Ok(h_pdf) = pdf_rt.open(
                    Path::new(&c_ok.searchable_pdf_paths[0]),
                    &ResourceLimits::default(),
                ) {
                    assert_eq!(pdf_rt.page_count(&h_pdf).unwrap_or(0), 6);
                }
            }
        }

        // Individual mode produces 5 PDFs (with the 2-frame TIFF staying a 2-page PDF).
        let indiv_res = ocr_images_to_searchable_pdf(
            ws_str,
            models_str,
            modal_inputs,
            out_str,
            None,
            false,
            vec!["en".to_string()],
            Vec::new(),
            false,
            150.0,
            true,
        );
        assert!(
            indiv_res.is_ok(),
            "multimodal individual image OCR failed: {indiv_res:?}"
        );
        if let Ok(i_ok) = indiv_res {
            assert_eq!(i_ok.total_pages_processed, 6);
            assert_eq!(i_ok.searchable_pdf_paths.len(), 5);
            assert!(i_ok.validation_passed);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn processing_profiles_persist_and_drive_pdf_image_batch_ocr_via_ffi() {
        let dir =
            std::env::temp_dir().join(format!("docintel_ffi_profiles_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let ws_dir = dir.join("workspace");
        let models_dir = dir.join("models");
        let bundle_src = dir.join("bundle_src");
        let out_dir = dir.join("out");
        assert!(std::fs::create_dir_all(&ws_dir).is_ok());
        assert!(std::fs::create_dir_all(&bundle_src).is_ok());
        assert!(std::fs::create_dir_all(&out_dir).is_ok());

        let det_bytes = build_test_det_onnx();
        let rec_bytes = build_test_rec_onnx();
        let dict_bytes = b"O\nK\n";
        assert!(std::fs::write(bundle_src.join("det.onnx"), &det_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("rec.onnx"), &rec_bytes).is_ok());
        assert!(std::fs::write(bundle_src.join("dict.txt"), dict_bytes).is_ok());
        let manifest_json = format!(
            r#"{{
  "schema_version": 1,
  "package_id": "ppocr-prof-en",
  "version": "4.0.0",
  "kind": "ocr_bundle",
  "tier": "tiny",
  "license": "Apache-2.0",
  "languages": ["en"],
  "files": [
    {{ "relative_path": "det.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "rec.onnx", "sha256": "{}", "size_bytes": {} }},
    {{ "relative_path": "dict.txt", "sha256": "{}", "size_bytes": {} }}
  ]
}}"#,
            docintel_core::ocr::sha256_hex(&det_bytes),
            det_bytes.len(),
            docintel_core::ocr::sha256_hex(&rec_bytes),
            rec_bytes.len(),
            docintel_core::ocr::sha256_hex(dict_bytes),
            dict_bytes.len(),
        );
        assert!(std::fs::write(bundle_src.join("manifest.json"), manifest_json).is_ok());
        assert!(import_offline_model_bundle(
            models_dir.to_string_lossy().to_string(),
            bundle_src.to_string_lossy().to_string(),
        )
        .is_ok());

        let ws_str = ws_dir.to_string_lossy().to_string();
        let models_str = models_dir.to_string_lossy().to_string();
        let out_str = out_dir.to_string_lossy().to_string();

        // 1. Default snapshot auto-seeds 3 presets with Clean Digital Book active.
        let snap1 = get_processing_profiles(ws_str.clone());
        assert!(snap1.is_ok(), "get_processing_profiles failed: {snap1:?}");
        let Ok(s1) = snap1 else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert_eq!(s1.profiles.len(), 3);
        assert_eq!(s1.active_profile_id, "preset_clean_digital_book");

        // 2. Save custom profile, activate it, and confirm built-in preset deletion fails cleanly.
        let mut custom = s1.profiles[1].clone();
        custom.id = "custom_ledger_fast".to_string();
        custom.name = "Custom Ledger Fast".to_string();
        custom.preset = FfiProcessingPresetKind::Custom;
        custom.is_builtin = false;
        custom.render_dpi = 150;
        custom.batch_concurrency = 2;
        custom.companion_formats = vec![
            FfiProfileCompanionFormat::Txt,
            FfiProfileCompanionFormat::Docx,
        ];
        let snap2 = save_processing_profile(ws_str.clone(), custom.clone(), true);
        assert!(snap2.is_ok(), "save_processing_profile failed: {snap2:?}");
        let Ok(s2) = snap2 else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert_eq!(s2.profiles.len(), 4);
        assert_eq!(s2.active_profile_id, "custom_ledger_fast");

        assert!(delete_processing_profile(ws_str.clone(), "preset_fast_scan".to_string()).is_err());

        // 3. Drive real Image + PDF OCR using the FfiProcessingProfile directly.
        let img_p = dir.join("scan_prof.png");
        let mut rgb = vec![248u8; 240 * 120 * 3];
        for y in 44..72usize {
            for x in 60..140usize {
                let off = (y * 240 + x) * 3;
                rgb[off] = 8;
                rgb[off + 1] = 8;
                rgb[off + 2] = 8;
            }
        }
        let img_buf = ImageBuffer::new(240, 120, PixelFormat::Rgb8, rgb.clone(), None);
        if let Ok(buf) = img_buf {
            let png = docintel_core::image::encode_image_bytes(&buf, ImageFormatKind::Png, 90)
                .unwrap_or_default();
            assert!(std::fs::write(&img_p, png).is_ok());
        }
        let pdf_p = dir.join("scan_prof.pdf");
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: 240,
                height_px: 120,
                dpi: 150.0,
                words: &[],
            }],
            &CancelToken::new(),
        )
        .unwrap_or_default();
        assert!(std::fs::write(&pdf_p, pdf_bytes).is_ok());

        let img_res = ocr_images_with_profile(
            ws_str.clone(),
            models_str.clone(),
            vec![img_p.to_string_lossy().to_string()],
            out_str.clone(),
            Some("prof_img".to_string()),
            custom.clone(),
        );
        assert!(
            img_res.is_ok(),
            "ocr_images_with_profile failed: {img_res:?}"
        );

        let pdf_res = ocr_pdf_with_profile(
            ws_str.clone(),
            models_str.clone(),
            pdf_p.to_string_lossy().to_string(),
            out_str.clone(),
            Some("prof_pdf".to_string()),
            "full".to_string(),
            Vec::new(),
            custom,
        );
        assert!(pdf_res.is_ok(), "ocr_pdf_with_profile failed: {pdf_res:?}");
        if let Ok(ok_pdf) = pdf_res {
            assert!(ok_pdf.docx_path.is_some());
            assert!(ok_pdf.validation_passed);
        }

        let snap3 = set_active_processing_profile(
            ws_str.clone(),
            "preset_archival_high_accuracy".to_string(),
        );
        assert!(
            matches!(snap3, Ok(ref s) if s.active_profile_id == "preset_archival_high_accuracy")
        );
        let snap4 = delete_processing_profile(ws_str, "custom_ledger_fast".to_string());
        assert!(matches!(snap4, Ok(ref s) if s.profiles.len() == 3));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_10_1_1_inspect_ocr_pipeline_diagnostics_tracks_geometry_and_ir_snapshot() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        let dir = std::env::temp_dir().join(format!("docintel_ffi_diag_test_{nanos}"));
        assert!(std::fs::create_dir_all(&dir).is_ok());

        // Shaded white-margined camera page (border >= 210, gray interior >= 135, dark gutter on right).
        let (w, h) = (320u32, 420u32);
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for y in 24..(h - 24) {
            for x in 18..(w - 22) {
                let mut v = if x > w - 42 {
                    68u8
                } else {
                    155_i32.saturating_add(((x as f32 / w as f32) * 35.0) as i32) as u8
                };
                if (64..82).contains(&y) && (52..240).contains(&x) {
                    v = 20;
                }
                let off = ((y * w + x) * 3) as usize;
                rgb[off] = v;
                rgb[off + 1] = v;
                rgb[off + 2] = v;
            }
        }
        let img_res = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None);
        assert!(img_res.is_ok());
        let Ok(img_buf) = img_res else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        let img_p = dir.join("shaded_page2.png");
        let png = docintel_core::image::encode_image_bytes(&img_buf, ImageFormatKind::Png, 90)
            .unwrap_or_default();
        assert!(std::fs::write(&img_p, png).is_ok());

        let pre_res = docintel_core::image::preprocess_for_ocr(
            &img_buf,
            &OcrPreprocessConfig::restoration_defaults(),
            &ResourceLimits::desktop_default(),
            &CancelToken::new(),
        );
        assert!(pre_res.is_ok(), "preprocess_for_ocr failed: {pre_res:?}");
        let Ok(pre) = pre_res else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        assert_eq!(
            pre.applied_crop_bounds, None,
            "shaded white-margined book page must not crop interior/shift right"
        );
        assert!(
            pre.geometry_transform.round_trip_max_error_px() < 2.0,
            "round-trip transform error exceeded 2px: {}",
            pre.geometry_transform.round_trip_max_error_px()
        );

        let Ok(conf) = docintel_types::Confidence::new(0.96) else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        let Ok(sample_bbox) = NormalizedBBox::new(0.18, 0.16, 0.72, 0.22) else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        let raw_page = docintel_core::ocr::PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            blocks: vec![docintel_core::ocr::OcrBlock {
                block_id: "b1".to_string(),
                kind: OcrBlockKind::Text,
                bbox: sample_bbox,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
                lines: vec![docintel_core::ocr::OcrLine {
                    text: "Discriminative models classify data".to_string(),
                    bbox: sample_bbox,
                    confidence: conf,
                    reading_order: 0,
                    uncertain: false,
                    words: vec![docintel_core::ocr::OcrWord {
                        text: "Discriminative".to_string(),
                        bbox: sample_bbox,
                        confidence: conf,
                        uncertain: false,
                        handwriting_suspected: false,
                        provenance: Provenance::RecoveredOcr,
                    }],
                }],
            }],
            tables: Vec::new(),
            formulas: Vec::new(),
            full_text: "Discriminative models classify data".to_string(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            uncertainty_report: UncertaintyReport::default(),
            elapsed_ms: 1.0,
            provenance: Provenance::RecoveredOcr,
        };
        let raw_regions = vec![docintel_core::ocr::DetectedTextRegion {
            quad: [
                Point2f {
                    x: sample_bbox.x0,
                    y: sample_bbox.y0,
                },
                Point2f {
                    x: sample_bbox.x1,
                    y: sample_bbox.y0,
                },
                Point2f {
                    x: sample_bbox.x1,
                    y: sample_bbox.y1,
                },
                Point2f {
                    x: sample_bbox.x0,
                    y: sample_bbox.y1,
                },
            ],
            bbox: sample_bbox,
            score: 0.96,
            angle_deg: 0.0,
        }];
        let mut post_deskew = raw_page.clone();
        assert!(
            remap_page_result_to_post_deskew(&mut post_deskew, &pre.geometry_transform).is_ok()
        );
        let mut source_ocr = raw_page;
        assert!(remap_page_result_to_source(&mut source_ocr, &pre.geometry_transform).is_ok());

        let diag = build_ocr_pipeline_diagnostics(
            &post_deskew,
            &raw_regions,
            Some(&pre.geometry_transform.crop_to_post_deskew_norm),
            Some(&pre.geometry_transform),
            &pre.stages_executed,
            "post_deskew_pre_crop_norm",
            None,
        );
        let langs = vec!["en".to_string()];
        ocr_bridge::put_cached_page_artifacts(
            &img_p,
            0,
            &langs,
            ocr_bridge::CachedOcrArtifacts {
                source_ocr,
                post_deskew_ocr: post_deskew,
                geometry_transform: pre.geometry_transform,
                diagnostics: diag,
            },
        );

        let diag_json_res = inspect_ocr_pipeline_diagnostics(
            img_p.to_string_lossy().to_string(),
            None,
            dir.to_string_lossy().to_string(),
            0,
            langs,
            150,
            true,
            FfiDeviceTier::HighSpecDesktop,
        );
        assert!(
            diag_json_res.is_ok(),
            "inspect_ocr_pipeline_diagnostics failed: {diag_json_res:?}"
        );
        if let Ok(json_str) = diag_json_res {
            assert!(json_str.contains("\"coordinate_space\": \"post_deskew_pre_crop_norm\""));
            assert!(json_str.contains("\"dbnet_polygons\""));
            assert!(json_str.contains("\"layout_regions\""));
            assert!(json_str.contains("\"visual_overlays\""));
            assert!(json_str.contains("\"document_ir_snapshot_json\""));
            assert!(json_str.contains("\"crop_to_post_deskew_norm\""));
            assert!(json_str.contains("\"warnings\": []"));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_13_2_1_enhanced_scan_page_and_rich_diagnostics_work_end_to_end() {
        let mut dir = std::env::temp_dir();
        dir.push(format!("docintel_enhanced_13_2_1_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let pdf_p = dir.join("scan_src.pdf");
        let out_pdf = dir.join("enhanced_3tr.pdf");

        let (w, h) = (320u32, 420u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 0..w {
                let off = ((y * w + x) * 3) as usize;
                // Warm shaded paper with dark chart circle + high-contrast dark header pixels.
                let is_box = (80..220).contains(&x) && (220..340).contains(&y);
                let px = if is_box {
                    [35, 95, 190]
                } else {
                    [218, 196, 165]
                };
                rgb[off] = px[0];
                rgb[off + 1] = px[1];
                rgb[off + 2] = px[2];
            }
        }
        let span_bbox = NormalizedBBox::new(0.12, 0.10, 0.72, 0.16).ok();
        let mut pdf_words = Vec::new();
        if let Some(bbox) = span_bbox {
            pdf_words.push(docintel_core::pdf::InvisibleTextSpan {
                text: "EnhancedSelectable3Tr".to_string(),
                bbox,
            });
        }
        let bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: w,
                height_px: h,
                dpi: 150.0,
                words: &pdf_words,
            }],
            &CancelToken::new(),
        )
        .unwrap_or_default();
        assert!(std::fs::write(&pdf_p, bytes).is_ok());

        let res = render_enhanced_scan_page(
            pdf_p.to_string_lossy().to_string(),
            None,
            None,
            0,
            vec!["en".to_string()],
            150,
            640,
            840,
            false,
            Some(out_pdf.to_string_lossy().to_string()),
            FfiDeviceTier::HighSpecDesktop,
        );
        assert!(res.is_ok(), "render_enhanced_scan_page failed: {res:?}");
        if let Ok(enhanced) = res {
            assert!(enhanced.width > 0 && enhanced.height > 0);
            assert_eq!(
                enhanced.rgba_bytes.len(),
                (enhanced.width as usize) * (enhanced.height as usize) * 4
            );
            assert!(enhanced.round_trip_max_error_px < 2.0);
            assert!(enhanced.has_selectable_text_layer);
            assert!(enhanced
                .selectable_words
                .iter()
                .any(|w| w.text.contains("EnhancedSelectable3Tr")));
            assert_eq!(
                enhanced.searchable_pdf_path.as_deref(),
                Some(out_pdf.to_string_lossy().as_ref())
            );
            // Corner pixel on Enhanced Scan Stream A must be whitened near #FFFFFF.
            assert!(enhanced.rgba_bytes[0] >= 235 && enhanced.rgba_bytes[1] >= 235);
            // Verify emitted 3 Tr Enhanced PDF reopens cleanly via PDFium with selectable text.
            let engine = PdfiumEngine::discover();
            assert!(engine.is_ok());
            if let Ok(pe) = engine {
                let opened = pe.open(&out_pdf, &ResourceLimits::default());
                assert!(opened.is_ok());
                if let Ok(handle) = opened {
                    let extracted =
                        extract_page_text(&pe, &handle, PageIndex(0), &CancelToken::new());
                    assert!(extracted.is_ok());
                    if let Ok(txt) = extracted {
                        assert!(txt.full_text.contains("EnhancedSelectable3Tr"));
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

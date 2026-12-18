//! Universal single-image, multi-image, and multi-page TIFF OCR service + multi-format
//! exporters (`v1.2-2.1.1`).
//!
//! Supports PNG, JPG/JPEG, multi-page TIFF, BMP, and WebP locally with zero network egress,
//! configurable photo-safe preprocessing, optional SQLite `SHA-256` OCR page caching, compressed
//! streaming searchable PDF generation (`SearchablePdfWriter`), TXT / DOCX / JSON / CSV / Markdown
//! / extracted-figure companion exports, and automatic [`validate_searchable_pdf_output`].

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Instant;

static IMAGE_OCR_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

use docintel_image::{
    count_image_frames_from_bytes, crop_image_to_bounds, decode_image_frame_from_bytes,
    detect_color_photo_mask, encode_image_bytes, preprocess_dual_stream, ImageBuffer,
    ImageDecodeOptions, ImageFormatKind, OcrPreprocessConfig, PixelFormat,
};
use docintel_ocr::{
    export_ocr_to_json_pretty, export_ocr_to_markdown, OcrEngine, OcrOptions, PageOcrResult,
};
use docintel_pdf::{RasterImageCompression, SearchablePdfWriter, SearchableRasterPage};
use docintel_storage::{sha256_file, sha256_hex, BlobStore, LocalDatabase, TempWorkspaceManager};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, NormalizedBBox, PageIndex,
    ResourceLimits,
};
use serde::{Deserialize, Serialize};

use crate::ocr_pipeline::{
    canonical_ocr_language_key, lookup_cached_ocr_page, ocr_page_to_searchable_layer,
    resolve_ocr_worker_budget, store_cached_ocr_page, unix_now_secs, SingleFlightOcrCache,
};
use crate::output_validator::{
    validate_companion_export_file, validate_searchable_pdf_output, OcrExportFormat,
    OutputValidationReport,
};
use crate::pdf_ocr::{
    isolate_single_ocr_page_figures, synthesize_reconstructed_pdf_and_docx, PdfSynthesisMode,
    SynthPageInput, SynthesisTargets, SynthesizedArtifacts,
};

/// Whether multiple input images produce one combined searchable PDF or one PDF per input file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ImageOutputMode {
    /// Combine all input images / TIFF frames in order into one searchable PDF.
    #[default]
    CombinedPdf,
    /// Generate one standalone searchable PDF per input file (multi-page TIFF stays multi-page).
    IndividualPdfs,
}

/// Request parameters for [`run_image_ocr_service`].
#[derive(Debug, Clone)]
pub struct ImageOcrRequest {
    /// Ordered list of local image files (`PNG`, `JPG/JPEG`, `TIFF`, `BMP`, `WebP`).
    pub input_paths: Vec<PathBuf>,
    /// Destination directory where searchable PDFs and companion exports are written.
    pub output_dir: PathBuf,
    /// Optional base filename stem for combined outputs (defaults to first file stem + `_searchable`).
    pub output_stem: Option<String>,
    /// Combined single PDF vs. individual searchable PDFs per input file.
    pub output_mode: ImageOutputMode,
    /// Clean `#FFFFFF` digital reconstructed PDF (default) vs original-scan raster overlay.
    pub synthesis_mode: PdfSynthesisMode,
    /// Raster stream compression used inside generated searchable PDFs (`PreserveOriginalScan` mode).
    pub compression: RasterImageCompression,
    /// Target DPI used to convert pixel dimensions into PDF points (`72 * px / dpi`, default `150.0`).
    pub dpi: f32,
    /// Optional photo-safe OCR preprocessing applied before recognition.
    pub preprocess: Option<OcrPreprocessConfig>,
    /// Local OCR engine options (languages, uncertainty threshold, max det side).
    pub ocr_options: OcrOptions,
    /// Additional companion outputs (`TXT`, `DOCX`, `JSON`, `CSV`, `Markdown`, `ExtractedFigures`).
    pub additional_exports: Vec<OcrExportFormat>,
    /// When `true` (default), runs [`validate_searchable_pdf_output`] & companion checks before returning.
    pub validate_outputs: bool,
    /// Optional explicit worker thread count (`0` = adaptive multi-core pool bounded by Tier A/B/C RSS & thermal limits).
    pub worker_threads: u8,
    /// Optional hardware [`DeviceTier`] hint overriding resource-limit inference (`None` = infer).
    pub device_tier_hint: Option<DeviceTier>,
}

impl ImageOcrRequest {
    /// Creates a default single- or multi-image OCR request targeting `output_dir`.
    pub fn new(input_paths: Vec<PathBuf>, output_dir: PathBuf) -> Self {
        Self {
            input_paths,
            output_dir,
            output_stem: None,
            output_mode: ImageOutputMode::CombinedPdf,
            synthesis_mode: PdfSynthesisMode::CleanDigitalReconstructed,
            compression: RasterImageCompression::default(),
            dpi: 150.0,
            preprocess: Some(OcrPreprocessConfig::restoration_defaults()),
            ocr_options: OcrOptions::default(),
            additional_exports: Vec::new(),
            validate_outputs: true,
            worker_threads: 0,
            device_tier_hint: None,
        }
    }
}

/// Structured result returned by [`run_image_ocr_service`].
#[derive(Debug, Clone)]
pub struct ImageOcrOutputArtifact {
    /// Generated searchable PDF path(s).
    pub searchable_pdf_paths: Vec<PathBuf>,
    /// Optional plain-text export path (`.txt`).
    pub txt_path: Option<PathBuf>,
    /// Optional editable OOXML Word export path (`.docx`).
    pub docx_path: Option<PathBuf>,
    /// Optional structured OCR JSON export path (`.json`).
    pub json_path: Option<PathBuf>,
    /// Optional RFC-4180 CSV table export paths (`.csv`).
    pub csv_paths: Vec<PathBuf>,
    /// Optional tab-separated table export paths (`.tsv`).
    pub tsv_paths: Vec<PathBuf>,
    /// Optional structured OOXML Excel workbook export path (`.xlsx`).
    pub xlsx_path: Option<PathBuf>,
    /// Optional Markdown export path (`.md`).
    pub markdown_path: Option<PathBuf>,
    /// Optional self-contained offline HTML5 export path (`.html`).
    pub html_path: Option<PathBuf>,
    /// Optional extracted embedded color photo / figure PNG paths.
    pub extracted_figure_paths: Vec<PathBuf>,
    /// Recognized [`PageOcrResult`]s in exact document page order.
    pub pages: Vec<PageOcrResult>,
    /// Total pages/frames processed across all input files.
    pub total_pages_processed: u32,
    /// Number of pages served directly from SQLite `SHA-256` `ocr_page_cache`.
    pub cache_hits: u32,
    /// Validation reports for every generated searchable PDF (when `validate_outputs == true`).
    pub validations: Vec<OutputValidationReport>,
    /// End-to-end wall time in milliseconds.
    pub elapsed_ms: f64,
}

fn sanitize_stem(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "document".to_string()
    } else {
        trimmed.to_string()
    }
}

fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> DocIntelResult<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
            code: format!("OUTPUT_DIR_CREATE_{:?}", err.kind()),
        })?;
    }
    let seq = IMAGE_OCR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{}.{}",
        dest.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("docintel_out"),
        std::process::id(),
        unix_now_secs(),
        seq,
    );
    let tmp_path = dest.with_file_name(tmp_name);
    {
        let mut f = File::create(&tmp_path).map_err(|err| DocIntelError::IoFailure {
            code: format!("OUTPUT_TMP_CREATE_{:?}", err.kind()),
        })?;
        f.write_all(bytes).map_err(|err| DocIntelError::IoFailure {
            code: format!("OUTPUT_TMP_WRITE_{:?}", err.kind()),
        })?;
        f.sync_all().map_err(|err| DocIntelError::IoFailure {
            code: format!("OUTPUT_TMP_SYNC_{:?}", err.kind()),
        })?;
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp_path, dest).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        DocIntelError::IoFailure {
            code: format!("OUTPUT_TMP_RENAME_{:?}", err.kind()),
        }
    })
}

/// Ensures we never overwrite any original source input file.
fn safe_non_clobbering_path(candidate: PathBuf, inputs: &[PathBuf]) -> PathBuf {
    let cand_canon = fs::canonicalize(&candidate).ok();
    let collides = inputs.iter().any(|inp| {
        if inp == &candidate {
            return true;
        }
        match (&cand_canon, fs::canonicalize(inp).ok()) {
            (Some(a), Some(b)) => a == &b,
            _ => false,
        }
    });
    if !collides {
        return candidate;
    }
    let stem = candidate
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    let ext = candidate
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("pdf");
    candidate.with_file_name(format!("{stem}_searchable.{ext}"))
}

/// Extracts prominent embedded color photo / diagram bounding box (if any) and writes it as a PNG.
fn maybe_extract_color_figure_png(
    img: &ImageBuffer,
    output_dir: &Path,
    stem: &str,
    page_idx: u32,
    cancel: &CancelToken,
) -> DocIntelResult<Option<PathBuf>> {
    let mask = detect_color_photo_mask(img, 24);
    if mask.color_region_ratio < 0.03 {
        return Ok(None);
    }
    let mut min_x = u32::MAX;
    let mut min_y = u32::MAX;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let tile = mask.tile_size.max(1);
    for ty in 0..mask.rows {
        for tx in 0..mask.cols {
            if mask.is_color_tile[ty * mask.cols + tx] {
                let x0 = (tx as u32).saturating_mul(tile);
                let y0 = (ty as u32).saturating_mul(tile);
                let x1 = x0.saturating_add(tile).min(img.width);
                let y1 = y0.saturating_add(tile).min(img.height);
                min_x = min_x.min(x0);
                min_y = min_y.min(y0);
                max_x = max_x.max(x1);
                max_y = max_y.max(y1);
            }
        }
    }
    if min_x >= max_x || min_y >= max_y {
        return Ok(None);
    }
    let w = img.width.max(1) as f32;
    let h = img.height.max(1) as f32;
    let bbox = NormalizedBBox::new(
        (min_x as f32 / w).clamp(0.0, 0.99),
        (min_y as f32 / h).clamp(0.0, 0.99),
        (max_x as f32 / w).clamp(0.01, 1.0),
        (max_y as f32 / h).clamp(0.01, 1.0),
    )?;
    let cropped = crop_image_to_bounds(img, &bbox, cancel)?;
    let png_bytes = encode_image_bytes(&cropped, ImageFormatKind::Png, 90)?;
    let fig_dir = output_dir.join(format!("{stem}_figures"));
    let fig_path = fig_dir.join(format!("page_{:04}_figure_01.png", page_idx + 1));
    write_bytes_atomic(&fig_path, &png_bytes)?;
    Ok(Some(fig_path))
}

struct ImageFrameWorkJob {
    file_idx: usize,
    frame_idx: u32,
    global_page_index: u32,
    decoded: ImageBuffer,
}

struct ImageFrameWorkResult {
    file_idx: usize,
    global_page_index: u32,
    page_ocr: PageOcrResult,
    was_hit: bool,
    new_cache_sha: Option<String>,
    extracted_figure_path: Option<PathBuf>,
    individual_synth_input: Option<SynthPageInput>,
    combined_synth_input: Option<SynthPageInput>,
    overlay_raster: Option<(Vec<u8>, u32, u32)>,
}

struct ImageFrameRunCtx<'a> {
    request: &'a ImageOcrRequest,
    primary_stem: &'a str,
    extract_figures: bool,
    wants_clean_digital_pdf: bool,
    wants_docx: bool,
    need_overlay_raster: bool,
    synth_store: Option<&'a BlobStore>,
    engine: &'a dyn OcrEngine,
    limits: &'a ResourceLimits,
    cancel: &'a CancelToken,
}

fn process_decoded_image_frame<F>(
    job: ImageFrameWorkJob,
    ctx: &ImageFrameRunCtx<'_>,
    mut cache_probe: F,
) -> DocIntelResult<ImageFrameWorkResult>
where
    F: FnMut(&str, PageIndex) -> Option<PageOcrResult>,
{
    let request = ctx.request;
    let primary_stem = ctx.primary_stem;
    let extract_figures = ctx.extract_figures;
    let wants_clean_digital_pdf = ctx.wants_clean_digital_pdf;
    let wants_docx = ctx.wants_docx;
    let need_overlay_raster = ctx.need_overlay_raster;
    let synth_store = ctx.synth_store;
    let engine = ctx.engine;
    let limits = ctx.limits;
    let cancel = ctx.cancel;
    let (stream_a_visual, stream_b_ocr) = if let Some(ref pre_cfg) = request.preprocess {
        let dual = preprocess_dual_stream(&job.decoded, pre_cfg, limits, cancel)?;
        drop(job.decoded);
        (dual.stream_a_visual, dual.stream_b_ocr)
    } else {
        (job.decoded.clone(), job.decoded)
    };

    let page_idx = PageIndex(job.global_page_index);
    let content_sha = Some(sha256_hex(&stream_b_ocr.data));
    let (page_ocr, was_hit, new_cache_sha) = if let Some(hit) = content_sha
        .as_deref()
        .and_then(|sha| cache_probe(sha, page_idx))
    {
        (hit, true, None)
    } else {
        let mut fresh = engine.recognize_page(&stream_b_ocr, &request.ocr_options, cancel)?;
        fresh.page_index = page_idx;
        (fresh, false, content_sha)
    };
    let w_pt = (stream_b_ocr.width as f32 * 72.0 / request.dpi).max(1.0);
    let h_pt = (stream_b_ocr.height as f32 * 72.0 / request.dpi).max(1.0);
    // Drop Stream B immediately after OCR inference to minimize peak RSS (`10.2.1`).
    drop(stream_b_ocr);

    let extracted_figure_path = if extract_figures {
        if let Some(fig_path) = maybe_extract_color_figure_png(
            &stream_a_visual,
            &request.output_dir,
            primary_stem,
            job.global_page_index,
            cancel,
        )? {
            if request.validate_outputs {
                validate_companion_export_file(
                    &fig_path,
                    OcrExportFormat::ExtractedFigures,
                    limits,
                    cancel,
                )?;
            }
            Some(fig_path)
        } else {
            None
        }
    } else {
        None
    };

    let mut individual_synth_input = None;
    let mut combined_synth_input = None;
    if let Some(store) = synth_store {
        if request.output_mode == ImageOutputMode::IndividualPdfs && wants_clean_digital_pdf {
            let mut ind_ocr = page_ocr.clone();
            ind_ocr.page_index = PageIndex(job.frame_idx);
            let ind_figs = isolate_single_ocr_page_figures(
                PageIndex(job.frame_idx),
                (w_pt, h_pt),
                &ind_ocr,
                &stream_a_visual,
                store,
                limits,
                cancel,
            )?;
            individual_synth_input = Some(SynthPageInput::OcrScan {
                ocr: ind_ocr,
                dim: (w_pt, h_pt),
                isolated_figures: ind_figs,
            });
        }
        if request.output_mode == ImageOutputMode::CombinedPdf || wants_docx {
            let comb_figs = isolate_single_ocr_page_figures(
                page_idx,
                (w_pt, h_pt),
                &page_ocr,
                &stream_a_visual,
                store,
                limits,
                cancel,
            )?;
            combined_synth_input = Some(SynthPageInput::OcrScan {
                ocr: page_ocr.clone(),
                dim: (w_pt, h_pt),
                isolated_figures: comb_figs,
            });
        }
    }

    let overlay_raster = if need_overlay_raster {
        Some((
            stream_a_visual.to_rgb8(),
            stream_a_visual.width,
            stream_a_visual.height,
        ))
    } else {
        None
    };
    drop(stream_a_visual);

    Ok(ImageFrameWorkResult {
        file_idx: job.file_idx,
        global_page_index: job.global_page_index,
        page_ocr,
        was_hit,
        new_cache_sha,
        extracted_figure_path,
        individual_synth_input,
        combined_synth_input,
        overlay_raster,
    })
}

/// Executes end-to-end local OCR on one or more image files (including multi-page TIFFs),
/// generating compressed searchable PDFs, optional TXT/DOCX/JSON/CSV/Markdown/figure exports,
/// and running [`validate_searchable_pdf_output`] on every produced artifact (`v1.2-2.1.1`).
pub fn run_image_ocr_service(
    request: &ImageOcrRequest,
    engine: &dyn OcrEngine,
    cache_db: Option<&LocalDatabase>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<ImageOcrOutputArtifact> {
    let started = Instant::now();
    cancel.check("image_ocr_start")?;
    if request.input_paths.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_IMAGE_OCR_INPUTS",
            "at least one input image file is required",
        ));
    }
    if !request.dpi.is_finite() || request.dpi < 36.0 || request.dpi > 1_200.0 {
        return Err(DocIntelError::invalid_input(
            "INVALID_OCR_DPI",
            "dpi must be within 36.0..=1200.0",
        ));
    }
    request.ocr_options.validate()?;

    fs::create_dir_all(&request.output_dir).map_err(|err| DocIntelError::IoFailure {
        code: format!("IMAGE_OCR_OUTDIR_{:?}", err.kind()),
    })?;

    // Snapshot original input file SHA-256s to prove original files remain untouched.
    let mut input_hashes: Vec<(PathBuf, String)> = Vec::with_capacity(request.input_paths.len());
    for inp in &request.input_paths {
        if !inp.is_file() {
            return Err(DocIntelError::invalid_input(
                "IMAGE_OCR_INPUT_NOT_FOUND",
                "one or more input image files do not exist",
            ));
        }
        input_hashes.push((inp.clone(), sha256_file(inp)?));
    }

    let primary_stem = request
        .output_stem
        .as_deref()
        .map(sanitize_stem)
        .unwrap_or_else(|| {
            let first = request.input_paths[0]
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("ocr_document");
            let suffix = match request.synthesis_mode {
                PdfSynthesisMode::CleanDigitalReconstructed => "digital",
                PdfSynthesisMode::PreserveOriginalScan => "searchable",
                PdfSynthesisMode::EnhancedScanMrc => "enhanced_mrc",
            };
            format!("{}_{}", sanitize_stem(first), suffix)
        });

    let decode_opts = ImageDecodeOptions {
        target_format: PixelFormat::Rgb8,
        normalize_exif: true,
        max_compressed_bytes: Some(limits.max_pdf_file_bytes),
    };
    let extract_figures = request
        .additional_exports
        .contains(&OcrExportFormat::ExtractedFigures);
    let wants_clean_digital_pdf =
        request.synthesis_mode == PdfSynthesisMode::CleanDigitalReconstructed;
    let wants_docx = request.additional_exports.contains(&OcrExportFormat::Docx);
    let wants_html = request.additional_exports.contains(&OcrExportFormat::Html);
    let wants_tsv = request.additional_exports.contains(&OcrExportFormat::Tsv);
    let wants_xlsx = request.additional_exports.contains(&OcrExportFormat::Xlsx);
    let need_synthesis =
        wants_clean_digital_pdf || wants_docx || wants_html || wants_tsv || wants_xlsx;
    let synth_temp = if need_synthesis {
        Some(
            TempWorkspaceManager::new(std::env::temp_dir().join("docintel_ocr_synth"))?
                .create_workspace("img_ocr_synth")?,
        )
    } else {
        None
    };
    let synth_store = match synth_temp.as_ref() {
        Some(tmp) => Some(BlobStore::open(tmp.path())?),
        None => None,
    };

    let mut all_pages: Vec<PageOcrResult> = Vec::new();
    let mut combined_synth_inputs: Vec<SynthPageInput> = Vec::new();
    let mut searchable_pdf_paths: Vec<PathBuf> = Vec::new();
    let mut validations: Vec<OutputValidationReport> = Vec::new();
    let mut extracted_figure_paths: Vec<PathBuf> = Vec::new();
    let mut cache_hits = 0u32;
    let mut global_page_index = 0u32;

    let mut combined_writer =
        if !wants_clean_digital_pdf && request.output_mode == ImageOutputMode::CombinedPdf {
            Some(SearchablePdfWriter::new(request.compression))
        } else {
            None
        };

    // Inspect bounded file sizes & frame counts up front so worker budget scales to multi-frame TIFFs/multi-images.
    let mut file_frame_counts: Vec<u32> = Vec::with_capacity(request.input_paths.len());
    let mut total_frames: u32 = 0;
    for inp_path in &request.input_paths {
        cancel.check("image_ocr_stat")?;
        let file_len = fs::metadata(inp_path)
            .map_err(|err| DocIntelError::IoFailure {
                code: format!("IMAGE_OCR_STAT_{:?}", err.kind()),
            })?
            .len();
        if file_len > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_image_file_bytes",
                file_len,
                limits.max_pdf_file_bytes,
            ));
        }
        let raw_bytes = fs::read(inp_path).map_err(|err| DocIntelError::IoFailure {
            code: format!("IMAGE_OCR_READ_{:?}", err.kind()),
        })?;
        let frame_count = count_image_frames_from_bytes(&raw_bytes, limits)?;
        total_frames = total_frames.saturating_add(frame_count);
        file_frame_counts.push(frame_count);
    }

    let total_frames_usize = usize::try_from(total_frames).unwrap_or(0);
    let (worker_budget, policy) = resolve_ocr_worker_budget(
        request.worker_threads,
        request.device_tier_hint,
        total_frames_usize,
        limits,
    );
    let lang_key = canonical_ocr_language_key(&request.ocr_options.languages);
    let engine_ver = engine.engine_id();
    let need_overlay_raster = !wants_clean_digital_pdf;

    let mut frame_results: Vec<Option<ImageFrameWorkResult>> =
        (0..total_frames_usize).map(|_| None).collect();

    let frame_ctx = ImageFrameRunCtx {
        request,
        primary_stem: &primary_stem,
        extract_figures,
        wants_clean_digital_pdf,
        wants_docx,
        need_overlay_raster,
        synth_store: synth_store.as_ref(),
        engine,
        limits,
        cancel,
    };

    if worker_budget > 1 && total_frames_usize > 1 {
        engine.prewarm_for_workers(worker_budget);

        enum ImgCoordEvent {
            CacheProbe {
                sha: String,
                page_idx: PageIndex,
                reply_tx: mpsc::SyncSender<Option<PageOcrResult>>,
            },
            Done(Box<ImageFrameWorkResult>),
            Failed {
                err: DocIntelError,
            },
        }

        let has_cache_db = cache_db.is_some();
        let mut single_flight = SingleFlightOcrCache::new(cache_db, engine_ver, lang_key.clone());
        let max_in_flight = worker_budget.saturating_mul(2).max(2);
        let worker_abort = AtomicBool::new(false);
        let (work_tx, work_rx) = mpsc::channel::<ImageFrameWorkJob>();
        let work_rx = Mutex::new(work_rx);
        let (event_tx, event_rx) = mpsc::channel::<ImgCoordEvent>();

        let mut cur_file_idx = 0usize;
        let mut cur_frame_idx = 0u32;
        let mut cur_file_bytes: Option<Vec<u8>> = None;
        let mut in_flight = 0usize;
        let mut first_err: Option<DocIntelError> = None;

        std::thread::scope(|scope| {
            for _ in 0..worker_budget {
                let rx_ref = &work_rx;
                let tx_ref = event_tx.clone();
                let abort_ref = &worker_abort;
                let ctx_ref = &frame_ctx;
                scope.spawn(move || loop {
                    if abort_ref.load(Ordering::Acquire) || cancel.is_cancelled() {
                        break;
                    }
                    let job = match rx_ref.lock() {
                        Ok(g) => match g.recv() {
                            Ok(j) => j,
                            Err(_) => break,
                        },
                        Err(_) => break,
                    };
                    if abort_ref.load(Ordering::Acquire) || cancel.is_cancelled() {
                        let _ = tx_ref.send(ImgCoordEvent::Failed {
                            err: DocIntelError::Cancelled {
                                job_id: "image_ocr_worker".to_string(),
                            },
                        });
                        continue;
                    }
                    let res = process_decoded_image_frame(job, ctx_ref, |sha, pidx| {
                        if !has_cache_db {
                            return None;
                        }
                        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
                        if tx_ref
                            .send(ImgCoordEvent::CacheProbe {
                                sha: sha.to_string(),
                                page_idx: pidx,
                                reply_tx,
                            })
                            .is_ok()
                        {
                            reply_rx.recv().ok().flatten()
                        } else {
                            None
                        }
                    });
                    match res {
                        Ok(done) => {
                            let _ = tx_ref.send(ImgCoordEvent::Done(Box::new(done)));
                        }
                        Err(err) => {
                            let _ = tx_ref.send(ImgCoordEvent::Failed { err });
                        }
                    }
                });
            }
            drop(event_tx);

            while (cur_file_idx < request.input_paths.len() && first_err.is_none()) || in_flight > 0
            {
                while in_flight < max_in_flight
                    && cur_file_idx < request.input_paths.len()
                    && first_err.is_none()
                {
                    if let Err(err) = cancel.check("image_ocr_frame") {
                        first_err = Some(err);
                        worker_abort.store(true, Ordering::Release);
                        break;
                    }
                    if cur_frame_idx >= file_frame_counts[cur_file_idx] {
                        cur_file_idx += 1;
                        cur_frame_idx = 0;
                        cur_file_bytes = None;
                        continue;
                    }
                    if cur_file_bytes.is_none() {
                        match fs::read(&request.input_paths[cur_file_idx]) {
                            Ok(bytes) => cur_file_bytes = Some(bytes),
                            Err(err) => {
                                first_err = Some(DocIntelError::IoFailure {
                                    code: format!("IMAGE_OCR_READ_{:?}", err.kind()),
                                });
                                worker_abort.store(true, Ordering::Release);
                                break;
                            }
                        }
                    }
                    if !policy.inter_page_cooldown.is_zero() {
                        std::thread::sleep(policy.inter_page_cooldown);
                    }
                    let decoded = match cur_file_bytes.as_deref() {
                        Some(raw) => match decode_image_frame_from_bytes(
                            raw,
                            cur_frame_idx,
                            &decode_opts,
                            limits,
                            cancel,
                        ) {
                            Ok(d) => d,
                            Err(err) => {
                                first_err = Some(err);
                                worker_abort.store(true, Ordering::Release);
                                break;
                            }
                        },
                        None => continue,
                    };
                    let job = ImageFrameWorkJob {
                        file_idx: cur_file_idx,
                        frame_idx: cur_frame_idx,
                        global_page_index,
                        decoded,
                    };
                    global_page_index += 1;
                    cur_frame_idx += 1;
                    if cur_frame_idx >= file_frame_counts[cur_file_idx] {
                        cur_file_idx += 1;
                        cur_frame_idx = 0;
                        cur_file_bytes = None;
                    }
                    if work_tx.send(job).is_err() {
                        break;
                    }
                    in_flight += 1;
                }

                if first_err.is_some() {
                    break;
                }
                if in_flight == 0 {
                    continue;
                }

                match event_rx.recv() {
                    Ok(ImgCoordEvent::CacheProbe {
                        sha,
                        page_idx,
                        reply_tx,
                    }) => {
                        single_flight.handle_probe(sha, page_idx, reply_tx);
                    }
                    Ok(ImgCoordEvent::Done(done)) => {
                        in_flight = in_flight.saturating_sub(1);
                        single_flight.finish_leader(done.new_cache_sha.as_deref(), &done.page_ocr);
                        let slot = done.global_page_index as usize;
                        if slot < frame_results.len() {
                            frame_results[slot] = Some(*done);
                        }
                    }
                    Ok(ImgCoordEvent::Failed { err }) => {
                        in_flight = in_flight.saturating_sub(1);
                        single_flight.abort_all();
                        if first_err.is_none() {
                            first_err = Some(err);
                            worker_abort.store(true, Ordering::Release);
                        }
                        break;
                    }
                    Err(_) => break,
                }
            }
            single_flight.abort_all();
            drop(work_tx);
        });

        if let Some(err) = first_err {
            return Err(err);
        }
    } else {
        for (file_idx, inp_path) in request.input_paths.iter().enumerate() {
            cancel.check("image_ocr_file")?;
            let raw_bytes = fs::read(inp_path).map_err(|err| DocIntelError::IoFailure {
                code: format!("IMAGE_OCR_READ_{:?}", err.kind()),
            })?;
            let frame_count = file_frame_counts[file_idx];
            for frame_idx in 0..frame_count {
                cancel.check("image_ocr_frame")?;
                let decoded = decode_image_frame_from_bytes(
                    &raw_bytes,
                    frame_idx,
                    &decode_opts,
                    limits,
                    cancel,
                )?;
                let done = process_decoded_image_frame(
                    ImageFrameWorkJob {
                        file_idx,
                        frame_idx,
                        global_page_index,
                        decoded,
                    },
                    &frame_ctx,
                    |sha, pidx| {
                        cache_db.and_then(|db| {
                            lookup_cached_ocr_page(db, sha, engine_ver, &lang_key, pidx)
                        })
                    },
                )?;
                if let (Some(db), Some(sha)) = (cache_db, done.new_cache_sha.as_ref()) {
                    store_cached_ocr_page(db, sha.clone(), engine_ver, &lang_key, &done.page_ocr);
                }
                let slot = global_page_index as usize;
                if slot < frame_results.len() {
                    frame_results[slot] = Some(done);
                }
                global_page_index += 1;
            }
        }
    }

    // Reassemble ordered PDFs, companion synth inputs, and extracted figures strictly in 0..total_frames order.
    let mut individual_writers: Vec<Option<SearchablePdfWriter>> = (0..request.input_paths.len())
        .map(|_| {
            if !wants_clean_digital_pdf && request.output_mode == ImageOutputMode::IndividualPdfs {
                Some(SearchablePdfWriter::new(request.compression))
            } else {
                None
            }
        })
        .collect();
    let mut individual_synth_lists: Vec<Vec<SynthPageInput>> =
        (0..request.input_paths.len()).map(|_| Vec::new()).collect();
    let mut file_has_text_flags: Vec<bool> = vec![false; request.input_paths.len()];

    for done in frame_results.into_iter().flatten() {
        if done.was_hit {
            cache_hits += 1;
        }
        if !done.page_ocr.full_text.trim().is_empty() {
            file_has_text_flags[done.file_idx] = true;
        }
        if let Some(fig) = done.extracted_figure_path {
            extracted_figure_paths.push(fig);
        }
        if let Some(ind_synth) = done.individual_synth_input {
            individual_synth_lists[done.file_idx].push(ind_synth);
        }
        if let Some(comb_synth) = done.combined_synth_input {
            combined_synth_inputs.push(comb_synth);
        }
        if let Some((rgb_bytes, width_px, height_px)) = done.overlay_raster {
            let layer = ocr_page_to_searchable_layer(&done.page_ocr);
            if let Some(ref mut writer) = combined_writer {
                writer.push_rgb_page(
                    SearchableRasterPage {
                        rgb_bytes: &rgb_bytes,
                        width_px,
                        height_px,
                        dpi: request.dpi,
                        words: &layer.words,
                    },
                    cancel,
                )?;
            }
            if let Some(ref mut writer) = individual_writers[done.file_idx] {
                writer.push_rgb_page(
                    SearchableRasterPage {
                        rgb_bytes: &rgb_bytes,
                        width_px,
                        height_px,
                        dpi: request.dpi,
                        words: &layer.words,
                    },
                    cancel,
                )?;
            }
        }
        all_pages.push(done.page_ocr);
    }

    if request.output_mode == ImageOutputMode::IndividualPdfs {
        for (file_idx, inp_path) in request.input_paths.iter().enumerate() {
            let frame_count = file_frame_counts[file_idx];
            let file_stem = inp_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(sanitize_stem)
                .unwrap_or_else(|| format!("image_{:03}", file_idx + 1));
            let suffix = match request.synthesis_mode {
                PdfSynthesisMode::CleanDigitalReconstructed => "digital",
                PdfSynthesisMode::PreserveOriginalScan => "searchable",
                PdfSynthesisMode::EnhancedScanMrc => "enhanced_mrc",
            };
            let pdf_path = safe_non_clobbering_path(
                request.output_dir.join(format!("{file_stem}_{suffix}.pdf")),
                &request.input_paths,
            );
            if let Some(writer) = individual_writers[file_idx].take() {
                writer.finish_to_file_atomic(&pdf_path, limits, cancel)?;
            } else {
                let ind_inputs = std::mem::take(&mut individual_synth_lists[file_idx]);
                let SynthesizedArtifacts {
                    pdf_bytes: pdf_opt, ..
                } = synthesize_reconstructed_pdf_and_docx(
                    &format!("img-ocr-{file_stem}"),
                    &file_stem,
                    ind_inputs,
                    synth_store.as_ref(),
                    SynthesisTargets {
                        emit_pdf: true,
                        emit_docx: false,
                        emit_html: false,
                        emit_tsv: false,
                        emit_xlsx: false,
                    },
                    limits,
                    cancel,
                )?;
                if let Some(bytes) = pdf_opt {
                    write_bytes_atomic(&pdf_path, &bytes)?;
                }
            }
            if request.validate_outputs {
                let (orig_p, orig_sha) = &input_hashes[file_idx];
                let report = validate_searchable_pdf_output(
                    &pdf_path,
                    frame_count,
                    file_has_text_flags[file_idx],
                    Some((orig_p.as_path(), orig_sha.as_str())),
                    limits,
                    cancel,
                )?;
                if !report.passed {
                    return Err(DocIntelError::EngineFailure {
                        subsystem: "core".to_string(),
                        code: "OUTPUT_VALIDATION_FAILED".to_string(),
                        detail: report.issues.join("; "),
                    });
                }
                validations.push(report);
            }
            searchable_pdf_paths.push(pdf_path);
        }
    }

    let SynthesizedArtifacts {
        pdf_bytes: combined_pdf_opt,
        docx_bytes: synthesized_docx_opt,
        html_bytes: synthesized_html_opt,
        tsv_text: synthesized_tsv_opt,
        xlsx_bytes: synthesized_xlsx_opt,
    } = if need_synthesis {
        synthesize_reconstructed_pdf_and_docx(
            &format!("img-ocr-{primary_stem}"),
            &primary_stem,
            combined_synth_inputs,
            synth_store.as_ref(),
            SynthesisTargets {
                emit_pdf: wants_clean_digital_pdf
                    && request.output_mode == ImageOutputMode::CombinedPdf,
                emit_docx: wants_docx,
                emit_html: wants_html,
                emit_tsv: wants_tsv,
                emit_xlsx: wants_xlsx,
            },
            limits,
            cancel,
        )?
    } else {
        SynthesizedArtifacts::default()
    };

    if request.output_mode == ImageOutputMode::CombinedPdf {
        let pdf_path = safe_non_clobbering_path(
            request.output_dir.join(format!("{primary_stem}.pdf")),
            &request.input_paths,
        );
        if let Some(writer) = combined_writer {
            writer.finish_to_file_atomic(&pdf_path, limits, cancel)?;
        } else if let Some(bytes) = combined_pdf_opt {
            write_bytes_atomic(&pdf_path, &bytes)?;
        }
        let any_text = all_pages.iter().any(|p| !p.full_text.trim().is_empty());
        if request.validate_outputs {
            let first_guard = input_hashes.first().map(|(p, s)| (p.as_path(), s.as_str()));
            let report = validate_searchable_pdf_output(
                &pdf_path,
                global_page_index,
                any_text,
                first_guard,
                limits,
                cancel,
            )?;
            if !report.passed {
                return Err(DocIntelError::EngineFailure {
                    subsystem: "core".to_string(),
                    code: "OUTPUT_VALIDATION_FAILED".to_string(),
                    detail: report.issues.join("; "),
                });
            }
            validations.push(report);
        }
        searchable_pdf_paths.push(pdf_path);
    }

    // Companion exports: TXT, DOCX, JSON, CSV, TSV, XLSX, Markdown, HTML5.
    let mut txt_path = None;
    let mut docx_path = None;
    let mut json_path = None;
    let mut csv_paths = Vec::new();
    let mut tsv_paths = Vec::new();
    let mut xlsx_path = None;
    let mut markdown_path = None;
    let mut html_path = None;

    for &fmt in &request.additional_exports {
        cancel.check("image_ocr_export")?;
        match fmt {
            OcrExportFormat::Txt => {
                let mut combined_txt = String::new();
                for (idx, p) in all_pages.iter().enumerate() {
                    if idx > 0 {
                        combined_txt.push_str("\n\n--- Page ");
                        combined_txt.push_str(&(idx + 1).to_string());
                        combined_txt.push_str(" ---\n\n");
                    }
                    combined_txt.push_str(p.full_text.trim());
                }
                let out_path = request.output_dir.join(format!("{primary_stem}.txt"));
                write_bytes_atomic(&out_path, combined_txt.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Txt,
                        limits,
                        cancel,
                    )?;
                }
                txt_path = Some(out_path);
            }
            OcrExportFormat::Json => {
                let json = export_ocr_to_json_pretty(&all_pages, Some(&primary_stem))?;
                let out_path = request.output_dir.join(format!("{primary_stem}.json"));
                write_bytes_atomic(&out_path, json.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Json,
                        limits,
                        cancel,
                    )?;
                }
                json_path = Some(out_path);
            }
            OcrExportFormat::Markdown => {
                let md = export_ocr_to_markdown(&all_pages, true);
                let out_path = request.output_dir.join(format!("{primary_stem}.md"));
                write_bytes_atomic(&out_path, md.as_bytes())?;
                if request.validate_outputs {
                    validate_companion_export_file(
                        &out_path,
                        OcrExportFormat::Markdown,
                        limits,
                        cancel,
                    )?;
                }
                markdown_path = Some(out_path);
            }
            OcrExportFormat::Csv => {
                let mut table_seq = 0usize;
                for (p_idx, page) in all_pages.iter().enumerate() {
                    for tbl in &page.tables {
                        table_seq += 1;
                        let csv_text = tbl.to_csv();
                        let out_path = request.output_dir.join(format!(
                            "{primary_stem}_p{:03}_table_{:02}.csv",
                            p_idx + 1,
                            table_seq
                        ));
                        write_bytes_atomic(&out_path, csv_text.as_bytes())?;
                        if request.validate_outputs {
                            validate_companion_export_file(
                                &out_path,
                                OcrExportFormat::Csv,
                                limits,
                                cancel,
                            )?;
                        }
                        csv_paths.push(out_path);
                    }
                }
            }
            OcrExportFormat::Docx => {
                if let Some(ref docx_bytes) = synthesized_docx_opt {
                    let out_path = request.output_dir.join(format!("{primary_stem}.docx"));
                    write_bytes_atomic(&out_path, docx_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Docx,
                            limits,
                            cancel,
                        )?;
                    }
                    docx_path = Some(out_path);
                }
            }
            OcrExportFormat::Html => {
                if let Some(ref html_bytes) = synthesized_html_opt {
                    let out_path = request.output_dir.join(format!("{primary_stem}.html"));
                    write_bytes_atomic(&out_path, html_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Html,
                            limits,
                            cancel,
                        )?;
                    }
                    html_path = Some(out_path);
                }
            }
            OcrExportFormat::Tsv => {
                if let Some(ref tsv_text) = synthesized_tsv_opt {
                    let out_path = request
                        .output_dir
                        .join(format!("{primary_stem}_tables.tsv"));
                    write_bytes_atomic(&out_path, tsv_text.as_bytes())?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Tsv,
                            limits,
                            cancel,
                        )?;
                    }
                    tsv_paths.push(out_path);
                }
            }
            OcrExportFormat::Xlsx => {
                if let Some(ref xlsx_bytes) = synthesized_xlsx_opt {
                    let out_path = request
                        .output_dir
                        .join(format!("{primary_stem}_tables.xlsx"));
                    write_bytes_atomic(&out_path, xlsx_bytes)?;
                    if request.validate_outputs {
                        validate_companion_export_file(
                            &out_path,
                            OcrExportFormat::Xlsx,
                            limits,
                            cancel,
                        )?;
                    }
                    xlsx_path = Some(out_path);
                }
            }
            OcrExportFormat::ExtractedFigures => {}
        }
    }

    Ok(ImageOcrOutputArtifact {
        searchable_pdf_paths,
        txt_path,
        docx_path,
        json_path,
        csv_paths,
        tsv_paths,
        xlsx_path,
        markdown_path,
        html_path,
        extracted_figure_paths,
        pages: all_pages,
        total_pages_processed: global_page_index,
        cache_hits,
        validations,
        elapsed_ms: started.elapsed().as_secs_f64() * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use docintel_ocr::{
        ExtractedTable, ExtractedTableCell, OcrBlock, OcrBlockKind, OcrLine, OcrWord,
        UncertaintyReport,
    };
    use docintel_types::{Confidence, Provenance};
    use tempfile::tempdir;

    struct DeterministicTestOcrEngine {
        calls: AtomicUsize,
    }

    impl DeterministicTestOcrEngine {
        fn new() -> Self {
            Self {
                calls: AtomicUsize::new(0),
            }
        }
    }

    impl OcrEngine for DeterministicTestOcrEngine {
        fn engine_id(&self) -> &'static str {
            "test_deterministic_ocr_v1"
        }

        fn recognize_page(
            &self,
            img: &ImageBuffer,
            opts: &OcrOptions,
            cancel: &CancelToken,
        ) -> DocIntelResult<PageOcrResult> {
            cancel.check("test_ocr")?;
            let seq = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            let text = format!("InvoicePage{seq} {}x{}", img.width, img.height);
            let bbox = NormalizedBBox::new(0.08, 0.12, 0.85, 0.22)?;
            let word = OcrWord {
                text: text.clone(),
                bbox,
                confidence: Confidence::new(0.95)?,
                provenance: Provenance::RecoveredOcr,
                uncertain: false,
                handwriting_suspected: false,
            };
            let line = OcrLine {
                text: text.clone(),
                words: vec![word],
                bbox,
                confidence: Confidence::new(0.95)?,
                reading_order: 0,
                uncertain: false,
            };
            let block = OcrBlock {
                block_id: "b0".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![line],
                bbox,
                confidence: Confidence::new(0.95)?,
                reading_order: 0,
                column_index: 0,
            };
            let table = ExtractedTable {
                table_id: "t0".to_string(),
                bbox: NormalizedBBox::new(0.08, 0.30, 0.90, 0.55)?,
                rows: 2,
                cols: 2,
                cells: vec![
                    ExtractedTableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        text: "Item".to_string(),
                        bbox: NormalizedBBox::new(0.08, 0.30, 0.45, 0.42)?,
                        confidence: Confidence::new(0.96)?,
                        is_header: true,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    ExtractedTableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        text: "Amount".to_string(),
                        bbox: NormalizedBBox::new(0.45, 0.30, 0.90, 0.42)?,
                        confidence: Confidence::new(0.96)?,
                        is_header: true,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    ExtractedTableCell {
                        row: 1,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        text: format!("Line{seq}"),
                        bbox: NormalizedBBox::new(0.08, 0.42, 0.45, 0.55)?,
                        confidence: Confidence::new(0.94)?,
                        is_header: false,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    ExtractedTableCell {
                        row: 1,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        text: "120.00".to_string(),
                        bbox: NormalizedBBox::new(0.45, 0.42, 0.90, 0.55)?,
                        confidence: Confidence::new(0.94)?,
                        is_header: false,
                        uncertain: false,
                        words: Vec::new(),
                    },
                ],
                has_borders: true,
                has_explicit_borders: true,
                header_fill_rgb: None,
                row_y: Vec::new(),
                col_x: Vec::new(),
                has_header_row: true,
                confidence: Confidence::new(0.95)?,
                provenance: Provenance::RecoveredOcr,
            };
            Ok(PageOcrResult {
                page_index: PageIndex(0),
                engine_id: self.engine_id().to_string(),
                languages_applied: opts.languages.clone(),
                full_text: text,
                blocks: vec![block],
                tables: vec![table],
                formulas: Vec::new(),
                mean_confidence: Confidence::new(0.95)?,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 1.0,
                provenance: Provenance::RecoveredOcr,
            })
        }
    }

    fn make_scan_with_color_figure(w: u32, h: u32, accent: [u8; 3]) -> DocIntelResult<ImageBuffer> {
        let mut rgb = vec![240u8; (w * h * 3) as usize];
        // Embedded color photo block in bottom-right quadrant.
        for y in (h / 2)..(h - 12) {
            for x in (w / 2)..(w - 12) {
                let off = ((y * w + x) as usize) * 3;
                rgb[off..off + 3].copy_from_slice(&accent);
            }
        }
        ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)
    }

    #[test]
    fn single_png_ocr_generates_validated_searchable_pdf_and_all_companion_exports(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let png_path = dir.path().join("invoice_01.png");
        let img = make_scan_with_color_figure(220, 220, [220, 45, 40])?;
        let png_bytes = encode_image_bytes(&img, ImageFormatKind::Png, 90)?;
        fs::write(&png_path, &png_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PNG".into(),
        })?;

        let out_dir = dir.path().join("out");
        let mut req = ImageOcrRequest::new(vec![png_path.clone()], out_dir);
        req.preprocess = Some(OcrPreprocessConfig::default());
        req.additional_exports = vec![
            OcrExportFormat::Txt,
            OcrExportFormat::Docx,
            OcrExportFormat::Json,
            OcrExportFormat::Csv,
            OcrExportFormat::Markdown,
            OcrExportFormat::Html,
            OcrExportFormat::ExtractedFigures,
        ];

        let engine = DeterministicTestOcrEngine::new();
        let db = LocalDatabase::open_in_memory()?;
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        let artifact = run_image_ocr_service(&req, &engine, Some(&db), &limits, &cancel)?;
        assert_eq!(artifact.total_pages_processed, 1);
        assert_eq!(artifact.cache_hits, 0);
        assert_eq!(artifact.searchable_pdf_paths.len(), 1);
        assert_eq!(artifact.validations.len(), 1);
        assert!(artifact.validations[0].passed);
        assert_eq!(artifact.validations[0].original_unchanged, Some(true));
        assert!(artifact.txt_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(artifact.docx_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(artifact.json_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(artifact.markdown_path.as_ref().is_some_and(|p| p.is_file()));
        assert!(artifact.html_path.as_ref().is_some_and(|p| p.is_file()));
        assert_eq!(artifact.csv_paths.len(), 1);
        assert_eq!(artifact.extracted_figure_paths.len(), 1);

        // Second run with same image + SQLite cache hits ocr_page_cache with zero new OCR calls.
        let artifact2 = run_image_ocr_service(&req, &engine, Some(&db), &limits, &cancel)?;
        assert_eq!(artifact2.cache_hits, 1);
        assert_eq!(engine.calls.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn multipage_tiff_and_multi_image_combined_and_individual_modes_work() -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        // 2-page TIFF
        let tiff_path = dir.path().join("scan_multipage.tiff");
        let mut tiff_cursor = Cursor::new(Vec::new());
        {
            let mut enc = tiff::encoder::TiffEncoder::new(&mut tiff_cursor)
                .map_err(|err| DocIntelError::invalid_input("TIFF_ENC", err.to_string()))?;
            let p0 = [230u8, 230, 230].repeat(120 * 100);
            enc.write_image::<tiff::encoder::colortype::RGB8>(120, 100, &p0)
                .map_err(|err| DocIntelError::invalid_input("TIFF_P0", err.to_string()))?;
            let p1 = [210u8, 225, 240].repeat(140 * 110);
            enc.write_image::<tiff::encoder::colortype::RGB8>(140, 110, &p1)
                .map_err(|err| DocIntelError::invalid_input("TIFF_P1", err.to_string()))?;
        }
        fs::write(&tiff_path, tiff_cursor.into_inner()).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_TIFF".into(),
        })?;

        // Extra BMP image
        let bmp_path = dir.path().join("receipt_extra.bmp");
        let bmp_img = make_scan_with_color_figure(100, 100, [40, 180, 60])?;
        fs::write(
            &bmp_path,
            encode_image_bytes(&bmp_img, ImageFormatKind::Bmp, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_BMP".into(),
        })?;

        let engine = DeterministicTestOcrEngine::new();
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        // Combined mode: 2 TIFF frames + 1 BMP -> 1 searchable PDF with 3 pages.
        let combined_req = ImageOcrRequest::new(
            vec![tiff_path.clone(), bmp_path.clone()],
            dir.path().join("combined_out"),
        );
        let combined = run_image_ocr_service(&combined_req, &engine, None, &limits, &cancel)?;
        assert_eq!(combined.total_pages_processed, 3);
        assert_eq!(combined.searchable_pdf_paths.len(), 1);
        assert_eq!(combined.validations[0].page_count, 3);
        assert!(combined.validations[0].passed);

        // Individual mode: 2-page TIFF -> 2-page PDF + BMP -> 1-page PDF.
        let mut indiv_req =
            ImageOcrRequest::new(vec![tiff_path, bmp_path], dir.path().join("indiv_out"));
        indiv_req.output_mode = ImageOutputMode::IndividualPdfs;
        let indiv = run_image_ocr_service(&indiv_req, &engine, None, &limits, &cancel)?;
        assert_eq!(indiv.total_pages_processed, 3);
        assert_eq!(indiv.searchable_pdf_paths.len(), 2);
        assert_eq!(indiv.validations[0].page_count, 2);
        assert_eq!(indiv.validations[1].page_count, 1);
        assert!(indiv.validations.iter().all(|v| v.passed));
        Ok(())
    }

    #[test]
    fn default_image_ocr_auto_orients_90deg_and_deskews_skewed_scans() -> DocIntelResult<()> {
        use docintel_image::{
            estimate_skew_angle, rotate_image_coarse, rotate_image_subpixel, CoarseOrientation,
            DeskewConfig,
        };

        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        let w = 320u32;
        let h = 200u32;
        let mut rgb = vec![248u8; (w * h * 3) as usize];
        for row in 0..8u32 {
            let y0 = 24 + row * 18;
            for y in y0..(y0 + 6).min(h) {
                for x in 28..260u32 {
                    let off = ((y * w + x) * 3) as usize;
                    rgb[off] = 15;
                    rgb[off + 1] = 15;
                    rgb[off + 2] = 15;
                }
            }
        }
        let upright = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let rot90 = rotate_image_coarse(&upright, CoarseOrientation::Deg90Cw)?;
        let tilted = rotate_image_subpixel(&upright, 8.0, &limits, &cancel)?;

        let p_rot = dir.path().join("rot90.png");
        let p_skew = dir.path().join("skew8.png");
        fs::write(
            &p_rot,
            encode_image_bytes(&rot90, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_ROT".into(),
        })?;
        fs::write(
            &p_skew,
            encode_image_bytes(&tilted, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_SKEW".into(),
        })?;

        struct ImageOrientCaptureOcr(std::sync::Mutex<Vec<(u32, u32, f32)>>);
        impl OcrEngine for ImageOrientCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "img_orient_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let skew = estimate_skew_angle(img, &DeskewConfig::default(), cancel)?;
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((img.width, img.height, skew.skew_angle_deg));
                }
                DeterministicTestOcrEngine::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = ImageOrientCaptureOcr(std::sync::Mutex::new(Vec::new()));
        let req = ImageOcrRequest::new(vec![p_rot, p_skew], dir.path().join("out"));
        assert!(req.preprocess.is_some());
        let art = run_image_ocr_service(&req, &engine, None, &limits, &cancel)?;
        assert_eq!(art.total_pages_processed, 2);
        assert!(art.validations[0].passed);

        let seen = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(seen.len(), 2);
        assert!(seen[0].0 > seen[0].1, "rot90 should become landscape");
        assert!(seen[1].2.abs() < 0.7, "skew 8 deg should be < 0.7 deg");
        Ok(())
    }

    #[test]
    fn default_image_ocr_crops_dark_gutter_flattens_keystone_and_falls_back_on_clean_page(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        // Image 1: white page with dark 14% left book-spine gutter (`320x240`).
        let (gw, gh) = (320u32, 240u32);
        let mut gutter_rgb = vec![246u8; (gw * gh * 3) as usize];
        for y in 0..gh {
            for x in 0..45u32 {
                let off = ((y * gw + x) * 3) as usize;
                gutter_rgb[off] = 24;
                gutter_rgb[off + 1] = 24;
                gutter_rgb[off + 2] = 24;
            }
        }
        for row in [60u32, 100, 140] {
            for x in 80..260u32 {
                for y in row..(row + 6) {
                    let off = ((y * gw + x) * 3) as usize;
                    gutter_rgb[off] = 20;
                    gutter_rgb[off + 1] = 20;
                    gutter_rgb[off + 2] = 20;
                }
            }
        }
        let gutter_img = ImageBuffer::new(gw, gh, PixelFormat::Rgb8, gutter_rgb, None)?;
        let p_gutter = dir.path().join("book_gutter.png");
        fs::write(
            &p_gutter,
            encode_image_bytes(&gutter_img, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_GUTTER".into(),
        })?;

        // Image 2: clean borderless white scan (`220x180`) using clean-page fallback.
        let (cw, ch) = (220u32, 180u32);
        let clean_img = ImageBuffer::new(
            cw,
            ch,
            PixelFormat::Rgb8,
            vec![248u8; (cw * ch * 3) as usize],
            None,
        )?;
        let p_clean = dir.path().join("clean_page.png");
        fs::write(
            &p_clean,
            encode_image_bytes(&clean_img, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_CLEAN".into(),
        })?;

        struct ImgDimCaptureOcr(std::sync::Mutex<Vec<(u32, u32)>>);
        impl OcrEngine for ImgDimCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "img_dim_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((img.width, img.height));
                }
                DeterministicTestOcrEngine::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = ImgDimCaptureOcr(std::sync::Mutex::new(Vec::new()));
        let req = ImageOcrRequest::new(vec![p_gutter, p_clean], dir.path().join("out"));
        let art = run_image_ocr_service(&req, &engine, None, &limits, &cancel)?;
        assert_eq!(art.total_pages_processed, 2);
        assert!(art.validations[0].passed);

        let dims = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(dims.len(), 2);
        assert!(
            dims.iter().any(|&(w, h)| w < gw && (w, h) != (cw, ch)),
            "expected one image cropped narrower than left dark gutter ({gw}): {:?}",
            dims
        );
        assert!(
            dims.contains(&(cw, ch)),
            "expected clean-page fallback dimensions ({cw}x{ch}) in {:?}",
            dims
        );
        Ok(())
    }

    #[test]
    fn default_image_ocr_removes_cast_shadows_synthesizes_ffffff_and_preserves_color_photo(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();

        let (w, h) = (260u32, 220u32);
        let mut rgb = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            let yf = y as f32 / h as f32;
            for x in 0..w {
                let xf = x as f32 / w as f32;
                let mut illum = 0.96 - 0.14 * yf;
                if xf + 0.30 * yf > 0.58 {
                    illum *= 0.48;
                }
                let is_text = (y == 44 || y == 45 || y == 82 || y == 83)
                    && (24..220).contains(&x)
                    && (x % 10) < 6;
                let in_photo = (128..196).contains(&x) && (120..190).contains(&y);
                let off = ((y * w + x) * 3) as usize;
                let (r, g, b) = if is_text {
                    (22.0f32, 20.0f32, 18.0f32)
                } else if in_photo {
                    (32.0f32, 110.0f32, 225.0f32)
                } else {
                    (224.0f32, 202.0f32, 168.0f32)
                };
                rgb[off] = (r * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 1] = (g * illum).round().clamp(0.0, 255.0) as u8;
                rgb[off + 2] = (b * illum).round().clamp(0.0, 255.0) as u8;
            }
        }
        let img = ImageBuffer::new(w, h, PixelFormat::Rgb8, rgb, None)?;
        let p_scan = dir.path().join("shadowed_photo_page.png");
        fs::write(&p_scan, encode_image_bytes(&img, ImageFormatKind::Png, 90)?).map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE_SCAN".into(),
            }
        })?;

        type CapturedRgbSamples = Vec<([u8; 3], [u8; 3], [u8; 3])>;
        struct ImgLightCaptureOcr(std::sync::Mutex<CapturedRgbSamples>);
        impl OcrEngine for ImgLightCaptureOcr {
            fn engine_id(&self) -> &'static str {
                "img_light_capture"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let w = img.width as usize;
                let px_at = |x: usize, y: usize| -> [u8; 3] {
                    let off = (y * w + x) * 3;
                    [img.data[off], img.data[off + 1], img.data[off + 2]]
                };
                if let Ok(mut guard) = self.0.lock() {
                    guard.push((px_at(20, 20), px_at(230, 60), px_at(162, 155)));
                }
                DeterministicTestOcrEngine::new().recognize_page(img, opts, cancel)
            }
        }

        let engine = ImgLightCaptureOcr(std::sync::Mutex::new(Vec::new()));
        let req = ImageOcrRequest::new(vec![p_scan], dir.path().join("out"));
        let art = run_image_ocr_service(&req, &engine, None, &limits, &cancel)?;
        assert_eq!(art.total_pages_processed, 1);
        assert!(art.validations[0].passed);

        let samples = engine.0.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].0, [255, 255, 255]);
        assert_eq!(samples[0].1, [255, 255, 255]);
        assert!(samples[0].2[2] > 180 && samples[0].2[0] < 70);

        // Default ImageOcrRequest synthesizes clean `#FFFFFF` digital PDF; PreserveOriginalScan retains raster appearance.
        use docintel_pdf::PdfEngine;
        let pdf_engine = docintel_pdf::PdfiumEngine::discover()?;
        let clean_handle = pdf_engine.open(&art.searchable_pdf_paths[0], &limits)?;
        let clean_rendered = pdf_engine.render_page(
            &clean_handle,
            &docintel_pdf::RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        let clean_white = clean_rendered
            .pixels_rgba
            .chunks_exact(4)
            .filter(|px| px[0] >= 250 && px[1] >= 250 && px[2] >= 250)
            .count();
        assert!(
            clean_white * 2 >= clean_rendered.pixels_rgba.len() / 4,
            "default Image OCR must emit clean #FFFFFF digital canvas, got {clean_white} white px"
        );

        let mut preserve_req = ImageOcrRequest::new(
            vec![dir.path().join("shadowed_photo_page.png")],
            dir.path().join("out_preserve"),
        );
        preserve_req.synthesis_mode = PdfSynthesisMode::PreserveOriginalScan;
        let preserve_art = run_image_ocr_service(&preserve_req, &engine, None, &limits, &cancel)?;
        let pres_handle = pdf_engine.open(&preserve_art.searchable_pdf_paths[0], &limits)?;
        let pres_rendered = pdf_engine.render_page(
            &pres_handle,
            &docintel_pdf::RenderRequest::at_dpi(PageIndex(0), 96),
            &cancel,
        )?;
        assert_ne!(pres_rendered.pixels_rgba, clean_rendered.pixels_rgba);
        Ok(())
    }

    #[test]
    fn parallel_multi_image_pool_preserves_page_order_hits_cache_and_bounds_tier_a(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let mut inputs = Vec::new();
        for idx in 0..4u32 {
            let p = dir.path().join(format!("page_{idx}.png"));
            let mut img = make_scan_with_color_figure(180, 180, [200, 60, 60])?;
            // Inject unique grayscale dot per index so each image hashes uniquely unless repeated.
            img.data[(idx as usize + 5) * 3] = (idx as u8).saturating_mul(40);
            let bytes = encode_image_bytes(&img, ImageFormatKind::Png, 90)?;
            fs::write(&p, bytes).map_err(|_| DocIntelError::IoFailure {
                code: "WRITE_PNG".into(),
            })?;
            inputs.push(p);
        }

        struct OrderedEchoOcrEngine {
            concurrent_peak: std::sync::atomic::AtomicUsize,
            in_flight: std::sync::atomic::AtomicUsize,
            calls: AtomicUsize,
        }
        impl OrderedEchoOcrEngine {
            fn new() -> Self {
                Self {
                    concurrent_peak: std::sync::atomic::AtomicUsize::new(0),
                    in_flight: std::sync::atomic::AtomicUsize::new(0),
                    calls: AtomicUsize::new(0),
                }
            }
        }
        impl OcrEngine for OrderedEchoOcrEngine {
            fn engine_id(&self) -> &'static str {
                "ordered_echo_ocr_v1"
            }

            fn recognize_page(
                &self,
                img: &ImageBuffer,
                opts: &OcrOptions,
                cancel: &CancelToken,
            ) -> DocIntelResult<PageOcrResult> {
                let cur = self.in_flight.fetch_add(1, Ordering::AcqRel) + 1;
                let mut peak = self.concurrent_peak.load(Ordering::Acquire);
                while cur > peak {
                    match self.concurrent_peak.compare_exchange_weak(
                        peak,
                        cur,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    ) {
                        Ok(_) => break,
                        Err(actual) => peak = actual,
                    }
                }
                self.calls.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(12));
                let res = DeterministicTestOcrEngine::new().recognize_page(img, opts, cancel);
                self.in_flight.fetch_sub(1, Ordering::AcqRel);
                res
            }
        }

        let engine = OrderedEchoOcrEngine::new();
        let db = LocalDatabase::open_in_memory()?;
        let limits = ResourceLimits::desktop_default();
        let cancel = CancelToken::new();

        let mut req = ImageOcrRequest::new(inputs.clone(), dir.path().join("out_parallel"));
        req.worker_threads = 3;
        req.preprocess = None;
        let art = run_image_ocr_service(&req, &engine, Some(&db), &limits, &cancel)?;
        assert_eq!(art.total_pages_processed, 4);
        assert_eq!(art.cache_hits, 0);
        for (idx, page) in art.pages.iter().enumerate() {
            assert_eq!(page.page_index.0 as usize, idx);
        }
        assert!(engine.calls.load(Ordering::Relaxed) == 4);

        // Second parallel run hits SQLite SHA-256 cache for all 4 frames with zero OCR calls.
        let mut req2 = ImageOcrRequest::new(inputs, dir.path().join("out_cached"));
        req2.worker_threads = 3;
        req2.preprocess = None;
        let art2 = run_image_ocr_service(&req2, &engine, Some(&db), &limits, &cancel)?;
        assert_eq!(art2.cache_hits, 4);
        assert_eq!(engine.calls.load(Ordering::Relaxed), 4);

        // Tier A hint constrains worker budget cleanly to 1.
        let (tier_a_workers, _) =
            resolve_ocr_worker_budget(4, Some(DeviceTier::LowResourceMobile), 8, &limits);
        assert_eq!(tier_a_workers, 1);
        Ok(())
    }
}

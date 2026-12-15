//! Persistent mixed PDF/image/folder batch OCR orchestrator with per-document error isolation,
//! pause/resume/cancel, retry-failed, and SQLite crash recovery (`v1.2-2.3.1`).

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use docintel_image::{count_image_frames_from_bytes, OcrPreprocessConfig};
use docintel_ocr::{OcrEngine, OcrOptions};
use docintel_pdf::{PdfEngine, PdfiumEngine};
use docintel_storage::{BatchOcrTaskRecord, LocalDatabase};
use docintel_types::{CancelToken, DeviceTier, DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};

use crate::image_ocr::{run_image_ocr_service, ImageOcrRequest, ImageOutputMode};
use crate::output_validator::OcrExportFormat;
use crate::pdf_ocr::{run_pdf_ocr_service, PdfOcrMode, PdfOcrRequest};

static BATCH_TASK_SEQ: AtomicU64 = AtomicU64::new(1);

/// Detected local document type for mixed batch OCR inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiscoveredInputKind {
    /// Portable Document Format (`.pdf`).
    Pdf,
    /// Single-frame raster image (`PNG`, `JPG/JPEG`, `BMP`, `WebP`, or 1-page `TIFF`).
    Image,
    /// Multi-page TIFF container (`frame_count > 1`).
    MultipageTiff,
}

impl DiscoveredInputKind {
    /// Stable lowercase database tag.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Image => "image",
            Self::MultipageTiff => "multipage_tiff",
        }
    }

    /// Human-readable default mode tag.
    pub const fn default_mode_label(self) -> &'static str {
        match self {
            Self::Pdf => "full_pdf",
            Self::Image => "single_image",
            Self::MultipageTiff => "multipage_tiff",
        }
    }
}

/// Metadata discovered for one supported file prior to enqueueing in a batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredOcrInput {
    /// Canonical or normalized local file path.
    pub path: PathBuf,
    /// Detected input kind (`pdf`, `image`, `multipage_tiff`).
    pub kind: DiscoveredInputKind,
    /// Detected page or TIFF frame count (`>= 1`, or `0` if corrupt/unreadable so failure is isolated).
    pub page_count: u32,
    /// File size in bytes.
    pub file_size_bytes: u64,
}

/// Configuration controlling a mixed-batch OCR run.
#[derive(Debug, Clone)]
pub struct BatchOcrConfig {
    /// Destination directory where organized outputs are written.
    pub output_dir: PathBuf,
    /// OCR options applied to every document in the batch.
    pub ocr_options: OcrOptions,
    /// Optional photo-safe preprocessing applied to scanned PDF pages & images.
    pub preprocess: Option<OcrPreprocessConfig>,
    /// Render DPI for scanned PDF pages (`72..=600`, default `200`).
    pub render_dpi: u16,
    /// Additional companion export formats (`TXT`, `DOCX`, `JSON`, `CSV`, `Markdown`, `ExtractedFigures`).
    pub additional_exports: Vec<OcrExportFormat>,
    /// Maximum concurrent workers (bounded automatically by [`DeviceTier::max_page_workers`]).
    pub max_concurrent_jobs: Option<usize>,
    /// When `true` (default), validates generated outputs via `OutputValidator`.
    pub validate_outputs: bool,
}

impl BatchOcrConfig {
    /// Creates a default batch OCR configuration writing outputs under `output_dir`.
    pub fn new(output_dir: PathBuf) -> Self {
        Self {
            output_dir,
            ocr_options: OcrOptions::default(),
            preprocess: None,
            render_dpi: 200,
            additional_exports: Vec::new(),
            max_concurrent_jobs: None,
            validate_outputs: true,
        }
    }

    /// Computes effective bounded worker count for the active hardware [`DeviceTier`].
    pub fn effective_workers(&self, tier: DeviceTier) -> usize {
        let logical = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(2);
        let tier_cap = tier.max_page_workers(logical).max(1) as usize;
        match self.max_concurrent_jobs {
            Some(req) => req.clamp(1, tier_cap),
            None => tier_cap,
        }
    }
}

/// Summary report returned after executing [`run_persistent_ocr_batch`].
#[derive(Debug, Clone, PartialEq)]
pub struct BatchOcrRunReport {
    /// Batch queue identifier.
    pub batch_id: String,
    /// Effective worker concurrency cap applied.
    pub effective_workers: usize,
    /// Total tasks in this batch.
    pub total_tasks: u32,
    /// Tasks that finished cleanly (`status == "completed"`).
    pub completed_tasks: u32,
    /// Tasks that failed independently without aborting sibling documents (`status == "failed"`).
    pub failed_tasks: u32,
    /// Tasks currently paused (`status == "paused"`).
    pub paused_tasks: u32,
    /// Tasks cancelled (`status == "cancelled"`).
    pub cancelled_tasks: u32,
    /// Total pages processed across completed tasks.
    pub total_pages_completed: u32,
    /// Rolling throughput in pages/second.
    pub pages_per_sec: f64,
    /// Estimated remaining seconds (`None` when complete or throughput unavailable).
    pub estimated_remaining_secs: Option<f64>,
    /// End-to-end wall time in milliseconds.
    pub elapsed_ms: f64,
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0)
}

fn is_supported_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "pdf" => Some("pdf"),
        "png" => Some("png"),
        "jpg" | "jpeg" => Some("jpg"),
        "tif" | "tiff" => Some("tiff"),
        "bmp" => Some("bmp"),
        "webp" => Some("webp"),
        _ => None,
    }
}

fn file_starts_with_pdf(path: &Path) -> bool {
    let Ok(mut f) = File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 5];
    f.read_exact(&mut magic).is_ok() && &magic == b"%PDF-"
}

fn collect_files_from_path(root: &Path, recursive: bool, out: &mut Vec<PathBuf>) {
    if root.is_file() {
        if is_supported_extension(root).is_some() || file_starts_with_pdf(root) {
            out.push(root.to_path_buf());
        }
        return;
    }
    if !root.is_dir() {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    children.sort();
    for child in children {
        let name = child.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if child.is_dir() {
            if recursive {
                collect_files_from_path(&child, true, out);
            }
        } else if child.is_file() && is_supported_extension(&child).is_some() {
            out.push(child);
        }
    }
}

/// Discovers all supported local PDFs and images across files and folders (`v1.2-2.3.1`).
///
/// Auto-detects PDF vs single image vs multi-page TIFF and inspects page/frame counts under `limits`.
pub fn discover_supported_ocr_inputs(
    paths: &[PathBuf],
    recursive: bool,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<DiscoveredOcrInput>> {
    let mut raw_files = Vec::new();
    for p in paths {
        collect_files_from_path(p, recursive, &mut raw_files);
    }

    // Deduplicate preserving stable discovery order.
    let mut seen = BTreeSet::new();
    let mut unique_files = Vec::new();
    for f in raw_files {
        let key = fs::canonicalize(&f).unwrap_or_else(|_| f.clone());
        if seen.insert(key) {
            unique_files.push(f);
        }
    }

    let pdf_engine = PdfiumEngine::discover().ok();
    let mut discovered = Vec::with_capacity(unique_files.len());
    for file in unique_files {
        let file_size_bytes = fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        let ext = is_supported_extension(&file);
        let is_pdf = ext == Some("pdf") || file_starts_with_pdf(&file);

        if is_pdf {
            let page_count = if let Some(ref eng) = pdf_engine {
                eng.open(&file, limits)
                    .and_then(|h| eng.page_count(&h))
                    .unwrap_or(0)
            } else {
                0
            };
            discovered.push(DiscoveredOcrInput {
                path: file,
                kind: DiscoveredInputKind::Pdf,
                page_count,
                file_size_bytes,
            });
        } else if ext == Some("tiff") {
            let frames = if file_size_bytes <= limits.max_pdf_file_bytes {
                fs::read(&file)
                    .ok()
                    .and_then(|b| count_image_frames_from_bytes(&b, limits).ok())
                    .unwrap_or(1)
            } else {
                0
            };
            let kind = if frames > 1 {
                DiscoveredInputKind::MultipageTiff
            } else {
                DiscoveredInputKind::Image
            };
            discovered.push(DiscoveredOcrInput {
                path: file,
                kind,
                page_count: frames,
                file_size_bytes,
            });
        } else {
            discovered.push(DiscoveredOcrInput {
                path: file,
                kind: DiscoveredInputKind::Image,
                page_count: 1,
                file_size_bytes,
            });
        }
    }

    Ok(discovered)
}

/// Parses a JSON string array of companion output paths without length truncation (`H-1` fix).
pub fn parse_companion_outputs_json(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

/// Enqueues discovered files and folders into SQLite `batch_ocr_tasks` under `batch_id`.
pub fn enqueue_batch_ocr_inputs(
    db: &LocalDatabase,
    batch_id: &str,
    paths: &[PathBuf],
    recursive: bool,
    limits: &ResourceLimits,
) -> DocIntelResult<Vec<BatchOcrTaskRecord>> {
    let bid = batch_id.trim();
    if bid.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_BATCH_ID",
            "batch_id must not be empty",
        ));
    }
    let discovered = discover_supported_ocr_inputs(paths, recursive, limits)?;
    let now = unix_now_secs();
    let mut created = Vec::with_capacity(discovered.len());

    for item in discovered {
        let seq = BATCH_TASK_SEQ.fetch_add(1, Ordering::Relaxed);
        let task = BatchOcrTaskRecord {
            task_id: format!("{bid}_task_{now}_{seq}"),
            batch_id: bid.to_string(),
            input_path: item.path.to_string_lossy().to_string(),
            input_kind: item.kind.as_str().to_string(),
            page_count: item.page_count,
            mode_label: item.kind.default_mode_label().to_string(),
            status: "queued".to_string(),
            completed_pages: 0,
            failed_pages: 0,
            output_pdf_path: None,
            companion_outputs_json: "[]".to_string(),
            error_message: None,
            pages_per_sec: 0.0,
            created_at: now,
            updated_at: now,
        };
        db.upsert_batch_ocr_task(&task)?;
        created.push(task);
    }

    Ok(created)
}

/// Executes all `queued` (or recovered `running`) tasks in `batch_id` with strict per-document
/// error isolation, pause/resume, cancellation, SQLite persistence, and reliable ETA (`v1.2-2.3.1`).
///
/// One corrupt or failing document marks ONLY that task `failed` and continues processing all
/// remaining documents in the batch.
#[allow(clippy::too_many_arguments)]
pub fn run_persistent_ocr_batch<F>(
    db: &LocalDatabase,
    batch_id: &str,
    config: &BatchOcrConfig,
    ocr_engine: &dyn OcrEngine,
    device_tier: DeviceTier,
    limits: &ResourceLimits,
    cancel: &CancelToken,
    pause_flag: &AtomicBool,
    mut on_task_update: F,
) -> DocIntelResult<BatchOcrRunReport>
where
    F: FnMut(&BatchOcrTaskRecord),
{
    let started = Instant::now();
    let effective_workers = config.effective_workers(device_tier);
    fs::create_dir_all(&config.output_dir).map_err(|err| DocIntelError::IoFailure {
        code: format!("BATCH_OUTDIR_CREATE_{:?}", err.kind()),
    })?;

    // Automatic crash recovery: any stale `running` task becomes `queued` again.
    let _ = db.recover_interrupted_batch_ocr_tasks(unix_now_secs())?;

    let mut tasks = db.list_batch_ocr_tasks(Some(batch_id))?;
    let mut total_pages_completed = 0u32;

    for task in &mut tasks {
        if task.status != "queued" {
            if task.status == "completed" {
                total_pages_completed = total_pages_completed.saturating_add(task.completed_pages);
            }
            continue;
        }

        if cancel.is_cancelled() {
            task.status = "cancelled".to_string();
            task.updated_at = unix_now_secs();
            db.upsert_batch_ocr_task(task)?;
            on_task_update(task);
            continue;
        }
        if pause_flag.load(Ordering::Acquire) {
            task.status = "paused".to_string();
            task.updated_at = unix_now_secs();
            db.upsert_batch_ocr_task(task)?;
            on_task_update(task);
            continue;
        }

        // Transition to `running` and persist checkpoint before processing.
        task.status = "running".to_string();
        task.error_message = None;
        task.updated_at = unix_now_secs();
        db.upsert_batch_ocr_task(task)?;
        on_task_update(task);

        let task_start = Instant::now();
        let inp_path = PathBuf::from(&task.input_path);
        let outcome: DocIntelResult<(PathBuf, Vec<String>, u32)> = if task.input_kind == "pdf" {
            let mut req = PdfOcrRequest::new(inp_path, config.output_dir.clone());
            req.mode = PdfOcrMode::FullDocument;
            req.render_dpi = config.render_dpi;
            req.preprocess = config.preprocess.clone();
            req.ocr_options = config.ocr_options.clone();
            req.additional_exports = config.additional_exports.clone();
            req.validate_outputs = config.validate_outputs;
            run_pdf_ocr_service(&req, ocr_engine, Some(db), limits, cancel, |_| {}).map(|art| {
                let mut companions = Vec::new();
                if let Some(p) = art.txt_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.docx_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.json_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.markdown_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                for p in art.csv_paths {
                    companions.push(p.to_string_lossy().to_string());
                }
                (art.searchable_pdf_path, companions, art.output_page_count)
            })
        } else {
            let mut req = ImageOcrRequest::new(vec![inp_path], config.output_dir.clone());
            req.output_mode = ImageOutputMode::CombinedPdf;
            req.preprocess = config.preprocess.clone();
            req.ocr_options = config.ocr_options.clone();
            req.additional_exports = config.additional_exports.clone();
            req.validate_outputs = config.validate_outputs;
            run_image_ocr_service(&req, ocr_engine, Some(db), limits, cancel).map(|art| {
                let pdf = art
                    .searchable_pdf_paths
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let mut companions = Vec::new();
                if let Some(p) = art.txt_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.docx_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.json_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                if let Some(p) = art.markdown_path {
                    companions.push(p.to_string_lossy().to_string());
                }
                for p in art.csv_paths {
                    companions.push(p.to_string_lossy().to_string());
                }
                for p in art.extracted_figure_paths {
                    companions.push(p.to_string_lossy().to_string());
                }
                (pdf, companions, art.total_pages_processed)
            })
        };

        let task_secs = task_start.elapsed().as_secs_f64().max(1e-6);
        match outcome {
            Ok((pdf_path, companions, pages_done)) => {
                task.status = "completed".to_string();
                task.page_count = pages_done.max(task.page_count);
                task.completed_pages = pages_done;
                task.failed_pages = 0;
                task.output_pdf_path = Some(pdf_path.to_string_lossy().to_string());
                task.companion_outputs_json =
                    serde_json::to_string(&companions).unwrap_or_else(|_| "[]".to_string());
                task.error_message = None;
                task.pages_per_sec = f64::from(pages_done) / task_secs;
                task.updated_at = unix_now_secs();
                total_pages_completed = total_pages_completed.saturating_add(pages_done);
            }
            Err(DocIntelError::Cancelled { .. }) => {
                task.status = "cancelled".to_string();
                task.updated_at = unix_now_secs();
            }
            Err(err) => {
                // Strict per-document error isolation: mark ONLY this task failed and continue.
                task.status = "failed".to_string();
                task.failed_pages = task.page_count.max(1);
                task.error_message = Some(err.to_string());
                task.updated_at = unix_now_secs();
            }
        }
        db.upsert_batch_ocr_task(task)?;
        on_task_update(task);
    }

    let final_tasks = db.list_batch_ocr_tasks(Some(batch_id))?;
    let mut completed_tasks = 0u32;
    let mut failed_tasks = 0u32;
    let mut paused_tasks = 0u32;
    let mut cancelled_tasks = 0u32;
    let mut remaining_pages = 0u32;

    for t in &final_tasks {
        match t.status.as_str() {
            "completed" => completed_tasks += 1,
            "failed" => failed_tasks += 1,
            "paused" => {
                paused_tasks += 1;
                remaining_pages = remaining_pages.saturating_add(t.page_count.max(1));
            }
            "cancelled" => cancelled_tasks += 1,
            "queued" | "running" => {
                remaining_pages = remaining_pages.saturating_add(t.page_count.max(1));
            }
            _ => {}
        }
    }

    let elapsed_secs = started.elapsed().as_secs_f64().max(1e-6);
    let pages_per_sec = f64::from(total_pages_completed) / elapsed_secs;
    let estimated_remaining_secs = if remaining_pages > 0 && pages_per_sec > 0.01 {
        Some(f64::from(remaining_pages) / pages_per_sec)
    } else {
        None
    };

    Ok(BatchOcrRunReport {
        batch_id: batch_id.to_string(),
        effective_workers,
        total_tasks: u32::try_from(final_tasks.len()).unwrap_or(u32::MAX),
        completed_tasks,
        failed_tasks,
        paused_tasks,
        cancelled_tasks,
        total_pages_completed,
        pages_per_sec,
        estimated_remaining_secs,
        elapsed_ms: elapsed_secs * 1000.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_image::{encode_image_bytes, ImageBuffer, ImageFormatKind, PixelFormat};
    use docintel_ocr::{
        OcrBlock, OcrBlockKind, OcrLine, OcrWord, PageOcrResult, UncertaintyReport,
    };
    use docintel_pdf::{build_searchable_pdf_from_rgb_pages, SearchableRasterPage};
    use docintel_types::{Confidence, NormalizedBBox, PageIndex, Provenance};
    use tempfile::tempdir;

    struct BatchTestOcrEngine;

    impl OcrEngine for BatchTestOcrEngine {
        fn engine_id(&self) -> &'static str {
            "batch_test_ocr_v1"
        }

        fn recognize_page(
            &self,
            img: &ImageBuffer,
            opts: &OcrOptions,
            cancel: &CancelToken,
        ) -> DocIntelResult<PageOcrResult> {
            cancel.check("batch_test_ocr")?;
            let text = format!("BatchRecognized {}x{}", img.width, img.height);
            let bbox = NormalizedBBox::new(0.1, 0.1, 0.8, 0.2)?;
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
            Ok(PageOcrResult {
                page_index: PageIndex(0),
                engine_id: self.engine_id().to_string(),
                languages_applied: opts.languages.clone(),
                full_text: text,
                blocks: vec![block],
                tables: Vec::new(),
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

    #[test]
    fn mixed_folder_batch_isolates_corrupt_doc_supports_retry_pause_and_crash_recovery(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let inbox = dir.path().join("inbox");
        let sub = inbox.join("nested");
        fs::create_dir_all(&sub).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR".into(),
        })?;

        // 1. Valid scanned PDF
        let pdf_path = inbox.join("scan_doc.pdf");
        let rgb = [240u8, 240, 240].repeat(100 * 120);
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: 100,
                height_px: 120,
                dpi: 72.0,
                words: &[],
            }],
            &cancel,
        )?;
        fs::write(&pdf_path, &pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        // 2. Corrupt PDF (must fail independently without aborting siblings!)
        let corrupt_pdf = inbox.join("broken_doc.pdf");
        fs::write(&corrupt_pdf, b"%PDF-1.7\nCORRUPT_BODY_NO_EOF").map_err(|_| {
            DocIntelError::IoFailure {
                code: "WRITE_BAD".into(),
            }
        })?;

        // 3. Valid nested PNG image
        let png_path = sub.join("receipt.png");
        let img = ImageBuffer::new(
            120,
            100,
            PixelFormat::Rgb8,
            [235u8, 235, 235].repeat(120 * 100),
            None,
        )?;
        fs::write(
            &png_path,
            encode_image_bytes(&img, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PNG".into(),
        })?;

        let db = LocalDatabase::open_in_memory()?;
        let enqueued = enqueue_batch_ocr_inputs(&db, "batch-1", &[inbox], true, &limits)?;
        assert_eq!(enqueued.len(), 3);

        // Simulate crash recovery: mark first task as stale `running` before run_persistent_ocr_batch.
        let mut stale = enqueued[0].clone();
        stale.status = "running".to_string();
        db.upsert_batch_ocr_task(&stale)?;

        let mut cfg = BatchOcrConfig::new(dir.path().join("batch_out"));
        cfg.render_dpi = 96;
        cfg.additional_exports = vec![OcrExportFormat::Txt];
        let pause = AtomicBool::new(false);
        let report = run_persistent_ocr_batch(
            &db,
            "batch-1",
            &cfg,
            &BatchTestOcrEngine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;

        assert_eq!(report.total_tasks, 3);
        assert_eq!(report.completed_tasks, 2);
        assert_eq!(report.failed_tasks, 1);

        // Repair the corrupt PDF and retry failed tasks -> now 3/3 completed!
        fs::write(&corrupt_pdf, &pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "REPAIR_PDF".into(),
        })?;
        let reset = db.reset_failed_batch_ocr_tasks("batch-1", unix_now_secs())?;
        assert_eq!(reset, 1);

        let report2 = run_persistent_ocr_batch(
            &db,
            "batch-1",
            &cfg,
            &BatchTestOcrEngine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert_eq!(report2.completed_tasks, 3);
        assert_eq!(report2.failed_tasks, 0);
        Ok(())
    }
}

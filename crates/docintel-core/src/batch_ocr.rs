//! Persistent mixed PDF/image/folder batch OCR orchestrator with per-document error isolation,
//! pause/resume/cancel, retry-failed, and SQLite crash recovery (`v1.2-2.3.1`).

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use docintel_image::{count_image_frames_from_bytes, OcrPreprocessConfig};
use docintel_ocr::{OcrEngine, OcrOptions};
use docintel_pdf::{PdfEngine, PdfiumEngine};
use docintel_storage::{BatchOcrTaskRecord, LocalDatabase};
use docintel_types::{CancelToken, DeviceTier, DocIntelError, DocIntelResult, ResourceLimits};
use serde::{Deserialize, Serialize};

use crate::image_ocr::{run_image_ocr_service, ImageOcrRequest, ImageOutputMode};
use crate::output_validator::OcrExportFormat;
use crate::pdf_ocr::{run_pdf_ocr_service, PdfOcrMode, PdfOcrRequest, PdfSynthesisMode};
use crate::power::{
    evaluate_memory_pressure, evaluate_power_thermal_policy, probe_device_power_snapshot,
    sample_process_rss_bytes, MemoryPressureLevel, ThermalState,
};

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
    /// Clean `#FFFFFF` digital reconstructed PDF (default) vs original-scan raster overlay.
    pub synthesis_mode: PdfSynthesisMode,
    /// OCR options applied to every document in the batch.
    pub ocr_options: OcrOptions,
    /// Optional photo-safe preprocessing applied to scanned PDF pages & images.
    pub preprocess: Option<OcrPreprocessConfig>,
    /// Render DPI for scanned PDF pages (`72..=600`, default `200`).
    pub render_dpi: u16,
    /// Additional companion export formats (`TXT`, `DOCX`, `JSON`, `CSV`, `TSV`, `XLSX`, `Markdown`, `HTML`, `ExtractedFigures`).
    pub additional_exports: Vec<OcrExportFormat>,
    /// Maximum concurrent workers (bounded automatically by [`DeviceTier::max_page_workers`]).
    pub max_concurrent_jobs: Option<usize>,
    /// Optional explicit resident-memory ceiling in bytes; when exceeded, batch dispatch pauses cleanly at checkpoint.
    pub max_rss_bytes: Option<u64>,
    /// When `true` (default), validates generated outputs via `OutputValidator`.
    pub validate_outputs: bool,
}

impl BatchOcrConfig {
    /// Creates a default batch OCR configuration writing outputs under `output_dir`.
    pub fn new(output_dir: PathBuf) -> Self {
        Self {
            output_dir,
            synthesis_mode: PdfSynthesisMode::default(),
            ocr_options: OcrOptions::default(),
            preprocess: None,
            render_dpi: 200,
            additional_exports: Vec::new(),
            max_concurrent_jobs: None,
            max_rss_bytes: None,
            validate_outputs: true,
        }
    }

    fn rss_budget_override_mb(&self) -> Option<u32> {
        self.max_rss_bytes
            .map(|bytes| u32::try_from((bytes / (1024 * 1024)).max(1)).unwrap_or(u32::MAX))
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
    /// `true` when remaining queued tasks were paused cleanly to stay within RSS/thermal caps (`1.2.2`).
    pub paused_for_memory_pressure: bool,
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
        } else if child.is_file()
            && (is_supported_extension(&child).is_some() || file_starts_with_pdf(&child))
        {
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
    let existing = db.list_batch_ocr_tasks(Some(bid))?;
    let mut active_or_done: BTreeSet<String> = existing
        .into_iter()
        .filter(|t| {
            matches!(
                t.status.as_str(),
                "queued" | "running" | "paused" | "completed"
            )
        })
        .map(|t| {
            let p = PathBuf::from(&t.input_path);
            fs::canonicalize(&p)
                .unwrap_or(p)
                .to_string_lossy()
                .to_string()
        })
        .collect();

    let now = unix_now_secs();
    let mut created = Vec::with_capacity(discovered.len());

    for item in discovered {
        let canon = fs::canonicalize(&item.path)
            .unwrap_or_else(|_| item.path.clone())
            .to_string_lossy()
            .to_string();
        if !active_or_done.insert(canon) {
            continue;
        }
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

#[derive(Debug, Clone, Copy)]
struct BatchRuntimePolicy {
    worker_cap: usize,
    cooldown: Duration,
    pause_for_pressure: bool,
}

fn evaluate_batch_runtime_policy(
    config: &BatchOcrConfig,
    tier: DeviceTier,
    effective_workers: usize,
) -> BatchRuntimePolicy {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    let mut snap = probe_device_power_snapshot();
    if snap.process_rss_bytes.is_none() {
        snap.process_rss_bytes = sample_process_rss_bytes();
    }
    let decision = evaluate_power_thermal_policy(&snap, tier, logical, None);
    let mem = evaluate_memory_pressure(
        snap.process_rss_bytes,
        tier,
        config.rss_budget_override_mb(),
    );
    let exact_byte_cap_hit = matches!(
        (config.max_rss_bytes, snap.process_rss_bytes),
        (Some(cap), Some(rss)) if rss >= cap
    );
    let pause_for_pressure = exact_byte_cap_hit
        || mem.level == MemoryPressureLevel::Critical
        || decision.should_pause_for_memory_pressure
        || decision.should_pause_for_critical_thermal;
    if pause_for_pressure {
        return BatchRuntimePolicy {
            worker_cap: 0,
            cooldown: decision.inter_page_cooldown,
            pause_for_pressure: true,
        };
    }
    let worker_cap = if mem.level == MemoryPressureLevel::Elevated
        || decision.memory_pressure == MemoryPressureLevel::Elevated
        || decision.thermal_state >= ThermalState::Serious
    {
        1
    } else {
        effective_workers.min(decision.max_workers.max(1))
    };
    BatchRuntimePolicy {
        worker_cap,
        cooldown: decision.inter_page_cooldown,
        pause_for_pressure: false,
    }
}

fn build_task_output_stems(tasks: &[BatchOcrTaskRecord]) -> Vec<Option<String>> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    let raw_stems: Vec<String> = tasks
        .iter()
        .map(|t| {
            let stem = Path::new(&t.input_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("document");
            let clean: String = stem
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            let norm = clean.trim_matches('_').to_ascii_lowercase();
            let resolved = if norm.is_empty() {
                "document".to_string()
            } else {
                norm
            };
            *counts.entry(resolved.clone()).or_insert(0) += 1;
            resolved
        })
        .collect();

    raw_stems
        .into_iter()
        .enumerate()
        .map(|(idx, stem)| {
            if counts.get(&stem).copied().unwrap_or(0) > 1 {
                Some(format!("{stem}_t{}_searchable", idx + 1))
            } else {
                None
            }
        })
        .collect()
}

fn collect_companion_paths(
    single_paths: impl IntoIterator<Item = Option<PathBuf>>,
    multi_paths: impl IntoIterator<Item = Vec<PathBuf>>,
) -> Vec<String> {
    let mut companions = Vec::new();
    for opt in single_paths.into_iter().flatten() {
        companions.push(opt.to_string_lossy().to_string());
    }
    for group in multi_paths {
        for p in group {
            companions.push(p.to_string_lossy().to_string());
        }
    }
    companions
}

#[allow(clippy::too_many_arguments)]
fn execute_single_batch_task(
    task: &BatchOcrTaskRecord,
    output_stem: Option<String>,
    config: &BatchOcrConfig,
    ocr_engine: &dyn OcrEngine,
    cache_db: Option<&LocalDatabase>,
    limits: &ResourceLimits,
    cancel: &CancelToken,
    on_progress: &mut dyn FnMut(u32, f64),
) -> DocIntelResult<(PathBuf, Vec<String>, u32)> {
    let inp_path = PathBuf::from(&task.input_path);
    if task.input_kind == "pdf" {
        let mut req = PdfOcrRequest::new(inp_path, config.output_dir.clone());
        req.output_stem = output_stem;
        req.mode = PdfOcrMode::FullDocument;
        req.synthesis_mode = config.synthesis_mode;
        req.render_dpi = config.render_dpi;
        // Avoid nested thread oversubscription when the outer batch worker pool is active.
        req.worker_threads = 1;
        req.preprocess = config.preprocess.clone();
        req.ocr_options = config.ocr_options.clone();
        req.additional_exports = config.additional_exports.clone();
        req.validate_outputs = config.validate_outputs;
        let art = run_pdf_ocr_service(&req, ocr_engine, cache_db, limits, cancel, |prog| {
            on_progress(prog.completed_pages, prog.pages_per_sec);
        })?;
        let companions = collect_companion_paths(
            [
                art.txt_path,
                art.docx_path,
                art.json_path,
                art.markdown_path,
                art.html_path,
                art.xlsx_path,
            ],
            [art.csv_paths, art.tsv_paths],
        );
        Ok((art.searchable_pdf_path, companions, art.output_page_count))
    } else {
        let mut req = ImageOcrRequest::new(vec![inp_path], config.output_dir.clone());
        req.output_stem = output_stem;
        req.output_mode = ImageOutputMode::CombinedPdf;
        req.synthesis_mode = config.synthesis_mode;
        req.worker_threads = 1;
        req.preprocess = config.preprocess.clone();
        req.ocr_options = config.ocr_options.clone();
        req.additional_exports = config.additional_exports.clone();
        req.validate_outputs = config.validate_outputs;
        let art = run_image_ocr_service(&req, ocr_engine, cache_db, limits, cancel)?;
        let pdf = art
            .searchable_pdf_paths
            .into_iter()
            .next()
            .unwrap_or_default();
        let companions = collect_companion_paths(
            [
                art.txt_path,
                art.docx_path,
                art.json_path,
                art.markdown_path,
                art.html_path,
                art.xlsx_path,
            ],
            [art.csv_paths, art.tsv_paths, art.extracted_figure_paths],
        );
        Ok((pdf, companions, art.total_pages_processed))
    }
}

fn apply_task_outcome(
    task: &mut BatchOcrTaskRecord,
    outcome: DocIntelResult<(PathBuf, Vec<String>, u32)>,
    task_secs: f64,
) -> u32 {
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
            task.pages_per_sec = f64::from(pages_done) / task_secs.max(1e-6);
            task.updated_at = unix_now_secs();
            pages_done
        }
        Err(DocIntelError::Cancelled { .. }) => {
            task.status = "cancelled".to_string();
            task.updated_at = unix_now_secs();
            0
        }
        Err(err) => {
            // Strict per-document error isolation: mark ONLY this task failed and continue.
            task.status = "failed".to_string();
            task.failed_pages = task.page_count.max(1);
            task.error_message = Some(err.to_string());
            task.updated_at = unix_now_secs();
            0
        }
    }
}

enum WorkerMsg {
    Progress {
        idx: usize,
        completed_pages: u32,
        pages_per_sec: f64,
    },
    Finished {
        idx: usize,
        outcome: DocIntelResult<(PathBuf, Vec<String>, u32)>,
        elapsed_secs: f64,
    },
}

/// Executes all `queued` (plus crash-recovered `running` and unpaused `paused`) tasks in `batch_id`
/// with bounded concurrency, live SQLite progress checkpoints, RSS/thermal memory backoff, pause/resume,
/// cancellation, and strict per-document error isolation (`1.2.2`).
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

    // Crash recovery + automatic resume of previously paused tasks when not currently paused.
    let now = unix_now_secs();
    let _ = db.recover_interrupted_batch_ocr_tasks(now)?;
    if !pause_flag.load(Ordering::Acquire) {
        let _ = db.resume_paused_batch_ocr_tasks(batch_id, now)?;
    }

    let mut tasks = db.list_batch_ocr_tasks(Some(batch_id))?;
    let stems = build_task_output_stems(&tasks);
    let mut total_pages_completed = 0u32;
    let mut queued_indices = Vec::new();
    for (idx, task) in tasks.iter().enumerate() {
        if task.status == "queued" {
            queued_indices.push(idx);
        } else if task.status == "completed" {
            total_pages_completed = total_pages_completed.saturating_add(task.completed_pages);
        }
    }

    let initial_policy = evaluate_batch_runtime_policy(config, device_tier, effective_workers);
    let mut paused_for_memory_pressure = initial_policy.pause_for_pressure;
    let mut next_cursor = 0usize;

    if !initial_policy.pause_for_pressure
        && initial_policy.worker_cap > 1
        && queued_indices.len() > 1
    {
        // Bounded multi-worker execution backed by a single coordinator thread owning SQLite state.
        let mut active_workers = 0usize;
        std::thread::scope(|scope| -> DocIntelResult<()> {
            let (tx, rx) = mpsc::channel::<WorkerMsg>();
            loop {
                let policy = evaluate_batch_runtime_policy(config, device_tier, effective_workers);
                if policy.pause_for_pressure {
                    paused_for_memory_pressure = true;
                }
                while !cancel.is_cancelled()
                    && !pause_flag.load(Ordering::Acquire)
                    && !policy.pause_for_pressure
                    && active_workers < policy.worker_cap
                    && next_cursor < queued_indices.len()
                {
                    if policy.cooldown > Duration::ZERO && next_cursor > 0 {
                        std::thread::sleep(policy.cooldown);
                    }
                    let idx = queued_indices[next_cursor];
                    next_cursor += 1;

                    tasks[idx].status = "running".to_string();
                    tasks[idx].error_message = None;
                    tasks[idx].updated_at = unix_now_secs();
                    db.upsert_batch_ocr_task(&tasks[idx])?;
                    on_task_update(&tasks[idx]);

                    let task_snapshot = tasks[idx].clone();
                    let stem_snapshot = stems[idx].clone();
                    let db_path = db.database_path().map(Path::to_path_buf);
                    let worker_tx = tx.clone();
                    active_workers += 1;

                    scope.spawn(move || {
                        let task_start = Instant::now();
                        let worker_db =
                            db_path.as_deref().and_then(|p| LocalDatabase::open(p).ok());
                        let mut progress_cb = |done_pages: u32, pps: f64| {
                            let _ = worker_tx.send(WorkerMsg::Progress {
                                idx,
                                completed_pages: done_pages,
                                pages_per_sec: pps,
                            });
                        };
                        let outcome = execute_single_batch_task(
                            &task_snapshot,
                            stem_snapshot,
                            config,
                            ocr_engine,
                            worker_db.as_ref(),
                            limits,
                            cancel,
                            &mut progress_cb,
                        );
                        let _ = worker_tx.send(WorkerMsg::Finished {
                            idx,
                            outcome,
                            elapsed_secs: task_start.elapsed().as_secs_f64(),
                        });
                    });
                }

                if active_workers == 0 {
                    break;
                }

                match rx.recv() {
                    Ok(WorkerMsg::Progress {
                        idx,
                        completed_pages,
                        pages_per_sec,
                    }) => {
                        tasks[idx].completed_pages = completed_pages;
                        tasks[idx].pages_per_sec = pages_per_sec;
                        tasks[idx].updated_at = unix_now_secs();
                        db.upsert_batch_ocr_task(&tasks[idx])?;
                        on_task_update(&tasks[idx]);
                    }
                    Ok(WorkerMsg::Finished {
                        idx,
                        outcome,
                        elapsed_secs,
                    }) => {
                        active_workers -= 1;
                        let pages_done = apply_task_outcome(&mut tasks[idx], outcome, elapsed_secs);
                        total_pages_completed = total_pages_completed.saturating_add(pages_done);
                        db.upsert_batch_ocr_task(&tasks[idx])?;
                        on_task_update(&tasks[idx]);
                    }
                    Err(_) => break,
                }
            }
            Ok(())
        })?;
    } else if !initial_policy.pause_for_pressure {
        // Serial execution reuses `Some(db)` for direct SQLite `ocr_page_cache` hits.
        while next_cursor < queued_indices.len() {
            let policy = evaluate_batch_runtime_policy(config, device_tier, effective_workers);
            if policy.pause_for_pressure {
                paused_for_memory_pressure = true;
                break;
            }
            if cancel.is_cancelled() || pause_flag.load(Ordering::Acquire) {
                break;
            }
            if policy.cooldown > Duration::ZERO && next_cursor > 0 {
                std::thread::sleep(policy.cooldown);
            }
            let idx = queued_indices[next_cursor];
            next_cursor += 1;

            tasks[idx].status = "running".to_string();
            tasks[idx].error_message = None;
            tasks[idx].updated_at = unix_now_secs();
            db.upsert_batch_ocr_task(&tasks[idx])?;
            on_task_update(&tasks[idx]);

            let task_start = Instant::now();
            let task_snapshot = tasks[idx].clone();
            let mut progress_cb = |done_pages: u32, pps: f64| {
                tasks[idx].completed_pages = done_pages;
                tasks[idx].pages_per_sec = pps;
                tasks[idx].updated_at = unix_now_secs();
                let _ = db.upsert_batch_ocr_task(&tasks[idx]);
                on_task_update(&tasks[idx]);
            };
            let outcome = execute_single_batch_task(
                &task_snapshot,
                stems[idx].clone(),
                config,
                ocr_engine,
                Some(db),
                limits,
                cancel,
                &mut progress_cb,
            );
            let pages_done =
                apply_task_outcome(&mut tasks[idx], outcome, task_start.elapsed().as_secs_f64());
            total_pages_completed = total_pages_completed.saturating_add(pages_done);
            db.upsert_batch_ocr_task(&tasks[idx])?;
            on_task_update(&tasks[idx]);
        }
    }

    // Persist clean paused/cancelled state for any remaining un-dispatched tasks.
    while next_cursor < queued_indices.len() {
        let idx = queued_indices[next_cursor];
        next_cursor += 1;
        if cancel.is_cancelled() {
            tasks[idx].status = "cancelled".to_string();
        } else if pause_flag.load(Ordering::Acquire) || paused_for_memory_pressure {
            tasks[idx].status = "paused".to_string();
            if paused_for_memory_pressure {
                tasks[idx].error_message = Some(
                    "Paused cleanly under RSS/thermal memory cap; resume when memory frees."
                        .to_string(),
                );
            }
        }
        tasks[idx].updated_at = unix_now_secs();
        db.upsert_batch_ocr_task(&tasks[idx])?;
        on_task_update(&tasks[idx]);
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
        paused_for_memory_pressure,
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

    #[test]
    fn pause_resume_cancel_rss_cap_collision_safe_stems_and_dedup_harden_batch(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let inbox = dir.path().join("inbox");
        let dir_a = inbox.join("dept_a");
        let dir_b = inbox.join("dept_b");
        fs::create_dir_all(&dir_a).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR_A".into(),
        })?;
        fs::create_dir_all(&dir_b).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR_B".into(),
        })?;

        let img = ImageBuffer::new(
            120,
            90,
            PixelFormat::Rgb8,
            [232u8, 232, 232].repeat(120 * 90),
            None,
        )?;
        let png_bytes = encode_image_bytes(&img, ImageFormatKind::Png, 90)?;
        fs::write(dir_a.join("invoice.png"), &png_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_A".into(),
        })?;
        fs::write(dir_b.join("invoice.png"), &png_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_B".into(),
        })?;
        fs::write(dir_b.join("receipt.png"), &png_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_C".into(),
        })?;

        let db = LocalDatabase::open_in_memory()?;
        let added1 = enqueue_batch_ocr_inputs(
            &db,
            "batch-harden",
            std::slice::from_ref(&inbox),
            true,
            &limits,
        )?;
        assert_eq!(added1.len(), 3);
        // Re-scanning the same folder skips duplicates while preserving existing tasks.
        let added2 = enqueue_batch_ocr_inputs(&db, "batch-harden", &[inbox], true, &limits)?;
        assert_eq!(added2.len(), 0);

        let mut cfg = BatchOcrConfig::new(dir.path().join("out"));
        cfg.max_concurrent_jobs = Some(2);

        // 1. User pause_flag = true cleanly marks remaining queued tasks as `paused`.
        let pause = AtomicBool::new(true);
        let rep_paused = run_persistent_ocr_batch(
            &db,
            "batch-harden",
            &cfg,
            &BatchTestOcrEngine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert_eq!(rep_paused.paused_tasks, 3);
        assert_eq!(rep_paused.completed_tasks, 0);

        // 2. RSS cap enforcement pauses dispatch cleanly when max_rss_bytes is below host RSS.
        pause.store(false, Ordering::Release);
        if crate::power::sample_process_rss_bytes().is_some() {
            cfg.max_rss_bytes = Some(1);
            let rep_rss = run_persistent_ocr_batch(
                &db,
                "batch-harden",
                &cfg,
                &BatchTestOcrEngine,
                DeviceTier::HighSpecDesktop,
                &limits,
                &cancel,
                &pause,
                |_| {},
            )?;
            assert!(rep_rss.paused_for_memory_pressure);
            assert_eq!(rep_rss.paused_tasks, 3);
        }

        // 3. Clearing cap & running with pause=false auto-resumes all paused tasks -> 3 distinct PDFs!
        cfg.max_rss_bytes = None;
        let rep_done = run_persistent_ocr_batch(
            &db,
            "batch-harden",
            &cfg,
            &BatchTestOcrEngine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert!(!rep_done.paused_for_memory_pressure);
        assert_eq!(rep_done.completed_tasks, 3);
        assert_eq!(rep_done.paused_tasks, 0);

        let tasks = db.list_batch_ocr_tasks(Some("batch-harden"))?;
        let out_paths: BTreeSet<String> = tasks
            .iter()
            .filter_map(|t| t.output_pdf_path.clone())
            .collect();
        assert_eq!(
            out_paths.len(),
            3,
            "colliding nested filenames must produce distinct output PDFs: {out_paths:?}"
        );
        for p in out_paths {
            assert!(Path::new(&p).is_file());
        }
        Ok(())
    }

    struct CountingTableBatchOcrEngine {
        calls: AtomicU64,
    }

    impl OcrEngine for CountingTableBatchOcrEngine {
        fn engine_id(&self) -> &'static str {
            "counting_table_batch_ocr_v1"
        }

        fn recognize_page(
            &self,
            img: &ImageBuffer,
            opts: &OcrOptions,
            cancel: &CancelToken,
        ) -> DocIntelResult<PageOcrResult> {
            cancel.check("counting_table_ocr")?;
            self.calls.fetch_add(1, Ordering::SeqCst);
            let table = docintel_ocr::ExtractedTable {
                table_id: "t0".to_string(),
                bbox: NormalizedBBox::new(0.1, 0.35, 0.85, 0.65)?,
                rows: 2,
                cols: 2,
                confidence: Confidence::new(0.93)?,
                has_borders: true,
                has_explicit_borders: true,
                header_fill_rgb: None,
                row_y: Vec::new(),
                col_x: Vec::new(),
                has_header_row: true,
                provenance: Provenance::RecoveredOcr,
                cells: vec![
                    docintel_ocr::ExtractedTableCell {
                        row: 0,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        text: "Item".to_string(),
                        bbox: NormalizedBBox::new(0.10, 0.35, 0.45, 0.48)?,
                        confidence: Confidence::new(0.95)?,
                        is_header: true,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    docintel_ocr::ExtractedTableCell {
                        row: 0,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        text: "Amount".to_string(),
                        bbox: NormalizedBBox::new(0.45, 0.35, 0.85, 0.48)?,
                        confidence: Confidence::new(0.95)?,
                        is_header: true,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    docintel_ocr::ExtractedTableCell {
                        row: 1,
                        col: 0,
                        row_span: 1,
                        col_span: 1,
                        text: "Audit".to_string(),
                        bbox: NormalizedBBox::new(0.10, 0.48, 0.45, 0.65)?,
                        confidence: Confidence::new(0.93)?,
                        is_header: false,
                        uncertain: false,
                        words: Vec::new(),
                    },
                    docintel_ocr::ExtractedTableCell {
                        row: 1,
                        col: 1,
                        row_span: 1,
                        col_span: 1,
                        text: "$120".to_string(),
                        bbox: NormalizedBBox::new(0.45, 0.48, 0.85, 0.65)?,
                        confidence: Confidence::new(0.93)?,
                        is_header: false,
                        uncertain: false,
                        words: Vec::new(),
                    },
                ],
            };
            let text = format!("Invoice TablePage {}x{}", img.width, img.height);
            let bbox = NormalizedBBox::new(0.1, 0.08, 0.85, 0.18)?;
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
                blocks: vec![block],
                tables: vec![table],
                formulas: Vec::new(),
                mean_confidence: Confidence::new(0.95)?,
                uncertain_word_count: 0,
                handwritten_word_count: 0,
                uncertainty_report: UncertaintyReport::default(),
                elapsed_ms: 1.0,
                provenance: Provenance::RecoveredOcr,
                full_text: format!("{text}\nItem\tAmount\nAudit\t$120"),
            })
        }
    }

    #[test]
    fn file_backed_multiworker_batch_emits_all_exports_and_hits_cache_on_crash_resume(
    ) -> DocIntelResult<()> {
        let dir = tempdir().map_err(|_| DocIntelError::IoFailure {
            code: "TEMPDIR".into(),
        })?;
        let cancel = CancelToken::new();
        let limits = ResourceLimits::desktop_default();
        let inbox = dir.path().join("inbox");
        fs::create_dir_all(&inbox).map_err(|_| DocIntelError::IoFailure {
            code: "MKDIR".into(),
        })?;

        let pdf_path = inbox.join("ledger.pdf");
        let rgb = [242u8, 242, 242].repeat(120 * 140);
        let pdf_bytes = build_searchable_pdf_from_rgb_pages(
            &[SearchableRasterPage {
                rgb_bytes: &rgb,
                width_px: 120,
                height_px: 140,
                dpi: 72.0,
                words: &[],
            }],
            &cancel,
        )?;
        fs::write(&pdf_path, &pdf_bytes).map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PDF".into(),
        })?;

        let png_path = inbox.join("table_scan.png");
        let img = ImageBuffer::new(
            120,
            120,
            PixelFormat::Rgb8,
            [236u8, 236, 236].repeat(120 * 120),
            None,
        )?;
        fs::write(
            &png_path,
            encode_image_bytes(&img, ImageFormatKind::Png, 90)?,
        )
        .map_err(|_| DocIntelError::IoFailure {
            code: "WRITE_PNG".into(),
        })?;

        let db_path = dir.path().join("batch_cache.sqlite");
        let db = LocalDatabase::open(&db_path)?;
        let enqueued = enqueue_batch_ocr_inputs(&db, "batch-821", &[inbox], true, &limits)?;
        assert_eq!(enqueued.len(), 2);

        let mut cfg = BatchOcrConfig::new(dir.path().join("out"));
        cfg.render_dpi = 96;
        cfg.max_concurrent_jobs = Some(2);
        cfg.additional_exports = vec![
            OcrExportFormat::Txt,
            OcrExportFormat::Docx,
            OcrExportFormat::Json,
            OcrExportFormat::Csv,
            OcrExportFormat::Tsv,
            OcrExportFormat::Xlsx,
            OcrExportFormat::Markdown,
            OcrExportFormat::Html,
        ];

        let engine = CountingTableBatchOcrEngine {
            calls: AtomicU64::new(0),
        };
        let pause = AtomicBool::new(false);
        let rep1 = run_persistent_ocr_batch(
            &db,
            "batch-821",
            &cfg,
            &engine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert_eq!(rep1.completed_tasks, 2);
        assert_eq!(rep1.failed_tasks, 0);
        let calls_after_first = engine.calls.load(Ordering::SeqCst);
        assert_eq!(calls_after_first, 2);

        let tasks = db.list_batch_ocr_tasks(Some("batch-821"))?;
        for t in &tasks {
            let comps = parse_companion_outputs_json(&t.companion_outputs_json);
            for ext in [
                ".txt", ".docx", ".json", ".csv", ".tsv", ".xlsx", ".md", ".html",
            ] {
                assert!(
                    comps
                        .iter()
                        .any(|p| p.ends_with(ext) && Path::new(p).is_file()),
                    "missing validated companion {ext} in {comps:?}"
                );
            }
        }

        // Simulate crash on both tasks (`status = "running"`) and resume in multi-worker mode:
        // worker-local SQLite `ocr_page_cache` must serve cached OCR results with zero new OCR calls!
        for mut t in tasks {
            t.status = "running".to_string();
            db.upsert_batch_ocr_task(&t)?;
        }
        let rep2 = run_persistent_ocr_batch(
            &db,
            "batch-821",
            &cfg,
            &engine,
            DeviceTier::HighSpecDesktop,
            &limits,
            &cancel,
            &pause,
            |_| {},
        )?;
        assert_eq!(rep2.completed_tasks, 2);
        assert_eq!(
            engine.calls.load(Ordering::SeqCst),
            calls_after_first,
            "crash-resumed multi-worker batch must skip already-cached pages via SQLite ocr_page_cache"
        );
        Ok(())
    }
}

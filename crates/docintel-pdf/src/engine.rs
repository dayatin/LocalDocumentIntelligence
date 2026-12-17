//! Core `PdfEngine` trait contract and panic-isolated `PdfiumEngine` implementation (`ADR-003`).

use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, PageIndex, ResourceLimits};
use pdfium_render::prelude::*;

use crate::limits_guard::validate_pdf_bytes;

static PDFIUM_SINGLETON: OnceLock<Arc<Pdfium>> = OnceLock::new();
static PDFIUM_INIT_MUTEX: Mutex<()> = Mutex::new(());
static PDFIUM_WORKER: OnceLock<PdfiumWorker> = OnceLock::new();

const MAX_POOLED_PDF_DOCS: usize = 4;

/// Runtime counters for the bounded open-`PdfDocument` LRU pool in [`PdfiumEngine`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PdfiumPoolStats {
    /// Total underlying PDFium document loads executed (`FPDF_Load*`).
    pub open_calls: u64,
    /// Pool hits that reused an already-open `PdfDocument`.
    pub pool_hits: u64,
    /// Pool misses that required loading a `PdfDocument`.
    pub pool_misses: u64,
    /// Evictions caused by the bounded open-document capacity.
    pub evictions: u64,
    /// Number of `PdfDocument` instances currently cached open.
    pub resident_docs: usize,
}

struct SharedBytesCursor(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytesCursor {
    fn as_ref(&self) -> &[u8] {
        self.0.as_slice()
    }
}

struct PooledDocEntry {
    doc: PdfDocument<'static>,
    last_used_seq: u64,
}

struct PooledDocPool {
    max_docs: usize,
    seq: u64,
    stats: PdfiumPoolStats,
    docs: HashMap<u128, PooledDocEntry>,
}

impl PooledDocPool {
    fn new(max_docs: usize) -> Self {
        Self {
            max_docs: max_docs.max(1),
            seq: 0,
            stats: PdfiumPoolStats::default(),
            docs: HashMap::new(),
        }
    }

    fn ensure_doc(
        &mut self,
        document_key: u128,
        bytes: &Arc<Vec<u8>>,
        open_err_code: &'static str,
    ) -> DocIntelResult<&PdfDocument<'static>> {
        if self.docs.contains_key(&document_key) {
            self.seq = self.seq.saturating_add(1);
            self.stats.pool_hits = self.stats.pool_hits.saturating_add(1);
            let entry =
                self.docs
                    .get_mut(&document_key)
                    .ok_or_else(|| DocIntelError::EngineFailure {
                        subsystem: "pdf".to_string(),
                        code: "PDFIUM_POOL_ENTRY_MISSING".to_string(),
                        detail: "pooled PDF document missing after lookup".to_string(),
                    })?;
            entry.last_used_seq = self.seq;
            return Ok(&entry.doc);
        }

        while self.docs.len() >= self.max_docs {
            if let Some(evict_key) = self
                .docs
                .iter()
                .min_by_key(|(_, entry)| entry.last_used_seq)
                .map(|(&k, _)| k)
            {
                self.docs.remove(&evict_key);
                self.stats.evictions = self.stats.evictions.saturating_add(1);
            } else {
                break;
            }
        }

        let pdfium: &'static Pdfium =
            PDFIUM_SINGLETON.get().map(|arc| &**arc).ok_or_else(|| {
                DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_SINGLETON_UNINITIALIZED".to_string(),
                    detail: "PDFium bindings were not initialized".to_string(),
                }
            })?;

        self.stats.pool_misses = self.stats.pool_misses.saturating_add(1);
        self.stats.open_calls = self.stats.open_calls.saturating_add(1);
        let reader = Cursor::new(SharedBytesCursor(Arc::clone(bytes)));
        let doc = pdfium.load_pdf_from_reader(reader, None).map_err(|err| {
            DocIntelError::InvalidInput {
                code: open_err_code.to_string(),
                detail: format!("PDFium rejected PDF document: {err}"),
            }
        })?;

        self.seq = self.seq.saturating_add(1);
        self.docs.insert(
            document_key,
            PooledDocEntry {
                doc,
                last_used_seq: self.seq,
            },
        );
        self.stats.resident_docs = self.docs.len();
        Ok(&self
            .docs
            .get(&document_key)
            .ok_or_else(|| DocIntelError::EngineFailure {
                subsystem: "pdf".to_string(),
                code: "PDFIUM_POOL_ENTRY_MISSING".to_string(),
                detail: "pooled PDF document missing after insert".to_string(),
            })?
            .doc)
    }

    fn with_doc<T, F>(
        &mut self,
        document_key: u128,
        bytes: Arc<Vec<u8>>,
        open_err_code: &'static str,
        panic_code: &'static str,
        f: F,
    ) -> DocIntelResult<T>
    where
        F: FnOnce(&PdfDocument<'_>) -> DocIntelResult<T>,
    {
        let res = panic::catch_unwind(AssertUnwindSafe(|| {
            let doc = self.ensure_doc(document_key, &bytes, open_err_code)?;
            f(doc)
        }));
        match res {
            Ok(inner) => inner,
            Err(_) => {
                self.docs.remove(&document_key);
                self.stats.resident_docs = self.docs.len();
                Err(DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: panic_code.to_string(),
                    detail: "unexpected panic inside PDFium subsystem".to_string(),
                })
            }
        }
    }

    /// Opens a transient, non-pooled PDFium document for operations like
    /// `PdfPageImageObject::get_processed_bitmap` that mutate PDFium's internal
    /// in-memory page object transform matrices and would otherwise corrupt
    /// subsequent renders from the cached pooled document.
    fn with_isolated_doc<T, F>(
        &self,
        bytes: Arc<Vec<u8>>,
        open_err_code: &'static str,
        panic_code: &'static str,
        f: F,
    ) -> DocIntelResult<T>
    where
        F: FnOnce(&PdfDocument<'_>) -> DocIntelResult<T>,
    {
        let res = panic::catch_unwind(AssertUnwindSafe(|| {
            let pdfium: &'static Pdfium =
                PDFIUM_SINGLETON.get().map(|arc| &**arc).ok_or_else(|| {
                    DocIntelError::EngineFailure {
                        subsystem: "pdf".to_string(),
                        code: "PDFIUM_SINGLETON_UNINITIALIZED".to_string(),
                        detail: "PDFium bindings were not initialized".to_string(),
                    }
                })?;
            let reader = Cursor::new(SharedBytesCursor(bytes));
            let doc = pdfium.load_pdf_from_reader(reader, None).map_err(|err| {
                DocIntelError::InvalidInput {
                    code: open_err_code.to_string(),
                    detail: format!("PDFium rejected PDF document: {err}"),
                }
            })?;
            f(&doc)
        }));
        match res {
            Ok(inner) => inner,
            Err(_) => Err(DocIntelError::EngineFailure {
                subsystem: "pdf".to_string(),
                code: panic_code.to_string(),
                detail: "unexpected panic inside isolated PDFium subsystem".to_string(),
            }),
        }
    }

    fn evict(&mut self, document_key: u128) -> bool {
        let removed = self.docs.remove(&document_key).is_some();
        self.stats.resident_docs = self.docs.len();
        removed
    }

    fn stats(&self) -> PdfiumPoolStats {
        let mut snap = self.stats;
        snap.resident_docs = self.docs.len();
        snap
    }
}

type PdfiumWorkerTask = Box<dyn FnOnce(&mut PooledDocPool) + Send + 'static>;

struct PdfiumWorker {
    tx: mpsc::Sender<PdfiumWorkerTask>,
}

impl PdfiumWorker {
    fn global() -> &'static Self {
        PDFIUM_WORKER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<PdfiumWorkerTask>();
            let _ = std::thread::Builder::new()
                .name("docintel-pdfium-pool".to_string())
                .spawn(move || {
                    let mut pool = PooledDocPool::new(MAX_POOLED_PDF_DOCS);
                    while let Ok(task) = rx.recv() {
                        task(&mut pool);
                    }
                });
            Self { tx }
        })
    }

    fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut PooledDocPool) -> DocIntelResult<T> + Send + 'static,
    ) -> DocIntelResult<T> {
        let (resp_tx, resp_rx) = mpsc::sync_channel::<DocIntelResult<T>>(1);
        self.tx
            .send(Box::new(move |pool| {
                let res = f(pool);
                let _ = resp_tx.send(res);
            }))
            .map_err(|_| DocIntelError::EngineFailure {
                subsystem: "pdf".to_string(),
                code: "PDFIUM_WORKER_DOWN".to_string(),
                detail: "PDFium worker thread channel closed".to_string(),
            })?;
        resp_rx.recv().map_err(|_| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDFIUM_WORKER_ABORTED".to_string(),
            detail: "PDFium worker did not return a response".to_string(),
        })?
    }
}

/// Page dimensions in PDF points (`1/72` inch).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfPageSizePt {
    /// Page width in points.
    pub width_pt: f32,
    /// Page height in points.
    pub height_pt: f32,
}

/// Extracted PDF document metadata properties.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PdfMetadata {
    /// Optional document title (`/Title`).
    pub title: Option<String>,
    /// Optional author (`/Author`).
    pub author: Option<String>,
    /// Optional subject (`/Subject`).
    pub subject: Option<String>,
    /// Optional search keywords (`/Keywords`).
    pub keywords: Option<String>,
    /// Optional creator application (`/Creator`).
    pub creator: Option<String>,
    /// Optional PDF producer (`/Producer`).
    pub producer: Option<String>,
    /// Optional PDF creation timestamp (`/CreationDate`).
    pub creation_date: Option<String>,
    /// Optional PDF modification timestamp (`/ModDate`).
    pub modification_date: Option<String>,
    /// Total page count.
    pub page_count: u32,
}

/// Request parameters for rendering a single PDF page to RGBA pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderRequest {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Target dots-per-inch (`72..=600`).
    pub dpi: u16,
    /// Optional upper pixel width clamp.
    pub max_width_px: Option<u32>,
    /// Optional upper pixel height clamp.
    pub max_height_px: Option<u32>,
}

impl RenderRequest {
    /// Creates a standard render request at the given DPI without extra viewport clamping.
    pub const fn at_dpi(page_index: PageIndex, dpi: u16) -> Self {
        Self {
            page_index,
            dpi,
            max_width_px: None,
            max_height_px: None,
        }
    }
}

/// Request parameters for rendering a sub-page rectangular tile at fixed full-page DPI dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderTileRequest {
    /// Zero-based page index.
    pub page_index: PageIndex,
    /// Target dots-per-inch (`1..=1200`).
    pub dpi: u16,
    /// Full scaled page width in pixels before tiling.
    pub full_width_px: u32,
    /// Full scaled page height in pixels before tiling.
    pub full_height_px: u32,
    /// Horizontal pixel offset of the tile's top-left corner within the full scaled page.
    pub tile_x: u32,
    /// Vertical pixel offset of the tile's top-left corner within the full scaled page.
    pub tile_y: u32,
    /// Tile bitmap width in pixels (`>= 1`).
    pub tile_width: u32,
    /// Tile bitmap height in pixels (`>= 1`).
    pub tile_height: u32,
}

/// Computes scaled target pixel dimensions for `page_size` at `dpi` and validates against `limits`.
pub fn page_target_size_px(
    page_size: PdfPageSizePt,
    dpi: u16,
    max_width_px: Option<u32>,
    max_height_px: Option<u32>,
    limits: &ResourceLimits,
) -> DocIntelResult<(u32, u32)> {
    if dpi == 0 || dpi > 1200 {
        return Err(DocIntelError::invalid_input(
            "INVALID_RENDER_DPI",
            "render DPI must be within 1..=1200",
        ));
    }

    let scale = f64::from(dpi) / 72.0;
    let mut target_w = ((f64::from(page_size.width_pt) * scale).round().max(1.0)) as u32;
    let mut target_h = ((f64::from(page_size.height_pt) * scale).round().max(1.0)) as u32;

    if let Some(max_w) = max_width_px {
        if target_w > max_w && max_w > 0 {
            let ratio = f64::from(max_w) / f64::from(target_w);
            target_w = max_w;
            target_h = ((f64::from(target_h) * ratio).round().max(1.0)) as u32;
        }
    }
    if let Some(max_h) = max_height_px {
        if target_h > max_h && max_h > 0 {
            let ratio = f64::from(max_h) / f64::from(target_h);
            target_h = max_h;
            target_w = ((f64::from(target_w) * ratio).round().max(1.0)) as u32;
        }
    }

    limits.validate_image_dimensions(target_w, target_h)?;
    Ok((target_w, target_h))
}

fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u128::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Rendered RGBA8888 image buffer returned by [`PdfEngine::render_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImageBuffer {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Tightly packed RGBA bytes (`width * height * 4`).
    pub pixels_rgba: Vec<u8>,
}

/// Flattened outline / bookmark entry extracted from a PDF document tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfBookmarkEntry {
    /// Human-readable outline title.
    pub title: String,
    /// Optional resolved zero-based destination page index.
    pub page_index: Option<u32>,
    /// Zero-based tree nesting depth (`0` for top-level chapters).
    pub depth: u32,
}

/// Validated, thread-safe handle to an opened PDF document.
#[derive(Debug, Clone)]
pub struct PdfHandle {
    bytes: Arc<Vec<u8>>,
    document_key: u128,
    page_count: u32,
    page_sizes_pt: Vec<PdfPageSizePt>,
    metadata: PdfMetadata,
    bookmarks: Vec<PdfBookmarkEntry>,
    limits: ResourceLimits,
}

impl PdfHandle {
    /// Returns the deterministic 128-bit content key of this opened document for cache keying.
    pub fn document_key(&self) -> u128 {
        self.document_key
    }

    /// Returns cached page sizes in points (`1/72` inch).
    pub fn page_sizes_pt(&self) -> &[PdfPageSizePt] {
        &self.page_sizes_pt
    }

    /// Returns extracted outline / bookmark entries in document reading order.
    pub fn bookmarks(&self) -> &[PdfBookmarkEntry] {
        &self.bookmarks
    }

    /// Returns the `ResourceLimits` enforced when this handle was opened.
    pub fn limits(&self) -> &ResourceLimits {
        &self.limits
    }
}

/// Trait contract implemented by PDF engine backends (`0.2.3`).
pub trait PdfEngine: Send + Sync {
    /// Validates and opens a PDF file from disk under `limits`.
    fn open(&self, path: &Path, limits: &ResourceLimits) -> DocIntelResult<PdfHandle>;

    /// Returns total page count for an opened document.
    fn page_count(&self, handle: &PdfHandle) -> DocIntelResult<u32>;

    /// Renders the requested page into RGBA8888 pixels with cooperative cancellation.
    fn render_page(
        &self,
        handle: &PdfHandle,
        req: &RenderRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<RgbaImageBuffer>;

    /// Returns document-level metadata properties.
    fn extract_metadata(&self, handle: &PdfHandle) -> DocIntelResult<PdfMetadata>;
}

/// Production PDFium-backed [`PdfEngine`] with pure-Rust pre-flight validation and FFI panic guards.
#[derive(Debug, Clone)]
pub struct PdfiumEngine {
    pdfium: Arc<Pdfium>,
}

fn collect_pdfium_library_candidates(
    explicit_dir: Option<&Path>,
    env_override: Option<&Path>,
    exe_dir: Option<&Path>,
    lib_name: &std::ffi::OsStr,
    platform_subdir: &str,
) -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();

    if let Some(dir) = explicit_dir {
        candidates.push(dir.join(lib_name));
    }

    if let Some(p) = env_override {
        if p.is_file() {
            candidates.push(p.to_path_buf());
        } else {
            candidates.push(p.join(lib_name));
        }
    }

    if let Some(exe_dir) = exe_dir {
        candidates.push(exe_dir.join(lib_name));
        candidates.push(exe_dir.join("lib").join(lib_name));
        // iOS/macOS Frameworks bundles (`Runner.app/Frameworks` & `.app/Contents/Frameworks`).
        candidates.push(exe_dir.join("Frameworks").join(lib_name));
        candidates.push(
            exe_dir
                .join("Frameworks")
                .join("pdfium.framework")
                .join("pdfium"),
        );
        candidates.push(exe_dir.join("../Frameworks").join(lib_name));
        candidates.push(
            exe_dir
                .join("../Frameworks")
                .join("pdfium.framework")
                .join("pdfium"),
        );
    }

    for prefix in [
        Path::new("."),
        Path::new(".."),
        Path::new("../.."),
        Path::new("../../.."),
    ] {
        candidates.push(prefix.join(lib_name));
        candidates.push(
            prefix
                .join("native_libs")
                .join(platform_subdir)
                .join(lib_name),
        );
    }

    candidates
}

impl PdfiumEngine {
    /// Locates the platform PDFium shared library (`pdfium.dll` / `libpdfium.so` / `libpdfium.dylib` / `pdfium.framework`).
    pub fn locate_library(explicit_dir: Option<&Path>) -> Option<PathBuf> {
        let lib_name = Pdfium::pdfium_platform_library_name();
        let env_path = std::env::var("DOCINTEL_PDFIUM_PATH")
            .ok()
            .map(PathBuf::from);
        let exe_path = std::env::current_exe().ok();
        let exe_dir = exe_path.as_deref().and_then(|p| p.parent());
        collect_pdfium_library_candidates(
            explicit_dir,
            env_path.as_deref(),
            exe_dir,
            &lib_name,
            platform_native_subdir(),
        )
        .into_iter()
        .find(|p| p.is_file())
    }

    /// Initializes [`PdfiumEngine`] by loading PDFium from `library_path` (once per process).
    pub fn from_library_path(library_path: &Path) -> DocIntelResult<Self> {
        if let Some(existing) = PDFIUM_SINGLETON.get() {
            return Ok(Self {
                pdfium: Arc::clone(existing),
            });
        }

        let _init_guard = PDFIUM_INIT_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(existing) = PDFIUM_SINGLETON.get() {
            return Ok(Self {
                pdfium: Arc::clone(existing),
            });
        }

        let init_res = panic::catch_unwind(AssertUnwindSafe(|| {
            let bindings = Pdfium::bind_to_library(library_path).map_err(|err| {
                DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_LOAD_FAILED".to_string(),
                    detail: format!("failed to load PDFium dynamic library: {err}"),
                }
            })?;
            Ok::<Arc<Pdfium>, DocIntelError>(Arc::new(Pdfium::new(bindings)))
        }))
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDFIUM_INIT_PANIC".to_string(),
            detail: "unexpected panic while initializing PDFium".to_string(),
        })??;

        let shared = PDFIUM_SINGLETON.get_or_init(|| init_res);
        Ok(Self {
            pdfium: Arc::clone(shared),
        })
    }

    /// Discovers and initializes [`PdfiumEngine`] using [`Self::locate_library`].
    pub fn discover() -> DocIntelResult<Self> {
        if let Some(existing) = PDFIUM_SINGLETON.get() {
            return Ok(Self {
                pdfium: Arc::clone(existing),
            });
        }
        let path = Self::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDFIUM_NOT_FOUND".to_string(),
            detail: "PDFium native library not found in app bundle or native_libs".to_string(),
        })?;
        Self::from_library_path(&path)
    }

    /// Validates raw PDF bytes under `limits` and opens them with PDFium, populating the
    /// bounded `PdfDocument` handle pool so subsequent operations avoid re-parsing the PDF.
    pub fn open_bytes(&self, bytes: Vec<u8>, limits: &ResourceLimits) -> DocIntelResult<PdfHandle> {
        self.open_shared_bytes(Arc::new(bytes), limits)
    }

    /// Validates shared raw PDF bytes under `limits` without copying the buffer and opens them
    /// inside the pooled PDFium worker.
    pub fn open_shared_bytes(
        &self,
        shared_bytes: Arc<Vec<u8>>,
        limits: &ResourceLimits,
    ) -> DocIntelResult<PdfHandle> {
        let _ = &self.pdfium;
        let lopdf_pages = validate_pdf_bytes(&shared_bytes, limits)?;
        let document_key = fnv1a_128(&shared_bytes);

        let bytes_ref = Arc::clone(&shared_bytes);
        let lim_copy = *limits;

        let (page_count, page_sizes_pt, metadata, bookmarks) =
            PdfiumWorker::global().run(move |pool| {
                pool.with_doc(
                    document_key,
                    bytes_ref,
                    "PDFIUM_OPEN_FAILED",
                    "PDFIUM_OPEN_PANIC",
                    |doc| {
                        let pdfium_pages = u32::try_from(doc.pages().len()).map_err(|_| {
                            DocIntelError::invalid_input(
                                "PDFIUM_PAGE_COUNT_INVALID",
                                "PDFium reported a negative page count",
                            )
                        })?;
                        if pdfium_pages == 0 || pdfium_pages > lim_copy.max_pdf_pages_per_batch {
                            return Err(DocIntelError::limit_exceeded(
                                "max_pdf_pages_per_batch",
                                u64::from(pdfium_pages),
                                u64::from(lim_copy.max_pdf_pages_per_batch),
                            ));
                        }
                        let page_count = pdfium_pages.max(lopdf_pages);

                        let mut page_sizes_pt = Vec::with_capacity(pdfium_pages as usize);
                        for page in doc.pages().iter() {
                            page_sizes_pt.push(PdfPageSizePt {
                                width_pt: page.width().value,
                                height_pt: page.height().value,
                            });
                        }

                        let meta_tags = doc.metadata();
                        let read_tag = |tag: PdfDocumentMetadataTagType| {
                            meta_tags
                                .get(tag)
                                .map(|t| t.value().to_string())
                                .filter(|s| !s.is_empty())
                        };
                        let metadata = PdfMetadata {
                            title: read_tag(PdfDocumentMetadataTagType::Title),
                            author: read_tag(PdfDocumentMetadataTagType::Author),
                            subject: read_tag(PdfDocumentMetadataTagType::Subject),
                            keywords: read_tag(PdfDocumentMetadataTagType::Keywords),
                            creator: read_tag(PdfDocumentMetadataTagType::Creator),
                            producer: read_tag(PdfDocumentMetadataTagType::Producer),
                            creation_date: read_tag(PdfDocumentMetadataTagType::CreationDate),
                            modification_date: read_tag(
                                PdfDocumentMetadataTagType::ModificationDate,
                            ),
                            page_count,
                        };

                        let bookmarks = extract_bookmarks_from_doc(doc);
                        Ok((page_count, page_sizes_pt, metadata, bookmarks))
                    },
                )
            })?;

        Ok(PdfHandle {
            bytes: shared_bytes,
            document_key,
            page_count,
            page_sizes_pt,
            metadata,
            bookmarks,
            limits: lim_copy,
        })
    }

    /// Evicts any cached open `PdfDocument` for `document_key` from the PDFium pool.
    pub fn evict_document(&self, document_key: u128) -> bool {
        let _ = &self.pdfium;
        PdfiumWorker::global()
            .run(move |pool| Ok(pool.evict(document_key)))
            .unwrap_or(false)
    }

    /// Returns snapshot metrics for the open-`PdfDocument` LRU pool.
    pub fn pool_stats(&self) -> PdfiumPoolStats {
        let _ = &self.pdfium;
        PdfiumWorker::global()
            .run(|pool| Ok(pool.stats()))
            .unwrap_or_default()
    }

    /// Renders a rectangular sub-page tile directly into a bounded `tile_width x tile_height`
    /// PDFium bitmap without allocating a full high-DPI page buffer.
    pub fn render_tile(
        &self,
        handle: &PdfHandle,
        req: &RenderTileRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<RgbaImageBuffer> {
        cancel.check("pdf_render_tile")?;

        if req.tile_width == 0 || req.tile_height == 0 {
            return Err(DocIntelError::invalid_input(
                "EMPTY_TILE_REGION",
                "tile_width and tile_height must be non-zero",
            ));
        }
        if req.tile_x.saturating_add(req.tile_width) > req.full_width_px
            || req.tile_y.saturating_add(req.tile_height) > req.full_height_px
        {
            return Err(DocIntelError::invalid_input(
                "TILE_OUT_OF_BOUNDS",
                "requested tile rectangle extends outside scaled page dimensions",
            ));
        }

        let page_idx = usize::try_from(req.page_index.0).map_err(|_| {
            DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
        })?;
        if page_idx >= handle.page_sizes_pt.len() {
            return Err(DocIntelError::invalid_input(
                "PAGE_INDEX_OUT_OF_RANGE",
                "requested page does not exist",
            ));
        }

        handle
            .limits
            .validate_image_dimensions(req.full_width_px, req.full_height_px)?;
        handle
            .limits
            .validate_image_dimensions(req.tile_width, req.tile_height)?;

        let full_w_i32 = i32::try_from(req.full_width_px).map_err(|_| {
            DocIntelError::limit_exceeded(
                "render_full_width",
                u64::from(req.full_width_px),
                i32::MAX as u64,
            )
        })?;
        let full_h_i32 = i32::try_from(req.full_height_px).map_err(|_| {
            DocIntelError::limit_exceeded(
                "render_full_height",
                u64::from(req.full_height_px),
                i32::MAX as u64,
            )
        })?;
        let origin_x = -i32::try_from(req.tile_x).map_err(|_| {
            DocIntelError::invalid_input("TILE_ORIGIN_OVERFLOW", "tile_x exceeds i32")
        })?;
        let origin_y = -i32::try_from(req.tile_y).map_err(|_| {
            DocIntelError::invalid_input("TILE_ORIGIN_OVERFLOW", "tile_y exceeds i32")
        })?;

        let rendered = self.render_page_isolated(
            handle,
            req.page_index,
            (req.tile_width, req.tile_height),
            move || {
                PdfRenderConfig::new()
                    .set_fixed_size(full_w_i32, full_h_i32)
                    .set_origin(origin_x, origin_y)
                    .limit_render_image_cache_size(true)
            },
        )?;

        cancel.check("pdf_render_tile")?;
        Ok(rendered)
    }

    /// Returns cached document outline/bookmark entries.
    pub fn extract_bookmarks(&self, handle: &PdfHandle) -> DocIntelResult<Vec<PdfBookmarkEntry>> {
        Ok(handle.bookmarks.clone())
    }

    /// Executes `f` against an open pooled PDFium [`PdfDocument`] inside a panic-isolated boundary.
    pub(crate) fn with_pdfium_document<T, F>(
        &self,
        handle: &PdfHandle,
        panic_code: &'static str,
        f: F,
    ) -> DocIntelResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&PdfDocument<'_>) -> DocIntelResult<T> + Send + 'static,
    {
        let _ = &self.pdfium;
        let document_key = handle.document_key;
        let bytes = Arc::clone(&handle.bytes);
        PdfiumWorker::global().run(move |pool| {
            pool.with_doc(document_key, bytes, "PDFIUM_REOPEN_FAILED", panic_code, f)
        })
    }

    /// Executes `f` against a transient, non-pooled PDFium [`PdfDocument`] inside a
    /// panic-isolated boundary so mutating calls (such as `get_processed_bitmap`) cannot
    /// corrupt the pooled document used by subsequent page renders.
    pub(crate) fn with_isolated_pdfium_document<T, F>(
        &self,
        handle: &PdfHandle,
        panic_code: &'static str,
        f: F,
    ) -> DocIntelResult<T>
    where
        T: Send + 'static,
        F: FnOnce(&PdfDocument<'_>) -> DocIntelResult<T> + Send + 'static,
    {
        let _ = &self.pdfium;
        let bytes = Arc::clone(&handle.bytes);
        PdfiumWorker::global()
            .run(move |pool| pool.with_isolated_doc(bytes, "PDFIUM_REOPEN_FAILED", panic_code, f))
    }

    fn render_page_isolated<F>(
        &self,
        handle: &PdfHandle,
        page_index: PageIndex,
        bitmap_size: (u32, u32),
        build_config: F,
    ) -> DocIntelResult<RgbaImageBuffer>
    where
        F: FnOnce() -> PdfRenderConfig + Send + 'static,
    {
        let page_idx = i32::try_from(page_index.0).map_err(|_| {
            DocIntelError::invalid_input(
                "PAGE_INDEX_OVERFLOW",
                "page index exceeds PDFium i32 range",
            )
        })?;
        let (bmp_w_i32, bmp_h_i32) = (
            i32::try_from(bitmap_size.0).map_err(|_| {
                DocIntelError::limit_exceeded(
                    "render_bitmap_width",
                    u64::from(bitmap_size.0),
                    i32::MAX as u64,
                )
            })?,
            i32::try_from(bitmap_size.1).map_err(|_| {
                DocIntelError::limit_exceeded(
                    "render_bitmap_height",
                    u64::from(bitmap_size.1),
                    i32::MAX as u64,
                )
            })?,
        );

        self.with_pdfium_document(handle, "PDFIUM_RENDER_PANIC", move |doc| {
            let config = build_config();
            let page = doc.pages().get(page_idx).map_err(|err| {
                DocIntelError::invalid_input(
                    "PAGE_FETCH_FAILED",
                    format!("page fetch failed: {err}"),
                )
            })?;

            let mut bitmap = PdfBitmap::empty(bmp_w_i32, bmp_h_i32, PdfBitmapFormat::default())
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_BITMAP_ALLOC_FAILED".to_string(),
                    detail: format!("bitmap allocation failed: {err}"),
                })?;

            page.render_into_bitmap_with_config(&mut bitmap, &config)
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_RENDER_FAILED".to_string(),
                    detail: format!("page rendering failed: {err}"),
                })?;

            let width = u32::try_from(bitmap.width()).unwrap_or(0);
            let height = u32::try_from(bitmap.height()).unwrap_or(0);
            let pixels_rgba = bitmap.as_rgba_bytes();

            Ok(RgbaImageBuffer {
                width,
                height,
                pixels_rgba,
            })
        })
    }
}

impl PdfEngine for PdfiumEngine {
    fn open(&self, path: &Path, limits: &ResourceLimits) -> DocIntelResult<PdfHandle> {
        let meta = fs::metadata(path).map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_STAT_{:?}", err.kind()),
        })?;
        if meta.len() > limits.max_pdf_file_bytes {
            return Err(DocIntelError::limit_exceeded(
                "max_pdf_file_bytes",
                meta.len(),
                limits.max_pdf_file_bytes,
            ));
        }
        let bytes = fs::read(path).map_err(|err| DocIntelError::IoFailure {
            code: format!("PDF_READ_{:?}", err.kind()),
        })?;
        self.open_bytes(bytes, limits)
    }

    fn page_count(&self, handle: &PdfHandle) -> DocIntelResult<u32> {
        Ok(handle.page_count)
    }

    fn render_page(
        &self,
        handle: &PdfHandle,
        req: &RenderRequest,
        cancel: &CancelToken,
    ) -> DocIntelResult<RgbaImageBuffer> {
        cancel.check("pdf_render")?;

        let page_idx = usize::try_from(req.page_index.0).map_err(|_| {
            DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
        })?;
        let page_size = *handle.page_sizes_pt.get(page_idx).ok_or_else(|| {
            DocIntelError::invalid_input("PAGE_INDEX_OUT_OF_RANGE", "requested page does not exist")
        })?;

        let (target_w, target_h) = page_target_size_px(
            page_size,
            req.dpi,
            req.max_width_px,
            req.max_height_px,
            &handle.limits,
        )?;
        cancel.check("pdf_render")?;

        let w_i32 = i32::try_from(target_w).map_err(|_| {
            DocIntelError::limit_exceeded(
                "render_target_width",
                u64::from(target_w),
                i32::MAX as u64,
            )
        })?;
        let h_i32 = i32::try_from(target_h).map_err(|_| {
            DocIntelError::limit_exceeded(
                "render_target_height",
                u64::from(target_h),
                i32::MAX as u64,
            )
        })?;

        let rendered =
            self.render_page_isolated(handle, req.page_index, (target_w, target_h), move || {
                PdfRenderConfig::new()
                    .set_fixed_size(w_i32, h_i32)
                    .limit_render_image_cache_size(true)
            })?;

        cancel.check("pdf_render")?;
        Ok(rendered)
    }

    fn extract_metadata(&self, handle: &PdfHandle) -> DocIntelResult<PdfMetadata> {
        Ok(handle.metadata.clone())
    }
}

fn extract_bookmarks_from_doc(doc: &PdfDocument<'_>) -> Vec<PdfBookmarkEntry> {
    const MAX_OUTLINE_ENTRIES: usize = 4096;
    let mut entries = Vec::new();

    let Some(root) = doc.bookmarks().root() else {
        return entries;
    };

    let mut stack = vec![(root, 0_u32)];
    while let Some((node, depth)) = stack.pop() {
        if entries.len() >= MAX_OUTLINE_ENTRIES {
            break;
        }
        let title = node.title().unwrap_or_default().trim().to_string();
        let page_index = node
            .destination()
            .and_then(|dest| dest.page_index().ok())
            .or_else(|| {
                node.action().and_then(|action| match action {
                    PdfAction::LocalDestination(local) => local
                        .destination()
                        .ok()
                        .and_then(|dest| dest.page_index().ok()),
                    _ => None,
                })
            })
            .and_then(|idx| u32::try_from(idx).ok());

        if !title.is_empty() {
            entries.push(PdfBookmarkEntry {
                title,
                page_index,
                depth,
            });
        }

        if let Some(sibling) = node.next_sibling() {
            stack.push((sibling, depth));
        }
        if let Some(child) = node.first_child() {
            stack.push((child, depth.saturating_add(1)));
        }
    }

    entries
}

const fn platform_native_subdir() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "windows-x86_64"
    }
    #[cfg(target_os = "linux")]
    {
        "linux-x86_64"
    }
    #[cfg(target_os = "macos")]
    {
        "macos-universal"
    }
    #[cfg(target_os = "android")]
    {
        "android-arm64-v8a"
    }
    #[cfg(target_os = "ios")]
    {
        "ios-arm64"
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "linux",
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        "unknown"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::corpus::{
        build_clean_multipage_pdf, build_deeply_nested_pdf, build_outlined_multipage_pdf,
    };
    use tempfile::TempDir;

    #[test]
    fn pdfium_engine_opens_extracts_metadata_and_renders_distinct_non_blank_pages() {
        let engine_res = PdfiumEngine::discover();
        assert!(
            engine_res.is_ok(),
            "PDFium dynamic library should be discovered in native_libs: {engine_res:?}"
        );
        let Ok(engine) = engine_res else {
            return;
        };

        let tmp = tempfile::Builder::new().prefix("docintel_pdf_").tempdir();
        assert!(tmp.is_ok());
        let Ok(tmp): Result<TempDir, _> = tmp else {
            return;
        };

        let pdf_bytes = build_clean_multipage_pdf(3, "DocIntel Engine Test", "QA Engineer");
        let pdf_path = tmp.path().join("clean_3_pages.pdf");
        assert!(fs::write(&pdf_path, &pdf_bytes).is_ok());

        let limits = ResourceLimits::mobile_default();
        let handle = engine.open(&pdf_path, &limits);
        assert!(handle.is_ok());
        let Ok(handle) = handle else {
            return;
        };

        assert_eq!(engine.page_count(&handle), Ok(3));
        let meta = engine.extract_metadata(&handle);
        assert!(meta.is_ok());
        if let Ok(m) = meta {
            assert_eq!(m.page_count, 3);
            assert_eq!(m.title.as_deref(), Some("DocIntel Engine Test"));
            assert_eq!(m.author.as_deref(), Some("QA Engineer"));
        }

        let cancel = CancelToken::new();
        let p0 = engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(0), 72), &cancel);
        let p1 = engine.render_page(&handle, &RenderRequest::at_dpi(PageIndex(1), 72), &cancel);
        assert!(p0.is_ok() && p1.is_ok());
        if let (Ok(img0), Ok(img1)) = (p0, p1) {
            assert_eq!(img0.width, 595);
            assert_eq!(img0.height, 842);
            assert_eq!(img0.pixels_rgba.len(), 595 * 842 * 4);

            // Rendered page must contain non-white pixels (our rectangle + text)
            let has_non_white = img0
                .pixels_rgba
                .chunks_exact(4)
                .any(|px| px[0] < 245 || px[1] < 245 || px[2] < 245);
            assert!(
                has_non_white,
                "rendered page bitmap should not be blank white"
            );

            // Page 0 and Page 1 have distinct labels/rectangles so their buffers must differ
            assert_ne!(img0.pixels_rgba, img1.pixels_rgba);
        }

        // Verify cooperative cancellation stops rendering before PDFium call
        let cancelled = CancelToken::new();
        cancelled.cancel();
        let cancelled_res = engine.render_page(
            &handle,
            &RenderRequest::at_dpi(PageIndex(0), 72),
            &cancelled,
        );
        assert!(matches!(
            cancelled_res,
            Err(DocIntelError::Cancelled { .. })
        ));

        // Verify malicious/corrupt inputs are rejected cleanly before C++ PDFium sees them
        let nested_path = tmp.path().join("nested_bomb.pdf");
        assert!(fs::write(&nested_path, build_deeply_nested_pdf(140)).is_ok());
        assert!(matches!(
            engine.open(&nested_path, &limits),
            Err(DocIntelError::ResourceLimitExceeded { .. })
        ));

        let corrupt_path = tmp.path().join("corrupt.pdf");
        assert!(fs::write(&corrupt_path, b"%PDF-1.7\ncorrupted").is_ok());
        assert!(matches!(
            engine.open(&corrupt_path, &limits),
            Err(DocIntelError::InvalidInput { .. })
        ));
    }

    #[test]
    fn pdfium_engine_extracts_nested_bookmarks_with_page_destinations() {
        let Ok(engine) = PdfiumEngine::discover() else {
            return;
        };
        let bytes = build_outlined_multipage_pdf(3, "Outlined Handbook", "DocIntel");
        let handle = engine.open_bytes(bytes, &ResourceLimits::mobile_default());
        assert!(handle.is_ok());
        let Ok(handle) = handle else {
            return;
        };

        let bookmarks = engine.extract_bookmarks(&handle);
        assert!(bookmarks.is_ok());
        if let Ok(items) = bookmarks {
            assert_eq!(items.len(), 3);
            assert_eq!(items[0].title, "Chapter 1: Overview");
            assert_eq!(items[0].depth, 0);
            assert_eq!(items[0].page_index, Some(0));

            assert_eq!(items[1].title, "Chapter 2: Analysis");
            assert_eq!(items[1].depth, 0);
            assert_eq!(items[1].page_index, Some(1));

            assert_eq!(items[2].title, "2.1 Detailed Results");
            assert_eq!(items[2].depth, 1);
            assert_eq!(items[2].page_index, Some(2));
        }
    }

    #[test]
    fn pooled_doc_pool_reuses_open_document_and_evicts_lru_cleanly() -> DocIntelResult<()> {
        // Initialize singleton cleanly before driving an isolated pool instance.
        let Ok(_engine) = PdfiumEngine::discover() else {
            return Ok(());
        };
        let pdf_a = Arc::new(build_clean_multipage_pdf(10, "Pool Doc A", "QA"));
        let pdf_b = Arc::new(build_clean_multipage_pdf(5, "Pool Doc B", "QA"));
        let pdf_c = Arc::new(build_clean_multipage_pdf(3, "Pool Doc C", "QA"));
        let key_a = fnv1a_128(&pdf_a);
        let key_b = fnv1a_128(&pdf_b);
        let key_c = fnv1a_128(&pdf_c);

        let mut pool = PooledDocPool::new(2);
        // 1 open + 4 reuses on Doc A -> open_calls == 1, pool_hits == 4
        for expected_pages in [10_usize; 5] {
            let pages = pool.with_doc(key_a, Arc::clone(&pdf_a), "ERR", "PANIC", |doc| {
                Ok(doc.pages().len() as usize)
            })?;
            assert_eq!(pages, expected_pages);
        }
        assert_eq!(pool.stats().open_calls, 1);
        assert_eq!(pool.stats().pool_hits, 4);
        assert_eq!(pool.stats().resident_docs, 1);

        // Touch B then re-touch A so B is LRU, then open C -> B must be evicted.
        pool.with_doc(key_b, Arc::clone(&pdf_b), "ERR", "PANIC", |doc| {
            Ok(doc.pages().len())
        })?;
        pool.with_doc(key_a, Arc::clone(&pdf_a), "ERR", "PANIC", |doc| {
            Ok(doc.pages().len())
        })?;
        pool.with_doc(key_c, Arc::clone(&pdf_c), "ERR", "PANIC", |doc| {
            Ok(doc.pages().len())
        })?;

        let st = pool.stats();
        assert_eq!(st.resident_docs, 2);
        assert_eq!(st.evictions, 1);
        assert_eq!(st.open_calls, 3);
        assert!(pool.docs.contains_key(&key_a));
        assert!(pool.docs.contains_key(&key_c));
        assert!(!pool.docs.contains_key(&key_b));
        assert!(pool.evict(key_a));
        assert!(!pool.evict(key_a));
        Ok(())
    }

    #[test]
    fn locate_library_resolves_macos_and_ios_frameworks_bundles(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let mac_exe_dir = dir
            .path()
            .join("docintel_app.app")
            .join("Contents")
            .join("MacOS");
        let mac_fw_dir = dir
            .path()
            .join("docintel_app.app")
            .join("Contents")
            .join("Frameworks");
        std::fs::create_dir_all(&mac_exe_dir)?;
        std::fs::create_dir_all(&mac_fw_dir)?;
        let mac_dylib = mac_fw_dir.join("libpdfium.dylib");
        std::fs::write(&mac_dylib, b"macho-stub")?;

        let found_mac = collect_pdfium_library_candidates(
            None,
            None,
            Some(&mac_exe_dir),
            std::ffi::OsStr::new("libpdfium.dylib"),
            "macos-universal",
        )
        .into_iter()
        .find(|p| p.is_file());
        assert_eq!(
            found_mac.as_deref().and_then(|p| p.canonicalize().ok()),
            mac_dylib.canonicalize().ok()
        );

        let ios_exe_dir = dir.path().join("Runner.app");
        let ios_fw_bin = ios_exe_dir
            .join("Frameworks")
            .join("pdfium.framework")
            .join("pdfium");
        let ios_fw_parent = ios_fw_bin
            .parent()
            .ok_or("missing ios framework parent dir")?;
        std::fs::create_dir_all(ios_fw_parent)?;
        std::fs::write(&ios_fw_bin, b"ios-fw-stub")?;

        let found_ios = collect_pdfium_library_candidates(
            None,
            None,
            Some(&ios_exe_dir),
            std::ffi::OsStr::new("libpdfium.dylib"),
            "ios-arm64",
        )
        .into_iter()
        .find(|p| p.is_file());
        assert_eq!(found_ios.as_deref(), Some(ios_fw_bin.as_path()));
        Ok(())
    }
}

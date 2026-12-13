//! Core `PdfEngine` trait contract and panic-isolated `PdfiumEngine` implementation (`ADR-003`).

use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use docintel_types::{CancelToken, DocIntelError, DocIntelResult, PageIndex, ResourceLimits};
use pdfium_render::prelude::*;

use crate::limits_guard::validate_pdf_bytes;

static PDFIUM_SINGLETON: OnceLock<Arc<Pdfium>> = OnceLock::new();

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
    /// Optional document title.
    pub title: Option<String>,
    /// Optional author.
    pub author: Option<String>,
    /// Optional subject.
    pub subject: Option<String>,
    /// Optional creator application.
    pub creator: Option<String>,
    /// Optional PDF producer.
    pub producer: Option<String>,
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

/// Validated, thread-safe handle to an opened PDF document.
#[derive(Debug, Clone)]
pub struct PdfHandle {
    bytes: Arc<Vec<u8>>,
    page_count: u32,
    page_sizes_pt: Vec<PdfPageSizePt>,
    metadata: PdfMetadata,
    limits: ResourceLimits,
}

impl PdfHandle {
    /// Returns cached page sizes in points (`1/72` inch).
    pub fn page_sizes_pt(&self) -> &[PdfPageSizePt] {
        &self.page_sizes_pt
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

impl PdfiumEngine {
    /// Locates the platform PDFium shared library (`pdfium.dll` / `libpdfium.so` / `libpdfium.dylib`).
    pub fn locate_library(explicit_dir: Option<&Path>) -> Option<PathBuf> {
        let lib_name = Pdfium::pdfium_platform_library_name();
        let mut candidates: Vec<PathBuf> = Vec::new();

        if let Some(dir) = explicit_dir {
            candidates.push(dir.join(&lib_name));
        }

        if let Ok(env_path) = std::env::var("DOCINTEL_PDFIUM_PATH") {
            let p = PathBuf::from(env_path);
            if p.is_file() {
                candidates.push(p);
            } else {
                candidates.push(p.join(&lib_name));
            }
        }

        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_dir) = exe_path.parent() {
                candidates.push(exe_dir.join(&lib_name));
                candidates.push(exe_dir.join("lib").join(&lib_name));
            }
        }

        let platform_subdir = platform_native_subdir();
        for prefix in [
            Path::new("."),
            Path::new(".."),
            Path::new("../.."),
            Path::new("../../.."),
        ] {
            candidates.push(prefix.join(&lib_name));
            candidates.push(
                prefix
                    .join("native_libs")
                    .join(platform_subdir)
                    .join(&lib_name),
            );
        }

        candidates.into_iter().find(|p| p.is_file())
    }

    /// Initializes [`PdfiumEngine`] by loading PDFium from `library_path` (once per process).
    pub fn from_library_path(library_path: &Path) -> DocIntelResult<Self> {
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

    /// Validates raw PDF bytes under `limits` and opens them with PDFium.
    pub fn open_bytes(&self, bytes: Vec<u8>, limits: &ResourceLimits) -> DocIntelResult<PdfHandle> {
        let lopdf_pages = validate_pdf_bytes(&bytes, limits)?;
        let shared_bytes = Arc::new(bytes);

        let pdfium = Arc::clone(&self.pdfium);
        let bytes_ref = Arc::clone(&shared_bytes);
        let lim_copy = *limits;

        panic::catch_unwind(AssertUnwindSafe(move || {
            let doc = pdfium
                .load_pdf_from_byte_slice(bytes_ref.as_slice(), None)
                .map_err(|err| DocIntelError::InvalidInput {
                    code: "PDFIUM_OPEN_FAILED".to_string(),
                    detail: format!("PDFium rejected PDF document: {err}"),
                })?;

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
            let metadata = PdfMetadata {
                title: meta_tags
                    .get(PdfDocumentMetadataTagType::Title)
                    .map(|t| t.value().to_string()),
                author: meta_tags
                    .get(PdfDocumentMetadataTagType::Author)
                    .map(|t| t.value().to_string()),
                subject: meta_tags
                    .get(PdfDocumentMetadataTagType::Subject)
                    .map(|t| t.value().to_string()),
                creator: meta_tags
                    .get(PdfDocumentMetadataTagType::Creator)
                    .map(|t| t.value().to_string()),
                producer: meta_tags
                    .get(PdfDocumentMetadataTagType::Producer)
                    .map(|t| t.value().to_string()),
                page_count,
            };

            Ok(PdfHandle {
                bytes: shared_bytes,
                page_count,
                page_sizes_pt,
                metadata,
                limits: lim_copy,
            })
        }))
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDFIUM_OPEN_PANIC".to_string(),
            detail: "unexpected panic while opening PDF in PDFium".to_string(),
        })?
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

        if req.dpi == 0 || req.dpi > 1200 {
            return Err(DocIntelError::invalid_input(
                "INVALID_RENDER_DPI",
                "render DPI must be within 1..=1200",
            ));
        }

        let page_idx = usize::try_from(req.page_index.0).map_err(|_| {
            DocIntelError::invalid_input("PAGE_INDEX_OVERFLOW", "page index out of range")
        })?;
        let page_size = handle.page_sizes_pt.get(page_idx).ok_or_else(|| {
            DocIntelError::invalid_input("PAGE_INDEX_OUT_OF_RANGE", "requested page does not exist")
        })?;

        let scale = f64::from(req.dpi) / 72.0;
        let mut target_w = ((f64::from(page_size.width_pt) * scale).round().max(1.0)) as u32;
        let mut target_h = ((f64::from(page_size.height_pt) * scale).round().max(1.0)) as u32;

        if let Some(max_w) = req.max_width_px {
            if target_w > max_w && max_w > 0 {
                let ratio = f64::from(max_w) / f64::from(target_w);
                target_w = max_w;
                target_h = ((f64::from(target_h) * ratio).round().max(1.0)) as u32;
            }
        }
        if let Some(max_h) = req.max_height_px {
            if target_h > max_h && max_h > 0 {
                let ratio = f64::from(max_h) / f64::from(target_h);
                target_h = max_h;
                target_w = ((f64::from(target_w) * ratio).round().max(1.0)) as u32;
            }
        }

        handle
            .limits
            .validate_image_dimensions(target_w, target_h)?;
        cancel.check("pdf_render")?;

        let pdfium = Arc::clone(&self.pdfium);
        let bytes = Arc::clone(&handle.bytes);
        let page_idx = i32::try_from(req.page_index.0).map_err(|_| {
            DocIntelError::invalid_input(
                "PAGE_INDEX_OVERFLOW",
                "page index exceeds PDFium i32 range",
            )
        })?;

        let rendered = panic::catch_unwind(AssertUnwindSafe(move || {
            let doc = pdfium
                .load_pdf_from_byte_slice(bytes.as_slice(), None)
                .map_err(|err| DocIntelError::EngineFailure {
                    subsystem: "pdf".to_string(),
                    code: "PDFIUM_REOPEN_FAILED".to_string(),
                    detail: format!("failed to access PDF document: {err}"),
                })?;

            let page = doc.pages().get(page_idx).map_err(|err| {
                DocIntelError::invalid_input(
                    "PAGE_FETCH_FAILED",
                    format!("page fetch failed: {err}"),
                )
            })?;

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

            let config = PdfRenderConfig::new()
                .set_target_width(w_i32)
                .set_maximum_height(h_i32);

            let bitmap =
                page.render_with_config(&config)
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
        }))
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "pdf".to_string(),
            code: "PDFIUM_RENDER_PANIC".to_string(),
            detail: "unexpected panic while rendering page in PDFium".to_string(),
        })??;

        cancel.check("pdf_render")?;
        Ok(rendered)
    }

    fn extract_metadata(&self, handle: &PdfHandle) -> DocIntelResult<PdfMetadata> {
        Ok(handle.metadata.clone())
    }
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
    use crate::corpus::{build_clean_multipage_pdf, build_deeply_nested_pdf};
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
}

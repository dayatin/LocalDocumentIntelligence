//! Bridge between `docintel-models::LocalModelCatalog` and `docintel-ocr::LocalOcrModelRegistry`.
//!
//! Keeps zero HTTP/network dependencies inside `docintel-ffi` and `docintel-ocr` (`AGENTS.md` §2)
//! while discovering verified local OCR bundles and language packs from `models_dir`, binding
//! `OrtRuntime` sessions (with optional local `TesseractOcrEngine` fallback), rendering/decoding
//! PDF/image pages for OCR, and writing searchable PDFs atomically.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use docintel_core::ai::{
    ExecutionProviderPref, InferenceRuntime, ModelTierPref, OrtRuntime, OrtSessionOptions,
};
use docintel_core::image::{decode_image_from_file, ImageBuffer, ImageDecodeOptions, PixelFormat};
use docintel_core::ocr::{
    normalize_cache_models_dir, DetectedTextRegion, LocalOcrModelRegistry, OcrEngine,
    OcrEngineCache, OcrEngineCacheKey, OcrModelArtifact, OcrModelManifest, OcrModelRole,
    OcrPipelineDiagnostics, PaddleOcrEngine, PaddleOrtRuntimeLink, PageOcrResult,
    TesseractOcrEngine,
};
use docintel_core::pdf::{PdfEngine, PdfHandle, PdfiumEngine, RenderRequest};
use docintel_core::reconstruct::{is_figure_caption_text, is_full_page_scan_bbox};
use docintel_models::{
    InstalledModelRecord, LocalModelCatalog, ModelPackageKind, ModelPackageTier,
};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, PageGeometryTransform, PageIndex,
    ResourceLimits,
};

static ORT_RUNTIME_CACHE: LazyLock<Mutex<Option<Arc<dyn InferenceRuntime>>>> =
    LazyLock::new(|| Mutex::new(None));
static OCR_ENGINE_CACHE: LazyLock<OcrEngineCache> = LazyLock::new(|| OcrEngineCache::new(1));
static MODELS_CATALOG_FINGERPRINTS: LazyLock<Mutex<HashMap<String, u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(1);

const MAX_CACHED_OCR_PAGES: usize = 32;
pub(crate) const OCR_PAGE_CACHE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PageOcrCacheKey {
    canon_path: PathBuf,
    page_index: u32,
    languages: Vec<String>,
    schema_version: u32,
}

/// Cached OCR outputs across source and unified post-deskew spaces plus diagnostics (`10.1.1`).
#[derive(Debug, Clone)]
pub(crate) struct CachedOcrArtifacts {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) source_ocr: PageOcrResult,
    pub(crate) post_deskew_ocr: PageOcrResult,
    pub(crate) geometry_transform: PageGeometryTransform,
    pub(crate) diagnostics: OcrPipelineDiagnostics,
}

struct PageOcrSessionCache {
    order: VecDeque<PageOcrCacheKey>,
    entries: HashMap<PageOcrCacheKey, CachedOcrArtifacts>,
    hits: u64,
    misses: u64,
}

impl PageOcrSessionCache {
    fn new() -> Self {
        Self {
            order: VecDeque::with_capacity(MAX_CACHED_OCR_PAGES),
            entries: HashMap::with_capacity(MAX_CACHED_OCR_PAGES),
            hits: 0,
            misses: 0,
        }
    }
}

static PAGE_OCR_SESSION_CACHE: LazyLock<Mutex<PageOcrSessionCache>> =
    LazyLock::new(|| Mutex::new(PageOcrSessionCache::new()));

fn make_ocr_cache_key(path: &Path, page_index: u32, langs: &[String]) -> PageOcrCacheKey {
    let canon_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut languages = normalize_ocr_languages(langs);
    languages.sort();
    languages.dedup();
    PageOcrCacheKey {
        canon_path,
        page_index,
        languages,
        schema_version: OCR_PAGE_CACHE_SCHEMA_VERSION,
    }
}

/// Stores source/post-deskew OCR artifacts and pipeline diagnostics in the bounded session cache (`10.1.1`).
pub(crate) fn put_cached_page_artifacts(
    path: &Path,
    page_index: u32,
    langs: &[String],
    artifacts: CachedOcrArtifacts,
) {
    let key = make_ocr_cache_key(path, page_index, langs);
    if let Ok(mut guard) = PAGE_OCR_SESSION_CACHE.lock() {
        if let Some(pos) = guard.order.iter().position(|k| k == &key) {
            guard.order.remove(pos);
        } else if guard.entries.len() >= MAX_CACHED_OCR_PAGES {
            if let Some(oldest) = guard.order.pop_front() {
                guard.entries.remove(&oldest);
            }
        }
        guard.order.push_back(key.clone());
        guard.entries.insert(key, artifacts);
    }
}

/// Returns cached OCR artifacts (source coordinates, post-deskew coordinates, geometry transforms, and diagnostics).
pub(crate) fn get_cached_page_artifacts(
    path: &Path,
    page_index: u32,
    langs: &[String],
) -> Option<CachedOcrArtifacts> {
    let key = make_ocr_cache_key(path, page_index, langs);
    if let Ok(mut guard) = PAGE_OCR_SESSION_CACHE.lock() {
        if let Some(found) = guard.entries.get(&key).cloned() {
            guard.hits = guard.hits.saturating_add(1);
            if let Some(pos) = guard.order.iter().position(|k| k == &key) {
                guard.order.remove(pos);
                guard.order.push_back(key);
            }
            return Some(found);
        }
        guard.misses = guard.misses.saturating_add(1);
    }
    None
}

/// Returns the most recently cached OCR artifacts for `(path, page_index)` across any
/// language selection so the Processing Inspector reflects live completed OCR instead of
/// falling back to stale `"Scanned page — OCR pending"` state after page switches.
pub(crate) fn get_latest_cached_page_artifacts(
    path: &Path,
    page_index: u32,
) -> Option<CachedOcrArtifacts> {
    let canon_path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(guard) = PAGE_OCR_SESSION_CACHE.lock() {
        for key in guard.order.iter().rev() {
            if key.canon_path == canon_path
                && key.page_index == page_index
                && key.schema_version == OCR_PAGE_CACHE_SCHEMA_VERSION
            {
                if let Some(found) = guard.entries.get(key) {
                    return Some(found.clone());
                }
            }
        }
    }
    None
}

/// Stores a computed [`PageOcrResult`] in the bounded in-memory session cache so subsequent
/// Clean Digital View synthesis, Reconstruct preview, or export skips duplicate OCR (`5.1.3`).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn put_cached_page_ocr(
    path: &Path,
    page_index: u32,
    langs: &[String],
    res: &PageOcrResult,
) {
    let mut page_for_diag = res.clone();
    page_for_diag.page_index = PageIndex(page_index);
    let diag = docintel_core::ocr::build_ocr_pipeline_diagnostics(
        &page_for_diag,
        &[],
        None,
        None,
        &[],
        "source_page_norm",
        None,
    );
    put_cached_page_artifacts(
        path,
        page_index,
        langs,
        CachedOcrArtifacts {
            source_ocr: res.clone(),
            post_deskew_ocr: res.clone(),
            geometry_transform: PageGeometryTransform::identity(1, 1),
            diagnostics: diag,
        },
    );
}

/// Returns a previously computed [`PageOcrResult`] (in source coordinates) for `(path, page_index, langs)` if cached.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn get_cached_page_ocr(
    path: &Path,
    page_index: u32,
    langs: &[String],
) -> Option<PageOcrResult> {
    get_cached_page_artifacts(path, page_index, langs).map(|a| a.source_ocr)
}

/// Evicts any cached page OCR entries for `path` (called when PDFs are edited, rotated, or deleted).
pub(crate) fn invalidate_cached_ocr_for_path(path: &Path) {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Ok(mut guard) = PAGE_OCR_SESSION_CACHE.lock() {
        guard.order.retain(|k| k.canon_path != canon);
        guard.entries.retain(|k, _| k.canon_path != canon);
    }
}

#[cfg(test)]
pub(crate) fn cached_page_ocr_stats() -> (u64, u64) {
    PAGE_OCR_SESSION_CACHE
        .lock()
        .map(|g| (g.hits, g.misses))
        .unwrap_or((0, 0))
}

#[cfg(test)]
pub(crate) fn clear_cached_page_ocr_for_tests() {
    if let Ok(mut guard) = PAGE_OCR_SESSION_CACHE.lock() {
        guard.order.clear();
        guard.entries.clear();
        guard.hits = 0;
        guard.misses = 0;
    }
}

/// Thin adapter allowing callers expecting `Box<dyn OcrEngine>` to share a cached `Arc<dyn OcrEngine>`.
struct SharedOcrEngine(Arc<dyn OcrEngine>);

impl OcrEngine for SharedOcrEngine {
    fn engine_id(&self) -> &'static str {
        self.0.engine_id()
    }

    fn recognize_page(
        &self,
        img: &ImageBuffer,
        opts: &docintel_core::ocr::OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<docintel_core::ocr::PageOcrResult> {
        self.0.recognize_page(img, opts, cancel)
    }

    fn recognize_page_with_regions(
        &self,
        img: &ImageBuffer,
        opts: &docintel_core::ocr::OcrOptions,
        cancel: &CancelToken,
    ) -> DocIntelResult<(docintel_core::ocr::PageOcrResult, Vec<DetectedTextRegion>)> {
        self.0.recognize_page_with_regions(img, opts, cancel)
    }

    fn prewarm_for_workers(&self, workers: usize) {
        self.0.prewarm_for_workers(workers);
    }
}

/// Invalidates cached OCR engines (optionally scoped to a specific `models_dir`).
pub(crate) fn invalidate_cached_ocr_engines(models_dir: Option<&str>) {
    match models_dir {
        Some(dir) => {
            let norm = normalize_cache_models_dir(dir);
            let _ = OCR_ENGINE_CACHE.invalidate_models_dir(&norm);
            if let Ok(mut fp) = MODELS_CATALOG_FINGERPRINTS.lock() {
                fp.remove(&norm);
            }
        }
        None => {
            OCR_ENGINE_CACHE.clear();
            if let Ok(mut fp) = MODELS_CATALOG_FINGERPRINTS.lock() {
                fp.clear();
            }
        }
    }
}

/// Computes a fast structural FNV-1a fingerprint of `catalog.json` and `packages/` mtimes/sizes so
/// on-disk model changes outside the FFI bridge still invalidate stale `OCR_ENGINE_CACHE` entries.
fn compute_models_dir_fingerprint(models_root: &Path) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    let catalog_path = models_root.join("catalog.json");
    if let Ok(meta) = fs::metadata(&catalog_path) {
        feed(&meta.len().to_le_bytes());
        if let Ok(mtime) = meta.modified() {
            if let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH) {
                feed(&dur.as_nanos().to_le_bytes());
            }
        }
    }
    let pkgs_dir = models_root.join("packages");
    if let Ok(entries) = fs::read_dir(&pkgs_dir) {
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        names.sort();
        for name in names {
            feed(name.as_bytes());
        }
    }
    h
}

/// Resolved OCR bridge state built offline from `models_dir`.
pub(crate) struct BridgedOcrCatalog {
    pub(crate) registry: LocalOcrModelRegistry,
    pub(crate) ready_pack_ids: Vec<String>,
    pub(crate) supported_languages: Vec<String>,
    pub(crate) pack_languages: HashMap<String, Vec<String>>,
    pub(crate) pack_issues: Vec<String>,
}

/// Snapshot describing local OCR engine availability for `get_ocr_engine_status`.
pub(crate) struct OcrEngineStatusSnapshot {
    pub(crate) ready: bool,
    pub(crate) ort_available: bool,
    pub(crate) ort_library_path: Option<String>,
    pub(crate) tesseract_available: bool,
    pub(crate) tesseract_binary_path: Option<String>,
    pub(crate) ready_pack_ids: Vec<String>,
    pub(crate) supported_languages: Vec<String>,
    pub(crate) active_backend: String,
    pub(crate) diagnostic_message: Option<String>,
}

#[derive(Debug, Clone)]
struct ExtractedPackageParts {
    package_id: String,
    tier_str: String,
    languages: Vec<String>,
    det: Option<OcrModelArtifact>,
    rec: Option<OcrModelArtifact>,
    cls: Option<OcrModelArtifact>,
    math: Option<OcrModelArtifact>,
}

/// Validates that `models_dir` is non-empty and returns its path.
pub(crate) fn normalize_models_dir(models_dir: &str) -> DocIntelResult<PathBuf> {
    let trimmed = models_dir.trim();
    if trimmed.is_empty() {
        return Err(DocIntelError::invalid_input(
            "EMPTY_MODELS_DIR",
            "models_dir must not be empty",
        ));
    }
    Ok(PathBuf::from(trimmed))
}

/// Obtains (or lazily initializes) the process-wide ONNX Runtime instance.
pub(crate) fn get_or_init_ort_runtime() -> DocIntelResult<Arc<dyn InferenceRuntime>> {
    let mut guard = ORT_RUNTIME_CACHE
        .lock()
        .map_err(|_| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "ORT_CACHE_LOCK_POISONED".to_string(),
            detail: "ONNX Runtime cache lock poisoned".to_string(),
        })?;
    if let Some(ref existing) = *guard {
        return Ok(Arc::clone(existing));
    }
    let ort_path =
        OrtRuntime::locate_library(None).ok_or_else(|| DocIntelError::EngineFailure {
            subsystem: "ocr".to_string(),
            code: "ORT_LIBRARY_NOT_FOUND".to_string(),
            detail: "ONNX Runtime shared library was not found in native_libs or DOCINTEL_ORT_PATH"
                .to_string(),
        })?;
    let runtime: Arc<dyn InferenceRuntime> = Arc::new(OrtRuntime::from_library_path(
        &ort_path,
        OrtSessionOptions {
            max_loaded_sessions: 12,
            ..OrtSessionOptions::default()
        },
    )?);
    *guard = Some(Arc::clone(&runtime));
    Ok(runtime)
}

fn tier_to_str(tier: ModelPackageTier) -> &'static str {
    match tier {
        ModelPackageTier::Tiny => "tiny",
        ModelPackageTier::Standard => "standard",
        ModelPackageTier::Accurate => "accurate",
    }
}

pub(crate) fn device_tier_to_model_pref(tier: DeviceTier) -> ModelTierPref {
    match tier {
        DeviceTier::LowResourceMobile => ModelTierPref::Tiny,
        DeviceTier::StandardMobileOrLaptop => ModelTierPref::Standard,
        DeviceTier::HighSpecDesktop => ModelTierPref::Accurate,
    }
}

fn file_name_lower(rel_path: &str) -> String {
    Path::new(rel_path)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(rel_path)
        .to_ascii_lowercase()
}

fn is_charset_file(name_lower: &str) -> bool {
    name_lower.ends_with(".txt")
        || name_lower.ends_with(".dict")
        || name_lower.ends_with(".vocab")
        || name_lower.contains("charset")
        || name_lower.contains("dict")
        || name_lower.contains("keys")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClassifiedOnnxRole {
    Det,
    Rec,
    Cls,
    Math,
}

fn classify_onnx_role(name_lower: &str, package_id_lower: &str) -> Option<ClassifiedOnnxRole> {
    if !name_lower.ends_with(".onnx") {
        return None;
    }
    if name_lower.contains("cls") || name_lower.contains("angle") || name_lower.contains("orient") {
        return Some(ClassifiedOnnxRole::Cls);
    }
    if name_lower.contains("math") || name_lower.contains("latex") {
        return Some(ClassifiedOnnxRole::Math);
    }
    if name_lower.contains("rec")
        || name_lower.contains("svtr")
        || name_lower.contains("crnn")
        || name_lower.contains("recogn")
    {
        return Some(ClassifiedOnnxRole::Rec);
    }
    if name_lower.contains("det") || name_lower.contains("dbnet") {
        return Some(ClassifiedOnnxRole::Det);
    }
    if package_id_lower.contains("rec") {
        return Some(ClassifiedOnnxRole::Rec);
    }
    if package_id_lower.contains("det") {
        return Some(ClassifiedOnnxRole::Det);
    }
    if package_id_lower.contains("cls") || package_id_lower.contains("angle") {
        return Some(ClassifiedOnnxRole::Cls);
    }
    None
}

fn prefix_relative_artifact(art: &OcrModelArtifact, pkg_rel_prefix: &str) -> OcrModelArtifact {
    let mut next = art.clone();
    next.onnx_rel_path = format!(
        "{pkg_rel_prefix}/{}",
        art.onnx_rel_path.trim_start_matches('/')
    );
    if let Some(ref c) = art.charset_rel_path {
        next.charset_rel_path = Some(format!("{pkg_rel_prefix}/{}", c.trim_start_matches('/')));
    }
    next
}

fn extract_package_ocr_parts(rec: &InstalledModelRecord) -> ExtractedPackageParts {
    let pkg_lower = rec.package_id.to_ascii_lowercase();
    let tier_str = tier_to_str(rec.tier).to_string();
    let languages = if rec.languages.is_empty() {
        vec!["en".to_string()]
    } else {
        rec.languages.clone()
    };

    let mut det_entry = None;
    let mut rec_entry = None;
    let mut cls_entry = None;
    let mut math_entry = None;
    let mut text_charset = None;
    let mut math_charset = None;

    for entry in &rec.files {
        let lower = file_name_lower(&entry.relative_path);
        if lower.ends_with(".onnx") {
            match classify_onnx_role(&lower, &pkg_lower) {
                Some(ClassifiedOnnxRole::Det) if det_entry.is_none() => {
                    det_entry = Some(entry.clone());
                }
                Some(ClassifiedOnnxRole::Rec) if rec_entry.is_none() => {
                    rec_entry = Some(entry.clone());
                }
                Some(ClassifiedOnnxRole::Cls) if cls_entry.is_none() => {
                    cls_entry = Some(entry.clone());
                }
                Some(ClassifiedOnnxRole::Math) if math_entry.is_none() => {
                    math_entry = Some(entry.clone());
                }
                _ => {}
            }
        } else if is_charset_file(&lower) {
            if lower.contains("math") || lower.contains("latex") {
                if math_charset.is_none() {
                    math_charset = Some(entry.clone());
                }
            } else if text_charset.is_none() {
                text_charset = Some(entry.clone());
            }
        }
    }

    let make_artifact = |role: OcrModelRole,
                         suffix: &str,
                         entry: docintel_models::ModelFileEntry,
                         charset: Option<docintel_models::ModelFileEntry>| {
        OcrModelArtifact {
            role,
            model_id: format!("{}-{suffix}", rec.package_id),
            version: rec.version.clone(),
            license: rec.license.clone(),
            onnx_sha256: entry.sha256,
            onnx_rel_path: entry.relative_path.replace('\\', "/"),
            charset_rel_path: charset.as_ref().map(|c| c.relative_path.replace('\\', "/")),
            charset_sha256: charset.map(|c| c.sha256),
            languages: languages.clone(),
            model_tier: Some(tier_str.clone()),
        }
    };

    let det = det_entry.map(|e| make_artifact(OcrModelRole::TextDetection, "det", e, None));
    let rec_art =
        rec_entry.map(|e| make_artifact(OcrModelRole::TextRecognition, "rec", e, text_charset));
    let cls = cls_entry.map(|e| make_artifact(OcrModelRole::AngleClassifier, "cls", e, None));
    let math =
        math_entry.map(|e| make_artifact(OcrModelRole::MathRecognition, "math", e, math_charset));

    ExtractedPackageParts {
        package_id: rec.package_id.clone(),
        tier_str,
        languages,
        det,
        rec: rec_art,
        cls,
        math,
    }
}

/// Bridges installed verified packages in `models_dir` into a `LocalOcrModelRegistry`.
pub(crate) fn bridge_models_catalog_to_ocr_registry(
    models_dir: &str,
) -> DocIntelResult<BridgedOcrCatalog> {
    let models_root = normalize_models_dir(models_dir)?;
    let catalog = LocalModelCatalog::open(&models_root)?;
    let installed = catalog.list_installed()?;

    let registry = LocalOcrModelRegistry::new();
    let mut candidate_packs: Vec<(String, Vec<String>)> = Vec::new();
    let mut standalone_dets: Vec<(String, String, OcrModelArtifact)> = Vec::new();
    let mut standalone_recs: Vec<(String, String, ExtractedPackageParts)> = Vec::new();
    let mut standalone_clss: Vec<(String, String, OcrModelArtifact)> = Vec::new();
    let mut standalone_charsets: Vec<(Vec<String>, String, String)> = Vec::new();
    let mut pack_issues: Vec<String> = Vec::new();

    for rec in &installed {
        // Explicit `ocr_manifest.json` or standalone `manifest.json` OCR schema takes highest priority.
        let explicit_ocr_manifest = rec.install_dir.join("ocr_manifest.json");
        if explicit_ocr_manifest.is_file() {
            match OcrModelManifest::from_json_file(&explicit_ocr_manifest) {
                Ok(manifest) => {
                    let pack_id = manifest.pack_id.clone();
                    let mut langs = BTreeSet::new();
                    for art in &manifest.artifacts {
                        for l in &art.languages {
                            langs.insert(l.to_ascii_lowercase());
                        }
                    }
                    match registry.register_manifest(&rec.install_dir, manifest) {
                        Ok(()) => {
                            candidate_packs.push((pack_id, langs.into_iter().collect()));
                            continue;
                        }
                        Err(err) => {
                            pack_issues.push(format!("{pack_id}: {err}"));
                            continue;
                        }
                    }
                }
                Err(err) => {
                    pack_issues.push(format!("{}: {err}", rec.package_id));
                    continue;
                }
            }
        }

        let pkg_rel_prefix = rec
            .install_dir
            .strip_prefix(&models_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| format!("packages/{}/{}", rec.package_id, rec.version));

        // Capture standalone charset/dictionary packages (e.g., `ppocr_keys_v1.txt` / `dict.txt`).
        let has_onnx = rec
            .files
            .iter()
            .any(|f| file_name_lower(&f.relative_path).ends_with(".onnx"));
        if !has_onnx {
            for entry in &rec.files {
                let lower = file_name_lower(&entry.relative_path);
                if is_charset_file(&lower) && !lower.contains("math") && !lower.contains("latex") {
                    let dict_rel = format!(
                        "{pkg_rel_prefix}/{}",
                        entry.relative_path.trim_start_matches('/')
                    );
                    let langs = if rec.languages.is_empty() {
                        vec!["en".to_string()]
                    } else {
                        rec.languages.clone()
                    };
                    standalone_charsets.push((langs, dict_rel, entry.sha256.clone()));
                    break;
                }
            }
        }

        let looks_ocr_pkg = matches!(
            rec.kind,
            ModelPackageKind::OcrBundle | ModelPackageKind::LanguagePack
        ) || rec.files.iter().any(|f| {
            classify_onnx_role(
                &file_name_lower(&f.relative_path),
                &rec.package_id.to_ascii_lowercase(),
            )
            .is_some()
        });
        if !looks_ocr_pkg {
            continue;
        }

        let parts = extract_package_ocr_parts(rec);

        if let (Some(det), Some(rec_art)) = (&parts.det, &parts.rec) {
            let mut artifacts = vec![det.clone(), rec_art.clone()];
            if let Some(ref cls) = parts.cls {
                artifacts.push(cls.clone());
            }
            if let Some(ref math) = parts.math {
                artifacts.push(math.clone());
            }
            let manifest = OcrModelManifest {
                schema_version: 1,
                pack_id: parts.package_id.clone(),
                artifacts,
            };
            match registry.register_manifest(&rec.install_dir, manifest) {
                Ok(()) => candidate_packs.push((parts.package_id.clone(), parts.languages.clone())),
                Err(err) => pack_issues.push(format!("{}: {err}", parts.package_id)),
            }
        } else {
            if let Some(ref det) = parts.det {
                standalone_dets.push((
                    parts.package_id.clone(),
                    parts.tier_str.clone(),
                    prefix_relative_artifact(det, &pkg_rel_prefix),
                ));
            }
            if let Some(ref cls) = parts.cls {
                standalone_clss.push((
                    parts.package_id.clone(),
                    parts.tier_str.clone(),
                    prefix_relative_artifact(cls, &pkg_rel_prefix),
                ));
            }
            if parts.rec.is_some() {
                standalone_recs.push((parts.package_id.clone(), pkg_rel_prefix, parts));
            } else if parts.det.is_none() && parts.cls.is_none() {
                pack_issues.push(format!(
                    "{}: no ONNX detector/recognizer role recognized",
                    rec.package_id
                ));
            }
        }
    }

    // Also discover pre-staged verified bundle subdirectories under `models_dir` with `ocr_manifest.json`
    // that were not yet registered in `catalog.json` (strictly requiring SHA-256 + license validation).
    if let Ok(entries) = fs::read_dir(&models_root) {
        for entry in entries.filter_map(Result::ok) {
            let dir_path = entry.path();
            if !dir_path.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if matches!(name.as_str(), "packages" | "staging") {
                continue;
            }
            let manifest_file = dir_path.join("ocr_manifest.json");
            if !manifest_file.is_file() {
                continue;
            }
            if let Ok(manifest) = OcrModelManifest::from_json_file(&manifest_file) {
                let pack_id = manifest.pack_id.clone();
                if candidate_packs.iter().any(|(id, _)| id == &pack_id) {
                    continue;
                }
                let mut langs = BTreeSet::new();
                for art in &manifest.artifacts {
                    for l in &art.languages {
                        langs.insert(l.to_ascii_lowercase());
                    }
                }
                if registry.register_manifest(&dir_path, manifest).is_ok() {
                    candidate_packs.push((pack_id, langs.into_iter().collect()));
                }
            }
        }
    }

    // Pair standalone recognizer/language packs with the best installed standalone detector,
    // optional standalone `cls` classifier, and standalone dictionary anchored under `models_root`.
    if let Some((_det_pkg, _det_tier, best_det)) = standalone_dets.first() {
        let best_cls = standalone_clss.first().map(|(_, _, c)| c.clone());
        for (rec_pkg_id, pkg_rel_prefix, parts) in &standalone_recs {
            if let Some(ref rec_art) = parts.rec {
                let mut rec_prefixed = prefix_relative_artifact(rec_art, pkg_rel_prefix);
                if rec_prefixed.charset_rel_path.is_none() {
                    if let Some((_, dict_rel, dict_sha)) = standalone_charsets
                        .iter()
                        .find(|(clangs, _, _)| {
                            parts
                                .languages
                                .iter()
                                .any(|l| clangs.iter().any(|c| c.eq_ignore_ascii_case(l)))
                        })
                        .or_else(|| standalone_charsets.first())
                    {
                        rec_prefixed.charset_rel_path = Some(dict_rel.clone());
                        rec_prefixed.charset_sha256 = Some(dict_sha.clone());
                    }
                }
                let mut artifacts = vec![best_det.clone(), rec_prefixed];
                if let Some(ref cls) = parts.cls {
                    artifacts.push(prefix_relative_artifact(cls, pkg_rel_prefix));
                } else if let Some(ref shared_cls) = best_cls {
                    artifacts.push(shared_cls.clone());
                }
                if let Some(ref math) = parts.math {
                    artifacts.push(prefix_relative_artifact(math, pkg_rel_prefix));
                }
                let pack_id = rec_pkg_id.clone();
                let manifest = OcrModelManifest {
                    schema_version: 1,
                    pack_id: pack_id.clone(),
                    artifacts,
                };
                match registry.register_manifest(&models_root, manifest) {
                    Ok(()) => candidate_packs.push((pack_id, parts.languages.clone())),
                    Err(err) => pack_issues.push(format!("{pack_id}: {err}")),
                }
            }
        }
    } else if !standalone_recs.is_empty() {
        for (rec_pkg_id, _, _) in &standalone_recs {
            pack_issues.push(format!(
                "{rec_pkg_id}: missing TextDetection ONNX model (det.onnx)"
            ));
        }
    } else if !standalone_dets.is_empty() {
        for (det_pkg_id, _, _) in &standalone_dets {
            pack_issues.push(format!(
                "{det_pkg_id}: missing TextRecognition ONNX model (rec.onnx) + dict"
            ));
        }
    }

    // Verify every bridged pack end-to-end (checksums, paths, license policy, charset presence) so
    // corrupted or partial bundles are never reported as ready.
    let mut ready_pack_ids = Vec::new();
    let mut lang_set = BTreeSet::new();
    let mut pack_languages = HashMap::new();

    for (pack_id, langs) in candidate_packs {
        let query_langs = if langs.is_empty() {
            vec!["en".to_string()]
        } else {
            langs.clone()
        };
        match registry.resolve_and_verify_pack_with_tier(&pack_id, &query_langs, None) {
            Ok(pair) => {
                if !pair.has_non_empty_charset() {
                    pack_issues.push(format!(
                        "{pack_id}: missing character dictionary (.txt/.dict/.vocab)"
                    ));
                    continue;
                }
                if !ready_pack_ids.contains(&pack_id) {
                    ready_pack_ids.push(pack_id.clone());
                }
                for l in &query_langs {
                    lang_set.insert(l.to_ascii_lowercase());
                }
                pack_languages.insert(pack_id, query_langs);
            }
            Err(err) => {
                pack_issues.push(format!("{pack_id}: {err}"));
            }
        }
    }

    Ok(BridgedOcrCatalog {
        registry,
        ready_pack_ids,
        supported_languages: lang_set.into_iter().collect(),
        pack_languages,
        pack_issues,
    })
}

/// Probes ORT availability, Tesseract binary + language availability, and verified local OCR packs.
pub(crate) fn probe_ocr_engine_status(models_dir: &str) -> DocIntelResult<OcrEngineStatusSnapshot> {
    let bridged = bridge_models_catalog_to_ocr_registry(models_dir)?;
    let ort_probe = OrtRuntime::locate_library_diagnostics(None);
    let mut ort_error_detail: Option<String> = None;
    let ort_available = if ort_probe.found_path.is_some() {
        if !ort_probe.sidecar_present {
            ort_error_detail = Some(
                "ONNX Runtime found, but Windows sidecar onnxruntime_providers_shared.dll is missing."
                    .to_string(),
            );
            false
        } else {
            match get_or_init_ort_runtime() {
                Ok(_) => true,
                Err(err) => {
                    ort_error_detail = Some(format!("{err}"));
                    false
                }
            }
        }
    } else {
        false
    };
    let tess_probe = TesseractOcrEngine::probe_installation(None);
    let tesseract_bin = tess_probe.as_ref().map(|p| p.binary_path.clone());
    let tesseract_available = tess_probe.is_some();

    let paddle_ready = ort_available && !bridged.ready_pack_ids.is_empty();
    let ready = paddle_ready || tesseract_available;
    let active_backend = if paddle_ready {
        "paddle_ort_v1".to_string()
    } else if tesseract_available {
        "tesseract_cli_v1".to_string()
    } else {
        "unavailable".to_string()
    };

    let mut supported_languages = bridged.supported_languages.clone();
    if !paddle_ready {
        if let Some(ref tp) = tess_probe {
            for lang in &tp.languages {
                if !supported_languages.contains(lang) {
                    supported_languages.push(lang.clone());
                }
            }
        }
    }

    let diagnostic_message = if paddle_ready {
        if bridged.pack_issues.is_empty() {
            None
        } else {
            Some(format!(
                "PaddleOCR ready ({}); skipped partial bundle(s): {}.",
                bridged.ready_pack_ids.join(", "),
                bridged.pack_issues.join("; ")
            ))
        }
    } else if !ort_available && !bridged.ready_pack_ids.is_empty() {
        Some(match ort_error_detail {
            Some(ref detail) => format!(
                "Verified OCR models ({}) are installed, but ONNX Runtime failed to initialize: {detail}",
                bridged.ready_pack_ids.join(", ")
            ),
            None => format!(
                "Verified OCR models ({}) are installed, but the ONNX Runtime shared library was not found (searched: {}).",
                bridged.ready_pack_ids.join(", "),
                ort_probe.searched_locations.join(", ")
            ),
        })
    } else if let Some(ref tp) = tess_probe {
        let lang_summary = if tp.languages.is_empty() {
            "0 languages enumerated".to_string()
        } else {
            format!("{} language(s) ready", tp.languages.len())
        };
        if bridged.pack_issues.is_empty() {
            Some(format!(
                "No PaddleOCR ONNX bundle installed in Models; using local Tesseract ({lang_summary})."
            ))
        } else {
            Some(format!(
                "Using local Tesseract fallback ({lang_summary}); incomplete PaddleOCR model(s): {}.",
                bridged.pack_issues.join("; ")
            ))
        }
    } else {
        let mut hints: Vec<String> = Vec::new();
        if !ort_available {
            if let Some(ref detail) = ort_error_detail {
                hints.push(format!("ONNX Runtime error: {detail}"));
            } else {
                hints.push(format!(
                    "ONNX Runtime library missing (checked: {})",
                    ort_probe.searched_locations.join(", ")
                ));
            }
        }
        if !bridged.pack_issues.is_empty() {
            hints.push(format!(
                "Model bundle issues: {}",
                bridged.pack_issues.join("; ")
            ));
        } else {
            hints.push(
                "No verified OCR bundle (det + rec ONNX + dict) installed in Models".to_string(),
            );
        }
        hints.push(
            "Local Tesseract CLI not detected on PATH or standard OS install folders".to_string(),
        );
        Some(format!(
            "{}. Import a verified OCR bundle in Models or install Tesseract.",
            hints.join("; ")
        ))
    };

    Ok(OcrEngineStatusSnapshot {
        ready,
        ort_available,
        ort_library_path: ort_probe
            .found_path
            .map(|p| p.to_string_lossy().to_string()),
        tesseract_available,
        tesseract_binary_path: tesseract_bin.map(|p| p.to_string_lossy().to_string()),
        ready_pack_ids: bridged.ready_pack_ids,
        supported_languages,
        active_backend,
        diagnostic_message,
    })
}

pub(crate) fn normalize_ocr_languages(languages: &[String]) -> Vec<String> {
    let normalized: Vec<String> = languages
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if normalized.is_empty() {
        vec!["en".to_string()]
    } else {
        normalized
    }
}

fn select_pack_id_for_languages(
    bridged: &BridgedOcrCatalog,
    langs: &[String],
    preferred_tier: ModelTierPref,
) -> Option<String> {
    if bridged.ready_pack_ids.is_empty() {
        return None;
    }
    if let Ok(pair) = bridged
        .registry
        .resolve_pack_for_languages_with_tier(langs, Some(preferred_tier))
    {
        return Some(pair.pack_id);
    }

    // Try direct language tag match against custom-named pack IDs from LocalModelCatalog.
    let norm_targets: Vec<String> = langs
        .iter()
        .filter_map(|t| {
            t.trim()
                .to_ascii_lowercase()
                .split(['-', '_'])
                .next()
                .map(str::to_string)
        })
        .filter(|s| !s.is_empty())
        .collect();
    for pack_id in &bridged.ready_pack_ids {
        if let Some(pack_langs) = bridged.pack_languages.get(pack_id) {
            if norm_targets.iter().any(|target| {
                pack_langs
                    .iter()
                    .any(|pl| pl.to_ascii_lowercase().starts_with(target))
            }) {
                return Some(pack_id.clone());
            }
        }
    }

    // If caller only installed one general pack or asked for default `"en"`, pick first ready pack.
    if bridged.ready_pack_ids.len() == 1 || norm_targets.iter().any(|t| t == "en") {
        return bridged.ready_pack_ids.first().cloned();
    }
    None
}

/// Resolves (or reuses from the process-wide [`OcrEngineCache`]) a live offline `OcrEngine`
/// with an explicit ONNX execution-provider preference (`v1.2-1.3.1`).
pub(crate) fn get_or_build_local_ocr_engine_with_ep(
    models_dir: &str,
    languages: &[String],
    device_tier: DeviceTier,
    ep_pref: ExecutionProviderPref,
) -> DocIntelResult<Arc<dyn OcrEngine>> {
    let langs = normalize_ocr_languages(languages);
    if let Ok(models_root) = normalize_models_dir(models_dir) {
        let norm_key = normalize_cache_models_dir(models_dir);
        let fp = compute_models_dir_fingerprint(&models_root);
        let changed = {
            if let Ok(mut guard) = MODELS_CATALOG_FINGERPRINTS.lock() {
                match guard.get(&norm_key).copied() {
                    Some(prev) if prev == fp => false,
                    _ => {
                        guard.insert(norm_key.clone(), fp);
                        true
                    }
                }
            } else {
                false
            }
        };
        if changed {
            let _ = OCR_ENGINE_CACHE.invalidate_models_dir(&norm_key);
        }
    }
    let cache_key = OcrEngineCacheKey::new(models_dir, &langs, ep_pref, device_tier);
    OCR_ENGINE_CACHE.get_or_try_insert(cache_key, || {
        let limits = ResourceLimits::for_tier(device_tier);
        let bridged = bridge_models_catalog_to_ocr_registry(models_dir)?;

        if !bridged.ready_pack_ids.is_empty() {
            let preferred_tier = device_tier_to_model_pref(device_tier);
            if let Some(pack_id) = select_pack_id_for_languages(&bridged, &langs, preferred_tier) {
                match get_or_init_ort_runtime() {
                    Ok(runtime) => {
                        let link_res = PaddleOrtRuntimeLink::from_registry(
                            Arc::clone(&runtime),
                            &bridged.registry,
                            &pack_id,
                            &langs,
                            ep_pref,
                        );
                        let link = Arc::new(match link_res {
                            Ok(l) => l,
                            Err(DocIntelError::ResourceLimitExceeded { .. }) => {
                                // Evict idle cached OCR engines to reclaim ONNX session slots and retry once.
                                while OCR_ENGINE_CACHE.evict_lru_one() {}
                                PaddleOrtRuntimeLink::from_registry(
                                    runtime,
                                    &bridged.registry,
                                    &pack_id,
                                    &langs,
                                    ep_pref,
                                )?
                            }
                            Err(err) => return Err(err),
                        });
                        let det_input_name = link
                            .describe_session(link.det_session_id())?
                            .inputs
                            .first()
                            .map(|t| t.name.clone())
                            .unwrap_or_else(|| "x".to_string());
                        let rec_input_name = link
                            .describe_session(link.rec_session_id())?
                            .inputs
                            .first()
                            .map(|t| t.name.clone())
                            .unwrap_or_else(|| "x".to_string());
                        let mut engine = PaddleOcrEngine::new(
                            Arc::clone(&link),
                            det_input_name,
                            rec_input_name,
                            limits,
                        )?;
                        if let Some(cls_id) = link.cls_session_id() {
                            if let Ok(desc) = link.describe_session(cls_id) {
                                if let Some(first_input) = desc.inputs.first() {
                                    engine =
                                        engine.with_cls_input_name(first_input.name.clone())?;
                                }
                            }
                        }
                        return Ok(Arc::new(engine) as Arc<dyn OcrEngine>);
                    }
                    Err(ort_err) => {
                        if let Ok(tess) = TesseractOcrEngine::discover(None, limits) {
                            return Ok(Arc::new(tess) as Arc<dyn OcrEngine>);
                        }
                        return Err(ort_err);
                    }
                }
            }
        }

        if let Ok(tess) = TesseractOcrEngine::discover(None, limits) {
            return Ok(Arc::new(tess) as Arc<dyn OcrEngine>);
        }

        Err(DocIntelError::ModelUnavailable {
            model_id: format!(
                "ocr:{}:no verified PaddleOCR bundle installed in '{}' and Tesseract CLI not found",
                langs.join("+"),
                models_dir.trim()
            ),
        })
    })
}

/// Instantiates (or reuses from [`OcrEngineCache`]) a live offline `OcrEngine` with an explicit ONNX EP preference.
pub(crate) fn build_local_ocr_engine_with_ep(
    models_dir: &str,
    languages: &[String],
    device_tier: DeviceTier,
    ep_pref: ExecutionProviderPref,
) -> DocIntelResult<Box<dyn OcrEngine>> {
    let shared =
        get_or_build_local_ocr_engine_with_ep(models_dir, languages, device_tier, ep_pref)?;
    Ok(Box::new(SharedOcrEngine(shared)))
}

/// Instantiates a live offline `OcrEngine` using automatic ONNX execution-provider selection.
pub(crate) fn build_local_ocr_engine(
    models_dir: &str,
    languages: &[String],
    device_tier: DeviceTier,
) -> DocIntelResult<Box<dyn OcrEngine>> {
    build_local_ocr_engine_with_ep(
        models_dir,
        languages,
        device_tier,
        ExecutionProviderPref::Auto,
    )
}

/// Checks if a file begins with `%PDF-` (supports `.blob` files without `.pdf` extension).
pub(crate) fn path_looks_like_pdf(path: &Path) -> DocIntelResult<bool> {
    if !path.is_file() {
        return Err(DocIntelError::invalid_input(
            "OCR_SOURCE_NOT_FOUND",
            "OCR target document file does not exist",
        ));
    }
    let mut f = File::open(path).map_err(|err| DocIntelError::IoFailure {
        code: format!("OCR_OPEN_{:?}", err.kind()),
    })?;
    let mut header = [0u8; 8];
    let n = std::io::Read::read(&mut f, &mut header).map_err(|err| DocIntelError::IoFailure {
        code: format!("OCR_READ_HEADER_{:?}", err.kind()),
    })?;
    if header[..n].starts_with(b"%PDF-") {
        return Ok(true);
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    Ok(matches!(ext.as_deref(), Some("pdf")))
}

/// Renders a single PDF page at clamped `dpi` into an `ImageBuffer` and returns `(img, w_pt, h_pt)`.
pub(crate) fn render_pdf_page_for_ocr(
    engine: &PdfiumEngine,
    handle: &PdfHandle,
    page_index: u32,
    dpi: u32,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, f64, f64)> {
    let clamped_dpi = dpi.clamp(72, 300);
    let max_edge = limits.max_image_dimension_px.min(4_096);
    let rendered = engine.render_page(
        handle,
        &RenderRequest {
            page_index: PageIndex(page_index),
            dpi: u16::try_from(clamped_dpi).unwrap_or(150),
            max_width_px: Some(max_edge),
            max_height_px: Some(max_edge),
        },
        cancel,
    )?;
    let size = handle.page_sizes_pt().get(page_index as usize).copied();
    let w_pt = f64::from(size.map_or(595.0, |s| s.width_pt));
    let h_pt = f64::from(size.map_or(842.0, |s| s.height_pt));
    let img = ImageBuffer::new(
        rendered.width,
        rendered.height,
        PixelFormat::Rgba8,
        rendered.pixels_rgba,
        None,
    )?;
    Ok((img, w_pt, h_pt))
}

/// Decodes a standalone image file (`PNG`, `JPEG`, `TIFF`, `WebP`, `.blob`) into `ImageBuffer` + page pts.
pub(crate) fn decode_image_page_for_ocr(
    path: &Path,
    limits: &ResourceLimits,
    cancel: &CancelToken,
) -> DocIntelResult<(ImageBuffer, f64, f64)> {
    let img = decode_image_from_file(path, &ImageDecodeOptions::default(), limits, cancel)?;
    let w_pt = f64::from(img.width) * 72.0 / 150.0;
    let h_pt = f64::from(img.height) * 72.0 / 150.0;
    Ok((img, w_pt, h_pt))
}

/// Writes `bytes` to `dst_path` atomically using a temporary file in the target parent directory.
pub(crate) fn write_bytes_atomic(dst_path: &Path, bytes: &[u8]) -> DocIntelResult<u64> {
    let parent = dst_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| {
            DocIntelError::invalid_input(
                "INVALID_OUTPUT_PATH",
                "output path must have a parent dir",
            )
        })?;
    fs::create_dir_all(parent).map_err(|err| DocIntelError::IoFailure {
        code: format!("EXPORT_MKDIR_{:?}", err.kind()),
    })?;
    let seq = ATOMIC_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_stem = dst_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export.pdf");
    let tmp_path = parent.join(format!(".{file_stem}.{}.{}.tmp", std::process::id(), seq));

    let write_res = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocIntelError::IoFailure {
            code: format!("EXPORT_WRITE_{:?}", err.kind()),
        });
    }
    if let Err(err) = fs::rename(&tmp_path, dst_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DocIntelError::IoFailure {
            code: format!("EXPORT_RENAME_{:?}", err.kind()),
        });
    }
    Ok(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

/// Reconciles raw OCR blocks with emitted reconstructed `figure` overlays (`18.2.1`):
/// suppresses internal diagram labels whose centers fall inside a detected non-full-page figure box
/// (while preserving explicit figure captions) so Viewer inspector counts match emitted blocks.
pub(crate) fn reconcile_ocr_blocks_with_visual_overlays(
    page_res: &mut PageOcrResult,
    diag: &OcrPipelineDiagnostics,
    source_space_transform: Option<&PageGeometryTransform>,
) {
    let mut fig_boxes = Vec::new();
    for ov in &diag.visual_overlays {
        if ov.role != "figure" {
            continue;
        }
        let Ok(raw_box) = docintel_types::NormalizedBBox::new(ov.x0, ov.y0, ov.x1, ov.y1) else {
            continue;
        };
        let mapped_box = if let Some(tf) = source_space_transform {
            PageGeometryTransform::map_bbox_with_matrix(raw_box, &tf.post_deskew_to_source_norm)
                .unwrap_or(raw_box)
        } else {
            raw_box
        };
        if !is_full_page_scan_bbox(&mapped_box) {
            fig_boxes.push(mapped_box);
        }
    }
    if fig_boxes.is_empty() {
        return;
    }

    let original_len = page_res.blocks.len();
    page_res.blocks.retain(|blk| {
        let block_text = blk
            .lines
            .iter()
            .map(|l| l.text.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if is_figure_caption_text(&block_text) {
            return true;
        }
        let cx = (blk.bbox.x0 + blk.bbox.x1) * 0.5;
        let cy = (blk.bbox.y0 + blk.bbox.y1) * 0.5;
        !fig_boxes.iter().any(|fb| {
            cx >= fb.x0 - 0.004 && cx <= fb.x1 + 0.004 && cy >= fb.y0 - 0.004 && cy <= fb.y1 + 0.004
        })
    });

    if page_res.blocks.len() != original_len {
        for (idx, blk) in page_res.blocks.iter_mut().enumerate() {
            blk.reading_order = u32::try_from(idx).unwrap_or(u32::MAX);
        }
    }
}

/// Summarizes `(figure_count, paragraph_count, line_count)` across OCR blocks + figure diagnostics (`18.2.1`).
#[allow(dead_code)]
pub(crate) fn summarize_page_structure_counts(
    page_res: &PageOcrResult,
    diag: &OcrPipelineDiagnostics,
) -> (u32, u32, u32) {
    let figure_count = u32::try_from(
        diag.visual_overlays
            .iter()
            .filter(|ov| {
                ov.role == "figure"
                    && docintel_types::NormalizedBBox::new(ov.x0, ov.y0, ov.x1, ov.y1)
                        .is_ok_and(|b| !is_full_page_scan_bbox(&b))
            })
            .count(),
    )
    .unwrap_or(u32::MAX);
    let paragraph_count = u32::try_from(page_res.blocks.len()).unwrap_or(u32::MAX);
    let ocr_line_sum: usize = page_res
        .blocks
        .iter()
        .map(|b| {
            b.lines
                .iter()
                .filter(|l| !l.text.trim().is_empty())
                .count()
                .max(1)
        })
        .sum();
    let diag_line_cnt = diag
        .visual_overlays
        .iter()
        .filter(|ov| ov.role == "ocr_line" || ov.role == "dbnet_polygon")
        .count();
    let line_count = u32::try_from(ocr_line_sum.max(diag_line_cnt)).unwrap_or(u32::MAX);
    (figure_count, paragraph_count, line_count)
}

#[cfg(test)]
pub(crate) mod test_cache_guard {
    pub(crate) static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
}

#[cfg(test)]
mod tests {
    use super::*;
    use docintel_core::ocr::{OcrBlock, OcrBlockKind, OcrLine, OcrWord};
    use docintel_types::{Confidence, NormalizedBBox, Provenance};

    #[test]
    fn page_ocr_session_cache_reuses_and_invalidates_without_duplicate_ocr() -> DocIntelResult<()> {
        let _cache_guard = test_cache_guard::LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        clear_cached_page_ocr_for_tests();
        let tmp_dir =
            std::env::temp_dir().join(format!("docintel_ffi_ocr_cache_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).map_err(|e| DocIntelError::IoFailure {
            code: format!("TMP_CREATE_{:?}", e.kind()),
        })?;

        let sample_png = tmp_dir.join("cached_scan.png");
        let img = ImageBuffer::new(
            320,
            120,
            PixelFormat::Rgb8,
            vec![245u8; 320 * 120 * 3],
            None,
        )?;
        let encoded = docintel_core::image::encode_image_bytes(
            &img,
            docintel_core::image::ImageFormatKind::Png,
            85,
        )?;
        fs::write(&sample_png, encoded).map_err(|e| DocIntelError::IoFailure {
            code: format!("TMP_WRITE_{:?}", e.kind()),
        })?;

        let box_full = NormalizedBBox::new(0.1, 0.1, 0.9, 0.3)?;
        let conf = Confidence::new(0.96)?;
        let cached = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "Cached OCR text reused cleanly".to_string(),
            blocks: vec![OcrBlock {
                block_id: "blk_0".to_string(),
                kind: OcrBlockKind::Text,
                lines: vec![OcrLine {
                    text: "Cached OCR text reused cleanly".to_string(),
                    words: vec![
                        OcrWord {
                            text: "Cached".to_string(),
                            bbox: box_full,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                        OcrWord {
                            text: "OCR".to_string(),
                            bbox: box_full,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                        OcrWord {
                            text: "reused".to_string(),
                            bbox: box_full,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                        OcrWord {
                            text: "cleanly".to_string(),
                            bbox: box_full,
                            confidence: conf,
                            uncertain: false,
                            handwriting_suspected: false,
                            provenance: Provenance::RecoveredOcr,
                        },
                    ],
                    bbox: box_full,
                    confidence: conf,
                    reading_order: 0,
                    uncertain: false,
                }],
                bbox: box_full,
                confidence: conf,
                reading_order: 0,
                column_index: 0,
            }],
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            tables: Vec::new(),
            formulas: Vec::new(),
            uncertainty_report: Default::default(),
            provenance: Provenance::RecoveredOcr,
            elapsed_ms: 42.0,
        };

        assert!(get_cached_page_ocr(&sample_png, 0, &["en".to_string()]).is_none());
        put_cached_page_ocr(&sample_png, 0, &["en".to_string()], &cached);
        let hit = get_cached_page_ocr(&sample_png, 0, &["en".to_string()]);
        assert!(hit.is_some());
        assert_eq!(
            hit.as_ref().map(|r| r.full_text.as_str()),
            Some("Cached OCR text reused cleanly")
        );

        let (_hits, misses) = cached_page_ocr_stats();
        assert_eq!(misses, 1);

        // Reconstruction with `models_dir = None` still includes cached OCR text cleanly (`5.1.3`).
        let exec = crate::reconstruct_bridge::run_reconstruction_pipeline(
            &sample_png,
            None,
            None,
            &["en".to_string()],
            DeviceTier::StandardMobileOrLaptop,
            &crate::reconstruct_bridge::ReconstructRunConfig::default(),
            &CancelToken::new(),
        )?;
        assert!(exec.markdown_text.contains("Cached OCR reused cleanly"));
        assert!(!exec.pdf_bytes.is_empty());
        let (hits_after, _) = cached_page_ocr_stats();
        assert!(hits_after >= 2);

        invalidate_cached_ocr_for_path(&sample_png);
        assert!(get_cached_page_ocr(&sample_png, 0, &["en".to_string()]).is_none());

        let _ = fs::remove_dir_all(&tmp_dir);
        Ok(())
    }

    #[test]
    fn ocr_bridge_reconciles_figure_internal_labels_and_counts_accurately_18_2_1(
    ) -> DocIntelResult<()> {
        let conf = Confidence::new(0.97)?;
        let mk_blk = |id: &str, ord: u32, text: &str, bbox: NormalizedBBox| OcrBlock {
            block_id: id.to_string(),
            kind: if is_figure_caption_text(text) {
                OcrBlockKind::Caption
            } else {
                OcrBlockKind::Text
            },
            lines: vec![OcrLine {
                text: text.to_string(),
                words: vec![OcrWord {
                    text: text.to_string(),
                    bbox,
                    confidence: conf,
                    uncertain: false,
                    handwriting_suspected: false,
                    provenance: Provenance::RecoveredOcr,
                }],
                bbox,
                confidence: conf,
                reading_order: 0,
                uncertain: false,
            }],
            bbox,
            confidence: conf,
            reading_order: ord,
            column_index: 0,
        };

        let mut page_res = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text:
                "Artificial Intelligence Machine Learning Figure 1.1: AI and ML Body paragraph"
                    .to_string(),
            blocks: vec![
                mk_blk(
                    "b0",
                    0,
                    "Artificial Intelligence",
                    NormalizedBBox::new(0.38, 0.10, 0.58, 0.13)?,
                ),
                mk_blk(
                    "b1",
                    1,
                    "Machine Learning",
                    NormalizedBBox::new(0.40, 0.16, 0.56, 0.19)?,
                ),
                mk_blk(
                    "b2",
                    2,
                    "Figure 1.1: The relationship between AI and ML",
                    NormalizedBBox::new(0.28, 0.34, 0.72, 0.37)?,
                ),
                mk_blk(
                    "b3",
                    3,
                    "Discriminative models classify data.",
                    NormalizedBBox::new(0.12, 0.42, 0.88, 0.48)?,
                ),
            ],
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            tables: Vec::new(),
            formulas: Vec::new(),
            uncertainty_report: Default::default(),
            provenance: Provenance::RecoveredOcr,
            elapsed_ms: 12.0,
        };
        let mut diag = docintel_core::ocr::build_ocr_pipeline_diagnostics(
            &page_res,
            &[],
            None,
            None,
            &[],
            "post_deskew_pre_crop_norm",
            None,
        );
        diag.visual_overlays
            .push(docintel_core::ocr::DiagnosticOverlayBox {
                label: "Fig 1".to_string(),
                role: "figure".to_string(),
                reading_order: 0,
                x0: 0.24,
                y0: 0.06,
                x1: 0.74,
                y1: 0.31,
                confidence: 0.94,
                tag: "visual_asset 300x210".to_string(),
            });

        reconcile_ocr_blocks_with_visual_overlays(&mut page_res, &diag, None);
        assert_eq!(page_res.blocks.len(), 2);
        assert!(page_res.blocks[0].lines[0].text.starts_with("Figure 1.1:"));
        assert!(page_res.blocks[1].lines[0].text.contains("Discriminative"));

        let (figs, paras, lines) = summarize_page_structure_counts(&page_res, &diag);
        assert_eq!(figs, 1);
        assert_eq!(paras, 2);
        assert!(lines >= 2);
        Ok(())
    }

    #[test]
    fn stage_28_1_3_ocr_page_cache_schema_version_invalidates_stale_entries() -> DocIntelResult<()>
    {
        let _cache_guard = test_cache_guard::LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        const { assert!(OCR_PAGE_CACHE_SCHEMA_VERSION >= 2) };
        let tmp_dir =
            std::env::temp_dir().join(format!("docintel_ffi_cache_v2_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).map_err(|e| DocIntelError::IoFailure {
            code: format!("TMP_CREATE_{:?}", e.kind()),
        })?;
        let sample_png = tmp_dir.join("stale_scan.png");
        invalidate_cached_ocr_for_path(&sample_png);
        let img = ImageBuffer::new(64, 64, PixelFormat::Rgb8, vec![240u8; 64 * 64 * 3], None)?;
        let encoded = docintel_core::image::encode_image_bytes(
            &img,
            docintel_core::image::ImageFormatKind::Png,
            85,
        )?;
        fs::write(&sample_png, encoded).map_err(|e| DocIntelError::IoFailure {
            code: format!("TMP_WRITE_{:?}", e.kind()),
        })?;

        let conf = Confidence::new(0.9)?;
        let empty_ocr = PageOcrResult {
            page_index: PageIndex(0),
            engine_id: "paddle_ort_v1".to_string(),
            languages_applied: vec!["en".to_string()],
            full_text: "stale".to_string(),
            blocks: Vec::new(),
            mean_confidence: conf,
            uncertain_word_count: 0,
            handwritten_word_count: 0,
            tables: Vec::new(),
            formulas: Vec::new(),
            uncertainty_report: Default::default(),
            provenance: Provenance::RecoveredOcr,
            elapsed_ms: 1.0,
        };
        let stale_diag = docintel_core::ocr::build_ocr_pipeline_diagnostics(
            &empty_ocr,
            &[],
            None,
            None,
            &[],
            "post_deskew_pre_crop_norm",
            None,
        );
        let stale_artifacts = CachedOcrArtifacts {
            source_ocr: empty_ocr.clone(),
            post_deskew_ocr: empty_ocr,
            geometry_transform: PageGeometryTransform::identity(64, 64),
            diagnostics: stale_diag,
        };

        // Insert a simulated pre-v2.4.1 schema_version=1 key directly into session cache.
        let mut stale_key = make_ocr_cache_key(&sample_png, 0, &["en".to_string()]);
        stale_key.schema_version = 1;
        if let Ok(mut guard) = PAGE_OCR_SESSION_CACHE.lock() {
            guard.order.push_back(stale_key.clone());
            guard.entries.insert(stale_key, stale_artifacts.clone());
        }

        assert!(
            get_cached_page_artifacts(&sample_png, 0, &["en".to_string()]).is_none(),
            "stale pre-v2.4.1 schema_version=1 cache entry must be auto-invalidated"
        );
        assert!(
            get_latest_cached_page_artifacts(&sample_png, 0).is_none(),
            "get_latest_cached_page_artifacts must ignore stale pre-v2.4.1 entries"
        );

        put_cached_page_artifacts(&sample_png, 0, &["en".to_string()], stale_artifacts);
        assert!(
            get_cached_page_artifacts(&sample_png, 0, &["en".to_string()]).is_some(),
            "current schema_version entry must hit cache cleanly"
        );
        invalidate_cached_ocr_for_path(&sample_png);
        let _ = fs::remove_dir_all(&tmp_dir);
        Ok(())
    }
}

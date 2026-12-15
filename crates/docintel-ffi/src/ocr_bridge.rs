//! Bridge between `docintel-models::LocalModelCatalog` and `docintel-ocr::LocalOcrModelRegistry`.
//!
//! Keeps zero HTTP/network dependencies inside `docintel-ffi` and `docintel-ocr` (`AGENTS.md` §2)
//! while discovering verified local OCR bundles and language packs from `models_dir`, binding
//! `OrtRuntime` sessions (with optional local `TesseractOcrEngine` fallback), rendering/decoding
//! PDF/image pages for OCR, and writing searchable PDFs atomically.

use std::collections::{BTreeSet, HashMap};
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
    LocalOcrModelRegistry, OcrEngine, OcrEngineCache, OcrEngineCacheKey, OcrModelArtifact,
    OcrModelManifest, OcrModelRole, PaddleOcrEngine, PaddleOrtRuntimeLink, TesseractOcrEngine,
};
use docintel_core::pdf::{PdfEngine, PdfHandle, PdfiumEngine, RenderRequest};
use docintel_models::{
    InstalledModelRecord, LocalModelCatalog, ModelPackageKind, ModelPackageTier,
};
use docintel_types::{
    CancelToken, DeviceTier, DocIntelError, DocIntelResult, PageIndex, ResourceLimits,
};

static ORT_RUNTIME_CACHE: LazyLock<Mutex<Option<Arc<dyn InferenceRuntime>>>> =
    LazyLock::new(|| Mutex::new(None));
static OCR_ENGINE_CACHE: LazyLock<OcrEngineCache> = LazyLock::new(|| OcrEngineCache::new(4));
static ATOMIC_SEQ: AtomicU64 = AtomicU64::new(1);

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
}

/// Invalidates cached OCR engines (optionally scoped to a specific `models_dir`).
#[allow(dead_code)]
pub(crate) fn invalidate_cached_ocr_engines(models_dir: Option<&str>) {
    match models_dir {
        Some(dir) => {
            let _ = OCR_ENGINE_CACHE.invalidate_models_dir(dir);
        }
        None => OCR_ENGINE_CACHE.clear(),
    }
}

/// Resolved OCR bridge state built offline from `models_dir`.
pub(crate) struct BridgedOcrCatalog {
    pub(crate) registry: LocalOcrModelRegistry,
    pub(crate) ready_pack_ids: Vec<String>,
    pub(crate) supported_languages: Vec<String>,
    pub(crate) pack_languages: HashMap<String, Vec<String>>,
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
        OrtSessionOptions::default(),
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

    for rec in &installed {
        // Explicit `ocr_manifest.json` inside an installed bundle takes highest priority.
        let explicit_ocr_manifest = rec.install_dir.join("ocr_manifest.json");
        if explicit_ocr_manifest.is_file() {
            let manifest = OcrModelManifest::from_json_file(&explicit_ocr_manifest)?;
            let pack_id = manifest.pack_id.clone();
            let mut langs = BTreeSet::new();
            for art in &manifest.artifacts {
                for l in &art.languages {
                    langs.insert(l.to_ascii_lowercase());
                }
            }
            if registry
                .register_manifest(&rec.install_dir, manifest)
                .is_ok()
            {
                candidate_packs.push((pack_id, langs.into_iter().collect()));
                continue;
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
        let pkg_rel_prefix = rec
            .install_dir
            .strip_prefix(&models_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| format!("packages/{}/{}", rec.package_id, rec.version));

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
            if registry
                .register_manifest(&rec.install_dir, manifest)
                .is_ok()
            {
                candidate_packs.push((parts.package_id.clone(), parts.languages.clone()));
            }
        } else {
            if let Some(ref det) = parts.det {
                standalone_dets.push((
                    parts.package_id.clone(),
                    parts.tier_str.clone(),
                    prefix_relative_artifact(det, &pkg_rel_prefix),
                ));
            }
            if parts.rec.is_some() {
                standalone_recs.push((parts.package_id.clone(), pkg_rel_prefix, parts));
            }
        }
    }

    // Pair standalone recognizer/language packs with the best installed standalone detector
    // anchored cleanly under `models_root` (`packages/<id>/<ver>/...`).
    if let Some((_det_pkg, _det_tier, best_det)) = standalone_dets.first() {
        for (rec_pkg_id, pkg_rel_prefix, parts) in &standalone_recs {
            if let Some(ref rec_art) = parts.rec {
                let mut artifacts = vec![
                    best_det.clone(),
                    prefix_relative_artifact(rec_art, pkg_rel_prefix),
                ];
                if let Some(ref cls) = parts.cls {
                    artifacts.push(prefix_relative_artifact(cls, pkg_rel_prefix));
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
                if registry.register_manifest(&models_root, manifest).is_ok() {
                    candidate_packs.push((pack_id, parts.languages.clone()));
                }
            }
        }
    }

    // Verify every bridged pack end-to-end (checksums, paths, license policy) so corrupted
    // or partial bundles are never reported as ready.
    let mut ready_pack_ids = Vec::new();
    let mut lang_set = BTreeSet::new();
    let mut pack_languages = HashMap::new();

    for (pack_id, langs) in candidate_packs {
        let query_langs = if langs.is_empty() {
            vec!["en".to_string()]
        } else {
            langs.clone()
        };
        if registry
            .resolve_and_verify_pack_with_tier(&pack_id, &query_langs, None)
            .is_ok()
        {
            if !ready_pack_ids.contains(&pack_id) {
                ready_pack_ids.push(pack_id.clone());
            }
            for l in &query_langs {
                lang_set.insert(l.to_ascii_lowercase());
            }
            pack_languages.insert(pack_id, query_langs);
        }
    }

    Ok(BridgedOcrCatalog {
        registry,
        ready_pack_ids,
        supported_languages: lang_set.into_iter().collect(),
        pack_languages,
    })
}

/// Probes ORT availability, Tesseract binary availability, and verified local OCR packs.
pub(crate) fn probe_ocr_engine_status(models_dir: &str) -> DocIntelResult<OcrEngineStatusSnapshot> {
    let bridged = bridge_models_catalog_to_ocr_registry(models_dir)?;
    let ort_lib = OrtRuntime::locate_library(None);
    let ort_available = match ort_lib {
        Some(_) => get_or_init_ort_runtime().is_ok(),
        None => false,
    };
    let tesseract_bin = TesseractOcrEngine::locate_binary();
    let tesseract_available = tesseract_bin.is_some();

    let paddle_ready = ort_available && !bridged.ready_pack_ids.is_empty();
    let ready = paddle_ready || tesseract_available;
    let active_backend = if paddle_ready {
        "paddle_ort_v1".to_string()
    } else if tesseract_available {
        "tesseract_cli_v1".to_string()
    } else {
        "unavailable".to_string()
    };

    let diagnostic_message = if paddle_ready {
        None
    } else if !ort_available && !bridged.ready_pack_ids.is_empty() {
        Some(
            "Verified OCR models are installed, but the ONNX Runtime native library was not found."
                .to_string(),
        )
    } else if tesseract_available {
        Some(
            "No PaddleOCR ONNX bundle installed in Models; using local Tesseract fallback."
                .to_string(),
        )
    } else {
        Some(
            "No verified OCR model bundle installed. Import an OCR bundle (det + rec ONNX + dict) in Models or install Tesseract locally."
                .to_string(),
        )
    };

    Ok(OcrEngineStatusSnapshot {
        ready,
        ort_available,
        ort_library_path: ort_lib.map(|p| p.to_string_lossy().to_string()),
        tesseract_available,
        tesseract_binary_path: tesseract_bin.map(|p| p.to_string_lossy().to_string()),
        ready_pack_ids: bridged.ready_pack_ids,
        supported_languages: bridged.supported_languages,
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
    let cache_key = OcrEngineCacheKey::new(models_dir, &langs, ep_pref, device_tier);
    OCR_ENGINE_CACHE.get_or_try_insert(cache_key, || {
        let limits = ResourceLimits::for_tier(device_tier);
        let bridged = bridge_models_catalog_to_ocr_registry(models_dir)?;

        if !bridged.ready_pack_ids.is_empty() {
            let preferred_tier = device_tier_to_model_pref(device_tier);
            if let Some(pack_id) = select_pack_id_for_languages(&bridged, &langs, preferred_tier) {
                match get_or_init_ort_runtime() {
                    Ok(runtime) => {
                        let link = Arc::new(PaddleOrtRuntimeLink::from_registry(
                            runtime,
                            &bridged.registry,
                            &pack_id,
                            &langs,
                            ep_pref,
                        )?);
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
